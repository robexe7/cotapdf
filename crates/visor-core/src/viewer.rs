//! Estado de la vista y composición de cada fotograma.
//!
//! Capas, de abajo arriba, para que nunca haya un hueco ni un parón:
//! 1. Hoja blanca.
//! 2. Vista previa de la página (baja resolución, llega enseguida).
//! 3. Mosaicos del zoom anterior, escalados (mientras llegan los nuevos).
//! 4. Mosaicos nítidos del zoom actual.
//!
//! Durante un gesto de zoom no se pinta nada nuevo: se escalan los mosaicos que
//! ya hay. Cuando el zoom se queda quieto un instante, se piden los nítidos.

use motor::sync::LockExt;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use motor::annot::{AnnotInfo, Markup, Shape};
use motor::measure::{Calibration, Scale, ScaleSource, Trust, Zone};
use std::sync::atomic::Ordering;
use motor::Document;

use crate::engine::{Bitmap, Budgets, Engine, Job, Scope, TileKey, TILE};
use crate::layout::{Layout, PageLayout};
use crate::text::{Search, Selection, TextCache};
use motor::nav::{LinkInfo, OutlineItem};
use motor::render::geom::Pt;
use std::sync::atomic::AtomicU64;

/// Reading color filter applied to PDF page content (without altering UI chrome).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PageTheme {
    #[default]
    Normal,
    Sepia,
    Dark,
}

impl PageTheme {
    pub const fn next(self) -> PageTheme {
        match self {
            PageTheme::Normal => PageTheme::Sepia,
            PageTheme::Sepia => PageTheme::Dark,
            PageTheme::Dark => PageTheme::Normal,
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            PageTheme::Normal => "normal",
            PageTheme::Sepia => "sepia",
            PageTheme::Dark => "dark",
        }
    }

    pub fn from_code(s: &str) -> Option<PageTheme> {
        match s.trim().to_ascii_lowercase().as_str() {
            "normal" => Some(PageTheme::Normal),
            "sepia" => Some(PageTheme::Sepia),
            "dark" => Some(PageTheme::Dark),
            _ => None,
        }
    }
}

/// Tiempo sin cambios de zoom tras el que se piden mosaicos nítidos (rueda/teclado).
const SETTLE: Duration = Duration::from_millis(140);
/// Tiempo tras soltar un pellizco táctil antes de pedir los mosaicos nítidos.
const SETTLE_PINCH: Duration = Duration::from_millis(55);
/// Máximo de niveles de zoom recientes conservados como respaldo durante el zoom.
const MAX_RECENT_ZOOMS: usize = 6;
pub const MIN_ZOOM: f64 = 0.02;
pub const MAX_ZOOM: f64 = 64.0;

const BACKGROUND: u32 = 0x3B3E43;
const PAGE_BORDER: u32 = 0x24262A;

pub struct Viewer {
    engine: Engine,
    layout: Layout,
    sizes_rx: Option<Receiver<Vec<(f64, f64)>>>,
    /// Píxeles de pantalla por punto PDF.
    zoom: f64,
    /// Zoom al que se piden los mosaicos (el último "quieto").
    settled: f64,
    /// Niveles de zoom asentados recientes: sus mosaicos sirven de respaldo
    /// en capas para que nunca haya parpadeos en blanco al hacer zoom seguido.
    recent_zooms: Vec<f64>,
    zoom_changed: Option<Instant>,
    /// Hay un pellizco activo con dos dedos: no asentar hasta soltar.
    pinching: bool,
    /// El último cambio de zoom vino de un pellizco que acaba de soltarse.
    after_pinch: bool,
    /// Esquina superior izquierda de la vista, en puntos del documento.
    x: f64,
    y: f64,
    w: u32,
    h: u32,
    title: String,
    fitted: bool,
    /// El usuario ya ha movido la vista (no reajustar automáticamente).
    touched: bool,
    /// En el último fotograma todo lo visible estaba nítido.
    sharp: bool,
    /// Versión de capas anterior: sus imágenes se muestran mientras llegan
    /// las nuevas tras encender o apagar una capa.
    old_gen: Option<u32>,
    /// Qué páginas usan capas (se calcula al pedirlo y se guarda).
    page_layers: std::collections::HashMap<usize, bool>,
    notify: Arc<dyn Fn() + Send + Sync>,
    texts: Arc<TextCache>,
    search: Option<Search>,
    search_cancel: Arc<AtomicU64>,
    selection: Option<Selection>,
    /// Versiones anteriores del documento (para deshacer ediciones).
    history: Vec<Undo>,
    /// Versiones deshechas (para rehacer).
    redo_history: Vec<Redo>,
    /// Identificador de la revisión actual, el siguiente libre y la última guardada en disco.
    rev: u64,
    next_rev: u64,
    saved_rev: u64,
    /// Hay cambios sin guardar (`rev != saved_rev`).
    dirty: bool,
    /// Páginas cuyas miniaturas se ven (para pedirlas en segundo plano).
    thumbs_wanted: Option<(usize, usize)>,
    /// Campos del formulario (si el documento tiene).
    fields: Vec<motor::forms::Field>,
    /// Anotaciones por página (caché).
    annots: std::sync::Mutex<std::collections::HashMap<usize, Arc<Vec<AnnotInfo>>>>,
    /// Hojas analizadas para medir (escalas detectadas y geometría del imán)
    /// y las que se están analizando.
    measures: Arc<std::sync::Mutex<std::collections::HashMap<usize, Arc<PageMeasure>>>>,
    measuring: Arc<std::sync::Mutex<std::collections::HashSet<usize>>>,
    /// Repaso de las escalas de todas las hojas en segundo plano: si está en
    /// marcha y para qué versión del análisis (cambia al rehacerlo).
    scan_running: Arc<std::sync::atomic::AtomicBool>,
    scan_gen: Arc<AtomicU64>,
    summary_cache: std::sync::Mutex<Option<((u64, usize), ScaleSummary)>>,
    /// Identidad de las páginas (para saber si el análisis sigue valiendo).
    page_ids: Vec<motor::ObjRef>,
    /// Carpeta de copias de seguridad al guardar (None: sin copias).
    backup_dir: Option<std::path::PathBuf>,
    /// Copia de seguridad del último guardado.
    last_backup: Option<std::path::PathBuf>,
    /// Ediciones hechas (cambia con cada edición y cada deshacer).
    edits: u64,
    /// Grupo de las medidas nuevas y caché de la lista de medidas.
    measure_group: String,
    measure_cache: std::sync::Mutex<Option<(u64, Arc<Vec<(usize, motor::medidas::Measure)>>)>>,
    /// El PDF lleva firma digital: antes de la primera edición se pregunta.
    signed: bool,
    edit_ok: bool,
    confirm_edit: Option<Box<dyn FnMut() -> bool>>,
    /// Reading color mode applied to rendered pages (Normal, Sepia, Dark).
    page_theme: PageTheme,
    /// Document outline (bookmarks / table of contents).
    outlines: Vec<OutlineItem>,
    /// Cached clickable `/Link` annotations per page.
    links: std::sync::Mutex<std::collections::HashMap<usize, Arc<Vec<LinkInfo>>>>,
    /// Navigation jump history (`Alt+Left` / `Alt+Right`) storing `(x, y, zoom)`.
    nav_back: Vec<(f64, f64, f64)>,
    nav_fwd: Vec<(f64, f64, f64)>,
    /// Split-view orientation (Off / Left-Right / Top-Bottom).
    split_mode: SplitMode,
    /// Which pane (`0` = primary left/top, `1` = secondary right/bottom) is currently live in `self`.
    active_pane: usize,
    /// Camera state for the non-active pane when `split_mode != SplitMode::Off`.
    split_cam: Option<PaneCamera>,
}

/// Split-view orientation for reading two independent locations of the same PDF at once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SplitMode {
    #[default]
    Off,
    /// Two side-by-side panes (left | right).
    Vertical,
    /// Two stacked panes (top / bottom).
    Horizontal,
}

impl SplitMode {
    pub fn cycle(self) -> Self {
        match self {
            SplitMode::Off => SplitMode::Vertical,
            SplitMode::Vertical => SplitMode::Horizontal,
            SplitMode::Horizontal => SplitMode::Off,
        }
    }
}

/// Independent viewport camera for the secondary pane in Split View.
#[derive(Clone, Debug)]
struct PaneCamera {
    x: f64,
    y: f64,
    zoom: f64,
    settled: f64,
    recent_zooms: Vec<f64>,
    zoom_changed: Option<Instant>,
    w: u32,
    h: u32,
    fitted: bool,
    touched: bool,
    nav_back: Vec<(f64, f64, f64)>,
    nav_fwd: Vec<(f64, f64, f64)>,
}

/// Lo que se sabe de una hoja para medir en ella.
pub struct PageMeasure {
    /// Todos los trazos, para engancharse a esquinas, cruces y líneas
    /// (llega un poco después que la escala).
    pub geom: std::sync::OnceLock<motor::snap::Geometry>,
    /// Escalas encontradas en el dibujo (barras y rótulos), por zonas.
    pub scales: Vec<motor::measure::Detected>,
}

/// Escalas de todo el documento, hoja a hoja.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScaleSummary {
    /// Hojas por fiabilidad (la peor de sus zonas): índice = `Trust as usize`
    /// (0 sin escala, 1 sin confirmar, 2 del PDF, 3 verificada).
    pub pages: [Vec<usize>; 4],
    /// Hojas con dibujos a distinta escala.
    pub zoned: Vec<usize>,
    /// Hojas aún por analizar.
    pub pending: usize,
}

impl ScaleSummary {
    /// Hojas que conviene revisar (sin confirmar o sin escala), en orden.
    pub fn to_check(&self) -> Vec<usize> {
        let mut v: Vec<usize> = self.pages[0].iter().chain(&self.pages[1]).copied().collect();
        v.sort_unstable();
        v
    }
}

/// Cómo volver a la versión anterior del documento.
enum UndoData {
    /// La edición solo añadió al final del fichero (lo normal: guardado
    /// incremental): basta con recortar a esta longitud. No ocupa memoria.
    Prefix(usize),
    /// Copia completa (si alguna edición reescribiera el fichero).
    Full(Arc<Vec<u8>>),
}

/// Un nivel de deshacer: cómo volver, qué tocó la edición y qué revisión era.
struct Undo {
    data: UndoData,
    scope: Scope,
    rev: u64,
}

/// Cómo avanzar a la versión deshecha (solo el sufijo incremental añadido, casi sin RAM).
enum RedoData {
    Suffix(Arc<Vec<u8>>),
    Full(Arc<Vec<u8>>),
}

struct Redo {
    data: RedoData,
    scope: Scope,
    rev: u64,
}

/// Color de un grupo de medidas (siempre el mismo para el mismo nombre).
pub fn group_color(group: &str) -> [f32; 3] {
    const PALETTE: [[f32; 3]; 10] = [
        [0.85, 0.15, 0.15],
        [0.10, 0.55, 0.20],
        [0.55, 0.20, 0.70],
        [0.90, 0.45, 0.00],
        [0.00, 0.55, 0.60],
        [0.75, 0.10, 0.50],
        [0.45, 0.35, 0.10],
        [0.20, 0.30, 0.80],
        [0.40, 0.55, 0.00],
        [0.60, 0.25, 0.25],
    ];
    if group.trim().is_empty() {
        return motor::measure::MEASURE_RGB;
    }
    let h = group.trim().to_lowercase().bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    PALETTE[h as usize % PALETTE.len()]
}

/// Tinte de los campos rellenables (como hace Acrobat).
const FIELD_TINT: (u32, u32) = (0xC8D8FF, 120);

/// Ediciones que se pueden deshacer.
const UNDO_LEVELS: usize = 30;

/// Colores de los resaltados (con su opacidad 0..255).
const HIT: (u32, u32) = (0xFFD400, 110);
const HIT_CURRENT: (u32, u32) = (0xFF8A00, 150);
const SELECT: (u32, u32) = (0x2F7BFF, 90);

/// Color de las notas y de los dibujos y formas.
const NOTE_COLOR: [f32; 3] = [1.0, 0.85, 0.2];
const DRAW_COLOR: [f32; 3] = [0.86, 0.12, 0.12];

impl Viewer {
    /// Abre un PDF. `notify` se llama (desde otros hilos) cuando hay algo nuevo
    /// que mostrar; la interfaz debe pedir un repintado.
    pub fn open(path: &Path, notify: Box<dyn Fn() + Send + Sync>) -> motor::Result<Viewer> {
        Self::open_with_password(path, b"", notify)
    }

    /// Abre un PDF protegido (contraseña de usuario o de propietario).
    pub fn open_with_password(
        path: &Path,
        password: &[u8],
        notify: Box<dyn Fn() + Send + Sync>,
    ) -> motor::Result<Viewer> {
        let doc = Document::open_with_password(path, password)?;
        let n = doc.page_count();
        let first = if n > 0 {
            doc.page(0)?.size()
        } else {
            (612.0, 792.0)
        };
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::from(notify);
        let n2 = notify.clone();
        let engine = Engine::new(doc, Budgets::default(), Box::new(move || n2()));

        // Maquetación provisional con el tamaño de la primera página; los tamaños
        // reales se calculan en segundo plano (un documento de 100.000 páginas
        // se abre al instante igualmente).
        let layout = Layout::new(vec![first; n]);
        let (tx, rx) = channel();
        let shared = engine.shared.clone();
        std::thread::spawn(move || {
            let sizes: Vec<(f64, f64)> = (0..shared.doc.page_count())
                .map(|i| shared.doc.page(i).map(|p| p.size()).unwrap_or(first))
                .collect();
            let _ = tx.send(sizes);
        });

        let title = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(Viewer {
            engine,
            layout,
            sizes_rx: Some(rx),
            zoom: 1.0,
            settled: 1.0,
            recent_zooms: Vec::with_capacity(MAX_RECENT_ZOOMS),
            zoom_changed: None,
            pinching: false,
            after_pinch: false,
            x: 0.0,
            y: 0.0,
            w: 1,
            h: 1,
            title,
            fitted: false,
            touched: false,
            sharp: false,
            old_gen: None,
            page_layers: std::collections::HashMap::new(),
            notify,
            texts: Arc::new(TextCache::new()),
            search: None,
            search_cancel: Arc::new(AtomicU64::new(0)),
            selection: None,
            history: Vec::new(),
            redo_history: Vec::new(),
            rev: 0,
            next_rev: 0,
            saved_rev: 0,
            dirty: false,
            thumbs_wanted: None,
            fields: Vec::new(),
            annots: Default::default(),
            measures: Default::default(),
            measuring: Default::default(),
            scan_running: Default::default(),
            scan_gen: Default::default(),
            summary_cache: Default::default(),
            page_ids: Vec::new(),
            backup_dir: None,
            last_backup: None,
            edits: 0,
            measure_group: String::new(),
            measure_cache: Default::default(),
            signed: false,
            edit_ok: false,
            confirm_edit: None,
            page_theme: PageTheme::Normal,
            outlines: Vec::new(),
            links: Default::default(),
            nav_back: Vec::new(),
            nav_fwd: Vec::new(),
            split_mode: SplitMode::Off,
            active_pane: 0,
            split_cam: None,
        }
        .with_fields())
    }

    /// true si en el último fotograma todo lo visible estaba nítido.
    pub fn sharp(&self) -> bool {
        self.sharp && !self.pinching && self.zoom_changed.is_none()
    }

    /// Current split-view mode (`Off`, `Vertical`, `Horizontal`).
    pub fn split_mode(&self) -> SplitMode {
        self.split_mode
    }

    /// Index of the focused pane (`0` = left/top, `1` = right/bottom).
    pub fn active_pane(&self) -> usize {
        self.active_pane
    }

    fn snapshot_camera(&self) -> PaneCamera {
        PaneCamera {
            x: self.x,
            y: self.y,
            zoom: self.zoom,
            settled: self.settled,
            recent_zooms: self.recent_zooms.clone(),
            zoom_changed: self.zoom_changed,
            w: self.w,
            h: self.h,
            fitted: self.fitted,
            touched: self.touched,
            nav_back: self.nav_back.clone(),
            nav_fwd: self.nav_fwd.clone(),
        }
    }

    fn swap_with_split(&mut self) {
        if let Some(cam) = self.split_cam.as_mut() {
            std::mem::swap(&mut self.x, &mut cam.x);
            std::mem::swap(&mut self.y, &mut cam.y);
            std::mem::swap(&mut self.zoom, &mut cam.zoom);
            std::mem::swap(&mut self.settled, &mut cam.settled);
            std::mem::swap(&mut self.recent_zooms, &mut cam.recent_zooms);
            std::mem::swap(&mut self.zoom_changed, &mut cam.zoom_changed);
            std::mem::swap(&mut self.w, &mut cam.w);
            std::mem::swap(&mut self.h, &mut cam.h);
            std::mem::swap(&mut self.fitted, &mut cam.fitted);
            std::mem::swap(&mut self.touched, &mut cam.touched);
            std::mem::swap(&mut self.nav_back, &mut cam.nav_back);
            std::mem::swap(&mut self.nav_fwd, &mut cam.nav_fwd);
            self.active_pane = 1 - self.active_pane;
        }
    }

    /// Enables, switches orientation of, or closes Split View.
    /// Turning on copies the active camera to the second pane so both start at the current reading spot.
    pub fn set_split_mode(&mut self, mode: SplitMode) {
        if self.split_mode == mode {
            return;
        }
        match mode {
            SplitMode::Off => {
                if self.active_pane != 0 {
                    self.swap_with_split();
                }
                self.split_cam = None;
                self.split_mode = SplitMode::Off;
            }
            SplitMode::Vertical | SplitMode::Horizontal => {
                if self.split_cam.is_none() {
                    let mut cam = self.snapshot_camera();
                    cam.nav_back.clear();
                    cam.nav_fwd.clear();
                    self.split_cam = Some(cam);
                    self.active_pane = 0;
                }
                self.split_mode = mode;
            }
        }
    }

    /// Focuses pane `0` or `1` so subsequent navigation, scroll, zoom, and editing target it.
    pub fn focus_pane(&mut self, pane: usize) {
        let pane = pane.min(1);
        if self.split_mode != SplitMode::Off && pane != self.active_pane {
            self.swap_with_split();
            self.clamp();
        }
    }

    /// Runs `f` with `pane` temporarily active, then restores the previous active pane.
    pub fn with_pane<R>(&mut self, pane: usize, f: impl FnOnce(&mut Self) -> R) -> R {
        let pane = pane.min(1);
        let switched = self.split_mode != SplitMode::Off && pane != self.active_pane;
        if switched {
            self.swap_with_split();
        }
        let res = f(self);
        if switched {
            self.swap_with_split();
        }
        res
    }

    /// Current page index of `pane` (`0` or `1`).
    pub fn pane_page(&mut self, pane: usize) -> usize {
        self.with_pane(pane, |v| v.current_page())
    }

