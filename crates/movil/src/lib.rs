//! Cota PDF para tablet y móvil (estilo limpio tipo GoodNotes).
//!
//! - Biblioteca con tarjetas limpias: «Importar» abre el selector del sistema;
//!   tocar un plano lo abre; «Quitar» (dos toques) lo borra.
//! - Barra superior limpia: volver, panel lateral de páginas con miniaturas,
//!   título, indicador interactivo de página (`3 / 12`), ajuste y deshacer.
//! - Barra de herramientas centrada: Bolígrafo, Subrayador y Borrador con
//!   colores predeterminados + selector HSV y código `#HEX` personalizado, y
//!   grosor ajustable (3 accesos rápidos + deslizador continuo) en las tres
//!   herramientas.
//! - Lápiz (S Pen): pinta, subraya o borra (con aro de grosor visible); la
//!   mano desplaza y hace zoom, y mientras el lápiz está cerca la palma no
//!   mueve nada.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use softbuffer::{Context, Surface};
use visor_core::gestos::{Fling, Gesture, Gestures};
use visor_core::motor::render::geom::Pt;
use visor_core::ui::{draw_stroke, draw_stroke_multiply, Canvas, Text};
use visor_core::Viewer;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, StartCause, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

#[cfg(target_os = "android")]
mod android;
mod prefs;
mod ui_tablet;

use ui_tablet::{
    downscale_thumb, draw_hue_bar, draw_line, draw_popover_shadow, draw_sv_square, fill_alpha,
    fill_circle, fill_rrect, format_hex, hsv_to_u32, icon_back, icon_close, icon_color_wheel,
    icon_eraser, icon_fit_page, icon_fit_width, icon_highlighter, icon_next, icon_pen,
    icon_sidebar, icon_undo, parse_hex, stroke_circle, stroke_rrect, u32_to_hsv, u32_to_rgb_f32,
    ACCENT, ACCENT_SOFT, BORDER, CANVAS_BG, CARD_BG, DANGER, DIVIDER, ORANGE, POPOVER_BG,
    SIDEBAR_BG, SURFACE_ALT, TEXT_DISABLED, TEXT_PRIMARY, TEXT_SECONDARY, TOOL_BAR_BG, TOP_BAR_BG,
};

/// Aviso de que hay mosaicos nuevos que pintar.
pub struct Wake;

/// Lo que depende del sistema: importar y recibir documentos.
pub trait Platform {
    /// Abrir el selector de archivos para importar PDF a la biblioteca.
    fn import(&mut self) -> Result<(), String> {
        Err("Importar solo está en la tablet o el móvil".into())
    }
    /// Documento que hay que abrir (importado, «Abrir con», «Compartir»), o
    /// un error para enseñar.
    fn take(&mut self) -> Option<Result<PathBuf, String>> {
        None
    }
    /// Se está copiando algo a la biblioteca.
    fn busy(&mut self) -> bool {
        false
    }
    /// Márgenes del sistema `(arriba, abajo)` en píxeles físicos (barra de
    /// estado / cámara arriba y barra de gestos abajo).
    fn insets(&mut self) -> (i32, i32) {
        (0, 0)
    }
}

/// Escritorio (pruebas): sin importar.
pub struct Desktop;
impl Platform for Desktop {}

/// Botones de la barra.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    Prev,
    Next,
    Sidebar,
    FitPage,
    FitWidth,
    Back,
    Import,
    Tool(Ink),
    Color(usize),
    ColorPicker,
    Width(usize),
    WidthPicker,
    Undo,
}

/// Qué hace el lápiz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    Pen,
    Highlighter,
    Eraser,
}

/// Panel flotante abierto debajo de la barra.
#[derive(Clone, Debug, PartialEq)]
enum Popover {
    Color {
        hue: f32,
        sat: f32,
        val: f32,
        hex_buf: String,
        /// Primer toque en el teclado HEX sustituye el código actual.
        hex_fresh: bool,
    },
    Size,
}

/// Acción dentro de un panel flotante.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PopHit {
    PresetColor(u32),
    HexDigit(char),
    HexBackspace,
    HexClear,
    SizePreset(usize),
    Close,
}

/// Control arrastrable activo dentro de la UI (deslizadores o panel lateral).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragControl {
    Sv(u64),
    Hue(u64),
    SizeSlider(u64),
}

/// Colores predeterminados típicos del bolígrafo (5 ranuras editables con HEX).
pub(crate) const DEFAULT_PEN_PALETTE: [u32; 5] = [0x18191D, 0x1D5CE5, 0xD92D20, 0x168A47, 0x7C3AED];
/// Colores predeterminados típicos del subrayador (5 ranuras editables con HEX).
pub(crate) const DEFAULT_HL_PALETTE: [u32; 5] = [0xFFE629, 0x7CF05B, 0xFF80B5, 0x5CE1FF, 0xFFB347];
/// Paleta rápida adicional dentro del selector de color.
const EXTRA_PEN_SWATCHES: [u32; 10] = [
    0x111827, 0x4B5563, 0x0F766E, 0x2563EB, 0x4F46E5,
    0x9333EA, 0xDB2777, 0xDC2626, 0xEA580C, 0x92400E,
];
const EXTRA_HL_SWATCHES: [u32; 10] = [
    0xFEF08A, 0xFDE047, 0xBBF7D0, 0x86EFAC, 0xA5F3FC,
    0x93C5FD, 0xDDD6FE, 0xFBCFE8, 0xFECACA, 0xFED7AA,
];

/// Grosores predeterminados (px lógicos por unidad de escala) y límites.
pub(crate) const DEFAULT_PEN_WIDTHS: [f64; 3] = [1.4, 2.6, 4.8];
pub(crate) const PEN_MIN: f64 = 0.8;
pub(crate) const PEN_MAX: f64 = 16.0;

pub(crate) const DEFAULT_HL_WIDTHS: [f64; 3] = [12.0, 20.0, 32.0];
pub(crate) const HL_MIN: f64 = 6.0;
pub(crate) const HL_MAX: f64 = 48.0;

pub(crate) const DEFAULT_ERASER_WIDTHS: [f64; 3] = [9.0, 18.0, 34.0];
pub(crate) const ERASER_MIN: f64 = 5.0;
pub(crate) const ERASER_MAX: f64 = 56.0;

/// Identificador del lápiz cuando interactúa con la interfaz o la biblioteca.
const PEN_ID: u64 = u64::MAX - 1;

/// Un plano de la biblioteca.
#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub modified: SystemTime,
}

/// Estado del arrastre táctil del panel lateral de páginas.
struct SidebarDrag {
    id: u64,
    start_y: f64,
    last_y: f64,
    last_t: f64,
    vy: f64,
    moved: bool,
}

/// Lo que se ve y cómo responde a los dedos y al lápiz, sin ventana (sirve
/// igual en Android, en el escritorio y en las pruebas).
pub struct Screen {
    viewer: Option<Viewer>,
    text: Option<Text>,
    bold: Option<Text>,
    gestures: Gestures,
    fling: Option<Fling>,
    t0: Instant,
    scale: f64,
    /// Aviso abajo (o en el centro si no hay nada más).
    message: Option<String>,
    buttons: Vec<(Button, [f64; 4])>,
    /// Tras un doble toque (el siguiente vuelve al ancho de página).
    zoomed: bool,
    /// Ya se ajustó la primera vez que hubo tamaño.
    fitted: bool,
    /// Carpeta de la biblioteca (None: sin biblioteca).
    library: Option<PathBuf>,
    entries: Vec<Entry>,
    list_scroll: f64,
    /// Filas de la lista (índice, caja, caja del botón «Quitar»).
    rows: Vec<(usize, [f64; 4], [f64; 4])>,
    /// Fila con «¿Quitar?» pendiente de confirmar.
    confirm: Option<usize>,
    /// Se está importando algo.
    importing: bool,
    /// Dimensiones de la ventana.
    width: f64,
    height: f64,
    /// Márgenes del sistema (barra de estado arriba y barra de gestos abajo) en píxeles físicos.
    top_inset: f64,
    bottom_inset: f64,

    // --- Herramientas de lápiz, colores HEX y grosores ---
    ink: Ink,
    pen_palette: [u32; 5],
    hl_palette: [u32; 5],
    pen_color: usize,
    hl_color: usize,
    pen_widths: [f64; 3],
    hl_widths: [f64; 3],
    eraser_widths: [f64; 3],
    pen_width_idx: usize,
    hl_width_idx: usize,
    eraser_width_idx: usize,
    stroke: Option<(Ink, Vec<(f64, f64)>)>,
    /// Posición actual del borrador (en coordenadas de pantalla) para mostrar su aro.
    eraser_pos: Option<(f64, f64)>,
    /// Hasta cuándo se ignoran los dedos (el lápiz está o acaba de estar cerca).
    pen_until: f64,
    /// Fichero del documento abierto (para guardar lo pintado).
    doc_path: Option<PathBuf>,

    // --- Popovers (selector de color HEX/HSV y grosor) ---
    popover: Option<Popover>,
    popover_rect: Option<[f64; 4]>,
    popover_hits: Vec<(PopHit, [f64; 4])>,
    sv_rect: Option<[f64; 4]>,
    hue_rect: Option<[f64; 4]>,
    slider_rect: Option<[f64; 4]>,
    drag_control: Option<DragControl>,

    // --- Panel lateral izquierdo de páginas (miniaturas) ---
    sidebar_open: bool,
    sidebar_scroll: f64,
    sidebar_max_scroll: f64,
    sidebar_fling: Option<Fling>,
    sidebar_drag: Option<SidebarDrag>,
    sidebar_width: f64,
    sidebar_close_rect: Option<[f64; 4]>,
    sidebar_thumbs: Vec<(usize, [f64; 4])>,
    sidebar_last_page: Option<usize>,
    thumb_cache: HashMap<(usize, usize, u32), Arc<(u32, u32, Vec<u32>)>>,

    /// Indicador flotante de página («Pág. 4 de 12») al desplazarse.
    page_toast_until: f64,

    // --- Persistencia automática (trazos, última página y preferencias) ---
    /// Última página abierta de cada fichero de la biblioteca.
    saved_pages: HashMap<String, usize>,
    /// Página pendiente de restaurar al terminar el primer ajuste de tamaño.
    pending_page: Option<usize>,
    /// Última página ya persistida del documento actual.
    last_saved_page: Option<usize>,
    /// Autoguardado del PDF unos 2 s después de pintar, borrar o deshacer.
    autosave_at: Option<Instant>,
    /// Guardado diferido de la página actual tras desplazarse.
    state_save_at: Option<Instant>,
}

impl Screen {
    pub fn new(scale: f64) -> Screen {
        Screen {
            viewer: None,
            text: Text::new(false),
            bold: Text::new(true),
            gestures: Gestures::new(scale),
            fling: None,
            t0: Instant::now(),
            scale,
            message: None,
            buttons: Vec::new(),
            zoomed: false,
            fitted: false,
            library: None,
            entries: Vec::new(),
            list_scroll: 0.0,
            rows: Vec::new(),
            confirm: None,
            importing: false,
            width: 0.0,
            height: 0.0,
            top_inset: 0.0,
            bottom_inset: 0.0,
            ink: Ink::Pen,
            pen_palette: DEFAULT_PEN_PALETTE,
            hl_palette: DEFAULT_HL_PALETTE,
            pen_color: 0,
            hl_color: 0,
            pen_widths: DEFAULT_PEN_WIDTHS,
            hl_widths: DEFAULT_HL_WIDTHS,
            eraser_widths: DEFAULT_ERASER_WIDTHS,
            pen_width_idx: 1,
            hl_width_idx: 1,
            eraser_width_idx: 1,
            stroke: None,
            eraser_pos: None,
            pen_until: f64::MIN,
            doc_path: None,
            popover: None,
            popover_rect: None,
            popover_hits: Vec::new(),
            sv_rect: None,
            hue_rect: None,
            slider_rect: None,
            drag_control: None,
            sidebar_open: false,
            sidebar_scroll: 0.0,
            sidebar_max_scroll: 0.0,
            sidebar_fling: None,
            sidebar_drag: None,
            sidebar_width: 0.0,
            sidebar_close_rect: None,
            sidebar_thumbs: Vec::new(),
            sidebar_last_page: None,
            thumb_cache: HashMap::new(),
            page_toast_until: f64::MIN,
            saved_pages: HashMap::new(),
            pending_page: None,
            last_saved_page: None,
            autosave_at: None,
            state_save_at: None,
        }
    }

    pub fn set_scale(&mut self, scale: f64) {
        self.scale = scale;
        self.gestures.set_scale(scale);
    }

    /// Ajusta los márgenes del sistema (barra de estado arriba y gestos abajo),
    /// en píxeles físicos. Devuelve `true` si cambió algo y conviene repintar.
    pub fn set_insets(&mut self, top: f64, bottom: f64) -> bool {
        let top = top.max(0.0).round();
        let bottom = bottom.max(0.0).round();
        if (top - self.top_inset).abs() < 0.5 && (bottom - self.bottom_inset).abs() < 0.5 {
            return false;
        }
        self.top_inset = top;
        self.bottom_inset = bottom;
        if self.width > 0.0 && self.height > 0.0 {
            let bar = self.bar_height() as u32;
            if let Some(v) = self.viewer.as_mut() {
                v.resize(self.width as u32, (self.height as u32).saturating_sub(bar));
            }
        }
        true
    }

