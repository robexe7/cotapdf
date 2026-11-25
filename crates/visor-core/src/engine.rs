//! Trabajo en segundo plano: display lists, vistas previas y mosaicos.
//!
//! - La interfaz decide en cada fotograma qué necesita (lo visible primero, lo
//!   más cercano al centro antes) y sustituye la cola entera: lo que ya no se
//!   ve deja de calcularse al instante (cancelación gratis).
//! - Cachés con presupuesto de memoria y expulsión LRU: en una tablet con poca
//!   RAM basta con bajar los presupuestos.

use motor::sync::LockExt;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use motor::render::{self, DisplayList};
use motor::Document;

/// Lado de un mosaico en píxeles.
pub const TILE: u32 = 256;
/// Lado mayor de la vista previa de cada página, en píxeles.
pub const PREVIEW_PX: f64 = 640.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileKey {
    pub page: u32,
    /// Versión de la visibilidad de capas con que se pinta.
    pub gen: u32,
    /// Bits del zoom (f64) al que se pintó.
    pub zoom: u64,
    pub tx: u32,
    pub ty: u32,
}

impl TileKey {
    pub fn new(page: usize, gen: u32, zoom: f64, tx: u32, ty: u32) -> TileKey {
        TileKey {
            page: page as u32,
            gen,
            zoom: zoom.to_bits(),
            tx,
            ty,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Job {
    /// Interpretar la página (display list).
    List(usize),
    /// Vista previa de la página entera a baja resolución (página, versión de capas).
    Preview(usize, u32),
    Tile(TileKey),
}

/// Imagen lista para volcar a pantalla (0RGB).
pub struct Bitmap {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u32>,
    /// Zoom al que se pintó (píxeles por punto).
    pub zoom: f64,
}

struct Entry<T> {
    val: Arc<T>,
    bytes: usize,
    used: u64,
}

/// Caché LRU con presupuesto en bytes.
struct Lru<K, T> {
    map: HashMap<K, Entry<T>>,
    bytes: usize,
    budget: usize,
}

impl<K: std::hash::Hash + Eq + Copy, T> Lru<K, T> {
    fn new(budget: usize) -> Self {
        Lru {
            map: HashMap::new(),
            bytes: 0,
            budget,
        }
    }

    fn get(&mut self, k: &K, now: u64) -> Option<Arc<T>> {
        let e = self.map.get_mut(k)?;
        e.used = now;
        Some(e.val.clone())
    }

    fn contains(&self, k: &K) -> bool {
        self.map.contains_key(k)
    }

    fn insert(&mut self, k: K, val: Arc<T>, bytes: usize, now: u64) {
        if let Some(old) = self.map.insert(
            k,
            Entry {
                val,
                bytes,
                used: now,
            },
        ) {
            self.bytes -= old.bytes;
        }
        self.bytes += bytes;
        if self.bytes > self.budget {
            // Expulsa lo menos usado, sin tocar lo del fotograma actual.
            let mut v: Vec<(u64, K)> = self.map.iter().map(|(k, e)| (e.used, *k)).collect();
            v.sort_unstable_by_key(|x| x.0);
            for (used, k) in v {
                if self.bytes <= self.budget * 3 / 4 || used >= now {
                    break;
                }
                if let Some(e) = self.map.remove(&k) {
                    self.bytes -= e.bytes;
                }
            }
        }
    }
}

struct Queue {
    jobs: Vec<Job>,
    running: HashSet<Job>,
}

pub struct Budgets {
    pub lists: usize,
    pub tiles: usize,
}

impl Default for Budgets {
    fn default() -> Self {
        Budgets {
            lists: 768 << 20,
            tiles: 512 << 20,
        }
    }
}

pub struct Shared {
    pub doc: Document,
    /// Display lists por (página, versión de capas).
    lists: Mutex<Lru<(usize, u32), DisplayList>>,
    building: Mutex<HashSet<(usize, u32)>>,
    /// Versión de la visibilidad de capas: cambia cada vez que el usuario
    /// enciende o apaga una. Lo pintado con versiones anteriores sigue en la
    /// caché y sirve de respaldo mientras llega lo nuevo.
    gen: AtomicU32,
    tiles: Mutex<Lru<Job, Bitmap>>,
    queue: Mutex<Queue>,
    cv: Condvar,
    stop: AtomicBool,
    /// Fotograma actual (para la LRU).
    pub frame: AtomicU64,
    notify: Box<dyn Fn() + Send + Sync>,
    /// A quién dar el texto que sale al interpretar cada página (se saca en
    /// la misma pasada que el dibujo: en un plano, leerlo dos veces cuesta
    /// segundos).
    text_sink: Mutex<Option<TextSink>>,
    /// Páginas que fallaron al interpretarse o pintarse: no se reintentan
    /// (el visor muestra un aviso en su lugar).
    failed: Mutex<HashSet<usize>>,
}

/// Recibe el texto de cada página interpretada.
pub type TextSink = Box<dyn Fn(usize, Arc<motor::render::text::TextPage>) + Send + Sync>;

impl Shared {
    /// La página falló y no se puede mostrar.
    pub fn is_failed(&self, page: usize) -> bool {
        self.failed.lk().contains(&page)
    }

    /// Quién recibe el texto de las páginas que se van interpretando.
    pub fn set_text_sink(&self, sink: TextSink) {
        *self.text_sink.lk() = Some(sink);
    }

    pub fn tile(&self, j: &Job) -> Option<Arc<Bitmap>> {
        let now = self.frame.load(Ordering::Relaxed);
        self.tiles.lk().get(j, now)
    }

    pub fn has_tile(&self, j: &Job) -> bool {
        self.tiles.lk().contains(j)
    }

    pub fn has_list(&self, page: usize) -> bool {
        self.lists.lk().contains(&(page, self.gen()))
    }

    pub fn gen(&self) -> u32 {
        self.gen.load(Ordering::Acquire)
    }

    /// Las capas han cambiado: todo se vuelve a interpretar y pintar.
    pub fn bump_gen(&self) -> u32 {
        self.gen.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Sustituye la cola de trabajo (por orden de prioridad).
    pub fn set_jobs(&self, jobs: Vec<Job>) {
        let mut q = self.queue.lk();
        q.jobs = jobs;
        q.jobs.reverse(); // se sacan por el final
        drop(q);
        self.cv.notify_all();
    }

    pub fn idle(&self) -> bool {
        let q = self.queue.lk();
        q.jobs.is_empty() && q.running.is_empty()
    }

    /// Display list de una página con las capas actuales (la construye si
    /// hace falta; `None` si otro hilo la está construyendo ahora mismo).
    pub fn display_list(&self, page: usize) -> Option<Arc<DisplayList>> {
        self.list(page, self.gen())
    }

    fn list(&self, page: usize, gen: u32) -> Option<Arc<DisplayList>> {
        let now = self.frame.load(Ordering::Relaxed);
        let key = (page, gen);
        if let Some(l) = self.lists.lk().get(&key, now) {
            return Some(l);
        }
        // Si otro hilo ya la está construyendo, no duplicamos el trabajo.
        if !self.building.lk().insert(key) {
            return None;
        }
        // Si interpretar la página falla por dentro, la página queda marcada
        // y el resto del documento sigue funcionando.
        let built = motor::sync::guard(|| {
            self.doc.page(page).ok().and_then(|p| render::build_display_list_and_text(&self.doc, &p).ok())
        })
        .unwrap_or_else(|| {
            self.failed.lk().insert(page);
            None
        })
        .map(|(l, t)| {
                if let Some(sink) = self.text_sink.lk().as_ref() {
                    sink(page, Arc::new(t));
                }
                Arc::new(l)
            });
        // Si las capas cambiaron mientras tanto, el resultado ya no vale.
        if let Some(l) = built.as_ref().filter(|_| self.gen() == gen) {
            let bytes = l.memory_bytes();
            self.lists.lk().insert(key, l.clone(), bytes, now);
        }
        self.building.lk().remove(&key);
        built.filter(|_| self.gen() == gen)
    }

    fn run(&self, job: Job) {
        let now = self.frame.load(Ordering::Relaxed);
        if matches!(job, Job::Preview(..) | Job::Tile(_)) && self.has_tile(&job) {
            return;
        }
        let (page_idx, gen) = match job {
            Job::List(p) => (p, self.gen()),
            Job::Preview(p, g) => (p, g),
            Job::Tile(k) => (k.page as usize, k.gen),
        };
        // Trabajo de una versión de capas anterior: ya no se necesita.
        if gen != self.gen() || self.is_failed(page_idx) {
            return;
        }
        let Some(list) = self.list(page_idx, gen) else {
            return;
        };
        let Ok(page) = self.doc.page(page_idx) else {
            return;
        };
        let (zoom, x, y, w, h) = match job {
            Job::List(_) => return,
            Job::Preview(..) => {
                let (pw, ph) = page.size();
                let z = PREVIEW_PX / pw.max(ph).max(1.0);
                let (_, w, h) = render::page_matrix(&page, z);
                (z, 0, 0, w, h)
            }
            Job::Tile(k) => {
                let z = f64::from_bits(k.zoom);
                let (_, pw, ph) = render::page_matrix(&page, z);
                let (x, y) = (k.tx * TILE, k.ty * TILE);
                if x >= pw || y >= ph {
                    return;
                }
                (z, x, y, TILE.min(pw - x), TILE.min(ph - y))
            }
        };
        let Some(pix) = motor::sync::guard(|| render::render_tile(&list, &page, zoom, x, y, w, h)) else {
            self.failed.lk().insert(page_idx);
            return;
        };
        let px: Vec<u32> = pix
            .data
            .chunks_exact(4)
            .map(|p| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32)
            .collect();
        let bytes = px.len() * 4;
        let bmp = Arc::new(Bitmap { w, h, px, zoom });
        self.tiles.lk().insert(job, bmp, bytes, now);
    }
}

pub struct Engine {
    pub shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
}

impl Engine {
    pub fn new(doc: Document, budgets: Budgets, notify: Box<dyn Fn() + Send + Sync>) -> Engine {
        let shared = Arc::new(Shared {
            doc,
            lists: Mutex::new(Lru::new(budgets.lists)),
            building: Mutex::new(HashSet::new()),
            gen: AtomicU32::new(0),
            tiles: Mutex::new(Lru::new(budgets.tiles)),
            queue: Mutex::new(Queue {
                jobs: Vec::new(),
                running: HashSet::new(),
            }),
            cv: Condvar::new(),
            stop: AtomicBool::new(false),
            frame: AtomicU64::new(1),
            notify,
            text_sink: Mutex::new(None),
            failed: Mutex::new(HashSet::new()),
        });
        // Dejamos un núcleo libre para la interfaz.
        let n = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .saturating_sub(1)
            .max(1);
        let workers = (0..n)
            .map(|_| {
                let s = shared.clone();
                std::thread::spawn(move || worker(s))
            })
            .collect();
        Engine { shared, workers }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.cv.notify_all();
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
    }
}

fn worker(s: Arc<Shared>) {
    loop {
        let job = {
            let mut q = s.queue.lk();
            loop {
                if s.stop.load(Ordering::SeqCst) {
                    return;
                }
                match q.jobs.pop() {
                    Some(j) if q.running.contains(&j) => continue,
                    Some(j) => {
                        q.running.insert(j);
                        break j;
                    }
                    None => q = s.cv.wait(q).unwrap_or_else(|e| e.into_inner()),
                }
            }
        };
        // Último seguro: un fallo no debe matar el hilo de trabajo.
        let _ = motor::sync::guard(|| s.run(job));
        s.queue.lk().running.remove(&job);
        (s.notify)();
    }
}
