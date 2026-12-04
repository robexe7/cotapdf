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
    /// Vista previa de la página entera a baja resolución, con anotaciones
    /// (página, versión de capas, versión de anotaciones).
    Preview(usize, u32, u32),
    /// Vista previa solo del dibujo (página, versión de capas): base de la
    /// anterior, que se conserva al anotar.
    PreviewBase(usize, u32),
    /// Mosaico solo del dibujo de la página (sin anotaciones): no cambia al
    /// anotar, así que se conserva entre ediciones.
    Tile(TileKey),
    /// Mosaico con las anotaciones pintadas encima del dibujo (versión de
    /// anotaciones de la página). Rehacerlo cuesta solo pintar las anotaciones.
    Composite(TileKey, u32),
}

/// Qué ha cambiado al editar el documento: decide qué se puede conservar de
/// lo ya interpretado y pintado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Solo anotaciones de estas páginas (notas, medidas, formas, firmas...).
    Annotations(Vec<usize>),
    /// Anotaciones de cualquier página (p. ej. rellenar un formulario).
    AllAnnotations,
    /// El dibujo de estas páginas (editar texto).
    Content(Vec<usize>),
    /// Todo (organizar páginas, deshacer algo así...).
    All,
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
    /// Pasa a `to` las entradas que cumplan `keep` (vacía esta).
    fn transfer(&mut self, to: &mut Lru<K, T>, keep: impl Fn(&K) -> bool) {
        for (k, e) in self.map.drain() {
            if keep(&k) {
                to.bytes += e.bytes;
                to.map.insert(k, e);
            }
        }
        self.bytes = 0;
    }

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

    fn touch(&mut self, k: &K, now: u64) {
        if let Some(e) = self.map.get_mut(k) {
            e.used = now;
        }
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

#[derive(Clone, Copy)]
pub struct Budgets {
    pub lists: usize,
    pub tiles: usize,
}

impl Default for Budgets {
    fn default() -> Self {
        #[cfg(target_os = "android")]
        {
            // En Android/tablets evitamos disparar presión de memoria o zRAM.
            Budgets {
                lists: 160 << 20,
                tiles: 96 << 20,
            }
        }
        #[cfg(not(target_os = "android"))]
        {
            Budgets {
                lists: 768 << 20,
                tiles: 512 << 20,
            }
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
    /// Anotaciones de cada página ya interpretadas: (página, versión de
    /// capas) → (versión de anotaciones, lista).
    annots: Mutex<HashMap<(usize, u32), (u32, Arc<DisplayList>)>>,
    /// Versión de las anotaciones de cada página: sube al editarlas (y con
    /// ella cambian las claves de sus mosaicos compuestos).
    aver: Mutex<HashMap<usize, u32>>,
    aver_base: AtomicU32,
}

/// Recibe el texto de cada página interpretada.
pub type TextSink = Box<dyn Fn(usize, Arc<motor::render::text::TextPage>) + Send + Sync>;

/// Mosaico pintado → imagen para la pantalla (0RGB).
fn to_bitmap(pix: &render::pixmap::Pixmap, zoom: f64) -> Bitmap {
    let n = pix.width as usize * pix.height as usize;
    let mut px = Vec::with_capacity(n);
    for p in pix.data.chunks_exact(4) {
        px.push((p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32);
    }
    Bitmap { w: pix.width, h: pix.height, px, zoom }
}

/// Imagen de un mosaico → lienzo para pintar encima (opaco).
fn to_pixmap(b: &Bitmap) -> render::pixmap::Pixmap {
    let mut data = vec![0u8; b.px.len() * 4];
    for (dst, &c) in data.chunks_exact_mut(4).zip(&b.px) {
        dst[0] = (c >> 16) as u8;
        dst[1] = (c >> 8) as u8;
        dst[2] = c as u8;
        dst[3] = 255;
    }
    render::pixmap::Pixmap { width: b.w, height: b.h, data }
}

impl Shared {
    /// Versión actual de las anotaciones de una página.
    pub fn annot_version(&self, page: usize) -> u32 {
        self.aver_base.load(Ordering::Acquire).wrapping_add(self.aver.lk().get(&page).copied().unwrap_or(0))
    }

    /// La página no tiene anotaciones (si ya se sabe).
    pub fn annots_empty(&self, page: usize) -> Option<bool> {
        let v = self.annot_version(page);
        self.annots.lk().get(&(page, self.gen())).filter(|e| e.0 == v).map(|e| e.1.items.is_empty())
    }

    /// Anotaciones de la página (las interpreta si hace falta; son pocas y rápidas).
    fn annot_list(&self, page: usize, gen: u32) -> Option<Arc<DisplayList>> {
        let v = self.annot_version(page);
        if let Some(e) = self.annots.lk().get(&(page, gen)).filter(|e| e.0 == v) {
            return Some(e.1.clone());
        }
        let list = motor::sync::guard(|| {
            self.doc.page(page).ok().and_then(|p| render::build_annotations(&self.doc, &p).ok())
        })
        .flatten()
        .unwrap_or_default();
        let list = Arc::new(list);
        if self.gen() == gen && self.annot_version(page) == v {
            self.annots.lk().insert((page, gen), (v, list.clone()));
        }
        Some(list)
    }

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
        let mut tiles = self.tiles.lk();
        let res = tiles.get(j, now);
        if res.is_some() {
            // Mantener caliente el mosaico base evita que la LRU lo expulse
            // mientras se consulta la versión compuesta con anotaciones.
            match *j {
                Job::Composite(k, _) => tiles.touch(&Job::Tile(k), now),
                Job::Preview(p, g, _) => tiles.touch(&Job::PreviewBase(p, g), now),
                _ => {}
            }
        }
        res
    }

    /// Mejor mosaico de respaldo disponible cuando aún se está componiendo `av`.
    pub fn best_tile_fallback(&self, key: TileKey, av: u32, old_gen: Option<u32>) -> Option<Arc<Bitmap>> {
        let now = self.frame.load(Ordering::Relaxed);
        let mut tiles = self.tiles.lk();
        for delta in 1..=8u32 {
            if let Some(b) = tiles.get(&Job::Composite(key, av.wrapping_sub(delta)), now) {
                tiles.touch(&Job::Tile(key), now);
                return Some(b);
            }
        }
        if let Some(b) = tiles.get(&Job::Tile(key), now) {
            return Some(b);
        }
        if let Some(g) = old_gen {
            let old_k = TileKey::new(key.page as usize, g, f64::from_bits(key.zoom), key.tx, key.ty);
            if let Some(b) = tiles.get(&Job::Composite(old_k, av), now) {
                return Some(b);
            }
            if let Some(b) = tiles.get(&Job::Tile(old_k), now) {
                return Some(b);
            }
        }
        None
    }

    /// Mejor vista previa de respaldo disponible cuando aún se está componiendo `av`.
    pub fn best_preview_fallback(&self, page: usize, gen: u32, av: u32, old_gen: Option<u32>) -> Option<Arc<Bitmap>> {
        let now = self.frame.load(Ordering::Relaxed);
        let mut tiles = self.tiles.lk();
        for delta in 1..=8u32 {
            if let Some(b) = tiles.get(&Job::Preview(page, gen, av.wrapping_sub(delta)), now) {
                tiles.touch(&Job::PreviewBase(page, gen), now);
                return Some(b);
            }
        }
        if let Some(b) = tiles.get(&Job::PreviewBase(page, gen), now) {
            return Some(b);
        }
        if let Some(g) = old_gen {
            if let Some(b) = tiles.get(&Job::Preview(page, g, av), now) {
                return Some(b);
            }
            if let Some(b) = tiles.get(&Job::PreviewBase(page, g), now) {
                return Some(b);
            }
        }
        None
    }

    /// Reutiliza en `j` un mosaico inalterado sin copiar píxeles ni consumir cuota extra.
    pub fn alias_tile(&self, j: Job, bmp: Arc<Bitmap>) {
        let now = self.frame.load(Ordering::Relaxed);
        self.tiles.lk().insert(j, bmp, 0, now);
    }

    /// Compone un único mosaico con las anotaciones actuales de forma síncrona
    /// solo si su base `Job::Tile(k)` ya está en caché (evita parpadeos tras subrayar).
    pub fn composite_tile_now(&self, page_idx: usize, k: TileKey, av: u32) -> bool {
        let now = self.frame.load(Ordering::Relaxed);
        let Some(base) = self.tiles.lk().get(&Job::Tile(k), now) else {
            return false;
        };
        let Ok(page) = self.doc.page(page_idx) else {
            return false;
        };
        let Some((z, x, y, _w, _h)) = Self::tile_rect(&page, &k) else {
            return false;
        };
        let Some(annots) = self.annot_list(page_idx, k.gen) else {
            return false;
        };
        let job = Job::Composite(k, av);
        if annots.items.is_empty() {
            self.tiles.lk().insert(job, base, 0, now);
            return true;
        }
        let Some(pix) = motor::sync::guard(|| {
            let mut pix = to_pixmap(&base);
            render::render_tile_over(&annots, &page, z, x, y, &mut pix);
            pix
        }) else {
            return false;
        };
        let bmp = Arc::new(to_bitmap(&pix, z));
        let bytes = bmp.px.len() * 4;
        self.tiles.lk().insert(job, bmp, bytes, now);
        true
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
            self.doc.page(page).ok().and_then(|p| render::build_content_and_text(&self.doc, &p).ok())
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

    /// Zoom y rectángulo (x, y, ancho, alto) de un mosaico de la página.
    fn tile_rect(page: &motor::Page, k: &TileKey) -> Option<(f64, u32, u32, u32, u32)> {
        let z = f64::from_bits(k.zoom);
        let (_, pw, ph) = render::page_matrix(page, z);
        let (x, y) = (k.tx * TILE, k.ty * TILE);
        if x >= pw || y >= ph {
            return None;
        }
        Some((z, x, y, TILE.min(pw - x), TILE.min(ph - y)))
    }

    fn run(&self, job: Job) {
        let now = self.frame.load(Ordering::Relaxed);
        if !matches!(job, Job::List(_)) && self.has_tile(&job) {
            return;
        }
        let (page_idx, gen) = match job {
            Job::List(p) => (p, self.gen()),
            Job::Preview(p, g, _) | Job::PreviewBase(p, g) => (p, g),
            Job::Tile(k) | Job::Composite(k, _) => (k.page as usize, k.gen),
        };
        // Trabajo de una versión de capas o de anotaciones anterior: ya no se necesita.
        if gen != self.gen() || self.is_failed(page_idx) {
            return;
        }
        if let Job::Preview(_, _, v) | Job::Composite(_, v) = job {
            if v != self.annot_version(page_idx) {
                return;
            }
        }
        let Some(list) = self.list(page_idx, gen) else {
            return;
        };
        let Ok(page) = self.doc.page(page_idx) else {
            return;
        };
        let fail = || {
            self.failed.lk().insert(page_idx);
        };
        match job {
            Job::List(_) => {}
            Job::Preview(..) | Job::PreviewBase(..) => {
                let (pw, ph) = page.size();
                let z = PREVIEW_PX / pw.max(ph).max(1.0);
                let (_, w, h) = render::page_matrix(&page, z);
                // El dibujo de la hoja a baja resolución: de antes o se pinta ahora.
                let base_job = Job::PreviewBase(page_idx, gen);
                let (base, fresh_pix) = match self.tile(&base_job) {
                    Some(b) => (b, None),
                    None => {
                        let Some(pix) = motor::sync::guard(|| render::render_tile(&list, &page, z, 0, 0, w, h)) else {
                            return fail();
                        };
                        let bmp = Arc::new(to_bitmap(&pix, z));
                        let bytes = bmp.px.len() * 4;
                        self.tiles.lk().insert(base_job, bmp.clone(), bytes, now);
                        (bmp, Some(pix))
                    }
                };
                if matches!(job, Job::PreviewBase(..)) {
                    return;
                }
                let annots = self.annot_list(page_idx, gen).filter(|a| !a.items.is_empty());
                let Some(annots) = annots else {
                    self.tiles.lk().insert(job, base, 0, now);
                    return;
                };
                let Some(pix) = motor::sync::guard(|| {
                    let mut pix = fresh_pix.unwrap_or_else(|| to_pixmap(&base));
                    render::render_tile_over(&annots, &page, z, 0, 0, &mut pix);
                    pix
                }) else {
                    return fail();
                };
                let bmp = Arc::new(to_bitmap(&pix, z));
                let bytes = bmp.px.len() * 4;
                self.tiles.lk().insert(job, bmp, bytes, now);
            }
            Job::Tile(k) => {
                let Some((z, x, y, w, h)) = Self::tile_rect(&page, &k) else { return };
                let Some(pix) = motor::sync::guard(|| render::render_tile(&list, &page, z, x, y, w, h)) else {
                    return fail();
                };
                let bmp = Arc::new(to_bitmap(&pix, z));
                let bytes = bmp.px.len() * 4;
                self.tiles.lk().insert(job, bmp, bytes, now);
            }
            Job::Composite(k, _) => {
                let Some((z, x, y, w, h)) = Self::tile_rect(&page, &k) else { return };
                // El dibujo de la hoja: guardado de antes (lo normal al anotar)
                // o se pinta ahora (reaprovechando el Pixmap si hace falta).
                let (base, fresh_pix) = match self.tile(&Job::Tile(k)) {
                    Some(b) => (b, None),
                    None => {
                        let Some(pix) = motor::sync::guard(|| render::render_tile(&list, &page, z, x, y, w, h)) else {
                            return fail();
                        };
                        let bmp = Arc::new(to_bitmap(&pix, z));
                        let bytes = bmp.px.len() * 4;
                        self.tiles.lk().insert(Job::Tile(k), bmp.clone(), bytes, now);
                        (bmp, Some(pix))
                    }
                };
                let Some(annots) = self.annot_list(page_idx, gen) else { return };
                if annots.items.is_empty() {
                    // Sin anotaciones: el mismo mosaico (no ocupa más memoria).
                    self.tiles.lk().insert(job, base, 0, now);
                    return;
                }
                let Some(pix) = motor::sync::guard(|| {
                    let mut pix = fresh_pix.unwrap_or_else(|| to_pixmap(&base));
                    render::render_tile_over(&annots, &page, z, x, y, &mut pix);
                    pix
                }) else {
                    return fail();
                };
                let bmp = Arc::new(to_bitmap(&pix, z));
                let bytes = bmp.px.len() * 4;
                self.tiles.lk().insert(job, bmp, bytes, now);
            }
        }
    }
}

pub struct Engine {
    pub shared: Arc<Shared>,
    budgets: Budgets,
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
            annots: Mutex::new(HashMap::new()),
            aver: Mutex::new(HashMap::new()),
            aver_base: AtomicU32::new(0),
        });
        // Dejamos un núcleo libre para la interfaz y acotamos para evitar
        // saturación térmica en móviles/tablets big.LITTLE.
        let max_workers = if cfg!(target_os = "android") { 4 } else { 12 };
        let n = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .saturating_sub(1)
            .clamp(1, max_workers);
        let workers = (0..n)
            .map(|_| {
                let s = shared.clone();
                std::thread::spawn(move || worker(s))
            })
            .collect();
        Engine { shared, budgets, workers }
    }
}

impl Engine {
    /// Motor para una versión editada del documento que se queda con todo lo
    /// que la edición no ha tocado: al anotar no se vuelve a leer la hoja
    /// (en un plano, más de un segundo), solo se repintan las anotaciones.
    pub fn successor(&self, doc: Document, scope: &Scope, notify: Box<dyn Fn() + Send + Sync>) -> Engine {
        let e = Engine::new(doc, self.budgets, notify);
        if *scope == Scope::All {
            return e;
        }
        let (old, new) = (&self.shared, &e.shared);
        new.gen.store(old.gen(), Ordering::Release);
        // Preservar el reloj de fotogramas para que la LRU no trate los mosaicos
        // nuevos (used pequeño) como más viejos que los heredados (used alto).
        new.frame.store(old.frame.load(Ordering::Acquire), Ordering::Release);
        let content: HashSet<usize> = match scope {
            Scope::Content(p) => p.iter().copied().collect(),
            _ => HashSet::new(),
        };
        let old_base = old.aver_base.load(Ordering::Acquire);
        let old_aver = old.aver.lk().clone();
        let annot_touched: HashSet<usize> = match scope {
            Scope::Annotations(p) | Scope::Content(p) => p.iter().copied().collect(),
            _ => HashSet::new(),
        };
        // Lo interpretado y pintado del dibujo, salvo las páginas cuyo dibujo cambió.
        old.lists.lk().transfer(&mut new.lists.lk(), |k| !content.contains(&k.0));
        old.tiles.lk().transfer(&mut new.tiles.lk(), |j| {
            let p = match j {
                Job::List(p) | Job::Preview(p, _, _) | Job::PreviewBase(p, _) => *p,
                Job::Tile(k) | Job::Composite(k, _) => k.page as usize,
            };
            if content.contains(&p) {
                return false;
            }
            // Para páginas cuyas anotaciones cambian, conservamos siempre la base
            // (`Tile`/`PreviewBase`) y como mucho las 2 últimas versiones compuestas
            // para evitar llenar la caché LRU con decenas de copias viejas al subrayar.
            if annot_touched.contains(&p) {
                let cur_av = old_base.wrapping_add(old_aver.get(&p).copied().unwrap_or(0));
                if let Job::Composite(_, v) | Job::Preview(_, _, v) = *j {
                    if cur_av.wrapping_sub(v) >= 2 {
                        return false;
                    }
                }
            }
            true
        });
        // Anotaciones: las páginas tocadas suben de versión (sus mosaicos
        // compuestos viejos quedan de respaldo hasta que lleguen los nuevos).
        let mut aver = old_aver;
        let mut base = old_base;
        let mut annots = old.annots.lk().clone();
        match scope {
            Scope::Annotations(p) | Scope::Content(p) => {
                for &pg in p {
                    *aver.entry(pg).or_insert(0) += 1;
                    annots.retain(|k, _| k.0 != pg);
                }
            }
            Scope::AllAnnotations => {
                base = base.wrapping_add(1);
                annots.clear();
            }
            Scope::All => {}
        }
        *new.aver.lk() = aver;
        new.aver_base.store(base, Ordering::Release);
        *new.annots.lk() = annots;
        *new.failed.lk() = old.failed.lk().iter().copied().filter(|p| !content.contains(p)).collect();
        e
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // No se espera a los hilos: si están a mitad de una página pesada,
        // esperar congelaría la interfaz. Terminan solos tras su trabajo.
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.cv.notify_all();
        self.workers.clear();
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