    fn now(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    /// Selecciona la herramienta de lápiz (útil en capturas y pruebas).
    pub fn set_ink(&mut self, ink: Ink) {
        self.ink = ink;
        if ink == Ink::Eraser && matches!(self.popover, Some(Popover::Color { .. })) {
            self.popover = None;
        }
    }

    /// Abre o cierra el panel lateral izquierdo de páginas.
    pub fn set_sidebar_open(&mut self, open: bool) {
        self.sidebar_open = open;
        self.sidebar_fling = None;
        self.sidebar_drag = None;
        if !open {
            if let Some(v) = self.viewer.as_mut() {
                v.want_thumbnails(1, 0);
            }
        }
    }

    /// Abre el selector de color/HEX para la herramienta actual (bolígrafo o subrayador).
    pub fn open_color_picker(&mut self) {
        if self.ink == Ink::Eraser {
            self.ink = Ink::Pen;
        }
        let col = self.active_color_u32();
        let (hue, sat, val) = u32_to_hsv(col);
        self.popover = Some(Popover::Color {
            hue,
            sat,
            val,
            hex_buf: format_hex(col),
            hex_fresh: true,
        });
    }

    /// Abre el selector de grosor para la herramienta actual (bolígrafo, subrayador o borrador).
    pub fn open_size_picker(&mut self) {
        self.popover = Some(Popover::Size);
    }

    /// Aplica un color HEX (p. ej. `"#FF6B00"`) a la ranura activa del bolígrafo o subrayador.
    pub fn set_active_hex(&mut self, hex: &str) -> bool {
        let Some(col) = parse_hex(hex) else { return false };
        self.set_active_color_u32(col);
        if let Some(Popover::Color { hue, sat, val, hex_buf, hex_fresh }) = self.popover.as_mut() {
            let (h, s, v) = u32_to_hsv(col);
            *hue = h;
            *sat = s;
            *val = v;
            *hex_buf = format_hex(col);
            *hex_fresh = false;
        }
        self.persist_prefs();
        true
    }

    /// Color activo de la herramienta actual (0xRRGGBB).
    pub fn active_color_u32(&self) -> u32 {
        match self.ink {
            Ink::Highlighter => self.hl_palette[self.hl_color],
            _ => self.pen_palette[self.pen_color],
        }
    }

    fn set_active_color_u32(&mut self, col: u32) {
        let col = col & 0xFF_FFFF;
        match self.ink {
            Ink::Highlighter => self.hl_palette[self.hl_color] = col,
            _ => self.pen_palette[self.pen_color] = col,
        }
    }

    /// Grosor lógico actual (en dp) y rango `(min, max)` de la herramienta activa.
    fn active_width_info(&self) -> (f64, f64, f64) {
        match self.ink {
            Ink::Pen => (self.pen_widths[self.pen_width_idx], PEN_MIN, PEN_MAX),
            Ink::Highlighter => (self.hl_widths[self.hl_width_idx], HL_MIN, HL_MAX),
            Ink::Eraser => (self.eraser_widths[self.eraser_width_idx], ERASER_MIN, ERASER_MAX),
        }
    }

    fn set_active_width(&mut self, w: f64) {
        match self.ink {
            Ink::Pen => self.pen_widths[self.pen_width_idx] = w.clamp(PEN_MIN, PEN_MAX),
            Ink::Highlighter => self.hl_widths[self.hl_width_idx] = w.clamp(HL_MIN, HL_MAX),
            Ink::Eraser => self.eraser_widths[self.eraser_width_idx] = w.clamp(ERASER_MIN, ERASER_MAX),
        }
    }

    fn active_width_presets(&self) -> (&[f64; 3], usize) {
        match self.ink {
            Ink::Pen => (&self.pen_widths, self.pen_width_idx),
            Ink::Highlighter => (&self.hl_widths, self.hl_width_idx),
            Ink::Eraser => (&self.eraser_widths, self.eraser_width_idx),
        }
    }

    /// Alto de la barra superior (margen de barra de estado + 1 fila en biblioteca o 2 en documento).
    pub fn bar_height(&self) -> f64 {
        let row = self.top_inset + self.top_row_height();
        if self.viewer.is_some() {
            row + self.tool_row_height()
        } else {
            row
        }
    }

    fn top_row_height(&self) -> f64 {
        (50.0 * self.scale).round()
    }

    fn tool_row_height(&self) -> f64 {
        (50.0 * self.scale).round()
    }

    /// Usa `dir` como biblioteca (se crea si no existe) y carga preferencias y páginas guardadas.
    pub fn set_library(&mut self, dir: PathBuf) {
        let _ = std::fs::create_dir_all(&dir);
        let p = prefs::load_prefs(&dir);
        self.ink = p.ink;
        self.pen_palette = p.pen_palette;
        self.hl_palette = p.hl_palette;
        self.pen_color = p.pen_color;
        self.hl_color = p.hl_color;
        self.pen_widths = p.pen_widths;
        self.hl_widths = p.hl_widths;
        self.eraser_widths = p.eraser_widths;
        self.pen_width_idx = p.pen_width_idx;
        self.hl_width_idx = p.hl_width_idx;
        self.eraser_width_idx = p.eraser_width_idx;
        self.saved_pages = prefs::load_pages(&dir);
        self.library = Some(dir);
        self.refresh_library();
    }

    fn persist_prefs(&self) {
        let Some(dir) = &self.library else { return };
        let p = prefs::ToolPrefs {
            ink: self.ink,
            pen_palette: self.pen_palette,
            hl_palette: self.hl_palette,
            pen_color: self.pen_color,
            hl_color: self.hl_color,
            pen_widths: self.pen_widths,
            hl_widths: self.hl_widths,
            eraser_widths: self.eraser_widths,
            pen_width_idx: self.pen_width_idx,
            hl_width_idx: self.hl_width_idx,
            eraser_width_idx: self.eraser_width_idx,
        };
        prefs::save_prefs(dir, &p);
    }

    fn doc_key(&self) -> Option<String> {
        let p = self.doc_path.as_ref()?;
        if !self.library.as_ref().is_some_and(|d| p.starts_with(d)) {
            return None;
        }
        Some(p.file_name()?.to_string_lossy().into_owned())
    }

    fn persist_current_page(&mut self) {
        self.state_save_at = None;
        let (Some(dir), Some(key), Some(v)) = (&self.library, self.doc_key(), &self.viewer) else {
            return;
        };
        let cur = v.current_page();
        if self.last_saved_page == Some(cur) && self.saved_pages.get(&key) == Some(&cur) {
            return;
        }
        self.saved_pages.insert(key, cur);
        self.last_saved_page = Some(cur);
        prefs::save_pages(dir, &self.saved_pages);
    }

    /// Olvida la última página recordada al quitar un PDF de la biblioteca.
    pub fn forget_page(&mut self, path: &Path) {
        let Some(dir) = &self.library else { return };
        let Some(name) = path.file_name().map(|s| s.to_string_lossy().into_owned()) else {
            return;
        };
        if self.saved_pages.remove(&name).is_some() {
            prefs::save_pages(dir, &self.saved_pages);
        }
    }

    fn schedule_autosave(&mut self) {
        self.autosave_at = Some(Instant::now() + Duration::from_secs(2));
    }

    fn schedule_state_save(&mut self) {
        self.state_save_at = Some(Instant::now() + Duration::from_millis(1500));
    }

    /// Vuelve a leer la biblioteca (los más recientes primero).
    pub fn refresh_library(&mut self) {
        let Some(dir) = &self.library else { return };
        let mut v: Vec<Entry> = std::fs::read_dir(dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .filter_map(|e| {
                        let path = e.path();
                        let file = path.file_name()?.to_string_lossy().to_string();
                        if file.starts_with('.') || !file.to_lowercase().ends_with(".pdf") {
                            return None;
                        }
                        let md = e.metadata().ok()?;
                        let name = file[..file.len() - 4].to_string();
                        Some(Entry {
                            path,
                            name,
                            size: md.len(),
                            modified: md.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        v.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.name.cmp(&b.name)));
        self.entries = v;
        self.confirm = None;
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn set_importing(&mut self, busy: bool) {
        self.importing = busy;
    }

    pub fn open(&mut self, path: &Path, notify: Box<dyn Fn() + Send + Sync>) {
        let opened = visor_core::motor::sync::guard(|| Viewer::open(path, notify))
            .unwrap_or_else(|| Err(visor_core::motor::Error::invalid("fallo interno")));
        match opened {
            Ok(v) => {
                if let Some(e) = self.save() {
                    self.message = Some(e);
                }
                let page_count = v.page_count();
                self.viewer = Some(v);
                self.doc_path = Some(path.to_path_buf());
                self.stroke = None;
                self.eraser_pos = None;
                self.message = None;
                self.fitted = false;
                self.zoomed = false;
                self.fling = None;
                self.popover = None;
                self.drag_control = None;
                self.sidebar_open = false;
                self.sidebar_scroll = 0.0;
                self.sidebar_fling = None;
                self.sidebar_drag = None;
                self.sidebar_last_page = None;
                self.thumb_cache.clear();
                self.page_toast_until = f64::MIN;
                self.autosave_at = None;
                self.state_save_at = None;
                // Restaurar la última página en la que se quedó este documento.
                let saved = self
                    .doc_key()
                    .and_then(|k| self.saved_pages.get(&k).copied())
                    .filter(|&p| p > 0 && p < page_count);
                self.pending_page = saved;
                self.last_saved_page = saved.or(Some(0));
                // Abrir un plano lo sube al principio de la biblioteca.
                if self.library.as_ref().is_some_and(|d| path.starts_with(d)) {
                    if let Ok(f) = std::fs::File::options().append(true).open(path) {
                        let _ = f.set_modified(SystemTime::now());
                    }
                }
            }
            Err(e) => self.message = Some(format!("No se pudo abrir el PDF: {e}")),
        }
    }

    /// Guarda preferencias, página actual y lo pintado en el documento (solo biblioteca).
    pub fn save(&mut self) -> Option<String> {
        self.autosave_at = None;
        self.persist_prefs();
        self.persist_current_page();
        let (Some(v), Some(p)) = (self.viewer.as_mut(), self.doc_path.as_ref()) else { return None };
        if !v.is_dirty() || !self.library.as_ref().is_some_and(|d| p.starts_with(d)) {
            return None;
        }
        v.save_to(p).err().map(|e| format!("No se pudo guardar: {e}"))
    }

    /// Cierra el documento (guardando lo pintado y la página actual) y vuelve a la biblioteca.
    pub fn close(&mut self) -> bool {
        if let Some(e) = self.save() {
            self.message = Some(e);
        }
        self.stroke = None;
        self.eraser_pos = None;
        self.popover = None;
        self.drag_control = None;
        self.sidebar_open = false;
        self.sidebar_fling = None;
        self.sidebar_drag = None;
        self.thumb_cache.clear();
        self.pending_page = None;
        self.last_saved_page = None;
        self.autosave_at = None;
        self.state_save_at = None;
        self.doc_path = None;
        if self.viewer.take().is_none() {
            return false;
        }
        self.fling = None;
        self.gestures.cancel();
        self.refresh_library();
        true
    }

    pub fn set_message(&mut self, m: impl Into<String>) {
        self.message = Some(m.into());
    }

    pub fn has_document(&self) -> bool {
        self.viewer.is_some()
    }

    /// Todo pintado y nítido (para capturas y pruebas).
    pub fn settled(&self) -> bool {
        self.viewer.as_ref().is_none_or(|v| v.sharp() && v.idle())
    }

    fn show_page_toast(&mut self) {
        if self.viewer.as_ref().is_some_and(|v| v.page_count() > 1) {
            self.page_toast_until = self.now() + 1.4;
        }
    }

    /// Pinta la pantalla entera en `buf` (w×h). Devuelve cuándo volver a pintar.
    pub fn paint(&mut self, buf: &mut [u32], w: usize, h: usize) -> Option<Instant> {
        let bar = (self.bar_height() as usize).min(h);
        let (vw, vh) = (w, h - bar);
        self.width = w as f64;
        self.height = h as f64;
        let mut wake = None;
        if let Some(v) = self.viewer.as_mut() {
            if vw > 0 && vh > 0 {
                if !self.fitted {
                    v.resize(vw as u32, vh as u32);
                    v.fit_width();
                    if let Some(p) = self.pending_page.take() {
                        v.goto_page(p);
                    }
                    self.fitted = true;
                }
                // Pinta directamente en la zona del documento dentro de `buf`.
                wake = v.render(&mut buf[bar * w..h * w], vw as u32, vh as u32);
            }
            self.paint_stroke(buf, w, h, bar);
            self.paint_eraser_cursor(buf, w, h);
            if self.sidebar_open {
                self.paint_sidebar(buf, w, h, bar);
            } else {
                self.sidebar_thumbs.clear();
                self.sidebar_close_rect = None;
                self.sidebar_width = 0.0;
                if let Some(v) = self.viewer.as_mut() {
                    v.want_thumbnails(1, 0);
                }
            }
            self.paint_page_toast(buf, w, h, bar);
        } else if self.library.is_some() {
            self.paint_library(buf, w, h, bar);
        } else {
            buf[bar * w..h * w].fill(CANVAS_BG);
            self.paint_welcome(buf, w, h);
        }
        self.paint_bar(buf, w, h, bar);
        self.paint_popover(buf, w, h, bar);
        self.paint_message(buf, w, h);

        // Deslizamiento en curso, indicador de página, autoguardado o pulsación larga.
        if self.fling.is_some() || self.sidebar_fling.is_some() {
            let step = if cfg!(target_os = "android") { 8 } else { 14 };
            let soon = Instant::now() + Duration::from_millis(step);
            wake = Some(wake.map_or(soon, |w: Instant| w.min(soon)));
        }
        let now = self.now();
        if self.page_toast_until > now {
            let at = self.t0 + Duration::from_secs_f64(self.page_toast_until);
            wake = Some(wake.map_or(at, |w: Instant| w.min(at)));
        }
        if let Some(at) = self.autosave_at {
            wake = Some(wake.map_or(at, |w: Instant| w.min(at)));
        }
        if let Some(at) = self.state_save_at {
            wake = Some(wake.map_or(at, |w: Instant| w.min(at)));
        }
        if let Some(t) = self.gestures.next_poll() {
            let at = self.t0 + Duration::from_secs_f64(t.max(0.0));
            wake = Some(wake.map_or(at, |w: Instant| w.min(at)));
        }
        wake
    }

    /// Grosor en píxeles de pantalla y color RGB `[0..1]` de una herramienta.
    fn stroke_style(&self, tool: Ink) -> (f64, [f32; 3]) {
        match tool {
            Ink::Highlighter => (
                self.hl_widths[self.hl_width_idx] * self.scale,
                u32_to_rgb_f32(self.hl_palette[self.hl_color]),
            ),
            _ => (
                self.pen_widths[self.pen_width_idx] * self.scale,
                u32_to_rgb_f32(self.pen_palette[self.pen_color]),
            ),
        }
    }

    fn eraser_radius_px(&self) -> f64 {
        self.eraser_widths[self.eraser_width_idx] * 0.5 * self.scale
    }

    /// El trazo que se está pintando en directo con el lápiz.
    fn paint_stroke(&self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        let Some((tool, pts)) = &self.stroke else { return };
        if *tool == Ink::Eraser || pts.is_empty() {
            return;
        }
        let (width, _) = self.stroke_style(*tool);
        let color = match *tool {
            Ink::Highlighter => self.hl_palette[self.hl_color],
            _ => self.pen_palette[self.pen_color],
        };
        let sp: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| (x as f32, (y + bar as f64) as f32)).collect();
        let mut cv = Canvas { px: buf, w, h };
        if *tool == Ink::Pen {
            draw_stroke(&mut cv, &sp, width as f32, color);
        } else {
            draw_stroke_multiply(&mut cv, &sp, width as f32, color, bar as i32);
        }
    }

    /// Aro sutil del tamaño real del borrador mientras se borra.
    fn paint_eraser_cursor(&self, buf: &mut [u32], w: usize, h: usize) {
        let Some((ex, ey)) = self.eraser_pos else { return };
        let r = self.eraser_radius_px() as f32;
        let s = self.scale as f32;
        let mut cv = Canvas { px: buf, w, h };
        fill_circle(&mut cv, ex as f32, ey as f32, r, 0xFFFFFF, 40);
        stroke_circle(&mut cv, ex as f32, ey as f32, r, (1.8 * s).max(1.2), 0x1F2937, 210);
        stroke_circle(&mut cv, ex as f32, ey as f32, (r - 1.2 * s).max(1.0), (1.0 * s).max(1.0), 0xFFFFFF, 210);
    }

    /// Indicador flotante discreto («Pág. 4 de 12») cuando te desplazas en un PDF de varias páginas.
    fn paint_page_toast(&mut self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        if self.now() > self.page_toast_until {
            return;
        }
        let Some(v) = self.viewer.as_ref() else { return };
        let pages = v.page_count();
        if pages <= 1 {
            return;
        }
        let page = v.current_page() + 1;
        let Some(t) = self.text.as_mut() else { return };
        let s = self.scale as f32;
        let label = format!("Pág. {page} de {pages}");
        let sz = 13.5 * s;
        let tw = t.width(&label, sz);
        let pw = tw + 26.0 * s;
        let ph = 32.0 * s;
        let x = w as f32 - pw - 16.0 * s;
        let y = (h as f32 - self.bottom_inset as f32 - ph - 18.0 * s).max(bar as f32 + 10.0 * s);
        let mut cv = Canvas { px: buf, w, h };
        fill_rrect(&mut cv, x, y, pw, ph, ph * 0.5, 0x181A20, 225);
        stroke_rrect(&mut cv, x, y, pw, ph, ph * 0.5, (1.0 * s).max(1.0), BORDER, 200);
        t.draw(&mut cv, x + 13.0 * s, y + ph * 0.5 + sz * 0.35, &label, sz, TEXT_PRIMARY);
    }

    // ------------------------------------------------------------------
    // Panel lateral izquierdo de páginas (estilo GoodNotes)
    // ------------------------------------------------------------------

    fn paint_sidebar(&mut self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        let s = self.scale as f32;
        let sw = (198.0 * s).min(w as f32 * 0.42).max(130.0 * s).min(w as f32);
        self.sidebar_width = sw as f64;
        let top = bar as f32;
        let sh = (h as f32 - top).max(0.0);
        if sh <= 0.0 {
            return;
        }
        let (n, current) = match self.viewer.as_ref() {
            Some(v) => (v.page_count(), v.current_page()),
            None => return,
        };

        let mut cv = Canvas { px: buf, w, h };
        // Sombra suave proyectada sobre el documento a la derecha del panel.
        fill_alpha(&mut cv, sw as i32, bar as i32, (sw + 10.0 * s) as i32, h as i32, 0x000000, 48);
        fill_alpha(&mut cv, sw as i32, bar as i32, (sw + 4.0 * s) as i32, h as i32, 0x000000, 68);
        // Fondo del panel lateral.
        cv.fill(0, bar as i32, sw as i32, h as i32, SIDEBAR_BG);
        cv.fill((sw - (1.0 * s).max(1.0)) as i32, bar as i32, sw as i32, h as i32, BORDER);

        // Cabecera del panel lateral.
        let hh = 42.0 * s;
        let header_y = top;
        let list_y = top + hh;
        let list_h = (h as f32 - list_y).max(0.0);

        self.sidebar_thumbs.clear();
        let mut req_range: Option<(usize, usize)> = None;

        if n > 0 && list_h > 0.0 {
            let pad = 16.0 * s;
            let tw = (sw - 2.0 * pad).max(40.0 * s);
            let label_h = 26.0 * s;
            let gap = 10.0 * s;
            let mut pos = Vec::with_capacity(n);
            let mut y_acc = 12.0 * s;
            if let Some(v) = self.viewer.as_ref() {
                for i in 0..n {
                    let th = (tw * v.page_aspect(i)).clamp(tw * 0.45, tw * 1.75);
                    pos.push((y_acc, th));
                    y_acc += th + label_h + gap;
                }
            }
            let total_h = y_acc + 12.0 * s + self.bottom_inset as f32;
            self.sidebar_max_scroll = (total_h - list_h).max(0.0) as f64;

            // Al cambiar de página en el visor, seguimos la página actual en el panel.
            if self.sidebar_last_page != Some(current) {
                self.sidebar_last_page = Some(current);
                let (ptop, pth) = pos[current.min(n - 1)];
                let cur_scroll = self.sidebar_scroll as f32;
                if ptop < cur_scroll + 8.0 * s || ptop + pth + label_h > cur_scroll + list_h {
                    self.sidebar_scroll = ((ptop - list_h * 0.30).max(0.0)) as f64;
                }
            }
            self.sidebar_scroll = self.sidebar_scroll.clamp(0.0, self.sidebar_max_scroll);
            let scroll = self.sidebar_scroll as f32;

            let first = pos.partition_point(|&(ptop, pth)| ptop + pth + label_h < scroll);
            let mut last = first;

            for (i, &(ptop, pth)) in pos.iter().enumerate().skip(first) {
                let y = list_y + ptop - scroll;
                if y > h as f32 {
                    break;
                }
                last = i;
                let x0 = pad;
                let is_cur = i == current;
                // Caja clicable (miniatura + etiqueta).
                let hit_y0 = y.max(list_y);
                let hit_y1 = (y + pth + label_h).min(h as f32);
                if hit_y1 > hit_y0 {
                    self.sidebar_thumbs.push((i, [0.0, hit_y0 as f64, sw as f64, hit_y1 as f64]));
                }

                // Marco de la tarjeta de miniatura.
                let card_r = 6.0 * s;
                let border_w = if is_cur { 2.5 * s } else { 1.0 * s };
                if y + pth > list_y {
                    // Hoja blanca de fondo (recortada bajo la cabecera).
                    let cy0 = y.max(list_y);
                    let cy1 = (y + pth).min(h as f32);
                    if cy1 > cy0 {
                        cv.fill(x0 as i32, cy0 as i32, (x0 + tw) as i32, cy1 as i32, 0xFFFFFF);
                    }
                    // Imagen de la miniatura si ya está lista.
                    if let Some(bmp) = self.viewer.as_ref().and_then(|v| v.thumbnail(i)) {
                        let dw = tw.round().max(1.0) as u32;
                        let dh = pth.round().max(1.0) as u32;
                        let key = (i, Arc::as_ptr(&bmp) as usize, dw);
                        let img = self
                            .thumb_cache
                            .entry(key)
                            .or_insert_with(|| Arc::new((dw, dh, downscale_thumb(&bmp, dw, dh))))
                            .clone();
                        let (iw, ih, px) = (img.0, img.1, &img.2);
                        let dx0 = x0.round().max(0.0) as usize;
                        let len = (iw as usize).min(w.saturating_sub(dx0));
                        let min_y = list_y.ceil() as i32;
                        for yy in 0..ih {
                            let sy = y.round() as i32 + yy as i32;
                            if sy < min_y || sy >= h as i32 {
                                continue;
                            }
                            let src = &px[(yy * iw) as usize..(yy * iw) as usize + len];
                            let dst = &mut cv.px[sy as usize * w + dx0..sy as usize * w + dx0 + len];
                            dst.copy_from_slice(src);
                        }
                    }
                    // Borde de selección (azul brillante en la página actual).
                    if y >= list_y - 2.0 * s {
                        stroke_rrect(
                            &mut cv,
                            x0 - border_w * 0.5,
                            y - border_w * 0.5,
                            tw + border_w,
                            pth + border_w,
                            card_r,
                            border_w,
                            if is_cur { ACCENT } else { BORDER },
                            255,
                        );
                    }
                }
                // Pastilla con el número de página debajo de cada miniatura.
                let ly = y + pth + 5.0 * s;
                if ly >= list_y && ly + 18.0 * s <= h as f32 {
                    if let Some(t) = self.text.as_mut() {
                        let num = (i + 1).to_string();
                        let sz = 12.0 * s;
                        let lw = t.width(&num, sz);
                        if is_cur {
                            let pw = (lw + 14.0 * s).max(24.0 * s);
                            let ph = 18.0 * s;
                            let px = x0 + (tw - pw) * 0.5;
                            fill_rrect(&mut cv, px, ly, pw, ph, ph * 0.5, ACCENT, 255);
                            t.draw(&mut cv, px + (pw - lw) * 0.5, ly + ph * 0.5 + sz * 0.35, &num, sz, 0xFFFFFF);
                        } else {
                            t.draw(&mut cv, x0 + (tw - lw) * 0.5, ly + 13.0 * s, &num, sz, TEXT_SECONDARY);
                        }
                    }
                }
            }
            req_range = Some((first, (last + 2).min(n - 1)));
        }

        // Cabecera pintada encima para recortar limpiamente el scroll.
        cv.fill(0, header_y as i32, (sw - (1.0 * s).max(1.0)) as i32, (header_y + hh) as i32, SIDEBAR_BG);
        cv.fill(0, (header_y + hh - (1.0 * s).max(1.0)) as i32, sw as i32, (header_y + hh) as i32, DIVIDER);
        if let Some(b) = self.bold.as_mut() {
            let title = format!("Páginas ({n})");
            let sz = 13.5 * s;
            b.draw(&mut cv, 14.0 * s, header_y + hh * 0.5 + sz * 0.35, &title, sz, TEXT_PRIMARY);
        }
        // Botón cerrar `×` en la cabecera del panel.
        let cs = 28.0 * s;
        let cx0 = sw - cs - 8.0 * s;
        let cy0 = header_y + (hh - cs) * 0.5;
        fill_rrect(&mut cv, cx0, cy0, cs, cs, cs * 0.5, SURFACE_ALT, 255);
        icon_close(&mut cv, cx0 + cs * 0.5, cy0 + cs * 0.5, s * 0.85, TEXT_SECONDARY);
        self.sidebar_close_rect = Some([cx0 as f64, cy0 as f64, (cx0 + cs) as f64, (cy0 + cs) as f64]);

        if let (Some(v), Some((a, b))) = (self.viewer.as_mut(), req_range) {
            v.want_thumbnails(a, b);
        }
    }

    // ------------------------------------------------------------------
    // Biblioteca limpia con tarjetas redondeadas
    // ------------------------------------------------------------------

    fn row_height(&self) -> f64 {
        (82.0 * self.scale).round()
    }

    fn list_max_scroll(&self) -> f64 {
        let content = self.entries.len() as f64 * self.row_height() + 24.0 * self.scale + self.bottom_inset;
        (content - (self.height - self.bar_height())).max(0.0)
    }

    fn paint_library(&mut self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        let s = self.scale as f32;
        let mut cv = Canvas { px: buf, w, h };
        cv.fill(0, bar as i32, w as i32, h as i32, CANVAS_BG);
        self.rows.clear();
        let rh = self.row_height() as f32;
        let (Some(t), Some(b)) = (self.text.as_mut(), self.bold.as_mut()) else { return };
        if self.entries.is_empty() {
            let cx = w as f32 / 2.0;
            let y = h as f32 * 0.42;
            let title = "Tu biblioteca está vacía";
            let tw = b.width(title, 22.0 * s);
            b.draw(&mut cv, cx - tw / 2.0, y, title, 22.0 * s, TEXT_PRIMARY);
            for (k, l) in [
                "Pulsa «Importar» para traer planos o apuntes desde Archivos o Drive.",
                "También puedes abrir un PDF desde otra app con «Abrir con» o «Compartir».",
            ]
            .iter()
            .enumerate()
            {
                let l = t.fit(l, 15.0 * s, w as f32 - 48.0 * s);
                let lw = t.width(&l, 15.0 * s);
                t.draw(&mut cv, cx - lw / 2.0, y + (36.0 + 26.0 * k as f32) * s, &l, 15.0 * s, TEXT_SECONDARY);
            }
            return;
        }
        // En tablets anchas centramos la columna de tarjetas para una lectura más limpia.
        let max_col = (780.0 * s).min(w as f32 - 32.0 * s);
        let col_x = ((w as f32 - max_col) * 0.5).max(16.0 * s);
        let top = bar as f32 + 14.0 * s - self.list_scroll as f32;
        let today = days(SystemTime::now());

        for (i, e) in self.entries.iter().enumerate() {
            let y0 = top + i as f32 * rh;
            let card_h = rh - 10.0 * s;
            if y0 + card_h < bar as f32 || y0 > h as f32 {
                continue;
            }
            // Tarjeta redondeada.
            fill_rrect(&mut cv, col_x, y0, max_col, card_h, 12.0 * s, CARD_BG, 255);
            stroke_rrect(&mut cv, col_x, y0, max_col, card_h, 12.0 * s, (1.0 * s).max(1.0), BORDER, 160);

            // Icono de documento PDF.
            let (ix, iy, iw, ih) = (col_x + 14.0 * s, y0 + 13.0 * s, 34.0 * s, card_h - 26.0 * s);
            fill_rrect(&mut cv, ix, iy, iw, ih, 4.0 * s, 0xF4F5F7, 255);
            let f = 9.0 * s;
            cv.poly(&[(ix + iw - f, iy), (ix + iw, iy), (ix + iw, iy + f)], CARD_BG);
            cv.poly(&[(ix + iw - f, iy), (ix + iw - f, iy + f), (ix + iw, iy + f)], 0xCBD5E1);
            let ly = iy + ih * 0.66;
            fill_rrect(&mut cv, ix + 5.0 * s, ly, iw - 10.0 * s, 3.0 * s, 1.5 * s, ORANGE, 255);

            // Botón redondeado «Quitar» a la derecha.
            let confirming = self.confirm == Some(i);
            let label = if confirming { "¿Quitar?" } else { "Quitar" };
            let size = 13.5 * s;
            let qw = t.width(label, size) + 26.0 * s;
            let qh = 36.0 * s;
            let qx1 = col_x + max_col - 14.0 * s;
            let qy0 = y0 + (card_h - qh) * 0.5;
            let qx0 = qx1 - qw;
            fill_rrect(&mut cv, qx0, qy0, qw, qh, qh * 0.5, if confirming { DANGER } else { SURFACE_ALT }, 255);
            t.draw(
                &mut cv,
                qx0 + 13.0 * s,
                qy0 + qh * 0.5 + size * 0.35,
                label,
                size,
                if confirming { 0xFFFFFF } else { TEXT_SECONDARY },
            );

            // Nombre y metadatos.
            let tx = ix + iw + 16.0 * s;
            let max_tw = (qx0 - tx - 14.0 * s).max(40.0 * s);
            let name = b.fit(&e.name, 16.5 * s, max_tw);
            b.draw(&mut cv, tx, y0 + card_h * 0.43, &name, 16.5 * s, TEXT_PRIMARY);
            let d = days(e.modified);
            let when = if d == today {
                "hoy".to_string()
            } else if d + 1 == today {
                "ayer".to_string()
            } else {
                let (yy, mm, dd) = civil(d);
                format!("{dd}/{mm}/{yy}")
            };
            let info = format!("{} · {}", size_text(e.size), when);
            t.draw(&mut cv, tx, y0 + card_h * 0.74, &info, 13.0 * s, TEXT_SECONDARY);

            self.rows.push((
                i,
                [col_x as f64, y0 as f64, (col_x + max_col) as f64, (y0 + card_h) as f64],
                [qx0 as f64, qy0 as f64, qx1 as f64, (qy0 + qh) as f64],
            ));
        }
    }

    fn paint_welcome(&mut self, buf: &mut [u32], w: usize, h: usize) {
        let s = self.scale as f32;
        let mut cv = Canvas { px: buf, w, h };
        let cx = w as f32 / 2.0;
        let mut y = h as f32 * 0.42;
        if let Some(b) = self.bold.as_mut() {
            let tw = b.width("Cota PDF", 28.0 * s);
            b.draw(&mut cv, cx - tw / 2.0, y, "Cota PDF", 28.0 * s, TEXT_PRIMARY);
        }
        y += 42.0 * s;
        if let Some(t) = self.text.as_mut() {
            let l = "Abre un plano con «Abrir con» → Cota PDF";
            let lw = t.width(l, 16.0 * s);
            t.draw(&mut cv, cx - lw / 2.0, y, l, 16.0 * s, TEXT_SECONDARY);
        }
    }

    fn paint_message(&mut self, buf: &mut [u32], w: usize, h: usize) {
        let s = self.scale as f32;
        let msg = match (&self.message, self.importing) {
            (Some(m), _) => m.clone(),
            (None, true) => "Importando…".to_string(),
            _ => return,
        };
        let Some(t) = self.text.as_mut() else { return };
        let mut cv = Canvas { px: buf, w, h };
        let size = 14.0 * s;
        let m = t.fit(&msg, size, w as f32 - 48.0 * s);
        let mw = t.width(&m, size);
        let pw = mw + 30.0 * s;
        let ph = size + 20.0 * s;
        let x0 = (w as f32 - pw) * 0.5;
        let y0 = h as f32 - self.bottom_inset as f32 - ph - 22.0 * s;
        fill_rrect(&mut cv, x0, y0, pw, ph, ph * 0.5, 0x181A20, 235);
        stroke_rrect(&mut cv, x0, y0, pw, ph, ph * 0.5, (1.0 * s).max(1.0), BORDER, 220);
        t.draw(&mut cv, x0 + 15.0 * s, y0 + ph * 0.5 + size * 0.35, &m, size, TEXT_PRIMARY);
    }

    // ------------------------------------------------------------------
    // Barra superior + barra de herramientas estilo GoodNotes
    // ------------------------------------------------------------------

    fn paint_bar(&mut self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        let s = self.scale as f32;
        let top_off = self.top_inset as f32;
        let top_h = self.top_row_height() as f32;
        let top_end = (top_off + top_h).min(bar as f32);
        let tool_h = self.tool_row_height() as f32;
        let wf = w as f32;
        let can_undo = self.viewer.as_ref().is_some_and(|v| v.can_undo());
        let info = self.viewer.as_ref().map(|v| (v.current_page(), v.page_count(), v.title().to_string()));
        let has_library = self.library.is_some();
        let ink = self.ink;
        let sidebar_open = self.sidebar_open;
        let color_open = matches!(self.popover, Some(Popover::Color { .. }));
        let size_open = matches!(self.popover, Some(Popover::Size));
        let active_col = self.active_color_u32();
        let (cur_w, w_min, w_max) = self.active_width_info();
        let pen_col = self.pen_palette[self.pen_color];
        let hl_col = self.hl_palette[self.hl_color];
        let palette = if ink == Ink::Highlighter { self.hl_palette } else { self.pen_palette };
        let sel_col = if ink == Ink::Highlighter { self.hl_color } else { self.pen_color };
        let (w_presets, sel_w) = {
            let (p, i) = self.active_width_presets();
            (*p, i)
        };

        let mut cv = Canvas { px: buf, w, h };
        self.buttons.clear();

        // Fondo de la barra de estado + fila superior.
        cv.fill(0, 0, w as i32, top_end as i32, TOP_BAR_BG);

        let (Some(t), Some(bold)) = (self.text.as_mut(), self.bold.as_mut()) else { return };
        let pad = 12.0 * s;

        match info {
            Some((page, pages, title)) => {
                // === FILA 1: navegación limpia ===
                let bh = 34.0 * s;
                let y0 = top_off + (top_h - bh) * 0.5;
                let cy = top_off + top_h * 0.5;
                let compact = wf < 640.0 * s;

                // Izquierda: [‹] Biblioteca + [Icono páginas] + Título.
                let mut lx = pad;
                if has_library {
                    let bw = 36.0 * s;
                    fill_rrect(&mut cv, lx, y0, bw, bh, 9.0 * s, SURFACE_ALT, 255);
                    icon_back(&mut cv, lx + bw * 0.5, cy, s, TEXT_PRIMARY);
                    self.buttons.push((Button::Back, [lx as f64, y0 as f64, (lx + bw) as f64, (y0 + bh) as f64]));
                    lx += bw + 8.0 * s;
                }
                // Botón barra lateral de páginas.
                let sb_w = 38.0 * s;
                fill_rrect(
                    &mut cv,
                    lx,
                    y0,
                    sb_w,
                    bh,
                    9.0 * s,
                    if sidebar_open { ACCENT_SOFT } else { SURFACE_ALT },
                    255,
                );
                if sidebar_open {
                    stroke_rrect(&mut cv, lx, y0, sb_w, bh, 9.0 * s, (1.5 * s).max(1.0), ACCENT, 255);
                }
                icon_sidebar(
                    &mut cv,
                    lx + sb_w * 0.5,
                    cy,
                    s,
                    if sidebar_open { ACCENT } else { TEXT_PRIMARY },
                );
                self.buttons.push((Button::Sidebar, [lx as f64, y0 as f64, (lx + sb_w) as f64, (y0 + bh) as f64]));
                lx += sb_w + 12.0 * s;

                // Derecha: [Undo] · [FitWidth] [FitPage] · [‹] [ 3 / 12 ] [›]
                let mut rx = wf - pad;
                let icon_bw = 36.0 * s;

                // Deshacer.
                rx -= icon_bw;
                fill_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, SURFACE_ALT, if can_undo { 255 } else { 130 });
                icon_undo(&mut cv, rx + icon_bw * 0.5, cy, s, if can_undo { TEXT_PRIMARY } else { TEXT_DISABLED });
                self.buttons.push((Button::Undo, [rx as f64, y0 as f64, (rx + icon_bw) as f64, (y0 + bh) as f64]));
                rx -= 8.0 * s;

                // Ajustar al ancho / Ajustar a página.
                if !compact {
                    rx -= icon_bw;
                    fill_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, SURFACE_ALT, 255);
                    icon_fit_width(&mut cv, rx + icon_bw * 0.5, cy, s, TEXT_PRIMARY);
                    self.buttons.push((Button::FitWidth, [rx as f64, y0 as f64, (rx + icon_bw) as f64, (y0 + bh) as f64]));
                    rx -= 6.0 * s;

                    rx -= icon_bw;
                    fill_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, SURFACE_ALT, 255);
                    icon_fit_page(&mut cv, rx + icon_bw * 0.5, cy, s, TEXT_PRIMARY);
                    self.buttons.push((Button::FitPage, [rx as f64, y0 as f64, (rx + icon_bw) as f64, (y0 + bh) as f64]));
                    rx -= 10.0 * s;
                }

                // Selector de página: [‹] [ 3 / 12 ] [›] (tocar la pastilla abre el panel de páginas).
                let nav_w = 28.0 * s;
                let p_label = format!("{} / {}", page + 1, pages.max(1));
                let psz = 13.5 * s;
                let plw = t.width(&p_label, psz);
                let pill_w = (plw + 22.0 * s).max(58.0 * s);

                if pages > 1 {
                    rx -= nav_w;
                    fill_rrect(&mut cv, rx, y0, nav_w, bh, 8.0 * s, SURFACE_ALT, if page + 1 < pages { 255 } else { 110 });
                    icon_next(&mut cv, rx + nav_w * 0.5, cy, s * 0.85, if page + 1 < pages { TEXT_PRIMARY } else { TEXT_DISABLED });
                    self.buttons.push((Button::Next, [rx as f64, y0 as f64, (rx + nav_w) as f64, (y0 + bh) as f64]));
                    rx -= 4.0 * s;
                }

                rx -= pill_w;
                fill_rrect(&mut cv, rx, y0, pill_w, bh, bh * 0.5, if sidebar_open { ACCENT_SOFT } else { SURFACE_ALT }, 255);
                if sidebar_open {
                    stroke_rrect(&mut cv, rx, y0, pill_w, bh, bh * 0.5, (1.2 * s).max(1.0), ACCENT, 255);
                }
                t.draw(&mut cv, rx + (pill_w - plw) * 0.5, cy + psz * 0.35, &p_label, psz, TEXT_PRIMARY);
                self.buttons.push((Button::Sidebar, [rx as f64, y0 as f64, (rx + pill_w) as f64, (y0 + bh) as f64]));

                if pages > 1 {
                    rx -= 4.0 * s + nav_w;
                    fill_rrect(&mut cv, rx, y0, nav_w, bh, 8.0 * s, SURFACE_ALT, if page > 0 { 255 } else { 110 });
                    icon_back(&mut cv, rx + nav_w * 0.5, cy, s * 0.85, if page > 0 { TEXT_PRIMARY } else { TEXT_DISABLED });
                    self.buttons.push((Button::Prev, [rx as f64, y0 as f64, (rx + nav_w) as f64, (y0 + bh) as f64]));
                }

                // Título del documento en el espacio libre entre izquierda y derecha.
                let title_max = rx - lx - 14.0 * s;
                if title_max > 48.0 * s {
                    let tsz = 15.0 * s;
                    let name = bold.fit(&title, tsz, title_max);
                    bold.draw(&mut cv, lx, cy + tsz * 0.35, &name, tsz, TEXT_PRIMARY);
                }

                // === FILA 2: barra de herramientas centrada tipo GoodNotes ===
                cv.fill(0, top_end as i32, w as i32, bar as i32, TOOL_BAR_BG);
                cv.fill(0, top_end as i32, w as i32, (top_end + (1.0 * s).max(1.0)) as i32, DIVIDER);
                cv.fill(0, (bar as f32 - (1.0 * s).max(1.0)) as i32, w as i32, bar as i32, 0x14151A);

                let tcy = top_end + tool_h * 0.5;
                let tbh = 36.0 * s;
                let ty0 = tcy - tbh * 0.5;

                // Calculamos el ancho total de la tira centrada para centrarla perfectamente.
                let tool_btn_w = 42.0 * s;
                let tool_gap = 6.0 * s;
                let div_gap = 12.0 * s;
                let tools_w = 3.0 * tool_btn_w + 2.0 * tool_gap;

                let n_swatches = if compact { 3 } else { 5 };
                let sw_btn = 32.0 * s;
                let sw_gap = 4.0 * s;
                let colors_w = if ink != Ink::Eraser {
                    n_swatches as f32 * sw_btn + n_swatches as f32 * sw_gap + sw_btn + div_gap * 2.0
                } else {
                    0.0
                };

                let w_btn = 32.0 * s;
                let w_gap = 4.0 * s;
                let size_label = format!("{:.0}", cur_w.round());
                let ssz = 12.0 * s;
                let size_pill_w = (t.width(&size_label, ssz) + 18.0 * s).max(36.0 * s);
                let widths_w = div_gap * 2.0 + 3.0 * w_btn + 2.0 * w_gap + 6.0 * s + size_pill_w;

                let total_w = tools_w + colors_w + widths_w;
                let mut tx = ((wf - total_w) * 0.5).max(pad);

                // Grupo 1: Bolígrafo, Subrayador, Borrador.
                for tool in [Ink::Pen, Ink::Highlighter, Ink::Eraser] {
                    let active = ink == tool;
                    fill_rrect(
                        &mut cv,
                        tx,
                        ty0,
                        tool_btn_w,
                        tbh,
                        10.0 * s,
                        if active { ACCENT_SOFT } else { SURFACE_ALT },
                        if active { 255 } else { 170 },
                    );
                    if active {
                        stroke_rrect(&mut cv, tx, ty0, tool_btn_w, tbh, 10.0 * s, (1.5 * s).max(1.0), ACCENT, 255);
                    }
                    let icx = tx + tool_btn_w * 0.5;
                    let col = if active { TEXT_PRIMARY } else { TEXT_SECONDARY };
                    match tool {
                        Ink::Pen => icon_pen(&mut cv, icx, tcy, s, col, pen_col),
                        Ink::Highlighter => icon_highlighter(&mut cv, icx, tcy, s, col, hl_col),
                        Ink::Eraser => icon_eraser(&mut cv, icx, tcy, s, col),
                    }
                    self.buttons.push((Button::Tool(tool), [tx as f64, ty0 as f64, (tx + tool_btn_w) as f64, (ty0 + tbh) as f64]));
                    tx += tool_btn_w + tool_gap;
                }
                tx -= tool_gap;

                // Grupo 2: Colores predeterminados + Rueda HEX (para bolígrafo y subrayador).
                if ink != Ink::Eraser {
                    tx += div_gap;
                    cv.fill(tx as i32, (ty0 + 6.0 * s) as i32, (tx + (1.0 * s).max(1.0)) as i32, (ty0 + tbh - 6.0 * s) as i32, BORDER);
                    tx += div_gap;

                    for k in 0..n_swatches {
                        let cx = tx + sw_btn * 0.5;
                        let selected = k == sel_col;
                        let r = if selected { 11.5 * s } else { 9.5 * s };
                        if selected {
                            stroke_circle(&mut cv, cx, tcy, r + 2.6 * s, (2.0 * s).max(1.5), 0xFFFFFF, 240);
                        }
                        fill_circle(&mut cv, cx, tcy, r, palette[k], 255);
                        // Sutil borde para que colores muy oscuros (negro) destaquen en la barra oscura.
                        stroke_circle(&mut cv, cx, tcy, r, (1.0 * s).max(1.0), 0xFFFFFF, if selected { 90 } else { 65 });
                        self.buttons.push((Button::Color(k), [tx as f64, ty0 as f64, (tx + sw_btn) as f64, (ty0 + tbh) as f64]));
                        tx += sw_btn + sw_gap;
                    }
                    // Botón rueda cromática / HEX personalizado.
                    if color_open {
                        fill_rrect(&mut cv, tx, ty0 + 2.0 * s, sw_btn, tbh - 4.0 * s, 9.0 * s, ACCENT_SOFT, 255);
                        stroke_rrect(&mut cv, tx, ty0 + 2.0 * s, sw_btn, tbh - 4.0 * s, 9.0 * s, (1.4 * s).max(1.0), ACCENT, 255);
                    }
                    icon_color_wheel(&mut cv, tx + sw_btn * 0.5, tcy, 10.5 * s);
                    fill_circle(&mut cv, tx + sw_btn * 0.5, tcy, 4.2 * s, active_col, 255);
                    self.buttons.push((Button::ColorPicker, [tx as f64, ty0 as f64, (tx + sw_btn) as f64, (ty0 + tbh) as f64]));
                    tx += sw_btn;
                }

                // Grupo 3: 3 puntos de grosor rápido + pastilla de deslizador (para las 3 herramientas).
                tx += div_gap;
                cv.fill(tx as i32, (ty0 + 6.0 * s) as i32, (tx + (1.0 * s).max(1.0)) as i32, (ty0 + tbh - 6.0 * s) as i32, BORDER);
                tx += div_gap;

                for k in 0..3 {
                    let active = k == sel_w;
                    fill_rrect(
                        &mut cv,
                        tx,
                        ty0 + 2.0 * s,
                        w_btn,
                        tbh - 4.0 * s,
                        9.0 * s,
                        if active { ACCENT_SOFT } else { SURFACE_ALT },
                        if active { 255 } else { 140 },
                    );
                    if active {
                        stroke_rrect(&mut cv, tx, ty0 + 2.0 * s, w_btn, tbh - 4.0 * s, 9.0 * s, (1.3 * s).max(1.0), ACCENT, 255);
                    }
                    let frac = ((w_presets[k] - w_min) / (w_max - w_min).max(1.0)).clamp(0.0, 1.0) as f32;
                    let dot_r = (3.0 + frac * 6.5) * s;
                    let cx = tx + w_btn * 0.5;
                    if ink == Ink::Eraser {
                        stroke_circle(&mut cv, cx, tcy, dot_r, (1.8 * s).max(1.2), if active { TEXT_PRIMARY } else { TEXT_SECONDARY }, 255);
                    } else {
                        let dot_col = if active { TEXT_PRIMARY } else { TEXT_SECONDARY };
                        fill_circle(&mut cv, cx, tcy, dot_r, dot_col, 255);
                    }
                    self.buttons.push((Button::Width(k), [tx as f64, ty0 as f64, (tx + w_btn) as f64, (ty0 + tbh) as f64]));
                    tx += w_btn + w_gap;
                }
                tx += 2.0 * s;

                // Pastilla de grosor numérico (abre el deslizador continuo).
                fill_rrect(
                    &mut cv,
                    tx,
                    ty0 + 3.0 * s,
                    size_pill_w,
                    tbh - 6.0 * s,
                    (tbh - 6.0 * s) * 0.5,
                    if size_open { ACCENT_SOFT } else { SURFACE_ALT },
                    255,
                );
                if size_open {
                    stroke_rrect(&mut cv, tx, ty0 + 3.0 * s, size_pill_w, tbh - 6.0 * s, (tbh - 6.0 * s) * 0.5, (1.3 * s).max(1.0), ACCENT, 255);
                }
                let slw = t.width(&size_label, ssz);
                t.draw(&mut cv, tx + (size_pill_w - slw) * 0.5, tcy + ssz * 0.35, &size_label, ssz, TEXT_PRIMARY);
                self.buttons.push((Button::WidthPicker, [tx as f64, ty0 as f64, (tx + size_pill_w) as f64, (ty0 + tbh) as f64]));
            }
            None => {
                // === CABECERA DE LA BIBLIOTECA ===
                cv.fill(0, (bar as f32 - (1.0 * s).max(1.0)) as i32, w as i32, bar as i32, DIVIDER);
                let bh = 36.0 * s;
                let y0 = top_off + (top_h - bh) * 0.5;
                let cy = top_off + top_h * 0.5;
                if has_library {
                    let label = "+ Importar";
                    let sz = 14.0 * s;
                    let lw = bold.width(label, sz);
                    let bw = lw + 28.0 * s;
                    let x0 = wf - pad - bw;
                    fill_rrect(&mut cv, x0, y0, bw, bh, bh * 0.5, ACCENT, 255);
                    bold.draw(&mut cv, x0 + 14.0 * s, cy + sz * 0.35, label, sz, 0xFFFFFF);
                    self.buttons.push((Button::Import, [x0 as f64, y0 as f64, (x0 + bw) as f64, (y0 + bh) as f64]));
                }
                fill_rrect(&mut cv, pad, y0 + 7.0 * s, 4.0 * s, bh - 14.0 * s, 2.0 * s, ACCENT, 255);
                let title = if has_library { "Biblioteca" } else { "Cota PDF" };
                let tsz = 17.5 * s;
                bold.draw(&mut cv, pad + 14.0 * s, cy + tsz * 0.35, title, tsz, TEXT_PRIMARY);
            }
        }
    }

    // ------------------------------------------------------------------
    // Popovers flotantes: Selector de color (HSV + HEX) y Grosor
    // ------------------------------------------------------------------

    fn paint_popover(&mut self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        self.popover_rect = None;
        self.popover_hits.clear();
        self.sv_rect = None;
        self.hue_rect = None;
        self.slider_rect = None;
        let Some(pop) = self.popover.clone() else { return };
        let s = self.scale as f32;
        let wf = w as f32;
        let hf = h as f32;
        let active_col = self.active_color_u32();
        let (cur_w, w_min, w_max) = self.active_width_info();
        let ink = self.ink;
        let (presets, sel_w) = {
            let (p, i) = self.active_width_presets();
            (*p, i)
        };

        let mut cv = Canvas { px: buf, w, h };
        let (Some(t), Some(bold)) = (self.text.as_mut(), self.bold.as_mut()) else { return };

        match pop {
            Popover::Color { hue, sat, val, hex_buf, .. } => {
                let pw = (324.0 * s).min(wf - 20.0 * s);
                let pad = 14.0 * s;
                let inner_w = pw - 2.0 * pad;
                let sv_h = 104.0 * s;
                let hue_h = 20.0 * s;
                let swatch_h = 26.0 * s;
                let hex_row_h = 32.0 * s;
                let key_h = 30.0 * s;
                let key_gap = 5.0 * s;
                let ph = pad
                    + 24.0 * s // título
                    + 8.0 * s
                    + sv_h
                    + 10.0 * s
                    + hue_h
                    + 12.0 * s
                    + swatch_h
                    + 12.0 * s
                    + hex_row_h
                    + 10.0 * s
                    + key_h * 2.0
                    + key_gap
                    + pad;
                let px = ((wf - pw) * 0.5).clamp(10.0 * s, (wf - pw - 10.0 * s).max(10.0 * s));
                let py = (bar as f32 + 8.0 * s).min((hf - self.bottom_inset as f32 - ph - 10.0 * s).max(bar as f32 + 4.0 * s));

                draw_popover_shadow(&mut cv, px, py, pw, ph, 14.0 * s, s);
                fill_rrect(&mut cv, px, py, pw, ph, 14.0 * s, POPOVER_BG, 255);
                stroke_rrect(&mut cv, px, py, pw, ph, 14.0 * s, (1.2 * s).max(1.0), BORDER, 255);
                self.popover_rect = Some([px as f64, py as f64, (px + pw) as f64, (py + ph) as f64]);

                // Título + botón cerrar.
                let mut y = py + pad;
                let title = if ink == Ink::Highlighter { "Color de subrayador" } else { "Color de bolígrafo" };
                bold.draw(&mut cv, px + pad, y + 16.0 * s, title, 14.5 * s, TEXT_PRIMARY);
                let cs = 24.0 * s;
                let cx0 = px + pw - pad - cs;
                fill_rrect(&mut cv, cx0, y, cs, cs, cs * 0.5, SURFACE_ALT, 255);
                icon_close(&mut cv, cx0 + cs * 0.5, y + cs * 0.5, s * 0.78, TEXT_SECONDARY);
                self.popover_hits.push((PopHit::Close, [cx0 as f64, y as f64, (cx0 + cs) as f64, (y + cs) as f64]));
                y += 24.0 * s + 8.0 * s;

                // Cuadrado SV (saturación × brillo).
                let sx = px + pad;
                draw_sv_square(&mut cv, sx, y, inner_w, sv_h, hue);
                stroke_rrect(&mut cv, sx, y, inner_w, sv_h, 4.0 * s, (1.0 * s).max(1.0), BORDER, 220);
                let hx = sx + sat.clamp(0.0, 1.0) * inner_w;
                let hy = y + (1.0 - val.clamp(0.0, 1.0)) * sv_h;
                stroke_circle(&mut cv, hx, hy, 7.5 * s, (2.2 * s).max(1.5), 0xFFFFFF, 255);
                stroke_circle(&mut cv, hx, hy, 9.0 * s, (1.0 * s).max(1.0), 0x000000, 160);
                self.sv_rect = Some([sx as f64, y as f64, (sx + inner_w) as f64, (y + sv_h) as f64]);
                y += sv_h + 10.0 * s;

                // Barra de tono (Hue).
                draw_hue_bar(&mut cv, sx, y, inner_w, hue_h);
                stroke_rrect(&mut cv, sx, y, inner_w, hue_h, 4.0 * s, (1.0 * s).max(1.0), BORDER, 200);
                let hkx = sx + (hue.rem_euclid(360.0) / 360.0) * inner_w;
                fill_circle(&mut cv, hkx, y + hue_h * 0.5, 9.5 * s, hsv_to_u32(hue, 1.0, 1.0), 255);
                stroke_circle(&mut cv, hkx, y + hue_h * 0.5, 9.5 * s, (2.4 * s).max(1.6), 0xFFFFFF, 255);
                self.hue_rect = Some([sx as f64, y as f64, (sx + inner_w) as f64, (y + hue_h) as f64]);
                y += hue_h + 12.0 * s;

                // Fila de 10 muestras rápidas predeterminadas.
                let extras = if ink == Ink::Highlighter { &EXTRA_HL_SWATCHES } else { &EXTRA_PEN_SWATCHES };
                let cell = inner_w / extras.len() as f32;
                let r = (cell * 0.36).min(10.5 * s);
                for (k, &col) in extras.iter().enumerate() {
                    let cx = sx + (k as f32 + 0.5) * cell;
                    let cy = y + swatch_h * 0.5;
                    fill_circle(&mut cv, cx, cy, r, col, 255);
                    if col == active_col {
                        stroke_circle(&mut cv, cx, cy, r + 2.2 * s, (1.8 * s).max(1.2), 0xFFFFFF, 255);
                    } else {
                        stroke_circle(&mut cv, cx, cy, r, (1.0 * s).max(1.0), 0xFFFFFF, 55);
                    }
                    self.popover_hits.push((
                        PopHit::PresetColor(col),
                        [(sx + k as f32 * cell) as f64, y as f64, (sx + (k as f32 + 1.0) * cell) as f64, (y + swatch_h) as f64],
                    ));
                }
                y += swatch_h + 12.0 * s;

                // Fila del código HEX: [vista previa] [#RRGGBB] [Borrar] [⌫]
                fill_rrect(&mut cv, sx, y, 36.0 * s, hex_row_h, 8.0 * s, active_col, 255);
                stroke_rrect(&mut cv, sx, y, 36.0 * s, hex_row_h, 8.0 * s, (1.2 * s).max(1.0), 0xFFFFFF, 110);

                let bk_w = 42.0 * s;
                let clr_w = 42.0 * s;
                let fld_x = sx + 44.0 * s;
                let fld_w = (inner_w - 44.0 * s - bk_w - clr_w - 12.0 * s).max(70.0 * s);
                fill_rrect(&mut cv, fld_x, y, fld_w, hex_row_h, 8.0 * s, TOP_BAR_BG, 255);
                let valid = parse_hex(&hex_buf).is_some();
                stroke_rrect(
                    &mut cv,
                    fld_x,
                    y,
                    fld_w,
                    hex_row_h,
                    8.0 * s,
                    (1.3 * s).max(1.0),
                    if valid { ACCENT } else { DANGER },
                    220,
                );
                let hlabel = format!("#{hex_buf}");
                let hsz = 15.0 * s;
                bold.draw(&mut cv, fld_x + 12.0 * s, y + hex_row_h * 0.5 + hsz * 0.35, &hlabel, hsz, TEXT_PRIMARY);

                let clr_x = fld_x + fld_w + 6.0 * s;
                fill_rrect(&mut cv, clr_x, y, clr_w, hex_row_h, 8.0 * s, SURFACE_ALT, 255);
                let clw = t.width("C", 13.5 * s);
                t.draw(&mut cv, clr_x + (clr_w - clw) * 0.5, y + hex_row_h * 0.5 + 13.5 * s * 0.35, "C", 13.5 * s, TEXT_SECONDARY);
                self.popover_hits.push((PopHit::HexClear, [clr_x as f64, y as f64, (clr_x + clr_w) as f64, (y + hex_row_h) as f64]));

                let bk_x = clr_x + clr_w + 6.0 * s;
                fill_rrect(&mut cv, bk_x, y, bk_w, hex_row_h, 8.0 * s, SURFACE_ALT, 255);
                let blw = t.width("←", 15.0 * s);
                t.draw(&mut cv, bk_x + (bk_w - blw) * 0.5, y + hex_row_h * 0.5 + 15.0 * s * 0.35, "←", 15.0 * s, TEXT_PRIMARY);
                self.popover_hits.push((PopHit::HexBackspace, [bk_x as f64, y as f64, (bk_x + bk_w) as f64, (y + hex_row_h) as f64]));
                y += hex_row_h + 10.0 * s;

                // Teclado táctil HEX (2 filas × 8 teclas: 0-7 y 8-F) — funciona
                // nativamente en Android y escritorio sin teclado del sistema.
                const ROWS: [[char; 8]; 2] = [
                    ['0', '1', '2', '3', '4', '5', '6', '7'],
                    ['8', '9', 'A', 'B', 'C', 'D', 'E', 'F'],
                ];
                let kw = (inner_w - 7.0 * key_gap) / 8.0;
                let ksz = 14.0 * s;
                for (ri, row) in ROWS.iter().enumerate() {
                    let ky = y + ri as f32 * (key_h + key_gap);
                    for (ci, &ch) in row.iter().enumerate() {
                        let kx = sx + ci as f32 * (kw + key_gap);
                        fill_rrect(&mut cv, kx, ky, kw, key_h, 7.0 * s, SURFACE_ALT, 255);
                        let mut tmp = [0u8; 4];
                        let s_ch = ch.encode_utf8(&mut tmp);
                        let lw = bold.width(s_ch, ksz);
                        bold.draw(&mut cv, kx + (kw - lw) * 0.5, ky + key_h * 0.5 + ksz * 0.35, s_ch, ksz, TEXT_PRIMARY);
                        self.popover_hits.push((
                            PopHit::HexDigit(ch),
                            [kx as f64, ky as f64, (kx + kw) as f64, (ky + key_h) as f64],
                        ));
                    }
                }
            }
            Popover::Size => {
                let pw = (296.0 * s).min(wf - 20.0 * s);
                let pad = 16.0 * s;
                let inner_w = pw - 2.0 * pad;
                let preview_h = 54.0 * s;
                let slider_h = 28.0 * s;
                let presets_h = 34.0 * s;
                let ph = pad + 24.0 * s + 10.0 * s + preview_h + 12.0 * s + slider_h + 12.0 * s + presets_h + pad;
                let px = ((wf - pw) * 0.5).clamp(10.0 * s, (wf - pw - 10.0 * s).max(10.0 * s));
                let py = (bar as f32 + 8.0 * s).min((hf - self.bottom_inset as f32 - ph - 10.0 * s).max(bar as f32 + 4.0 * s));

                draw_popover_shadow(&mut cv, px, py, pw, ph, 14.0 * s, s);
                fill_rrect(&mut cv, px, py, pw, ph, 14.0 * s, POPOVER_BG, 255);
                stroke_rrect(&mut cv, px, py, pw, ph, 14.0 * s, (1.2 * s).max(1.0), BORDER, 255);
                self.popover_rect = Some([px as f64, py as f64, (px + pw) as f64, (py + ph) as f64]);

                let mut y = py + pad;
                let title = match ink {
                    Ink::Pen => "Grosor del bolígrafo",
                    Ink::Highlighter => "Grosor del subrayador",
                    Ink::Eraser => "Grosor del borrador",
                };
                bold.draw(&mut cv, px + pad, y + 16.0 * s, title, 14.5 * s, TEXT_PRIMARY);
                let val_txt = format!("{:.1} px", cur_w);
                let vsz = 13.5 * s;
                let vw = t.width(&val_txt, vsz);
                t.draw(&mut cv, px + pw - pad - 34.0 * s - vw, y + 16.0 * s, &val_txt, vsz, ACCENT);
                let cs = 24.0 * s;
                let cx0 = px + pw - pad - cs;
                fill_rrect(&mut cv, cx0, y, cs, cs, cs * 0.5, SURFACE_ALT, 255);
                icon_close(&mut cv, cx0 + cs * 0.5, y + cs * 0.5, s * 0.78, TEXT_SECONDARY);
                self.popover_hits.push((PopHit::Close, [cx0 as f64, y as f64, (cx0 + cs) as f64, (y + cs) as f64]));
                y += 24.0 * s + 10.0 * s;

                // Caja de vista previa en vivo.
                let sx = px + pad;
                fill_rrect(&mut cv, sx, y, inner_w, preview_h, 10.0 * s, 0xF8FAFC, 255);
                let pcy = y + preview_h * 0.5;
                if ink == Ink::Eraser {
                    let er = (cur_w as f32 * 0.5 * s).min(preview_h * 0.44);
                    // Líneas de muestra que borra + aro del borrador.
                    draw_line(&mut cv, sx + 20.0 * s, pcy - 6.0 * s, sx + inner_w - 20.0 * s, pcy - 6.0 * s, 2.0 * s, 0xCBD5E1, 255);
                    draw_line(&mut cv, sx + 20.0 * s, pcy + 6.0 * s, sx + inner_w - 20.0 * s, pcy + 6.0 * s, 2.0 * s, 0xCBD5E1, 255);
                    fill_circle(&mut cv, sx + inner_w * 0.5, pcy, er, 0xFFFFFF, 220);
                    stroke_circle(&mut cv, sx + inner_w * 0.5, pcy, er, (2.0 * s).max(1.5), ACCENT, 255);
                } else {
                    let thick = (cur_w as f32 * s).min(preview_h * 0.75);
                    let a = if ink == Ink::Highlighter { 165 } else { 255 };
                    draw_line(&mut cv, sx + 28.0 * s, pcy, sx + inner_w - 28.0 * s, pcy, thick, active_col, a);
                }
                y += preview_h + 12.0 * s;

                // Deslizador continuo.
                let track_h = 6.0 * s;
                let ty = y + (slider_h - track_h) * 0.5;
                let frac = ((cur_w - w_min) / (w_max - w_min).max(1.0)).clamp(0.0, 1.0) as f32;
                fill_rrect(&mut cv, sx, ty, inner_w, track_h, track_h * 0.5, SURFACE_ALT, 255);
                fill_rrect(&mut cv, sx, ty, (inner_w * frac).max(track_h), track_h, track_h * 0.5, ACCENT, 255);
                let kx = sx + frac * inner_w;
                fill_circle(&mut cv, kx, y + slider_h * 0.5, 11.0 * s, 0xFFFFFF, 255);
                stroke_circle(&mut cv, kx, y + slider_h * 0.5, 11.0 * s, (2.0 * s).max(1.5), ACCENT, 255);
                self.slider_rect = Some([sx as f64, y as f64, (sx + inner_w) as f64, (y + slider_h) as f64]);
                y += slider_h + 12.0 * s;

                // 3 accesos rápidos (Fino / Medio / Grueso).
                let gap = 8.0 * s;
                let bw = (inner_w - 2.0 * gap) / 3.0;
                let names = ["Fino", "Medio", "Grueso"];
                for k in 0..3 {
                    let bx = sx + k as f32 * (bw + gap);
                    let active = k == sel_w;
                    fill_rrect(&mut cv, bx, y, bw, presets_h, 9.0 * s, if active { ACCENT_SOFT } else { SURFACE_ALT }, 255);
                    if active {
                        stroke_rrect(&mut cv, bx, y, bw, presets_h, 9.0 * s, (1.3 * s).max(1.0), ACCENT, 255);
                    }
                    let txt = format!("{} ({:.0})", names[k], presets[k].round());
                    let sz = 12.0 * s;
                    let lw = t.width(&txt, sz);
                    t.draw(&mut cv, bx + (bw - lw) * 0.5, y + presets_h * 0.5 + sz * 0.35, &txt, sz, TEXT_PRIMARY);
                    self.popover_hits.push((PopHit::SizePreset(k), [bx as f64, y as f64, (bx + bw) as f64, (y + presets_h) as f64]));
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Entrada: toques, lápiz, popovers y panel lateral
    // ------------------------------------------------------------------

    fn update_popover_drag(&mut self, ctrl: DragControl, x: f64, y: f64) {
        match ctrl {
            DragControl::Sv(_) => {
                if let (Some(r), Some(Popover::Color { hue, sat, val, hex_buf, hex_fresh })) =
                    (self.sv_rect, self.popover.as_mut())
                {
                    let s = ((x - r[0]) / (r[2] - r[0]).max(1.0)).clamp(0.0, 1.0) as f32;
                    let v = (1.0 - (y - r[1]) / (r[3] - r[1]).max(1.0)).clamp(0.0, 1.0) as f32;
                    *sat = s;
                    *val = v;
                    let col = hsv_to_u32(*hue, s, v);
                    *hex_buf = format_hex(col);
                    *hex_fresh = true;
                    self.set_active_color_u32(col);
                }
            }
            DragControl::Hue(_) => {
                if let (Some(r), Some(Popover::Color { hue, sat, val, hex_buf, hex_fresh })) =
                    (self.hue_rect, self.popover.as_mut())
                {
                    let h = (((x - r[0]) / (r[2] - r[0]).max(1.0)).clamp(0.0, 0.9999) * 360.0) as f32;
                    *hue = h;
                    let col = hsv_to_u32(h, *sat, *val);
                    *hex_buf = format_hex(col);
                    *hex_fresh = true;
                    self.set_active_color_u32(col);
                }
            }
            DragControl::SizeSlider(_) => {
                if let Some(r) = self.slider_rect {
                    let frac = ((x - r[0]) / (r[2] - r[0]).max(1.0)).clamp(0.0, 1.0);
                    let (_, w_min, w_max) = self.active_width_info();
                    let w = w_min + frac * (w_max - w_min);
                    self.set_active_width((w * 10.0).round() / 10.0);
                }
            }
        }
    }

    /// Intenta consumir un evento táctil o de lápiz en el popover abierto.
    /// Devuelve `Some(redraw)` si el popover consumió el evento.
    fn handle_popover(&mut self, id: u64, phase: TouchPhase, x: f64, y: f64) -> Option<bool> {
        if self.popover.is_none() {
            return None;
        }
        // Si hay un deslizador arrastrándose, lo seguimos hasta soltar.
        if let Some(ctrl) = self.drag_control {
            let matches_id = match ctrl {
                DragControl::Sv(i) | DragControl::Hue(i) | DragControl::SizeSlider(i) => i == id,
            };
            if matches_id {
                match phase {
                    TouchPhase::Moved => {
                        self.update_popover_drag(ctrl, x, y);
                        return Some(true);
                    }
                    TouchPhase::Ended | TouchPhase::Cancelled => {
                        self.drag_control = None;
                        self.persist_prefs();
                        return Some(true);
                    }
                    TouchPhase::Started => {}
                }
            }
        }
        let rect = self.popover_rect?;
        let inside = x >= rect[0] && x < rect[2] && y >= rect[1] && y < rect[3];
        if !inside {
            if phase == TouchPhase::Started {
                // Tocar fuera del popover lo cierra (si tocó la barra, la barra aún puede actuar).
                self.popover = None;
                self.drag_control = None;
                if y < self.bar_height() {
                    return None;
                }
                return Some(true);
            }
            return None;
        }
        if phase == TouchPhase::Started {
            if let Some(r) = self.sv_rect {
                if x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3] {
                    let c = DragControl::Sv(id);
                    self.drag_control = Some(c);
                    self.update_popover_drag(c, x, y);
                    return Some(true);
                }
            }
            if let Some(r) = self.hue_rect {
                if x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3] {
                    let c = DragControl::Hue(id);
                    self.drag_control = Some(c);
                    self.update_popover_drag(c, x, y);
                    return Some(true);
                }
            }
            if let Some(r) = self.slider_rect {
                if x >= r[0] - 12.0 && x <= r[2] + 12.0 && y >= r[1] - 8.0 && y <= r[3] + 8.0 {
                    let c = DragControl::SizeSlider(id);
                    self.drag_control = Some(c);
                    self.update_popover_drag(c, x, y);
                    return Some(true);
                }
            }
            let hit = self
                .popover_hits
                .iter()
                .find(|(_, r)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3])
                .map(|h| h.0);
            if let Some(h) = hit {
                self.apply_pop_hit(h);
                return Some(true);
            }
        }
        Some(true)
    }

    fn apply_pop_hit(&mut self, h: PopHit) {
        match h {
            PopHit::Close => {
                self.popover = None;
                self.drag_control = None;
            }
            PopHit::PresetColor(col) => {
                self.set_active_color_u32(col);
                if let Some(Popover::Color { hue, sat, val, hex_buf, hex_fresh }) = self.popover.as_mut() {
                    let (hh, ss, vv) = u32_to_hsv(col);
                    *hue = hh;
                    *sat = ss;
                    *val = vv;
                    *hex_buf = format_hex(col);
                    *hex_fresh = true;
                }
                self.persist_prefs();
            }
            PopHit::HexDigit(ch) => self.push_hex_char(ch),
            PopHit::HexBackspace => self.backspace_hex(),
            PopHit::HexClear => {
                if let Some(Popover::Color { hex_buf, hex_fresh, .. }) = self.popover.as_mut() {
                    hex_buf.clear();
                    *hex_fresh = false;
                }
            }
            PopHit::SizePreset(k) => {
                match self.ink {
                    Ink::Pen => self.pen_width_idx = k.min(2),
                    Ink::Highlighter => self.hl_width_idx = k.min(2),
                    Ink::Eraser => self.eraser_width_idx = k.min(2),
                }
                self.persist_prefs();
            }
        }
    }

    /// Añade un dígito hexadecimal al selector de color abierto (también desde teclado en PC).
    pub fn push_hex_char(&mut self, ch: char) {
        let up = ch.to_ascii_uppercase();
        if !up.is_ascii_hexdigit() {
            return;
        }
        let parsed = if let Some(Popover::Color { hex_buf, hex_fresh, .. }) = self.popover.as_mut() {
            if *hex_fresh {
                hex_buf.clear();
                *hex_fresh = false;
            }
            if hex_buf.len() < 6 {
                hex_buf.push(up);
            }
            parse_hex(hex_buf)
        } else {
            return;
        };
        if let Some(col) = parsed {
            self.set_active_color_u32(col);
            if let Some(Popover::Color { hue, sat, val, .. }) = self.popover.as_mut() {
                let (h, s, v) = u32_to_hsv(col);
                *hue = h;
                *sat = s;
                *val = v;
            }
            self.persist_prefs();
        }
    }

    /// Borra el último carácter del campo HEX abierto.
    pub fn backspace_hex(&mut self) {
        let parsed = if let Some(Popover::Color { hex_buf, hex_fresh, .. }) = self.popover.as_mut() {
            *hex_fresh = false;
            hex_buf.pop();
            parse_hex(hex_buf)
        } else {
            return;
        };
        if let Some(col) = parsed {
            self.set_active_color_u32(col);
            if let Some(Popover::Color { hue, sat, val, .. }) = self.popover.as_mut() {
                let (h, s, v) = u32_to_hsv(col);
                *hue = h;
                *sat = s;
                *val = v;
            }
            self.persist_prefs();
        }
    }

    /// Intenta consumir un toque en el panel lateral izquierdo de páginas.
    fn handle_sidebar(&mut self, id: u64, phase: TouchPhase, x: f64, y: f64, t: f64) -> Option<bool> {
        if !self.sidebar_open || self.viewer.is_none() {
            return None;
        }
        let bar = self.bar_height();
        // Si ya estamos arrastrando la lista lateral con este dedo, lo seguimos.
        if let Some(drag) = self.sidebar_drag.as_mut() {
            if drag.id == id {
                match phase {
                    TouchPhase::Moved => {
                        let dy = drag.last_y - y;
                        let dt = (t - drag.last_t).max(0.001);
                        if (y - drag.start_y).abs() > 8.0 * self.scale {
                            drag.moved = true;
                        }
                        if drag.moved {
                            self.sidebar_scroll = (self.sidebar_scroll + dy).clamp(0.0, self.sidebar_max_scroll);
                            drag.vy = drag.vy * 0.4 + (dy / dt) * 0.6;
                        }
                        drag.last_y = y;
                        drag.last_t = t;
                        return Some(true);
                    }
                    TouchPhase::Ended => {
                        let moved = drag.moved;
                        let vy = drag.vy;
                        self.sidebar_drag = None;
                        if moved {
                            if vy.abs() > 120.0 * self.scale {
                                self.sidebar_fling = Some(Fling::new(0.0, vy, t));
                            }
                        } else if let Some((page, _)) = self
                            .sidebar_thumbs
                            .iter()
                            .find(|(_, r)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3])
                            .copied()
                        {
                            if let Some(v) = self.viewer.as_mut() {
                                v.goto_page(page);
                            }
                            self.sidebar_last_page = Some(page);
                            self.show_page_toast();
                            self.persist_current_page();
                        }
                        return Some(true);
                    }
                    TouchPhase::Cancelled => {
                        self.sidebar_drag = None;
                        return Some(true);
                    }
                    TouchPhase::Started => {}
                }
            }
        }

        if y < bar || x >= self.sidebar_width {
            return None;
        }
        if phase == TouchPhase::Started {
            self.sidebar_fling = None;
            if let Some(cr) = self.sidebar_close_rect {
                if x >= cr[0] - 6.0 && x <= cr[2] + 6.0 && y >= cr[1] - 6.0 && y <= cr[3] + 6.0 {
                    self.set_sidebar_open(false);
                    return Some(true);
                }
            }
            self.sidebar_drag = Some(SidebarDrag {
                id,
                start_y: y,
                last_y: y,
                last_t: t,
                vy: 0.0,
                moved: false,
            });
            return Some(true);
        }
        Some(false)
    }

    /// Un dedo (o el ratón) se apoya, se mueve o se levanta.
    pub fn touch(&mut self, id: u64, phase: TouchPhase, x: f64, y: f64) -> (Option<Action>, bool) {
        let t = self.now();
        if let Some(r) = self.handle_popover(id, phase, x, y) {
            return (None, r);
        }
        if let Some(r) = self.handle_sidebar(id, phase, x, y, t) {
            return (None, r);
        }
        let bar = self.bar_height();
        let events = match phase {
            TouchPhase::Started => {
                self.fling = None;
                // Los botones de la barra responden al apoyar (más rápido).
                if y < bar {
                    let hit = self.buttons.iter().find(|(_, r)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3]).map(|b| b.0);
                    return match hit {
                        Some(b) => (self.button(b), true),
                        None => (None, false),
                    };
                }
                if self.viewer.is_some() && (t < self.pen_until || self.stroke.is_some()) {
                    return (None, false);
                }
                self.gestures.down(id, x, y - bar, t)
            }
            TouchPhase::Moved => self.gestures.moved(id, x, y - bar, t),
            TouchPhase::Ended => self.gestures.up(id, x, y - bar, t),
            TouchPhase::Cancelled => {
                self.gestures.cancel();
                Vec::new()
            }
        };
        let any = !events.is_empty();
        let mut action = None;
        for e in events {
            if let Some(a) = self.gesture(e, t) {
                action = Some(a);
            }
        }
        (action, any)
    }

