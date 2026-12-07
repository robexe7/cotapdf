//! Trabajo en segundo plano: display lists, vistas previas y mosaicos.
//!
//! - La interfaz decide en cada fotograma quÃ© necesita (lo visible primero, lo
//!   mÃ¡s cercano al centro antes) y sustituye la cola entera: lo que ya no se
//!   ve deja de calcularse al instante (cancelaciÃ³n gratis).
//! - CachÃ©s con presupuesto de memoria y expulsiÃ³n LRU: en una tablet con poca
//!   RAM basta con bajar los presupuestos.

use motor::sync::LockExt;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::thread::JoinHandle;

use motor::render::{self, DisplayList};
use motor::Document;

/// Lado de un mosaico en pÃ­xeles.
pub const TILE: u32 = 256;
/// Lado mayor de la vista previa de cada pÃ¡gina, en pÃ­xeles.
pub const PREVIEW_PX: f64 = 640.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileKey {
    pub page: u32,
    /// VersiÃ³n de la visibilidad de capas con que se pinta.
    pub generation: u32,
    /// Bits del zoom (f64) al que se pintÃ³.
    pub zoom: u64,
    pub tx: u32,
    pub ty: u32,
}

impl TileKey {
    pub fn new(page: usize, generation: u32, zoom: f64, tx: u32, ty: u32) -> TileKey {
        TileKey {
            page: page as u32,
            generation,
            zoom: zoom.to_bits(),
            tx,
            ty,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Job {
    /// Interpretar la pÃ¡gina (display list).
    List(usize),
    /// Vista previa de la pÃ¡gina entera a baja resoluciÃ³n, con anotaciones
    /// (pÃ¡gina, versiÃ³n de capas, versiÃ³n de anotaciones).
    Preview(usize, u32, u32),
    /// Vista previa solo del dibujo (pÃ¡gina, versiÃ³n de capas): base de la
    /// anterior, que se conserva al anotar.
    PreviewBase(usize, u32),
    /// Mosaico solo del dibujo de la pÃ¡gina (sin anotaciones): no cambia al
    /// anotar, asÃ­ que se conserva entre ediciones.
    Tile(TileKey),
    /// Mosaico con las anotaciones pintadas encima del dibujo (versiÃ³n de
    /// anotaciones de la pÃ¡gina). Rehacerlo cuesta solo pintar las anotaciones.
    Composite(TileKey, u32),
}

/// QuÃ© ha cambiado al editar el documento: decide quÃ© se puede conservar de
/// lo ya interpretado y pintado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Solo anotaciones de estas pÃ¡ginas (notas, medidas, formas, firmas...).
    Annotations(Vec<usize>),
    /// Anotaciones de cualquier pÃ¡gina (p. ej. rellenar un formulario).
    AllAnnotations,
    /// El dibujo de estas pÃ¡ginas (editar texto).
    Content(Vec<usize>),
    /// Todo (organizar pÃ¡ginas, deshacer algo asÃ­...).
    All,
}

/// Imagen lista para volcar a pantalla (0RGB).
pub struct Bitmap {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u32>,
    /// Zoom al que se pintÃ³ (pÃ­xeles por punto).
    pub zoom: f64,
}

struct Entry<T> {
    val: Arc<T>,
    bytes: usize,
    used: u64,
}

/// CachÃ© LRU con presupuesto en bytes.
struct Lru<K, T> {
    map: HashMap<K, Entry<T>>,
    bytes: usize,
    budget: usize,
}

impl<K: std::hash::Hash + Eq + Copy, T> Lru<K, T> {
    /// Pasa a `to` las entradas que cumplan `keep` (vacÃ­a esta).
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

    fn insert_with_priority(
        &mut self,
        k: K,
        val: Arc<T>,
        bytes: usize,
        now: u64,
        keep_last: impl Fn(&K) -> bool,
    ) {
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
            // Expulsa primero lo menos usado que no estÃ© protegido (p. ej. mosaicos viejos
            // antes que vistas previas), sin tocar nunca lo usado en el fotograma actual.
            let mut v: Vec<(bool, u64, K)> = self
                .map
                .iter()
                .map(|(k, e)| (keep_last(k), e.used, *k))
                .collect();
            v.sort_unstable_by_key(|x| (x.0, x.1));
            for (_, used, k) in v {
                if self.bytes <= self.budget * 3 / 4 || used >= now {
                    break;
                }
                if let Some(e) = self.map.remove(&k) {
                    self.bytes -= e.bytes;
                }
            }
        }
    }

    fn insert(&mut self, k: K, val: Arc<T>, bytes: usize, now: u64) {
        self.insert_with_priority(k, val, bytes, now, |_| false);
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
            // En Android/tablets evitamos disparar presiÃ³n de memoria o zRAM.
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

struct PoolState {
    /// VersiÃ³n activa del documento que atienden los hilos del pool.
    active: Arc<Shared>,
    stop: bool,
}

/// Pool persistente de hilos de renderizado: se conserva entre ediciones
/// (`Engine::replace`) para no crear ni destruir hilos del SO en cada trazo.
struct Pool {
    state: Mutex<PoolState>,
    cv: Condvar,
}

pub struct Shared {
    pub doc: Document,
    /// Display lists por (pÃ¡gina, versiÃ³n de capas).
    lists: Mutex<Lru<(usize, u32), DisplayList>>,
    building: Mutex<HashSet<(usize, u32)>>,
    /// VersiÃ³n de la visibilidad de capas: cambia cada vez que el usuario
    /// enciende o apaga una. Lo pintado con versiones anteriores sigue en la
    /// cachÃ© y sirve de respaldo mientras llega lo nuevo.
    generation: AtomicU32,
    tiles: Mutex<Lru<Job, Bitmap>>,
    queue: Mutex<Queue>,
    /// Referencia dÃ©bil al pool persistente para despertar hilos al cambiar la cola.
    pool: OnceLock<Weak<Pool>>,
    /// Marcado cuando este `Shared` queda sustituido por una ediciÃ³n mÃ¡s nueva o se cierra el motor.
    cancelled: AtomicBool,
    /// Fotograma actual (para la LRU).
    pub frame: AtomicU64,
    notify: Box<dyn Fn() + Send + Sync>,
    /// A quiÃ©n dar el texto que sale al interpretar cada pÃ¡gina (se saca en
    /// la misma pasada que el dibujo: en un plano, leerlo dos veces cuesta
    /// segundos).
    text_sink: Mutex<Option<TextSink>>,
    /// PÃ¡ginas que fallaron al interpretarse o pintarse: no se reintentan
    /// (el visor muestra un aviso en su lugar).
    failed: Mutex<HashSet<usize>>,
    /// Anotaciones de cada pÃ¡gina ya interpretadas: (pÃ¡gina, versiÃ³n de
    /// capas) â†’ (versiÃ³n de anotaciones, lista).
    annots: Mutex<HashMap<(usize, u32), (u32, Arc<DisplayList>)>>,
    /// VersiÃ³n de las anotaciones de cada pÃ¡gina: sube al editarlas (y con
    /// ella cambian las claves de sus mosaicos compuestos).
    aver: Mutex<HashMap<usize, u32>>,
    aver_base: AtomicU32,
}

/// Recibe el texto de cada pÃ¡gina interpretada.
pub type TextSink = Box<dyn Fn(usize, Arc<motor::render::text::TextPage>) + Send + Sync>;

/// Mosaico pintado â†’ imagen para la pantalla (0RGB).
fn to_bitmap(pix: &render::pixmap::Pixmap, zoom: f64) -> Bitmap {
    let n = pix.width as usize * pix.height as usize;
    let mut px = Vec::with_capacity(n);
    for p in pix.data.chunks_exact(4) {
        px.push((p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32);
    }
    Bitmap { w: pix.width, h: pix.height, px, zoom }
}

/// Imagen de un mosaico â†’ lienzo para pintar encima (opaco).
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
    /// VersiÃ³n actual de las anotaciones de una pÃ¡gina.
    pub fn annot_version(&self, page: usize) -> u32 {
        self.aver_base.load(Ordering::Acquire).wrapping_add(self.aver.lk().get(&page).copied().unwrap_or(0))
    }

    /// La pÃ¡gina no tiene anotaciones (si ya se sabe).
    pub fn annots_empty(&self, page: usize) -> Option<bool> {
        let v = self.annot_version(page);
        self.annots.lk().get(&(page, self.generation())).filter(|e| e.0 == v).map(|e| e.1.items.is_empty())
    }

    /// Anotaciones de la pÃ¡gina (las interpreta si hace falta; son pocas y rÃ¡pidas).
    fn annot_list(&self, page: usize, generation: u32) -> Option<Arc<DisplayList>> {
        let v = self.annot_version(page);
        if let Some(e) = self.annots.lk().get(&(page, generation)).filter(|e| e.0 == v) {
            return Some(e.1.clone());
        }
        let list = motor::sync::guard(|| {
            self.doc.page(page).ok().and_then(|p| render::build_annotations(&self.doc, &p).ok())
        })
        .flatten()
        .unwrap_or_default();
        let list = Arc::new(list);
        if self.generation() == generation && self.annot_version(page) == v {
            self.annots.lk().insert((page, generation), (v, list.clone()));
        }
        Some(list)
    }

    /// La pÃ¡gina fallÃ³ y no se puede mostrar.
    pub fn is_failed(&self, page: usize) -> bool {
        self.failed.lk().contains(&page)
    }

    /// QuiÃ©n recibe el texto de las pÃ¡ginas que se van interpretando.
    pub fn set_text_sink(&self, sink: TextSink) {
        *self.text_sink.lk() = Some(sink);
    }

    pub fn tile(&self, j: &Job) -> Option<Arc<Bitmap>> {
        let now = self.frame.load(Ordering::Relaxed);
        let mut tiles = self.tiles.lk();
        let res = tiles.get(j, now);
        if res.is_some() {
            // Mantener caliente el mosaico base evita que la LRU lo expulse
            // mientras se consulta la versiÃ³n compuesta con anotaciones.
            match *j {
                Job::Composite(k, _) => tiles.touch(&Job::Tile(k), now),
                Job::Preview(p, g, _) => tiles.touch(&Job::PreviewBase(p, g), now),
                _ => {}
            }
        }
        res
    }

    /// Mejor mosaico compuesto (con anotaciones) de respaldo disponible cuando
    /// aÃºn se estÃ¡ componiendo `av`. Nunca devuelve el `Job::Tile` desnudo sin
    /// anotaciones para evitar que los subrayados desaparezcan y parpadeen al
    /// hacer zoom sobre capas de respaldo que sÃ­ los tienen.
    pub fn best_composite_fallback(&self, key: TileKey, av: u32, old_gen: Option<u32>) -> Option<Arc<Bitmap>> {
        let now = self.frame.load(Ordering::Relaxed);
        let mut tiles = self.tiles.lk();
        for delta in 1..=16u32 {
            if let Some(b) = tiles.get(&Job::Composite(key, av.wrapping_sub(delta)), now) {
                tiles.touch(&Job::Tile(key), now);
                return Some(b);
            }
        }
        if let Some(g) = old_gen {
            let old_k = TileKey::new(key.page as usize, g, f64::from_bits(key.zoom), key.tx, key.ty);
            if let Some(b) = tiles.get(&Job::Composite(old_k, av), now) {
                return Some(b);
            }
        }
        None
    }

    /// Mejor vista previa de respaldo disponible cuando aÃºn se estÃ¡ componiendo `av`.
    pub fn best_preview_fallback(&self, page: usize, generation: u32, av: u32, old_gen: Option<u32>) -> Option<Arc<Bitmap>> {
        let now = self.frame.load(Ordering::Relaxed);
        let mut tiles = self.tiles.lk();
        for delta in 1..=16u32 {
            if let Some(b) = tiles.get(&Job::Preview(page, generation, av.wrapping_sub(delta)), now) {
                tiles.touch(&Job::PreviewBase(page, generation), now);
                return Some(b);
            }
        }
        if let Some(b) = tiles.get(&Job::PreviewBase(page, generation), now) {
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

    /// Inserta un mosaico en la cachÃ© protegiendo las vistas previas (`Preview` /
    /// `PreviewBase`) frente a la expulsiÃ³n por mosaicos de alto zoom.
    fn insert_tile(&self, j: Job, bmp: Arc<Bitmap>, bytes: usize, now: u64) {
        self.tiles.lk().insert_with_priority(j, bmp, bytes, now, |k| {
            matches!(k, Job::Preview(..) | Job::PreviewBase(..))
        });
    }

    /// Inserta atÃ³micamente el mosaico base y su versiÃ³n compuesta con anotaciones
    /// bajo el mismo bloqueo, de modo que la UI nunca observe un mosaico base sin
    /// subrayados antes de que estÃ© lista su versiÃ³n compuesta.
    fn insert_tile_pair(
        &self,
        base_job: Option<(Job, Arc<Bitmap>, usize)>,
        comp_job: Job,
        comp_bmp: Arc<Bitmap>,
        comp_bytes: usize,
        now: u64,
    ) {
        let mut tiles = self.tiles.lk();
        let keep = |k: &Job| matches!(k, Job::Preview(..) | Job::PreviewBase(..));
        if let Some((bj, bb, bbytes)) = base_job {
            tiles.insert_with_priority(bj, bb, bbytes, now, keep);
        }
        tiles.insert_with_priority(comp_job, comp_bmp, comp_bytes, now, keep);
    }

    /// Reutiliza en `j` un mosaico inalterado sin copiar pÃ­xeles ni consumir cuota extra.
    pub fn alias_tile(&self, j: Job, bmp: Arc<Bitmap>) {
        let now = self.frame.load(Ordering::Relaxed);
        self.insert_tile(j, bmp, 0, now);
    }

    /// Compone un Ãºnico mosaico con las anotaciones actuales de forma sÃ­ncrona
    /// solo si su base `Job::Tile(k)` ya estÃ¡ en cachÃ© (evita parpadeos tras subrayar).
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
        let Some(annots) = self.annot_list(page_idx, k.generation) else {
            return false;
        };
        let job = Job::Composite(k, av);
        if annots.items.is_empty() {
            self.insert_tile(job, base, 0, now);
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
        self.insert_tile(job, bmp, bytes, now);
        true
    }

    pub fn has_tile(&self, j: &Job) -> bool {
        self.tiles.lk().contains(j)
    }

    /// Comprueba si `j` estÃ¡ en cachÃ© y lo marca como usado en este fotograma
    /// (junto a su base si es una vista previa o mosaico compuesto).
    pub fn touch_tile(&self, j: &Job) -> bool {
        let now = self.frame.load(Ordering::Relaxed);
        let mut tiles = self.tiles.lk();
        if !tiles.contains(j) {
            return false;
        }
        tiles.touch(j, now);
        match *j {
            Job::Composite(k, _) => tiles.touch(&Job::Tile(k), now),
            Job::Preview(p, g, _) => tiles.touch(&Job::PreviewBase(p, g), now),
            _ => {}
        }
        true
    }

    pub fn has_list(&self, page: usize) -> bool {
        self.lists.lk().contains(&(page, self.generation()))
    }

    pub fn generation(&self) -> u32 {
        self.generation.load(Ordering::Acquire)
    }

    /// Las capas han cambiado: todo se vuelve a interpretar y pintar.
    pub fn bump_gen(&self) -> u32 {
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Sustituye la cola de trabajo (por orden de prioridad).
    pub fn set_jobs(&self, jobs: Vec<Job>) {
        if let Some(pool) = self.pool.get().and_then(Weak::upgrade) {
            // Tomar `pool.state` antes de modificar `self.queue` garantiza el mismo orden
            // de bloqueos que `worker()` y hace imposible perder un `notify_all()`.
            let _guard = pool.state.lk();
            let mut q = self.queue.lk();
            q.jobs = jobs;
            q.jobs.reverse(); // se sacan por el final
            drop(q);
            drop(_guard);
            pool.cv.notify_all();
        } else {
            let mut q = self.queue.lk();
            q.jobs = jobs;
            q.jobs.reverse();
        }
    }

    pub fn idle(&self) -> bool {
        let q = self.queue.lk();
        q.jobs.is_empty() && q.running.is_empty()
    }

    /// Display list de una pÃ¡gina con las capas actuales (la construye si
    /// hace falta; `None` si otro hilo la estÃ¡ construyendo ahora mismo).
    pub fn display_list(&self, page: usize) -> Option<Arc<DisplayList>> {
        self.list(page, self.generation())
    }

    fn list(&self, page: usize, generation: u32) -> Option<Arc<DisplayList>> {
        let now = self.frame.load(Ordering::Relaxed);
        let key = (page, generation);
        if let Some(l) = self.lists.lk().get(&key, now) {
            return Some(l);
        }
        // Si otro hilo ya la estÃ¡ construyendo, no duplicamos el trabajo.
        if !self.building.lk().insert(key) {
            return None;
        }
        // Si interpretar la pÃ¡gina falla por dentro, la pÃ¡gina queda marcada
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
        if let Some(l) = built.as_ref().filter(|_| self.generation() == generation) {
            let bytes = l.memory_bytes();
            self.lists.lk().insert(key, l.clone(), bytes, now);
        }
        self.building.lk().remove(&key);
        built.filter(|_| self.generation() == generation)
    }

    /// Zoom y rectÃ¡ngulo (x, y, ancho, alto) de un mosaico de la pÃ¡gina.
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
        let (page_idx, generation) = match job {
            Job::List(p) => (p, self.generation()),
            Job::Preview(p, g, _) | Job::PreviewBase(p, g) => (p, g),
            Job::Tile(k) | Job::Composite(k, _) => (k.page as usize, k.generation),
        };
        // Trabajo de una versiÃ³n de capas o de anotaciones anterior: ya no se necesita.
        if generation != self.generation() || self.is_failed(page_idx) {
            return;
        }
        if let Job::Preview(_, _, v) | Job::Composite(_, v) = job {
            if v != self.annot_version(page_idx) {
                return;
            }
        }
        let Some(list) = self.list(page_idx, generation) else {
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
                // El dibujo de la hoja a baja resoluciÃ³n: de antes o se pinta ahora.
                let base_job = Job::PreviewBase(page_idx, generation);
                let (base, fresh_pix, pending_base) = match self.tile(&base_job) {
                    Some(b) => (b, None, None),
                    None => {
                        let Some(pix) = motor::sync::guard(|| render::render_tile(&list, &page, z, 0, 0, w, h)) else {
                            return fail();
                        };
                        let bmp = Arc::new(to_bitmap(&pix, z));
                        let bytes = bmp.px.len() * 4;
                        (bmp.clone(), Some(pix), Some((base_job, bmp, bytes)))
                    }
                };
                if matches!(job, Job::PreviewBase(..)) {
                    if let Some((bj, bb, bbytes)) = pending_base {
                        self.insert_tile(bj, bb, bbytes, now);
                    }
                    return;
                }
                let annots = self.annot_list(page_idx, generation).filter(|a| !a.items.is_empty());
                let Some(annots) = annots else {
                    self.insert_tile_pair(pending_base, job, base, 0, now);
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
                self.insert_tile_pair(pending_base, job, bmp, bytes, now);
            }
            Job::Tile(k) => {
                let Some((z, x, y, w, h)) = Self::tile_rect(&page, &k) else { return };
                let Some(pix) = motor::sync::guard(|| render::render_tile(&list, &page, z, x, y, w, h)) else {
                    return fail();
                };
                let bmp = Arc::new(to_bitmap(&pix, z));
                let bytes = bmp.px.len() * 4;
                self.insert_tile(job, bmp, bytes, now);
            }
            Job::Composite(k, _) => {
                let Some((z, x, y, w, h)) = Self::tile_rect(&page, &k) else { return };
                // El dibujo de la hoja: guardado de antes (lo normal al anotar)
                // o se pinta ahora (guardÃ¡ndose atÃ³micamente junto al compuesto
                // para no exponer jamÃ¡s el mosaico sin subrayados).
                let (base, fresh_pix, pending_base) = match self.tile(&Job::Tile(k)) {
                    Some(b) => (b, None, None),
                    None => {
                        let Some(pix) = motor::sync::guard(|| render::render_tile(&list, &page, z, x, y, w, h)) else {
                            return fail();
                        };
                        let bmp = Arc::new(to_bitmap(&pix, z));
                        let bytes = bmp.px.len() * 4;
                        (bmp.clone(), Some(pix), Some((Job::Tile(k), bmp, bytes)))
                    }
                };
                let Some(annots) = self.annot_list(page_idx, generation) else { return };
                if annots.items.is_empty() {
                    // Sin anotaciones: el mismo mosaico (no ocupa mÃ¡s memoria).
                    self.insert_tile_pair(pending_base, job, base, 0, now);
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
                self.insert_tile_pair(pending_base, job, bmp, bytes, now);
            }
        }
    }
}

pub struct Engine {
    pub shared: Arc<Shared>,
    budgets: Budgets,
    pool: Arc<Pool>,
    workers: Vec<JoinHandle<()>>,
}

impl Engine {
    fn make_shared(doc: Document, budgets: Budgets, notify: Box<dyn Fn() + Send + Sync>) -> Arc<Shared> {
        Arc::new(Shared {
            doc,
            lists: Mutex::new(Lru::new(budgets.lists)),
            building: Mutex::new(HashSet::new()),
            generation: AtomicU32::new(0),
            tiles: Mutex::new(Lru::new(budgets.tiles)),
            queue: Mutex::new(Queue {
                jobs: Vec::new(),
                running: HashSet::new(),
            }),
            pool: OnceLock::new(),
            cancelled: AtomicBool::new(false),
            frame: AtomicU64::new(1),
            notify,
            text_sink: Mutex::new(None),
            failed: Mutex::new(HashSet::new()),
            annots: Mutex::new(HashMap::new()),
            aver: Mutex::new(HashMap::new()),
            aver_base: AtomicU32::new(0),
        })
    }

    pub fn new(doc: Document, budgets: Budgets, notify: Box<dyn Fn() + Send + Sync>) -> Engine {
        let shared = Self::make_shared(doc, budgets, notify);
        let pool = Arc::new(Pool {
            state: Mutex::new(PoolState {
                active: shared.clone(),
                stop: false,
            }),
            cv: Condvar::new(),
        });
        let _ = shared.pool.set(Arc::downgrade(&pool));
        // Dejamos un nÃºcleo libre para la interfaz y acotamos para evitar
        // saturaciÃ³n tÃ©rmica en mÃ³viles/tablets big.LITTLE.
        let max_workers = if cfg!(target_os = "android") { 4 } else { 12 };
        let n = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .saturating_sub(1)
            .clamp(1, max_workers);
        let workers = (0..n)
            .map(|_| {
                let p = pool.clone();
                std::thread::spawn(move || worker(p))
            })
            .collect();
        Engine { shared, budgets, pool, workers }
    }

    /// Sustituye el documento por una versiÃ³n editada **reutilizando el mismo
    /// pool de hilos** (sin crear ni destruir hilos del SO en cada trazo) y
    /// conservando en cachÃ© todo lo que la ediciÃ³n no ha tocado.
    pub fn replace(&mut self, doc: Document, scope: &Scope, notify: Box<dyn Fn() + Send + Sync>) {
        let new = Self::make_shared(doc, self.budgets, notify);
        let _ = new.pool.set(Arc::downgrade(&self.pool));
        let old = &self.shared;
        if *scope != Scope::All {
            new.generation.store(old.generation(), Ordering::Release);
            // Preservar el reloj de fotogramas para que la LRU no trate los mosaicos
            // nuevos (used pequeÃ±o) como mÃ¡s viejos que los heredados (used alto).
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
            // Lo interpretado y pintado del dibujo, salvo las pÃ¡ginas cuyo dibujo cambiÃ³.
            old.lists.lk().transfer(&mut new.lists.lk(), |k| !content.contains(&k.0));
            old.tiles.lk().transfer(&mut new.tiles.lk(), |j| {
                let p = match j {
                    Job::List(p) | Job::Preview(p, _, _) | Job::PreviewBase(p, _) => *p,
                    Job::Tile(k) | Job::Composite(k, _) => k.page as usize,
                };
                if content.contains(&p) {
                    return false;
                }
                // Para pÃ¡ginas cuyas anotaciones cambian, conservamos siempre la base
                // (`Tile`/`PreviewBase`) y como mucho las 2 Ãºltimas versiones compuestas
                // para evitar llenar la cachÃ© LRU con decenas de copias viejas al subrayar.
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
            // Anotaciones: las pÃ¡ginas tocadas suben de versiÃ³n (sus mosaicos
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
        }
        // Cancelar trabajos obsoletos del documento anterior y conmutar el pool a `new`.
        old.cancelled.store(true, Ordering::Release);
        {
            let mut st = self.pool.state.lk();
            old.queue.lk().jobs.clear();
            st.active = new.clone();
        }
        self.pool.cv.notify_all();
        self.shared = new;
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // No se espera a los hilos: si estÃ¡n a mitad de una pÃ¡gina pesada,
        // esperar congelarÃ­a la interfaz. Terminan solos tras su trabajo.
        self.shared.cancelled.store(true, Ordering::Release);
        {
            let mut st = self.pool.state.lk();
            self.shared.queue.lk().jobs.clear();
            st.stop = true;
        }
        self.pool.cv.notify_all();
        self.workers.clear();
    }
}

fn worker(pool: Arc<Pool>) {
    loop {
        let (s, job) = {
            let mut st = pool.state.lk();
            loop {
                if st.stop {
                    return;
                }
                let s = st.active.clone();
                let popped = {
                    let mut q = s.queue.lk();
                    let mut found = None;
                    while let Some(j) = q.jobs.pop() {
                        if !q.running.contains(&j) {
                            q.running.insert(j);
                            found = Some(j);
                            break;
                        }
                    }
                    found
                };
                if let Some(j) = popped {
                    break (s, j);
                }
                st = pool.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };
        // Ãšltimo seguro: un fallo no debe matar el hilo de trabajo.
        if !s.cancelled.load(Ordering::Acquire) {
            let _ = motor::sync::guard(|| s.run(job));
        }
        s.queue.lk().running.remove(&job);
        if !s.cancelled.load(Ordering::Acquire) {
            (s.notify)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn pdf_simple() -> Vec<u8> {
        b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
          2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
          3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>\nendobj\n\
          xref\n0 4\n0000000000 65535 f\r\n0000000009 00000 n\r\n0000000058 00000 n\r\n0000000115 00000 n\r\n\
          trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n182\n%%EOF\n"
            .to_vec()
    }

    #[test]
    fn pool_de_hilos_se_reutiliza_entre_ediciones() {
        let doc1 = Document::from_bytes(pdf_simple()).unwrap();
        let mut eng = Engine::new(doc1, Budgets::default(), Box::new(|| {}));
        let ids_iniciales: Vec<_> = eng.workers.iter().map(|h| h.thread().id()).collect();
        assert!(!ids_iniciales.is_empty());

        // Pedir una vista previa en la primera versiÃ³n.
        eng.shared.set_jobs(vec![Job::Preview(0, 0, 0)]);
        let t0 = Instant::now();
        while !eng.shared.has_tile(&Job::Preview(0, 0, 0)) {
            assert!(t0.elapsed() < Duration::from_secs(5), "el pool no procesÃ³ el trabajo inicial");
            std::thread::sleep(Duration::from_millis(5));
        }

        // Reemplazar por anotaciÃ³n: mismos hilos exactos + base conservada.
        let doc2 = Document::from_bytes(pdf_simple()).unwrap();
        eng.replace(doc2, &Scope::Annotations(vec![0]), Box::new(|| {}));
        let ids_tras_annot: Vec<_> = eng.workers.iter().map(|h| h.thread().id()).collect();
        assert_eq!(ids_iniciales, ids_tras_annot);
        assert!(eng.shared.has_tile(&Job::PreviewBase(0, 0)));

        // El pool reutilizado atiende trabajos del documento nuevo.
        let av = eng.shared.annot_version(0);
        eng.shared.set_jobs(vec![Job::Preview(0, 0, av)]);
        let t1 = Instant::now();
        while !eng.shared.has_tile(&Job::Preview(0, 0, av)) {
            assert!(t1.elapsed() < Duration::from_secs(5), "el pool reutilizado no procesÃ³ la nueva versiÃ³n");
            std::thread::sleep(Duration::from_millis(5));
        }

        // TambiÃ©n con Scope::All conserva exactamente los mismos hilos.
        let doc3 = Document::from_bytes(pdf_simple()).unwrap();
        eng.replace(doc3, &Scope::All, Box::new(|| {}));
        let ids_tras_all: Vec<_> = eng.workers.iter().map(|h| h.thread().id()).collect();
        assert_eq!(ids_iniciales, ids_tras_all);
    }
}