    /// Vertical scrollbar metrics `(pos, visible, total)` of `pane`.
    pub fn pane_scroll_v(&mut self, pane: usize) -> (f64, f64, f64) {
        self.with_pane(pane, |v| v.scroll_v())
    }

    /// Capas del documento con su visibilidad actual.
    pub fn layers(&self) -> Vec<motor::Layer> {
        self.engine.shared.doc.layers()
    }

    /// Reading color theme applied to rendered PDF pages.
    pub fn page_theme(&self) -> PageTheme {
        self.page_theme
    }

    /// Sets the reading color theme (`Normal`, `Sepia`, or `Dark`).
    pub fn set_page_theme(&mut self, theme: PageTheme) {
        self.page_theme = theme;
    }

    /// Active page spread layout (`Single`, `Facing`, or `Book`).
    pub fn page_layout(&self) -> PageLayout {
        self.layout.mode
    }

    /// Switches between single-page, 2-page facing spread, and book spread views,
    /// keeping the current page in view.
    pub fn set_page_layout(&mut self, mode: PageLayout) {
        if self.layout.mode == mode {
            return;
        }
        let p = self.current_page();
        let sizes = self.layout.sizes.clone();
        self.layout = Layout::with_mode(sizes, mode);
        if !self.layout.is_empty() && self.fitted && self.w > 1 && self.h > 1 {
            self.fit_page_index(p);
        }
    }

    /// Document table of contents / bookmarks (`/Outlines`).
    pub fn outlines(&self) -> &[OutlineItem] {
        &self.outlines
    }

    /// Returns true if the document has any `/Outlines` bookmarks.
    pub fn has_outlines(&self) -> bool {
        !self.outlines.is_empty()
    }

    /// Lazily cached `/Link` annotations for `page`.
    pub fn page_links(&self, page: usize) -> Arc<Vec<LinkInfo>> {
        let mut cache = self.links.lk();
        if let Some(existing) = cache.get(&page) {
            return existing.clone();
        }
        let list = Arc::new(motor::nav::page_links(&self.engine.shared.doc, page));
        cache.insert(page, list.clone());
        list
    }

    /// Returns the clickable PDF link under viewport coordinates `(sx, sy)`, if any.
    pub fn link_at(&self, sx: f64, sy: f64) -> Option<LinkInfo> {
        let (page, pt) = self.page_point(sx, sy)?;
        let links = self.page_links(page);
        let (px, py) = (pt.x as f64, pt.y as f64);
        links
            .iter()
            .find(|l| px >= l.rect[0] && px <= l.rect[2] && py >= l.rect[1] && py <= l.rect[3])
            .cloned()
    }

    /// Jumps to a bookmark or internal link destination, pushing the previous
    /// view onto the Back/Forward navigation stack (`Alt+Left` / `Alt+Right`).
    pub fn jump_to_dest(&mut self, page: usize, y_pt: Option<f64>) {
        if self.layout.is_empty() {
            return;
        }
        let prev = (self.x, self.y, self.zoom);
        if self.nav_back.last().copied() != Some(prev) {
            self.nav_back.push(prev);
            if self.nav_back.len() > 64 {
                self.nav_back.remove(0);
            }
        }
        self.nav_fwd.clear();

        let p = page.min(self.layout.len() - 1);
        self.touched = true;
        let (_, top, _, ph) = self.layout.rect(p);
        let mut target_y = top - crate::layout::GAP;
        if let Some(pdf_y) = y_pt {
            if let Ok(pg) = self.engine.shared.doc.page(p) {
                let (m, _, _) = motor::render::page_matrix(&pg, 1.0);
                let (_, ly) = m.apply(pg.crop_box.x0, pdf_y);
                if ly.is_finite() && ly >= 0.0 && ly <= ph {
                    target_y = (top + ly - 16.0).max(top - crate::layout::GAP);
                }
            }
        }
        self.y = target_y;
        self.center_x_on(p);
    }

    /// Returns to the previous view before the last outline/link jump (`Alt+Left`).
    pub fn nav_back(&mut self) -> bool {
        let Some((x, y, z)) = self.nav_back.pop() else {
            return false;
        };
        self.nav_fwd.push((self.x, self.y, self.zoom));
        self.set_zoom_now(z);
        self.x = x;
        self.y = y;
        self.touched = true;
        self.clamp();
        true
    }

    /// Moves forward in the jump history (`Alt+Right`).
    pub fn nav_forward(&mut self) -> bool {
        let Some((x, y, z)) = self.nav_fwd.pop() else {
            return false;
        };
        self.nav_back.push((self.x, self.y, self.zoom));
        self.set_zoom_now(z);
        self.x = x;
        self.y = y;
        self.touched = true;
        self.clamp();
        true
    }

    /// Updates the known viewport size before calling `restore_view` or `fit_*`.
    pub fn set_viewport(&mut self, w: u32, h: u32) {
        self.w = w.max(1);
        self.h = h.max(1);
    }

    /// Restores a previously saved `(page, scroll_y, zoom)` view position.
    pub fn restore_view(&mut self, page: usize, y: f64, zoom: f64) {
        if self.layout.is_empty() {
            return;
        }
        // Self-heal bogus tiny zoom values saved before viewport initialization.
        if !zoom.is_finite() || (zoom <= MIN_ZOOM + 1e-6 && y < 0.0) {
            return;
        }
        if zoom >= MIN_ZOOM && zoom <= MAX_ZOOM {
            self.set_zoom_now(zoom);
        }
        let p = page.min(self.layout.len() - 1);
        self.touched = true;
        self.fitted = true;
        if y.is_finite() && y >= 0.0 {
            self.y = y;
            self.center_x_on(p);
        } else {
            self.goto_page(p);
        }
    }

    /// Renders a single page synchronously at `dpi` into tightly packed RGBA bytes
    /// (top-down, opaque white background) for native printing.
    pub fn render_page_rgba(&self, page: usize, dpi: f64) -> Option<(u32, u32, Vec<u8>)> {
        let doc = &self.engine.shared.doc;
        let pg = doc.page(page).ok()?;
        let zoom = (dpi / 72.0).clamp(0.5, 6.0);
        let list = motor::render::build_display_list(doc, &pg).ok()?;
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        let pix = motor::render::render_page_parallel(&list, &pg, zoom, 512, threads);
        Some((pix.width, pix.height, pix.data))
    }

    // ------------------------------------------------------------------
    // Texto: coordenadas, búsqueda y selección
    // ------------------------------------------------------------------

    /// Página y punto (coordenadas PDF) bajo un punto de la pantalla.
    pub fn page_point(&self, sx: f64, sy: f64) -> Option<(usize, Pt)> {
        if self.layout.is_empty() {
            return None;
        }
        let z = self.zoom;
        let i = self.layout.page_at_point(self.x + sx / z, self.y + sy / z);
        let (px, py, pw, ph) = self.layout.rect(i);
        let (lx, ly) = (sx - (px - self.x) * z, sy - (py - self.y) * z);
        if lx < -8.0 || ly < -8.0 || lx > pw * z + 8.0 || ly > ph * z + 8.0 {
            return None;
        }
        let page = self.engine.shared.doc.page(i).ok()?;
        let (m, _, _) = motor::render::page_matrix(&page, z);
        let (x, y) = m.invert()?.apply(lx, ly);
        Some((i, Pt::new(x as f32, y as f32)))
    }