    /// El lápiz se acerca a la pantalla (sin tocarla): la palma no mueve nada.
    pub fn pen_near(&mut self) {
        self.pen_until = self.now() + 0.6;
        if self.gestures.active() {
            self.gestures.cancel();
        }
    }

    /// El lápiz toca, se mueve o se levanta (`eraser`: la goma o el botón del lápiz).
    pub fn pen(&mut self, phase: TouchPhase, x: f64, y: f64, eraser: bool) -> (Option<Action>, bool) {
        let t = self.now();
        self.pen_until = t + 0.6;
        if self.viewer.is_none() {
            return self.touch(PEN_ID, phase, x, y);
        }
        if let Some(r) = self.handle_popover(PEN_ID, phase, x, y) {
            return (None, r);
        }
        if let Some(r) = self.handle_sidebar(PEN_ID, phase, x, y, t) {
            return (None, r);
        }
        let top = self.bar_height();
        match phase {
            TouchPhase::Started => {
                self.gestures.cancel();
                self.fling = None;
                if y < top {
                    let hit = self.buttons.iter().find(|(_, r)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3]).map(|b| b.0);
                    return match hit {
                        Some(b) => (self.button(b), true),
                        None => (None, false),
                    };
                }
                let tool = if eraser { Ink::Eraser } else { self.ink };
                self.stroke = Some((tool, vec![(x, y - top)]));
                if tool == Ink::Eraser {
                    self.eraser_pos = Some((x, y));
                    self.erase(x, y - top);
                } else {
                    self.eraser_pos = None;
                }
                (None, true)
            }
            TouchPhase::Moved => {
                let (vx, vy) = (x, y - top);
                let Some((tool, pts)) = self.stroke.as_mut() else { return (None, false) };
                let tool = *tool;
                if pts.last().is_some_and(|&(lx, ly)| (vx - lx).hypot(vy - ly) < 0.8) {
                    return (None, false);
                }
                pts.push((vx, vy));
                if tool == Ink::Eraser {
                    self.eraser_pos = Some((x, y));
                    self.erase(vx, vy);
                }
                (None, true)
            }
            TouchPhase::Ended => {
                self.eraser_pos = None;
                if let Some((_, pts)) = self.stroke.as_mut() {
                    pts.push((x, y - top));
                }
                self.commit_stroke();
                (None, true)
            }
            TouchPhase::Cancelled => {
                self.eraser_pos = None;
                self.stroke = None;
                (None, true)
            }
        }
    }

    /// Borra el trazo de tinta que toca el borrador en (x, y) de la vista.
    fn erase(&mut self, x: f64, y: f64) {
        let r = self.eraser_radius_px();
        let Some(v) = self.viewer.as_mut() else { return };
        if let Some((page, id)) = v.ink_at(x, y, r) {
            match v.delete_annot(page, id) {
                Ok(()) => self.schedule_autosave(),
                Err(e) => self.message = Some(format!("No se pudo borrar: {e}")),
            }
        }
    }

    /// Guarda el trazo terminado como tinta del PDF.
    fn commit_stroke(&mut self) {
        let Some((tool, pts)) = self.stroke.take() else { return };
        if tool == Ink::Eraser {
            return;
        }
        let (px, rgb) = self.stroke_style(tool);
        let Some(v) = self.viewer.as_mut() else { return };
        let Some(page) = pts.iter().find_map(|&(x, y)| v.page_point(x, y).map(|h| h.0)) else { return };
        let pp: Vec<Pt> = pts.iter().filter_map(|&(x, y)| v.page_point_on(page, x, y)).collect();
        if pp.is_empty() {
            return;
        }
        let width = px / v.zoom();
        match v.add_pen_stroke(page, &pp, width, rgb, tool == Ink::Highlighter) {
            Ok(()) => self.schedule_autosave(),
            Err(e) => self.message = Some(format!("No se pudo pintar: {e}")),
        }
    }

    /// Rueda del ratón (escritorio): desplaza el panel lateral, hace zoom o desplaza la biblioteca.
    pub fn wheel(&mut self, dy: f64, x: f64, y: f64) {
        let bar = self.bar_height();
        if self.sidebar_open && y >= bar && x < self.sidebar_width {
            self.sidebar_scroll = (self.sidebar_scroll - dy).clamp(0.0, self.sidebar_max_scroll);
            return;
        }
        match self.viewer.as_mut() {
            Some(v) => v.zoom_at(1.0015f64.powf(dy), x, y - bar),
            None => self.list_scroll = (self.list_scroll - dy).clamp(0.0, self.list_max_scroll()),
        }
    }

    /// La tecla Atrás: cierra popover, panel lateral, confirmación o documento.
    pub fn back(&mut self) -> bool {
        if self.popover.take().is_some() {
            self.drag_control = None;
            return true;
        }
        if self.sidebar_open {
            self.set_sidebar_open(false);
            return true;
        }
        if self.confirm.take().is_some() {
            return true;
        }
        self.library.is_some() && self.close()
    }

    fn gesture(&mut self, g: Gesture, t: f64) -> Option<Action> {
        let bar = self.bar_height();
        let Some(v) = self.viewer.as_mut() else {
            // Biblioteca.
            match g {
                Gesture::Pan { dy, .. } => self.list_scroll = (self.list_scroll + dy).clamp(0.0, self.list_max_scroll()),
                Gesture::Fling { vx, vy } => self.fling = Some(Fling::new(vx, vy, t)),
                Gesture::Tap { x, y } | Gesture::DoubleTap { x, y } => {
                    let y = y + bar;
                    self.message = None;
                    let hit = self
                        .rows
                        .iter()
                        .find(|(_, r, _)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3])
                        .copied();
                    let Some((i, _, q)) = hit else {
                        self.confirm = None;
                        return None;
                    };
                    if x >= q[0] && x < q[2] && y >= q[1] && y < q[3] {
                        if self.confirm == Some(i) {
                            self.confirm = None;
                            return Some(Action::Remove(self.entries[i].path.clone()));
                        }
                        self.confirm = Some(i);
                        return None;
                    }
                    self.confirm = None;
                    return Some(Action::Open(self.entries[i].path.clone()));
                }
                _ => {}
            }
            return None;
        };
        let mut show_toast = false;
        match g {
            Gesture::Pan { dx, dy } => {
                v.scroll_by(dx, dy);
                show_toast = true;
            }
            Gesture::Zoom { factor, cx, cy } => {
                v.zoom_at(factor, cx, cy);
                self.zoomed = true;
            }
            Gesture::DoubleTap { x, y } => {
                if self.zoomed {
                    v.fit_width();
                    self.zoomed = false;
                } else {
                    v.zoom_at(2.5, x, y);
                    self.zoomed = true;
                }
            }
            Gesture::Fling { vx, vy } => {
                self.fling = Some(Fling::new(vx, vy, t));
                show_toast = true;
            }
            Gesture::Tap { .. } | Gesture::LongPress { .. } => {
                self.message = None;
            }
        }
        if show_toast {
            self.show_page_toast();
            self.schedule_state_save();
        }
        None
    }

    fn button(&mut self, b: Button) -> Option<Action> {
        if b == Button::Import {
            return Some(Action::Import);
        }
        if b == Button::Back {
            self.close();
            return None;
        }
        match b {
            Button::Sidebar => {
                self.popover = None;
                self.set_sidebar_open(!self.sidebar_open);
                return None;
            }
            Button::Tool(t) => {
                if self.ink == t {
                    // Volver a pulsar la herramienta activa abre/cierra su selector de grosor.
                    if matches!(self.popover, Some(Popover::Size)) {
                        self.popover = None;
                    } else {
                        self.open_size_picker();
                    }
                } else {
                    self.ink = t;
                    self.persist_prefs();
                    if t == Ink::Eraser && matches!(self.popover, Some(Popover::Color { .. })) {
                        self.popover = None;
                    } else if let Some(Popover::Color { .. }) = self.popover {
                        self.open_color_picker();
                    }
                }
                return None;
            }
            Button::Color(k) => {
                let already = if self.ink == Ink::Highlighter {
                    let same = self.hl_color == k;
                    self.hl_color = k;
                    same
                } else {
                    let same = self.pen_color == k;
                    self.pen_color = k;
                    same
                };
                if !already {
                    self.persist_prefs();
                }
                if already {
                    if matches!(self.popover, Some(Popover::Color { .. })) {
                        self.popover = None;
                    } else {
                        self.open_color_picker();
                    }
                } else if matches!(self.popover, Some(Popover::Color { .. })) {
                    self.open_color_picker();
                } else {
                    self.popover = None;
                }
                return None;
            }
            Button::ColorPicker => {
                if matches!(self.popover, Some(Popover::Color { .. })) {
                    self.popover = None;
                } else {
                    self.open_color_picker();
                }
                return None;
            }
            Button::Width(k) => {
                let already = match self.ink {
                    Ink::Pen => {
                        let s = self.pen_width_idx == k;
                        self.pen_width_idx = k;
                        s
                    }
                    Ink::Highlighter => {
                        let s = self.hl_width_idx == k;
                        self.hl_width_idx = k;
                        s
                    }
                    Ink::Eraser => {
                        let s = self.eraser_width_idx == k;
                        self.eraser_width_idx = k;
                        s
                    }
                };
                if !already {
                    self.persist_prefs();
                }
                if already {
                    if matches!(self.popover, Some(Popover::Size)) {
                        self.popover = None;
                    } else {
                        self.open_size_picker();
                    }
                } else if !matches!(self.popover, Some(Popover::Size)) {
                    self.popover = None;
                }
                return None;
            }
            Button::WidthPicker => {
                if matches!(self.popover, Some(Popover::Size)) {
                    self.popover = None;
                } else {
                    self.open_size_picker();
                }
                return None;
            }
            _ => {}
        }
        self.popover = None;
        let v = self.viewer.as_mut()?;
        match b {
            Button::Prev => {
                v.goto_page(v.current_page().saturating_sub(1));
                self.show_page_toast();
                self.persist_current_page();
            }
            Button::Next => {
                let n = v.page_count();
                v.goto_page((v.current_page() + 1).min(n.saturating_sub(1)));
                self.show_page_toast();
                self.persist_current_page();
            }
            Button::FitPage => {
                v.fit_page();
                self.zoomed = false;
            }
            Button::FitWidth => {
                v.fit_width();
                self.zoomed = false;
            }
            Button::Undo => {
                if v.can_undo() {
                    match v.undo() {
                        Ok(()) => self.schedule_autosave(),
                        Err(e) => self.message = Some(format!("No se pudo deshacer: {e}")),
                    }
                }
            }
            _ => {}
        }
        None
    }

    /// Avanza el deslizamiento (documento y panel lateral), autoguardado y pulsación larga.
    pub fn tick(&mut self) -> bool {
        let t = self.now();
        let mut again = false;
        if let Some(f) = self.fling.as_mut() {
            match f.step(t) {
                Some((dx, dy)) => {
                    match self.viewer.as_mut() {
                        Some(v) => {
                            v.scroll_by(dx, dy);
                            self.show_page_toast();
                            self.schedule_state_save();
                        }
                        None => {
                            let max = self.list_max_scroll();
                            self.list_scroll = (self.list_scroll + dy).clamp(0.0, max);
                        }
                    }
                    again = true;
                }
                None => self.fling = None,
            }
        }
        if let Some(f) = self.sidebar_fling.as_mut() {
            match f.step(t) {
                Some((_, dy)) => {
                    self.sidebar_scroll = (self.sidebar_scroll + dy).clamp(0.0, self.sidebar_max_scroll);
                    again = true;
                }
                None => self.sidebar_fling = None,
            }
        }
        if let Some(g) = self.gestures.poll(t) {
            self.gesture(g, t);
            again = true;
        }
        // Autoguardado silencioso tras dejar de pintar/borrar (~2 s).
        if let Some(at) = self.autosave_at {
            if Instant::now() >= at {
                if self.stroke.is_some() {
                    self.schedule_autosave();
                } else if let Some(e) = self.save() {
                    self.message = Some(e);
                    again = true;
                }
            }
        }
        // Guardar página actual tras terminar de desplazarse (~1,5 s).
        if let Some(at) = self.state_save_at {
            if Instant::now() >= at {
                self.persist_current_page();
            }
        }
        again
    }

    /// La ventana cambió de tamaño.
    pub fn resized(&mut self, w: u32, h: u32) {
        let bar = self.bar_height() as u32;
        self.width = w as f64;
        self.height = h as f64;
        if let Some(v) = self.viewer.as_mut() {
            v.resize(w, h.saturating_sub(bar));
        }
    }
}

/// Lo que pide el usuario y hace la app (con el sistema).
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Import,
    Open(PathBuf),
    Remove(PathBuf),
}

/// "12,3 MB".
fn size_text(n: u64) -> String {
    if n >= 1 << 20 {
        format!("{:.1} MB", n as f64 / (1 << 20) as f64).replace('.', ",")
    } else {
        format!("{} KB", n.div_ceil(1024))
    }
}

/// Días desde 1970 (hora UTC).
fn days(t: SystemTime) -> i64 {
    t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as i64 / 86_400).unwrap_or(0)
}

/// Fecha (año, mes, día) de un número de días desde 1970.
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// La app: ventana, superficie y pantalla.
pub struct App {
    window: Option<Arc<Window>>,
    surface: Option<Surface<Arc<Window>, Arc<Window>>>,
    screen: Screen,
    platform: Box<dyn Platform>,
    proxy: EventLoopProxy<Wake>,
    pending: Arc<AtomicBool>,
    to_open: Option<PathBuf>,
    /// Ratón como dedo (escritorio).
    mouse: (f64, f64),
    mouse_down: bool,
    /// Botón derecho: hace de lápiz (escritorio).
    pen_down: bool,
    was_busy: bool,
}

impl App {
    fn notify(&self) -> Box<dyn Fn() + Send + Sync> {
        let proxy = self.proxy.clone();
        let pending = self.pending.clone();
        Box::new(move || {
            if !pending.swap(true, Ordering::AcqRel) {
                let _ = proxy.send_event(Wake);
            }
        })
    }