    /// Caja en pantalla de un cuadrilátero de la página `i`.
    fn screen_box(&self, i: usize, q: &[Pt; 4]) -> Option<(f64, f64, f64, f64)> {
        let z = self.zoom;
        let (px, py, _, _) = self.layout.rect(i);
        let page = self.engine.shared.doc.page(i).ok()?;
        let (m, _, _) = motor::render::page_matrix(&page, z);
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for p in q {
            let (x, y) = m.apply(p.x as f64, p.y as f64);
            let (x, y) = (x + (px - self.x) * z, y + (py - self.y) * z);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        Some((x0, y0, x1, y1))
    }

    /// Empieza a buscar (vacío = quitar la búsqueda).
    pub fn search(&mut self, query: &str) {
        if query.trim().is_empty() {
            self.search = None;
            return;
        }
        let from = self.current_page();
        self.search = Some(Search::start(
            &self.engine.shared,
            &self.texts,
            &self.search_cancel,
            query,
            from,
            self.notify.clone(),
        ));
    }

    pub fn clear_search(&mut self) {
        self.search = None;
    }

    /// (resultados, número del actual, ¿terminada?, páginas revisadas, total).
    pub fn search_status(&self) -> Option<(usize, Option<usize>, bool, usize, usize)> {
        let s = self.search.as_ref()?;
        Some((
            s.count(),
            s.current_index(),
            s.done.load(std::sync::atomic::Ordering::Acquire),
            s.scanned.load(std::sync::atomic::Ordering::Relaxed),
            s.total_pages,
        ))
    }

    /// Va al resultado siguiente (o anterior) y lo muestra.
    pub fn search_step(&mut self, forward: bool) {
        let page = self.current_page();
        let Some(s) = self.search.as_mut() else { return };
        let Some((p, i)) = s.step(forward, page) else {
            return;
        };
        let quad = {
            let h = s.hits.lk();
            h.iter()
                .find(|(pp, _)| *pp == p)
                .and_then(|(_, m)| m.get(i))
                .and_then(|m| m.quads.first().copied())
        };
        if let Some(q) = quad {
            self.reveal(p, &q);
        }
    }

    /// Desplaza la vista para que se vea un rectángulo de la página `i`.
    fn reveal(&mut self, i: usize, q: &[Pt; 4]) {
        self.touched = true;
        let Some((x0, y0, x1, y1)) = self.screen_box(i, q) else {
            return;
        };
        let (w, h) = (self.w as f64, self.h as f64);
        let margin = 60.0;
        if x0 >= margin && x1 <= w - margin && y0 >= margin && y1 <= h - margin {
            return;
        }
        let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        self.x += (cx - w / 2.0) / self.zoom;
        self.y += (cy - h / 2.0) / self.zoom;
        self.clamp();
    }

    /// ¿Hay texto bajo este punto de la pantalla? (para el cursor de texto)
    pub fn over_text(&self, sx: f64, sy: f64) -> bool {
        let Some((i, p)) = self.page_point(sx, sy) else {
            return false;
        };
        let Some(t) = self.texts.get(i) else {
            return false;
        };
        t.char_near(p, 8.0).is_some()
    }

    /// Página y punto PDF bajo un punto de la pantalla, aunque caiga fuera
    /// de la hoja (entre páginas): para arrastrar una selección.
    fn page_point_any(&self, sx: f64, sy: f64) -> Option<(usize, Pt)> {
        if self.layout.is_empty() {
            return None;
        }
        let z = self.zoom;
        let i = self.layout.page_at_point(self.x + sx / z, self.y + sy / z);
        let (px, py, _, _) = self.layout.rect(i);
        let (lx, ly) = (sx - (px - self.x) * z, sy - (py - self.y) * z);
        let page = self.engine.shared.doc.page(i).ok()?;
        let (m, _, _) = motor::render::page_matrix(&page, z);
        let (x, y) = m.invert()?.apply(lx, ly);
        Some((i, Pt::new(x as f32, y as f32)))
    }

    /// Empieza una selección si el punto está sobre texto (true) o la quita.
    pub fn select_start(&mut self, sx: f64, sy: f64) -> bool {
        self.selection = None;
        let Some((i, p)) = self.page_point(sx, sy) else {
            return false;
        };
        // Load page text synchronously on demand if background prefetch hasn't finished yet.
        let Some(t) = self.texts.load(&self.engine.shared.doc, i) else {
            return false;
        };
        // `max_dist` is in PDF points (dx + dy*3): 10 pt allows starting a drag right next to a word
        // or inside a space between words while keeping real page margins available for drag-panning.
        let Some(c) = t.caret_near(p, 10.0) else {
            return false;
        };
        self.selection = Some(Selection {
            anchor: (i, c),
            head: (i, c),
        });
        true
    }

    /// Extiende la selección hasta el punto (puede pasar a otras páginas).
    pub fn select_to(&mut self, sx: f64, sy: f64) {
        let Some(sel) = self.selection else { return };
        let Some((i, p)) = self.page_point_any(sx, sy) else {
            return;
        };
        let Some(t) = self.texts.load(&self.engine.shared.doc, i) else {
            return;
        };
        if t.chars.is_empty() {
            // Página sin texto: la selección llega hasta su principio o su final.
            let c = if (i, 0) < sel.anchor { usize::MAX } else { 0 };
            self.selection = Some(Selection {
                head: (i, c),
                ..sel
            });
            return;
        }
        if let Some(c) = t.caret_near(p, f32::MAX) {
            self.selection = Some(Selection {
                head: (i, c),
                ..sel
            });
        }
    }

    /// Selects the word under screen coordinates `(sx, sy)` (for double-click selection).
    pub fn select_word_at(&mut self, sx: f64, sy: f64) -> bool {
        let Some((page, p)) = self.page_point(sx, sy) else {
            return false;
        };
        let Some(t) = self.texts.load(&self.engine.shared.doc, page) else {
            return false;
        };
        let Some(idx) = t.char_near(p, 10.0) else {
            return false;
        };
        if idx >= t.chars.len() {
            return false;
        }
        let line = t.chars[idx].line;
        let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '-' || c == '\'' || c == '’';
        let target_word = is_word(t.chars[idx].c);
        let mut a = idx;
        while a > 0
            && t.chars[a - 1].line == line
            && t.chars[a - 1].c != '\n'
            && is_word(t.chars[a - 1].c) == target_word
            && (!target_word || !t.chars[a - 1].c.is_whitespace())
        {
            if !target_word && t.chars[a - 1].c.is_whitespace() != t.chars[idx].c.is_whitespace() {
                break;
            }
            a -= 1;
        }
        let mut b = idx + 1;
        while b < t.chars.len()
            && t.chars[b].line == line
            && t.chars[b].c != '\n'
            && is_word(t.chars[b].c) == target_word
            && (!target_word || !t.chars[b].c.is_whitespace())
        {
            if !target_word && t.chars[b].c.is_whitespace() != t.chars[idx].c.is_whitespace() {
                break;
            }
            b += 1;
        }
        if a < b {
            self.selection = Some(Selection {
                anchor: (page, a),
                head: (page, b),
            });
            true
        } else {
            false
        }
    }

    /// Returns the text line `(page, start_char, end_char, screen_box)` under
    /// screen coordinates `(sx, sy)` for 1-click existing text editing.
    pub fn text_line_at(&self, sx: f64, sy: f64) -> Option<(usize, usize, usize, (f64, f64, f64, f64))> {
        let (page, p) = self.page_point(sx, sy)?;
        let t = self.texts.load(&self.engine.shared.doc, page)?;
        let idx = t.char_near(p, 8.0)?;
        if idx >= t.chars.len() {
            return None;
        }
        let line = t.chars[idx].line;
        let mut a = idx;
        while a > 0 && t.chars[a - 1].line == line && t.chars[a - 1].c != '\n' {
            a -= 1;
        }
        let mut b = idx + 1;
        while b < t.chars.len() && t.chars[b].line == line && t.chars[b].c != '\n' {
            b += 1;
        }
        while a < b && t.chars[a].c.is_whitespace() {
            a += 1;
        }
        while b > a && t.chars[b - 1].c.is_whitespace() {
            b -= 1;
        }
        if a >= b {
            return None;
        }
        let mut bx: Option<(f64, f64, f64, f64)> = None;
        for q in t.range_quads(a, b) {
            if let Some(r) = self.screen_box(page, &q) {
                bx = Some(match bx {
                    None => r,
                    Some(o) => (o.0.min(r.0), o.1.min(r.1), o.2.max(r.2), o.3.max(r.3)),
                });
            }
        }
        Some((page, a, b, bx?))
    }

    /// Selects the entire text line under `(sx, sy)` and returns its editable text.
    pub fn select_line_at(&mut self, sx: f64, sy: f64) -> Option<String> {
        let (page, a, b, _) = self.text_line_at(sx, sy)?;
        self.selection = Some(Selection {
            anchor: (page, a),
            head: (page, b),
        });
        self.editable_selection()
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    pub fn has_selection(&self) -> bool {
        self.selection.is_some_and(|s| !s.is_empty())
    }

    /// Selecciona todo el documento.
    pub fn select_all(&mut self) {
        let n = self.layout.len();
        if n > 0 {
            self.selection = Some(Selection {
                anchor: (0, 0),
                head: (n - 1, usize::MAX),
            });
        }
    }

    /// Copia en segundo plano: extrae el texto de todas las páginas
    /// seleccionadas (en paralelo) y llama a `done(texto, páginas)`.
    /// Con un documento enorme la ventana sigue respondiendo.
    pub fn copy_selection(&self, done: Box<dyn FnOnce(String, usize) + Send>) {
        let Some(sel) = self.selection.filter(|s| !s.is_empty()) else {
            return;
        };
        let (s, e) = sel.ordered();
        let (first, last) = (s.0, e.0);
        let shared = self.engine.shared.clone();
        let texts = self.texts.clone();
        std::thread::spawn(move || {
            let n = last - first + 1;
            let parts: Vec<std::sync::Mutex<String>> =
                (0..n).map(|_| std::sync::Mutex::new(String::new())).collect();
            let next = std::sync::atomic::AtomicUsize::new(0);
            let threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .min(n);
            std::thread::scope(|sc| {
                for _ in 0..threads {
                    sc.spawn(|| loop {
                        let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if k >= n {
                            break;
                        }
                        let p = first + k;
                        let Some((a, b)) = sel.page_range(p) else { continue };
                        // Lo guardado se reaprovecha; lo demás no se guarda.
                        let t = texts.get(p).or_else(|| {
                            let pg = shared.doc.page(p).ok()?;
                            motor::render::extract_text(&shared.doc, &pg).ok().map(Arc::new)
                        });
                        if let Some(t) = t {
                            *parts[k].lk() = t.range_text(a, b);
                        }
                    });
                }
            });
            let text = parts
                .into_iter()
                .map(|m| m.into_inner().unwrap())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            done(text, n);
        });
    }

    /// Pinta resaltados (búsqueda y selección) de las páginas visibles.
    fn draw_text_overlays(&self, fb: &mut [u32], stride: usize, fw: usize, fh: usize, first: usize, last: usize) {
        if let Some(s) = &self.search {
            let h = s.hits.lk();
            for (p, ms) in h.iter().filter(|(p, _)| (first..=last).contains(p)) {
                for (k, m) in ms.iter().enumerate() {
                    let cur = s.current == Some((*p, k));
                    let (c, a) = if cur { HIT_CURRENT } else { HIT };
                    for q in &m.quads {
                        if let Some(b) = self.screen_box(*p, q) {
                            tint(fb, stride, fw, fh, b, c, a);
                        }
                    }
                }
            }
        }
        if let Some(sel) = self.selection {
            for p in first..=last {
                let (Some((a, b)), Some(t)) = (sel.page_range(p), self.texts.get(p)) else {
                    continue;
                };
                for q in t.range_quads(a, b) {
                    if let Some(bx) = self.screen_box(p, &q) {
                        tint(fb, stride, fw, fh, bx, SELECT.0, SELECT.1);
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Edición
    // ------------------------------------------------------------------

    /// Selecciona el resultado actual de la búsqueda (para cambiarlo).
    pub fn select_search_hit(&mut self) -> bool {
        let Some(s) = &self.search else { return false };
        let Some((p, i)) = s.current else { return false };
        let range = {
            let h = s.hits.lk();
            h.iter()
                .find(|(pp, _)| *pp == p)
                .and_then(|(_, m)| m.get(i))
                .map(|m| (m.start, m.end))
        };
        let Some((a, b)) = range else { return false };
        // El texto de esa página hace falta para editar.
        self.texts.load(&self.engine.shared.doc, p);
        self.selection = Some(Selection {
            anchor: (p, a),
            head: (p, b),
        });
        true
    }

    /// El texto que sale al pintar cada página va directo a la caché de
    /// texto (buscar, seleccionar, medir no tienen que volver a leerla).
    fn connect_texts(&self) {
        let texts = Arc::downgrade(&self.texts);
        self.engine.shared.set_text_sink(Box::new(move |page, t| {
            if let Some(c) = texts.upgrade() {
                c.insert(page, t);
            }
        }));
    }

    fn with_fields(mut self) -> Viewer {
        self.signed = motor::forms::is_signed(&self.engine.shared.doc);
        self.connect_texts();
        self.fields = motor::forms::fields(&self.engine.shared.doc);
        self.outlines = motor::nav::outlines(&self.engine.shared.doc);
        let d = &self.engine.shared.doc;
        self.page_ids = (0..d.page_count()).filter_map(|i| d.page(i).ok().map(|p| p.id)).collect();
        self
    }

    // ------------------------------------------------------------------
    // Formularios
    // ------------------------------------------------------------------

    pub fn form_fields(&self) -> &[motor::forms::Field] {
        &self.fields
    }

    /// Campo y widget bajo un punto de la pantalla (solo los editables).
    pub fn field_at(&self, sx: f64, sy: f64) -> Option<(usize, usize)> {
        if self.fields.is_empty() {
            return None;
        }
        let (page, p) = self.page_point(sx, sy)?;
        let (x, y) = (p.x as f64, p.y as f64);
        for (fi, f) in self.fields.iter().enumerate() {
            if f.read_only || matches!(f.kind, motor::forms::FieldKind::Button | motor::forms::FieldKind::Signature | motor::forms::FieldKind::Other) {
                continue;
            }
            for (wi, w) in f.widgets.iter().enumerate() {
                let r = w.rect;
                if w.page == Some(page) && x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3] {
                    return Some((fi, wi));
                }
            }
        }
        None
    }

    /// Caja en pantalla de un widget.
    pub fn widget_box(&self, fi: usize, wi: usize) -> Option<(f64, f64, f64, f64)> {
        let w = self.fields.get(fi)?.widgets.get(wi)?;
        let page = w.page?;
        let r = w.rect;
        let q = [
            Pt::new(r[0] as f32, r[1] as f32),
            Pt::new(r[2] as f32, r[1] as f32),
            Pt::new(r[2] as f32, r[3] as f32),
            Pt::new(r[0] as f32, r[3] as f32),
        ];
        self.screen_box(page, &q)
    }

    /// Rellena campos (con deshacer).
    pub fn fill_fields(&mut self, changes: &[(motor::ObjRef, motor::forms::Value)]) -> motor::Result<()> {
        self.fill_fields_styled(changes, None, false)
    }

    /// Rellena campos con letra de `size` puntos (`None`: la del campo) y en
    /// negrita si `bold`.
    pub fn fill_fields_styled(&mut self, changes: &[(motor::ObjRef, motor::forms::Value)], size: Option<f64>, bold: bool) -> motor::Result<()> {
        let bytes = motor::forms::fill_styled(&self.engine.shared.doc, changes, size, bold)?;
        self.apply_bytes(bytes, Scope::AllAnnotations)
    }

    /// Pinta el tinte de los campos rellenables visibles.
    fn draw_fields(&self, fb: &mut [u32], stride: usize, fw: usize, fh: usize, first: usize, last: usize) {
        for (fi, f) in self.fields.iter().enumerate() {
            if f.read_only || matches!(f.kind, motor::forms::FieldKind::Button | motor::forms::FieldKind::Signature | motor::forms::FieldKind::Other) {
                continue;
            }
            for (wi, w) in f.widgets.iter().enumerate() {
                if w.page.is_some_and(|p| (first..=last).contains(&p)) {
                    if let Some(b) = self.widget_box(fi, wi) {
                        tint(fb, stride, fw, fh, b, FIELD_TINT.0, FIELD_TINT.1);
                    }
                }
            }
        }
    }

    /// Caja en pantalla de la parte visible de la selección.
    pub fn selection_box(&self) -> Option<(f64, f64, f64, f64)> {
        let sel = self.selection.filter(|s| !s.is_empty())?;
        if self.layout.is_empty() {
            return None;
        }
        let vis = self.layout.visible_pages(self.y, self.y + self.h as f64 / self.zoom);
        let (first, last) = (*vis.start(), *vis.end());
        let mut bx: Option<(f64, f64, f64, f64)> = None;
        for p in first..=last {
            let (Some((a, b)), Some(t)) = (sel.page_range(p), self.texts.get(p)) else {
                continue;
            };
            for q in t.range_quads(a, b) {
                if let Some(r) = self.screen_box(p, &q) {
                    bx = Some(match bx {
                        None => r,
                        Some(o) => (o.0.min(r.0), o.1.min(r.1), o.2.max(r.2), o.3.max(r.3)),
                    });
                }
            }
        }
        let b = bx?;
        // Solo si se ve algo de ella.
        (b.2 > 0.0 && b.3 > 0.0 && b.0 < self.w as f64 && b.1 < self.h as f64).then_some(b)
    }

    /// Texto seleccionado (hasta 4 páginas) en el hilo actual: para buscarlo.
    /// Number of pages covered by the active selection, if any.
    pub fn selection_page_span(&self) -> Option<usize> {
        let sel = self.selection.filter(|s| !s.is_empty())?;
        let (s, e) = sel.ordered();
        Some(e.0 - s.0 + 1)
    }

    pub fn selection_text_now(&self) -> Option<String> {
        let sel = self.selection.filter(|s| !s.is_empty())?;
        let (s, e) = sel.ordered();
        let mut parts = Vec::new();
        for p in s.0..=e.0.min(s.0 + 3) {
            let t = self.texts.load(&self.engine.shared.doc, p)?;
            if let Some((a, b)) = sel.page_range(p) {
                let chunk = t.range_text(a, b);
                if !chunk.is_empty() {
                    parts.push(chunk);
                }
            }
        }
        Some(parts.join("\n\n"))
    }

    /// Resalta en amarillo el texto seleccionado (anotación de resaltado).
    pub fn highlight_selection(&mut self) -> motor::Result<()> {
        self.markup_selection(Markup::Highlight)
    }

    /// Texto seleccionado si está en una sola página (lo que se puede editar).
    pub fn editable_selection(&self) -> Option<String> {
        let sel = self.selection.filter(|s| !s.is_empty())?;
        let (s, e) = sel.ordered();
        if s.0 != e.0 {
            return None;
        }
        let t = self.texts.get(s.0)?;
        Some(t.range_text(s.1, e.1.min(t.chars.len())))
    }

    /// Cambia el texto seleccionado por `new_text`.
    pub fn edit_selection(&mut self, new_text: &str) -> motor::Result<motor::edit::EditKind> {
        let sel = self
            .selection
            .filter(|s| !s.is_empty())
            .ok_or_else(|| motor::Error::invalid(crate::i18n::pick("no text selected", "no hay texto seleccionado", "kein Text ausgewählt", "aucun texte sélectionné", "nenhum texto selecionado", "nessun testo selezionato")))?;
        let (s, e) = sel.ordered();
        if s.0 != e.0 {
            return Err(motor::Error::Unsupported(
                crate::i18n::pick("editing text across several pages at once", "editar texto de varias páginas a la vez", "Text auf mehreren Seiten gleichzeitig bearbeiten", "modifier du texte sur plusieurs pages à la fois", "editar texto de várias páginas ao mesmo tempo", "modificare testo su più pagine insieme").into(),
            ));
        }
        let page = s.0;
        let len = self.texts.get(page).map(|t| t.chars.len()).unwrap_or(usize::MAX);
        let doc = &self.engine.shared.doc;
        let r = motor::edit::replace_text(doc, page, s.1, e.1.min(len), new_text)?;
        self.apply_bytes(r.bytes, Scope::Content(vec![page]))?;
        Ok(r.kind)
    }

    pub fn can_undo(&self) -> bool {
        !self.history.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_history.is_empty()
    }

    /// Deshace la última edición (guardando el delta ligero para poder rehacer).
    pub fn undo(&mut self) -> motor::Result<()> {
        let Some(prev) = self.history.pop() else {
            return Ok(());
        };
        let (bytes, redo_data) = {
            let cur = self.engine.shared.doc.data();
            match &prev.data {
                UndoData::Prefix(n) => {
                    let n = (*n).min(cur.len());
                    (cur[..n].to_vec(), RedoData::Suffix(Arc::new(cur[n..].to_vec())))
                }
                UndoData::Full(b) => (b.as_ref().clone(), RedoData::Full(Arc::new(cur.to_vec()))),
            }
        };
        let cur_rev = self.rev;
        let scope = prev.scope.clone();
        if let Err(e) = self.replace_document(bytes, scope.clone()) {
            self.history.push(prev);
            return Err(e);
        }
        self.redo_history.push(Redo {
            data: redo_data,
            scope,
            rev: cur_rev,
        });
        if self.redo_history.len() > UNDO_LEVELS {
            self.redo_history.remove(0);
        }
        self.rev = prev.rev;
        self.edits += 1;
        self.dirty = self.rev != self.saved_rev;
        Ok(())
    }

    /// Rehace la última edición deshecha.
    pub fn redo(&mut self) -> motor::Result<()> {
        let Some(next) = self.redo_history.pop() else {
            return Ok(());
        };
        let (bytes, undo_data) = {
            let cur = self.engine.shared.doc.data();
            match &next.data {
                RedoData::Suffix(delta) => {
                    let mut out = Vec::with_capacity(cur.len() + delta.len());
                    out.extend_from_slice(cur);
                    out.extend_from_slice(delta);
                    (out, UndoData::Prefix(cur.len()))
                }
                RedoData::Full(b) => (b.as_ref().clone(), UndoData::Full(Arc::new(cur.to_vec()))),
            }
        };
        let cur_rev = self.rev;
        let scope = next.scope.clone();
        if let Err(e) = self.replace_document(bytes, scope.clone()) {
            self.redo_history.push(next);
            return Err(e);
        }
        self.history.push(Undo {
            data: undo_data,
            scope,
            rev: cur_rev,
        });
        if self.history.len() > UNDO_LEVELS {
            self.history.remove(0);
        }
        self.rev = next.rev;
        self.edits += 1;
        self.dirty = self.rev != self.saved_rev;
        Ok(())
    }

    /// Páginas visibles que no se pudieron mostrar (el PDF tiene un error en
    /// ellas) y su caja en pantalla.
    pub fn failed_pages(&self) -> Vec<(usize, (f64, f64, f64, f64))> {
        if self.layout.is_empty() {
            return Vec::new();
        }
        let z = self.zoom;
        let vis = self.layout.visible_pages(self.y, self.y + self.h as f64 / z);
        let (first, last) = (*vis.start(), *vis.end());
        (first..=last)
            .filter(|&i| self.engine.shared.is_failed(i))
            .map(|i| {
                let (px, py, pw, ph) = self.layout.rect(i);
                let (x0, y0) = ((px - self.x) * z, (py - self.y) * z);
                (i, (x0, y0, x0 + pw * z, y0 + ph * z))
            })
            .collect()
    }

    /// El PDF lleva firma digital.
    pub fn is_signed(&self) -> bool {
        self.signed
    }

    /// Qué preguntar antes de la primera edición de un PDF firmado (true =
    /// seguir editando).
    pub fn set_edit_confirm(&mut self, f: Box<dyn FnMut() -> bool>) {
        self.confirm_edit = Some(f);
    }

    /// Dónde guardar las copias de seguridad al sobrescribir un PDF.
    pub fn set_backup_dir(&mut self, dir: Option<std::path::PathBuf>) {
        self.backup_dir = dir;
    }

    /// Copia de seguridad que dejó el último guardado (si la hubo).
    pub fn last_backup(&self) -> Option<&Path> {
        self.last_backup.as_deref()
    }

    /// Número de ediciones (para saber si hay algo nuevo que autoguardar).
    pub fn edit_count(&self) -> u64 {
        self.edits
    }

    /// El documento tal como está ahora (para autoguardarlo).
    pub fn document_data(&self) -> &[u8] {
        self.engine.shared.doc.data()
    }

    /// Carga una versión recuperada del documento (trabajo sin guardar de
    /// una sesión que se cerró de golpe). Queda como cambio sin guardar y se
    /// puede deshacer para volver al fichero tal como estaba.
    pub fn load_recovered(&mut self, bytes: Vec<u8>) -> motor::Result<()> {
        self.apply_bytes(bytes, Scope::All)
    }

    /// Memoria que ocupa el historial de deshacer (solo las copias completas;
    /// los recortes no ocupan nada).
    pub fn undo_memory(&self) -> usize {
        self.history
            .iter()
            .map(|u| match &u.data {
                UndoData::Full(b) => b.len(),
                UndoData::Prefix(_) => 0,
            })
            .sum()
    }

    /// Tamaño del PDF tal como está ahora en memoria.
    pub fn document_bytes(&self) -> usize {
        self.engine.shared.doc.data().len()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Revisión actual del documento (cambia en cada edición, deshacer o rehacer).
    pub fn rev(&self) -> u64 {
        self.rev
    }

    /// Instantánea de los bytes actuales del PDF para guardarlo en segundo plano
    /// sin bloquear el hilo de interfaz.
    pub fn save_snapshot(&self) -> (u64, Vec<u8>, Option<std::path::PathBuf>) {
        (
            self.rev,
            self.engine.shared.doc.data().to_vec(),
            self.backup_dir.clone(),
        )
    }

    /// Registra que una revisión ya quedó escrita en disco desde un hilo en segundo plano.
    pub fn mark_saved_rev(&mut self, rev: u64, backup: Option<std::path::PathBuf>) {
        if backup.is_some() {
            self.last_backup = backup;
        }
        self.saved_rev = rev;
        self.dirty = self.rev != self.saved_rev;
    }

    /// Guarda el documento (con sus cambios) en `path`, de forma segura:
    /// primero en un fichero temporal y después se sustituye el original.
    pub fn save_to(&mut self, path: &Path) -> std::io::Result<()> {
        // Disco forzado, comprobación, copia de seguridad y sustitución de una
        // vez (ver guardar.rs): pase lo que pase, no se pierde nada.
        let data = self.engine.shared.doc.data();
        let r = crate::guardar::guardar(path, data, self.backup_dir.as_deref())?;
        self.last_backup = r.copia;
        self.saved_rev = self.rev;
        self.dirty = false;
        // Si se ha guardado con otro nombre, a partir de ahora es ese.
        if let Some(n) = path.file_name() {
            self.title = n.to_string_lossy().into_owned();
        }
        Ok(())
    }

    /// Cambia el documento por otra versión (tras editar o deshacer) sin
    /// mover la vista: mismas páginas, mismo zoom y posición, mismas capas.
    /// Reloads the PDF from `path` (e.g. after external LaTeX recompilation),
    /// preserving the current zoom and scroll position clamped to the updated
    /// document bounds. Leaves the current view intact if the file cannot yet
    /// be parsed (for example, while an external compiler is mid-write).
    pub fn reload_from_disk(&mut self, path: &Path, password: &[u8]) -> motor::Result<()> {
        let doc = Document::open_with_password(path, password)?;
        let saved_x = self.x;
        let saved_y = self.y;
        let saved_zoom = self.zoom;
        let saved_settled = self.settled;
        let signed = motor::forms::is_signed(&doc);
        self.replace_doc(doc, Scope::All)?;
        self.zoom = saved_zoom;
        self.settled = saved_settled;
        self.set_scroll_x(saved_x);
        self.set_scroll_y(saved_y);
        self.history.clear();
        self.redo_history.clear();
        self.dirty = false;
        self.saved_rev = self.rev;
        self.edits = 0;
        self.signed = signed;
        self.edit_ok = false;
        *self.measure_cache.lk() = None;
        if let Some(n) = path.file_name() {
            self.title = n.to_string_lossy().into_owned();
        }
        Ok(())
    }

    fn replace_document(&mut self, bytes: Vec<u8>, scope: Scope) -> motor::Result<()> {
        let doc = Document::from_bytes(bytes)?;
        self.replace_doc(doc, scope)
    }

    fn replace_doc(&mut self, doc: Document, scope: Scope) -> motor::Result<()> {
        // La visibilidad de las capas que el usuario cambió.
        let old_layers = self.engine.shared.doc.layers();
        for l in &old_layers {
            if l.visible != l.default_visible {
                doc.set_layer_visible(l.id, l.visible);
            }
        }
        // Las anotaciones nunca cambian el número ni el tamaño de las páginas:
        // evitar releer todas las páginas ahorra trabajo e impide disparar un
        // relayout/Scope::All accidental si los tamaños en segundo plano aún no llegaron.
        let (relayout, sizes) = if matches!(scope, Scope::Annotations(_) | Scope::AllAnnotations)
            && doc.page_count() == self.layout.sizes.len()
        {
            (false, Vec::new())
        } else {
            let sizes: Vec<(f64, f64)> = (0..doc.page_count())
                .map(|i| doc.page(i).map(|p| p.size()).unwrap_or((612.0, 792.0)))
                .collect();
            let relayout = sizes != self.layout.sizes;
            (relayout, sizes)
        };
        let scope = if relayout { Scope::All } else { scope };
        let n2 = self.notify.clone();
        // Se conserva el mismo pool de hilos y todo lo ya interpretado y pintado
        // que la edición no toca: al anotar en un plano no se vuelve a leer la hoja
        // ni se crean hilos nuevos.
        self.engine.replace(doc, &scope, Box::new(move || n2()));
        if relayout {
            let p = self.current_page();
            let mode = self.layout.mode;
            self.layout = Layout::with_mode(sizes, mode);
            self.sizes_rx = None;
            if !self.layout.is_empty() {
                self.goto_page(p.min(self.layout.len() - 1));
            }
        }
        if matches!(scope, Scope::All) || relayout {
            self.outlines = motor::nav::outlines(&self.engine.shared.doc);
            self.links.lk().clear();
        } else if let Scope::Annotations(pages) = &scope {
            let mut l = self.links.lk();
            for &p in pages {
                l.remove(&p);
            }
        }
        // El texto solo cambia si cambió el dibujo de alguna página.
        if matches!(scope, Scope::Content(_) | Scope::All) {
            self.texts = Arc::new(TextCache::new());
        }
        self.connect_texts();
        if !matches!(scope, Scope::Annotations(_)) || !self.fields.is_empty() {
            self.fields = motor::forms::fields(&self.engine.shared.doc);
        }
        match &scope {
            Scope::Annotations(pages) | Scope::Content(pages) => {
                let mut a = self.annots.lk();
                for &p in pages {
                    a.remove(&p);
                }
            }
            Scope::AllAnnotations | Scope::All => self.annots.lk().clear(),
        }
        // El análisis para medir sigue valiendo si las hojas son las mismas
        // (añadir una anotación nunca cambia el árbol de páginas); si se han
        // reordenado, borrado o girado, se rehace.
        if !matches!(scope, Scope::Annotations(_) | Scope::AllAnnotations) || relayout {
            let ids: Vec<motor::ObjRef> =
                (0..self.engine.shared.doc.page_count()).filter_map(|i| self.engine.shared.doc.page(i).ok().map(|p| p.id)).collect();
            if ids != self.page_ids || relayout || scope == Scope::All {
                self.measures.lk().clear();
                self.scan_gen.fetch_add(1, Ordering::SeqCst);
            } else if let Scope::Content(pages) = &scope {
                let mut m = self.measures.lk();
                for p in pages {
                    m.remove(p);
                }
                self.scan_gen.fetch_add(1, Ordering::SeqCst);
            }
            self.page_ids = ids;
        }
        if !matches!(scope, Scope::Annotations(_) | Scope::AllAnnotations) {
            self.page_layers.clear();
        }
        self.selection = None;
        self.old_gen = None;
        self.sharp = false;
        if let Some(q) = self.search.as_ref().map(|s| s.query.clone()) {
            self.search(&q);
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Organizar páginas
    // ------------------------------------------------------------------

    /// Sustituye el documento por una versión modificada (con deshacer).
    /// `scope` = qué ha tocado la edición (para conservar lo demás).
    fn apply_bytes(&mut self, bytes: Vec<u8>, scope: Scope) -> motor::Result<()> {
        // PDF firmado: la primera edición se confirma (puede invalidar la firma).
        if self.signed && !self.edit_ok {
            let ok = self.confirm_edit.as_mut().map(|f| f()).unwrap_or(true);
            if !ok {
                return Err(motor::Error::invalid(crate::i18n::pick("cancelled (the PDF is digitally signed)", "cancelado (el PDF está firmado digitalmente)", "abgebrochen (das PDF ist digital signiert)", "annulé (le PDF est signé numériquement)", "cancelado (o PDF está assinado digitalmente)", "annullato (il PDF è firmato digitalmente)")));
            }
            self.edit_ok = true;
        }
        let old = self.engine.shared.doc.data();
        // Lo normal: la edición solo añadió al final; deshacer = recortar.
        let data = if bytes.len() > old.len() && bytes[..old.len()] == *old {
            UndoData::Prefix(old.len())
        } else {
            UndoData::Full(Arc::new(old.to_vec()))
        };
        self.replace_document(bytes, scope.clone())?;
        let prev_rev = self.rev;
        self.next_rev += 1;
        self.rev = self.next_rev;
        self.edits += 1;
        self.redo_history.clear();
        self.history.push(Undo { data, scope, rev: prev_rev });
        if self.history.len() > UNDO_LEVELS {
            self.history.remove(0);
        }
        self.dirty = self.rev != self.saved_rev;
        Ok(())
    }

    /// Escribe texto en la página `page` con la esquina superior izquierda en `at`.
    pub fn add_text(&mut self, page: usize, at: Pt, text: &str, size: f64) -> motor::Result<()> {
        self.add_text_colored(page, at, text, size, [0.0, 0.0, 0.0])
    }

    /// Texto libre negro con tamaño y negrita a elegir.
    pub fn add_text_styled(&mut self, page: usize, at: Pt, text: &str, size: f64, bold: bool) -> motor::Result<()> {
        self.add_text_full(page, at, text, size, [0.0, 0.0, 0.0], bold)
    }

    /// Escribe una caja de texto con color y tamaño personalizados en `page`,
    /// actualizando los mosaicos tocados al instante (sin parpadeos).
    pub fn add_text_colored(
        &mut self,
        page: usize,
        at: Pt,
        text: &str,
        size: f64,
        rgb: [f32; 3],
    ) -> motor::Result<()> {
        self.add_text_full(page, at, text, size, rgb, false)
    }

    fn add_text_full(&mut self, page: usize, at: Pt, text: &str, size: f64, rgb: [f32; 3], bold: bool) -> motor::Result<()> {
        let old_av = self.engine.shared.annot_version(page);
        let was_plain = self.engine.shared.annots_empty(page) == Some(true);
        let b = motor::annot::add_free_text_styled(&self.engine.shared.doc, page, at, text, size, rgb, bold)?;
        self.apply_bytes(b, Scope::Annotations(vec![page]))?;
        if let Some(a) = self.annotations(page).last() {
            let r = a.rect;
            let corners = [Pt::new(r[0] as f32, r[1] as f32), Pt::new(r[2] as f32, r[3] as f32)];
            self.refresh_stroke_tiles(page, &corners, size.max(8.0), old_av, was_plain);
        }
        Ok(())
    }

    /// Sustituye una caja de texto existente en un solo paso de deshacer.
    pub fn replace_free_text(
        &mut self,
        page: usize,
        old_id: motor::ObjRef,
        at: Pt,
        text: &str,
        size: f64,
        rgb: [f32; 3],
    ) -> motor::Result<()> {
        let old_av = self.engine.shared.annot_version(page);
        let was_plain = self.engine.shared.annots_empty(page) == Some(true);
        let old_rect = self
            .annotations(page)
            .iter()
            .find(|a| a.id == old_id)
            .map(|a| a.rect);
        let del_bytes = motor::annot::delete(&self.engine.shared.doc, page, old_id)?;
        let mid_doc = Document::from_bytes(del_bytes)?;
        let final_bytes = motor::annot::add_free_text(&mid_doc, page, at, text, size, rgb)?;
        self.apply_bytes(final_bytes, Scope::Annotations(vec![page]))?;
        let mut pts = Vec::new();
        if let Some(r) = old_rect {
            pts.push(Pt::new(r[0] as f32, r[1] as f32));
            pts.push(Pt::new(r[2] as f32, r[3] as f32));
        }
        if let Some(a) = self.annotations(page).last() {
            let r = a.rect;
            pts.push(Pt::new(r[0] as f32, r[1] as f32));
            pts.push(Pt::new(r[2] as f32, r[3] as f32));
        }
        if !pts.is_empty() {
            self.refresh_stroke_tiles(page, &pts, size.max(8.0), old_av, was_plain);
        }
        Ok(())
    }

    /// Caja de texto (`FreeText`) bajo un punto de la pantalla, con margen táctil cómodo.
    pub fn free_text_at(&self, sx: f64, sy: f64) -> Option<(usize, AnnotInfo)> {
        let (page, p) = self.page_point(sx, sy)?;
        let tol = 10.0 / self.zoom;
        let (x, y) = (p.x as f64, p.y as f64);
        let list = self.annotations(page);
        list.iter()
            .filter(|a| a.subtype == "FreeText" && !a.hidden)
            .filter(|a| {
                let r = a.rect;
                x >= r[0] - tol && x <= r[2] + tol && y >= r[1] - tol && y <= r[3] + tol
            })
            .min_by(|a, b| {
                let area = |r: [f64; 4]| (r[2] - r[0]) * (r[3] - r[1]);
                area(a.rect).total_cmp(&area(b.rect))
            })
            .map(|a| (page, a.clone()))
    }

    /// Añade trazos (una firma) en coordenadas de la página.
    pub fn add_ink(&mut self, page: usize, strokes: &[Vec<Pt>], width: f64) -> motor::Result<()> {
        let b = motor::annot::add_ink(&self.engine.shared.doc, page, strokes, width, [0.06, 0.12, 0.35])?;
        self.apply_bytes(b, Scope::Annotations(vec![page]))
    }

    /// Inserts a PNG or JPEG image into `page` at `rect` (PDF page coordinates).
    pub fn add_image(&mut self, page: usize, rect: [f64; 4], img: &motor::annot::ImageData) -> motor::Result<()> {
        let b = motor::annot::add_image(&self.engine.shared.doc, page, rect, img)?;
        self.apply_bytes(b, Scope::Annotations(vec![page]))
    }

    // ------------------------------------------------------------------
    // Anotaciones
    // ------------------------------------------------------------------

    /// Anotaciones de una página (se guardan hasta el siguiente cambio).
    pub fn annotations(&self, page: usize) -> Arc<Vec<AnnotInfo>> {
        let mut c = self.annots.lk();
        c.entry(page)
            .or_insert_with(|| Arc::new(motor::annot::list(&self.engine.shared.doc, page).unwrap_or_default()))
            .clone()
    }

    /// Anotación bajo un punto de la pantalla (la más pequeña si se solapan:
    /// así se puede coger una nota dentro de un rectángulo grande).
    pub fn annot_at(&self, sx: f64, sy: f64) -> Option<(usize, AnnotInfo)> {
        let (page, p) = self.page_point(sx, sy)?;
        let tol = 4.0 / self.zoom;
        let (x, y) = (p.x as f64, p.y as f64);
        let list = self.annotations(page);
        list.iter()
            .filter(|a| a.is_markup() && !a.hidden)
            .filter(|a| {
                let r = a.rect;
                x >= r[0] - tol && x <= r[2] + tol && y >= r[1] - tol && y <= r[3] + tol
            })
            .min_by(|a, b| {
                let area = |r: [f64; 4]| (r[2] - r[0]) * (r[3] - r[1]);
                area(a.rect).total_cmp(&area(b.rect))
            })
            .map(|a| (page, a.clone()))
    }

    /// Trazo de tinta (bolígrafo, subrayador, dibujo) cuya línea pasa a menos
    /// de `radius` píxeles del punto de pantalla: para el borrador, que solo
    /// borra lo que toca (no todo lo que cae en la caja del trazo).
    pub fn ink_at(&self, sx: f64, sy: f64, radius: f64) -> Option<(usize, motor::ObjRef)> {
        let (page, p) = self.page_point(sx, sy)?;
        let tol = radius / self.zoom;
        let (x, y) = (p.x as f64, p.y as f64);
        let doc = &self.engine.shared.doc;
        let list = self.annotations(page);
        for a in list.iter().filter(|a| a.subtype == "Ink" && !a.hidden) {
            let r = a.rect;
            if x < r[0] - tol || x > r[2] + tol || y < r[1] - tol || y > r[3] + tol {
                continue;
            }
            let Ok(obj) = doc.get(a.id) else { continue };
            let Some(d) = obj.as_dict() else { continue };
            let width = d
                .get(b"BS")
                .and_then(|o| doc.resolve(o).ok())
                .and_then(|o| o.as_dict().and_then(|b| b.get(b"W")).and_then(|w| w.as_f64()))
                .unwrap_or(1.0);
            let Some(ink) = d.get(b"InkList").and_then(|o| doc.resolve(o).ok()) else { continue };
            let Some(strokes) = ink.as_array() else { continue };
            let reach = tol + width / 2.0;
            for s in strokes {
                let Some(nums) = doc.resolve(s).ok().and_then(|o| o.as_array().map(|v| v.iter().filter_map(|n| n.as_f64()).collect::<Vec<f64>>())) else {
                    continue;
                };
                let pts: Vec<(f64, f64)> = nums.chunks_exact(2).map(|c| (c[0], c[1])).collect();
                let near = match pts.len() {
                    0 => false,
                    1 => (pts[0].0 - x).hypot(pts[0].1 - y) <= reach,
                    _ => pts.windows(2).any(|w| seg_dist(w[0], w[1], (x, y)) <= reach),
                };
                if near {
                    return Some((page, a.id));
                }
            }
        }
        None
    }

    /// Caja en pantalla de una caja de la página.
    pub fn page_rect_box(&self, page: usize, r: [f64; 4]) -> Option<(f64, f64, f64, f64)> {
        let q = [
            Pt::new(r[0] as f32, r[1] as f32),
            Pt::new(r[2] as f32, r[1] as f32),
            Pt::new(r[2] as f32, r[3] as f32),
            Pt::new(r[0] as f32, r[3] as f32),
        ];
        self.screen_box(page, &q)
    }

    /// Punto de la página bajo la pantalla, aunque caiga fuera de ella.
    pub fn page_point_on(&self, page: usize, sx: f64, sy: f64) -> Option<Pt> {
        let z = self.zoom;
        let (px, py, _, _) = self.layout.rect(page);
        let (lx, ly) = (sx - (px - self.x) * z, sy - (py - self.y) * z);
        let pg = self.engine.shared.doc.page(page).ok()?;
        let (m, _, _) = motor::render::page_matrix(&pg, z);
        let (x, y) = m.invert()?.apply(lx, ly);
        Some(Pt::new(x as f32, y as f32))
    }

    /// Marca el texto seleccionado (resaltar, subrayar, tachar...).
    pub fn markup_selection(&mut self, kind: Markup) -> motor::Result<()> {
        let rgb = match kind {
            Markup::Highlight => [1.0, 0.83, 0.0],
            Markup::Underline => [0.1, 0.35, 0.9],
            Markup::StrikeOut => [0.85, 0.1, 0.1],
            Markup::Squiggly => [0.85, 0.1, 0.1],
        };
        self.markup_selection_styled(kind, rgb, 1.0)
    }

    /// Marks the selected text with a custom RGB color (`0..=1`) and thickness multiplier.
    pub fn markup_selection_styled(
        &mut self,
        kind: Markup,
        rgb: [f32; 3],
        width_scale: f64,
    ) -> motor::Result<()> {
        let sel = self
            .selection
            .filter(|s| !s.is_empty())
            .ok_or_else(|| motor::Error::invalid(crate::i18n::pick("no text selected", "no hay texto seleccionado", "kein Text ausgewählt", "aucun texte sélectionné", "nenhum texto selecionado", "nessun testo selezionato")))?;
        let (s, e) = sel.ordered();
        let mut bytes: Option<Vec<u8>> = None;
        for p in s.0..=e.0 {
            let Some(t) = self.texts.load(&self.engine.shared.doc, p) else {
                continue;
            };
            let Some((a, b)) = sel.page_range(p) else { continue };
            let quads = t.range_quads(a, b);
            if quads.is_empty() {
                continue;
            }
            let next = match &bytes {
                Some(prev) => {
                    let d = Document::from_bytes(prev.clone())?;
                    motor::annot::add_markup_styled(&d, p, &quads, kind, rgb, width_scale)?
                }
                None => motor::annot::add_markup_styled(
                    &self.engine.shared.doc,
                    p,
                    &quads,
                    kind,
                    rgb,
                    width_scale,
                )?,
            };
            bytes = Some(next);
        }
        let Some(b) = bytes else {
            return Err(motor::Error::invalid(crate::i18n::pick("no text to mark", "no hay texto que marcar", "kein Text zum Markieren", "aucun texte à marquer", "não há texto para marcar", "nessun testo da marcare")));
        };
        self.apply_bytes(b, Scope::Annotations((s.0..=e.0).collect()))
    }

    /// Nota adhesiva con su esquina superior izquierda en `at`.
    pub fn add_note(&mut self, page: usize, at: Pt, text: &str) -> motor::Result<()> {
        let b = motor::annot::add_note(&self.engine.shared.doc, page, at, text, NOTE_COLOR)?;
        self.apply_bytes(b, Scope::Annotations(vec![page]))
    }

    /// Forma entre dos puntos de la página.
    /// Adds a rectangular area highlight (Multiply-blended `/Highlight`) between two
    /// page points, ideal for scanned / non-OCRed PDFs.
    pub fn add_area_highlight(&mut self, page: usize, a: Pt, b: Pt, rgb: [f32; 3]) -> motor::Result<()> {
        let bytes = motor::annot::add_area_highlight(&self.engine.shared.doc, page, a, b, rgb)?;
        self.apply_bytes(bytes, Scope::Annotations(vec![page]))
    }

    pub fn add_shape(&mut self, page: usize, kind: Shape, a: Pt, b: Pt) -> motor::Result<()> {
        self.add_shape_styled(page, kind, a, b, DRAW_COLOR, 1.5)
    }

    /// Shape between two page points with custom stroke color & width (in PDF points).
    pub fn add_shape_styled(
        &mut self,
        page: usize,
        kind: Shape,
        a: Pt,
        b: Pt,
        rgb: [f32; 3],
        width: f64,
    ) -> motor::Result<()> {
        let b = motor::annot::add_shape(&self.engine.shared.doc, page, kind, a, b, width, rgb, None)?;
        self.apply_bytes(b, Scope::Annotations(vec![page]))
    }

    /// Freehand drawing stroke using default color & width.
    pub fn add_drawing(&mut self, page: usize, stroke: &[Pt]) -> motor::Result<()> {
        self.add_drawing_styled(page, stroke, DRAW_COLOR, 1.5)
    }

    /// Freehand drawing stroke with custom color & width (in PDF points).
    pub fn add_drawing_styled(
        &mut self,
        page: usize,
        stroke: &[Pt],
        rgb: [f32; 3],
        width: f64,
    ) -> motor::Result<()> {
        let b = motor::annot::add_ink(&self.engine.shared.doc, page, &[stroke.to_vec()], width, rgb)?;
        self.apply_bytes(b, Scope::Annotations(vec![page]))
    }

    /// Trazo de lápiz: bolígrafo, o subrayador (ancho y mezclado con la
    /// página). `width` en puntos de la página.
    pub fn add_pen_stroke(&mut self, page: usize, stroke: &[Pt], width: f64, rgb: [f32; 3], highlighter: bool) -> motor::Result<()> {
        let old_av = self.engine.shared.annot_version(page);
        let was_plain = self.engine.shared.annots_empty(page) == Some(true);
        let doc = &self.engine.shared.doc;
        let strokes = [stroke.to_vec()];
        let b = if highlighter {
            motor::annot::add_highlighter(doc, page, &strokes, width, rgb)?
        } else {
            motor::annot::add_ink(doc, page, &strokes, width, rgb)?
        };
        self.apply_bytes(b, Scope::Annotations(vec![page]))?;
        self.refresh_stroke_tiles(page, stroke, width, old_av, was_plain);
        Ok(())
    }

    /// Actualiza al instante los mosaicos visibles de `page` tras añadir un trazo:
    /// - Los mosaicos que no toca el trazo reutilizan sin copia el mosaico anterior.
    /// - Los pocos mosaicos que sí toca (normalmente 1–5) se recomponen en el acto
    ///   si ya tienen su mosaico base en caché.
    /// Así el siguiente fotograma ya tiene todos los mosaicos listos sin parpadeos.
    fn refresh_stroke_tiles(&self, page: usize, stroke: &[Pt], width: f64, old_av: u32, was_plain: bool) {
        if stroke.is_empty() || page >= self.layout.len() || self.w == 0 || self.h == 0 {
            return;
        }
        let shared = &self.engine.shared;
        let new_av = shared.annot_version(page);
        let generation = shared.generation();
        let lz = self.settled;
        let z = self.zoom;
        let s = z / lz;
        let (px, py, pw, ph) = self.layout.rect(page);
        let sx = (px - self.x) * z;
        let sy = (py - self.y) * z;
        let (tw, th) = (((pw * lz).ceil() as u32).max(1), ((ph * lz).ceil() as u32).max(1));
        let step = TILE as f64 * s;
        let tx0 = ((-sx / step).floor().max(0.0)) as u32;
        let ty0 = ((-sy / step).floor().max(0.0)) as u32;
        let tx1 = (((self.w as f64 - sx) / step).ceil().max(0.0) as u32).min(tw.div_ceil(TILE));
        let ty1 = (((self.h as f64 - sy) / step).ceil().max(0.0) as u32).min(th.div_ceil(TILE));
        if tx0 >= tx1 || ty0 >= ty1 {
            return;
        }
        let Ok(pg) = shared.doc.page(page) else { return };
        let (m, _, _) = motor::render::page_matrix(&pg, lz);
        let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
        let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for p in stroke {
            let (lx, ly) = m.apply(p.x as f64, p.y as f64);
            min_x = min_x.min(lx);
            min_y = min_y.min(ly);
            max_x = max_x.max(lx);
            max_y = max_y.max(ly);
        }
        let pad = (width * lz * 0.75 + 6.0).max(6.0);
        min_x -= pad;
        min_y -= pad;
        max_x += pad;
        max_y += pad;

        let mut touched = Vec::new();
        for ty in ty0..ty1 {
            let tile_y0 = (ty * TILE) as f64;
            let tile_y1 = tile_y0 + TILE as f64;
            let hit_y = tile_y1 >= min_y && tile_y0 <= max_y;
            for tx in tx0..tx1 {
                let tile_x0 = (tx * TILE) as f64;
                let tile_x1 = tile_x0 + TILE as f64;
                let key = TileKey::new(page, generation, lz, tx, ty);
                if hit_y && tile_x1 >= min_x && tile_x0 <= max_x {
                    touched.push(key);
                } else {
                    let prev = shared
                        .tile(&Job::Composite(key, old_av))
                        .or_else(|| was_plain.then(|| shared.tile(&Job::Tile(key))).flatten());
                    if let Some(bmp) = prev {
                        shared.alias_tile(Job::Composite(key, new_av), bmp);
                    }
                }
            }
        }
        if touched.len() <= 48 {
            for key in touched {
                shared.composite_tile_now(page, key, new_av);
            }
        }
    }

    pub fn delete_annot(&mut self, page: usize, id: motor::ObjRef) -> motor::Result<()> {
        let b = motor::annot::delete(&self.engine.shared.doc, page, id)?;
        self.apply_bytes(b, Scope::Annotations(vec![page]))
    }

    /// Rectángulo blanco para tapar algo (tapa a la vista; lo de debajo
    /// sigue en el PDF).
    pub fn add_cover(&mut self, page: usize, a: Pt, b: Pt) -> motor::Result<()> {
        self.add_cover_color(page, a, b, [1.0, 1.0, 1.0])
    }

    /// Filled visual cover rectangle with a custom RGB fill color (visual cover
    /// only; underlying PDF content remains intact).
    pub fn add_cover_color(&mut self, page: usize, a: Pt, b: Pt, rgb: [f32; 3]) -> motor::Result<()> {
        let bytes = motor::annot::add_cover(&self.engine.shared.doc, page, a, b, rgb)?;
        self.apply_bytes(bytes, Scope::Annotations(vec![page]))
    }

    /// Cambia el tamaño de un rectángulo o una elipse (caja en puntos de la página).
    pub fn resize_annot(&mut self, page: usize, id: motor::ObjRef, rect: [f64; 4]) -> motor::Result<()> {
        let bytes = motor::annot::set_rect(&self.engine.shared.doc, id, rect)?;
        self.apply_bytes(bytes, Scope::Annotations(vec![page]))
    }

    /// Mueve una anotación (dx, dy) puntos de la página.
    pub fn move_annot(&mut self, page: usize, id: motor::ObjRef, dx: f64, dy: f64) -> motor::Result<()> {
        let b = motor::annot::translate(&self.engine.shared.doc, id, dx, dy)?;
        self.apply_bytes(b, Scope::Annotations(vec![page]))
    }

    /// Selecciona todas las anotaciones editables (tinta, subrayados, cajas de
    /// texto, formas...) de `page` que caen dentro del polígono de lazo `poly`
    /// (en puntos de página). Devuelve `(id, rect)` de cada una.
    pub fn annots_in_polygon(&self, page: usize, poly: &[Pt]) -> Vec<(motor::ObjRef, [f64; 4])> {
        if poly.len() < 3 {
            return Vec::new();
        }
        let doc = &self.engine.shared.doc;
        let Ok(list) = motor::annot::list(doc, page) else { return Vec::new() };
        let (mut px0, mut py0, mut px1, mut py1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for p in poly {
            px0 = px0.min(p.x as f64);
            py0 = py0.min(p.y as f64);
            px1 = px1.max(p.x as f64);
            py1 = py1.max(p.y as f64);
        }
        let in_poly = |x: f64, y: f64| -> bool {
            let mut inside = false;
            let mut j = poly.len() - 1;
            for i in 0..poly.len() {
                let (xi, yi) = (poly[i].x as f64, poly[i].y as f64);
                let (xj, yj) = (poly[j].x as f64, poly[j].y as f64);
                if ((yi > y) != (yj > y)) && (x < (xj - xi) * (y - yi) / (yj - yi) + xi) {
                    inside = !inside;
                }
                j = i;
            }
            inside
        };
        let mut out = Vec::new();
        for a in list {
            if a.hidden {
                continue;
            }
            if matches!(a.subtype.as_str(), "Link" | "Widget" | "Popup") {
                continue;
            }
            let r = [
                a.rect[0].min(a.rect[2]),
                a.rect[1].min(a.rect[3]),
                a.rect[0].max(a.rect[2]),
                a.rect[1].max(a.rect[3]),
            ];
            if r[2] < px0 || r[0] > px1 || r[3] < py0 || r[1] > py1 {
                continue;
            }
            let cx = (r[0] + r[2]) * 0.5;
            let cy = (r[1] + r[3]) * 0.5;
            let hit = if a.subtype == "Ink" {
                let pts = motor::annot::ink_points(doc, a.id);
                if pts.is_empty() {
                    in_poly(cx, cy)
                } else {
                    pts.iter().any(|p| in_poly(p.x as f64, p.y as f64)) || in_poly(cx, cy)
                }
            } else {
                in_poly(cx, cy)
                    || in_poly(r[0], r[1])
                    || in_poly(r[2], r[1])
                    || in_poly(r[0], r[3])
                    || in_poly(r[2], r[3])
                    || poly.iter().any(|p| {
                        let (x, y) = (p.x as f64, p.y as f64);
                        x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3]
                    })
            };
            if hit {
                out.push((a.id, r));
            }
        }
        out
    }

    /// Captura anotaciones en memoria para pegarlas más tarde en cualquier página.
    pub fn snapshot_annots(&self, ids: &[motor::ObjRef]) -> motor::Result<Vec<motor::annot::AnnotClip>> {
        motor::annot::snapshot(&self.engine.shared.doc, ids)
    }

    /// Mueve un grupo de anotaciones `(dx, dy)` puntos de página (un solo Deshacer).
    pub fn move_annots(&mut self, page: usize, ids: &[motor::ObjRef], dx: f64, dy: f64) -> motor::Result<()> {
        let b = motor::annot::translate_many(&self.engine.shared.doc, ids, dx, dy)?;
        self.apply_bytes(b, Scope::Annotations(vec![page]))
    }

    /// Borra un grupo de anotaciones en `page` (un solo Deshacer).
    pub fn delete_annots(&mut self, page: usize, ids: &[motor::ObjRef]) -> motor::Result<()> {
        let b = motor::annot::delete_many(&self.engine.shared.doc, page, ids)?;
        self.apply_bytes(b, Scope::Annotations(vec![page]))
    }

    /// Pega anotaciones capturadas en `page` desplazadas `(dx, dy)` puntos y
    /// devuelve sus nuevos `ObjRef` (un solo Deshacer).
    pub fn paste_annots(
        &mut self,
        page: usize,
        clips: &[motor::annot::AnnotClip],
        dx: f64,
        dy: f64,
    ) -> motor::Result<Vec<motor::ObjRef>> {
        let (b, ids) = motor::annot::paste_many(&self.engine.shared.doc, page, clips, dx, dy)?;
        self.apply_bytes(b, Scope::Annotations(vec![page]))?;
        Ok(ids)
    }

    /// Caja de la página `page` en puntos (`[x0, y0, x1, y1]`).
    pub fn page_media_box(&self, page: usize) -> Option<[f64; 4]> {
        let pg = self.engine.shared.doc.page(page).ok()?;
        let r = pg.media_box;
        Some([r.x0, r.y0, r.x1, r.y1])
    }

    pub fn set_annot_contents(&mut self, page: usize, id: motor::ObjRef, text: &str) -> motor::Result<()> {
        self.set_annot_contents_styled(page, id, text, None)
    }

    /// Igual, cambiando también tamaño y negrita si es una caja de texto.
    pub fn set_annot_contents_styled(&mut self, page: usize, id: motor::ObjRef, text: &str, style: Option<(f64, bool)>) -> motor::Result<()> {
        let b = motor::annot::set_contents_styled(&self.engine.shared.doc, id, text, style)?;
        self.apply_bytes(b, Scope::Annotations(vec![page]))
    }

    /// Tamaño de letra y negrita de una caja de texto.
    pub fn free_text_style(&self, id: motor::ObjRef) -> Option<(f64, bool)> {
        motor::annot::free_text_style(&self.engine.shared.doc, id)
    }

    // ------------------------------------------------------------------
    // Medir
    // ------------------------------------------------------------------

    /// Escala para medir en el punto `p` de la página. Por orden: la
    /// calibrada por el usuario en esa hoja; la que declara el PDF con su
    /// unidad; la detectada en el dibujo para esa zona (barra de escala
    /// gráfica o rótulo); la del PDF con unidad supuesta; mm de papel.
    pub fn measure_scale(&self, page: usize, p: Pt) -> Scale {
        let doc = &self.engine.shared.doc;
        let pm = self.page_measure(page);
        if pm.is_none() {
            self.want_measure(page);
        }
        let det = pm.as_ref().and_then(|m| motor::measure::pick(&m.scales, p).cloned());
        // En un plano con dibujos a distinta escala, la zona de ese dibujo
        // calibrada o confirmada por el usuario.
        if let Some(d) = &det {
            let near = |a: Pt| ((a.x - d.at.x) as f64).hypot((a.y - d.at.y) as f64) < 1.0;
            if let Some((_, s)) = motor::measure::zone_scales(doc, page).into_iter().rev().find(|(a, _)| near(*a)) {
                return s;
            }
        }
        let vp = motor::measure::scale_at(doc, page, p);
        if let Some(s) = vp.as_ref().filter(|s| s.source == ScaleSource::Calibrated || !s.guessed) {
            return s.clone();
        }
        if let Some(d) = det {
            return d.scale;
        }
        vp.unwrap_or_else(Scale::paper)
    }

    /// Zona de la hoja a la que pertenece `p` para calibrar o confirmar: la
    /// del PDF (si la escala sale de una zona suya), o la del dibujo en un
    /// plano con dibujos a distinta escala. None: toda la hoja.
    pub fn scale_zone(&self, page: usize, p: Pt) -> Option<Zone> {
        let doc = &self.engine.shared.doc;
        let pg = doc.page(page).ok()?;
        let mb = pg.media_box;
        let s = self.measure_scale(page, p);
        if s.source == ScaleSource::Pdf {
            let (_, b) = motor::measure::viewport_at(doc, page, p)?;
            let b = b?;
            let (pw, ph) = (mb.x1 - mb.x0, mb.y1 - mb.y0);
            let whole = (b[2] - b[0]) >= pw * 0.98 && (b[3] - b[1]) >= ph * 0.98;
            return (!whole).then_some((b, None));
        }
        if !self.has_zones(page) {
            return None;
        }
        let m = self.page_measure(page)?;
        let mine = motor::measure::pick(&m.scales, p)?.clone();
        // Recuadro aproximado de la zona (para otros programas): las partes
        // de la hoja más cerca de esta escala que de las demás.
        let n = 48;
        let (dx, dy) = ((mb.x1 - mb.x0) / n as f64, (mb.y1 - mb.y0) / n as f64);
        let mut b: Option<[f64; 4]> = None;
        for i in 0..n {
            for j in 0..n {
                let (cx, cy) = (mb.x0 + (i as f64 + 0.5) * dx, mb.y0 + (j as f64 + 0.5) * dy);
                if motor::measure::pick(&m.scales, Pt::new(cx as f32, cy as f32)).is_some_and(|d| d.at == mine.at) {
                    let c = [cx - dx / 2.0, cy - dy / 2.0, cx + dx / 2.0, cy + dy / 2.0];
                    b = Some(match b {
                        None => c,
                        Some(o) => [o[0].min(c[0]), o[1].min(c[1]), o[2].max(c[2]), o[3].max(c[3])],
                    });
                }
            }
        }
        Some((b?, Some(mine.at)))
    }

    /// Pone la escala `s` en la zona de `at` (o en toda la hoja) y recalcula
    /// las medidas de esa zona, en una sola edición.
    fn set_scale_at(&mut self, page: usize, at: Pt, s: Scale) -> motor::Result<Scale> {
        let zone = self.scale_zone(page, at);
        let bytes = motor::measure::set_zone_scale(&self.engine.shared.doc, page, zone, &s)?;
        let doc = Document::from_bytes(bytes)?;
        // Las medidas ya hechas en esa zona se recalculan con la nueva escala
        // (en la misma edición: un solo deshacer lo devuelve todo).
        let scales = self.page_measure(page).map(|m| m.scales.clone()).unwrap_or_default();
        let in_zone = |m: &motor::medidas::Measure| match zone {
            None => true,
            Some((b, None)) => {
                let (cx, cy) = ((m.rect[0] + m.rect[2]) / 2.0, (m.rect[1] + m.rect[3]) / 2.0);
                cx >= b[0] && cx <= b[2] && cy >= b[1] && cy <= b[3]
            }
            Some((_, Some(a))) => {
                let c = Pt::new(((m.rect[0] + m.rect[2]) / 2.0) as f32, ((m.rect[1] + m.rect[3]) / 2.0) as f32);
                motor::measure::pick(&scales, c).is_some_and(|d| d.at == a)
            }
        };
        let bytes = if motor::medidas::list(&doc, page).iter().any(|m| m.kind != motor::medidas::Kind::Count && in_zone(m)) {
            motor::medidas::rescale_where(&doc, page, &in_zone, &s)?
        } else {
            doc.data().to_vec()
        };
        self.apply_bytes(bytes, Scope::Annotations(vec![page]))?;
        Ok(s)
    }

    /// «Es correcta»: la escala detectada en `p` pasa a verificada (se guarda
    /// en el PDF, solo para esa zona si la hoja tiene varias).
    pub fn confirm_scale(&mut self, page: usize, p: Pt) -> motor::Result<Scale> {
        let s = self.measure_scale(page, p);
        if s.trust() == Trust::None {
            return Err(motor::Error::invalid(crate::i18n::pick("this sheet has no scale to confirm: calibrate it", "esta hoja no tiene escala que confirmar: calíbrala", "dieses Blatt hat keinen Maßstab zum Bestätigen: bitte kalibrieren", "cette feuille n'a pas d'échelle à confirmer : calibrez-la", "esta folha não tem escala para confirmar: calibre-a", "questo foglio non ha una scala da confermare: calibralo")));
        }
        if s.trust() == Trust::Verified {
            return Ok(s);
        }
        self.set_scale_at(page, p, s.confirmed())
    }

    /// La hoja ya está analizada (escalas detectadas y geometría para el imán).
    pub fn page_measure(&self, page: usize) -> Option<Arc<PageMeasure>> {
        self.measures.lk().get(&page).cloned()
    }

    /// Pide analizar la hoja en segundo plano (si no lo está ya): primero las
    /// escalas y luego el índice para el imán.
    pub fn want_measure(&self, page: usize) {
        let have = self.measures.lk().get(&page).cloned();
        if have.as_ref().is_some_and(|m| m.geom.get().is_some()) || !self.measuring.lk().insert(page) {
            return;
        }
        let shared = self.engine.shared.clone();
        let texts = self.texts.clone();
        let measures = self.measures.clone();
        let measuring = self.measuring.clone();
        let notify = self.notify.clone();
        std::thread::spawn(move || {
            // Si otro hilo está construyendo la display list, se espera.
            let t0 = Instant::now();
            let list = loop {
                if let Some(l) = shared.display_list(page) {
                    break Some(l);
                }
                if t0.elapsed() > Duration::from_secs(30) {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            };
            let Some(list) = list else {
                measuring.lk().remove(&page);
                return;
            };
            let m = match have {
                Some(m) => m,
                None => {
                    let Some(text) = texts.load(&shared.doc, page) else {
                        measuring.lk().remove(&page);
                        return;
                    };
                    // 1. La escala: solo hacen falta las líneas junto a los
                    //    números de las posibles barras de escala (milisegundos).
                    let long = shared.doc.page(page).map(|p| {
                        let (w, h) = p.size();
                        w.max(h)
                    });
                    let scales = motor::sync::guard(|| {
                        motor::measure::detect_scales(&text, &motor::snap::ListSegments(&list), long.unwrap_or(842.0))
                    })
                    .unwrap_or_default();
                    let m = Arc::new(PageMeasure { geom: std::sync::OnceLock::new(), scales });
                    measures.lk().entry(page).or_insert(m).clone()
                }
            };
            notify();
            // 2. El imán: índice de todas las líneas (en un plano enorme,
            //    unas décimas de segundo; para entonces el ratón aún va de camino).
            if m.geom.get().is_none() {
                match motor::sync::guard(|| motor::snap::Geometry::from_display_list(&list)) {
                    Some(g) => {
                        let _ = m.geom.set(g);
                    }
                    // Si falla, la hoja se queda sin imán (no se reintenta).
                    None => return,
                }
            }
            measuring.lk().remove(&page);
            notify();
        });
    }

    /// Repasa en segundo plano las escalas de todas las hojas (una a una, sin
    /// tocar la caché del dibujo), para el resumen del documento.
    pub fn scan_scales(&self) {
        let n = self.page_count();
        if self.measures.lk().len() >= n || self.scan_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let generation = self.scan_gen.load(Ordering::SeqCst);
        let shared = self.engine.shared.clone();
        let measures = self.measures.clone();
        let measuring = self.measuring.clone();
        let running = self.scan_running.clone();
        let scan_gen = self.scan_gen.clone();
        let notify = self.notify.clone();
        std::thread::spawn(move || {
            let mut last = Instant::now();
            for page in 0..n {
                if scan_gen.load(Ordering::SeqCst) != generation {
                    break;
                }
                if measures.lk().contains_key(&page) || measuring.lk().contains(&page) {
                    continue;
                }
                let scales = motor::sync::guard(|| {
                    let p = shared.doc.page(page).ok()?;
                    let (list, text) = motor::render::build_content_and_text(&shared.doc, &p).ok()?;
                    let (w, h) = p.size();
                    Some(motor::measure::detect_scales(&text, &motor::snap::ListSegments(&list), w.max(h)))
                })
                .flatten()
                .unwrap_or_default();
                if scan_gen.load(Ordering::SeqCst) != generation {
                    break;
                }
                measures
                    .lk()
                    .entry(page)
                    .or_insert_with(|| Arc::new(PageMeasure { geom: std::sync::OnceLock::new(), scales }));
                if last.elapsed() > Duration::from_millis(250) {
                    last = Instant::now();
                    notify();
                }
            }
            running.store(false, Ordering::SeqCst);
            notify();
        });
    }

    /// Centro de una hoja, en puntos de la página.
    pub fn page_center(&self, page: usize) -> Pt {
        match self.engine.shared.doc.page(page) {
            Ok(p) => Pt::new(((p.media_box.x0 + p.media_box.x1) / 2.0) as f32, ((p.media_box.y0 + p.media_box.y1) / 2.0) as f32),
            Err(_) => Pt::new(0.0, 0.0),
        }
    }

    /// Hojas ya analizadas y total.
    pub fn scan_progress(&self) -> (usize, usize) {
        let n = self.page_count();
        (self.measures.lk().keys().filter(|&&p| p < n).count(), n)
    }

    /// La hoja tiene dibujos a distinta escala (según lo detectado).
    pub fn has_zones(&self, page: usize) -> bool {
        self.page_measure(page).is_some_and(|m| {
            let Some(f) = m.scales.first() else { return false };
            m.scales.iter().any(|d| d.scale.unit != f.scale.unit || (d.scale.per_pt / f.scale.per_pt - 1.0).abs() >= 0.01)
        })
    }

    /// Fiabilidad de la escala de una hoja: la peor de sus zonas (None si aún
    /// no está analizada).
    pub fn page_trust(&self, page: usize) -> Option<Trust> {
        let m = self.page_measure(page)?;
        let pg = self.engine.shared.doc.page(page).ok()?;
        let mb = pg.media_box;
        let mut pts = vec![Pt::new(((mb.x0 + mb.x1) / 2.0) as f32, ((mb.y0 + mb.y1) / 2.0) as f32)];
        pts.extend(m.scales.iter().map(|d| d.at));
        pts.into_iter().map(|p| self.measure_scale(page, p).trust()).min()
    }

    /// Resumen de las escalas del documento (de lo analizado hasta ahora).
    /// Se calcula una vez por versión del documento y hojas analizadas.
    pub fn scale_summary(&self) -> ScaleSummary {
        let key = (self.edits, self.scan_progress().0);
        if let Some((k, s)) = self.summary_cache.lk().as_ref() {
            if *k == key {
                return s.clone();
            }
        }
        let s = self.compute_scale_summary();
        *self.summary_cache.lk() = Some((key, s.clone()));
        s
    }

    fn compute_scale_summary(&self) -> ScaleSummary {
        let mut out = ScaleSummary::default();
        for page in 0..self.page_count() {
            match self.page_trust(page) {
                Some(t) => out.pages[t as usize].push(page),
                None => out.pending += 1,
            }
            if self.has_zones(page) {
                out.zoned.push(page);
            }
        }
        out
    }

    /// Punto del dibujo al que engancharse cerca de `p` (radio en puntos).
    pub fn snap(&self, page: usize, p: Pt, radius: f32) -> Option<motor::snap::Snap> {
        match self.page_measure(page).and_then(|m| m.geom.get().map(|g| g.snap(p, radius))) {
            Some(s) => s,
            None => {
                self.want_measure(page);
                None
            }
        }
    }

    /// Calibra la escala de la hoja: `pts` puntos de la página miden lo
    /// escrito (una longitud o una escala 1:n). Se guarda en el propio PDF
    /// (con deshacer) para que al reabrirlo ya mida bien.
    /// `at` es un punto de la línea trazada: en un plano con dibujos a
    /// distinta escala, solo se calibra la zona de ese dibujo.
    pub fn calibrate(&mut self, page: usize, at: Pt, pts: f64, c: Calibration) -> motor::Result<Scale> {
        let s = match c {
            Calibration::Length(m) => Scale::calibrated(pts, m),
            Calibration::Ratio(n) => Scale::ratio(n),
        };
        self.set_scale_at(page, at, s)
    }

    /// Punto de la pantalla de un punto de la página.
    pub fn page_to_screen(&self, page: usize, p: Pt) -> Option<(f64, f64)> {
        let z = self.zoom;
        let (px, py, _, _) = self.layout.rect(page);
        let pg = self.engine.shared.doc.page(page).ok()?;
        let (m, _, _) = motor::render::page_matrix(&pg, z);
        let (x, y) = m.apply(p.x as f64, p.y as f64);
        Some((x + (px - self.x) * z, y + (py - self.y) * z))
    }

    /// Cota entre dos puntos de la página. `px` = puntos por píxel de pantalla.
    pub fn add_distance(&mut self, page: usize, a: Pt, b: Pt, px: f64) -> motor::Result<String> {
        self.add_measure(page, motor::medidas::Kind::Distance, &[a, b], px)
    }

    /// Área de un polígono de la página.
    pub fn add_area(&mut self, page: usize, pts: &[Pt], px: f64) -> motor::Result<String> {
        self.add_measure(page, motor::medidas::Kind::Area, pts, px)
    }

    /// Añade una medida del tipo `kind` en el grupo actual, con la escala de
    /// la zona. Devuelve el texto de la medida ("3,45 m", "Puertas: 4"...).
    pub fn add_measure(&mut self, page: usize, kind: motor::medidas::Kind, pts: &[Pt], px: f64) -> motor::Result<String> {
        use motor::medidas::{Kind, NewMeasure};
        let first = *pts.first().ok_or_else(|| motor::Error::invalid("faltan puntos"))?;
        let s = self.measure_scale(page, first);
        let doc = &self.engine.shared.doc;
        let number = if kind == Kind::Count { motor::medidas::next_count(doc, page, &self.measure_group) } else { 1 };
        let group = self.measure_group.clone();
        let m = NewMeasure { kind, points: pts, scale: &s, px, group: &group, name: "", color: group_color(&group), number };
        let bytes = motor::medidas::add(doc, page, &m)?;
        self.apply_bytes(bytes, Scope::Annotations(vec![page]))?;
        let (_, _, label) = motor::medidas::evaluate(kind, pts, &s);
        Ok(match kind {
            Kind::Count if group.is_empty() => format!("Conteo: {number}"),
            Kind::Count => format!("{group}: {number}"),
            _ => label,
        })
    }

    /// Grupo en el que se guardan las medidas nuevas ("Solados", "Muros"...).
    pub fn measure_group(&self) -> &str {
        &self.measure_group
    }

    pub fn set_measure_group(&mut self, g: &str) {
        self.measure_group = g.trim().to_string();
    }

    /// Todas las medidas del documento (hoja, medida). Se calcula una vez por
    /// versión del documento.
    pub fn all_measures(&self) -> Arc<Vec<(usize, motor::medidas::Measure)>> {
        let mut c = self.measure_cache.lk();
        if let Some((v, list)) = c.as_ref() {
            if *v == self.edits {
                return list.clone();
            }
        }
        let doc = &self.engine.shared.doc;
        let list: Vec<(usize, motor::medidas::Measure)> = (0..doc.page_count())
            .filter(|&p| doc.page(p).ok().is_some_and(|pg| pg.dict.get(b"Annots").is_some()))
            .flat_map(|p| motor::medidas::list(doc, p).into_iter().map(move |m| (p, m)))
            .collect();
        let list = Arc::new(list);
        *c = Some((self.edits, list.clone()));
        list
    }

    /// Cambia el grupo y/o el nombre de una medida.
    pub fn set_measure_meta(&mut self, page: usize, id: motor::ObjRef, group: Option<&str>, name: Option<&str>) -> motor::Result<()> {
        // Al cambiar de grupo toma el color del grupo nuevo.
        let color = group.map(group_color);
        let bytes = motor::medidas::set_meta(&self.engine.shared.doc, page, id, group, name, color)?;
        self.apply_bytes(bytes, Scope::Annotations(vec![page]))
    }

    /// CSV de todas las medidas (para Excel en español).
    pub fn measures_csv(&self) -> String {
        motor::medidas::csv(&self.all_measures())
    }

    /// Lleva la vista a una caja de una página (para ir a una medida de la lista).
    pub fn show_rect(&mut self, page: usize, r: [f64; 4]) {
        self.goto_page(page);
        if let Some(b) = self.page_rect_box(page, r) {
            let (cx, cy) = ((b.0 + b.2) / 2.0, (b.1 + b.3) / 2.0);
            self.scroll_by(cx - self.w as f64 / 2.0, cy - self.h as f64 / 2.0);
        }
    }

    /// Aplica una nueva lista de páginas (con deshacer) y va a `focus`.
    fn apply_pages(&mut self, bytes: Vec<u8>, focus: usize) -> motor::Result<()> {
        self.apply_bytes(bytes, Scope::All)?;
        if !self.layout.is_empty() {
            self.goto_page(focus.min(self.layout.len() - 1));
        }
        Ok(())
    }

    /// Gira unas páginas `deg` grados (90 = a la derecha).
    pub fn rotate_pages(&mut self, pages: &[usize], deg: i32) -> motor::Result<()> {
        let doc = &self.engine.shared.doc;
        let mut specs = motor::pages::all_pages(doc);
        for &p in pages {
            if let Some(s) = specs.get_mut(p) {
                s.rotate += deg;
            }
        }
        let bytes = motor::pages::rebuild(doc, None, &specs)?;
        let focus = self.current_page();
        self.apply_pages(bytes, focus)
    }

    /// Borra unas páginas (no todas: un PDF necesita al menos una).
    pub fn delete_pages(&mut self, pages: &[usize]) -> motor::Result<()> {
        let doc = &self.engine.shared.doc;
        let gone: std::collections::HashSet<usize> = pages.iter().copied().collect();
        let specs: Vec<_> = motor::pages::all_pages(doc)
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !gone.contains(i))
            .map(|(_, s)| s)
            .collect();
        if specs.is_empty() {
            return Err(motor::Error::invalid(crate::i18n::pick("can't delete every page", "no se pueden borrar todas las páginas", "es können nicht alle Seiten gelöscht werden", "impossible de supprimer toutes les pages", "não é possível excluir todas as páginas", "non si possono eliminare tutte le pagine")));
        }
        let bytes = motor::pages::rebuild(doc, None, &specs)?;
        let focus = pages.iter().min().copied().unwrap_or(0);
        self.apply_pages(bytes, focus)
    }

    /// Mueve unas páginas al hueco `to` (0..=n). Devuelve sus nuevas posiciones.
    pub fn move_pages(&mut self, pages: &[usize], to: usize) -> motor::Result<Vec<usize>> {
        let doc = &self.engine.shared.doc;
        let n = doc.page_count();
        let moving: std::collections::BTreeSet<usize> = pages.iter().copied().filter(|&p| p < n).collect();
        let rest: Vec<usize> = (0..n).filter(|i| !moving.contains(i)).collect();
        let pos = to.min(n) - moving.iter().filter(|&&p| p < to).count();
        let mut order: Vec<usize> = rest[..pos].to_vec();
        order.extend(moving.iter().copied());
        order.extend_from_slice(&rest[pos..]);
        if order.iter().copied().eq(0..n) {
            return Ok(moving.into_iter().collect());
        }
        let specs: Vec<_> = order.iter().map(|&i| motor::pages::PageSpec::own(i)).collect();
        let bytes = motor::pages::rebuild(doc, None, &specs)?;
        self.apply_pages(bytes, pos)?;
        Ok((pos..pos + moving.len()).collect())
    }

    /// Inserta todas las páginas de otro PDF en el hueco `at`. Devuelve cuántas.
    pub fn insert_pdf(&mut self, path: &Path, at: usize) -> motor::Result<usize> {
        let other = Document::open(path)?;
        let doc = &self.engine.shared.doc;
        let n = doc.page_count();
        let at = at.min(n);
        let mut specs: Vec<_> = (0..at).map(motor::pages::PageSpec::own).collect();
        specs.extend((0..other.page_count()).map(|i| motor::pages::PageSpec {
            src: motor::pages::PageSrc::Other(i),
            rotate: 0,
        }));
        specs.extend((at..n).map(motor::pages::PageSpec::own));
        let bytes = motor::pages::rebuild(doc, Some(&other), &specs)?;
        let count = other.page_count();
        self.apply_pages(bytes, at)?;
        Ok(count)
    }

    /// Inserta una página en blanco (del mismo tamaño que `after`) justo después
    /// de `after`, salta a ella y devuelve su índice.
    pub fn insert_blank_page_after(&mut self, after: usize) -> motor::Result<usize> {
        let doc = &self.engine.shared.doc;
        let n = doc.page_count();
        let ref_page = after.min(n.saturating_sub(1));
        let (w, h) = doc.page(ref_page).map(|p| p.size()).unwrap_or((595.28, 841.89));
        let at = if n == 0 { 0 } else { (ref_page + 1).min(n) };
        let mut specs = motor::pages::all_pages(doc);
        specs.insert(at, motor::pages::PageSpec::blank(w, h));
        let bytes = motor::pages::rebuild(doc, None, &specs)?;
        self.apply_pages(bytes, at)?;
        Ok(at)
    }

    /// Duplica `page` (con copias independientes de sus anotaciones) justo a
    /// continuación, salta a la copia y devuelve su índice.
    pub fn duplicate_page(&mut self, page: usize) -> motor::Result<usize> {
        let doc = &self.engine.shared.doc;
        let n = doc.page_count();
        if n == 0 {
            return Err(motor::Error::invalid(crate::i18n::pick("the document has no pages", "el documento no tiene páginas", "das Dokument hat keine Seiten", "le document n'a pas de pages", "o documento não tem páginas", "il documento non ha pagine")));
        }
        let page = page.min(n - 1);
        let at = page + 1;
        let mut specs = motor::pages::all_pages(doc);
        specs.insert(at, motor::pages::PageSpec::own(page));
        let bytes = motor::pages::rebuild(doc, None, &specs)?;
        self.apply_pages(bytes, at)?;
        Ok(at)
    }

    /// PDF nuevo con solo estas páginas.
    pub fn extract_pages(&self, pages: &[usize]) -> motor::Result<Vec<u8>> {
        motor::pages::extract(&self.engine.shared.doc, pages)
    }

    // ------------------------------------------------------------------
    // Barras de desplazamiento
    // ------------------------------------------------------------------

    /// Desplazamiento vertical: (posición, alto visible, alto total), en puntos.
    pub fn scroll_v(&self) -> (f64, f64, f64) {
        (self.y, self.h as f64 / self.zoom, self.layout.total_h)
    }

    /// Desplazamiento horizontal: (posición, ancho visible, ancho total).
    pub fn scroll_h(&self) -> (f64, f64, f64) {
        (self.x, self.w as f64 / self.zoom, self.layout.width())
    }

    /// Lleva la vista a la posición vertical `y` (en puntos).
    pub fn set_scroll_y(&mut self, y: f64) {
        self.touched = true;
        self.y = y;
        self.clamp();
    }

    pub fn set_scroll_x(&mut self, x: f64) {
        self.touched = true;
        self.x = x;
        self.clamp();
    }

    /// Página que se vería con la vista en la posición vertical `y`.
    pub fn page_at_scroll(&self, y: f64) -> usize {
        let center = y + self.h as f64 / self.zoom / 2.0;
        self.layout.page_at(center)
    }

    // ------------------------------------------------------------------
    // Miniaturas
    // ------------------------------------------------------------------

    /// Vista previa de una página para su miniatura (si ya está calculada).
    pub fn thumbnail(&self, i: usize) -> Option<Arc<Bitmap>> {
        let sh = &self.engine.shared;
        let v = sh.annot_version(i);
        let generation = sh.generation();
        sh.tile(&Job::Preview(i, generation, v))
            .or_else(|| sh.best_preview_fallback(i, generation, v, self.old_gen))
    }

    /// Las miniaturas de [a, b] se están viendo: se piden con poca prioridad.
    pub fn want_thumbnails(&mut self, a: usize, b: usize) {
        self.thumbs_wanted = Some((a, b));
    }

    /// Alto / ancho de la página `i` (para dibujar su miniatura).
    pub fn page_aspect(&self, i: usize) -> f32 {
        let (_, _, w, h) = self.layout.rect(i);
        if w > 0.0 {
            (h / w) as f32
        } else {
            1.4
        }
    }

    /// ¿Tiene el documento capas?
    pub fn has_layers(&self) -> bool {
        !self.engine.shared.doc.layers().is_empty()
    }

    /// ¿Usa capas la página que se está viendo? (en muchos planos solo
    /// algunas hojas conservan las capas de AutoCAD).
    pub fn current_page_uses_layers(&mut self) -> bool {
        let p = self.current_page();
        let doc = &self.engine.shared.doc;
        *self
            .page_layers
            .entry(p)
            .or_insert_with(|| doc.page_uses_layers(p))
    }

    /// Enciende o apaga una capa.
    pub fn set_layer_visible(&mut self, id: motor::ObjRef, visible: bool) {
        self.set_layers(&[(id, visible)]);
    }

    /// Enciende o apaga varias capas de una vez (un solo repintado).
    pub fn set_layers(&mut self, changes: &[(motor::ObjRef, bool)]) {
        if changes.is_empty() {
            return;
        }
        let shared = &self.engine.shared;
        for &(id, v) in changes {
            shared.doc.set_layer_visible(id, v);
        }
        // Si lo visible no estaba completo, el mejor respaldo sigue siendo el viejo.
        if self.old_gen.is_none() || self.sharp {
            self.old_gen = Some(shared.generation());
        }
        shared.bump_gen();
        self.sharp = false;
    }

    /// true si no queda trabajo pendiente en segundo plano.
    pub fn idle(&self) -> bool {
        self.engine.shared.idle()
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn page_count(&self) -> usize {
        self.layout.len()
    }

    pub fn zoom(&self) -> f64 {
        self.zoom
    }

    /// Página que ocupa el centro de la pantalla.
    pub fn current_page(&self) -> usize {
        let center = self.y + self.h as f64 / self.zoom / 2.0;
        self.layout.page_at(center)
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        self.w = w.max(1);
        self.h = h.max(1);
        if !self.fitted {
            self.fit_page_index(0);
            self.fitted = true;
        }
        self.clamp();
    }

    /// Ajusta para ver la página actual entera.
    pub fn fit_page(&mut self) {
        let p = self.current_page();
        self.fit_page_index(p);
    }

    fn fit_page_index(&mut self, p: usize) {
        if self.layout.is_empty() {
            return;
        }
        let p = p.min(self.layout.len() - 1);
        let (_, top, _, _) = self.layout.rect(p);
        let (rw, rh) = self.layout.row_size(p);
        let z = (self.w as f64 / (rw + 2.0 * crate::layout::GAP))
            .min(self.h as f64 / (rh + 2.0 * crate::layout::GAP));
        self.set_zoom_now(z);
        self.y = top - crate::layout::GAP;
        self.center_x_on(p);
    }

    /// Ajusta al ancho de la página (o doble página) actual.
    pub fn fit_width(&mut self) {
        if self.layout.is_empty() {
            return;
        }
        let p = self.current_page();
        let (_, top, _, _) = self.layout.rect(p);
        let (rw, _) = self.layout.row_size(p);
        let z = self.w as f64 / (rw + 2.0 * crate::layout::GAP);
        self.set_zoom_now(z);
        self.y = top - crate::layout::GAP;
        self.center_x_on(p);
    }

    /// Centra horizontalmente la fila que contiene la página `p`.
    fn center_x_on(&mut self, p: usize) {
        let row_first = self.layout.page_at(self.layout.rect(p).1 + 0.5);
        let (px, _, _, _) = self.layout.rect(row_first);
        let (rw, _) = self.layout.row_size(row_first);
        self.x = px + rw / 2.0 - self.w as f64 / self.zoom / 2.0;
        self.clamp();
    }

    fn record_recent_zoom(&mut self, z: f64) {
        if !z.is_finite() || z <= 0.0 {
            return;
        }
        self.recent_zooms.retain(|&p| (p / z - 1.0).abs() >= 0.015);
        self.recent_zooms.insert(0, z);
        if self.recent_zooms.len() > MAX_RECENT_ZOOMS {
            self.recent_zooms.truncate(MAX_RECENT_ZOOMS);
        }
    }

    fn set_zoom_now(&mut self, z: f64) {
        let z = z.clamp(MIN_ZOOM, MAX_ZOOM);
        let old = self.settled;
        if (old - z).abs() > 1e-9 {
            self.record_recent_zoom(old);
        }
        self.zoom = z;
        self.settled = z;
        self.zoom_changed = None;
        self.after_pinch = false;
    }

    /// Indica si hay un gesto táctil de pellizco en curso (2+ dedos apoyados):
    /// mientras dure, se escalan los mosaicos en caché sin re-teselar a mitad.
    pub fn set_pinching(&mut self, active: bool) {
        if self.pinching == active {
            return;
        }
        self.pinching = active;
        if active {
            self.after_pinch = false;
            if (self.settled - self.zoom).abs() > 1e-9 {
                self.zoom_changed = Some(Instant::now());
            }
        } else if (self.settled - self.zoom).abs() > 1e-9 {
            self.after_pinch = true;
            self.zoom_changed = Some(Instant::now());
        }
    }

    /// Desplaza la vista en píxeles de pantalla.
    pub fn scroll_by(&mut self, dx: f64, dy: f64) {
        self.touched = true;
        self.x += dx / self.zoom;
        self.y += dy / self.zoom;
        self.clamp();
    }

    /// Multiplica el zoom manteniendo fijo el punto (px, py) de la pantalla.
    pub fn zoom_at(&mut self, factor: f64, px: f64, py: f64) {
        self.touched = true;
        let nz = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        if (nz - self.zoom).abs() < 1e-12 {
            return;
        }
        let (dx, dy) = (self.x + px / self.zoom, self.y + py / self.zoom);
        self.zoom = nz;
        self.x = dx - px / nz;
        self.y = dy - py / nz;
        self.after_pinch = false;
        self.zoom_changed = Some(Instant::now());
        self.clamp();
    }

    pub fn goto_page(&mut self, i: usize) {
        if self.layout.is_empty() {
            return;
        }
        self.touched = true;
        let i = i.min(self.layout.len() - 1);
        self.y = self.layout.row_top(i) - crate::layout::GAP;
        self.center_x_on(i);
    }

    /// Advances to the next page (or next spread row in Facing/Book layout).
    pub fn next_page(&mut self) -> bool {
        if self.layout.is_empty() {
            return false;
        }
        let cur = self.current_page();
        let next = self.layout.next_row_page(cur);
        if next == cur {
            return false;
        }
        self.goto_page(next);
        true
    }

    /// Moves back to the previous page (or previous spread row in Facing/Book layout).
    pub fn prev_page(&mut self) -> bool {
        if self.layout.is_empty() {
            return false;
        }
        let cur = self.current_page();
        let prev = self.layout.prev_row_page(cur);
        if prev == cur {
            return false;
        }
        self.goto_page(prev);
        true
    }

    /// Returns true if there is another page / spread row after the current one.
    pub fn has_next_page(&self) -> bool {
        if self.layout.is_empty() {
            return false;
        }
        let cur = self.current_page();
        self.layout.next_row_page(cur) != cur
    }

    /// Returns true when the document is wider than the viewport and can scroll horizontally.
    pub fn can_scroll_x(&self) -> bool {
        let vw = self.w as f64 / self.zoom;
        self.layout.width() > vw + 0.5
    }

    /// Returns true when the current page row fits vertically inside the viewport (e.g. Fit Page).
    pub fn page_fits_height(&self) -> bool {
        if self.layout.is_empty() {
            return false;
        }
        let vh = self.h as f64 / self.zoom;
        let (_, rh) = self.layout.row_size(self.current_page());
        rh + 2.0 * crate::layout::GAP <= vh + 1.5
    }

    fn clamp(&mut self) {
        let vw = self.w as f64 / self.zoom;
        let vh = self.h as f64 / self.zoom;
        let dw = self.layout.width();
        if dw <= vw {
            self.x = (dw - vw) / 2.0;
        } else {
            self.x = self.x.clamp(0.0, dw - vw);
        }
        let dh = self.layout.total_h;
        if dh <= vh {
            self.y = (dh - vh) / 2.0;
        } else {
            self.y = self.y.clamp(0.0, dh - vh);
        }
    }

    /// Recibe los tamaños reales de página manteniendo la página actual en su sitio.
    fn poll_sizes(&mut self) {
        let Some(rx) = &self.sizes_rx else { return };
        let Ok(sizes) = rx.try_recv() else { return };
        self.sizes_rx = None;
        let p = self.current_page();
        let (_, top, _, ph) = self.layout.rect(p);
        let frac = (self.y - top) / ph;
        let mode = self.layout.mode;
        self.layout = Layout::with_mode(sizes, mode);
        let (_, top, _, ph) = self.layout.rect(p);
        self.y = top + frac * ph;
        if self.touched {
            self.clamp();
        } else {
            self.fit_page();
        }
    }

    /// Compone el fotograma en `fb` (0RGB, `w`×`h`). Devuelve cuándo hay que
    /// volver a pintar aunque no pase nada (para asentar el zoom), si hace falta.
    pub fn render(&mut self, fb: &mut [u32], w: u32, h: u32) -> Option<Instant> {
        self.render_strided(fb, w as usize, w, h)
    }

    /// Compone el fotograma directamente en un búfer con paso entre filas `stride`
    /// (permite pintar directo en una subregión de la ventana sin copiar un búfer intermedio).
    pub fn render_strided(&mut self, fb: &mut [u32], stride: usize, w: u32, h: u32) -> Option<Instant> {
        let (wake, jobs) = self.render_strided_jobs(fb, stride, w, h);
        if let Some(jobs) = jobs {
            self.engine.shared.set_jobs(jobs);
        }
        wake
    }

    /// Renders both panes of Split View in one pass and submits a single merged tile-job queue
    /// so both panes sharpen in parallel without cancelling each other's pending jobs.
    #[allow(clippy::too_many_arguments)]
    pub fn render_split_strided(
        &mut self,
        active_fb: &mut [u32],
        active_w: u32,
        active_h: u32,
        other_fb: &mut [u32],
        other_stride: usize,
        other_w: u32,
        other_h: u32,
    ) -> Option<Instant> {
        let (wake_a, jobs_a) = self.render_strided_jobs(active_fb, active_w as usize, active_w, active_h);
        let sharp_a = self.sharp;
        let other = 1 - self.active_pane;
        let (wake_b, jobs_b, sharp_b) = self.with_pane(other, |v| {
            let (wb, jb) = v.render_strided_jobs(other_fb, other_stride, other_w, other_h);
            (wb, jb, v.sharp)
        });
        self.sharp = sharp_a && sharp_b;

        let merged = match (jobs_a, jobs_b) {
            (Some(a), Some(b)) => {
                // Interleave jobs from both panes so both sharpen simultaneously.
                let mut out = Vec::with_capacity(a.len() + b.len());
                let (mut ia, mut ib) = (a.into_iter(), b.into_iter());
                loop {
                    match (ia.next(), ib.next()) {
                        (Some(ja), Some(jb)) => {
                            out.push(ja);
                            out.push(jb);
                        }
                        (Some(ja), None) => {
                            out.push(ja);
                            out.extend(ia);
                            break;
                        }
                        (None, Some(jb)) => {
                            out.push(jb);
                            out.extend(ib);
                            break;
                        }
                        (None, None) => break,
                    }
                }
                Some(out)
            }
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        if let Some(jobs) = merged {
            self.engine.shared.set_jobs(jobs);
        }
        match (wake_a, wake_b) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn render_strided_jobs(&mut self, fb: &mut [u32], stride: usize, w: u32, h: u32) -> (Option<Instant>, Option<Vec<Job>>) {
        if w != self.w || h != self.h {
            self.resize(w, h);
        }
        self.poll_sizes();
        // Al llegar el primer resultado de una búsqueda, se va a él.
        if self
            .search
            .as_ref()
            .is_some_and(|s| s.current.is_none() && s.count() > 0)
        {
            self.search_step(true);
        }
        let shared = self.engine.shared.clone();
        shared
            .frame
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        // ¿Se ha quedado quieto el zoom?
        let mut wake = None;
        if self.pinching {
            // Mientras los dedos pellizcan no asentamos: escalamos lo que ya hay sin parones.
        } else if let Some(t) = self.zoom_changed {
            let delay = if self.after_pinch { SETTLE_PINCH } else { SETTLE };
            if t.elapsed() >= delay {
                if (self.settled - self.zoom).abs() > 1e-9 {
                    let old_z = self.settled;
                    self.record_recent_zoom(old_z);
                    self.settled = self.zoom;
                }
                self.zoom_changed = None;
                self.after_pinch = false;
            } else {
                wake = Some(t + delay);
            }
        }
        let zooming = self.pinching || self.zoom_changed.is_some();

        let generation = shared.generation();
        let old = self.old_gen;
        let (fw, fh) = (w as usize, h as usize);
        let z = self.zoom;
        let mut want_preview = Vec::new();
        let mut want_tiles: Vec<(f64, Job)> = Vec::new();
        let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);

        // Si una única hoja cubre el 100 % de la vista (muy común con zoom),
        // ahorramos rellenar el fondo gris entero.
        let mut bg_filled = false;
        let fill_bg = |fb: &mut [u32], filled: &mut bool| {
            if !*filled {
                if stride == fw {
                    fb[..fw * fh].fill(BACKGROUND);
                } else {
                    for row in 0..fh {
                        fb[row * stride..row * stride + fw].fill(BACKGROUND);
                    }
                }
                *filled = true;
            }
        };

        if self.layout.is_empty() {
            fill_bg(fb, &mut bg_filled);
        } else {
            let vis = self.layout.visible_pages(self.y, self.y + h as f64 / z);
            let (first, last) = (*vis.start(), *vis.end());
            let mut single_full_cover = false;
            if first == last {
                let (px, py, pw, ph) = self.layout.rect(first);
                let sx = (px - self.x) * z;
                let sy = (py - self.y) * z;
                if sx <= -1.0 && sy <= -1.0 && sx + pw * z >= w as f64 + 1.0 && sy + ph * z >= h as f64 + 1.0 {
                    single_full_cover = true;
                }
            }
            if !single_full_cover {
                fill_bg(fb, &mut bg_filled);
            }

            // Niveles de zoom recientes ordenados del más lejano al más cercano a `z`
            // (los más parecidos al zoom actual se pintan encima de los más lejanos).
            let mut fallback_zooms: Vec<f64> = self
                .recent_zooms
                .iter()
                .copied()
                .filter(|&p| (p - self.settled).abs() > 1e-9 && (0.1..=12.0).contains(&(z / p)))
                .collect();
            fallback_zooms.sort_by(|&a, &b| {
                let da = (z / a).ln().abs();
                let db = (z / b).ln().abs();
                db.partial_cmp(&da).unwrap_or(std::cmp::Ordering::Equal)
            });

            let mut cur_tiles: Vec<(f64, f64, f64, f64, Option<Arc<Bitmap>>, Job, TileKey)> = Vec::with_capacity(64);
            for i in first..=last {
                let (px, py, pw, ph) = self.layout.rect(i);
                let sx = (px - self.x) * z;
                let sy = (py - self.y) * z;
                let (sw, sh) = (pw * z, ph * z);
                if sy > h as f64 || sy + sh < 0.0 {
                    continue;
                }
                // Página que falló: no se vuelve a pedir (la interfaz pone el aviso).
                if shared.is_failed(i) {
                    fill_rect(fb, stride, fw, fh, sx - 1.0, sy - 1.0, sw + 2.0, sh + 2.0, PAGE_BORDER);
                    fill_rect(fb, stride, fw, fh, sx, sy, sw, sh, 0xFFFFFF);
                    continue;
                }

                let av = shared.annot_version(i);
                let plain = shared.annots_empty(i) == Some(true);
                let pj = Job::Preview(i, generation, av);

                // Comprobamos primero qué mosaicos nítidos del zoom asentado ya están listos.
                let lz = self.settled;
                let s = z / lz;
                let (tw, th) = (((pw * lz).ceil() as u32).max(1), ((ph * lz).ceil() as u32).max(1));
                let tiles_x = tw.div_ceil(TILE);
                let tiles_y = th.div_ceil(TILE);
                let step = TILE as f64 * s;
                let tx0 = ((-sx / step).floor().max(0.0)) as u32;
                let ty0 = ((-sy / step).floor().max(0.0)) as u32;
                let tx1 = (((w as f64 - sx) / step).ceil().max(0.0) as u32).min(tiles_x);
                let ty1 = (((h as f64 - sy) / step).ceil().max(0.0) as u32).min(tiles_y);

                cur_tiles.clear();
                let mut all_sharp = tx0 < tx1 && ty0 < ty1;
                for ty in ty0..ty1 {
                    let oy = sy + ty as f64 * step;
                    let oy_end = if ty + 1 < tiles_y { sy + (ty + 1) as f64 * step } else { sy + sh };
                    for tx in tx0..tx1 {
                        let key = TileKey::new(i, generation, lz, tx, ty);
                        let job = if plain { Job::Tile(key) } else { Job::Composite(key, av) };
                        let ox = sx + tx as f64 * step;
                        let ox_end = if tx + 1 < tiles_x { sx + (tx + 1) as f64 * step } else { sx + sw };
                        let bmp = shared.tile(&job);
                        if bmp.is_none() {
                            all_sharp = false;
                        }
                        cur_tiles.push((ox, oy, ox_end, oy_end, bmp, job, key));
                    }
                }

                // Si todos los mosaicos visibles están listos, evitamos sobrepintar
                // la hoja blanca, la vista previa escalada y los zooms anteriores.
                if all_sharp {
                    if !single_full_cover {
                        // Borde de 1 px alrededor de la hoja + margen de 1 px blanco
                        // por si sx/sy cae en posición fraccionaria.
                        draw_page_frame(fb, stride, fw, fh, sx, sy, sw, sh);
                    }
                    for (ox, oy, ox_end, oy_end, bmp, _, _) in cur_tiles.drain(..) {
                        if let Some(b) = bmp {
                            blit_span(fb, stride, fw, fh, &b, ox, oy, ox_end, oy_end, s);
                        }
                    }
                    if self.page_theme != PageTheme::Normal {
                        apply_page_theme(fb, stride, fw, fh, sx, sy, sw, sh, self.page_theme);
                    }
                    // Mantener caliente la vista previa en la LRU para que nunca se expulse al hacer zoom.
                    if !shared.touch_tile(&pj) {
                        want_preview.push(pj);
                    }
                    continue;
                }

                // 1. Hoja con borde (solo si falta algún mosaico).
                if !single_full_cover {
                    fill_rect(fb, stride, fw, fh, sx - 1.0, sy - 1.0, sw + 2.0, sh + 2.0, PAGE_BORDER);
                }
                fill_rect(fb, stride, fw, fh, sx, sy, sw, sh, 0xFFFFFF);

                // 2. Vista previa (red de seguridad completa de la hoja entera).
                match shared.tile(&pj) {
                    Some(b) => blit_span(fb, stride, fw, fh, &b, sx, sy, sx + sw, sy + sh, z / b.zoom),
                    None => {
                        if let Some(b) = shared.best_preview_fallback(i, generation, av, old) {
                            blit_span(fb, stride, fw, fh, &b, sx, sy, sx + sw, sy + sh, z / b.zoom);
                        }
                        want_preview.push(pj);
                    }
                }

                // 3. Capas de respaldo en orden estricto de frescura:
                //    3a) Mosaicos con versión de anotaciones anterior (red de seguridad).
                //    3b) Mosaicos de zooms recientes que YA tienen la versión actual `av`
                //        (encima de los desfasados para que ningún subrayado desaparezca
                //        al volver a un zoom antiguo que aún conservaba la versión previa).
                let mut any_current_fallback = false;
                if !plain {
                    // 3a: respaldo con anotaciones previas (zooms recientes + zoom actual desfasado).
                    for &p in &fallback_zooms {
                        let ps = z / p;
                        let (ptw, pth) = (((pw * p).ceil() as u32).max(1), ((ph * p).ceil() as u32).max(1));
                        let ptiles_x = ptw.div_ceil(TILE);
                        let ptiles_y = pth.div_ceil(TILE);
                        let pstep = TILE as f64 * ps;
                        let ptx0 = ((-sx / pstep).floor().max(0.0)) as u32;
                        let pty0 = ((-sy / pstep).floor().max(0.0)) as u32;
                        let ptx1 = (((w as f64 - sx) / pstep).ceil().max(0.0) as u32).min(ptiles_x);
                        let pty1 = (((h as f64 - sy) / pstep).ceil().max(0.0) as u32).min(ptiles_y);
                        for ty in pty0..pty1 {
                            let oy = sy + ty as f64 * pstep;
                            let oy_end = if ty + 1 < ptiles_y { sy + (ty + 1) as f64 * pstep } else { sy + sh };
                            for tx in ptx0..ptx1 {
                                let key = TileKey::new(i, generation, p, tx, ty);
                                if let Some(b) = shared.best_composite_fallback(key, av, old) {
                                    let ox = sx + tx as f64 * pstep;
                                    let ox_end = if tx + 1 < ptiles_x { sx + (tx + 1) as f64 * pstep } else { sx + sw };
                                    blit_span(fb, stride, fw, fh, &b, ox, oy, ox_end, oy_end, ps);
                                }
                            }
                        }
                    }
                    for &(ox, oy, ox_end, oy_end, ref bmp, _, key) in &cur_tiles {
                        if bmp.is_none() {
                            if let Some(b) = shared.best_composite_fallback(key, av, old) {
                                blit_span(fb, stride, fw, fh, &b, ox, oy, ox_end, oy_end, s);
                            }
                        }
                    }
                }

                // 3b: mosaicos de zooms recientes con la versión EXACTA `av` (o `Tile` si `plain`).
                for &p in &fallback_zooms {
                    let ps = z / p;
                    let (ptw, pth) = (((pw * p).ceil() as u32).max(1), ((ph * p).ceil() as u32).max(1));
                    let ptiles_x = ptw.div_ceil(TILE);
                    let ptiles_y = pth.div_ceil(TILE);
                    let pstep = TILE as f64 * ps;
                    let ptx0 = ((-sx / pstep).floor().max(0.0)) as u32;
                    let pty0 = ((-sy / pstep).floor().max(0.0)) as u32;
                    let ptx1 = (((w as f64 - sx) / pstep).ceil().max(0.0) as u32).min(ptiles_x);
                    let pty1 = (((h as f64 - sy) / pstep).ceil().max(0.0) as u32).min(ptiles_y);
                    for ty in pty0..pty1 {
                        let oy = sy + ty as f64 * pstep;
                        let oy_end = if ty + 1 < ptiles_y { sy + (ty + 1) as f64 * pstep } else { sy + sh };
                        for tx in ptx0..ptx1 {
                            let key = TileKey::new(i, generation, p, tx, ty);
                            let job = if plain { Job::Tile(key) } else { Job::Composite(key, av) };
                            let bmp = shared.tile(&job).or_else(|| {
                                if plain {
                                    old.and_then(|g| shared.tile(&Job::Tile(TileKey::new(i, g, p, tx, ty))))
                                } else {
                                    None
                                }
                            });
                            if let Some(b) = bmp {
                                any_current_fallback = true;
                                let ox = sx + tx as f64 * pstep;
                                let ox_end = if tx + 1 < ptiles_x { sx + (tx + 1) as f64 * pstep } else { sx + sw };
                                blit_span(fb, stride, fw, fh, &b, ox, oy, ox_end, oy_end, ps);
                            }
                        }
                    }
                }
                let _ = any_current_fallback;

                // 4. Mosaicos nítidos del zoom actual (solo exactos; si faltan, se piden al terminar el zoom).
                for (ox, oy, ox_end, oy_end, bmp, job, key) in cur_tiles.drain(..) {
                    match bmp {
                        Some(b) => blit_span(fb, stride, fw, fh, &b, ox, oy, ox_end, oy_end, s),
                        None => {
                            if plain {
                                if let Some(b) = old.and_then(|g| shared.tile(&Job::Tile(TileKey::new(i, g, lz, key.tx, key.ty)))) {
                                    blit_span(fb, stride, fw, fh, &b, ox, oy, ox_end, oy_end, s);
                                }
                            }
                            if !zooming {
                                let d = (ox + step / 2.0 - cx).hypot(oy + step / 2.0 - cy);
                                want_tiles.push((d, job));
                            }
                        }
                    }
                }
                if self.page_theme != PageTheme::Normal {
                    apply_page_theme(fb, stride, fw, fh, sx, sy, sw, sh, self.page_theme);
                }
            }

            // Texto de las páginas visibles (para seleccionar), en segundo plano.
            if !zooming {
                for i in first..=last.min(first + 3) {
                    self.texts.prefetch(&shared, i, self.notify.clone());
                }
            }
            self.draw_fields(fb, stride, fw, fh, first, last);
            self.draw_text_overlays(fb, stride, fw, fh, first, last);

            // Cola: vistas previas visibles, mosaicos por cercanía al centro y,
            // con menos prioridad, interpretar las páginas vecinas.
            want_tiles.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
            let visible_done = !zooming && want_preview.is_empty() && want_tiles.is_empty();
            self.sharp = visible_done;
            if visible_done {
                self.old_gen = None;
            }
            let mut jobs = want_preview;
            jobs.extend(want_tiles.into_iter().map(|(_, j)| j));
            let n = self.layout.len();
            // Precarga de vecinas solo cuando lo visible ya está nítido: así no
            // compite con lo que el usuario está mirando.
            let prefetch: &[usize] = if visible_done {
                &[last + 1, first.wrapping_sub(1), last + 2]
            } else {
                &[]
            };
            for &i in prefetch {
                if i < n && !shared.has_list(i) {
                    jobs.push(Job::List(i));
                }
            }
            for &i in prefetch.iter().take(2) {
                if i < n {
                    let pj = Job::Preview(i, generation, shared.annot_version(i));
                    if !shared.has_tile(&pj) {
                        jobs.push(pj);
                    }
                }
            }
            // Miniaturas visibles, después de lo que se ve en grande.
            if let Some((a, b)) = self.thumbs_wanted {
                for i in a..=b.min(n.saturating_sub(1)) {
                    let pj = Job::Preview(i, generation, shared.annot_version(i));
                    if !shared.has_tile(&pj) {
                        jobs.push(pj);
                    }
                }
            }
            return (wake, Some(jobs));
        }
        (wake, None)
    }
}

/// Borde exterior de la hoja (1 px) + anillo interior de 1 px blanco (evita
/// rellenar toda la hoja cuando todos los mosaicos nítidos ya la cubren).
#[allow(clippy::too_many_arguments)]
fn draw_page_frame(fb: &mut [u32], stride: usize, fw: usize, fh: usize, sx: f64, sy: f64, sw: f64, sh: f64) {
    let bx0 = (sx - 1.0).floor().max(0.0) as usize;
    let by0 = (sy - 1.0).floor().max(0.0) as usize;
    let bx1 = ((sx + sw + 1.0).ceil().max(0.0) as usize).min(fw);
    let by1 = ((sy + sh + 1.0).ceil().max(0.0) as usize).min(fh);
    let wx0 = sx.floor().max(0.0) as usize;
    let wy0 = sy.floor().max(0.0) as usize;
    let wx1 = ((sx + sw).ceil().max(0.0) as usize).min(fw);
    let wy1 = ((sy + sh).ceil().max(0.0) as usize).min(fh);
    if bx0 < bx1 && by0 < by1 {
        // Borde superior e inferior.
        for row in by0..wy0.min(by1) {
            fb[row * stride + bx0..row * stride + bx1].fill(PAGE_BORDER);
        }
        for row in wy1.max(by0)..by1 {
            fb[row * stride + bx0..row * stride + bx1].fill(PAGE_BORDER);
        }
        // Borde izquierdo y derecho.
        let r0 = wy0.max(by0);
        let r1 = wy1.min(by1);
        for row in r0..r1 {
            let base = row * stride;
            if bx0 < wx0 {
                fb[base + bx0..base + wx0.min(bx1)].fill(PAGE_BORDER);
            }
            if wx1 < bx1 {
                fb[base + wx1.max(bx0)..base + bx1].fill(PAGE_BORDER);
            }
        }
    }
    if wx0 < wx1 && wy0 < wy1 {
        // 1 px interior blanco por los 4 bordes (por si `sx`/`sy` es fraccionario).
        fb[wy0 * stride + wx0..wy0 * stride + wx1].fill(0xFFFFFF);
        fb[(wy1 - 1) * stride + wx0..(wy1 - 1) * stride + wx1].fill(0xFFFFFF);
        for row in wy0..wy1 {
            let base = row * stride;
            fb[base + wx0] = 0xFFFFFF;
            fb[base + wx1 - 1] = 0xFFFFFF;
        }
    }
}

#[inline(always)]
fn div255(t: u32) -> u32 {
    ((t + 128) * 257) >> 16
}

/// Tiñe un rectángulo de pantalla con un color semitransparente.
fn tint(fb: &mut [u32], stride: usize, fw: usize, fh: usize, b: (f64, f64, f64, f64), c: u32, a: u32) {
    let x0 = b.0.floor().max(0.0) as usize;
    let y0 = b.1.floor().max(0.0) as usize;
    let x1 = (b.2.ceil().max(0.0) as usize).min(fw);
    let y1 = (b.3.ceil().max(0.0) as usize).min(fh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    // Multiplicar: el texto negro sigue negro y el fondo blanco toma el color.
    let (cr, cg, cb) = (c >> 16 & 0xFF, c >> 8 & 0xFF, c & 0xFF);
    let ia = 255 - a;
    for y in y0..y1 {
        for p in &mut fb[y * stride + x0..y * stride + x1] {
            let d = *p;
            let dr = (d >> 16) & 0xFF;
            let dg = (d >> 8) & 0xFF;
            let db = d & 0xFF;
            let mr = div255(dr * cr);
            let mg = div255(dg * cg);
            let mb = div255(db * cb);
            let r = div255(mr * a + dr * ia);
            let g = div255(mg * a + dg * ia);
            let bl = div255(mb * a + db * ia);
            *p = (r << 16) | (g << 8) | bl;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rect(fb: &mut [u32], stride: usize, fw: usize, fh: usize, x: f64, y: f64, w: f64, h: f64, c: u32) {
    let x0 = x.floor().max(0.0) as usize;
    let y0 = y.floor().max(0.0) as usize;
    let x1 = ((x + w).ceil().max(0.0) as usize).min(fw);
    let y1 = ((y + h).ceil().max(0.0) as usize).min(fh);
    if x0 >= x1 {
        return;
    }
    for row in y0..y1 {
        fb[row * stride + x0..row * stride + x1].fill(c);
    }
}

/// Vuelca `b` en (ox, oy) escalado por `s` (vecino más cercano; copia directa a escala 1).
#[cfg_attr(not(test), allow(dead_code))]
#[allow(clippy::too_many_arguments)]
fn blit(fb: &mut [u32], stride: usize, fw: usize, fh: usize, b: &Arc<Bitmap>, ox: f64, oy: f64, s: f64) {
    blit_span(
        fb,
        stride,
        fw,
        fh,
        b,
        ox,
        oy,
        ox + b.w as f64 * s,
        oy + b.h as f64 * s,
        s,
    );
}

/// Igual que `blit`, pero recibe los bordes finales exactos `(ox_end, oy_end)`
/// compartidos con el mosaico vecino para eliminar cualquier costura de 1 px por
/// redondeo flotante durante el zoom.
#[allow(clippy::too_many_arguments)]
fn blit_span(
    fb: &mut [u32],
    stride: usize,
    fw: usize,
    fh: usize,
    b: &Arc<Bitmap>,
    ox: f64,
    oy: f64,
    ox_end: f64,
    oy_end: f64,
    s: f64,
) {
    let (bw, bh) = (b.w as usize, b.h as usize);
    // Solo los píxeles cuyo centro cae dentro del mosaico: al usar los mismos
    // `ox_end`/`oy_end` que el inicio del vecino, `x1 == x0_next` siempre.
    let x0 = (ox - 0.5).ceil().max(0.0) as usize;
    let y0 = (oy - 0.5).ceil().max(0.0) as usize;
    let x1 = ((ox_end - 0.5).ceil().max(0.0) as usize).min(fw);
    let y1 = ((oy_end - 0.5).ceil().max(0.0) as usize).min(fh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    // A escala 1:1 (desplazamiento normal, incluso con ox/oy fraccionarios),
    // cada píxel avanza exactamente 1 columna y 1 fila → copy_from_slice directo.
    if (s - 1.0).abs() < 1e-9 {
        let sx0 = ((x0 as f64 + 0.5 - ox).floor().max(0.0) as usize).min(bw);
        let n = (x1 - x0).min(bw - sx0);
        if n == 0 {
            return;
        }
        let sy0 = (y0 as f64 + 0.5 - oy).floor().max(0.0) as usize;
        for (k, row) in (y0..y1).enumerate() {
            let sy = sy0 + k;
            if sy >= bh {
                break;
            }
            fb[row * stride + x0..row * stride + x0 + n]
                .copy_from_slice(&b.px[sy * bw + sx0..sy * bw + sx0 + n]);
        }
        return;
    }
    let width = x1 - x0;
    let inv_s = 1.0 / s;
    let max_x = bw - 1;
    let max_y = bh - 1;
    let mut stack_cols = [0u32; 2048];
    let mut heap_cols;
    let cols: &mut [u32] = if width <= stack_cols.len() {
        &mut stack_cols[..width]
    } else {
        heap_cols = vec![0u32; width];
        &mut heap_cols
    };
    let mut u = (x0 as f64 + 0.5 - ox) * inv_s;
    for c in cols.iter_mut() {
        *c = (u.max(0.0) as usize).min(max_x) as u32;
        u += inv_s;
    }
    let mut v = (y0 as f64 + 0.5 - oy) * inv_s;
    for row in y0..y1 {
        let sy = (v.max(0.0) as usize).min(max_y);
        v += inv_s;
        let src = &b.px[sy * bw..sy * bw + bw];
        let dst = &mut fb[row * stride + x0..row * stride + x1];
        for (d, &c) in dst.iter_mut().zip(cols.iter()) {
            *d = src[c as usize];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PDF mínimo de una página.
    fn pdf_minimo() -> Vec<u8> {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] >>",
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let x = out.len();
        out.extend_from_slice(format!("xref\n0 4\n0000000000 65535 f\r\n").as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n\r\n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n").as_bytes());
        out
    }

    /// Guardar como: la copia lleva el cambio, el original queda igual y el
    /// visor pasa a llamarse como la copia.
    #[test]
    fn guardar_como_no_toca_el_original() {
        let dir = std::env::temp_dir().join(format!("motorpdf-guardar-como-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let orig = dir.join("original.pdf");
        let copia = dir.join("copia.pdf");
        std::fs::write(&orig, pdf_minimo()).unwrap();
        let antes = std::fs::read(&orig).unwrap();
        let mut v = Viewer::open(&orig, Box::new(|| {})).unwrap();
        v.add_note(0, Pt::new(50.0, 250.0), "Revisar").unwrap();
        assert!(v.is_dirty());
        v.save_to(&copia).unwrap();
        assert!(!v.is_dirty());
        assert_eq!(v.title(), "copia.pdf");
        assert_eq!(std::fs::read(&orig).unwrap(), antes, "el original no debe cambiar");
        let d = Document::from_bytes(std::fs::read(&copia).unwrap()).unwrap();
        let notas = motor::annot::list(&d, 0).unwrap();
        assert_eq!(notas.len(), 1);
        assert_eq!(notas[0].contents, "Revisar");
        drop(v);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Dos mosaicos contiguos colocados en posición fraccionaria: cada columna
    /// de pantalla debe mostrar la columna correcta, sin repetir ni saltar.
    #[test]
    fn mosaicos_contiguos_sin_costuras() {
        for &ox in &[10.0, 10.25, 10.5, 10.75, 10.999] {
            let bw = 8usize;
            let mk = |base: u32| {
                Arc::new(Bitmap {
                    w: bw as u32,
                    h: 1,
                    px: (0..bw as u32).map(|i| base + i).collect(),
                    zoom: 1.0,
                })
            };
            let (fw, fh) = (40usize, 1usize);
            let mut fb = vec![999u32; fw * fh];
            blit(&mut fb, fw, fw, fh, &mk(0), ox, 0.0, 1.0);
            blit(&mut fb, fw, fw, fh, &mk(bw as u32), ox + bw as f64, 0.0, 1.0);
            // La columna x muestra el píxel lógico floor(x + 0.5 - ox).
            for x in (ox.ceil() as usize)..(ox + 2.0 * bw as f64).floor() as usize {
                let want = (x as f64 + 0.5 - ox).floor() as u32;
                assert_eq!(fb[x], want, "ox={ox} x={x}: {:?}", &fb[8..30]);
            }
        }
    }
}

/// Distancia del punto `p` al segmento a-b.
fn seg_dist(a: (f64, f64), b: (f64, f64), p: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    (a.0 + t * dx - p.0).hypot(a.1 + t * dy - p.1)
}

/// Applies the active reading color filter (`Sepia` or hue-preserving `Dark`
/// lightness inversion) strictly inside a rendered page rectangle.
fn apply_page_theme(
    fb: &mut [u32],
    stride: usize,
    fw: usize,
    fh: usize,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    theme: PageTheme,
) {
    let x0 = (x.floor() as isize).clamp(0, fw as isize) as usize;
    let y0 = (y.floor() as isize).clamp(0, fh as isize) as usize;
    let x1 = ((x + w).ceil() as isize).clamp(0, fw as isize) as usize;
    let y1 = ((y + h).ceil() as isize).clamp(0, fh as isize) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    match theme {
        PageTheme::Normal => {}
        PageTheme::Sepia => {
            for row in y0..y1 {
                let slice = &mut fb[row * stride + x0..row * stride + x1];
                for px in slice {
                    let c = *px;
                    let r = (((c >> 16) & 0xFF) * 246) / 255;
                    let g = (((c >> 8) & 0xFF) * 236) / 255;
                    let b = ((c & 0xFF) * 214) / 255;
                    *px = (r << 16) | (g << 8) | b;
                }
            }
        }
        PageTheme::Dark => {
            for row in y0..y1 {
                let slice = &mut fb[row * stride + x0..row * stride + x1];
                for px in slice {
                    let c = *px;
                    let r = (c >> 16) & 0xFF;
                    let g = (c >> 8) & 0xFF;
                    let b = c & 0xFF;
                    let mn = r.min(g).min(b);
                    let mx = r.max(g).max(b);
                    let sum = mn + mx;
                    let ri = 255 + r - sum;
                    let gi = 255 + g - sum;
                    let bi = 255 + b - sum;
                    let ro = 26 + (ri * 204) / 255;
                    let go = 29 + (gi * 203) / 255;
                    let bo = 36 + (bi * 202) / 255;
                    *px = (ro << 16) | (go << 8) | bo;
                }
            }
        }
    }
}