    fn redraw(&self) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn open(&mut self, p: &Path) {
        let notify = self.notify();
        self.screen.open(p, notify);
    }

    fn poll_platform(&mut self) -> bool {
        let mut changed = false;
        while let Some(r) = self.platform.take() {
            match r {
                Ok(p) => {
                    self.screen.close();
                    self.open(&p);
                }
                Err(e) => self.screen.set_message(e),
            }
            changed = true;
        }
        let busy = self.platform.busy();
        if busy != self.was_busy {
            self.was_busy = busy;
            self.screen.set_importing(busy);
            self.screen.refresh_library();
            changed = true;
        }
        changed
    }

    fn act(&mut self, a: Action) {
        match a {
            Action::Import => {
                if let Err(e) = self.platform.import() {
                    self.screen.set_message(e);
                }
            }
            Action::Open(p) => self.open(&p),
            Action::Remove(p) => {
                if let Err(e) = std::fs::remove_file(&p) {
                    self.screen.set_message(format!("No se pudo quitar: {e}"));
                } else {
                    self.screen.forget_page(&p);
                }
                self.screen.refresh_library();
            }
        }
    }

    fn touch(&mut self, id: u64, phase: TouchPhase, x: f64, y: f64) {
        let (action, redraw) = self.screen.touch(id, phase, x, y);
        if let Some(a) = action {
            self.act(a);
        }
        if redraw || phase != TouchPhase::Moved {
            self.redraw();
        }
    }
}

impl ApplicationHandler<Wake> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_none() {
            let attrs = Window::default_attributes().with_title("Cota PDF");
            let window = match el.create_window(attrs) {
                Ok(w) => Arc::new(w),
                Err(e) => {
                    log::error!("no se pudo crear la ventana: {e}");
                    return;
                }
            };
            let surface = Context::new(window.clone()).and_then(|c| Surface::new(&c, window.clone()));
            match surface {
                Ok(s) => self.surface = Some(s),
                Err(e) => log::error!("softbuffer: {e}"),
            }
            self.screen.set_scale(window.scale_factor());
            self.window = Some(window);
        }
        if let Some(p) = self.to_open.take() {
            self.open(&p);
        }
        self.poll_platform();
        self.screen.refresh_library();
        self.redraw();
    }

    fn suspended(&mut self, _el: &ActiveEventLoop) {
        if let Some(e) = self.screen.save() {
            self.screen.set_message(e);
        }
        self.surface = None;
        self.window = None;
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, _e: Wake) {
        self.pending.store(false, Ordering::Release);
        self.redraw();
    }

    fn new_events(&mut self, _el: &ActiveEventLoop, cause: StartCause) {
        if let StartCause::ResumeTimeReached { .. } = cause {
            self.screen.tick();
            self.poll_platform();
            self.redraw();
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.screen.close();
                el.exit()
            }
            WindowEvent::Resized(s) => {
                self.screen.resized(s.width, s.height);
                self.redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.screen.set_scale(scale_factor);
                self.redraw();
            }
            WindowEvent::Focused(true) => {
                if self.poll_platform() {
                    self.redraw();
                }
            }
            WindowEvent::Touch(t) => self.touch(t.id, t.phase, t.location.x, t.location.y),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                match &event.logical_key {
                    Key::Named(NamedKey::GoBack | NamedKey::BrowserBack | NamedKey::Escape) => {
                        if self.screen.back() {
                            self.redraw();
                        }
                    }
                    Key::Named(NamedKey::Backspace) => {
                        self.screen.backspace_hex();
                        self.redraw();
                    }
                    Key::Character(s) => {
                        for ch in s.chars() {
                            self.screen.push_hex_char(ch);
                        }
                        self.redraw();
                    }
                    _ => {}
                }
            }
            // Escritorio: el ratón hace de dedo y la rueda de pellizco.
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse = (position.x, position.y);
                if self.mouse_down {
                    self.touch(u64::MAX, TouchPhase::Moved, position.x, position.y);
                }
                if self.pen_down {
                    let (a, r) = self.screen.pen(TouchPhase::Moved, position.x, position.y, false);
                    if let Some(a) = a {
                        self.act(a);
                    }
                    if r {
                        self.redraw();
                    }
                }
            }
            WindowEvent::MouseInput { state, button: MouseButton::Right, .. } => {
                let down = state == ElementState::Pressed;
                self.pen_down = down;
                let phase = if down { TouchPhase::Started } else { TouchPhase::Ended };
                let (a, _) = self.screen.pen(phase, self.mouse.0, self.mouse.1, false);
                if let Some(a) = a {
                    self.act(a);
                }
                self.redraw();
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => {
                let down = state == ElementState::Pressed;
                self.mouse_down = down;
                let phase = if down { TouchPhase::Started } else { TouchPhase::Ended };
                self.touch(u64::MAX, phase, self.mouse.0, self.mouse.1);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y as f64 * 60.0,
                    MouseScrollDelta::PixelDelta(p) => p.y,
                };
                self.screen.wheel(dy, self.mouse.0, self.mouse.1);
                self.redraw();
            }
            WindowEvent::RedrawRequested => {
                self.screen.tick();
                let busy = self.was_busy;
                let (Some(win), Some(surface)) = (&self.window, self.surface.as_mut()) else { return };
                let size = win.inner_size();
                let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else { return };
                if surface.resize(w, h).is_err() {
                    return;
                }
                let Ok(mut buf) = surface.buffer_mut() else { return };
                let mut wake = visor_core::motor::sync::guard(|| self.screen.paint(&mut buf, w.get() as usize, h.get() as usize)).flatten();
                let _ = buf.present();
                if busy {
                    let soon = Instant::now() + Duration::from_millis(300);
                    wake = Some(wake.map_or(soon, |w: Instant| w.min(soon)));
                }
                el.set_control_flow(match wake {
                    Some(t) => ControlFlow::WaitUntil(t),
                    None => ControlFlow::Wait,
                });
            }
            _ => {}
        }
    }
}

/// Arranca la app con su bucle de eventos.
pub fn run(el: EventLoop<Wake>, platform: Box<dyn Platform>, library: Option<PathBuf>, open: Option<PathBuf>) {
    let mut screen = Screen::new(1.0);
    if let Some(dir) = library {
        screen.set_library(dir);
    }
    let mut app = App {
        window: None,
        surface: None,
        screen,
        platform,
        proxy: el.create_proxy(),
        pending: Arc::new(AtomicBool::new(false)),
        to_open: open,
        mouse: (0.0, 0.0),
        mouse_down: false,
        pen_down: false,
        was_busy: false,
    };
    if let Err(e) = el.run_app(&mut app) {
        log::error!("bucle de eventos: {e}");
    }
}

/// Punto de entrada en Android.
#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("CotaPDF"));
    std::panic::set_hook(Box::new(|info| log::error!("fallo: {info}")));
    android::main(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fechas_y_tamanos() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_787), (2026, 11, 30));
        assert_eq!(civil(11_016), (2000, 2, 29));
        assert_eq!(size_text(500), "1 KB");
        assert_eq!(size_text(12_900_000), "12,3 MB");
    }

    #[test]
    fn color_hex_y_hsv_ida_y_vuelta() {
        assert_eq!(parse_hex("#FF6B00"), Some(0xFF6B00));
        assert_eq!(parse_hex("0f8"), Some(0x00FF88));
        assert_eq!(parse_hex("zzzzzz"), None);
        for &c in &[0x18191D, 0x1D5CE5, 0xD92D20, 0xFFE629, 0x7CF05B, 0xFFFFFF, 0x000000] {
            let (h, s, v) = u32_to_hsv(c);
            let back = hsv_to_u32(h, s, v);
            let diff = |sh: u32| (((c >> sh) & 0xFF) as i32 - ((back >> sh) & 0xFF) as i32).abs();
            assert!(diff(16) <= 1 && diff(8) <= 1 && diff(0) <= 1, "c={c:#08X} back={back:#08X}");
        }
    }

    #[test]
    fn lapiz_pinta_subraya_borra_y_la_mano_no_pinta() {
        let dir = std::env::temp_dir().join(format!("cota-lapiz-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../motor/tests/fixtures/formulario.pdf");
        let pdf = dir.join("plano.pdf");
        std::fs::copy(&src, &pdf).unwrap();
        let before = std::fs::metadata(&pdf).unwrap().len();
        let mut s = Screen::new(1.0);
        s.set_library(dir.clone());
        s.open(&pdf, Box::new(|| {}));
        let (w, h) = (900, 1200);
        let mut buf = vec![0u32; w * h];
        s.paint(&mut buf, w, h);
        let top = s.bar_height();
        let inks = |s: &Screen| s.viewer.as_ref().unwrap().annotations(0).iter().filter(|a| a.subtype == "Ink").count();

        // Bolígrafo con color HEX personalizado y grosor personalizado.
        assert!(s.set_active_hex("#FF6B00"));
        assert_eq!(s.active_color_u32(), 0xFF6B00);
        s.set_active_width(4.5);
        s.pen(TouchPhase::Started, 200.0, top + 300.0, false);
        for i in 1..=20 {
            s.pen(TouchPhase::Moved, 200.0 + i as f64 * 10.0, top + 300.0 + i as f64 * 3.0, false);
        }
        // Mientras, la palma apoyada no desplaza nada.
        let before_scroll = s.viewer.as_ref().unwrap().scroll_v();
        s.touch(5, TouchPhase::Started, 600.0, top + 700.0);
        s.touch(5, TouchPhase::Moved, 600.0, top + 400.0);
        s.touch(5, TouchPhase::Ended, 600.0, top + 400.0);
        assert_eq!(s.viewer.as_ref().unwrap().scroll_v(), before_scroll, "la palma no mueve");
        s.pen(TouchPhase::Ended, 400.0, top + 360.0, false);
        assert_eq!(inks(&s), 1);

        // Subrayador con color personalizado via teclado HEX del popover.
        s.set_ink(Ink::Highlighter);
        s.open_color_picker();
        for ch in "7CF05B".chars() {
            s.push_hex_char(ch);
        }
        assert_eq!(s.active_color_u32(), 0x7CF05B);
        s.popover = None;
        s.pen(TouchPhase::Started, 150.0, top + 500.0, false);
        s.pen(TouchPhase::Moved, 450.0, top + 500.0, false);
        s.pen(TouchPhase::Ended, 450.0, top + 500.0, false);
        let list = s.viewer.as_ref().unwrap().annotations(0);
        let hl = list.iter().find(|a| a.subject == "Subrayador").expect("subrayador");
        let want = u32_to_rgb_f32(0x7CF05B);
        let got = hl.color.expect("color subrayador");
        for i in 0..3 {
            assert!((got[i] - want[i]).abs() < 0.01, "canal {i}: got={} want={}", got[i], want[i]);
        }

        // Borrador con grosor pequeño: lejos de la línea no borra; encima sí.
        s.set_ink(Ink::Eraser);
        s.set_active_width(14.0);
        s.pen(TouchPhase::Started, 210.0, top + 360.0, false);
        s.pen(TouchPhase::Ended, 210.0, top + 360.0, false);
        assert_eq!(inks(&s), 2, "lejos de la línea no borra");
        s.pen(TouchPhase::Started, 300.0, top + 502.0, false);
        s.pen(TouchPhase::Ended, 300.0, top + 502.0, false);
        assert_eq!(inks(&s), 1);

        // Deshacer devuelve el subrayador.
        s.button(Button::Undo);
        assert_eq!(inks(&s), 2);

        // Al volver a la biblioteca se guarda en el fichero.
        s.close();
        assert!(std::fs::metadata(&pdf).unwrap().len() > before);
        let mut s2 = Screen::new(1.0);
        s2.set_library(dir.clone());
        s2.open(&pdf, Box::new(|| {}));
        assert_eq!(inks(&s2), 2);
        s2.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn panel_lateral_paginas_abre_y_salta() {
        let dir = std::env::temp_dir().join(format!("cota-sidebar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // PDF mínimo de 4 páginas.
        let pdf_path = dir.join("varias.pdf");
        let mut objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R] /Count 4 >>".to_string(),
        ];
        for _ in 0..4 {
            objs.push("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>".to_string());
        }
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let x = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f\r\n", objs.len() + 1).as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n\r\n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
        std::fs::write(&pdf_path, out).unwrap();

        let mut s = Screen::new(1.0);
        s.open(&pdf_path, Box::new(|| {}));
        let (w, h) = (1000, 700);
        let mut buf = vec![0u32; w * h];
        s.paint(&mut buf, w, h);
        assert_eq!(s.viewer.as_ref().unwrap().current_page(), 0);

        // Abrir el panel lateral y tocar la miniatura de la página 3 (índice 2).
        s.set_sidebar_open(true);
        s.paint(&mut buf, w, h);
        let (_, r2) = s.sidebar_thumbs.iter().find(|&&(p, _)| p == 2).copied().expect("miniatura 3 visible");
        let (tx, ty) = ((r2[0] + r2[2]) * 0.5, (r2[1] + r2[3]) * 0.5);
        s.touch(1, TouchPhase::Started, tx, ty);
        s.touch(1, TouchPhase::Ended, tx, ty);
        assert_eq!(s.viewer.as_ref().unwrap().current_page(), 2);

        // Atrás cierra primero el panel lateral.
        assert!(s.back());
        assert!(!s.sidebar_open);

        s.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn biblioteca_abrir_y_quitar_con_dos_toques() {
        let dir = std::env::temp_dir().join(format!("cota-biblioteca-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Planta baja.pdf"), b"%PDF-1.4").unwrap();
        std::fs::write(dir.join(".a medias.pdf.importando"), b"x").unwrap();
        std::fs::write(dir.join("notas.txt"), b"x").unwrap();
        let mut s = Screen::new(1.0);
        s.set_library(dir.clone());
        assert_eq!(s.entries().iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Planta baja"]);
        let (w, h) = (800, 600);
        let mut buf = vec![0u32; w * h];
        s.paint(&mut buf, w, h);
        // Tocar la fila: abrir.
        let (_, row_r, q_r) = s.rows[0];
        let y = (row_r[1] + row_r[3]) * 0.5;
        s.touch(1, TouchPhase::Started, row_r[0] + 80.0, y);
        let (a, _) = s.touch(1, TouchPhase::Ended, row_r[0] + 80.0, y);
        assert_eq!(a, Some(Action::Open(dir.join("Planta baja.pdf"))));
        // «Quitar»: el primer toque pregunta, el segundo quita.
        let qx = (q_r[0] + q_r[2]) * 0.5;
        s.touch(1, TouchPhase::Started, qx, y);
        assert_eq!(s.touch(1, TouchPhase::Ended, qx, y).0, None);
        s.paint(&mut buf, w, h);
        let (_, _, q_r2) = s.rows[0];
        let qx2 = (q_r2[0] + q_r2[2]) * 0.5;
        s.touch(1, TouchPhase::Started, qx2, y);
        std::thread::sleep(std::time::Duration::from_millis(350));
        let (a, _) = s.touch(1, TouchPhase::Ended, qx2, y);
        assert_eq!(a, Some(Action::Remove(dir.join("Planta baja.pdf"))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn autoguardado_preferencias_y_ultima_pagina() {
        let dir = std::env::temp_dir().join(format!("cota-persist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // PDF de 4 páginas dentro de la biblioteca.
        let pdf_path = dir.join("apuntes.pdf");
        let mut objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R] /Count 4 >>".to_string(),
        ];
        for _ in 0..4 {
            objs.push("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>".to_string());
        }
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let x = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f\r\n", objs.len() + 1).as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n\r\n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
        std::fs::write(&pdf_path, &out).unwrap();
        let orig_len = out.len() as u64;

        let (w, h) = (900, 1200);
        let mut buf = vec![0u32; w * h];
        {
            let mut s = Screen::new(1.0);
            s.set_library(dir.clone());
            s.open(&pdf_path, Box::new(|| {}));
            s.paint(&mut buf, w, h);

            // Personalizar color HEX y grosor del bolígrafo y del borrador.
            assert!(s.set_active_hex("#FF6B00"));
            s.set_active_width(6.4);
            s.set_ink(Ink::Eraser);
            s.set_active_width(28.0);
            s.set_ink(Ink::Highlighter);
            assert!(s.set_active_hex("#00E5FF"));
            s.set_active_width(24.0);
            s.persist_prefs();

            // Saltar a la página 3 (índice 2) y subrayar ahí.
            s.button(Button::Next);
            s.button(Button::Next);
            s.paint(&mut buf, w, h);
            assert_eq!(s.viewer.as_ref().unwrap().current_page(), 2);

            let top = s.bar_height();
            s.pen(TouchPhase::Started, 150.0, top + 200.0, false);
            s.pen(TouchPhase::Moved, 450.0, top + 200.0, false);
            s.pen(TouchPhase::Ended, 450.0, top + 200.0, false);
            assert!(s.autosave_at.is_some(), "debe programar autoguardado");

            // Simular que pasaron 2 segundos sin cerrar ni pausar la app.
            s.autosave_at = Some(Instant::now() - Duration::from_millis(10));
            s.tick();
            assert!(s.autosave_at.is_none());
            assert!(std::fs::metadata(&pdf_path).unwrap().len() > orig_len, "el autoguardado debió escribir el PDF");
            // Soltamos `s` sin llamar a `close()` (simula cierre brusco).
        }

        // Nueva sesión limpia sobre la misma biblioteca.
        let mut s2 = Screen::new(1.0);
        s2.set_library(dir.clone());
        // Los ficheros ocultos de estado/preferencias no aparecen en la biblioteca.
        assert_eq!(s2.entries().len(), 1);
        assert_eq!(s2.ink, Ink::Highlighter);
        assert_eq!(s2.pen_palette[s2.pen_color], 0xFF6B00);
        assert_eq!(s2.hl_palette[s2.hl_color], 0x00E5FF);
        assert!((s2.pen_widths[s2.pen_width_idx] - 6.4).abs() < 0.05);
        assert!((s2.hl_widths[s2.hl_width_idx] - 24.0).abs() < 0.05);
        assert!((s2.eraser_widths[s2.eraser_width_idx] - 28.0).abs() < 0.05);

        // Al abrir el PDF, vuelve directamente a la página 3 con el subrayado guardado.
        s2.open(&pdf_path, Box::new(|| {}));
        s2.paint(&mut buf, w, h);
        assert_eq!(s2.viewer.as_ref().unwrap().current_page(), 2);
        let annots = s2.viewer.as_ref().unwrap().annotations(2);
        assert_eq!(annots.iter().filter(|a| a.subtype == "Ink").count(), 1);

        s2.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn margen_barra_de_estado_no_solapa_botones() {
        let dir = std::env::temp_dir().join(format!("cota-insets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("apuntes.pdf");
        let pdf = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
            2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
            3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>\nendobj\n\
            xref\n0 4\n0000000000 65535 f\r\n0000000009 00000 n\r\n0000000058 00000 n\r\n0000000115 00000 n\r\n\
            trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n182\n%%EOF\n";
        std::fs::write(&pdf_path, pdf).unwrap();

        let (w, h) = (800, 1280);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        let base_lib_bar = s.bar_height();
        assert!(s.set_insets(64.0, 28.0));
        assert!(!s.set_insets(64.0, 28.0));
        assert_eq!(s.bar_height(), base_lib_bar + 64.0);

        // En biblioteca: la franja superior se pinta del fondo de barra y los botones quedan debajo.
        s.paint(&mut buf, w, h);
        assert_eq!(buf[10 * w + 40], TOP_BAR_BG);
        assert!(!s.buttons.is_empty());
        for (_, r) in &s.buttons {
            assert!(r[1] >= 64.0, "botón de biblioteca solapado con barra de estado: {r:?}");
        }

        // En documento: los botones de navegación y herramientas también quedan bajo la barra de estado.
        s.open(&pdf_path, Box::new(|| {}));
        s.paint(&mut buf, w, h);
        assert_eq!(buf[10 * w + 40], TOP_BAR_BG);
        for (_, r) in &s.buttons {
            assert!(r[1] >= 64.0, "botón de documento solapado con barra de estado: {r:?}");
        }

        // Tocar en la franja de la barra de estado no dispara ningún botón ni trazo.
        let (act, _) = s.touch(1, TouchPhase::Started, 40.0, 20.0);
        assert!(act.is_none());
        assert!(s.stroke.is_none());

        // Tocar el botón de panel lateral ya desplazado sigue funcionando.
        let sb = s.buttons.iter().find(|(b, _)| *b == Button::Sidebar).unwrap().1;
        s.touch(2, TouchPhase::Started, (sb[0] + sb[2]) * 0.5, (sb[1] + sb[3]) * 0.5);
        assert!(s.sidebar_open);

        s.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
