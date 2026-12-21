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
use visor_core::motor::annot::AnnotClip;
use visor_core::motor::render::geom::Pt;
use visor_core::motor::ObjRef;
use visor_core::ui::{draw_stroke_clipped, draw_stroke_multiply, Canvas, Text};
use visor_core::Viewer;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, StartCause, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

#[cfg(target_os = "android")]
mod android;
mod saver;

use saver::{BgSaver, SaveDone, SaveJob};
mod prefs;
mod epub;
mod ui_tablet;
use ui_tablet::{
    downscale_thumb, draw_dashed_polyline, draw_dashed_rect, draw_hue_bar, draw_line, draw_sv_square,
    fill_circle, fill_rrect, format_hex, hsv_to_u32, icon_add_page, icon_arrow_down, icon_arrow_up,
    icon_back, icon_bookmark, icon_close, icon_color_wheel, icon_cover, icon_duplicate_page, icon_eraser,
    icon_fit_page, icon_fit_width, icon_folder, icon_grip, icon_lasso,
    icon_highlighter, icon_menu, icon_next, icon_pen, icon_plus, icon_redo, icon_rotate_cw, icon_save, icon_search, icon_share,
    icon_shape,
    icon_sidebar, icon_signature, icon_stamp, icon_star, icon_swipe_horiz, icon_text, icon_trash, icon_undo, parse_hex, stroke_circle,
    stroke_rrect,
    u32_to_hsv, u32_to_rgb_f32, ACCENT, ACCENT_SOFT, BORDER, CANVAS_BG, CARD_BG, DANGER, DIVIDER,
    ORANGE, POPOVER_BG, SIDEBAR_BG, SURFACE_ALT, TEXT_DISABLED, TEXT_PRIMARY, TEXT_SECONDARY,
    TOOL_BAR_BG, TOP_BAR_BG,
};
/// Aviso de que hay mosaicos nuevos que pintar.
pub struct Wake;

/// Resultado del cuadro nativo de texto (aceptar, borrar o cancelar).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextResult {
    Submit(String),
    Delete,
    Cancel,
}

/// Resultado del cuadro nativo de búsqueda en el PDF.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchResult {
    Query(String),
    Clear,
    Cancel,
}

/// Resultado del cuadro nativo para crear una nueva carpeta en la biblioteca.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderResult {
    Create(String),
    Cancel,
}

/// Resultado del cuadro nativo que pide la contraseña de un PDF protegido.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PasswordResult {
    Submit(String),
    Cancel,
}

/// Resultado del cuadro nativo que pide/crea el PIN de la app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PinResult {
    Submit(String),
    Cancel,
}

/// Resultado del reconocimiento de texto (OCR) de una página.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OcrResult {
    Done(String),
    Error(String),
}

/// Aplana el árbol de sumario del PDF (`/Outlines`) en una lista de
/// `(título con sangría según su profundidad, objetivo de navegación)`,
/// para mostrarlo como una lista sencilla en el popover del móvil.
fn flatten_outline(items: &[visor_core::motor::nav::OutlineItem], depth: usize, out: &mut Vec<(String, Option<visor_core::motor::nav::NavTarget>)>) {
    for item in items {
        let indent = "    ".repeat(depth);
        out.push((format!("{indent}{}", item.title), item.target.clone()));
        flatten_outline(&item.children, depth + 1, out);
    }
}

/// Lo que depende del sistema: importar, texto nativo y márgenes de pantalla.
pub trait Platform {
    /// Abrir el selector de archivos para importar PDF a la carpeta destino `dest`.
    fn import(&mut self, _dest: &Path) -> Result<(), String> {
        Err("Importar solo está en la tablet o el móvil".into())
    }
    /// Abrir el selector de carpetas del sistema e importar todos los PDF
    /// que haya dentro (incluyendo subcarpetas) a la carpeta destino `dest`.
    fn import_folder(&mut self, _dest: &Path) -> Result<(), String> {
        Err("Importar carpeta solo está en la tablet o el móvil".into())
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
    /// Progreso de la importación en curso: `(archivos ya copiados, total encontrado)`,
    /// o `None` si no se sabe el total (import de un solo archivo, por ejemplo).
    fn import_progress(&mut self) -> Option<(u32, u32)> {
        None
    }
    /// Márgenes del sistema `(arriba, abajo)` en píxeles físicos (barra de
    /// estado / cámara arriba y barra de gestos abajo).
    fn insets(&mut self) -> (i32, i32) {
        (0, 0)
    }
    /// Densidad de pantalla real (`DisplayMetrics.density` de Java), si el
    /// sistema la expone de forma fiable. En algunos fabricantes (p. ej. MIUI/
    /// HyperOS en ciertos modelos) `AConfiguration_getDensity()` del lado NDK
    /// devuelve un bucket incorrecto o ausente, lo que desajusta toda la
    /// interfaz (textos e iconos se superponen porque la escala no encaja con
    /// los píxeles reales). Java siempre tiene el valor correcto, así que se
    /// usa como fuente preferida cuando está disponible.
    fn display_density(&mut self) -> Option<f64> {
        None
    }
    /// Abre un cuadro nativo con teclado para escribir o editar una caja de texto.
    fn edit_text(&mut self, _initial: &str, _allow_delete: bool) -> Result<(), String> {
        Err("El editor de cajas de texto con teclado nativo está disponible en Android".into())
    }
    /// Recoge el resultado del cuadro de texto cuando el usuario pulsa Aceptar/Borrar/Cancelar.
    fn take_text(&mut self) -> Option<TextResult> {
        None
    }
    /// Comparte o exporta el PDF guardado a otras aplicaciones (Android).
    fn share(&mut self, _path: &Path) -> Result<(), String> {
        Err("Compartir PDF está disponible en Android".into())
    }
    /// Writes an edited library copy back to its linked original SAF document
    /// on Android. Returns `Ok(true)` if synced, `Ok(false)` if no source URI
    /// is linked, or `Err` if the source is read-only.
    fn save_to_original(&mut self, _path: &Path) -> Result<bool, String> {
        Ok(false)
    }
    /// Removes any linked source URI when deleting a file from the library.
    fn forget_original(&mut self, _path: &Path) {}
    /// Abre un cuadro nativo con teclado para buscar texto en el PDF.
    fn search(&mut self, _initial: &str) -> Result<(), String> {
        Err("El buscador con teclado nativo está disponible en Android".into())
    }
    /// Recoge el resultado del cuadro de búsqueda nativo.
    fn take_search(&mut self) -> Option<SearchResult> {
        None
    }
    /// Abre un cuadro nativo con teclado para pedir el nombre de una nueva carpeta.
    fn create_folder(&mut self) -> Result<(), String> {
        Err("Crear carpetas con teclado nativo está disponible en Android".into())
    }
    /// Recoge el resultado del cuadro de nueva carpeta.
    fn take_folder(&mut self) -> Option<FolderResult> {
        None
    }
    /// Abre un cuadro nativo con teclado para pedir la contraseña de un PDF protegido.
    fn ask_password(&mut self, _path: &Path) -> Result<(), String> {
        Err("Pedir contraseña con teclado nativo está disponible en Android".into())
    }
    /// Recoge el resultado del cuadro de contraseña.
    fn take_password(&mut self) -> Option<PasswordResult> {
        None
    }
    /// Abre un cuadro nativo con teclado numérico para pedir/crear el PIN de la app.
    fn ask_pin(&mut self, _title: &str) -> Result<(), String> {
        Err("Pedir PIN con teclado nativo está disponible en Android".into())
    }
    /// Recoge el resultado del cuadro de PIN.
    fn take_pin(&mut self) -> Option<PinResult> {
        None
    }
    /// Reconoce el texto de una página ya renderizada en RGBA (`w`×`h`). En Android
    /// usa ML Kit (en el dispositivo); en otras plataformas no está disponible.
    fn run_ocr(&mut self, _rgba: &[u8], _w: u32, _h: u32) -> Result<(), String> {
        Err("El reconocimiento de texto (OCR) está disponible en Android".into())
    }
    /// Recoge el resultado del OCR.
    fn take_ocr(&mut self) -> Option<OcrResult> {
        None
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
    PageMenu,
    Search,
    Save,
    Share,
    SwipeMode,
    FitPage,
    FitWidth,
    Back,
    Import,
    ImportFolder,
    NewFolder,
    FolderUp,
    Lang,
    Menu,
    EpubToc,
    /// Sumario (bookmarks) nativo del PDF abierto.
    PdfToc,
    /// Buscar por nombre en toda la biblioteca (todas las subcarpetas).
    LibrarySearch,
    /// Firma reutilizable: dibujar/guardar/colocar.
    Signature,
    /// Marcar/desmarcar la página actual (marcador manual).
    Bookmark,
    /// Carimbos/sellos prestablecidos.
    Stamp,
    /// Desbloquea la app (pantalla de bloqueo por PIN).
    Unlock,
    /// Activa/desactiva el modo de selección múltiple en la biblioteca para fusionar PDFs.
    MergeMode,
    /// Fusiona los PDF seleccionados en `merge_selection`.
    MergeGo,
    /// Extrae a un PDF nuevo las páginas marcadas manualmente del documento abierto.
    ExtractBookmarks,
    /// Reconoce el texto (OCR) de la página actual.
    Ocr,
    /// El dedo dibuja/borra con Lápiz, Marcador o Goma (sin stylus).
    ToggleFingerDraw,
    /// Menú del botón flotante «+» de la biblioteca.
    Add,
    Tool(Ink),
    Color(usize),
    ColorPicker,
    Width(usize),
    WidthPicker,
    Paste,
    Undo,
    Redo,
}

/// Qué hace el lápiz (o el toque en modo texto / lazo).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    Pen,
    Highlighter,
    Text,
    /// Solid filled rectangle (visual cover box; underlying PDF content stays intact).
    Cover,
    Lasso,
    Eraser,
    /// Rectángulo/óvalo/línea/flecha vacíos (el tipo concreto vive en `Screen::shape_kind`).
    Shape,
}

/// Acción de la barra flotante sobre una selección hecha con el Lazo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LassoAction {
    Copy,
    Duplicate,
    Delete,
}

/// Anotaciones seleccionadas actualmente con el Lazo en una página.
#[derive(Clone, Debug)]
struct LassoSelection {
    page: usize,
    ids: Vec<ObjRef>,
    /// Caja envolvente en puntos de página `[x0, y0, x1, y1]`.
    rect: [f64; 4],
}

/// Arrastre activo para mover una selección del Lazo.
struct LassoDrag {
    id: u64,
    start_x: f64,
    start_y: f64,
    cur_x: f64,
    cur_y: f64,
    moved: bool,
}

/// Portapapeles interno del Lazo: sobrevive al cambio de página o de herramienta.
#[derive(Clone, Debug)]
struct LassoClipboard {
    clips: Vec<AnnotClip>,
    bbox: [f64; 4],
    source_page: usize,
}

/// Dónde se acopla la barra flotante de herramientas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dock {
    Top,
    Bottom,
    Left,
    Right,
}

impl Dock {
    fn is_horizontal(self) -> bool {
        matches!(self, Dock::Top | Dock::Bottom)
    }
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
    Page,
    MovePdf {
        path: PathBuf,
        targets: Vec<(String, PathBuf)>,
    },
    Lang,
    Menu,
    EpubToc,
    /// Sumario (bookmarks) nativo del PDF abierto.
    PdfToc,
    /// Panel para dibujar/guardar/colocar la firma reutilizable.
    Signature,
    /// Carimbos/sellos prestablecidos (Aprobado, Rechazado, Revisado, fecha de hoy).
    Stamps,
    /// Menú del botón flotante «+» de la biblioteca.
    Add,
}

/// Action inside a floating popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PopHit {
    PresetColor(u32),
    HexDigit(char),
    HexBackspace,
    HexClear,
    SizePreset(usize),
    ToggleStraight,
    InsertBlankPage,
    DuplicatePage,
    RotatePage,
    DeletePage,
    MoveTarget(usize),
    SetLang(visor_core::i18n::Lang),
    OpenLang,
    ShowAbout,
    EpubGoto(usize),
    /// Salta al elemento `i` del sumario de PDF, ya aplanado (ver `flatten_outline`).
    PdfGoto(usize),
    Close,
    /// Vuelve a disparar un botón normal de la barra (p.ej. desde el menú del «+»).
    QuickButton(Button),
    /// Borra el trazo de firma dibujado hasta ahora en el panel.
    SigClear,
    /// Guarda el trazo dibujado en el panel como firma reutilizable.
    SigSave,
    /// Coloca la firma guardada en la página actual (posición fija; se mueve con el lazo).
    SigPlace,
    /// Borra la firma guardada por completo.
    SigDelete,
    /// Activa/desactiva el tema claro.
    ToggleLightTheme,
    /// Inserta un carimbo/sello prestablecido en la página actual (`idx`: 0=Aprobado,
    /// 1=Rechazado, 2=Revisado, 3=fecha de hoy).
    ApplyStamp(usize),
    /// Activa (pide crear) o desactiva (quita de una) el PIN de la app.
    ToggleAppPin,
    /// Traba/destraba el dibujo (ver `Screen::draw_locked`).
    ToggleDrawLocked,
}

/// Acción dentro de la pastilla flotante de búsqueda de texto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SearchHit {
    Edit,
    Prev,
    Next,
    Close,
}

/// Control arrastrable activo dentro de la UI (deslizadores o panel lateral).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragControl {
    Sv(u64),
    Hue(u64),
    SizeSlider(u64),
    /// Dedo dibujando dentro del panel de firma (`Popover::Signature`).
    SignaturePad(u64),
}

/// Paso actual del cuadro nativo de PIN.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PinFlow {
    /// Desbloqueando la app (PIN ya existente).
    Unlock,
    /// Creando un PIN nuevo (primera vez que se pide).
    New,
    /// Confirmando el PIN recién introducido (se repite para evitar errores).
    Confirm(String),
}

/// Colores predeterminados típicos del bolígrafo (5 ranuras editables con HEX).
pub(crate) const DEFAULT_PEN_PALETTE: [u32; 5] = [0x18191D, 0x1D5CE5, 0xD92D20, 0x168A47, 0x7C3AED];
/// Colores predeterminados típicos del subrayador (5 ranuras editables con HEX).
pub(crate) const DEFAULT_HL_PALETTE: [u32; 5] = [0xFFE629, 0x7CF05B, 0xFF80B5, 0x5CE1FF, 0xFFB347];
/// Default fill colors for solid cover rectangles (white first, plus dark & soft tints).
pub(crate) const DEFAULT_COVER_PALETTE: [u32; 5] = [0xFFFFFF, 0x18191D, 0xFEF08A, 0xDBEAFE, 0xFEE2E2];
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

pub(crate) const DEFAULT_TEXT_SIZES: [f64; 3] = [12.0, 16.0, 24.0];
pub(crate) const TEXT_MIN: f64 = 8.0;
pub(crate) const TEXT_MAX: f64 = 64.0;

/// Identificador del lápiz cuando interactúa con la interfaz o la biblioteca.
const PEN_ID: u64 = u64::MAX - 1;

/// Un elemento de la biblioteca (carpeta o documento PDF/EPUB).
#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub item_count: usize,
    pub size: u64,
    pub modified: SystemTime,
}

/// Estado del lector de EPUB: capítulos ya separados en bloques con formato
/// (títulos, negrita, cursiva, listas, citas, imágenes), capítulo actual,
/// sumario y desplazamiento vertical (sin paginación todavía).
struct EpubReaderState {
    title: String,
    chapters: Vec<Vec<crate::epub::Block>>,
    /// (título, índice de capítulo) para saltar directo desde el sumario.
    toc: Vec<(String, usize)>,
    chapter: usize,
    scroll: f64,
    max_scroll: f64,
    /// (índice de capítulo, ancho usado, renglones/imágenes ya maquetados) para no
    /// recalcular ni redecodificar imágenes cada fotograma.
    wrap_cache: Option<(usize, f32, Vec<EpubRenderItem>)>,
}

/// Una palabra ya ubicada dentro de un renglón: posición x relativa al margen
/// izquierdo del bloque, texto, negrita y si se pinta «atenuada» (cursiva o cita).
type EpubWord = (f32, String, bool, bool);

/// Algo que pintar dentro del lector de EPUB, en orden de arriba a abajo.
enum EpubRenderItem {
    Line { words: Vec<EpubWord>, size: f32, x0: f32 },
    Image { w: u32, h: u32, rgba: Vec<u8>, draw_w: f32, draw_h: f32 },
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

/// Estado del arrastre de la barra flotante de herramientas para acoplarla en un borde.
struct PaletteDrag {
    id: u64,
    grab_x: f64,
    grab_y: f64,
    start_x: f64,
    start_y: f64,
    cur_x: f64,
    cur_y: f64,
    dragging: bool,
    preview: Dock,
}

/// Caja de texto abierta en el cuadro nativo de Android pendiente de confirmar.
struct PendingText {
    page: usize,
    at: Pt,
    existing: Option<ObjRef>,
    /// Posición relativa a la zona del documento para mostrar una marca sutil.
    view_pos: (f64, f64),
}

/// Arrastre de una caja de texto existente para recolocarla (o tocar para editar).
struct TextDrag {
    page: usize,
    id: ObjRef,
    rect: [f64; 4],
    contents: String,
    start_x: f64,
    start_y: f64,
    cur_x: f64,
    cur_y: f64,
    moved: bool,
}

/// Lo que se ve y cómo responde a los dedos y al lápiz, sin ventana (sirve
/// igual en Android, en el escritorio y en las pruebas).
pub struct Screen {
    viewer: Option<Viewer>,
    epub: Option<EpubReaderState>,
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
    /// Carpeta raíz de la biblioteca (None: sin biblioteca).
    library: Option<PathBuf>,
    /// Carpeta actualmente abierta dentro de la biblioteca (`None` = raíz).
    current_dir: Option<PathBuf>,
    /// Caché de tamaño/fecha de archivos enlazados (symlink), para no tener que volver a
    /// consultar el almacenamiento compartido (más lento, vía FUSE) cada vez que se
    /// refresca una carpeta ya visitada. Clave: ruta del enlace; valor: `(fecha propia del
    /// enlace vista la última vez, tamaño real, fecha real)`. Se invalida sola si el
    /// enlace cambia (se reimporta ese archivo).
    link_meta_cache: HashMap<PathBuf, (SystemTime, u64, SystemTime)>,
    /// Caché de «cuántos ítems tiene esta subcarpeta» (para el badge «N itens» en la
    /// biblioteca). Clave: ruta de la carpeta; valor: `(fecha de modificación de la
    /// carpeta vista la última vez, cantidad)`. Se invalida sola si se añade/quita algo.
    folder_count_cache: HashMap<PathBuf, (SystemTime, usize)>,
    /// Hay un cuadro nativo de nueva carpeta abierto esperando respuesta.
    folder_input_open: bool,
    /// PDF esperando contraseña (se pidió abrirlo y el motor devolvió `Error::Password`).
    pending_password_path: Option<PathBuf>,
    /// Consulta activa de búsqueda en la biblioteca (filtra `entries` en todas las
    /// subcarpetas por nombre de archivo). `None` = navegación normal por carpetas.
    library_search_query: Option<String>,
    /// Hay un cuadro nativo de búsqueda de biblioteca abierto esperando respuesta
    /// (comparte el mismo diálogo nativo que la búsqueda dentro de un PDF).
    library_search_input_open: bool,
    entries: Vec<Entry>,
    list_scroll: f64,
    /// Filas de la lista (índice, caja de tarjeta, caja «Mover» opcional, caja «Quitar»,
    /// caja de la estrella de favorito opcional — solo para PDF/EPUB, no carpetas).
    rows: Vec<(usize, [f64; 4], Option<[f64; 4]>, [f64; 4], Option<[f64; 4]>)>,
    /// Fila con «¿Quitar?» pendiente de confirmar.
    confirm: Option<usize>,
    /// Se está importando algo.
    importing: bool,
    /// Progreso del import de carpeta en curso: `(copiados, total)`, si se sabe.
    import_progress: Option<(u32, u32)>,
    /// Acción que el menú del botón «+» pidió disparar (se recoge en `touch()`).
    pending_action: Option<Action>,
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
    cover_palette: [u32; 5],
    pen_color: usize,
    hl_color: usize,
    cover_color: usize,
    pen_widths: [f64; 3],
    hl_widths: [f64; 3],
    eraser_widths: [f64; 3],
    text_sizes: [f64; 3],
    pen_width_idx: usize,
    hl_width_idx: usize,
    eraser_width_idx: usize,
    text_size_idx: usize,
    stroke: Option<(Ink, Vec<(f64, f64)>)>,
    /// Active single-finger touch ID while finger-drawing (Pen, Highlighter, Eraser or Cover) without a stylus.
    draw_finger: Option<u64>,
    /// El dedo dibuja/borra con la herramienta activa (Lápiz, Marcador, Goma) en
    /// vez de solo desplazar la página; Cover ya dibuja con el dedo sin este
    /// interruptor. Apagado por omisión para no romper el desplazamiento normal.
    finger_draw: bool,
    /// Tipo de forma vacía que dibuja la herramienta `Ink::Shape` (se cicla
    /// tocando otra vez el mismo botón de herramienta ya seleccionada).
    shape_kind: visor_core::motor::annot::Shape,
    /// Traba el dibujo: ni el dedo ni el lápiz/S Pen marcan nada (ambos solo
    /// desplazan/hacen zoom), sin importar la herramienta activa. Útil para
    /// pasar páginas con el lápiz sin riesgo de manchar el documento.
    draw_locked: bool,
    /// Caja de texto pendiente de confirmar desde el teclado nativo.
    pending_text: Option<PendingText>,
    /// Arrastre activo de una caja de texto existente.
    text_drag: Option<TextDrag>,
    /// Toque iniciado con lápiz en modo texto sobre zona vacía.
    text_tap: Option<(f64, f64)>,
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
    /// Panel de dibujo de firma dentro de `Popover::Signature`.
    sig_pad_rect: Option<[f64; 4]>,
    /// Marcadores manuales de página por documento: `clave -> [página, ...]`.
    bookmarks: HashMap<String, Vec<usize>>,
    /// Hash SHA-256 (hex) del PIN de la app, si hay uno configurado.
    pin_hash: Option<String>,
    /// La app está bloqueada esperando el PIN correcto (solo si `pin_hash` está activo).
    app_locked: bool,
    /// Paso actual del cuadro nativo de PIN (desbloquear, crear o confirmar).
    pin_flow: Option<PinFlow>,
    /// Modo de selección múltiple en la biblioteca para fusionar PDFs.
    merge_mode: bool,
    /// Rutas de PDF seleccionadas (en orden de selección) mientras `merge_mode` está activo.
    merge_selection: Vec<PathBuf>,
    /// Hay un OCR en curso para la página actual (bloquea un segundo toque).
    ocr_busy: bool,
    /// Último texto reconocido por OCR (para mostrarlo o volver a usarlo).
    last_ocr_text: Option<String>,
    drag_control: Option<DragControl>,

    // --- Panel lateral izquierdo de páginas (miniaturas) ---
    sidebar_open: bool,
    sidebar_scroll: f64,
    sidebar_max_scroll: f64,
    sidebar_fling: Option<Fling>,
    sidebar_drag: Option<SidebarDrag>,
    sidebar_width: f64,
    sidebar_close_rect: Option<[f64; 4]>,
    sidebar_add_blank_rect: Option<[f64; 4]>,
    sidebar_dup_rect: Option<[f64; 4]>,
    sidebar_move_up_rect: Option<[f64; 4]>,
    sidebar_move_down_rect: Option<[f64; 4]>,
    sidebar_rotate_rect: Option<[f64; 4]>,
    sidebar_delete_rect: Option<[f64; 4]>,
    /// Página pendiente de confirmar borrado (doble toque para evitar borrados accidentales).
    confirm_delete_page: Option<usize>,
    sidebar_thumbs: Vec<(usize, [f64; 4])>,
    sidebar_last_page: Option<usize>,
    thumb_cache: HashMap<(usize, usize, u32), Arc<(u32, u32, Vec<u32>)>>,
    /// Caja del botón `+Página` en la barra superior (para anclar su menú).
    page_btn_rect: Option<[f64; 4]>,

    /// Indicador flotante de página («Pág. 4 de 12») al desplazarse.
    page_toast_until: f64,

    // --- Persistencia automática (trazos, última página y preferencias) ---
    /// Última página abierta de cada fichero de la biblioteca.
    saved_pages: HashMap<String, usize>,
    /// Rutas (relativas a la biblioteca) marcadas como favoritas; se listan primero.
    favorites: std::collections::HashSet<String>,
    /// Firma guardada (trazos normalizados 0..1), si el usuario ya guardó una.
    saved_signature: Option<Vec<Vec<(f32, f32)>>>,
    /// Trazos capturados en el panel de firma del popover (coordenadas locales
    /// del panel, en píxeles), más el trazo en curso mientras se arrastra.
    sig_capture: Vec<Vec<(f32, f32)>>,
    sig_cur: Vec<(f32, f32)>,
    /// Página pendiente de restaurar al terminar el primer ajuste de tamaño.
    pending_page: Option<usize>,
    /// Última página ya persistida del documento actual.
    last_saved_page: Option<usize>,
    /// Autoguardado del PDF unos 2 s después de pintar, borrar o deshacer.
    autosave_at: Option<Instant>,
    /// Guardado diferido de la página actual tras desplazarse.
    state_save_at: Option<Instant>,
    /// Hilo de guardado en segundo plano para no congelar la interfaz durante el autoguardado.
    bg_saver: BgSaver,

    // --- Subrayador recto automático y barra flotante acoplable ---
    /// Enderezar el subrayador en línea recta (estilo GoodNotes).
    straight_highlight: bool,
    /// Horizontal page-by-page swipe reading mode (instead of vertical continuous scroll).
    horizontal_swipe: bool,
    /// Active single-finger horizontal swipe tracker `(touch_id, start_x, start_y, cur_x, cur_y)`.
    swipe_drag: Option<(u64, f64, f64, f64, f64)>,
    /// Borde en el que se acopla la barra flotante de herramientas.
    dock: Dock,
    /// Caja actual de la barra flotante de herramientas.
    palette_rect: Option<[f64; 4]>,
    /// Caja del asa de arrastre de la barra flotante.
    palette_handle_rect: Option<[f64; 4]>,
    /// Botones dentro de la barra flotante de herramientas.
    palette_buttons: Vec<(Button, [f64; 4])>,
    /// Arrastre activo de la barra flotante.
    palette_drag: Option<PaletteDrag>,
    /// Estado del camino rápido de dibujo en vivo (evita repintar el PDF entero en cada punto del S Pen).
    live: LiveStrokeState,

    // --- Buscador de texto en el PDF ---
    /// Consulta activa en el visor (si `Some`, se muestra la pastilla flotante de resultados).
    search_query: Option<String>,
    /// Hay un cuadro nativo de búsqueda abierto esperando respuesta.
    search_input_open: bool,
    /// Caja actual de la pastilla flotante de búsqueda.
    search_bar_rect: Option<[f64; 4]>,
    /// Botones interactivos dentro de la pastilla de búsqueda.
    search_hits: Vec<(SearchHit, [f64; 4])>,

    // --- Herramienta Lazo (rodear, mover, copiar, duplicar y pegar) ---
    /// Bucle dibujado en directo con el Lazo (en coordenadas de la vista).
    lasso_path: Vec<(f64, f64)>,
    /// Grupo de anotaciones actualmente seleccionadas con el Lazo.
    lasso_sel: Option<LassoSelection>,
    /// Arrastre activo de la caja seleccionada con el Lazo.
    lasso_drag: Option<LassoDrag>,
    /// Portapapeles del Lazo (copiar y pegar en la misma u otra página).
    lasso_clip: Option<LassoClipboard>,
    /// Caja de la pastilla flotante de acciones del Lazo (`Copiar · Duplicar · Borrar`).
    lasso_menu_rect: Option<[f64; 4]>,
    /// Botones interactivos de la pastilla flotante del Lazo.
    lasso_menu_hits: Vec<(LassoAction, [f64; 4])>,
    /// Library PDF path whose saved edits should be synced back to its original SAF URI.
    pending_original_sync: Option<PathBuf>,
}

#[derive(Default)]
struct LiveStrokeState {
    w: usize,
    h: usize,
    /// Solo llegó movimiento del lápiz (`Pen` o `Highlighter`) desde el último fotograma.
    dirty_only: bool,
    /// Instantánea limpia del framebuffer (sin el trazo) solo mientras se subraya.
    hl_base: Vec<u32>,
    hl_base_valid: bool,
    /// Puntos del trazo ya pintados en `buf` (para pintar `Pen` de forma incremental O(1)).
    drawn_pts: usize,
    /// Caja sucia del subrayador en el fotograma anterior (para restaurar solo esa franja).
    prev_hl_rect: Option<[i32; 4]>,
    /// Caja sucia modificada en el último `paint()` (`None` = fotograma completo).
    last_dirty: Option<[i32; 4]>,
}

impl Screen {
    pub fn new(scale: f64) -> Screen {
        Screen {
            viewer: None,
            epub: None,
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
            current_dir: None,
            folder_input_open: false,
            pending_password_path: None,
            library_search_query: None,
            library_search_input_open: false,
            entries: Vec::new(),
            list_scroll: 0.0,
            rows: Vec::new(),
            confirm: None,
            importing: false,
            import_progress: None,
            pending_action: None,
            link_meta_cache: HashMap::new(),
            folder_count_cache: HashMap::new(),
            width: 0.0,
            height: 0.0,
            top_inset: 0.0,
            bottom_inset: 0.0,
            ink: Ink::Pen,
            pen_palette: DEFAULT_PEN_PALETTE,
            hl_palette: DEFAULT_HL_PALETTE,
            cover_palette: DEFAULT_COVER_PALETTE,
            pen_color: 0,
            hl_color: 0,
            cover_color: 0,
            pen_widths: DEFAULT_PEN_WIDTHS,
            hl_widths: DEFAULT_HL_WIDTHS,
            eraser_widths: DEFAULT_ERASER_WIDTHS,
            text_sizes: DEFAULT_TEXT_SIZES,
            pen_width_idx: 1,
            hl_width_idx: 1,
            eraser_width_idx: 1,
            text_size_idx: 1,
            stroke: None,
            draw_finger: None,
            finger_draw: false,
            shape_kind: visor_core::motor::annot::Shape::Arrow,
            draw_locked: false,
            pending_text: None,
            text_drag: None,
            text_tap: None,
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
            sidebar_add_blank_rect: None,
            sidebar_dup_rect: None,
            sidebar_move_up_rect: None,
            sidebar_move_down_rect: None,
            sidebar_rotate_rect: None,
            sidebar_delete_rect: None,
            confirm_delete_page: None,
            sidebar_thumbs: Vec::new(),
            sidebar_last_page: None,
            thumb_cache: HashMap::new(),
            page_btn_rect: None,
            page_toast_until: f64::MIN,
            saved_pages: HashMap::new(),
            favorites: std::collections::HashSet::new(),
            saved_signature: None,
            sig_capture: Vec::new(),
            sig_cur: Vec::new(),
            sig_pad_rect: None,
            bookmarks: HashMap::new(),
            pin_hash: None,
            app_locked: false,
            pin_flow: None,
            merge_mode: false,
            merge_selection: Vec::new(),
            ocr_busy: false,
            last_ocr_text: None,
            pending_page: None,
            last_saved_page: None,
            autosave_at: None,
            state_save_at: None,
            bg_saver: BgSaver::new(),
            straight_highlight: true,
            horizontal_swipe: false,
            swipe_drag: None,
            dock: Dock::Top,
            palette_rect: None,
            palette_handle_rect: None,
            palette_buttons: Vec::new(),
            palette_drag: None,
            live: LiveStrokeState::default(),
            search_query: None,
            search_input_open: false,
            search_bar_rect: None,
            search_hits: Vec::new(),
            lasso_path: Vec::new(),
            lasso_sel: None,
            lasso_drag: None,
            lasso_clip: None,
            lasso_menu_rect: None,
            lasso_menu_hits: Vec::new(),
            pending_original_sync: None,
        }
    }

    /// Fuerza un repintado completo en el próximo `paint()` (p. ej. al llegar mosaicos del motor).
    pub fn invalidate_frame(&mut self) {
        self.live.dirty_only = false;
        self.live.hl_base_valid = false;
        self.live.last_dirty = None;
    }

    /// Región exacta modificada en el último `paint()` (`None` = pantalla entera).
    pub fn last_dirty_rect(&self) -> Option<[i32; 4]> {
        self.live.last_dirty
    }

    pub fn set_scale(&mut self, scale: f64) {
        self.scale = scale;
        self.gestures.set_scale(scale);
        self.invalidate_frame();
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
        self.invalidate_frame();
        true
    }

    fn now(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    /// Selecciona la herramienta de lápiz (útil en capturas y pruebas).
    pub fn set_ink(&mut self, ink: Ink) {
        self.ink = ink;
        if ink != Ink::Lasso {
            self.clear_lasso_selection();
        }
        if matches!(ink, Ink::Eraser | Ink::Lasso) && matches!(self.popover, Some(Popover::Color { .. })) {
            self.popover = None;
        }
        if ink == Ink::Lasso && matches!(self.popover, Some(Popover::Size)) {
            self.popover = None;
        }
    }

    fn clear_lasso_selection(&mut self) {
        self.lasso_path.clear();
        self.lasso_sel = None;
        self.lasso_drag = None;
        self.lasso_menu_rect = None;
        self.lasso_menu_hits.clear();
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
        if matches!(self.ink, Ink::Eraser | Ink::Lasso) {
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

    /// Abre el menú de páginas (añadir, duplicar, girar o eliminar la actual).
    pub fn open_page_menu(&mut self) {
        self.confirm_delete_page = None;
        self.popover = Some(Popover::Page);
    }

    /// Inserta una página en blanco (del mismo tamaño que la actual) justo a continuación.
    pub fn add_blank_page(&mut self) -> bool {
        self.popover = None;
        self.confirm_delete_page = None;
        let Some(v) = self.viewer.as_mut() else { return false };
        let cur = v.current_page();
        match v.insert_blank_page_after(cur) {
            Ok(_) => {
                self.thumb_cache.clear();
                self.sidebar_last_page = None;
                self.show_page_toast();
                self.persist_current_page();
                self.schedule_autosave();
                self.invalidate_frame();
                true
            }
            Err(e) => {
                self.message = Some(format!("No se pudo añadir página: {e}"));
                false
            }
        }
    }

    /// Duplica la página actual justo a continuación (con anotaciones independientes).
    pub fn duplicate_current_page(&mut self) -> bool {
        self.popover = None;
        self.confirm_delete_page = None;
        let Some(v) = self.viewer.as_mut() else { return false };
        let cur = v.current_page();
        match v.duplicate_page(cur) {
            Ok(_) => {
                self.thumb_cache.clear();
                self.sidebar_last_page = None;
                self.show_page_toast();
                self.persist_current_page();
                self.schedule_autosave();
                self.invalidate_frame();
                true
            }
            Err(e) => {
                self.message = Some(format!("No se pudo duplicar página: {e}"));
                false
            }
        }
    }

    /// Gira la página actual 90° en sentido horario (deshacible con Deshacer).
    pub fn rotate_current_page(&mut self) -> bool {
        self.confirm_delete_page = None;
        let Some(v) = self.viewer.as_mut() else { return false };
        let cur = v.current_page();
        match v.rotate_pages(&[cur], 90) {
            Ok(()) => {
                self.thumb_cache.clear();
                self.sidebar_last_page = None;
                self.schedule_autosave();
                self.invalidate_frame();
                true
            }
            Err(e) => {
                self.message = Some(format!("No se pudo girar la página: {e}"));
                false
            }
        }
    }

    /// Mueve la página actual una posición hacia arriba (`delta < 0`) o hacia abajo (`delta > 0`).
    pub fn move_current_page(&mut self, delta: i32) -> bool {
        self.confirm_delete_page = None;
        let Some(v) = self.viewer.as_mut() else { return false };
        let n = v.page_count();
        let cur = v.current_page();
        let target = if delta < 0 {
            if cur == 0 {
                return false;
            }
            cur - 1
        } else if delta > 0 {
            if cur + 1 >= n {
                return false;
            }
            cur + 2
        } else {
            return false;
        };
        match v.move_pages(&[cur], target) {
            Ok(_) => {
                self.thumb_cache.clear();
                self.sidebar_last_page = None;
                self.show_page_toast();
                self.persist_current_page();
                self.schedule_autosave();
                self.invalidate_frame();
                true
            }
            Err(e) => {
                self.message = Some(format!("No se pudo mover la página: {e}"));
                false
            }
        }
    }

    /// Borra directamente la página actual (si hay más de una).
    pub fn delete_current_page(&mut self) -> bool {
        self.popover = None;
        self.confirm_delete_page = None;
        let Some(v) = self.viewer.as_mut() else { return false };
        if v.page_count() <= 1 {
            self.message = Some("El PDF necesita al menos una página".into());
            return false;
        }
        let cur = v.current_page();
        match v.delete_pages(&[cur]) {
            Ok(()) => {
                self.thumb_cache.clear();
                self.sidebar_last_page = None;
                self.show_page_toast();
                self.persist_current_page();
                self.schedule_autosave();
                self.invalidate_frame();
                true
            }
            Err(e) => {
                self.message = Some(format!("No se pudo borrar la página: {e}"));
                false
            }
        }
    }

    /// Pide confirmación en el primer toque y borra la página actual en el segundo.
    fn request_delete_current_page(&mut self) -> bool {
        let Some(v) = self.viewer.as_ref() else { return false };
        if v.page_count() <= 1 {
            self.confirm_delete_page = None;
            self.message = Some("El PDF necesita al menos una página".into());
            return false;
        }
        let cur = v.current_page();
        if self.confirm_delete_page == Some(cur) {
            self.delete_current_page()
        } else {
            self.confirm_delete_page = Some(cur);
            self.invalidate_frame();
            false
        }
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
            Ink::Cover => self.cover_palette[self.cover_color],
            _ => self.pen_palette[self.pen_color],
        }
    }

    fn set_active_color_u32(&mut self, col: u32) {
        let col = col & 0xFF_FFFF;
        match self.ink {
            Ink::Highlighter => self.hl_palette[self.hl_color] = col,
            Ink::Cover => self.cover_palette[self.cover_color] = col,
            _ => self.pen_palette[self.pen_color] = col,
        }
    }

    /// Grosor/tamaño lógico actual y rango `(min, max)` de la herramienta activa.
    fn active_width_info(&self) -> (f64, f64, f64) {
        match self.ink {
            Ink::Pen | Ink::Lasso | Ink::Cover | Ink::Shape => (self.pen_widths[self.pen_width_idx], PEN_MIN, PEN_MAX),
            Ink::Highlighter => (self.hl_widths[self.hl_width_idx], HL_MIN, HL_MAX),
            Ink::Text => (self.text_sizes[self.text_size_idx], TEXT_MIN, TEXT_MAX),
            Ink::Eraser => (self.eraser_widths[self.eraser_width_idx], ERASER_MIN, ERASER_MAX),
        }
    }

    fn set_active_width(&mut self, w: f64) {
        match self.ink {
            Ink::Pen => self.pen_widths[self.pen_width_idx] = w.clamp(PEN_MIN, PEN_MAX),
            Ink::Highlighter => self.hl_widths[self.hl_width_idx] = w.clamp(HL_MIN, HL_MAX),
            Ink::Text => self.text_sizes[self.text_size_idx] = w.clamp(TEXT_MIN, TEXT_MAX),
            Ink::Eraser => self.eraser_widths[self.eraser_width_idx] = w.clamp(ERASER_MIN, ERASER_MAX),
            Ink::Lasso | Ink::Cover | Ink::Shape => {}
        }
    }

    fn active_width_presets(&self) -> (&[f64; 3], usize) {
        match self.ink {
            Ink::Pen | Ink::Lasso | Ink::Cover | Ink::Shape => (&self.pen_widths, self.pen_width_idx),
            Ink::Highlighter => (&self.hl_widths, self.hl_width_idx),
            Ink::Text => (&self.text_sizes, self.text_size_idx),
            Ink::Eraser => (&self.eraser_widths, self.eraser_width_idx),
        }
    }

    /// Cambia el borde donde se acopla la barra flotante de herramientas.
    pub fn set_dock(&mut self, dock: Dock) {
        self.dock = dock;
        self.palette_drag = None;
        self.persist_prefs();
    }

    pub fn dock(&self) -> Dock {
        self.dock
    }

    /// Activa o desactiva el enderezado automático al subrayar (estilo GoodNotes).
    pub fn set_straight_highlight(&mut self, straight: bool) {
        self.straight_highlight = straight;
        self.persist_prefs();
    }

    pub fn straight_highlight(&self) -> bool {
        self.straight_highlight
    }

    /// Enables or disables horizontal page-by-page swipe reading mode.
    pub fn set_horizontal_swipe(&mut self, on: bool) {
        self.horizontal_swipe = on;
        self.swipe_drag = None;
        if on {
            if let Some(v) = self.viewer.as_mut() {
                v.fit_page();
                self.zoomed = false;
            }
        }
        self.persist_prefs();
    }

    pub fn horizontal_swipe(&self) -> bool {
        self.horizontal_swipe
    }

    /// Alto de la barra superior (margen de barra de estado + 1 fila limpia).
    /// La barra de herramientas es flotante y acoplable a cualquier borde.
    pub fn bar_height(&self) -> f64 {
        self.top_inset + self.top_row_height()
    }

    fn top_row_height(&self) -> f64 {
        (50.0 * self.scale).round()
    }

    /// Usa `dir` como biblioteca (se crea si no existe) y carga preferencias y páginas guardadas.
    pub fn set_library(&mut self, dir: PathBuf) {
        let _ = std::fs::create_dir_all(&dir);
        let p = prefs::load_prefs(&dir);
        self.ink = p.ink;
        self.pen_palette = p.pen_palette;
        self.hl_palette = p.hl_palette;
        self.cover_palette = p.cover_palette;
        self.pen_color = p.pen_color;
        self.hl_color = p.hl_color;
        self.cover_color = p.cover_color;
        self.pen_widths = p.pen_widths;
        self.hl_widths = p.hl_widths;
        self.eraser_widths = p.eraser_widths;
        self.text_sizes = p.text_sizes;
        self.pen_width_idx = p.pen_width_idx;
        self.hl_width_idx = p.hl_width_idx;
        self.eraser_width_idx = p.eraser_width_idx;
        self.text_size_idx = p.text_size_idx;
        self.straight_highlight = p.straight_highlight;
        self.horizontal_swipe = p.horizontal_swipe;
        self.dock = p.dock;
        ui_tablet::set_light_theme(p.light_theme);
        self.finger_draw = p.finger_draw;
        if let Some(lang) = p.lang {
            visor_core::i18n::set_in_memory(lang);
        }
        self.saved_pages = prefs::load_pages(&dir);
        self.favorites = prefs::load_favorites(&dir);
        self.saved_signature = prefs::load_signature(&dir);
        self.bookmarks = prefs::load_bookmarks(&dir);
        self.pin_hash = prefs::load_pin_hash(&dir);
        self.app_locked = self.pin_hash.is_some();
        self.library = Some(dir);
        self.refresh_library();
    }

    fn persist_prefs(&self) {
        let Some(dir) = &self.library else { return };
        let p = prefs::ToolPrefs {
            ink: self.ink,
            pen_palette: self.pen_palette,
            hl_palette: self.hl_palette,
            cover_palette: self.cover_palette,
            pen_color: self.pen_color,
            hl_color: self.hl_color,
            cover_color: self.cover_color,
            pen_widths: self.pen_widths,
            hl_widths: self.hl_widths,
            eraser_widths: self.eraser_widths,
            text_sizes: self.text_sizes,
            pen_width_idx: self.pen_width_idx,
            hl_width_idx: self.hl_width_idx,
            eraser_width_idx: self.eraser_width_idx,
            text_size_idx: self.text_size_idx,
            straight_highlight: self.straight_highlight,
            horizontal_swipe: self.horizontal_swipe,
            dock: self.dock,
            lang: Some(visor_core::i18n::current()),
            light_theme: ui_tablet::is_light_theme(),
            finger_draw: self.finger_draw,
        };
        prefs::save_prefs(dir, &p);
    }

    fn doc_key_for(&self, path: &Path) -> Option<String> {
        let lib = self.library.as_ref()?;
        let rel = path.strip_prefix(lib).ok()?;
        let s: String = rel
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
        (!s.is_empty()).then_some(s)
    }

    fn doc_key(&self) -> Option<String> {
        self.doc_key_for(self.doc_path.as_ref()?)
    }

    /// Si `path` (un PDF o EPUB de la biblioteca) está marcado como favorito.
    pub fn is_favorite(&self, path: &Path) -> bool {
        self.doc_key_for(path).is_some_and(|k| self.favorites.contains(&k))
    }

    /// Marca/desmarca `path` en la selección de fusión (no se persiste; vive solo
    /// mientras `merge_mode` está activo). El orden de selección se conserva.
    pub fn toggle_merge_selection(&mut self, path: &Path) {
        if let Some(pos) = self.merge_selection.iter().position(|p| p == path) {
            self.merge_selection.remove(pos);
        } else {
            self.merge_selection.push(path.to_path_buf());
        }
        self.invalidate_frame();
    }

    /// Si `path` está en la selección actual de fusión.
    pub fn is_in_merge_selection(&self, path: &Path) -> bool {
        self.merge_selection.iter().any(|p| p == path)
    }

    /// Fusiona los PDF de `merge_selection` (en orden de selección) en un solo
    /// PDF nuevo escrito en la raíz de la biblioteca. Sale del modo de selección
    /// al terminar (con éxito o con error).
    fn run_merge(&mut self) {
        use visor_core::i18n::pick;
        use visor_core::motor::document::Document;
        use visor_core::motor::pages::{self, PageSpec, PageSrc};

        let paths: Vec<PathBuf> = self
            .merge_selection
            .iter()
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pdf")))
            .cloned()
            .collect();
        self.merge_mode = false;
        self.merge_selection.clear();
        let Some(dir) = self.library.clone() else { return };

        if paths.len() < 2 {
            self.message = Some(
                pick(
                    "Select at least 2 PDFs to merge",
                    "Selecciona al menos 2 PDF para fusionar",
                    "Wähle mindestens 2 PDFs zum Zusammenführen",
                    "Sélectionnez au moins 2 PDF à fusionner",
                    "Selecione ao menos 2 PDFs para fundir",
                    "Seleziona almeno 2 PDF da unire",
                )
                .to_string(),
            );
            self.refresh_library();
            return;
        }

        let merged = (|| -> Result<Vec<u8>, String> {
            let bytes0 = std::fs::read(&paths[0]).map_err(|e| e.to_string())?;
            let mut acc_bytes = bytes0;
            for next_path in &paths[1..] {
                let doc_a = Document::from_bytes(acc_bytes.clone()).map_err(|e| e.to_string())?;
                let bytes_b = std::fs::read(next_path).map_err(|e| e.to_string())?;
                let doc_b = Document::from_bytes(bytes_b).map_err(|e| e.to_string())?;
                let mut specs = pages::all_pages(&doc_a);
                specs.extend((0..doc_b.page_count()).map(|i| PageSpec { src: PageSrc::Other(i), rotate: 0 }));
                acc_bytes = pages::rebuild(&doc_a, Some(&doc_b), &specs).map_err(|e| e.to_string())?;
            }
            Ok(acc_bytes)
        })();

        match merged {
            Ok(bytes) => {
                let mut out = dir.join("Fusionado.pdf");
                let mut n = 1u32;
                while out.exists() {
                    n += 1;
                    out = dir.join(format!("Fusionado ({n}).pdf"));
                }
                if let Err(e) = std::fs::write(&out, &bytes) {
                    self.message = Some(e.to_string());
                } else {
                    self.message = Some(
                        pick(
                            "PDFs merged",
                            "PDF fusionados",
                            "PDFs zusammengeführt",
                            "PDF fusionnés",
                            "PDFs fundidos",
                            "PDF uniti",
                        )
                        .to_string(),
                    );
                }
            }
            Err(e) => self.message = Some(e),
        }
        self.refresh_library();
    }

    /// Extrae a un PDF nuevo las páginas que el usuario marcó manualmente en el
    /// documento abierto (reaprovecha `self.bookmarks`, igual que el resto de
    /// marcadores). El nuevo PDF se guarda junto al original con el sufijo
    /// « (extraído)».
    fn run_extract_bookmarks(&mut self) {
        use visor_core::i18n::pick;
        use visor_core::motor::document::Document;
        use visor_core::motor::pages;

        let Some(src_path) = self.doc_path.clone() else { return };
        let Some(key) = self.doc_key() else { return };
        let mut pages_list: Vec<usize> = self.bookmarks.get(&key).cloned().unwrap_or_default();
        pages_list.sort_unstable();
        pages_list.dedup();
        if pages_list.is_empty() {
            return;
        }

        let result = (|| -> Result<Vec<u8>, String> {
            let bytes = std::fs::read(&src_path).map_err(|e| e.to_string())?;
            let doc = Document::from_bytes(bytes).map_err(|e| e.to_string())?;
            pages::extract(&doc, &pages_list).map_err(|e| e.to_string())
        })();

        match result {
            Ok(bytes) => {
                let stem = src_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "documento".into());
                let dir = src_path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
                let suffix = pick("extracted", "extraído", "extrahiert", "extrait", "extraído", "estratto");
                let mut out = dir.join(format!("{stem} ({suffix}).pdf"));
                let mut n = 1u32;
                while out.exists() {
                    n += 1;
                    out = dir.join(format!("{stem} ({suffix} {n}).pdf"));
                }
                if let Err(e) = std::fs::write(&out, &bytes) {
                    self.message = Some(e.to_string());
                } else {
                    self.message = Some(
                        pick(
                            "Pages extracted",
                            "Páginas extraídas",
                            "Seiten extrahiert",
                            "Pages extraites",
                            "Páginas extraídas",
                            "Pagine estratte",
                        )
                        .to_string(),
                    );
                }
            }
            Err(e) => self.message = Some(e),
        }
    }

    /// Arranca el OCR de la página actual: renderiza la página a RGBA y devuelve
    /// la `Action` que pide a la plataforma reconocer su texto. `None` si no hay
    /// documento abierto, ya hay un OCR en curso, o la página no se pudo renderizar.
    pub fn start_ocr(&mut self) -> Option<Action> {
        if self.ocr_busy {
            return None;
        }
        let v = self.viewer.as_ref()?;
        let page = v.current_page();
        let (w, h, rgba) = v.render_page_rgba(page, 200.0)?;
        self.ocr_busy = true;
        Some(Action::RunOcr { w, h, rgba })
    }

    /// Hay un OCR en curso para la página actual.
    pub fn is_ocr_busy(&self) -> bool {
        self.ocr_busy
    }

    /// Aplica el resultado del OCR: con éxito, guarda el texto reconocido en un
    /// `.txt` junto al PDF (`<nombre> (OCR).txt`) y avisa; con error, solo avisa.
    pub fn finish_ocr(&mut self, res: OcrResult) {
        use visor_core::i18n::pick;
        self.ocr_busy = false;
        match res {
            OcrResult::Error(e) => self.message = Some(e),
            OcrResult::Done(text) => {
                if text.trim().is_empty() {
                    self.message = Some(
                        pick(
                            "No text found on this page",
                            "No se encontró texto en esta página",
                            "Kein Text auf dieser Seite gefunden",
                            "Aucun texte trouvé sur cette page",
                            "Nenhum texto encontrado nesta página",
                            "Nessun testo trovato in questa pagina",
                        )
                        .to_string(),
                    );
                    return;
                }
                let Some(src_path) = self.doc_path.clone() else { return };
                let stem = src_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "documento".into());
                let dir = src_path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
                let page = self.viewer.as_ref().map(|v| v.current_page() + 1).unwrap_or(1);
                let mut out = dir.join(format!("{stem} (OCR p{page}).txt"));
                let mut n = 1u32;
                while out.exists() {
                    n += 1;
                    out = dir.join(format!("{stem} (OCR p{page}) ({n}).txt"));
                }
                if let Err(e) = std::fs::write(&out, &text) {
                    self.message = Some(e.to_string());
                } else {
                    self.last_ocr_text = Some(text);
                    self.message = Some(pick("Text recognized", "Texto reconocido", "Text erkannt", "Texte reconnu", "Texto reconhecido", "Testo riconosciuto").to_string());
                }
            }
        }
    }

    /// Marca/desmarca `path` como favorito y lo persiste; los favoritos se listan
    /// antes que el resto (por fecha, como siempre, dentro de cada grupo).
    pub fn toggle_favorite(&mut self, path: &Path) {
        let Some(key) = self.doc_key_for(path) else { return };
        if !self.favorites.remove(&key) {
            self.favorites.insert(key);
        }
        if let Some(dir) = self.library.clone() {
            prefs::save_favorites(&dir, &self.favorites);
        }
        self.refresh_library();
        self.invalidate_frame();
    }

    /// Si la página `page` del documento actual tiene marcador manual.
    pub fn is_page_bookmarked(&self, page: usize) -> bool {
        let Some(key) = self.doc_key() else { return false };
        self.bookmarks.get(&key).is_some_and(|v| v.contains(&page))
    }

    /// Marcadores manuales (ordenados) del documento actual.
    pub fn current_bookmarks(&self) -> Vec<usize> {
        self.doc_key().and_then(|k| self.bookmarks.get(&k)).cloned().unwrap_or_default()
    }

    /// Marca/desmarca la página actual del documento abierto y persiste.
    pub fn toggle_current_page_bookmark(&mut self) {
        let Some(key) = self.doc_key() else { return };
        let Some(page) = self.viewer.as_ref().map(|v| v.current_page()) else { return };
        let list = self.bookmarks.entry(key).or_default();
        if let Some(pos) = list.iter().position(|&p| p == page) {
            list.remove(pos);
        } else {
            list.push(page);
            list.sort_unstable();
        }
        if list.is_empty() {
            let key = self.doc_key().unwrap();
            self.bookmarks.remove(&key);
        }
        if let Some(dir) = self.library.clone() {
            prefs::save_bookmarks(&dir, &self.bookmarks);
        }
        self.invalidate_frame();
    }

    fn hash_pin(pin: &str) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(pin.trim().as_bytes());
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Si la app tiene un PIN configurado.
    pub fn has_app_pin(&self) -> bool {
        self.pin_hash.is_some()
    }

    /// Si la app está esperando el PIN correcto para mostrar su contenido.
    pub fn is_app_locked(&self) -> bool {
        self.app_locked
    }

    /// Hay un cuadro nativo de PIN abierto esperando respuesta.
    pub fn is_asking_pin(&self) -> bool {
        self.pin_flow.is_some()
    }

    /// Cancela la espera del cuadro nativo de PIN (no desbloquea ni cambia nada).
    pub fn cancel_pin_input(&mut self) {
        self.pin_flow = None;
    }

    fn pin_title_unlock() -> String {
        visor_core::i18n::pick(
            "Enter your PIN",
            "Ingresa tu PIN",
            "PIN eingeben",
            "Entrez votre code PIN",
            "Digite seu PIN",
            "Inserisci il PIN",
        )
        .to_string()
    }

    fn pin_title_create() -> String {
        visor_core::i18n::pick(
            "Create a PIN (4-8 digits)",
            "Crea un PIN (4-8 dígitos)",
            "PIN erstellen (4-8 Ziffern)",
            "Créez un code PIN (4-8 chiffres)",
            "Crie um PIN (4-8 dígitos)",
            "Crea un PIN (4-8 cifre)",
        )
        .to_string()
    }

    fn pin_title_confirm() -> String {
        visor_core::i18n::pick(
            "Confirm the PIN",
            "Confirma el PIN",
            "PIN bestätigen",
            "Confirmez le code PIN",
            "Confirme o PIN",
            "Confermare il PIN",
        )
        .to_string()
    }

    /// Arranca el flujo de desbloqueo (pide mostrar el cuadro de PIN).
    pub fn start_unlock(&mut self) -> String {
        self.pin_flow = Some(PinFlow::Unlock);
        Self::pin_title_unlock()
    }

    /// Arranca el flujo de crear un PIN nuevo.
    pub fn start_pin_setup(&mut self) -> String {
        self.pin_flow = Some(PinFlow::New);
        Self::pin_title_create()
    }

    /// Quita el PIN de la app por completo (sin pedir confirmación nativa).
    pub fn clear_app_pin(&mut self) {
        self.pin_hash = None;
        self.app_locked = false;
        if let Some(dir) = self.library.clone() {
            prefs::save_pin_hash(&dir, None);
        }
        self.invalidate_frame();
    }

    /// Aplica el resultado del cuadro nativo de PIN. Si hace falta mostrar OTRO
    /// cuadro a continuación (confirmar, o reintentar tras un error), devuelve
    /// el título que debe mostrarse; si el flujo terminó (éxito, cancelado o
    /// definitivamente fallido), devuelve `None`.
    pub fn finish_pin_input(&mut self, res: PinResult) -> Option<String> {
        use visor_core::i18n::pick;
        let flow = self.pin_flow.take()?;
        let PinResult::Submit(raw) = res else { return None };
        let digits = raw.trim().to_string();
        match flow {
            PinFlow::Unlock => {
                if self.pin_hash.as_deref() == Some(&Self::hash_pin(&digits)) {
                    self.app_locked = false;
                    self.invalidate_frame();
                    None
                } else {
                    self.message = Some(pick("Wrong PIN", "PIN incorrecto", "Falscher PIN", "Code PIN incorrect", "PIN incorreto", "PIN sbagliato").to_string());
                    Some(self.start_unlock())
                }
            }
            PinFlow::New => {
                if digits.len() < 4 || digits.len() > 8 || !digits.chars().all(|c| c.is_ascii_digit()) {
                    self.message = Some(
                        pick(
                            "The PIN must be 4-8 digits",
                            "El PIN debe tener 4-8 dígitos",
                            "Der PIN muss 4-8 Ziffern haben",
                            "Le code PIN doit comporter 4 à 8 chiffres",
                            "O PIN deve ter 4-8 dígitos",
                            "Il PIN deve avere 4-8 cifre",
                        )
                        .to_string(),
                    );
                    Some(self.start_pin_setup())
                } else {
                    self.pin_flow = Some(PinFlow::Confirm(digits));
                    Some(Self::pin_title_confirm())
                }
            }
            PinFlow::Confirm(first) => {
                if digits == first {
                    self.pin_hash = Some(Self::hash_pin(&first));
                    if let Some(dir) = self.library.clone() {
                        prefs::save_pin_hash(&dir, self.pin_hash.as_deref());
                    }
                    self.message = Some(pick("PIN set", "PIN creado", "PIN festgelegt", "Code PIN créé", "PIN criado", "PIN creato").to_string());
                    None
                } else {
                    self.message = Some(
                        pick(
                            "The PINs don't match, try again",
                            "Los PIN no coinciden, intenta de nuevo",
                            "Die PINs stimmen nicht überein",
                            "Les codes PIN ne correspondent pas",
                            "Os PINs não coincidem, tente de novo",
                            "I PIN non coincidono, riprova",
                        )
                        .to_string(),
                    );
                    Some(self.start_pin_setup())
                }
            }
        }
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

    /// Olvida la última página recordada al quitar un PDF o carpeta de la biblioteca.
    pub fn forget_page(&mut self, path: &Path) {
        let Some(dir) = &self.library else { return };
        let Some(key) = self.doc_key_for(path) else { return };
        let prefix = format!("{key}/");
        let before = self.saved_pages.len();
        self.saved_pages.retain(|k, _| k != &key && !k.starts_with(&prefix));
        if self.saved_pages.len() != before {
            prefs::save_pages(dir, &self.saved_pages);
        }
    }

    /// Carpeta activa de la biblioteca (la subcarpeta abierta o la raíz).
    pub fn active_library_dir(&self) -> Option<PathBuf> {
        let root = self.library.as_ref()?;
        if let Some(cur) = self.current_dir.as_ref() {
            if cur.starts_with(root) && cur.is_dir() {
                return Some(cur.clone());
            }
        }
        Some(root.clone())
    }

    /// Devuelve `true` si estamos navegando dentro de una subcarpeta de la biblioteca.
    pub fn is_in_subfolder(&self) -> bool {
        let (Some(root), Some(cur)) = (&self.library, &self.current_dir) else {
            return false;
        };
        cur != root && cur.starts_with(root) && cur.is_dir()
    }

    /// Ruta legible de la carpeta actual (`"Matemáticas"` o `"Uni / Cálculo"`).
    fn folder_breadcrumb(&self) -> String {
        let (Some(root), Some(cur)) = (&self.library, &self.current_dir) else {
            return "Biblioteca".into();
        };
        let Ok(rel) = cur.strip_prefix(root) else {
            return "Biblioteca".into();
        };
        let parts: Vec<String> = rel
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        if parts.is_empty() {
            "Biblioteca".into()
        } else {
            parts.join(" / ")
        }
    }

    /// Entra en una subcarpeta de la biblioteca.
    pub fn enter_folder(&mut self, dir: &Path) {
        let Some(root) = &self.library else { return };
        if dir.starts_with(root) && dir.is_dir() {
            self.current_dir = if dir == root { None } else { Some(dir.to_path_buf()) };
            self.list_scroll = 0.0;
            self.fling = None;
            self.confirm = None;
            self.popover = None;
            self.refresh_library();
            self.invalidate_frame();
        }
    }

    /// Sube un nivel hacia la raíz de la biblioteca. Devuelve `true` si subió.
    pub fn leave_folder(&mut self) -> bool {
        if !self.is_in_subfolder() {
            return false;
        }
        let Some(root) = self.library.clone() else { return false };
        let parent = self
            .current_dir
            .as_ref()
            .and_then(|d| d.parent())
            .filter(|p| p.starts_with(&root))
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.clone());
        self.current_dir = if parent == root { None } else { Some(parent) };
        self.list_scroll = 0.0;
        self.fling = None;
        self.confirm = None;
        self.popover = None;
        self.refresh_library();
        self.invalidate_frame();
        true
    }

    pub fn is_creating_folder(&self) -> bool {
        self.folder_input_open
    }

    /// Hay un PDF esperando que se le dé su contraseña.
    pub fn is_asking_password(&self) -> bool {
        self.pending_password_path.is_some()
    }

    /// Cancela la espera de contraseña sin reintentar abrir nada (p. ej. si la
    /// plataforma no pudo mostrar el cuadro nativo).
    pub fn cancel_password_input(&mut self) {
        self.pending_password_path = None;
    }

    /// Aplica el resultado del cuadro nativo de contraseña: si se canceló, deja de
    /// pedirla (el PDF no se abre); si se envió una, reintenta abrir con ella
    /// (puede volver a pedirla si la contraseña sigue sin servir).
    pub fn finish_password_input(&mut self, res: PasswordResult, notify: Box<dyn Fn() + Send + Sync>) -> bool {
        let Some(path) = self.pending_password_path.clone() else { return false };
        match res {
            PasswordResult::Cancel => {
                self.pending_password_path = None;
                true
            }
            PasswordResult::Submit(pw) => {
                self.open_with_password(&path, &pw, notify);
                true
            }
        }
    }

    pub fn cancel_folder_input(&mut self) {
        self.folder_input_open = false;
    }

    /// Crea una carpeta con nombre limpio dentro de la carpeta actual de la biblioteca.
    pub fn create_folder_named(&mut self, raw: &str) -> Result<PathBuf, String> {
        let dir = self.active_library_dir().ok_or_else(|| "Sin biblioteca disponible".to_string())?;
        let clean: String = raw
            .trim()
            .chars()
            .map(|c| match c {
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\n' | '\r' | '\t' => ' ',
                _ => c,
            })
            .collect::<String>()
            .trim()
            .trim_start_matches('.')
            .trim()
            .to_string();
        if clean.is_empty() || clean == "." || clean == ".." {
            return Err("Escribe un nombre válido para la carpeta".into());
        }
        let target = dir.join(&clean);
        if target.exists() {
            return Err(format!("Ya existe «{clean}» en esta carpeta"));
        }
        std::fs::create_dir_all(&target).map_err(|e| format!("No se pudo crear la carpeta: {e}"))?;
        self.refresh_library();
        self.invalidate_frame();
        self.message = Some(format!("Carpeta «{clean}» creada"));
        Ok(target)
    }

    /// Aplica el resultado del cuadro nativo de nueva carpeta.
    pub fn finish_folder_input(&mut self, res: FolderResult) -> bool {
        self.folder_input_open = false;
        match res {
            FolderResult::Cancel => false,
            FolderResult::Create(name) => {
                if let Err(e) = self.create_folder_named(&name) {
                    self.message = Some(e);
                }
                true
            }
        }
    }

    /// Lista todas las carpetas destino posibles en la biblioteca (raíz + subcarpetas).
    fn all_library_folders(&self) -> Vec<(String, PathBuf)> {
        let Some(root) = self.library.clone() else { return Vec::new() };
        let mut out = vec![("Biblioteca (inicio)".to_string(), root.clone())];
        fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>, depth: usize) {
            if depth > 6 {
                return;
            }
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            let mut subdirs: Vec<PathBuf> = rd
                .filter_map(|e| e.ok())
                .filter_map(|e| {
                    let p = e.path();
                    let name = p.file_name()?.to_string_lossy();
                    if name.starts_with('.') || !e.metadata().ok()?.is_dir() {
                        return None;
                    }
                    Some(p)
                })
                .collect();
            subdirs.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
            for sub in subdirs {
                if let Ok(rel) = sub.strip_prefix(root) {
                    let label = rel
                        .components()
                        .filter_map(|c| match c {
                            std::path::Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join(" / ");
                    if !label.is_empty() {
                        out.push((label, sub.clone()));
                    }
                }
                walk(root, &sub, out, depth + 1);
            }
        }
        walk(&root, &root, &mut out, 0);
        out
    }

    /// Abre el selector de carpeta destino para mover `pdf`.
    fn open_move_picker(&mut self, pdf: PathBuf) {
        let cur_parent = pdf.parent().map(Path::to_path_buf);
        let targets: Vec<(String, PathBuf)> = self
            .all_library_folders()
            .into_iter()
            .filter(|(_, p)| cur_parent.as_ref() != Some(p))
            .collect();
        if targets.is_empty() {
            self.message = Some("Crea primero una carpeta con «+ Carpeta»".into());
            return;
        }
        self.confirm = None;
        self.popover = Some(Popover::MovePdf { path: pdf, targets });
    }

    /// Mueve un PDF de la biblioteca a otra carpeta `dest_dir`, evitando colisiones
    /// de nombre y conservando su última página guardada.
    pub fn move_pdf_to(&mut self, src: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
        let root = self.library.clone().ok_or_else(|| "Sin biblioteca".to_string())?;
        if !src.starts_with(&root) || !dest_dir.starts_with(&root) || !dest_dir.is_dir() {
            return Err("Carpeta de destino no válida".into());
        }
        let file_name = src
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .ok_or_else(|| "Nombre de fichero no válido".to_string())?;
        let mut dest = dest_dir.join(&file_name);
        if dest == src {
            return Ok(dest);
        }
        if dest.exists() {
            let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "documento".into());
            let ext = src.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "pdf".into());
            for k in 2..=999 {
                let cand = dest_dir.join(format!("{stem} ({k}).{ext}"));
                if !cand.exists() {
                    dest = cand;
                    break;
                }
            }
        }
        let old_key = self.doc_key_for(src);
        std::fs::rename(src, &dest).map_err(|e| format!("No se pudo mover el PDF: {e}"))?;
        if let (Some(ok), Some(nk)) = (old_key, self.doc_key_for(&dest)) {
            if let Some(p) = self.saved_pages.remove(&ok) {
                self.saved_pages.insert(nk, p);
                prefs::save_pages(&root, &self.saved_pages);
            }
        }
        let dest_label = if dest_dir == root {
            "Biblioteca".to_string()
        } else {
            dest_dir
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "carpeta".into())
        };
        self.refresh_library();
        self.invalidate_frame();
        self.message = Some(format!("Movido a «{dest_label}»"));
        Ok(dest)
    }

    fn count_folder_items(&mut self, dir: &Path) -> usize {
        // Mientras la propia carpeta no cambie de fecha (nada se añadió/quitó), no hace
        // falta releer su contenido entero cada vez que se repinta la biblioteca.
        let seen = std::fs::symlink_metadata(dir).ok().and_then(|m| m.modified().ok());
        if let (Some(seen), Some((cached_seen, count))) = (seen, self.folder_count_cache.get(dir)) {
            if seen == *cached_seen {
                return *count;
            }
        }
        let count = std::fs::read_dir(dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .filter(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        if name.starts_with('.') {
                            return false;
                        }
                        match e.metadata() {
                            Ok(md) => {
                                md.is_dir()
                                    || name.to_lowercase().ends_with(".pdf")
                                    || name.to_lowercase().ends_with(".epub")
                            }
                            Err(_) => false,
                        }
                    })
                    .count()
            })
            .unwrap_or(0);
        if let Some(seen) = seen {
            self.folder_count_cache.insert(dir.to_path_buf(), (seen, count));
        }
        count
    }

    fn schedule_autosave(&mut self) {
        self.autosave_at = Some(Instant::now() + Duration::from_secs(2));
    }

    fn schedule_state_save(&mut self) {
        self.state_save_at = Some(Instant::now() + Duration::from_millis(1500));
    }

    /// Vuelve a leer la carpeta activa de la biblioteca (carpetas primero A-Z,
    /// luego PDFs más recientes primero).
    pub fn refresh_library(&mut self) {
        if let Some(q) = self.library_search_query.clone() {
            self.entries = self.search_library(&q);
            self.confirm = None;
            return;
        }
        let Some(dir) = self.active_library_dir() else { return };
        if self.current_dir.as_ref().is_some_and(|d| !d.is_dir()) {
            self.current_dir = None;
        }
        let mut folders: Vec<Entry> = Vec::new();
        let mut pdfs: Vec<Entry> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let path = e.path();
                let Some(file) = path.file_name().map(|s| s.to_string_lossy().into_owned()) else {
                    continue;
                };
                if file.starts_with('.') {
                    continue;
                }
                // `symlink_metadata` (lstat) nunca sigue el enlace: es local y rápida
                // incluso para archivos cuyo destino vive en almacenamiento compartido
                // (FUSE), a diferencia de `metadata()` (stat), que si el archivo es un
                // enlace simbólico tiene que resolver y consultar la ruta real.
                let Ok(link_md) = std::fs::symlink_metadata(&path) else { continue };
                if link_md.is_dir() {
                    let item_count = self.count_folder_items(&path);
                    folders.push(Entry {
                        path,
                        name: file,
                        is_dir: true,
                        item_count,
                        size: 0,
                        modified: link_md.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    });
                    continue;
                }
                if !(file.to_lowercase().ends_with(".pdf") || file.to_lowercase().ends_with(".epub")) {
                    continue;
                }
                let name = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| file.clone());
                let (size, modified) = if link_md.is_symlink() {
                    let link_seen = link_md.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    match self.link_meta_cache.get(&path) {
                        Some((seen, size, modified)) if *seen == link_seen => (*size, *modified),
                        _ => {
                            // Primera vez que se ve esta carpeta (o el enlace cambió):
                            // un único viaje al almacenamiento compartido, y se recuerda.
                            let Ok(real_md) = std::fs::metadata(&path) else { continue };
                            let size = real_md.len();
                            let modified = real_md.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                            self.link_meta_cache.insert(path.clone(), (link_seen, size, modified));
                            (size, modified)
                        }
                    }
                } else {
                    let Ok(md) = std::fs::metadata(&path) else { continue };
                    (md.len(), md.modified().unwrap_or(SystemTime::UNIX_EPOCH))
                };
                pdfs.push(Entry {
                    path,
                    name,
                    is_dir: false,
                    item_count: 0,
                    size,
                    modified,
                });
            }
        }
        folders.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        pdfs.sort_by(|a, b| {
            let fa = self.is_favorite(&a.path);
            let fb = self.is_favorite(&b.path);
            fb.cmp(&fa).then_with(|| b.modified.cmp(&a.modified)).then_with(|| a.name.cmp(&b.name))
        });
        folders.extend(pdfs);
        self.entries = folders;
        self.confirm = None;
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn set_importing(&mut self, busy: bool) {
        self.importing = busy;
        if !busy {
            self.import_progress = None;
        }
    }

    /// Actualiza el progreso del import de carpeta en curso. Devuelve `true` si cambió
    /// (para que el llamador sepa si hace falta repintar).
    pub fn set_import_progress(&mut self, progress: Option<(u32, u32)>) -> bool {
        if self.import_progress != progress {
            self.import_progress = progress;
            true
        } else {
            false
        }
    }

    pub fn open(&mut self, path: &Path, notify: Box<dyn Fn() + Send + Sync>) {
        self.open_with_password(path, "", notify);
    }

    /// Igual que `open`, pero probando la contraseña dada (vacía = sin contraseña).
    /// Si el PDF está protegido y la contraseña no sirve (o no se dio ninguna),
    /// se guarda en `pending_password_path` para que la plataforma pida una con
    /// `is_asking_password()`/`finish_password_input()`, sin mostrarlo como error.
    pub fn open_with_password(&mut self, path: &Path, password: &str, notify: Box<dyn Fn() + Send + Sync>) {
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("epub")) {
            self.open_epub(path);
            return;
        }
        let opened = visor_core::motor::sync::guard(|| Viewer::open_with_password(path, password.as_bytes(), notify))
            .unwrap_or_else(|| Err(visor_core::motor::Error::invalid("fallo interno")));
        match opened {
            Ok(v) => {
                self.pending_password_path = None;
                if let Some(e) = self.save() {
                    self.message = Some(e);
                }
                let page_count = v.page_count();
                self.viewer = Some(v);
                self.doc_path = Some(path.to_path_buf());
                self.stroke = None;
                self.live = LiveStrokeState::default();
                self.search_query = None;
                self.search_input_open = false;
                self.search_bar_rect = None;
                self.search_hits.clear();
                self.pending_text = None;
                self.text_drag = None;
                self.text_tap = None;
                self.eraser_pos = None;
                self.message = None;
                self.fitted = false;
                self.zoomed = false;
                self.fling = None;
                self.popover = None;
                self.drag_control = None;
                self.palette_drag = None;
                self.sidebar_open = false;
                self.sidebar_scroll = 0.0;
                self.sidebar_fling = None;
                self.sidebar_drag = None;
                self.sidebar_last_page = None;
                self.confirm_delete_page = None;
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
            Err(visor_core::motor::Error::Password) => {
                self.pending_password_path = Some(path.to_path_buf());
                if !password.is_empty() {
                    // Ya se había intentado una contraseña y no sirvió.
                    self.message = Some(visor_core::i18n::pick(
                        "Wrong password, try again",
                        "Contraseña incorrecta, inténtalo de nuevo",
                        "Falsches Passwort, versuch's noch mal",
                        "Mot de passe incorrect, réessaie",
                        "Senha incorreta, tente de novo",
                        "Password sbagliata, riprova",
                    ).to_string());
                }
            }
            Err(e) => self.message = Some(format!("No se pudo abrir el PDF: {e}")),
        }
    }

    /// Abre un EPUB: lo descomprime, extrae los capítulos como texto plano
    /// (sin CSS ni imágenes todavía) y cierra el visor de PDF si había uno.
    fn open_epub(&mut self, path: &Path) {
        match crate::epub::EpubBook::load(path) {
            Ok(book) => {
                if let Some(e) = self.save() {
                    self.message = Some(e);
                }
                self.viewer = None;
                self.epub = Some(EpubReaderState {
                    title: book.title,
                    chapters: book.chapters,
                    toc: book.toc,
                    chapter: 0,
                    scroll: 0.0,
                    max_scroll: 0.0,
                    wrap_cache: None,
                });
                self.doc_path = Some(path.to_path_buf());
                self.message = None;
                self.fling = None;
                self.popover = None;
                self.sidebar_open = false;
                self.gestures.cancel();
                if self.library.as_ref().is_some_and(|d| path.starts_with(d)) {
                    if let Ok(f) = std::fs::File::options().append(true).open(path) {
                        let _ = f.set_modified(SystemTime::now());
                    }
                }
            }
            Err(e) => self.message = Some(format!("No se pudo abrir el EPUB: {e}")),
        }
    }

    fn epub_prev_chapter(&mut self) {
        if let Some(epub) = self.epub.as_mut() {
            if epub.chapter > 0 {
                epub.chapter -= 1;
                epub.scroll = 0.0;
                epub.wrap_cache = None;
                self.invalidate_frame();
            }
        }
    }

    fn epub_next_chapter(&mut self) {
        if let Some(epub) = self.epub.as_mut() {
            if epub.chapter + 1 < epub.chapters.len() {
                epub.chapter += 1;
                epub.scroll = 0.0;
                epub.wrap_cache = None;
                self.invalidate_frame();
            }
        }
    }

    /// Salta directo a `chapter` (desde el sumario).
    fn epub_goto_chapter(&mut self, chapter: usize) {
        if let Some(epub) = self.epub.as_mut() {
            if chapter < epub.chapters.len() && chapter != epub.chapter {
                epub.chapter = chapter;
                epub.scroll = 0.0;
                epub.wrap_cache = None;
                self.invalidate_frame();
            }
        }
        self.popover = None;
    }

    /// Reparte las palabras de `runs` en renglones que no superen `max_w`, devolviendo
    /// para cada renglón la lista de palabras ya ubicadas (x relativa, texto, negrita, atenuada).
    fn wrap_runs(
        t: &mut Text,
        bold: &mut Text,
        runs: &[crate::epub::Run],
        max_w: f32,
        size: f32,
        prefix: Option<&str>,
        quote: bool,
    ) -> Vec<Vec<EpubWord>> {
        let mut lines: Vec<Vec<EpubWord>> = Vec::new();
        let mut cur: Vec<EpubWord> = Vec::new();
        let mut x = 0.0f32;
        let space_w = t.width(" ", size).max(1.0);

        let push_word = |word: &str, is_bold: bool, muted: bool, cur: &mut Vec<EpubWord>, x: &mut f32, lines: &mut Vec<Vec<EpubWord>>| {
            if word.is_empty() {
                return;
            }
            let w = if is_bold { bold.width(word, size) } else { t.width(word, size) };
            if *x > 0.0 && *x + space_w + w > max_w {
                lines.push(std::mem::take(cur));
                *x = 0.0;
            }
            if *x > 0.0 {
                *x += space_w;
            }
            cur.push((*x, word.to_string(), is_bold, muted));
            *x += w;
        };
        if let Some(p) = prefix {
            push_word(p, false, quote, &mut cur, &mut x, &mut lines);
        }
        for run in runs {
            for word in run.text.split_whitespace() {
                push_word(word, run.bold, quote || run.italic, &mut cur, &mut x, &mut lines);
            }
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
        if lines.is_empty() {
            lines.push(Vec::new());
        }
        lines
    }

    /// Convierte los bloques del capítulo actual en renglones e imágenes ya
    /// maquetados (tamaño de letra por título, sangría en listas/citas,
    /// viñeta en los puntos de lista, imágenes decodificadas y escaladas al
    /// ancho de lectura).
    fn build_epub_layout(&mut self, chapter_idx: usize, text_w: f32, s: f32) -> (Vec<EpubRenderItem>, f32) {
        let blocks = match self.epub.as_ref() {
            Some(e) => e.chapters.get(chapter_idx).cloned().unwrap_or_default(),
            None => return (Vec::new(), 0.0),
        };
        let base_sz = 16.5 * s;
        let mut items = Vec::new();
        let mut y = 16.0 * s;
        let (Some(t), Some(bold)) = (self.text.as_mut(), self.bold.as_mut()) else { return (items, y) };
        for block in &blocks {
            use crate::epub::Block;
            match block {
                Block::Image(data) => {
                    if let Ok(img) = visor_core::motor::annot::decode_image(data) {
                        if img.width > 0 && img.height > 0 {
                            let scale = (text_w / img.width as f32).min(1.0);
                            let draw_w = img.width as f32 * scale;
                            let draw_h = img.height as f32 * scale;
                            items.push(EpubRenderItem::Image { w: img.width, h: img.height, rgba: img.rgba, draw_w, draw_h });
                            y += draw_h + 18.0 * s;
                        }
                    }
                    continue;
                }
                _ => {}
            }
            let (runs, size, indent, prefix, quote): (&[crate::epub::Run], f32, f32, Option<&str>, bool) = match block {
                Block::Heading(lv, runs) => {
                    let sz = match lv {
                        1 => base_sz * 1.55,
                        2 => base_sz * 1.35,
                        3 => base_sz * 1.2,
                        _ => base_sz * 1.08,
                    };
                    (runs, sz, 0.0, None, false)
                }
                Block::Paragraph(runs) => (runs, base_sz, 0.0, None, false),
                Block::ListItem(runs) => (runs, base_sz, 22.0 * s, Some("•"), false),
                Block::Blockquote(runs) => (runs, base_sz, 22.0 * s, None, true),
                Block::Image(_) => unreachable!(),
            };
            let lines = Self::wrap_runs(t, bold, runs, (text_w - indent).max(20.0), size, prefix, quote);
            let line_h = size * 1.5;
            for words in lines {
                items.push(EpubRenderItem::Line { words, size, x0: indent });
                y += line_h;
            }
            y += base_sz * 0.55;
        }
        (items, y)
    }

    /// Pinta el capítulo actual con formato real (títulos, negrita, cursiva
    /// atenuada, listas, citas e imágenes), con desplazamiento vertical
    /// continuo (sin paginación todavía).
    fn paint_epub(&mut self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        let s = self.scale as f32;
        let mut cv = Canvas { px: buf, w, h };
        cv.fill(0, bar as i32, w as i32, h as i32, CANVAS_BG());
        let pad_x = (28.0 * s).min(w as f32 * 0.12);
        let text_w = (w as f32 - pad_x * 2.0).max(40.0);

        let chapter_idx = match self.epub.as_ref() {
            Some(e) => e.chapter,
            None => return,
        };
        let cache_ok = self
            .epub
            .as_ref()
            .and_then(|e| e.wrap_cache.as_ref())
            .is_some_and(|c| c.0 == chapter_idx && (c.1 - text_w).abs() < 0.5);
        if !cache_ok {
            let (items, content_h) = self.build_epub_layout(chapter_idx, text_w, s);
            if let Some(e) = self.epub.as_mut() {
                let view_h = (h - bar) as f32;
                e.max_scroll = (content_h - view_h).max(0.0) as f64;
                e.scroll = e.scroll.clamp(0.0, e.max_scroll);
                e.wrap_cache = Some((chapter_idx, text_w, items));
            }
        }

        let scroll = self.epub.as_ref().map(|e| e.scroll).unwrap_or(0.0) as f32;
        let (Some(t), Some(bold)) = (self.text.as_mut(), self.bold.as_mut()) else { return };
        let Some(items) = self.epub.as_ref().and_then(|e| e.wrap_cache.as_ref()).map(|c| &c.2) else { return };
        let top = bar as f32 + 16.0 * s - scroll;
        let mut y = top;
        for item in items {
            match item {
                EpubRenderItem::Line { words, size, x0 } => {
                    let line_h = size * 1.5;
                    let draw_y = y + line_h;
                    if draw_y >= bar as f32 - line_h && draw_y <= h as f32 + line_h {
                        for (wx, text, is_bold, muted) in words {
                            let color = if *muted { TEXT_SECONDARY() } else { TEXT_PRIMARY() };
                            if *is_bold {
                                bold.draw(&mut cv, pad_x + x0 + wx, draw_y, text, *size, color);
                            } else {
                                t.draw(&mut cv, pad_x + x0 + wx, draw_y, text, *size, color);
                            }
                        }
                    }
                    y += line_h;
                }
                EpubRenderItem::Image { w: iw, h: ih, rgba, draw_w, draw_h } => {
                    if y + *draw_h >= bar as f32 && y <= h as f32 {
                        blit_rgba(&mut cv, pad_x + (text_w - draw_w) * 0.5, y, *draw_w, *draw_h, *iw, *ih, rgba);
                    }
                    y += draw_h + 18.0 * s;
                }
            }
        }
    }

    /// Aplica los resultados completados del hilo de autoguardado.
    fn apply_bg_done(&mut self, finished: Vec<SaveDone>) -> Option<String> {
        let mut last_err = None;
        for done in finished {
            if self.doc_path.as_ref() != Some(&done.path) {
                continue;
            }
            match done.result {
                Ok(backup) => {
                    if let Some(v) = self.viewer.as_mut() {
                        v.mark_saved_rev(done.rev, backup);
                    }
                    self.pending_original_sync = Some(done.path);
                }
                Err(e) => last_err = Some(e),
            }
        }
        last_err
    }

    /// Recoge resultados del guardado en segundo plano sin bloquear la UI.
    fn poll_bg_saver(&mut self) -> bool {
        let finished = self.bg_saver.poll();
        if finished.is_empty() {
            return false;
        }
        let err = self.apply_bg_done(finished);
        // Si el usuario deshizo o pintó mientras se escribía una revisión anterior,
        // volvemos a programar autoguardado para dejar el disco al día.
        if self.autosave_at.is_none()
            && !self.bg_saver.is_active()
            && self.viewer.as_ref().is_some_and(|v| v.is_dirty())
            && self
                .doc_path
                .as_ref()
                .is_some_and(|p| self.library.as_ref().is_some_and(|d| p.starts_with(d)))
        {
            self.schedule_autosave();
        }
        if let Some(e) = err {
            self.message = Some(e);
            return true;
        }
        false
    }

    /// Lanza el autoguardado en segundo plano sin bloquear el hilo de interfaz.
    fn autosave_background(&mut self) -> Option<String> {
        self.autosave_at = None;
        self.persist_prefs();
        self.persist_current_page();
        let _ = self.poll_bg_saver();
        let (Some(v), Some(p)) = (self.viewer.as_mut(), self.doc_path.as_ref()) else {
            return None;
        };
        if !v.is_dirty() || !self.library.as_ref().is_some_and(|d| p.starts_with(d)) {
            return None;
        }
        let (rev, data, backup_dir) = v.save_snapshot();
        let path = p.clone();
        if self.bg_saver.enqueue(SaveJob {
            path,
            rev,
            data,
            backup_dir,
        }) {
            return None;
        }
        // Respaldo síncrono solo si el sistema no dejara crear el hilo de fondo.
        v.save_to(p).err().map(|e| format!("No se pudo guardar: {e}"))
    }

    /// Guarda preferencias, página actual y lo pintado en el documento de forma síncrona
    /// (esperando antes a que termine cualquier autoguardado en segundo plano).
    pub fn save(&mut self) -> Option<String> {
        self.autosave_at = None;
        self.persist_prefs();
        self.persist_current_page();
        let finished = self.bg_saver.wait_idle();
        let _ = self.apply_bg_done(finished);
        let (Some(v), Some(p)) = (self.viewer.as_mut(), self.doc_path.as_ref()) else { return None };
        if !v.is_dirty() || !self.library.as_ref().is_some_and(|d| p.starts_with(d)) {
            return None;
        }
        match v.save_to(p) {
            Ok(()) => {
                self.pending_original_sync = Some(p.clone());
                None
            }
            Err(e) => Some(format!("No se pudo guardar: {e}")),
        }
    }

    pub fn take_original_sync(&mut self) -> Option<PathBuf> {
        self.pending_original_sync.take()
    }

    pub fn restore_original_sync(&mut self, path: PathBuf) {
        self.pending_original_sync = Some(path);
    }

    /// Cierra el documento (guardando lo pintado y la página actual) y vuelve a la biblioteca.
    pub fn close(&mut self) -> bool {
        if let Some(e) = self.save() {
            self.message = Some(e);
        }
        self.stroke = None;
        self.live = LiveStrokeState::default();
        self.search_query = None;
        self.search_input_open = false;
        self.search_bar_rect = None;
        self.search_hits.clear();
        self.clear_lasso_selection();
        self.pending_text = None;
        self.text_drag = None;
        self.text_tap = None;
        self.eraser_pos = None;
        self.popover = None;
        self.drag_control = None;
        self.palette_drag = None;
        self.palette_rect = None;
        self.palette_handle_rect = None;
        self.palette_buttons.clear();
        self.sidebar_open = false;
        self.sidebar_fling = None;
        self.sidebar_drag = None;
        self.confirm_delete_page = None;
        self.thumb_cache.clear();
        self.pending_page = None;
        self.last_saved_page = None;
        self.autosave_at = None;
        self.state_save_at = None;
        self.doc_path = None;
        let had_doc = self.viewer.take().is_some() || self.epub.take().is_some();
        if !had_doc {
            return false;
        }
        self.fling = None;
        self.gestures.cancel();
        self.refresh_library();
        true
    }

    pub fn set_message(&mut self, m: impl Into<String>) {
        self.message = Some(m.into());
        self.invalidate_frame();
    }

    pub fn has_document(&self) -> bool {
        self.viewer.is_some() || self.epub.is_some()
    }

    /// Hay un cuadro de texto nativo abierto pendiente de confirmación.
    pub fn is_editing_text(&self) -> bool {
        self.pending_text.is_some()
    }

    /// Cancela la edición de caja de texto pendiente.
    pub fn cancel_text_edit(&mut self) {
        self.pending_text = None;
    }

    /// Hay un cuadro nativo de búsqueda abierto esperando respuesta.
    pub fn is_searching_input(&self) -> bool {
        self.search_input_open
    }

    /// Cancela la espera del cuadro nativo de búsqueda.
    pub fn cancel_search_input(&mut self) {
        self.search_input_open = false;
    }

    /// Inicia una búsqueda de texto en el PDF (vacío = limpia la búsqueda).
    pub fn start_search(&mut self, query: &str) {
        let q = query.trim();
        if q.is_empty() {
            self.clear_search();
            return;
        }
        self.search_query = Some(q.to_string());
        if let Some(v) = self.viewer.as_mut() {
            v.search(q);
        }
        self.invalidate_frame();
    }

    /// Cierra la barra de búsqueda y quita el resaltado de coincidencias.
    pub fn clear_search(&mut self) {
        self.search_query = None;
        self.search_input_open = false;
        self.search_bar_rect = None;
        self.search_hits.clear();
        if let Some(v) = self.viewer.as_mut() {
            v.clear_search();
        }
        self.invalidate_frame();
    }

    /// Aplica el resultado devuelto por el cuadro nativo de búsqueda.
    pub fn finish_search_input(&mut self, res: SearchResult) -> bool {
        self.search_input_open = false;
        match res {
            SearchResult::Cancel => false,
            SearchResult::Clear => {
                self.clear_search();
                true
            }
            SearchResult::Query(q) => {
                self.start_search(&q);
                true
            }
        }
    }

    /// Hay un cuadro nativo de búsqueda de biblioteca abierto esperando respuesta.
    pub fn is_searching_library_input(&self) -> bool {
        self.library_search_input_open
    }

    /// Cancela la espera del cuadro nativo de búsqueda de biblioteca.
    pub fn cancel_library_search_input(&mut self) {
        self.library_search_input_open = false;
    }

    /// Consulta activa de búsqueda en la biblioteca, si hay una.
    pub fn library_search_query(&self) -> Option<&str> {
        self.library_search_query.as_deref()
    }

    /// Aplica el resultado devuelto por el cuadro nativo de búsqueda de biblioteca:
    /// filtra `entries` por nombre en TODAS las subcarpetas (no solo la actual).
    pub fn finish_library_search_input(&mut self, res: SearchResult) -> bool {
        self.library_search_input_open = false;
        match res {
            SearchResult::Cancel => false,
            SearchResult::Clear => {
                self.library_search_query = None;
                self.refresh_library();
                true
            }
            SearchResult::Query(q) => {
                let q = q.trim().to_string();
                self.library_search_query = if q.is_empty() { None } else { Some(q) };
                self.refresh_library();
                true
            }
        }
    }

    /// Quita el filtro de búsqueda de biblioteca y vuelve a la navegación normal.
    pub fn clear_library_search(&mut self) {
        self.library_search_query = None;
        self.refresh_library();
        self.invalidate_frame();
    }

    /// Recorre toda la biblioteca (recursivo, todas las subcarpetas) buscando PDF/EPUB
    /// cuyo nombre contenga `query` (sin distinguir mayúsculas/acentos simples).
    fn search_library(&self, query: &str) -> Vec<Entry> {
        let Some(root) = self.library.clone() else { return Vec::new() };
        let q = query.to_lowercase();
        let mut out = Vec::new();
        Self::walk_search(&root, &q, &mut out);
        out.sort_by(|a, b| {
            let fa = self.is_favorite(&a.path);
            let fb = self.is_favorite(&b.path);
            fb.cmp(&fa).then_with(|| b.modified.cmp(&a.modified)).then_with(|| a.name.cmp(&b.name))
        });
        out
    }

    fn walk_search(dir: &Path, query_lower: &str, out: &mut Vec<Entry>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let path = e.path();
            let Some(file) = path.file_name().map(|s| s.to_string_lossy().into_owned()) else { continue };
            if file.starts_with('.') {
                continue;
            }
            let Ok(link_md) = std::fs::symlink_metadata(&path) else { continue };
            if link_md.is_dir() {
                Self::walk_search(&path, query_lower, out);
                continue;
            }
            let lower = file.to_lowercase();
            if !(lower.ends_with(".pdf") || lower.ends_with(".epub")) {
                continue;
            }
            if !lower.contains(query_lower) {
                continue;
            }
            let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| file.clone());
            let (size, modified) = if link_md.is_symlink() {
                std::fs::metadata(&path)
                    .map(|m| (m.len(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH)))
                    .unwrap_or((0, SystemTime::UNIX_EPOCH))
            } else {
                (link_md.len(), link_md.modified().unwrap_or(SystemTime::UNIX_EPOCH))
            };
            out.push(Entry { path, name, is_dir: false, item_count: 0, size, modified });
        }
    }

    /// Salta a la siguiente (`forward = true`) o anterior coincidencia de búsqueda.
    pub fn search_step(&mut self, forward: bool) {
        if let Some(v) = self.viewer.as_mut() {
            v.search_step(forward);
        }
        self.show_page_toast();
        self.persist_current_page();
        self.invalidate_frame();
    }

    /// Inicia una nueva caja de texto o abre para editar una existente bajo `(sx, sy_view)`.
    fn begin_text_at(&mut self, sx: f64, sy_view: f64) -> Option<Action> {
        let v = self.viewer.as_ref()?;
        if let Some((page, info)) = v.free_text_at(sx, sy_view) {
            let at = Pt::new(info.rect[0] as f32, info.rect[3] as f32);
            self.pending_text = Some(PendingText {
                page,
                at,
                existing: Some(info.id),
                view_pos: (sx, sy_view),
            });
            return Some(Action::EditText {
                initial: info.contents,
                allow_delete: true,
            });
        }
        let (page, pt) = v.page_point(sx, sy_view)?;
        self.pending_text = Some(PendingText {
            page,
            at: pt,
            existing: None,
            view_pos: (sx, sy_view),
        });
        Some(Action::EditText {
            initial: String::new(),
            allow_delete: false,
        })
    }

    /// Aplica el resultado del cuadro de texto nativo (crear, editar, borrar o cancelar).
    pub fn finish_text_edit(&mut self, res: TextResult) -> bool {
        let Some(p) = self.pending_text.take() else { return false };
        let Some(v) = self.viewer.as_mut() else { return false };
        match res {
            TextResult::Cancel => true,
            TextResult::Delete => {
                if let Some(id) = p.existing {
                    match v.delete_annot(p.page, id) {
                        Ok(()) => self.schedule_autosave(),
                        Err(e) => self.message = Some(format!("No se pudo borrar el texto: {e}")),
                    }
                }
                true
            }
            TextResult::Submit(txt) => {
                if txt.trim().is_empty() {
                    if let Some(id) = p.existing {
                        if let Err(e) = v.delete_annot(p.page, id) {
                            self.message = Some(format!("No se pudo borrar el texto: {e}"));
                        } else {
                            self.schedule_autosave();
                        }
                    }
                    return true;
                }
                let size = self.text_sizes[self.text_size_idx];
                let rgb = u32_to_rgb_f32(self.pen_palette[self.pen_color]);
                let r = match p.existing {
                    Some(id) => v.replace_free_text(p.page, id, p.at, &txt, size, rgb),
                    None => v.add_text_colored(p.page, p.at, &txt, size, rgb),
                };
                match r {
                    Ok(()) => self.schedule_autosave(),
                    Err(e) => self.message = Some(format!("No se pudo añadir el texto: {e}")),
                }
                true
            }
        }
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

    /// Pintura la pantalla completa mientras la app está bloqueada: solo el botón «Desbloquear».
    fn paint_lock_screen(&mut self, buf: &mut [u32], w: usize, h: usize) {
        let s = self.scale as f32;
        let mut cv = Canvas { px: buf, w, h };
        cv.fill(0, 0, w as i32, h as i32, CANVAS_BG());
        let (wf, hf) = (w as f32, h as f32);

        let icon_r = 34.0 * s;
        let icon_cy = hf * 0.42;
        fill_circle(&mut cv, wf * 0.5, icon_cy, icon_r, SURFACE_ALT(), 255);
        stroke_circle(&mut cv, wf * 0.5, icon_cy, icon_r, (1.4 * s).max(1.0), BORDER(), 255);
        icon_bookmark(&mut cv, wf * 0.5, icon_cy, s * 1.1, true, ACCENT);

        let Some(bold) = self.bold.as_mut() else { return };
        let title = visor_core::i18n::pick("App locked", "App bloqueada", "App gesperrt", "App verrouillée", "App bloqueado", "App bloccata");
        let sz = 18.0 * s;
        let tw = bold.width(title, sz);
        bold.draw(&mut cv, (wf - tw) * 0.5, icon_cy + icon_r + 40.0 * s, title, sz, TEXT_PRIMARY());

        let bw = (240.0 * s).min(wf - 48.0 * s);
        let bh = 48.0 * s;
        let bx = (wf - bw) * 0.5;
        let by = icon_cy + icon_r + 70.0 * s;
        fill_rrect(&mut cv, bx, by, bw, bh, bh * 0.5, ACCENT, 255);
        let lbl = visor_core::i18n::pick("Unlock", "Desbloquear", "Entsperren", "Déverrouiller", "Desbloquear", "Sblocca");
        let lsz = 15.5 * s;
        let lw = bold.width(lbl, lsz);
        bold.draw(&mut cv, bx + (bw - lw) * 0.5, by + bh * 0.5 + lsz * 0.36, lbl, lsz, 0xFFFFFF);
        self.buttons.push((Button::Unlock, [bx as f64, by as f64, (bx + bw) as f64, (by + bh) as f64]));
    }

    /// Pinta la pantalla entera en `buf` (w×h). Devuelve cuándo volver a pintar.
    ///
    /// Durante el dibujo en vivo con bolígrafo o subrayador (sin scroll, zoom ni
    /// cambios en el PDF), usa un camino rápido que evita recomponer los mosaicos
    /// y la interfaz entera, dejando en `last_dirty_rect()` la caja modificada.
    pub fn paint(&mut self, buf: &mut [u32], w: usize, h: usize) -> Option<Instant> {
        let bar = (self.bar_height() as usize).min(h);
        let (vw, vh) = (w, h - bar);
        self.width = w as f64;
        self.height = h as f64;

        if self.app_locked {
            self.buttons.clear();
            self.paint_lock_screen(buf, w, h);
            return None;
        }

        if self.try_paint_live_stroke(buf, w, h, bar) {
            return self.next_wake(None);
        }

        // Se limpia una sola vez por fotograma, ANTES de pintar nada: si se limpiara
        // dentro de `paint_bar` (como antes), borraba los botones que `paint_library`
        // ya había registrado (p. ej. el «+» flotante), dejándolos sin acción al tocar.
        self.buttons.clear();
        self.page_btn_rect = None;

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
            if matches!(self.stroke, Some((Ink::Highlighter, _))) {
                if !self.live.hl_base_valid || self.live.hl_base.len() != w * h {
                    self.live.hl_base.resize(w * h, 0);
                    self.live.hl_base[bar * w..h * w].copy_from_slice(&buf[bar * w..h * w]);
                    self.live.hl_base_valid = true;
                }
            } else if !self.live.hl_base.is_empty() {
                self.live.hl_base = Vec::new();
                self.live.hl_base_valid = false;
            }
            self.paint_stroke(buf, w, h, bar);
            self.paint_eraser_cursor(buf, w, h);
            self.paint_text_overlay(buf, w, h, bar);
            self.paint_lasso_overlay(buf, w, h, bar);
            if self.sidebar_open {
                self.paint_sidebar(buf, w, h, bar);
            } else {
                self.sidebar_thumbs.clear();
                self.sidebar_close_rect = None;
                self.sidebar_add_blank_rect = None;
                self.sidebar_dup_rect = None;
                self.sidebar_move_up_rect = None;
                self.sidebar_move_down_rect = None;
                self.sidebar_rotate_rect = None;
                self.sidebar_delete_rect = None;
                self.sidebar_width = 0.0;
                if let Some(v) = self.viewer.as_mut() {
                    v.want_thumbnails(1, 0);
                }
            }
        } else if self.epub.is_some() {
            self.paint_epub(buf, w, h, bar);
        } else if self.library.is_some() {
            self.paint_library(buf, w, h, bar);
        } else {
            buf[bar * w..h * w].fill(CANVAS_BG());
            self.paint_welcome(buf, w, h);
        }
        self.paint_bar(buf, w, h, bar);
        if self.viewer.is_some() {
            self.paint_palette(buf, w, h, bar);
            self.paint_search_bar(buf, w, h, bar);
            self.paint_page_toast(buf, w, h, bar);
        } else {
            self.palette_rect = None;
            self.palette_handle_rect = None;
            self.palette_buttons.clear();
            self.search_bar_rect = None;
            self.search_hits.clear();
            self.lasso_menu_rect = None;
            self.lasso_menu_hits.clear();
        }
        self.paint_popover(buf, w, h, bar);
        self.paint_message(buf, w, h);

        self.live.w = w;
        self.live.h = h;
        self.live.dirty_only = false;
        self.live.last_dirty = None;
        if let Some((tool, pts)) = &self.stroke {
            let (width, _) = self.stroke_style(*tool);
            self.live.drawn_pts = pts.len();
            self.live.prev_hl_rect = if *tool == Ink::Highlighter {
                stroke_bounds(pts, bar, width, w, h)
            } else {
                None
            };
        } else {
            self.live.drawn_pts = 0;
            self.live.prev_hl_rect = None;
        }

        self.next_wake(wake)
    }

    /// Camino rápido de pintado durante el trazo activo con el lápiz:
    /// - `Ink::Pen`: rasteriza solo los segmentos nuevos desde el fotograma anterior ($O(1)$).
    /// - `Ink::Highlighter`: restaura solo la franja del trazo desde `hl_base` y vuelve a multiplicar.
    /// Devuelve `true` si se pudo aplicar sin repintar el PDF ni las barras.
    fn try_paint_live_stroke(&mut self, buf: &mut [u32], w: usize, h: usize, bar: usize) -> bool {
        if !self.live.dirty_only
            || self.live.w != w
            || self.live.h != h
            || self.live.drawn_pts == 0
            || self.fling.is_some()
            || self.sidebar_fling.is_some()
            || self.sidebar_open
            || self.popover.is_some()
            || self.message.is_some()
            || self.page_toast_until > self.now()
            || self.viewer.is_none()
        {
            return false;
        }
        let Some((tool, pts)) = &self.stroke else { return false };
        let tool = *tool;
        if pts.is_empty() {
            return false;
        }
        let (width, _) = self.stroke_style(tool);
        match tool {
            Ink::Pen => {
                if pts.len() < self.live.drawn_pts {
                    return false;
                }
                let start = self.live.drawn_pts.saturating_sub(1);
                let tail = &pts[start..];
                let color = self.pen_palette[self.pen_color];
                let sp: Vec<(f32, f32)> = tail
                    .iter()
                    .map(|&(x, y)| (x as f32, (y + bar as f64) as f32))
                    .collect();
                let mut cv = Canvas { px: buf, w, h };
                draw_stroke_clipped(&mut cv, &sp, width as f32, color, bar as i32);
                self.live.drawn_pts = pts.len();
                self.live.dirty_only = false;
                let mut dirty = stroke_bounds(tail, bar, width, w, h);
                if let (Some(dr), Some(pr)) = (dirty, self.palette_rect) {
                    let pi = rect_f64_to_i32(pr, w, h);
                    if rects_overlap(dr, pi) {
                        self.paint_palette(buf, w, h, bar);
                        dirty = union_rect(Some(dr), Some(pi));
                    }
                }
                if let (Some(dr), Some(sr)) = (dirty, self.search_bar_rect) {
                    let si = rect_f64_to_i32(sr, w, h);
                    if rects_overlap(dr, si) {
                        self.paint_search_bar(buf, w, h, bar);
                        dirty = union_rect(Some(dr), Some(si));
                    }
                }
                self.live.last_dirty = dirty;
                true
            }
            Ink::Highlighter => {
                if !self.live.hl_base_valid || self.live.hl_base.len() != w * h {
                    return false;
                }
                let new_rect = stroke_bounds(pts, bar, width, w, h);
                let restore = union_rect(self.live.prev_hl_rect, new_rect);
                if let Some([x0, y0, x1, y1]) = restore {
                    for y in y0 as usize..y1 as usize {
                        let row = y * w;
                        buf[row + x0 as usize..row + x1 as usize]
                            .copy_from_slice(&self.live.hl_base[row + x0 as usize..row + x1 as usize]);
                    }
                }
                let color = self.hl_palette[self.hl_color];
                let sp: Vec<(f32, f32)> = pts
                    .iter()
                    .map(|&(x, y)| (x as f32, (y + bar as f64) as f32))
                    .collect();
                let mut cv = Canvas { px: buf, w, h };
                draw_stroke_multiply(&mut cv, &sp, width as f32, color, bar as i32);
                self.live.drawn_pts = pts.len();
                self.live.prev_hl_rect = new_rect;
                self.live.dirty_only = false;
                let mut dirty = restore;
                if let (Some(dr), Some(pr)) = (dirty, self.palette_rect) {
                    let pi = rect_f64_to_i32(pr, w, h);
                    if rects_overlap(dr, pi) {
                        self.paint_palette(buf, w, h, bar);
                        dirty = union_rect(Some(dr), Some(pi));
                    }
                }
                if let (Some(dr), Some(sr)) = (dirty, self.search_bar_rect) {
                    let si = rect_f64_to_i32(sr, w, h);
                    if rects_overlap(dr, si) {
                        self.paint_search_bar(buf, w, h, bar);
                        dirty = union_rect(Some(dr), Some(si));
                    }
                }
                self.live.last_dirty = dirty;
                true
            }
            _ => false,
        }
    }

    fn next_wake(&self, mut wake: Option<Instant>) -> Option<Instant> {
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
        if self.bg_saver.is_active() {
            let soon = Instant::now() + Duration::from_millis(120);
            wake = Some(wake.map_or(soon, |w: Instant| w.min(soon)));
        }
        if self
            .viewer
            .as_ref()
            .and_then(|v| v.search_status())
            .is_some_and(|(_, _, done, _, _)| !done)
        {
            let soon = Instant::now() + Duration::from_millis(100);
            wake = Some(wake.map_or(soon, |w: Instant| w.min(soon)));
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
            Ink::Cover => (0.0, u32_to_rgb_f32(self.cover_palette[self.cover_color])),
            _ => (
                self.pen_widths[self.pen_width_idx] * self.scale,
                u32_to_rgb_f32(self.pen_palette[self.pen_color]),
            ),
        }
    }

    fn eraser_radius_px(&self) -> f64 {
        self.eraser_widths[self.eraser_width_idx] * 0.5 * self.scale
    }

    /// Endereza un subrayado al soltar el lápiz (estilo GoodNotes) **solo** cuando
    /// el gesto parece realmente una línea recta (por ejemplo, al subrayar una
    /// frase): si el usuario rodeó algo, hizo una curva marcada o subrayó varias
    /// líneas seguidas en zigzag, se conserva libre tal cual lo dibujó.
    fn straighten_stroke(&self, pts: &[(f64, f64)]) -> Vec<(f64, f64)> {
        if pts.len() < 2 {
            return pts.to_vec();
        }
        let (x0, y0) = pts[0];
        let (x1, y1) = *pts.last().unwrap();
        let dx = x1 - x0;
        let dy = y1 - y0;
        let chord = dx.hypot(dy);
        if chord < 20.0 * self.scale {
            return pts.to_vec();
        }
        // Longitud total recorrida y centros ponderados por longitud de segmento.
        let mut path_len = 0.0;
        let mut sum_wx = 0.0;
        let mut sum_wy = 0.0;
        for w in pts.windows(2) {
            let seg = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
            path_len += seg;
            sum_wx += seg * (w[0].0 + w[1].0) * 0.5;
            sum_wy += seg * (w[0].1 + w[1].1) * 0.5;
        }
        if path_len <= 1e-6 || path_len > chord * 1.22 {
            return pts.to_vec();
        }
        // Desviación perpendicular máxima respecto a la recta inicio → fin.
        let max_dev = pts
            .iter()
            .map(|&(px, py)| ((px - x0) * dy - (py - y0) * dx).abs() / chord)
            .fold(0.0f64, f64::max);
        let limit = (chord * 0.14).clamp(14.0 * self.scale, 32.0 * self.scale);
        if max_dev > limit {
            return pts.to_vec();
        }
        // tan(9°) ≈ 0.1584: nivela a horizontal o vertical perfecta centrada en el trazo.
        const SNAP_SLOPE: f64 = 0.16;
        if dy.abs() <= dx.abs() * SNAP_SLOPE {
            let mean_y = sum_wy / path_len;
            vec![(x0, mean_y), (x1, mean_y)]
        } else if dx.abs() <= dy.abs() * SNAP_SLOPE {
            let mean_x = sum_wx / path_len;
            vec![(mean_x, y0), (mean_x, y1)]
        } else {
            vec![(x0, y0), (x1, y1)]
        }
    }

    /// El trazo que se está pintando en directo con el lápiz (libre mientras se
    /// dibuja; el subrayador se endereza al soltar si trazó una línea recta).
    fn paint_stroke(&self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        let Some((tool, pts)) = &self.stroke else { return };
        if *tool == Ink::Eraser || pts.is_empty() {
            return;
        }
        if *tool == Ink::Cover {
            let a = pts[0];
            let b = *pts.last().unwrap_or(&a);
            let x0 = a.0.min(b.0) as f32;
            let y0 = (a.1.min(b.1) + bar as f64) as f32;
            let rw = (a.0 - b.0).abs() as f32;
            let rh = (a.1 - b.1).abs() as f32;
            let s = self.scale as f32;
            let col = self.cover_palette[self.cover_color];
            let mut cv = Canvas { px: buf, w, h };
            if rw >= 1.0 && rh >= 1.0 {
                let cy0 = y0.max(bar as f32);
                let ch = (y0 + rh - cy0).max(0.0);
                if ch > 0.0 {
                    fill_rrect(&mut cv, x0, cy0, rw, ch, 1.5 * s, col, 235);
                    stroke_rrect(&mut cv, x0, cy0, rw, ch, 1.5 * s, (1.6 * s).max(1.2), ACCENT, 230);
                }
            }
            return;
        }
        if *tool == Ink::Shape {
            let a = pts[0];
            let b = *pts.last().unwrap_or(&a);
            let (ax, ay) = (a.0 as f32, (a.1 + bar as f64) as f32);
            let (bx, by) = (b.0 as f32, (b.1 + bar as f64) as f32);
            if (ax - bx).abs() < 1.0 && (ay - by).abs() < 1.0 {
                return;
            }
            let (width, _) = self.stroke_style(Ink::Shape);
            let col = self.pen_palette[self.pen_color];
            let t = (width as f32).max(1.2);
            let mut cv = Canvas { px: buf, w, h };
            match self.shape_kind {
                visor_core::motor::annot::Shape::Rect => {
                    let (x0, x1) = (ax.min(bx), ax.max(bx));
                    let (y0, y1) = (ay.min(by), ay.max(by));
                    stroke_rrect(&mut cv, x0, y0, x1 - x0, y1 - y0, 1.5, t, col, 235);
                }
                visor_core::motor::annot::Shape::Ellipse => {
                    let (cx, cy) = ((ax + bx) * 0.5, (ay + by) * 0.5);
                    let (rx, ry) = ((bx - ax).abs() * 0.5, (by - ay).abs() * 0.5);
                    let segs = 48usize;
                    for i in 0..segs {
                        let a0 = (i as f32 / segs as f32) * std::f32::consts::TAU;
                        let a1 = ((i + 1) as f32 / segs as f32) * std::f32::consts::TAU;
                        draw_line(&mut cv, cx + rx * a0.cos(), cy + ry * a0.sin(), cx + rx * a1.cos(), cy + ry * a1.sin(), t, col, 235);
                    }
                }
                visor_core::motor::annot::Shape::Line => {
                    draw_line(&mut cv, ax, ay, bx, by, t, col, 235);
                }
                visor_core::motor::annot::Shape::Arrow => {
                    draw_line(&mut cv, ax, ay, bx, by, t, col, 235);
                    let [w1, w2] = visor_core::motor::annot::arrow_head((ax as f64, ay as f64), (bx as f64, by as f64), width);
                    draw_line(&mut cv, w1.0 as f32, w1.1 as f32, bx, by, t, col, 235);
                    draw_line(&mut cv, w2.0 as f32, w2.1 as f32, bx, by, t, col, 235);
                }
            }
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
            draw_stroke_clipped(&mut cv, &sp, width as f32, color, bar as i32);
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

    /// Guía visual al insertar/editar o arrastrar una caja de texto.
    fn paint_text_overlay(&self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        let s = self.scale as f32;
        let mut cv = Canvas { px: buf, w, h };
        if let Some(td) = self.text_drag.as_ref().filter(|d| d.moved) {
            if let Some(v) = self.viewer.as_ref() {
                if let Some((bx0, by0, bx1, by1)) = v.page_rect_box(td.page, td.rect) {
                    let dx = (td.cur_x - td.start_x) as f32;
                    let dy = (td.cur_y - td.start_y) as f32;
                    let x = bx0 as f32 + dx - 4.0 * s;
                    let y = by0 as f32 + bar as f32 + dy - 4.0 * s;
                    let bw = ((bx1 - bx0) as f32 + 8.0 * s).max(24.0 * s);
                    let bh = ((by1 - by0) as f32 + 8.0 * s).max(20.0 * s);
                    fill_rrect(&mut cv, x, y, bw, bh, 6.0 * s, ACCENT, 36);
                    stroke_rrect(&mut cv, x, y, bw, bh, 6.0 * s, (1.8 * s).max(1.3), ACCENT, 220);
                }
            }
        }
        if let Some(p) = self.pending_text.as_ref() {
            let x = p.view_pos.0 as f32;
            let y = p.view_pos.1 as f32 + bar as f32;
            let bh = 26.0 * s;
            let bw = 84.0 * s;
            fill_rrect(&mut cv, x - 3.0 * s, y - 3.0 * s, bw, bh, 6.0 * s, ACCENT, 32);
            stroke_rrect(&mut cv, x - 3.0 * s, y - 3.0 * s, bw, bh, 6.0 * s, (1.6 * s).max(1.2), ACCENT, 210);
            draw_line(&mut cv, x + 2.0 * s, y + 1.0 * s, x + 2.0 * s, y + bh - 7.0 * s, (2.0 * s).max(1.4), ACCENT, 255);
        }
    }

    /// Devuelve el recuadro en pantalla `(x0, y0, x1, y1)` de la selección actual del Lazo
    /// (incluyendo el desplazamiento en vivo si se está arrastrando).
    fn lasso_screen_rect(&self, bar: f64) -> Option<[f64; 4]> {
        let sel = self.lasso_sel.as_ref()?;
        let v = self.viewer.as_ref()?;
        let (bx0, by0, bx1, by1) = v.page_rect_box(sel.page, sel.rect)?;
        let (dx, dy) = self
            .lasso_drag
            .as_ref()
            .filter(|d| d.moved)
            .map(|d| (d.cur_x - d.start_x, d.cur_y - d.start_y))
            .unwrap_or((0.0, 0.0));
        let pad = 6.0 * self.scale;
        Some([
            bx0 + dx - pad,
            by0 + bar + dy - pad,
            bx1 + dx + pad,
            by1 + bar + dy + pad,
        ])
    }

    /// Dibuja el bucle del Lazo en vivo, la caja de selección discontinua y la
    /// pastilla flotante de acciones (`Copiar · Duplicar · Borrar`).
    fn paint_lasso_overlay(&mut self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        self.lasso_menu_rect = None;
        self.lasso_menu_hits.clear();

        let s = self.scale as f32;
        if self.lasso_path.len() >= 2 {
            let sp: Vec<(f32, f32)> = self
                .lasso_path
                .iter()
                .map(|&(x, y)| (x as f32, (y + bar as f64) as f32))
                .collect();
            let mut cv = Canvas { px: buf, w, h };
            draw_dashed_polyline(&mut cv, &sp, (2.2 * s).max(1.4), 7.0 * s, 5.0 * s, ACCENT, 235);
            if sp.len() >= 3 {
                // Línea sutil de cierre entre el punto actual y el inicio del bucle.
                draw_dashed_polyline(&mut cv, &[sp[sp.len() - 1], sp[0]], (1.5 * s).max(1.0), 4.0 * s, 5.0 * s, ACCENT, 130);
            }
            return;
        }

        let Some(sr) = self.lasso_screen_rect(bar as f64) else { return };
        let dragging = self.lasso_drag.as_ref().is_some_and(|d| d.moved);
        let x = sr[0] as f32;
        let y = sr[1] as f32;
        let bw = (sr[2] - sr[0]).max(20.0 * self.scale) as f32;
        let bh = (sr[3] - sr[1]).max(20.0 * self.scale) as f32;

        {
            let mut cv = Canvas { px: buf, w, h };
            fill_rrect(&mut cv, x, y, bw, bh, 6.0 * s, ACCENT, if dragging { 42 } else { 24 });
            draw_dashed_rect(&mut cv, x, y, bw, bh, (2.0 * s).max(1.3), 7.0 * s, 5.0 * s, ACCENT, 240);
            for (cx, cy) in [(x, y), (x + bw, y), (x, y + bh), (x + bw, y + bh)] {
                fill_circle(&mut cv, cx, cy, 3.2 * s, ACCENT, 255);
                fill_circle(&mut cv, cx, cy, 1.4 * s, 0xFFFFFF, 255);
            }
        }

        if dragging {
            return;
        }

        // Pastilla flotante limpia (sin sombras) con «Copiar · Duplicar · Borrar».
        let Some(t) = self.text.as_mut() else { return };
        let sz = 13.0 * s;
        let items: [(LassoAction, &str, u32); 3] = [
            (LassoAction::Copy, visor_core::i18n::pick("Copy", "Copiar", "Kopieren", "Copier", "Copiar", "Copia"), TEXT_PRIMARY()),
            (LassoAction::Duplicate, visor_core::i18n::pick("Duplicate", "Duplicar", "Duplizieren", "Dupliquer", "Duplicar", "Duplica"), TEXT_PRIMARY()),
            (LassoAction::Delete, visor_core::i18n::pick("Delete", "Borrar", "Löschen", "Supprimer", "Excluir", "Elimina"), 0xF87171),
        ];
        let pad_x = 12.0 * s;
        let gap = 4.0 * s;
        let outer = 5.0 * s;
        let btn_h = 32.0 * s;
        let widths: Vec<f32> = items.iter().map(|(_, lbl, _)| t.width(lbl, sz) + pad_x * 2.0).collect();
        let mw: f32 = widths.iter().sum::<f32>() + outer * 2.0 + gap * (items.len() - 1) as f32;
        let mh = btn_h + outer * 2.0;

        let sidebar_x = if self.sidebar_open { self.sidebar_width as f32 } else { 0.0 };
        let min_x = sidebar_x + 8.0 * s;
        let max_x = (w as f32 - mw - 8.0 * s).max(min_x);
        let mx = (x + bw * 0.5 - mw * 0.5).clamp(min_x, max_x);
        let min_y = bar as f32 + 8.0 * s;
        let max_y = (h as f32 - self.bottom_inset as f32 - mh - 8.0 * s).max(min_y);
        let above = y - mh - 10.0 * s;
        let my = if above >= min_y {
            above
        } else {
            (y + bh + 10.0 * s).min(max_y)
        };

        let mut cv = Canvas { px: buf, w, h };
        fill_rrect(&mut cv, mx, my, mw, mh, 11.0 * s, TOOL_BAR_BG(), 252);
        stroke_rrect(&mut cv, mx, my, mw, mh, 11.0 * s, (1.1 * s).max(1.0), BORDER(), 255);
        self.lasso_menu_rect = Some([mx as f64, my as f64, (mx + mw) as f64, (my + mh) as f64]);

        let mut cx = mx + outer;
        for ((act, lbl, col), w_btn) in items.iter().zip(&widths) {
            let bx = cx;
            let by = my + outer;
            fill_rrect(&mut cv, bx, by, *w_btn, btn_h, 8.0 * s, SURFACE_ALT(), 210);
            let tw = t.width(lbl, sz);
            t.draw(&mut cv, bx + (*w_btn - tw) * 0.5, by + btn_h * 0.5 + sz * 0.36, lbl, sz, *col);
            self.lasso_menu_hits
                .push((*act, [bx as f64, by as f64, (bx + *w_btn) as f64, (by + btn_h) as f64]));
            cx += *w_btn + gap;
        }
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
        let label = match visor_core::i18n::current() {
            visor_core::i18n::Lang::En => format!("Page {page} of {pages}"),
            visor_core::i18n::Lang::Es => format!("Pág. {page} de {pages}"),
            visor_core::i18n::Lang::De => format!("Seite {page} von {pages}"),
            visor_core::i18n::Lang::Fr => format!("Page {page} sur {pages}"),
            visor_core::i18n::Lang::Pt => format!("Pág. {page} de {pages}"),
            visor_core::i18n::Lang::It => format!("Pag. {page} di {pages}"),
        };
        let sz = 13.5 * s;
        let tw = t.width(&label, sz);
        let pw = tw + 26.0 * s;
        let ph = 32.0 * s;
        let mut x = w as f32 - pw - 16.0 * s;
        let mut y = (h as f32 - self.bottom_inset as f32 - ph - 18.0 * s).max(bar as f32 + 10.0 * s);
        if let Some(pr) = self.palette_rect {
            match self.dock {
                Dock::Bottom => {
                    y = (pr[1] as f32 - ph - 12.0 * s).max(bar as f32 + 10.0 * s);
                }
                Dock::Right => {
                    x = (pr[0] as f32 - pw - 12.0 * s).max(16.0 * s);
                }
                _ => {}
            }
        }
        let mut cv = Canvas { px: buf, w, h };
        fill_rrect(&mut cv, x, y, pw, ph, ph * 0.5, 0x181A20, 225);
        stroke_rrect(&mut cv, x, y, pw, ph, ph * 0.5, (1.0 * s).max(1.0), BORDER(), 200);
        t.draw(&mut cv, x + 13.0 * s, y + ph * 0.5 + sz * 0.35, &label, sz, TEXT_PRIMARY());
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
        // Fondo del panel lateral.
        cv.fill(0, bar as i32, sw as i32, h as i32, SIDEBAR_BG());
        cv.fill((sw - (1.0 * s).max(1.0)) as i32, bar as i32, sw as i32, h as i32, BORDER());

        // Cabecera + 2 filas de acciones (+ Blanca / Duplicar y ↑ / ↓ / ↻ / 🗑).
        let hh = 42.0 * s;
        let act1_h = 34.0 * s;
        let act2_h = 38.0 * s;
        let header_y = top;
        let list_y = top + hh + act1_h + act2_h;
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
                            if is_cur { ACCENT } else { BORDER() },
                            255,
                        );
                    }
                    // Insignia de marcador manual (bandera) en la esquina superior derecha.
                    if self.is_page_bookmarked(i) {
                        let bw2 = 16.0 * s;
                        let bx = (x0 + tw - bw2 - 4.0 * s).max(x0);
                        let by = y.max(list_y) + 4.0 * s;
                        if by + bw2 <= h as f32 {
                            icon_bookmark(&mut cv, bx + bw2 * 0.5, by + bw2 * 0.5, s * 0.46, true, ACCENT);
                        }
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
                            t.draw(&mut cv, x0 + (tw - lw) * 0.5, ly + 13.0 * s, &num, sz, TEXT_SECONDARY());
                        }
                    }
                }
            }
            req_range = Some((first, (last + 2).min(n - 1)));
        }

        // Cabecera + botones rápidos (+ Blanca / Duplicar) pintados encima para recortar el scroll.
        cv.fill(0, header_y as i32, (sw - (1.0 * s).max(1.0)) as i32, list_y as i32, SIDEBAR_BG());
        cv.fill(0, (list_y - (1.0 * s).max(1.0)) as i32, sw as i32, list_y as i32, DIVIDER());
        if let Some(b) = self.bold.as_mut() {
            let pages_lbl = visor_core::i18n::pick("Pages", "Páginas", "Seiten", "Pages", "Páginas", "Pagine");
            let title = format!("{pages_lbl} ({n})");
            let sz = 13.5 * s;
            b.draw(&mut cv, 14.0 * s, header_y + hh * 0.5 + sz * 0.35, &title, sz, TEXT_PRIMARY());
        }
        // Botón cerrar `×` en la cabecera del panel.
        let cs = 28.0 * s;
        let cx0 = sw - cs - 8.0 * s;
        let cy0 = header_y + (hh - cs) * 0.5;
        fill_rrect(&mut cv, cx0, cy0, cs, cs, cs * 0.5, SURFACE_ALT(), 255);
        icon_close(&mut cv, cx0 + cs * 0.5, cy0 + cs * 0.5, s * 0.85, TEXT_SECONDARY());
        self.sidebar_close_rect = Some([cx0 as f64, cy0 as f64, (cx0 + cs) as f64, (cy0 + cs) as f64]);

        // Fila 1 de accesos rápidos: [+ Blanca] y [Duplicar].
        let apad = 10.0 * s;
        let agap = 6.0 * s;
        let abw = ((sw - 2.0 * apad - agap) * 0.5).max(30.0 * s);
        let abh = 28.0 * s;
        let aby = header_y + hh + (act1_h - abh) * 0.5;
        let ax0 = apad;
        let ax1 = apad + abw + agap;
        fill_rrect(&mut cv, ax0, aby, abw, abh, 8.0 * s, ACCENT_SOFT, 255);
        stroke_rrect(&mut cv, ax0, aby, abw, abh, 8.0 * s, (1.1 * s).max(1.0), ACCENT, 210);
        fill_rrect(&mut cv, ax1, aby, abw, abh, 8.0 * s, SURFACE_ALT(), 255);
        stroke_rrect(&mut cv, ax1, aby, abw, abh, 8.0 * s, (1.0 * s).max(1.0), BORDER(), 200);
        if let Some(t) = self.text.as_mut() {
            let asz = 11.5 * s;
            let blank_lbl = visor_core::i18n::pick("+ Blank", "+ Blanca", "+ Leer", "+ Vierge", "+ Em branco", "+ Vuota");
            let dup_lbl = visor_core::i18n::pick("Duplicate", "Duplicar", "Duplizieren", "Dupliquer", "Duplicar", "Duplica");
            let l1 = t.fit(blank_lbl, asz, abw - 8.0 * s);
            let w1 = t.width(&l1, asz);
            t.draw(&mut cv, ax0 + (abw - w1) * 0.5, aby + abh * 0.5 + asz * 0.35, &l1, asz, TEXT_PRIMARY());
            let l2 = t.fit(dup_lbl, asz, abw - 8.0 * s);
            let w2 = t.width(&l2, asz);
            t.draw(&mut cv, ax1 + (abw - w2) * 0.5, aby + abh * 0.5 + asz * 0.35, &l2, asz, TEXT_PRIMARY());
        }
        self.sidebar_add_blank_rect = Some([ax0 as f64, aby as f64, (ax0 + abw) as f64, (aby + abh) as f64]);
        self.sidebar_dup_rect = Some([ax1 as f64, aby as f64, (ax1 + abw) as f64, (aby + abh) as f64]);

        // Fila 2 de gestión sobre la página actual: [↑] [↓] [↻] [🗑].
        let r2y = header_y + hh + act1_h + (act2_h - abh) * 0.5 - 1.0 * s;
        let r2w = ((sw - 2.0 * apad - 3.0 * agap) * 0.25).max(24.0 * s);
        let can_up = current > 0;
        let can_down = current + 1 < n;
        let can_del = n > 1;
        let confirm_del = can_del && self.confirm_delete_page == Some(current);
        let mut rx = apad;
        let cy2 = r2y + abh * 0.5;

        // Subir página (↑)
        fill_rrect(&mut cv, rx, r2y, r2w, abh, 8.0 * s, SURFACE_ALT(), if can_up { 255 } else { 120 });
        stroke_rrect(&mut cv, rx, r2y, r2w, abh, 8.0 * s, (1.0 * s).max(1.0), BORDER(), if can_up { 190 } else { 90 });
        icon_arrow_up(&mut cv, rx + r2w * 0.5, cy2, s * 0.85, if can_up { TEXT_PRIMARY() } else { TEXT_DISABLED() });
        self.sidebar_move_up_rect = Some([rx as f64, r2y as f64, (rx + r2w) as f64, (r2y + abh) as f64]);
        rx += r2w + agap;

        // Bajar página (↓)
        fill_rrect(&mut cv, rx, r2y, r2w, abh, 8.0 * s, SURFACE_ALT(), if can_down { 255 } else { 120 });
        stroke_rrect(&mut cv, rx, r2y, r2w, abh, 8.0 * s, (1.0 * s).max(1.0), BORDER(), if can_down { 190 } else { 90 });
        icon_arrow_down(&mut cv, rx + r2w * 0.5, cy2, s * 0.85, if can_down { TEXT_PRIMARY() } else { TEXT_DISABLED() });
        self.sidebar_move_down_rect = Some([rx as f64, r2y as f64, (rx + r2w) as f64, (r2y + abh) as f64]);
        rx += r2w + agap;

        // Girar 90° (↻)
        fill_rrect(&mut cv, rx, r2y, r2w, abh, 8.0 * s, SURFACE_ALT(), 255);
        stroke_rrect(&mut cv, rx, r2y, r2w, abh, 8.0 * s, (1.0 * s).max(1.0), BORDER(), 190);
        icon_rotate_cw(&mut cv, rx + r2w * 0.5, cy2, s * 0.85, TEXT_PRIMARY());
        self.sidebar_rotate_rect = Some([rx as f64, r2y as f64, (rx + r2w) as f64, (r2y + abh) as f64]);
        rx += r2w + agap;

        // Borrar página (🗑; en rojo al confirmar)
        fill_rrect(
            &mut cv,
            rx,
            r2y,
            r2w,
            abh,
            8.0 * s,
            if confirm_del { DANGER } else { SURFACE_ALT() },
            if can_del { 255 } else { 120 },
        );
        stroke_rrect(
            &mut cv,
            rx,
            r2y,
            r2w,
            abh,
            8.0 * s,
            (1.0 * s).max(1.0),
            if confirm_del { DANGER } else { BORDER() },
            if can_del { 200 } else { 90 },
        );
        icon_trash(
            &mut cv,
            rx + r2w * 0.5,
            cy2,
            s * 0.82,
            if confirm_del {
                0xFFFFFF
            } else if can_del {
                DANGER
            } else {
                TEXT_DISABLED()
            },
        );
        self.sidebar_delete_rect = Some([rx as f64, r2y as f64, (rx + r2w) as f64, (r2y + abh) as f64]);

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
        let in_sub = self.is_in_subfolder();
        let mut cv = Canvas { px: buf, w, h };
        cv.fill(0, bar as i32, w as i32, h as i32, CANVAS_BG());
        self.rows.clear();
        let rh = self.row_height() as f32;
        let fav_lib = self.library.clone();
        let fav_set = self.favorites.clone();

        let (Some(t), Some(b)) = (self.text.as_mut(), self.bold.as_mut()) else { return };
        if self.entries.is_empty() {
            use visor_core::i18n::pick;
            let cx = w as f32 / 2.0;
            let y = h as f32 * 0.42;
            let title = if in_sub {
                pick("This folder is empty", "Esta carpeta está vacía", "Dieser Ordner ist leer", "Ce dossier est vide", "Esta pasta está vazia", "Questa cartella è vuota")
            } else {
                pick("Your library is empty", "Tu biblioteca está vacía", "Deine Bibliothek ist leer", "Votre bibliothèque est vide", "Sua biblioteca está vazia", "La tua libreria è vuota")
            };
            let tw = b.width(title, 22.0 * s);
            b.draw(&mut cv, cx - tw / 2.0, y, title, 22.0 * s, TEXT_PRIMARY());
            let lines = if in_sub {
                [
                    pick("Tap the \"+\" button to add PDFs directly into this folder.", "Pulsa el botón «+» para traer PDFs directamente a esta carpeta.", "Tippe auf „+“, um PDFs direkt in diesen Ordner zu laden.", "Appuyez sur « + » pour ajouter des PDF dans ce dossier.", "Toque no botão \"+\" para adicionar PDFs diretamente nesta pasta.", "Tocca \"+\" per aggiungere PDF in questa cartella."),
                    pick("You can also create subfolders or move PDFs here from the library.", "También puedes crear subcarpetas o mover PDFs aquí desde la biblioteca.", "Du kannst auch Unterordner erstellen oder PDFs hierher verschieben.", "Vous pouvez aussi créer des sous-dossiers ou déplacer des PDF ici.", "Você também pode criar subpastas ou mover PDFs da biblioteca para cá.", "Puoi anche creare sottocartelle o spostare PDF qui dalla libreria."),
                ]
            } else {
                [
                    pick("Tap the \"+\" button to import PDFs or create a folder.", "Pulsa el botón «+» para traer PDFs o crear una carpeta.", "Tippe auf „+“, um PDFs zu importieren oder einen Ordner anzulegen.", "Appuyez sur « + » pour importer des PDF ou créer un dossier.", "Toque no botão \"+\" para trazer PDFs ou criar uma pasta.", "Tocca \"+\" per importare PDF o creare una cartella."),
                    pick("You can also open any PDF from another app via \"Open with\" or \"Share\".", "También puedes abrir un PDF desde otra app con «Abrir con» o «Compartir».", "Du kannst PDFs auch aus anderen Apps über „Öffnen mit“ oder „Teilen“ öffnen.", "Vous pouvez aussi ouvrir un PDF depuis une autre app via « Ouvrir avec ».", "Você também pode abrir um PDF de outro app com \"Abrir com\" ou \"Compartilhar\".", "Puoi anche aprire un PDF da un'altra app con \"Apri con\" o \"Condividi\"."),
                ]
            };
            for (k, l) in lines.iter().enumerate() {
                let l = t.fit(l, 15.0 * s, w as f32 - 48.0 * s);
                let lw = t.width(&l, 15.0 * s);
                t.draw(&mut cv, cx - lw / 2.0, y + (36.0 + 26.0 * k as f32) * s, &l, 15.0 * s, TEXT_SECONDARY());
            }
            self.paint_fab(&mut cv, w, h);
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
            // Tarjeta redondeada (radio generoso, look más amigable tipo fintech).
            fill_rrect(&mut cv, col_x, y0, max_col, card_h, 18.0 * s, CARD_BG(), 255);
            stroke_rrect(&mut cv, col_x, y0, max_col, card_h, 18.0 * s, (1.0 * s).max(1.0), BORDER(), 160);

            let (ix, iy, iw, ih) = (col_x + 14.0 * s, y0 + 13.0 * s, 34.0 * s, card_h - 26.0 * s);
            let mut fav_rect: Option<[f64; 4]> = None;
            if e.is_dir {
                // Icono de carpeta cálido.
                fill_rrect(&mut cv, ix - 2.0 * s, iy + 2.0 * s, iw + 4.0 * s, ih - 4.0 * s, 9.0 * s, 0x2F2920, 255);
                icon_folder(&mut cv, ix + iw * 0.5, iy + ih * 0.5 + 1.0 * s, s * 1.08, 0xE8A93C);
            } else {
                // Icono de documento (PDF o EPUB).
                let is_epub = e.path.extension().map(|x| x.eq_ignore_ascii_case("epub")).unwrap_or(false);
                fill_rrect(&mut cv, ix, iy, iw, ih, 4.0 * s, 0xF4F5F7, 255);
                let f = 9.0 * s;
                cv.poly(&[(ix + iw - f, iy), (ix + iw, iy), (ix + iw, iy + f)], CARD_BG());
                cv.poly(&[(ix + iw - f, iy), (ix + iw - f, iy + f), (ix + iw, iy + f)], 0xCBD5E1);
                let ly = iy + ih * 0.66;
                fill_rrect(&mut cv, ix + 5.0 * s, ly, iw - 10.0 * s, 3.0 * s, 1.5 * s, if is_epub { 0x3B82F6 } else { ORANGE }, 255);

                // Insignia de favorito (estrella), o casilla de selección si `merge_mode`
                // está activo, en la esquina superior izquierda.
                let is_pdf = e.path.extension().is_some_and(|x| x.eq_ignore_ascii_case("pdf"));
                let fav = fav_lib
                    .as_ref()
                    .and_then(|lib| e.path.strip_prefix(lib).ok())
                    .map(|rel| {
                        rel.components()
                            .filter_map(|c| match c {
                                std::path::Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("/")
                    })
                    .is_some_and(|k| fav_set.contains(&k));
                let (fcx, fcy) = (ix - 1.0 * s, iy - 1.0 * s);
                let br = 11.0 * s;
                fill_rrect(&mut cv, fcx - br, fcy - br, br * 2.0, br * 2.0, br, CARD_BG(), 255);
                stroke_rrect(&mut cv, fcx - br, fcy - br, br * 2.0, br * 2.0, br, (1.0 * s).max(1.0), BORDER(), 200);
                if self.merge_mode && is_pdf {
                    let selected = self.merge_selection.iter().any(|p| p == &e.path);
                    if selected {
                        fill_circle(&mut cv, fcx, fcy, br * 0.78, ACCENT, 255);
                        draw_line(&mut cv, fcx - 3.6 * s, fcy, fcx - 1.0 * s, fcy + 2.6 * s, (1.8 * s).max(1.0), 0xFFFFFF, 255);
                        draw_line(&mut cv, fcx - 1.0 * s, fcy + 2.6 * s, fcx + 3.8 * s, fcy - 3.2 * s, (1.8 * s).max(1.0), 0xFFFFFF, 255);
                    } else {
                        stroke_circle(&mut cv, fcx, fcy, br * 0.78, (1.4 * s).max(1.0), TEXT_SECONDARY(), 255);
                    }
                } else {
                    icon_star(&mut cv, fcx, fcy, s * 0.52, fav, if fav { ORANGE } else { TEXT_SECONDARY() });
                }
                let ht = 16.0 * s;
                fav_rect = Some([
                    (fcx - ht) as f64,
                    (fcy - ht) as f64,
                    (fcx + ht) as f64,
                    (fcy + ht) as f64,
                ]);
            }

            // Rounded Remove / Delete button on the right.
            use visor_core::i18n::{current as cur_lang, pick, Lang as UiLang};
            let confirming = self.confirm == Some(i);
            let label = if confirming {
                if e.is_dir {
                    pick("Delete?", "¿Borrar?", "Löschen?", "Supprimer ?", "Excluir?", "Elimina?")
                } else {
                    pick("Remove?", "¿Quitar?", "Entfernen?", "Retirer ?", "Remover?", "Rimuovi?")
                }
            } else {
                pick("Remove", "Quitar", "Entfernen", "Retirer", "Remover", "Rimuovi")
            };
            let size = 13.5 * s;
            let qw = t.width(label, size) + 24.0 * s;
            let qh = 36.0 * s;
            let qx1 = col_x + max_col - 14.0 * s;
            let qy0 = y0 + (card_h - qh) * 0.5;
            let qx0 = qx1 - qw;
            fill_rrect(&mut cv, qx0, qy0, qw, qh, qh * 0.5, if confirming { DANGER } else { SURFACE_ALT() }, 255);
            t.draw(
                &mut cv,
                qx0 + 12.0 * s,
                qy0 + qh * 0.5 + size * 0.35,
                label,
                size,
                if confirming { 0xFFFFFF } else { TEXT_SECONDARY() },
            );

            // "Move" button on PDF cards (left of Remove).
            let mut left_edge = qx0;
            let move_rect = if !e.is_dir {
                let ml = pick("Move", "Mover", "Verschieben", "Déplacer", "Mover", "Sposta");
                let mw = t.width(ml, size) + 24.0 * s;
                let mx1 = qx0 - 8.0 * s;
                let mx0 = mx1 - mw;
                fill_rrect(&mut cv, mx0, qy0, mw, qh, qh * 0.5, SURFACE_ALT(), 255);
                t.draw(&mut cv, mx0 + 12.0 * s, qy0 + qh * 0.5 + size * 0.35, ml, size, TEXT_PRIMARY());
                left_edge = mx0;
                Some([mx0 as f64, qy0 as f64, mx1 as f64, (qy0 + qh) as f64])
            } else {
                None
            };

            // Name & metadata.
            let tx = ix + iw + 16.0 * s;
            let max_tw = (left_edge - tx - 14.0 * s).max(40.0 * s);
            let name = b.fit(&e.name, 16.5 * s, max_tw);
            b.draw(&mut cv, tx, y0 + card_h * 0.43, &name, 16.5 * s, TEXT_PRIMARY());
            let info = if e.is_dir {
                match (cur_lang(), e.item_count) {
                    (_, 0) => pick("Empty folder", "Carpeta vacía", "Leerer Ordner", "Dossier vide", "Pasta vazia", "Cartella vuota").to_string(),
                    (_, 1) => pick("1 item", "1 elemento", "1 Element", "1 élément", "1 item", "1 elemento").to_string(),
                    (UiLang::En, n) => format!("{n} items"),
                    (UiLang::Es, n) => format!("{n} elementos"),
                    (UiLang::De, n) => format!("{n} Elemente"),
                    (UiLang::Fr, n) => format!("{n} éléments"),
                    (UiLang::Pt, n) => format!("{n} itens"),
                    (UiLang::It, n) => format!("{n} elementi"),
                }
            } else {
                let d = days(e.modified);
                let when = if d == today {
                    pick("today", "hoy", "heute", "aujourd'hui", "hoje", "oggi").to_string()
                } else if d + 1 == today {
                    pick("yesterday", "ayer", "gestern", "hier", "ontem", "ieri").to_string()
                } else {
                    let (yy, mm, dd) = civil(d);
                    format!("{dd}/{mm}/{yy}")
                };
                format!("{} · {}", size_text(e.size), when)
            };
            t.draw(&mut cv, tx, y0 + card_h * 0.74, &info, 13.0 * s, TEXT_SECONDARY());

            self.rows.push((
                i,
                [col_x as f64, y0 as f64, (col_x + max_col) as f64, (y0 + card_h) as f64],
                move_rect,
                [qx0 as f64, qy0 as f64, qx1 as f64, (qy0 + qh) as f64],
                fav_rect,
            ));
        }
        self.paint_fab(&mut cv, w, h);
        if self.merge_mode && self.merge_selection.len() >= 2 {
            let n = self.merge_selection.len();
            if let Some(bold) = self.bold.as_mut() {
                use visor_core::i18n::pick;
                let label = format!("{} ({n})", pick("Merge", "Fusionar", "Zusammenführen", "Fusionner", "Fundir", "Unisci"));
                let lsz = 14.5 * s;
                let lw = bold.width(&label, lsz);
                let pad_x = 20.0 * s;
                let pw = lw + pad_x * 2.0;
                let ph = 46.0 * s;
                let px = (w as f32 - pw) * 0.5;
                let py = h as f32 - self.bottom_inset as f32 - 18.0 * s - ph;
                fill_rrect(&mut cv, px, py, pw, ph, ph * 0.5, ACCENT, 255);
                bold.draw(&mut cv, px + pad_x, py + ph * 0.5 + lsz * 0.36, &label, lsz, 0xFFFFFF);
                self.buttons.push((Button::MergeGo, [px as f64, py as f64, (px + pw) as f64, (py + ph) as f64]));
            }
        }
    }

    /// Botón flotante «+»: abre el menú de importar archivo/carpeta o nueva carpeta.
    /// Se pinta siempre al final (encima de las tarjetas), para que nunca quede
    /// tapado por la lista al tener muchos documentos.
    fn paint_fab(&mut self, cv: &mut Canvas, w: usize, h: usize) {
        let s = self.scale as f32;
        let fab_sz = 56.0 * s;
        let margin = 18.0 * s;
        let toast_clear = if self.message.is_some() || self.importing { 54.0 * s } else { 0.0 };
        let fx = w as f32 - margin - fab_sz;
        let fy = h as f32 - self.bottom_inset as f32 - margin - fab_sz - toast_clear;
        fill_circle(cv, fx + fab_sz * 0.5, fy + fab_sz * 0.5, fab_sz * 0.5 + 1.0 * s, 0x000000, 70);
        fill_circle(cv, fx + fab_sz * 0.5, fy + fab_sz * 0.5, fab_sz * 0.5, ACCENT, 255);
        icon_plus(cv, fx + fab_sz * 0.5, fy + fab_sz * 0.5, s, 0xFFFFFF);
        self.buttons.push((Button::Add, [fx as f64, fy as f64, (fx + fab_sz) as f64, (fy + fab_sz) as f64]));
    }

    fn paint_welcome(&mut self, buf: &mut [u32], w: usize, h: usize) {
        let s = self.scale as f32;
        let mut cv = Canvas { px: buf, w, h };
        let cx = w as f32 / 2.0;
        let mut y = h as f32 * 0.42;
        if let Some(b) = self.bold.as_mut() {
            let tw = b.width("Cota PDF", 28.0 * s);
            b.draw(&mut cv, cx - tw / 2.0, y, "Cota PDF", 28.0 * s, TEXT_PRIMARY());
        }
        y += 42.0 * s;
        if let Some(t) = self.text.as_mut() {
            let l = "Abre un plano con «Abrir con» → Cota PDF";
            let lw = t.width(l, 16.0 * s);
            t.draw(&mut cv, cx - lw / 2.0, y, l, 16.0 * s, TEXT_SECONDARY());
        }
    }

    /// Pastilla flotante de resultados de búsqueda de texto (consulta, contador, ‹ › y ×).
    fn paint_search_bar(&mut self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        self.search_bar_rect = None;
        self.search_hits.clear();
        let Some(query) = self.search_query.clone() else { return };
        let status = self.viewer.as_ref().and_then(|v| v.search_status());
        let (count, cur_idx, done, scanned, total_pages) = status.unwrap_or((0, None, true, 0, 0));
        let Some(t) = self.text.as_mut() else { return };

        let s = self.scale as f32;
        let wf = w as f32;
        let pad_x = 10.0 * s;
        let ph = 38.0 * s;
        let bw = 28.0 * s;
        let bh = 28.0 * s;
        let gap = 4.0 * s;

        let counter = if !done {
            if count > 0 {
                format!("{count}…")
            } else if total_pages > 0 {
                format!("{scanned}/{total_pages}")
            } else {
                "…".to_string()
            }
        } else if count == 0 {
            "0".to_string()
        } else {
            format!("{}/{count}", cur_idx.unwrap_or(1))
        };

        let qsz = 13.0 * s;
        let csz = 12.0 * s;
        let counter_w = t.width(&counter, csz);
        let right_controls = counter_w + 10.0 * s + bw * 3.0 + gap * 2.0 + pad_x;
        let max_pw = (wf - 20.0 * s).min(380.0 * s);
        let max_qw = (max_pw - pad_x - 24.0 * s - right_controls - 8.0 * s).max(40.0 * s);
        let q_fit = t.fit(&query, qsz, max_qw);
        let qw = t.width(&q_fit, qsz).max(44.0 * s);
        let pw = (pad_x + 24.0 * s + qw + 10.0 * s + right_controls).min(max_pw);

        // Colocar sin pisar la paleta flotante en ninguno de sus 4 bordes.
        let mut x0 = (wf - pw - 12.0 * s).max(10.0 * s);
        let mut y0 = bar as f32 + 10.0 * s;
        if let Some(pr) = self.palette_rect {
            match self.dock {
                Dock::Top => {
                    y0 = (pr[3] as f32 + 8.0 * s).min((h as f32 - self.bottom_inset as f32 - ph - 10.0 * s).max(bar as f32 + 8.0 * s));
                    x0 = ((wf - pw) * 0.5).max(10.0 * s);
                }
                Dock::Right => {
                    x0 = (pr[0] as f32 - pw - 10.0 * s).max(10.0 * s);
                }
                Dock::Left => {
                    x0 = x0.max(pr[2] as f32 + 10.0 * s).min((wf - pw - 10.0 * s).max(10.0 * s));
                }
                Dock::Bottom => {}
            }
        }

        let mut cv = Canvas { px: buf, w, h };
        fill_rrect(&mut cv, x0, y0, pw, ph, ph * 0.5, POPOVER_BG(), 255);
        stroke_rrect(&mut cv, x0, y0, pw, ph, ph * 0.5, (1.2 * s).max(1.0), ACCENT, 220);
        self.search_bar_rect = Some([x0 as f64, y0 as f64, (x0 + pw) as f64, (y0 + ph) as f64]);

        let cy = y0 + ph * 0.5;
        let by = y0 + (ph - bh) * 0.5;
        let mut rx = x0 + pw - pad_x;

        // Botón cerrar [×]
        rx -= bw;
        fill_rrect(&mut cv, rx, by, bw, bh, bh * 0.5, SURFACE_ALT(), 255);
        icon_close(&mut cv, rx + bw * 0.5, cy, s * 0.78, TEXT_SECONDARY());
        self.search_hits.push((SearchHit::Close, [rx as f64, by as f64, (rx + bw) as f64, (by + bh) as f64]));
        rx -= gap;

        // Botón siguiente [›]
        rx -= bw;
        fill_rrect(&mut cv, rx, by, bw, bh, 8.0 * s, SURFACE_ALT(), if count > 0 { 255 } else { 110 });
        icon_next(&mut cv, rx + bw * 0.5, cy, s * 0.82, if count > 0 { TEXT_PRIMARY() } else { TEXT_DISABLED() });
        self.search_hits.push((SearchHit::Next, [rx as f64, by as f64, (rx + bw) as f64, (by + bh) as f64]));
        rx -= gap;

        // Botón anterior [‹]
        rx -= bw;
        fill_rrect(&mut cv, rx, by, bw, bh, 8.0 * s, SURFACE_ALT(), if count > 0 { 255 } else { 110 });
        icon_back(&mut cv, rx + bw * 0.5, cy, s * 0.82, if count > 0 { TEXT_PRIMARY() } else { TEXT_DISABLED() });
        self.search_hits.push((SearchHit::Prev, [rx as f64, by as f64, (rx + bw) as f64, (by + bh) as f64]));

        // Contador de coincidencias
        let cx = rx - 8.0 * s - counter_w;
        let cnt_col = if done && count == 0 { DANGER } else { TEXT_SECONDARY() };
        t.draw(&mut cv, cx, cy + csz * 0.35, &counter, csz, cnt_col);

        // Zona clicable izquierda: icono lupa + texto de la consulta (tocar para editar)
        icon_search(&mut cv, x0 + pad_x + 9.0 * s, cy, s * 0.82, ACCENT);
        t.draw(&mut cv, x0 + pad_x + 22.0 * s, cy + qsz * 0.35, &q_fit, qsz, TEXT_PRIMARY());
        self.search_hits.push((SearchHit::Edit, [x0 as f64, y0 as f64, rx as f64, (y0 + ph) as f64]));
    }

    fn paint_message(&mut self, buf: &mut [u32], w: usize, h: usize) {
        let s = self.scale as f32;
        let msg = match (&self.message, self.importing, self.import_progress) {
            (Some(m), _, _) => m.clone(),
            (None, true, Some((done, total))) if total > 0 => format!("Importando {done}/{total}…"),
            (None, true, _) => "Importando…".to_string(),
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
        stroke_rrect(&mut cv, x0, y0, pw, ph, ph * 0.5, (1.0 * s).max(1.0), BORDER(), 220);
        t.draw(&mut cv, x0 + 15.0 * s, y0 + ph * 0.5 + size * 0.35, &m, size, TEXT_PRIMARY());
    }

    // ------------------------------------------------------------------
    // Barra superior limpia (1 sola fila) + Paleta flotante acoplable
    // ------------------------------------------------------------------

    fn paint_bar(&mut self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        let s = self.scale as f32;
        let top_off = self.top_inset as f32;
        let top_h = self.top_row_height() as f32;
        let top_end = (top_off + top_h).min(bar as f32);
        let wf = w as f32;
        let info = self.viewer.as_ref().map(|v| (v.current_page(), v.page_count(), v.title().to_string()));
        let has_library = self.library.is_some();
        let can_share = self.doc_path.is_some();
        let sidebar_open = self.sidebar_open;
        let page_open = matches!(self.popover, Some(Popover::Page));
        let search_open = self.search_query.is_some();
        let in_sub = self.is_in_subfolder();
        let crumb = if in_sub { self.folder_breadcrumb() } else { String::new() };

        let mut cv = Canvas { px: buf, w, h };

        // Fondo de la barra de estado + cabecera limpia de 1 fila.
        cv.fill(0, 0, w as i32, top_end as i32, TOP_BAR_BG());
        cv.fill(0, (top_end - (1.0 * s).max(1.0)) as i32, w as i32, top_end as i32, DIVIDER());
        let current_doc_key = self.doc_key();

        let (Some(t), Some(bold)) = (self.text.as_mut(), self.bold.as_mut()) else { return };
        let pad = 12.0 * s;

        if let Some(epub) = self.epub.as_ref() {
            let title = epub.title.clone();
            let (chapter, total) = (epub.chapter + 1, epub.chapters.len());
            let bh = 34.0 * s;
            let y0 = top_off + (top_h - bh) * 0.5;
            let cy = top_off + top_h * 0.5;
            let mut lx = pad;
            let bw = 36.0 * s;
            fill_rrect(&mut cv, lx, y0, bw, bh, 9.0 * s, SURFACE_ALT(), 255);
            icon_back(&mut cv, lx + bw * 0.5, cy, s, TEXT_PRIMARY());
            self.buttons.push((Button::Back, [lx as f64, y0 as f64, (lx + bw) as f64, (y0 + bh) as f64]));
            lx += bw + 10.0 * s;
            let toc_w = 36.0 * s;
            let rx_toc = wf - pad - toc_w;
            fill_rrect(&mut cv, rx_toc, y0, toc_w, bh, 9.0 * s, SURFACE_ALT(), 255);
            icon_menu(&mut cv, rx_toc + toc_w * 0.5, cy, s * 0.82, TEXT_PRIMARY());
            self.buttons.push((Button::EpubToc, [rx_toc as f64, y0 as f64, (rx_toc + toc_w) as f64, (y0 + bh) as f64]));
            let cap_word = visor_core::i18n::pick("Chapter", "Capítulo", "Kapitel", "Chapitre", "Capítulo", "Capitolo");
            let cap_label = format!("{cap_word} {chapter}/{total}");
            let cw = t.width(&cap_label, 11.5 * s);
            let rx = rx_toc - 10.0 * s - cw;
            let title_sz = 15.5 * s;
            let max_title_w = (rx - 10.0 * s - lx).max(10.0 * s);
            let shown_title = t.fit(&title, title_sz, max_title_w);
            bold.draw(&mut cv, lx, cy + title_sz * 0.36, &shown_title, title_sz, TEXT_PRIMARY());
            t.draw(&mut cv, rx, cy + 11.5 * s * 0.36, &cap_label, 11.5 * s, TEXT_SECONDARY());
            return;
        }

        match info {
            Some((page, pages, title)) => {
                // === CABECERA DEL DOCUMENTO (1 fila minimalista) ===
                let bh = 34.0 * s;
                let y0 = top_off + (top_h - bh) * 0.5;
                let cy = top_off + top_h * 0.5;
                let compact = wf < 600.0 * s;

                // Izquierda: [‹] Biblioteca + [Icono páginas] + Título.
                let mut lx = pad;
                if has_library {
                    let bw = 36.0 * s;
                    fill_rrect(&mut cv, lx, y0, bw, bh, 9.0 * s, SURFACE_ALT(), 255);
                    icon_back(&mut cv, lx + bw * 0.5, cy, s, TEXT_PRIMARY());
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
                    if sidebar_open { ACCENT_SOFT } else { SURFACE_ALT() },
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
                    if sidebar_open { ACCENT } else { TEXT_PRIMARY() },
                );
                self.buttons.push((Button::Sidebar, [lx as f64, y0 as f64, (lx + sb_w) as f64, (y0 + bh) as f64]));
                lx += sb_w + 8.0 * s;

                // Botón añadir / duplicar página (estilo GoodNotes).
                let pg_w = 36.0 * s;
                fill_rrect(
                    &mut cv,
                    lx,
                    y0,
                    pg_w,
                    bh,
                    9.0 * s,
                    if page_open { ACCENT_SOFT } else { SURFACE_ALT() },
                    255,
                );
                if page_open {
                    stroke_rrect(&mut cv, lx, y0, pg_w, bh, 9.0 * s, (1.5 * s).max(1.0), ACCENT, 255);
                }
                icon_add_page(
                    &mut cv,
                    lx + pg_w * 0.5,
                    cy,
                    s,
                    if page_open { ACCENT } else { TEXT_PRIMARY() },
                );
                let pgr = [lx as f64, y0 as f64, (lx + pg_w) as f64, (y0 + bh) as f64];
                self.page_btn_rect = Some(pgr);
                self.buttons.push((Button::PageMenu, pgr));
                lx += pg_w + 8.0 * s;

                // Save back to original file + Share / export buttons.
                if can_share {
                    let sv_w = 36.0 * s;
                    fill_rrect(&mut cv, lx, y0, sv_w, bh, 9.0 * s, SURFACE_ALT(), 255);
                    icon_save(&mut cv, lx + sv_w * 0.5, cy, s, TEXT_PRIMARY());
                    self.buttons.push((Button::Save, [lx as f64, y0 as f64, (lx + sv_w) as f64, (y0 + bh) as f64]));
                    lx += sv_w + 6.0 * s;

                    let sh_w = 36.0 * s;
                    fill_rrect(&mut cv, lx, y0, sh_w, bh, 9.0 * s, SURFACE_ALT(), 255);
                    icon_share(&mut cv, lx + sh_w * 0.5, cy, s, TEXT_PRIMARY());
                    self.buttons.push((Button::Share, [lx as f64, y0 as f64, (lx + sh_w) as f64, (y0 + bh) as f64]));
                    lx += sh_w + 8.0 * s;
                }

                // Botón buscar texto en el PDF.
                let sr_w = 36.0 * s;
                fill_rrect(
                    &mut cv,
                    lx,
                    y0,
                    sr_w,
                    bh,
                    9.0 * s,
                    if search_open { ACCENT_SOFT } else { SURFACE_ALT() },
                    255,
                );
                if search_open {
                    stroke_rrect(&mut cv, lx, y0, sr_w, bh, 9.0 * s, (1.5 * s).max(1.0), ACCENT, 255);
                }
                icon_search(
                    &mut cv,
                    lx + sr_w * 0.5,
                    cy,
                    s,
                    if search_open { ACCENT } else { TEXT_PRIMARY() },
                );
                self.buttons.push((Button::Search, [lx as f64, y0 as f64, (lx + sr_w) as f64, (y0 + bh) as f64]));
                lx += sr_w + 10.0 * s;

                // Derecha: [FitWidth] [FitPage] · [‹] [ 3 / 12 ] [›]
                // (Deshacer vive ahora en la barra flotante de herramientas.)
                let mut rx = wf - pad;
                let icon_bw = 36.0 * s;

                if !compact {
                    rx -= icon_bw;
                    fill_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, SURFACE_ALT(), 255);
                    icon_fit_width(&mut cv, rx + icon_bw * 0.5, cy, s, TEXT_PRIMARY());
                    self.buttons.push((Button::FitWidth, [rx as f64, y0 as f64, (rx + icon_bw) as f64, (y0 + bh) as f64]));
                    rx -= 6.0 * s;

                    rx -= icon_bw;
                    fill_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, SURFACE_ALT(), 255);
                    icon_fit_page(&mut cv, rx + icon_bw * 0.5, cy, s, TEXT_PRIMARY());
                    self.buttons.push((Button::FitPage, [rx as f64, y0 as f64, (rx + icon_bw) as f64, (y0 + bh) as f64]));
                    rx -= 6.0 * s;
                }

                // Horizontal page swipe toggle (available on both phones and tablets).
                let h_swipe = self.horizontal_swipe;
                rx -= icon_bw;
                fill_rrect(
                    &mut cv,
                    rx,
                    y0,
                    icon_bw,
                    bh,
                    9.0 * s,
                    if h_swipe { ACCENT_SOFT } else { SURFACE_ALT() },
                    255,
                );
                if h_swipe {
                    stroke_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, (1.4 * s).max(1.0), ACCENT, 255);
                }
                icon_swipe_horiz(
                    &mut cv,
                    rx + icon_bw * 0.5,
                    cy,
                    s,
                    if h_swipe { ACCENT } else { TEXT_PRIMARY() },
                );
                self.buttons.push((Button::SwipeMode, [rx as f64, y0 as f64, (rx + icon_bw) as f64, (y0 + bh) as f64]));
                rx -= 10.0 * s;

                // Sumario (solo si el PDF trae marcadores /Outlines).
                if !compact && self.viewer.as_ref().is_some_and(|v| v.has_outlines()) {
                    rx -= icon_bw;
                    let toc_active = matches!(self.popover, Some(Popover::PdfToc));
                    fill_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, if toc_active { ACCENT_SOFT } else { SURFACE_ALT() }, 255);
                    if toc_active {
                        stroke_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, (1.4 * s).max(1.0), ACCENT, 255);
                    }
                    icon_menu(&mut cv, rx + icon_bw * 0.5, cy, s * 0.82, if toc_active { ACCENT } else { TEXT_PRIMARY() });
                    self.buttons.push((Button::PdfToc, [rx as f64, y0 as f64, (rx + icon_bw) as f64, (y0 + bh) as f64]));
                    rx -= 10.0 * s;
                }

                // Firma reutilizable: dibujarla/guardarla y colocarla en la página.
                if !compact {
                    rx -= icon_bw;
                    let sig_active = matches!(self.popover, Some(Popover::Signature));
                    fill_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, if sig_active { ACCENT_SOFT } else { SURFACE_ALT() }, 255);
                    if sig_active {
                        stroke_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, (1.4 * s).max(1.0), ACCENT, 255);
                    }
                    icon_signature(&mut cv, rx + icon_bw * 0.5, cy, s * 0.82, if sig_active { ACCENT } else { TEXT_PRIMARY() });
                    self.buttons.push((Button::Signature, [rx as f64, y0 as f64, (rx + icon_bw) as f64, (y0 + bh) as f64]));
                    rx -= 10.0 * s;
                }

                // Marcador manual de la página actual.
                if !compact {
                    rx -= icon_bw;
                    let marked = self.viewer.as_ref().is_some_and(|v| {
                        let page = v.current_page();
                        current_doc_key.as_deref().is_some_and(|k| self.bookmarks.get(k).is_some_and(|m| m.contains(&page)))
                    });
                    fill_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, if marked { ACCENT_SOFT } else { SURFACE_ALT() }, 255);
                    if marked {
                        stroke_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, (1.4 * s).max(1.0), ACCENT, 255);
                    }
                    icon_bookmark(&mut cv, rx + icon_bw * 0.5, cy, s * 0.82, marked, if marked { ACCENT } else { TEXT_PRIMARY() });
                    self.buttons.push((Button::Bookmark, [rx as f64, y0 as f64, (rx + icon_bw) as f64, (y0 + bh) as f64]));
                    rx -= 10.0 * s;
                }

                // Extraer a un PDF nuevo las páginas marcadas manualmente (reaproveita
                // los marcadores de página; solo aparece si hay al menos una).
                let bm_count = current_doc_key.as_deref().and_then(|k| self.bookmarks.get(k)).map(|v| v.len()).unwrap_or(0);
                if !compact && bm_count > 0 {
                    rx -= icon_bw;
                    fill_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, SURFACE_ALT(), 255);
                    icon_share(&mut cv, rx + icon_bw * 0.5, cy, s * 0.82, TEXT_PRIMARY());
                    self.buttons.push((Button::ExtractBookmarks, [rx as f64, y0 as f64, (rx + icon_bw) as f64, (y0 + bh) as f64]));
                    rx -= 10.0 * s;
                }

                // Reconocer texto (OCR) de la página actual.
                if !compact {
                    rx -= icon_bw;
                    fill_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, if self.ocr_busy { ACCENT_SOFT } else { SURFACE_ALT() }, 255);
                    icon_text(&mut cv, rx + icon_bw * 0.5, cy, s * 0.82, TEXT_PRIMARY(), ACCENT);
                    self.buttons.push((Button::Ocr, [rx as f64, y0 as f64, (rx + icon_bw) as f64, (y0 + bh) as f64]));
                    rx -= 10.0 * s;
                }

                // Carimbos/sellos prestablecidos.
                if !compact {
                    rx -= icon_bw;
                    let stamp_active = matches!(self.popover, Some(Popover::Stamps));
                    fill_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, if stamp_active { ACCENT_SOFT } else { SURFACE_ALT() }, 255);
                    if stamp_active {
                        stroke_rrect(&mut cv, rx, y0, icon_bw, bh, 9.0 * s, (1.4 * s).max(1.0), ACCENT, 255);
                    }
                    icon_stamp(&mut cv, rx + icon_bw * 0.5, cy, s * 0.82, if stamp_active { ACCENT } else { TEXT_PRIMARY() });
                    self.buttons.push((Button::Stamp, [rx as f64, y0 as f64, (rx + icon_bw) as f64, (y0 + bh) as f64]));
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
                    fill_rrect(&mut cv, rx, y0, nav_w, bh, 8.0 * s, SURFACE_ALT(), if page + 1 < pages { 255 } else { 110 });
                    icon_next(&mut cv, rx + nav_w * 0.5, cy, s * 0.85, if page + 1 < pages { TEXT_PRIMARY() } else { TEXT_DISABLED() });
                    self.buttons.push((Button::Next, [rx as f64, y0 as f64, (rx + nav_w) as f64, (y0 + bh) as f64]));
                    rx -= 4.0 * s;
                }

                rx -= pill_w;
                fill_rrect(&mut cv, rx, y0, pill_w, bh, bh * 0.5, if sidebar_open { ACCENT_SOFT } else { SURFACE_ALT() }, 255);
                if sidebar_open {
                    stroke_rrect(&mut cv, rx, y0, pill_w, bh, bh * 0.5, (1.2 * s).max(1.0), ACCENT, 255);
                }
                t.draw(&mut cv, rx + (pill_w - plw) * 0.5, cy + psz * 0.35, &p_label, psz, TEXT_PRIMARY());
                self.buttons.push((Button::Sidebar, [rx as f64, y0 as f64, (rx + pill_w) as f64, (y0 + bh) as f64]));

                if pages > 1 {
                    rx -= 4.0 * s + nav_w;
                    fill_rrect(&mut cv, rx, y0, nav_w, bh, 8.0 * s, SURFACE_ALT(), if page > 0 { 255 } else { 110 });
                    icon_back(&mut cv, rx + nav_w * 0.5, cy, s * 0.85, if page > 0 { TEXT_PRIMARY() } else { TEXT_DISABLED() });
                    self.buttons.push((Button::Prev, [rx as f64, y0 as f64, (rx + nav_w) as f64, (y0 + bh) as f64]));
                }

                // Título del documento en el espacio libre entre izquierda y derecha.
                let title_max = rx - lx - 14.0 * s;
                if title_max > 48.0 * s {
                    let tsz = 15.0 * s;
                    let name = bold.fit(&title, tsz, title_max);
                    bold.draw(&mut cv, lx, cy + tsz * 0.35, &name, tsz, TEXT_PRIMARY());
                }
            }
            None => {
                // === LIBRARY HEADER ===
                // Sin pastillas a la derecha: solo el «+» flotante (ver `paint_library`)
                // abre las acciones (importar archivo/carpeta, nueva carpeta), y el
                // idioma vive en el menú ☰. Así el título nunca compite por espacio.
                // A la derecha solo vive la lupa de buscar en toda la biblioteca.
                use visor_core::i18n::pick;
                let bh = 36.0 * s;
                let y0 = top_off + (top_h - bh) * 0.5;
                let cy = top_off + top_h * 0.5;
                let searching = self.library_search_query.is_some();
                let mut rx = wf - pad;
                if has_library {
                    let sw = 36.0 * s;
                    rx -= sw;
                    fill_rrect(&mut cv, rx, y0, sw, bh, 9.0 * s, if searching { ACCENT_SOFT } else { SURFACE_ALT() }, 255);
                    if searching {
                        stroke_rrect(&mut cv, rx, y0, sw, bh, 9.0 * s, (1.4 * s).max(1.0), ACCENT, 255);
                        icon_close(&mut cv, rx + sw * 0.5, cy, s * 0.8, ACCENT);
                    } else {
                        icon_search(&mut cv, rx + sw * 0.5, cy, s * 0.88, TEXT_PRIMARY());
                    }
                    self.buttons.push((Button::LibrarySearch, [rx as f64, y0 as f64, (rx + sw) as f64, (y0 + bh) as f64]));
                    rx -= 8.0 * s;
                }
                if has_library && !searching {
                    let sw = 36.0 * s;
                    rx -= sw;
                    let on = self.merge_mode;
                    fill_rrect(&mut cv, rx, y0, sw, bh, 9.0 * s, if on { ACCENT_SOFT } else { SURFACE_ALT() }, 255);
                    if on {
                        stroke_rrect(&mut cv, rx, y0, sw, bh, 9.0 * s, (1.4 * s).max(1.0), ACCENT, 255);
                    }
                    let (mcx, mcy) = (rx + sw * 0.5, cy);
                    let col = if on { ACCENT } else { TEXT_PRIMARY() };
                    fill_rrect(&mut cv, mcx - 6.0 * s, mcy - 5.0 * s, 9.0 * s, 7.0 * s, 1.5 * s, col, 255);
                    fill_rrect(&mut cv, mcx - 2.5 * s, mcy - 1.5 * s, 9.0 * s, 7.0 * s, 1.5 * s, CARD_BG(), 255);
                    stroke_rrect(&mut cv, mcx - 2.5 * s, mcy - 1.5 * s, 9.0 * s, 7.0 * s, 1.5 * s, (1.2 * s).max(1.0), col, 255);
                    self.buttons.push((Button::MergeMode, [rx as f64, y0 as f64, (rx + sw) as f64, (y0 + bh) as f64]));
                    rx -= 8.0 * s;
                }
                let tsz = 17.5 * s;
                let mut lx = pad;
                {
                    let mbw = 36.0 * s;
                    fill_rrect(&mut cv, lx, y0, mbw, bh, 9.0 * s, SURFACE_ALT(), 255);
                    icon_menu(&mut cv, lx + mbw * 0.5, cy, s, TEXT_PRIMARY());
                    self.buttons.push((Button::Menu, [lx as f64, y0 as f64, (lx + mbw) as f64, (y0 + bh) as f64]));
                    lx += mbw + 10.0 * s;
                }
                if in_sub && !searching {
                    let bw = 36.0 * s;
                    fill_rrect(&mut cv, lx, y0, bw, bh, 9.0 * s, SURFACE_ALT(), 255);
                    icon_back(&mut cv, lx + bw * 0.5, cy, s, TEXT_PRIMARY());
                    self.buttons.push((Button::FolderUp, [lx as f64, y0 as f64, (lx + bw) as f64, (y0 + bh) as f64]));
                    lx += bw + 10.0 * s;
                } else {
                    fill_rrect(&mut cv, lx, y0 + 7.0 * s, 4.0 * s, bh - 14.0 * s, 2.0 * s, ACCENT, 255);
                    lx += 14.0 * s;
                }
                let title_raw = if let Some(q) = self.library_search_query.as_ref() {
                    let lbl = pick("Search: ", "Buscar: ", "Suche: ", "Recherche : ", "Buscar: ", "Cerca: ");
                    format!("{lbl}«{q}»")
                } else if !has_library {
                    "Cota PDF".to_string()
                } else if in_sub {
                    crumb.clone()
                } else {
                    pick("Library", "Biblioteca", "Bibliothek", "Bibliothèque", "Biblioteca", "Libreria").to_string()
                };
                let max_tw = (rx - lx).max(60.0 * s);
                let title = bold.fit(&title_raw, tsz, max_tw);
                bold.draw(&mut cv, lx, cy + tsz * 0.35, &title, tsz, TEXT_PRIMARY());
            }
        }
    }

    /// Calcula dimensiones `(ancho, alto, n_muestras, mostrar_puntos_grosor)` de la
    /// barra flotante de herramientas para una orientación y espacio disponible dados.
    fn palette_metrics(
        horizontal: bool,
        avail_main: f32,
        ink: Ink,
        s: f32,
        size_pill_main: f32,
        paste_pill_main: f32,
    ) -> (f32, f32, usize, bool) {
        let pad_m = 8.0 * s;
        let handle_m = 22.0 * s;
        let handle_gap = 6.0 * s;
        let tool_m = 36.0 * s;
        let tool_gap = 4.0 * s;
        let div_m = 15.0 * s;
        let sw_m = 28.0 * s;
        let sw_gap = 3.0 * s;
        let wheel_m = 30.0 * s;
        let w_m = 28.0 * s;
        let w_gap = 3.0 * s;
        let undo_m = 34.0 * s;
        let undo_pair_m = undo_m * 2.0 + 4.0 * s;

        let base_m = pad_m * 2.0 + handle_m + handle_gap + (7.0 * tool_m + 6.0 * tool_gap) + div_m + undo_pair_m + div_m + undo_m;
        if ink == Ink::Lasso {
            let extra = if paste_pill_main > 0.0 { div_m + paste_pill_main } else { 0.0 };
            let total_m = base_m + extra;
            let cross = if horizontal { 48.0 * s } else { 50.0 * s };
            return if horizontal {
                (total_m, cross, 0, false)
            } else {
                (cross, total_m, 0, false)
            };
        }
        let widths_full = if ink == Ink::Cover {
            0.0
        } else {
            div_m + 3.0 * w_m + 2.0 * w_gap + 4.0 * s + size_pill_main
        };
        let widths_compact = if ink == Ink::Cover { 0.0 } else { div_m + size_pill_main };

        let color_len = |n: usize| -> f32 {
            if ink == Ink::Eraser {
                0.0
            } else {
                div_m + n as f32 * (sw_m + sw_gap) + wheel_m
            }
        };

        let mut chosen_sw = 0usize;
        let mut show_dots = false;
        let mut total_m = base_m + color_len(0) + widths_compact;

        let candidates: &[(usize, bool)] = if ink == Ink::Eraser {
            &[(0, true), (0, false)]
        } else if ink == Ink::Cover {
            &[(5, false), (3, false), (1, false), (0, false)]
        } else {
            &[(5, true), (3, true), (1, true), (0, true), (0, false)]
        };
        for &(n, dots) in candidates {
            let m = base_m + color_len(n) + if dots { widths_full } else { widths_compact };
            if m <= avail_main {
                chosen_sw = n;
                show_dots = dots;
                total_m = m;
                break;
            }
        }

        let cross = if horizontal { 48.0 * s } else { 50.0 * s };
        if horizontal {
            (total_m, cross, chosen_sw, show_dots)
        } else {
            (cross, total_m, chosen_sw, show_dots)
        }
    }

    /// Calcula el rectángulo `(x, y)` acoplado de la paleta flotante para un borde dado.
    #[allow(clippy::too_many_arguments)]
    fn dock_origin(
        dock: Dock,
        pw: f32,
        ph: f32,
        wf: f32,
        hf: f32,
        bar: f32,
        bottom: f32,
        sidebar_x: f32,
        s: f32,
    ) -> (f32, f32) {
        let margin_edge = 10.0 * s;
        let margin_bot = 14.0 * s;
        let avail_w = (wf - sidebar_x).max(pw);
        let avail_h = (hf - bottom - bar).max(ph);
        let (x, y) = match dock {
            Dock::Top => (sidebar_x + (avail_w - pw) * 0.5, bar + margin_edge),
            Dock::Bottom => (sidebar_x + (avail_w - pw) * 0.5, hf - bottom - ph - margin_bot),
            Dock::Left => (sidebar_x + margin_edge, bar + (avail_h - ph) * 0.5),
            Dock::Right => (wf - pw - margin_edge, bar + (avail_h - ph) * 0.5),
        };
        let min_x = sidebar_x + 6.0 * s;
        let max_x = (wf - pw - 6.0 * s).max(min_x);
        let min_y = bar + 6.0 * s;
        let max_y = (hf - bottom - ph - 6.0 * s).max(min_y);
        (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
    }

    /// Determina el borde de acoplamiento más cercano al puntero `(x, y)`.
    fn nearest_dock(&self, x: f64, y: f64) -> Dock {
        let left_edge = if self.sidebar_open { self.sidebar_width } else { 0.0 };
        let top_edge = self.bar_height();
        let bot_edge = (self.height - self.bottom_inset).max(top_edge + 1.0);
        let avail_w = (self.width - left_edge).max(1.0);
        let avail_h = (bot_edge - top_edge).max(1.0);

        let d_top = ((y - top_edge) / avail_h).clamp(0.0, 1.0);
        let d_bot = ((bot_edge - y) / avail_h).clamp(0.0, 1.0);
        let d_left = ((x - left_edge) / avail_w).clamp(0.0, 1.0);
        let d_right = ((self.width - x) / avail_w).clamp(0.0, 1.0);

        let mut best = (d_top, Dock::Top);
        for cand in [(d_bot, Dock::Bottom), (d_left, Dock::Left), (d_right, Dock::Right)] {
            if cand.0 < best.0 {
                best = cand;
            }
        }
        best.1
    }

    /// Pinta la barra flotante de herramientas (arrastrable a arriba, abajo, izquierda o derecha)
    /// con Bolígrafo, Subrayador, Borrador, colores HEX, grosores y Deshacer.
    fn paint_palette(&mut self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        self.palette_rect = None;
        self.palette_handle_rect = None;
        self.palette_buttons.clear();

        let s = self.scale as f32;
        let wf = w as f32;
        let hf = h as f32;
        let bar_f = bar as f32;
        let bottom_f = self.bottom_inset as f32;
        let sidebar_x = if self.sidebar_open { self.sidebar_width as f32 } else { 0.0 };

        let can_undo = self.viewer.as_ref().is_some_and(|v| v.can_undo());
        let can_redo = self.viewer.as_ref().is_some_and(|v| v.can_redo());
        let ink = self.ink;
        let color_open = matches!(self.popover, Some(Popover::Color { .. }));
        let size_open = matches!(self.popover, Some(Popover::Size));
        let active_col = self.active_color_u32();
        let (cur_w, w_min, w_max) = self.active_width_info();
        let pen_col = self.pen_palette[self.pen_color];
        let hl_col = self.hl_palette[self.hl_color];
        let cover_col = self.cover_palette[self.cover_color];
        let palette = match ink {
            Ink::Highlighter => self.hl_palette,
            Ink::Cover => self.cover_palette,
            _ => self.pen_palette,
        };
        let sel_col = match ink {
            Ink::Highlighter => self.hl_color,
            Ink::Cover => self.cover_color,
            _ => self.pen_color,
        };
        let (w_presets, sel_w) = {
            let (p, i) = self.active_width_presets();
            (*p, i)
        };

        let Some(t) = self.text.as_mut() else { return };
        let size_label = format!("{:.0}", cur_w.round());
        let ssz = 12.0 * s;
        let slw = t.width(&size_label, ssz);
        let has_clip = self.lasso_clip.is_some();
        let paste_label = visor_core::i18n::pick("Paste", "Pegar", "Einfügen", "Coller", "Colar", "Incolla");
        let plw = t.width(paste_label, ssz);

        let horiz = self.dock.is_horizontal();
        let size_pill_main = if horiz { (slw + 16.0 * s).max(34.0 * s) } else { 28.0 * s };
        let paste_pill_main = if ink == Ink::Lasso && has_clip {
            if horiz { (plw + 20.0 * s).max(52.0 * s) } else { 32.0 * s }
        } else {
            0.0
        };
        let avail_main = if horiz {
            (wf - sidebar_x - 20.0 * s).max(200.0 * s)
        } else {
            (hf - bottom_f - bar_f - 20.0 * s).max(200.0 * s)
        };

        let (pw, ph, n_swatches, show_dots) =
            Self::palette_metrics(horiz, avail_main, ink, s, size_pill_main, paste_pill_main);

        let mut cv = Canvas { px: buf, w, h };

        // Si el usuario está arrastrando la paleta, dibujamos una zona guía translúcida en el borde destino.
        let (px, py) = if let Some(drag) = self.palette_drag.as_ref().filter(|d| d.dragging) {
            let prev_h = drag.preview.is_horizontal();
            let prev_pill_main = if prev_h { (slw + 16.0 * s).max(34.0 * s) } else { 28.0 * s };
            let prev_paste_main = if ink == Ink::Lasso && has_clip {
                if prev_h { (plw + 20.0 * s).max(52.0 * s) } else { 32.0 * s }
            } else {
                0.0
            };
            let prev_avail = if prev_h {
                (wf - sidebar_x - 20.0 * s).max(200.0 * s)
            } else {
                (hf - bottom_f - bar_f - 20.0 * s).max(200.0 * s)
            };
            let (gpw, gph, _, _) =
                Self::palette_metrics(prev_h, prev_avail, ink, s, prev_pill_main, prev_paste_main);
            let (gx, gy) = Self::dock_origin(drag.preview, gpw, gph, wf, hf, bar_f, bottom_f, sidebar_x, s);
            fill_rrect(&mut cv, gx, gy, gpw, gph, 16.0 * s, ACCENT, 45);
            stroke_rrect(&mut cv, gx, gy, gpw, gph, 16.0 * s, (2.0 * s).max(1.5), ACCENT, 200);

            let dx = (drag.cur_x - drag.grab_x) as f32;
            let dy = (drag.cur_y - drag.grab_y) as f32;
            let x = dx.clamp(4.0 * s, (wf - pw - 4.0 * s).max(4.0 * s));
            let y = dy.clamp(bar_f + 4.0 * s, (hf - bottom_f - ph - 4.0 * s).max(bar_f + 4.0 * s));
            (x, y)
        } else {
            Self::dock_origin(self.dock, pw, ph, wf, hf, bar_f, bottom_f, sidebar_x, s)
        };

        let radius = 16.0 * s;
        fill_rrect(&mut cv, px, py, pw, ph, radius, TOOL_BAR_BG(), 255);
        stroke_rrect(&mut cv, px, py, pw, ph, radius, (1.1 * s).max(1.0), BORDER(), 255);
        self.palette_rect = Some([px as f64, py as f64, (px + pw) as f64, (py + ph) as f64]);

        // Colocación uniforme a lo largo del eje principal (horizontal o vertical).
        let pad_m = 8.0 * s;
        let handle_m = 22.0 * s;
        let handle_gap = 6.0 * s;
        let tool_m = 36.0 * s;
        let tool_gap = 4.0 * s;
        let div_m = 15.0 * s;
        let sw_m = 28.0 * s;
        let sw_gap = 3.0 * s;
        let wheel_m = 30.0 * s;
        let w_m = 28.0 * s;
        let w_gap = 3.0 * s;
        let undo_m = 34.0 * s;

        let cross_center = if horiz { py + ph * 0.5 } else { px + pw * 0.5 };
        let mut cursor = (if horiz { px } else { py }) + pad_m;

        let item_rect = |pos: f32, main_len: f32, cross_len: f32| -> (f32, f32, f32, f32) {
            if horiz {
                (pos, cross_center - cross_len * 0.5, main_len, cross_len)
            } else {
                (cross_center - cross_len * 0.5, pos, cross_len, main_len)
            }
        };
        let draw_div = |cv: &mut Canvas, pos: f32| {
            let line_t = (1.0 * s).max(1.0);
            let span = 24.0 * s;
            if horiz {
                let x = pos + div_m * 0.5;
                cv.fill(
                    x as i32,
                    (cross_center - span * 0.5) as i32,
                    (x + line_t) as i32,
                    (cross_center + span * 0.5) as i32,
                    BORDER(),
                );
            } else {
                let y = pos + div_m * 0.5;
                cv.fill(
                    (cross_center - span * 0.5) as i32,
                    y as i32,
                    (cross_center + span * 0.5) as i32,
                    (y + line_t) as i32,
                    BORDER(),
                );
            }
        };

        // 0. Asa de arrastre (6 puntos discretos).
        let (hx, hy, hw, hh) = item_rect(cursor, handle_m, 36.0 * s);
        icon_grip(&mut cv, hx + hw * 0.5, hy + hh * 0.5, s, TEXT_SECONDARY(), horiz);
        self.palette_handle_rect = if horiz {
            Some([px as f64, py as f64, (cursor + handle_m + handle_gap * 0.5) as f64, (py + ph) as f64])
        } else {
            Some([px as f64, py as f64, (px + pw) as f64, (cursor + handle_m + handle_gap * 0.5) as f64])
        };
        cursor += handle_m + handle_gap;

        // 1. Tools: Pen, Highlighter, Text, Filled Cover Rectangle, Lasso, Eraser.
        for tool in [Ink::Pen, Ink::Highlighter, Ink::Text, Ink::Cover, Ink::Shape, Ink::Lasso, Ink::Eraser] {
            let active = ink == tool;
            let (bx, by, bw, bh) = item_rect(cursor, tool_m, 36.0 * s);
            fill_rrect(
                &mut cv,
                bx,
                by,
                bw,
                bh,
                10.0 * s,
                if active { ACCENT_SOFT } else { SURFACE_ALT() },
                if active { 255 } else { 170 },
            );
            if active {
                stroke_rrect(&mut cv, bx, by, bw, bh, 10.0 * s, (1.5 * s).max(1.0), ACCENT, 255);
            }
            let col = if active { TEXT_PRIMARY() } else { TEXT_SECONDARY() };
            match tool {
                Ink::Pen => icon_pen(&mut cv, bx + bw * 0.5, by + bh * 0.5, s, col, pen_col),
                Ink::Highlighter => icon_highlighter(&mut cv, bx + bw * 0.5, by + bh * 0.5, s, col, hl_col),
                Ink::Text => icon_text(&mut cv, bx + bw * 0.5, by + bh * 0.5, s, col, pen_col),
                Ink::Cover => icon_cover(&mut cv, bx + bw * 0.5, by + bh * 0.5, s, col, cover_col),
                Ink::Lasso => icon_lasso(&mut cv, bx + bw * 0.5, by + bh * 0.5, s, col),
                Ink::Eraser => icon_eraser(&mut cv, bx + bw * 0.5, by + bh * 0.5, s, col),
                Ink::Shape => icon_shape(&mut cv, bx + bw * 0.5, by + bh * 0.5, s, col, self.shape_kind),
            }
            self.palette_buttons
                .push((Button::Tool(tool), [bx as f64, by as f64, (bx + bw) as f64, (by + bh) as f64]));
            cursor += tool_m + tool_gap;
        }
        cursor -= tool_gap;

        if ink == Ink::Lasso {
            if paste_pill_main > 0.0 {
                draw_div(&mut cv, cursor);
                cursor += div_m;
                let (px_b, py_b, pw_b, ph_b) = item_rect(cursor, paste_pill_main, if horiz { 32.0 * s } else { 36.0 * s });
                let pr = 9.0 * s;
                fill_rrect(&mut cv, px_b, py_b, pw_b, ph_b, pr, ACCENT_SOFT, 255);
                stroke_rrect(&mut cv, px_b, py_b, pw_b, ph_b, pr, (1.3 * s).max(1.0), ACCENT, 255);
                let lbl = if horiz { paste_label } else { "P" };
                let lw = t.width(lbl, ssz);
                t.draw(&mut cv, px_b + (pw_b - lw) * 0.5, py_b + ph_b * 0.5 + ssz * 0.35, lbl, ssz, TEXT_PRIMARY());
                self.palette_buttons
                    .push((Button::Paste, [px_b as f64, py_b as f64, (px_b + pw_b) as f64, (py_b + ph_b) as f64]));
                cursor += paste_pill_main;
            }
        } else {
            // 2. Colores predeterminados + rueda HEX (para bolígrafo, subrayador y texto).
            if ink != Ink::Eraser {
                draw_div(&mut cv, cursor);
                cursor += div_m;

                for k in 0..n_swatches {
                    let (bx, by, bw, bh) = item_rect(cursor, sw_m, 34.0 * s);
                    let cx = bx + bw * 0.5;
                    let cy = by + bh * 0.5;
                    let selected = k == sel_col;
                    let r = if selected { 10.5 * s } else { 8.8 * s };
                    if selected {
                        stroke_circle(&mut cv, cx, cy, r + 2.4 * s, (1.9 * s).max(1.4), 0xFFFFFF, 240);
                    }
                    fill_circle(&mut cv, cx, cy, r, palette[k], 255);
                    stroke_circle(&mut cv, cx, cy, r, (1.0 * s).max(1.0), 0xFFFFFF, if selected { 90 } else { 65 });
                    self.palette_buttons
                        .push((Button::Color(k), [bx as f64, by as f64, (bx + bw) as f64, (by + bh) as f64]));
                    cursor += sw_m + sw_gap;
                }
                // Botón rueda cromática / código HEX.
                let (wx, wy, ww, wh) = item_rect(cursor, wheel_m, 34.0 * s);
                if color_open {
                    fill_rrect(&mut cv, wx, wy, ww, wh, 9.0 * s, ACCENT_SOFT, 255);
                    stroke_rrect(&mut cv, wx, wy, ww, wh, 9.0 * s, (1.4 * s).max(1.0), ACCENT, 255);
                }
                icon_color_wheel(&mut cv, wx + ww * 0.5, wy + wh * 0.5, 10.0 * s);
                fill_circle(&mut cv, wx + ww * 0.5, wy + wh * 0.5, 4.0 * s, active_col, 255);
                self.palette_buttons
                    .push((Button::ColorPicker, [wx as f64, wy as f64, (wx + ww) as f64, (wy + wh) as f64]));
                cursor += wheel_m;
            }

            // 3. Width presets + size pill (skipped for solid Cover rectangles).
            if ink != Ink::Cover {
                draw_div(&mut cv, cursor);
                cursor += div_m;

                if show_dots {
                    for k in 0..3 {
                        let active = k == sel_w;
                        let (bx, by, bw, bh) = item_rect(cursor, w_m, 32.0 * s);
                        fill_rrect(
                            &mut cv,
                            bx,
                            by,
                            bw,
                            bh,
                            9.0 * s,
                            if active { ACCENT_SOFT } else { SURFACE_ALT() },
                            if active { 255 } else { 140 },
                        );
                        if active {
                            stroke_rrect(&mut cv, bx, by, bw, bh, 9.0 * s, (1.3 * s).max(1.0), ACCENT, 255);
                        }
                        let frac = ((w_presets[k] - w_min) / (w_max - w_min).max(1.0)).clamp(0.0, 1.0) as f32;
                        let dot_r = (2.8 + frac * 6.0) * s;
                        let cx = bx + bw * 0.5;
                        let cy = by + bh * 0.5;
                        if ink == Ink::Eraser {
                            stroke_circle(&mut cv, cx, cy, dot_r, (1.7 * s).max(1.2), if active { TEXT_PRIMARY() } else { TEXT_SECONDARY() }, 255);
                        } else {
                            fill_circle(&mut cv, cx, cy, dot_r, if active { TEXT_PRIMARY() } else { TEXT_SECONDARY() }, 255);
                        }
                        self.palette_buttons
                            .push((Button::Width(k), [bx as f64, by as f64, (bx + bw) as f64, (by + bh) as f64]));
                        cursor += w_m + w_gap;
                    }
                    cursor += 1.0 * s;
                }

                let (sx, sy, sw_p, sh_p) = item_rect(cursor, size_pill_main, if horiz { 30.0 * s } else { 36.0 * s });
                let pr = sw_p.min(sh_p) * 0.5;
                fill_rrect(&mut cv, sx, sy, sw_p, sh_p, pr, if size_open { ACCENT_SOFT } else { SURFACE_ALT() }, 255);
                if size_open {
                    stroke_rrect(&mut cv, sx, sy, sw_p, sh_p, pr, (1.3 * s).max(1.0), ACCENT, 255);
                }
                t.draw(&mut cv, sx + (sw_p - slw) * 0.5, sy + sh_p * 0.5 + ssz * 0.35, &size_label, ssz, TEXT_PRIMARY());
                self.palette_buttons
                    .push((Button::WidthPicker, [sx as f64, sy as f64, (sx + sw_p) as f64, (sy + sh_p) as f64]));
                cursor += size_pill_main;
            }
        }

        // 4. Deshacer y Rehacer integrados en la paleta de herramientas.
        draw_div(&mut cv, cursor);
        cursor += div_m;

        let (ux, uy, uw, uh) = item_rect(cursor, undo_m, 36.0 * s);
        fill_rrect(&mut cv, ux, uy, uw, uh, 10.0 * s, SURFACE_ALT(), if can_undo { 255 } else { 130 });
        icon_undo(&mut cv, ux + uw * 0.5, uy + uh * 0.5, s, if can_undo { TEXT_PRIMARY() } else { TEXT_DISABLED() });
        self.palette_buttons
            .push((Button::Undo, [ux as f64, uy as f64, (ux + uw) as f64, (uy + uh) as f64]));
        cursor += undo_m + 4.0 * s;

        let (rx, ry, rw, rh) = item_rect(cursor, undo_m, 36.0 * s);
        fill_rrect(&mut cv, rx, ry, rw, rh, 10.0 * s, SURFACE_ALT(), if can_redo { 255 } else { 130 });
        icon_redo(&mut cv, rx + rw * 0.5, ry + rh * 0.5, s, if can_redo { TEXT_PRIMARY() } else { TEXT_DISABLED() });
        self.palette_buttons
            .push((Button::Redo, [rx as f64, ry as f64, (rx + rw) as f64, (ry + rh) as f64]));
        cursor += undo_m;

        // 5. Interruptor «el dedo dibuja» (Lápiz/Marcador/Goma; Cover ya funciona
        // así sin esto). Útil en teléfonos sin lápiz óptico.
        draw_div(&mut cv, cursor);
        cursor += div_m;
        let (fx, fy, fw, fh) = item_rect(cursor, undo_m, 36.0 * s);
        fill_rrect(&mut cv, fx, fy, fw, fh, 10.0 * s, if self.finger_draw { ACCENT_SOFT } else { SURFACE_ALT() }, 255);
        if self.finger_draw {
            stroke_rrect(&mut cv, fx, fy, fw, fh, 10.0 * s, (1.4 * s).max(1.0), ACCENT, 255);
        }
        let (fcx, fcy) = (fx + fw * 0.5, fy + fh * 0.5);
        let fc = if self.finger_draw { ACCENT } else { TEXT_PRIMARY() };
        if self.finger_draw {
            fill_circle(&mut cv, fcx, fcy, 7.0 * s, fc, 255);
            draw_line(&mut cv, fcx - 3.2 * s, fcy, fcx - 0.6 * s, fcy + 2.6 * s, (1.6 * s).max(1.0), 0xFFFFFF, 255);
            draw_line(&mut cv, fcx - 0.6 * s, fcy + 2.6 * s, fcx + 3.6 * s, fcy - 3.0 * s, (1.6 * s).max(1.0), 0xFFFFFF, 255);
        } else {
            stroke_circle(&mut cv, fcx, fcy, 7.0 * s, (1.4 * s).max(1.0), fc, 255);
        }
        self.palette_buttons
            .push((Button::ToggleFingerDraw, [fx as f64, fy as f64, (fx + fw) as f64, (fy + fh) as f64]));
    }

    // ------------------------------------------------------------------
    // Popovers flotantes: Selector de color (HSV + HEX) y Grosor
    // ------------------------------------------------------------------

    /// Coloca un popover flotante junto a la barra de herramientas según el borde acoplado.
    fn popover_origin(&self, pw: f32, ph: f32, wf: f32, hf: f32, bar: f32) -> (f32, f32) {
        let s = self.scale as f32;
        let bottom = self.bottom_inset as f32;
        let pad = 10.0 * s;
        let gap = 10.0 * s;
        let (x, y) = if let Some(pr) = self.palette_rect {
            let (px0, py0, px1, py1) = (pr[0] as f32, pr[1] as f32, pr[2] as f32, pr[3] as f32);
            let pcx = (px0 + px1) * 0.5;
            let pcy = (py0 + py1) * 0.5;
            match self.dock {
                Dock::Top => (pcx - pw * 0.5, py1 + gap),
                Dock::Bottom => (pcx - pw * 0.5, py0 - ph - gap),
                Dock::Left => (px1 + gap, pcy - ph * 0.5),
                Dock::Right => (px0 - pw - gap, pcy - ph * 0.5),
            }
        } else {
            ((wf - pw) * 0.5, bar + gap)
        };
        let min_x = pad;
        let max_x = (wf - pw - pad).max(min_x);
        let min_y = bar + 6.0 * s;
        let max_y = (hf - bottom - ph - pad).max(min_y);
        (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
    }

    fn paint_popover(&mut self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        self.popover_rect = None;
        self.popover_hits.clear();
        self.sv_rect = None;
        self.hue_rect = None;
        self.slider_rect = None;
        self.sig_pad_rect = None;
        let Some(pop) = self.popover.clone() else { return };
        let s = self.scale as f32;
        let wf = w as f32;
        let hf = h as f32;
        let active_col = self.active_color_u32();
        let (cur_w, w_min, w_max) = self.active_width_info();
        let ink = self.ink;
        let straight_hl = self.straight_highlight;
        let cur_page_idx = self.viewer.as_ref().map(|v| v.current_page()).unwrap_or(0);
        let cur_page = cur_page_idx + 1;
        let total_pages = self.viewer.as_ref().map(|v| v.page_count()).unwrap_or(1);
        let confirm_del_page = total_pages > 1 && self.confirm_delete_page == Some(cur_page_idx);
        let page_btn = self.page_btn_rect;
        let bottom_inset = self.bottom_inset as f32;
        let (presets, sel_w) = {
            let (p, i) = self.active_width_presets();
            (*p, i)
        };
        let pop_origin = |pw: f32, ph: f32| self.popover_origin(pw, ph, wf, hf, bar as f32);
        let color_origin = pop_origin(
            (324.0 * s).min(wf - 20.0 * s),
            14.0 * s + 24.0 * s + 8.0 * s + 104.0 * s + 10.0 * s + 20.0 * s + 12.0 * s + 26.0 * s + 12.0 * s + 32.0 * s + 10.0 * s + 60.0 * s + 5.0 * s + 14.0 * s,
        );
        let size_extra = if ink == Ink::Highlighter { 12.0 * s + 34.0 * s } else { 0.0 };
        let size_origin = pop_origin(
            (296.0 * s).min(wf - 20.0 * s),
            16.0 * s + 24.0 * s + 10.0 * s + 54.0 * s + 12.0 * s + 28.0 * s + 12.0 * s + 34.0 * s + size_extra + 16.0 * s,
        );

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
                let (px, py) = color_origin;

                fill_rrect(&mut cv, px, py, pw, ph, 14.0 * s, POPOVER_BG(), 255);
                stroke_rrect(&mut cv, px, py, pw, ph, 14.0 * s, (1.2 * s).max(1.0), BORDER(), 255);
                self.popover_rect = Some([px as f64, py as f64, (px + pw) as f64, (py + ph) as f64]);

                // Título + botón cerrar.
                let mut y = py + pad;
                let title = match ink {
                    Ink::Highlighter => visor_core::i18n::pick("Highlighter color", "Color de subrayador", "Markerfarbe", "Couleur du surligneur", "Cor do marca-texto", "Colore evidenziatore"),
                    Ink::Text => visor_core::i18n::pick("Text color", "Color del texto", "Textfarbe", "Couleur du texte", "Cor do texto", "Colore testo"),
                    Ink::Cover => visor_core::i18n::pick("Fill color", "Color de relleno", "Füllfarbe", "Couleur de remplissage", "Cor de preenchimento", "Colore riempimento"),
                    _ => visor_core::i18n::pick("Pen color", "Color de bolígrafo", "Stiftfarbe", "Couleur du stylo", "Cor da caneta", "Colore penna"),
                };
                bold.draw(&mut cv, px + pad, y + 16.0 * s, title, 14.5 * s, TEXT_PRIMARY());
                let cs = 24.0 * s;
                let cx0 = px + pw - pad - cs;
                fill_rrect(&mut cv, cx0, y, cs, cs, cs * 0.5, SURFACE_ALT(), 255);
                icon_close(&mut cv, cx0 + cs * 0.5, y + cs * 0.5, s * 0.78, TEXT_SECONDARY());
                self.popover_hits.push((PopHit::Close, [cx0 as f64, y as f64, (cx0 + cs) as f64, (y + cs) as f64]));
                y += 24.0 * s + 8.0 * s;

                // Cuadrado SV (saturación × brillo).
                let sx = px + pad;
                draw_sv_square(&mut cv, sx, y, inner_w, sv_h, hue);
                stroke_rrect(&mut cv, sx, y, inner_w, sv_h, 4.0 * s, (1.0 * s).max(1.0), BORDER(), 220);
                let hx = sx + sat.clamp(0.0, 1.0) * inner_w;
                let hy = y + (1.0 - val.clamp(0.0, 1.0)) * sv_h;
                stroke_circle(&mut cv, hx, hy, 7.5 * s, (2.2 * s).max(1.5), 0xFFFFFF, 255);
                stroke_circle(&mut cv, hx, hy, 9.0 * s, (1.0 * s).max(1.0), 0x000000, 160);
                self.sv_rect = Some([sx as f64, y as f64, (sx + inner_w) as f64, (y + sv_h) as f64]);
                y += sv_h + 10.0 * s;

                // Barra de tono (Hue).
                draw_hue_bar(&mut cv, sx, y, inner_w, hue_h);
                stroke_rrect(&mut cv, sx, y, inner_w, hue_h, 4.0 * s, (1.0 * s).max(1.0), BORDER(), 200);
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
                fill_rrect(&mut cv, fld_x, y, fld_w, hex_row_h, 8.0 * s, TOP_BAR_BG(), 255);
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
                bold.draw(&mut cv, fld_x + 12.0 * s, y + hex_row_h * 0.5 + hsz * 0.35, &hlabel, hsz, TEXT_PRIMARY());

                let clr_x = fld_x + fld_w + 6.0 * s;
                fill_rrect(&mut cv, clr_x, y, clr_w, hex_row_h, 8.0 * s, SURFACE_ALT(), 255);
                let clw = t.width("C", 13.5 * s);
                t.draw(&mut cv, clr_x + (clr_w - clw) * 0.5, y + hex_row_h * 0.5 + 13.5 * s * 0.35, "C", 13.5 * s, TEXT_SECONDARY());
                self.popover_hits.push((PopHit::HexClear, [clr_x as f64, y as f64, (clr_x + clr_w) as f64, (y + hex_row_h) as f64]));

                let bk_x = clr_x + clr_w + 6.0 * s;
                fill_rrect(&mut cv, bk_x, y, bk_w, hex_row_h, 8.0 * s, SURFACE_ALT(), 255);
                let blw = t.width("←", 15.0 * s);
                t.draw(&mut cv, bk_x + (bk_w - blw) * 0.5, y + hex_row_h * 0.5 + 15.0 * s * 0.35, "←", 15.0 * s, TEXT_PRIMARY());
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
                        fill_rrect(&mut cv, kx, ky, kw, key_h, 7.0 * s, SURFACE_ALT(), 255);
                        let mut tmp = [0u8; 4];
                        let s_ch = ch.encode_utf8(&mut tmp);
                        let lw = bold.width(s_ch, ksz);
                        bold.draw(&mut cv, kx + (kw - lw) * 0.5, ky + key_h * 0.5 + ksz * 0.35, s_ch, ksz, TEXT_PRIMARY());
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
                let ph = pad + 24.0 * s + 10.0 * s + preview_h + 12.0 * s + slider_h + 12.0 * s + presets_h + size_extra + pad;
                let (px, py) = size_origin;

                fill_rrect(&mut cv, px, py, pw, ph, 14.0 * s, POPOVER_BG(), 255);
                stroke_rrect(&mut cv, px, py, pw, ph, 14.0 * s, (1.2 * s).max(1.0), BORDER(), 255);
                self.popover_rect = Some([px as f64, py as f64, (px + pw) as f64, (py + ph) as f64]);

                let mut y = py + pad;
                let title = match ink {
                    Ink::Pen | Ink::Lasso | Ink::Cover | Ink::Shape => visor_core::i18n::pick("Pen width", "Grosor del bolígrafo", "Stiftstärke", "Épaisseur du stylo", "Espessura da caneta", "Spessore penna"),
                    Ink::Highlighter => visor_core::i18n::pick("Highlighter width", "Grosor del subrayador", "Markerbreite", "Épaisseur du surligneur", "Espessura do marca-texto", "Spessore evidenziatore"),
                    Ink::Text => visor_core::i18n::pick("Text size", "Tamaño del texto", "Textgröße", "Taille du texte", "Tamanho do texto", "Dimensione testo"),
                    Ink::Eraser => visor_core::i18n::pick("Eraser size", "Grosor del borrador", "Radierergröße", "Taille de la gomme", "Tamanho da borracha", "Dimensione gomma"),
                };
                bold.draw(&mut cv, px + pad, y + 16.0 * s, title, 14.5 * s, TEXT_PRIMARY());
                let unit = if ink == Ink::Text { "pt" } else { "px" };
                let val_txt = format!("{:.1} {unit}", cur_w);
                let vsz = 13.5 * s;
                let vw = t.width(&val_txt, vsz);
                t.draw(&mut cv, px + pw - pad - 34.0 * s - vw, y + 16.0 * s, &val_txt, vsz, ACCENT);
                let cs = 24.0 * s;
                let cx0 = px + pw - pad - cs;
                fill_rrect(&mut cv, cx0, y, cs, cs, cs * 0.5, SURFACE_ALT(), 255);
                icon_close(&mut cv, cx0 + cs * 0.5, y + cs * 0.5, s * 0.78, TEXT_SECONDARY());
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
                } else if ink == Ink::Text {
                    let sample = "Aa Bb 123";
                    let fsz = (cur_w as f32 * s).clamp(11.0 * s, preview_h * 0.72);
                    let sw_t = t.width(sample, fsz);
                    t.draw(&mut cv, sx + (inner_w - sw_t) * 0.5, pcy + fsz * 0.35, sample, fsz, active_col);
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
                fill_rrect(&mut cv, sx, ty, inner_w, track_h, track_h * 0.5, SURFACE_ALT(), 255);
                fill_rrect(&mut cv, sx, ty, (inner_w * frac).max(track_h), track_h, track_h * 0.5, ACCENT, 255);
                let kx = sx + frac * inner_w;
                fill_circle(&mut cv, kx, y + slider_h * 0.5, 11.0 * s, 0xFFFFFF, 255);
                stroke_circle(&mut cv, kx, y + slider_h * 0.5, 11.0 * s, (2.0 * s).max(1.5), ACCENT, 255);
                self.slider_rect = Some([sx as f64, y as f64, (sx + inner_w) as f64, (y + slider_h) as f64]);
                y += slider_h + 12.0 * s;

                // 3 accesos rápidos.
                let gap = 8.0 * s;
                let bw = (inner_w - 2.0 * gap) / 3.0;
                let names = if ink == Ink::Text {
                    [
                        visor_core::i18n::pick("Small", "Chico", "Klein", "Petit", "Pequeno", "Piccolo"),
                        visor_core::i18n::pick("Medium", "Medio", "Mittel", "Moyen", "Médio", "Medio"),
                        visor_core::i18n::pick("Large", "Grande", "Groß", "Grand", "Grande", "Grande"),
                    ]
                } else {
                    [
                        visor_core::i18n::pick("Fine", "Fino", "Fein", "Fin", "Fino", "Fine"),
                        visor_core::i18n::pick("Medium", "Medio", "Mittel", "Moyen", "Médio", "Medio"),
                        visor_core::i18n::pick("Thick", "Grueso", "Dick", "Épais", "Grosso", "Spesso"),
                    ]
                };
                for k in 0..3 {
                    let bx = sx + k as f32 * (bw + gap);
                    let active = k == sel_w;
                    fill_rrect(&mut cv, bx, y, bw, presets_h, 9.0 * s, if active { ACCENT_SOFT } else { SURFACE_ALT() }, 255);
                    if active {
                        stroke_rrect(&mut cv, bx, y, bw, presets_h, 9.0 * s, (1.3 * s).max(1.0), ACCENT, 255);
                    }
                    let txt = format!("{} ({:.0})", names[k], presets[k].round());
                    let sz = 12.0 * s;
                    let lw = t.width(&txt, sz);
                    t.draw(&mut cv, bx + (bw - lw) * 0.5, y + presets_h * 0.5 + sz * 0.35, &txt, sz, TEXT_PRIMARY());
                    self.popover_hits.push((PopHit::SizePreset(k), [bx as f64, y as f64, (bx + bw) as f64, (y + presets_h) as f64]));
                }
                if ink == Ink::Highlighter {
                    y += presets_h + 12.0 * s;
                    let row_h = 34.0 * s;
                    fill_rrect(&mut cv, sx, y, inner_w, row_h, 9.0 * s, SURFACE_ALT(), 210);
                    let lsz = 13.0 * s;
                    let straight_lbl = visor_core::i18n::pick("Straight highlight", "Subrayado recto", "Gerades Markieren", "Surlignage droit", "Realce reto", "Evidenziazione dritta");
                    t.draw(&mut cv, sx + 12.0 * s, y + row_h * 0.5 + lsz * 0.35, straight_lbl, lsz, TEXT_PRIMARY());
                    let pill_txt = if straight_hl {
                        visor_core::i18n::pick("On", "Activado", "Ein", "Activé", "Ativado", "Attivo")
                    } else {
                        visor_core::i18n::pick("Free", "Libre", "Frei", "Libre", "Livre", "Libero")
                    };
                    let psz = 12.0 * s;
                    let plw = bold.width(pill_txt, psz);
                    let p_w = (plw + 22.0 * s).max(74.0 * s);
                    let p_h = 24.0 * s;
                    let p_x = sx + inner_w - p_w - 6.0 * s;
                    let p_y = y + (row_h - p_h) * 0.5;
                    fill_rrect(
                        &mut cv,
                        p_x,
                        p_y,
                        p_w,
                        p_h,
                        p_h * 0.5,
                        if straight_hl { ACCENT } else { TOP_BAR_BG() },
                        255,
                    );
                    bold.draw(
                        &mut cv,
                        p_x + (p_w - plw) * 0.5,
                        p_y + p_h * 0.5 + psz * 0.35,
                        pill_txt,
                        psz,
                        if straight_hl { 0xFFFFFF } else { TEXT_SECONDARY() },
                    );
                    self.popover_hits.push((
                        PopHit::ToggleStraight,
                        [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64],
                    ));
                }
            }
            Popover::Page => {
                let pw = (284.0 * s).min(wf - 20.0 * s);
                let pad = 14.0 * s;
                let inner_w = pw - 2.0 * pad;
                let row_h = 52.0 * s;
                let row3_h = 38.0 * s;
                let gap = 8.0 * s;
                let ph = pad + 24.0 * s + 18.0 * s + 10.0 * s + row_h * 2.0 + gap * 2.0 + row3_h + pad;
                let anchor_x = page_btn.map(|r| r[0] as f32).unwrap_or(14.0 * s);
                let px = anchor_x.clamp(10.0 * s, (wf - pw - 10.0 * s).max(10.0 * s));
                let py = (bar as f32 + 8.0 * s).min((hf - bottom_inset - ph - 10.0 * s).max(bar as f32 + 6.0 * s));

                fill_rrect(&mut cv, px, py, pw, ph, 14.0 * s, POPOVER_BG(), 255);
                stroke_rrect(&mut cv, px, py, pw, ph, 14.0 * s, (1.2 * s).max(1.0), BORDER(), 255);
                self.popover_rect = Some([px as f64, py as f64, (px + pw) as f64, (py + ph) as f64]);

                let mut y = py + pad;
                let page_hdr = visor_core::i18n::pick("Page", "Página", "Seite", "Page", "Página", "Pagina");
                bold.draw(&mut cv, px + pad, y + 16.0 * s, page_hdr, 14.5 * s, TEXT_PRIMARY());
                let cs = 24.0 * s;
                let cx0 = px + pw - pad - cs;
                fill_rrect(&mut cv, cx0, y, cs, cs, cs * 0.5, SURFACE_ALT(), 255);
                icon_close(&mut cv, cx0 + cs * 0.5, y + cs * 0.5, s * 0.78, TEXT_SECONDARY());
                self.popover_hits.push((PopHit::Close, [cx0 as f64, y as f64, (cx0 + cs) as f64, (y + cs) as f64]));
                y += 24.0 * s;

                let ctx = match visor_core::i18n::current() {
                    visor_core::i18n::Lang::En => format!("Page {cur_page} of {total_pages}"),
                    visor_core::i18n::Lang::Es => format!("Página {cur_page} de {total_pages}"),
                    visor_core::i18n::Lang::De => format!("Seite {cur_page} von {total_pages}"),
                    visor_core::i18n::Lang::Fr => format!("Page {cur_page} sur {total_pages}"),
                    visor_core::i18n::Lang::Pt => format!("Página {cur_page} de {total_pages}"),
                    visor_core::i18n::Lang::It => format!("Pagina {cur_page} di {total_pages}"),
                };
                t.draw(&mut cv, px + pad, y + 12.0 * s, &ctx, 11.8 * s, TEXT_SECONDARY());
                y += 18.0 * s + 10.0 * s;

                // Option 1: Blank page.
                let sx = px + pad;
                fill_rrect(&mut cv, sx, y, inner_w, row_h, 11.0 * s, SURFACE_ALT(), 255);
                stroke_rrect(&mut cv, sx, y, inner_w, row_h, 11.0 * s, (1.0 * s).max(1.0), BORDER(), 180);
                let bs = 34.0 * s;
                let bx = sx + 10.0 * s;
                let by = y + (row_h - bs) * 0.5;
                fill_rrect(&mut cv, bx, by, bs, bs, 9.0 * s, ACCENT_SOFT, 255);
                icon_add_page(&mut cv, bx + bs * 0.5, by + bs * 0.5, s * 0.92, ACCENT);
                let tx = bx + bs + 12.0 * s;
                bold.draw(&mut cv, tx, y + 22.0 * s, visor_core::i18n::pick("Blank page", "Página en blanco", "Leere Seite", "Page vierge", "Página em branco", "Pagina vuota"), 13.8 * s, TEXT_PRIMARY());
                t.draw(&mut cv, tx, y + 40.0 * s, visor_core::i18n::pick("Insert new sheet after current", "Hoja nueva después de la actual", "Neue Seite nach aktueller einfügen", "Nouvelle page après l'actuelle", "Nova folha após a atual", "Nuovo foglio dopo quello attuale"), 11.5 * s, TEXT_SECONDARY());
                self.popover_hits.push((
                    PopHit::InsertBlankPage,
                    [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64],
                ));
                y += row_h + gap;

                // Option 2: Duplicate current page.
                fill_rrect(&mut cv, sx, y, inner_w, row_h, 11.0 * s, SURFACE_ALT(), 255);
                stroke_rrect(&mut cv, sx, y, inner_w, row_h, 11.0 * s, (1.0 * s).max(1.0), BORDER(), 180);
                let by2 = y + (row_h - bs) * 0.5;
                fill_rrect(&mut cv, bx, by2, bs, bs, 9.0 * s, TOP_BAR_BG(), 255);
                icon_duplicate_page(&mut cv, bx + bs * 0.5, by2 + bs * 0.5, s * 0.95, TEXT_PRIMARY());
                bold.draw(&mut cv, tx, y + 22.0 * s, visor_core::i18n::pick("Duplicate page", "Duplicar página", "Seite duplizieren", "Dupliquer la page", "Duplicar página", "Duplica pagina"), 13.8 * s, TEXT_PRIMARY());
                let dup_sub = match visor_core::i18n::current() {
                    visor_core::i18n::Lang::En => format!("Copies page {cur_page} as is"),
                    visor_core::i18n::Lang::Es => format!("Copia la página {cur_page} tal cual está"),
                    visor_core::i18n::Lang::De => format!("Kopiert Seite {cur_page} unverändert"),
                    visor_core::i18n::Lang::Fr => format!("Copie la page {cur_page} telle quelle"),
                    visor_core::i18n::Lang::Pt => format!("Copia a página {cur_page} como está"),
                    visor_core::i18n::Lang::It => format!("Copia la pagina {cur_page} com'è"),
                };
                t.draw(&mut cv, tx, y + 40.0 * s, &dup_sub, 11.5 * s, TEXT_SECONDARY());
                self.popover_hits.push((
                    PopHit::DuplicatePage,
                    [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64],
                ));
                y += row_h + gap;

                // Row 3: [↻ Rotate 90°] and [🗑 Delete / Delete?].
                let half_w = (inner_w - gap) * 0.5;
                let cy3 = y + row3_h * 0.5;
                fill_rrect(&mut cv, sx, y, half_w, row3_h, 10.0 * s, SURFACE_ALT(), 255);
                stroke_rrect(&mut cv, sx, y, half_w, row3_h, 10.0 * s, (1.0 * s).max(1.0), BORDER(), 180);
                icon_rotate_cw(&mut cv, sx + 18.0 * s, cy3, s * 0.82, TEXT_PRIMARY());
                t.draw(&mut cv, sx + 32.0 * s, cy3 + 4.5 * s, visor_core::i18n::pick("Rotate 90°", "Girar 90°", "Drehen 90°", "Pivoter 90°", "Girar 90°", "Ruota 90°"), 12.6 * s, TEXT_PRIMARY());
                self.popover_hits.push((
                    PopHit::RotatePage,
                    [sx as f64, y as f64, (sx + half_w) as f64, (y + row3_h) as f64],
                ));

                let dx = sx + half_w + gap;
                let can_del = total_pages > 1;
                fill_rrect(
                    &mut cv,
                    dx,
                    y,
                    half_w,
                    row3_h,
                    10.0 * s,
                    if confirm_del_page { DANGER } else { SURFACE_ALT() },
                    if can_del { 255 } else { 120 },
                );
                stroke_rrect(
                    &mut cv,
                    dx,
                    y,
                    half_w,
                    row3_h,
                    10.0 * s,
                    (1.0 * s).max(1.0),
                    if confirm_del_page { DANGER } else { BORDER() },
                    if can_del { 190 } else { 90 },
                );
                let del_col = if confirm_del_page {
                    0xFFFFFF
                } else if can_del {
                    DANGER
                } else {
                    TEXT_DISABLED()
                };
                icon_trash(&mut cv, dx + 18.0 * s, cy3, s * 0.8, del_col);
                let del_lbl = if confirm_del_page {
                    visor_core::i18n::pick("Delete?", "¿Eliminar?", "Löschen?", "Supprimer ?", "Excluir?", "Elimina?")
                } else {
                    visor_core::i18n::pick("Delete", "Eliminar", "Löschen", "Supprimer", "Excluir", "Elimina")
                };
                t.draw(&mut cv, dx + 32.0 * s, cy3 + 4.5 * s, del_lbl, 12.6 * s, del_col);
                self.popover_hits.push((
                    PopHit::DeletePage,
                    [dx as f64, y as f64, (dx + half_w) as f64, (y + row3_h) as f64],
                ));
            }
            Popover::MovePdf { path, targets } => {
                let pw = (340.0 * s).min(wf - 28.0 * s);
                let pad = 16.0 * s;
                let inner_w = pw - 2.0 * pad;
                let row_h = 44.0 * s;
                let gap = 8.0 * s;
                let max_shown = (((hf - bar as f32 - bottom_inset - 140.0 * s) / (row_h + gap)).floor() as usize).clamp(3, 9);
                let shown = targets.len().min(max_shown);
                let ph = pad + 26.0 * s + 18.0 * s + 12.0 * s + shown as f32 * row_h + shown.saturating_sub(1) as f32 * gap + pad;
                let px = ((wf - pw) * 0.5).max(12.0 * s);
                let py = (bar as f32 + ((hf - bar as f32 - bottom_inset - ph) * 0.5).max(12.0 * s))
                    .min((hf - bottom_inset - ph - 12.0 * s).max(bar as f32 + 8.0 * s));

                fill_rrect(&mut cv, px, py, pw, ph, 14.0 * s, POPOVER_BG(), 255);
                stroke_rrect(&mut cv, px, py, pw, ph, 14.0 * s, (1.2 * s).max(1.0), BORDER(), 255);
                self.popover_rect = Some([px as f64, py as f64, (px + pw) as f64, (py + ph) as f64]);

                let mut y = py + pad;
                let mv_hdr = visor_core::i18n::pick("Move to folder", "Mover a carpeta", "In Ordner verschieben", "Déplacer vers un dossier", "Mover para pasta", "Sposta in cartella");
                bold.draw(&mut cv, px + pad, y + 17.0 * s, mv_hdr, 15.0 * s, TEXT_PRIMARY());
                let cs = 24.0 * s;
                let cx0 = px + pw - pad - cs;
                fill_rrect(&mut cv, cx0, y, cs, cs, cs * 0.5, SURFACE_ALT(), 255);
                icon_close(&mut cv, cx0 + cs * 0.5, y + cs * 0.5, s * 0.78, TEXT_SECONDARY());
                self.popover_hits.push((PopHit::Close, [cx0 as f64, y as f64, (cx0 + cs) as f64, (y + cs) as f64]));
                y += 26.0 * s;

                let doc_name = path
                    .file_stem()
                    .map(|st| st.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Documento".into());
                let sub = t.fit(&doc_name, 12.0 * s, inner_w);
                t.draw(&mut cv, px + pad, y + 12.0 * s, &sub, 12.0 * s, TEXT_SECONDARY());
                y += 18.0 * s + 12.0 * s;

                let sx = px + pad;
                for (idx, (label, _)) in targets.iter().take(shown).enumerate() {
                    fill_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, SURFACE_ALT(), 255);
                    stroke_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, (1.0 * s).max(1.0), BORDER(), 180);
                    icon_folder(&mut cv, sx + 22.0 * s, y + row_h * 0.5, s * 0.78, 0xE8A93C);
                    let lbl = t.fit(label, 13.8 * s, inner_w - 54.0 * s);
                    t.draw(&mut cv, sx + 42.0 * s, y + row_h * 0.5 + 13.8 * s * 0.36, &lbl, 13.8 * s, TEXT_PRIMARY());
                    self.popover_hits.push((
                        PopHit::MoveTarget(idx),
                        [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64],
                    ));
                    y += row_h + gap;
                }
            }
            Popover::Lang => {
                let pw = (280.0 * s).min(wf - 24.0 * s);
                let pad = 16.0 * s;
                let inner_w = pw - 2.0 * pad;
                let row_h = 42.0 * s;
                let gap = 7.0 * s;
                let n = visor_core::i18n::Lang::ALL.len();
                let ph = pad + 26.0 * s + 10.0 * s + n as f32 * row_h + (n - 1) as f32 * gap + pad;
                let px = ((wf - pw) * 0.5).max(12.0 * s);
                let py = (bar as f32 + ((hf - bar as f32 - bottom_inset - ph) * 0.5).max(12.0 * s))
                    .min((hf - bottom_inset - ph - 12.0 * s).max(bar as f32 + 8.0 * s));

                fill_rrect(&mut cv, px, py, pw, ph, 14.0 * s, POPOVER_BG(), 255);
                stroke_rrect(&mut cv, px, py, pw, ph, 14.0 * s, (1.2 * s).max(1.0), BORDER(), 255);
                self.popover_rect = Some([px as f64, py as f64, (px + pw) as f64, (py + ph) as f64]);

                let mut y = py + pad;
                let hdr = visor_core::i18n::pick("Language", "Idioma", "Sprache", "Langue", "Idioma", "Lingua");
                bold.draw(&mut cv, px + pad, y + 17.0 * s, hdr, 15.0 * s, TEXT_PRIMARY());
                let cs = 24.0 * s;
                let cx0 = px + pw - pad - cs;
                fill_rrect(&mut cv, cx0, y, cs, cs, cs * 0.5, SURFACE_ALT(), 255);
                icon_close(&mut cv, cx0 + cs * 0.5, y + cs * 0.5, s * 0.78, TEXT_SECONDARY());
                self.popover_hits.push((PopHit::Close, [cx0 as f64, y as f64, (cx0 + cs) as f64, (y + cs) as f64]));
                y += 26.0 * s + 10.0 * s;

                let cur = visor_core::i18n::current();
                let sx = px + pad;
                for &lang in &visor_core::i18n::Lang::ALL {
                    let active = lang == cur;
                    fill_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, if active { ACCENT_SOFT } else { SURFACE_ALT() }, 255);
                    stroke_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, (1.1 * s).max(1.0), if active { ACCENT } else { BORDER() }, 210);
                    bold.draw(&mut cv, sx + 14.0 * s, y + row_h * 0.5 + 14.0 * s * 0.36, lang.native_name(), 14.0 * s, TEXT_PRIMARY());
                    let code = lang.code().to_ascii_uppercase();
                    let cw = t.width(&code, 12.0 * s);
                    t.draw(&mut cv, sx + inner_w - cw - 14.0 * s, y + row_h * 0.5 + 12.0 * s * 0.36, &code, 12.0 * s, if active { ACCENT } else { TEXT_SECONDARY() });
                    self.popover_hits.push((
                        PopHit::SetLang(lang),
                        [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64],
                    ));
                    y += row_h + gap;
                }
            }
            Popover::Menu => {
                let pw = (260.0 * s).min(wf - 24.0 * s);
                let pad = 16.0 * s;
                let inner_w = pw - 2.0 * pad;
                let row_h = 46.0 * s;
                let gap = 8.0 * s;
                let ph = pad + 26.0 * s + 10.0 * s + 5.0 * row_h + 4.0 * gap + pad;
                let px = 12.0 * s;
                let py = bar as f32 + 8.0 * s;

                fill_rrect(&mut cv, px, py, pw, ph, 14.0 * s, POPOVER_BG(), 255);
                stroke_rrect(&mut cv, px, py, pw, ph, 14.0 * s, (1.2 * s).max(1.0), BORDER(), 255);
                self.popover_rect = Some([px as f64, py as f64, (px + pw) as f64, (py + ph) as f64]);

                let mut y = py + pad;
                let hdr = visor_core::i18n::pick("Menu", "Menú", "Menü", "Menu", "Menu", "Menu");
                bold.draw(&mut cv, px + pad, y + 17.0 * s, hdr, 15.0 * s, TEXT_PRIMARY());
                let cs = 24.0 * s;
                let cx0 = px + pw - pad - cs;
                fill_rrect(&mut cv, cx0, y, cs, cs, cs * 0.5, SURFACE_ALT(), 255);
                icon_close(&mut cv, cx0 + cs * 0.5, y + cs * 0.5, s * 0.78, TEXT_SECONDARY());
                self.popover_hits.push((PopHit::Close, [cx0 as f64, y as f64, (cx0 + cs) as f64, (y + cs) as f64]));
                y += 26.0 * s + 10.0 * s;

                let sx = px + pad;
                let lang_label = visor_core::i18n::pick(
                    "Language",
                    "Idioma",
                    "Sprache",
                    "Langue",
                    "Idioma",
                    "Lingua",
                );
                fill_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, SURFACE_ALT(), 255);
                stroke_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, (1.1 * s).max(1.0), BORDER(), 210);
                bold.draw(&mut cv, sx + 14.0 * s, y + row_h * 0.5 + 14.0 * s * 0.36, lang_label, 14.0 * s, TEXT_PRIMARY());
                let cur_code = visor_core::i18n::current().code().to_ascii_uppercase();
                let cw = t.width(&cur_code, 12.0 * s);
                t.draw(&mut cv, sx + inner_w - cw - 14.0 * s, y + row_h * 0.5 + 12.0 * s * 0.36, &cur_code, 12.0 * s, TEXT_SECONDARY());
                self.popover_hits.push((PopHit::OpenLang, [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64]));
                y += row_h + gap;

                let theme_label = visor_core::i18n::pick(
                    "Light theme",
                    "Tema claro",
                    "Helles Design",
                    "Thème clair",
                    "Tema claro",
                    "Tema chiaro",
                );
                let light_on = ui_tablet::is_light_theme();
                fill_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, SURFACE_ALT(), 255);
                stroke_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, (1.1 * s).max(1.0), BORDER(), 210);
                bold.draw(&mut cv, sx + 14.0 * s, y + row_h * 0.5 + 14.0 * s * 0.36, theme_label, 14.0 * s, TEXT_PRIMARY());
                let sw_w = 44.0 * s;
                let sw_h = 24.0 * s;
                let swx = sx + inner_w - sw_w - 12.0 * s;
                let swy = y + (row_h - sw_h) * 0.5;
                fill_rrect(&mut cv, swx, swy, sw_w, sw_h, sw_h * 0.5, if light_on { ACCENT } else { BORDER() }, 255);
                let knob_r = sw_h * 0.5 - 2.5 * s;
                let knob_cx = if light_on { swx + sw_w - sw_h * 0.5 } else { swx + sw_h * 0.5 };
                fill_circle(&mut cv, knob_cx, swy + sw_h * 0.5, knob_r, 0xFFFFFF, 255);
                self.popover_hits.push((PopHit::ToggleLightTheme, [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64]));
                y += row_h + gap;

                let pin_label = visor_core::i18n::pick("App PIN", "PIN de la app", "App-PIN", "Code PIN de l'app", "PIN do app", "PIN dell'app");
                let has_pin = self.pin_hash.is_some();
                fill_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, SURFACE_ALT(), 255);
                stroke_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, (1.1 * s).max(1.0), BORDER(), 210);
                bold.draw(&mut cv, sx + 14.0 * s, y + row_h * 0.5 + 14.0 * s * 0.36, pin_label, 14.0 * s, TEXT_PRIMARY());
                let pin_sw_w = 44.0 * s;
                let pin_sw_h = 24.0 * s;
                let pin_swx = sx + inner_w - pin_sw_w - 12.0 * s;
                let pin_swy = y + (row_h - pin_sw_h) * 0.5;
                fill_rrect(&mut cv, pin_swx, pin_swy, pin_sw_w, pin_sw_h, pin_sw_h * 0.5, if has_pin { ACCENT } else { BORDER() }, 255);
                let pin_knob_r = pin_sw_h * 0.5 - 2.5 * s;
                let pin_knob_cx = if has_pin { pin_swx + pin_sw_w - pin_sw_h * 0.5 } else { pin_swx + pin_sw_h * 0.5 };
                fill_circle(&mut cv, pin_knob_cx, pin_swy + pin_sw_h * 0.5, pin_knob_r, 0xFFFFFF, 255);
                self.popover_hits.push((PopHit::ToggleAppPin, [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64]));
                y += row_h + gap;

                let lock_label = visor_core::i18n::pick(
                    "Lock drawing",
                    "Trabar el dibujo",
                    "Zeichnen sperren",
                    "Verrouiller le dessin",
                    "Travar desenho",
                    "Blocca il disegno",
                );
                fill_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, SURFACE_ALT(), 255);
                stroke_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, (1.1 * s).max(1.0), BORDER(), 210);
                bold.draw(&mut cv, sx + 14.0 * s, y + row_h * 0.5 + 14.0 * s * 0.36, lock_label, 14.0 * s, TEXT_PRIMARY());
                let lock_sw_w = 44.0 * s;
                let lock_sw_h = 24.0 * s;
                let lock_swx = sx + inner_w - lock_sw_w - 12.0 * s;
                let lock_swy = y + (row_h - lock_sw_h) * 0.5;
                fill_rrect(&mut cv, lock_swx, lock_swy, lock_sw_w, lock_sw_h, lock_sw_h * 0.5, if self.draw_locked { ACCENT } else { BORDER() }, 255);
                let lock_knob_r = lock_sw_h * 0.5 - 2.5 * s;
                let lock_knob_cx = if self.draw_locked { lock_swx + lock_sw_w - lock_sw_h * 0.5 } else { lock_swx + lock_sw_h * 0.5 };
                fill_circle(&mut cv, lock_knob_cx, lock_swy + lock_sw_h * 0.5, lock_knob_r, 0xFFFFFF, 255);
                self.popover_hits.push((PopHit::ToggleDrawLocked, [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64]));
                y += row_h + gap;

                let about_label = visor_core::i18n::pick("About", "Acerca de", "Über", "À propos", "Sobre", "Informazioni");
                fill_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, SURFACE_ALT(), 255);
                stroke_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, (1.1 * s).max(1.0), BORDER(), 210);
                bold.draw(&mut cv, sx + 14.0 * s, y + row_h * 0.5 + 14.0 * s * 0.36, about_label, 14.0 * s, TEXT_PRIMARY());
                self.popover_hits.push((PopHit::ShowAbout, [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64]));
            }
            Popover::Add => {
                let fab = self.buttons.iter().find(|(b, _)| *b == Button::Add).map(|(_, r)| *r);
                let pw = (260.0 * s).min(wf - 24.0 * s);
                let pad = 14.0 * s;
                let inner_w = pw - 2.0 * pad;
                let row_h = 50.0 * s;
                let gap = 8.0 * s;
                let rows = 3.0;
                let ph = pad * 2.0 + rows * row_h + (rows - 1.0) * gap;
                let px = fab.map(|r| (r[2] as f32 - pw).max(12.0 * s)).unwrap_or(wf - pw - 12.0 * s);
                let py = fab.map(|r| r[1] as f32 - 10.0 * s - ph).unwrap_or(bar as f32 + 8.0 * s);

                fill_rrect(&mut cv, px, py, pw, ph, 16.0 * s, POPOVER_BG(), 255);
                stroke_rrect(&mut cv, px, py, pw, ph, 16.0 * s, (1.2 * s).max(1.0), BORDER(), 255);
                self.popover_rect = Some([px as f64, py as f64, (px + pw) as f64, (py + ph) as f64]);

                let mut y = py + pad;
                let sx = px + pad;
                let icon_x = sx + 17.0 * s;
                let txt_x = sx + 40.0 * s;
                let txt_sz = 14.5 * s;

                let imp_label = visor_core::i18n::pick("Import file", "Importar archivo", "Datei importieren", "Importer fichier", "Importar arquivo", "Importa file");
                fill_rrect(&mut cv, sx, y, inner_w, row_h, 12.0 * s, SURFACE_ALT(), 255);
                icon_add_page(&mut cv, icon_x, y + row_h * 0.5, s * 0.78, ACCENT);
                bold.draw(&mut cv, txt_x, y + row_h * 0.5 + txt_sz * 0.36, imp_label, txt_sz, TEXT_PRIMARY());
                self.popover_hits.push((PopHit::QuickButton(Button::Import), [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64]));
                y += row_h + gap;

                let impf_label = visor_core::i18n::pick("Import folder", "Importar carpeta", "Ordner importieren", "Importer dossier", "Importar pasta", "Importa cartella");
                fill_rrect(&mut cv, sx, y, inner_w, row_h, 12.0 * s, SURFACE_ALT(), 255);
                icon_folder(&mut cv, icon_x, y + row_h * 0.5, s * 0.78, ACCENT);
                bold.draw(&mut cv, txt_x, y + row_h * 0.5 + txt_sz * 0.36, impf_label, txt_sz, TEXT_PRIMARY());
                self.popover_hits.push((PopHit::QuickButton(Button::ImportFolder), [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64]));
                y += row_h + gap;

                let nf_label = visor_core::i18n::pick("New folder", "Nueva carpeta", "Neuer Ordner", "Nouveau dossier", "Nova pasta", "Nuova cartella");
                fill_rrect(&mut cv, sx, y, inner_w, row_h, 12.0 * s, SURFACE_ALT(), 255);
                icon_folder(&mut cv, icon_x, y + row_h * 0.5, s * 0.78, TEXT_PRIMARY());
                bold.draw(&mut cv, txt_x, y + row_h * 0.5 + txt_sz * 0.36, nf_label, txt_sz, TEXT_PRIMARY());
                self.popover_hits.push((PopHit::QuickButton(Button::NewFolder), [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64]));
            }
            Popover::EpubToc => {
                let toc: Vec<(String, usize)> = self.epub.as_ref().map(|e| e.toc.clone()).unwrap_or_default();
                let cur_chapter = self.epub.as_ref().map(|e| e.chapter).unwrap_or(0);
                let pw = (340.0 * s).min(wf - 28.0 * s);
                let pad = 16.0 * s;
                let inner_w = pw - 2.0 * pad;
                let row_h = 42.0 * s;
                let gap = 6.0 * s;
                let max_shown = (((hf - bar as f32 - bottom_inset - 110.0 * s) / (row_h + gap)).floor() as usize).clamp(3, 10);
                let shown = toc.len().min(max_shown);
                let ph = pad + 26.0 * s + shown.max(1) as f32 * row_h + shown.saturating_sub(1) as f32 * gap + pad;
                let px = ((wf - pw) * 0.5).max(12.0 * s);
                let py = (bar as f32 + ((hf - bar as f32 - bottom_inset - ph) * 0.5).max(12.0 * s))
                    .min((hf - bottom_inset - ph - 12.0 * s).max(bar as f32 + 8.0 * s));

                fill_rrect(&mut cv, px, py, pw, ph, 14.0 * s, POPOVER_BG(), 255);
                stroke_rrect(&mut cv, px, py, pw, ph, 14.0 * s, (1.2 * s).max(1.0), BORDER(), 255);
                self.popover_rect = Some([px as f64, py as f64, (px + pw) as f64, (py + ph) as f64]);

                let mut y = py + pad;
                let hdr = visor_core::i18n::pick("Contents", "Sumario", "Inhalt", "Table des matières", "Sumário", "Indice");
                bold.draw(&mut cv, px + pad, y + 17.0 * s, hdr, 15.0 * s, TEXT_PRIMARY());
                let cs = 24.0 * s;
                let cx0 = px + pw - pad - cs;
                fill_rrect(&mut cv, cx0, y, cs, cs, cs * 0.5, SURFACE_ALT(), 255);
                icon_close(&mut cv, cx0 + cs * 0.5, y + cs * 0.5, s * 0.78, TEXT_SECONDARY());
                self.popover_hits.push((PopHit::Close, [cx0 as f64, y as f64, (cx0 + cs) as f64, (y + cs) as f64]));
                y += 26.0 * s;

                let sx = px + pad;
                if toc.is_empty() {
                    let empty = visor_core::i18n::pick(
                        "This book has no table of contents.",
                        "Este libro no tiene sumario.",
                        "Dieses Buch hat kein Inhaltsverzeichnis.",
                        "Ce livre n'a pas de table des matières.",
                        "Este livro não tem sumário.",
                        "Questo libro non ha un indice.",
                    );
                    let lbl = t.fit(empty, 13.0 * s, inner_w);
                    t.draw(&mut cv, sx, y + row_h * 0.5 + 13.0 * s * 0.36, &lbl, 13.0 * s, TEXT_SECONDARY());
                } else {
                    for (title, chapter_idx) in toc.iter().take(shown) {
                        let is_cur = *chapter_idx == cur_chapter;
                        fill_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, if is_cur { ACCENT_SOFT } else { SURFACE_ALT() }, 255);
                        stroke_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, (1.0 * s).max(1.0), if is_cur { ACCENT } else { BORDER() }, 220);
                        let lbl = t.fit(title, 13.6 * s, inner_w - 24.0 * s);
                        let font_color = if is_cur { ACCENT } else { TEXT_PRIMARY() };
                        if is_cur {
                            bold.draw(&mut cv, sx + 12.0 * s, y + row_h * 0.5 + 13.6 * s * 0.36, &lbl, 13.6 * s, font_color);
                        } else {
                            t.draw(&mut cv, sx + 12.0 * s, y + row_h * 0.5 + 13.6 * s * 0.36, &lbl, 13.6 * s, font_color);
                        }
                        self.popover_hits.push((
                            PopHit::EpubGoto(*chapter_idx),
                            [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64],
                        ));
                        y += row_h + gap;
                    }
                }
            }
            Popover::PdfToc => {
                let mut flat: Vec<(String, Option<visor_core::motor::nav::NavTarget>)> = Vec::new();
                if let Some(v) = self.viewer.as_ref() {
                    flatten_outline(v.outlines(), 0, &mut flat);
                }
                let cur_page = self.viewer.as_ref().map(|v| v.current_page());
                let pw = (340.0 * s).min(wf - 28.0 * s);
                let pad = 16.0 * s;
                let inner_w = pw - 2.0 * pad;
                let row_h = 42.0 * s;
                let gap = 6.0 * s;
                let max_shown = (((hf - bar as f32 - bottom_inset - 110.0 * s) / (row_h + gap)).floor() as usize).clamp(3, 10);
                let shown = flat.len().min(max_shown);
                let ph = pad + 26.0 * s + shown.max(1) as f32 * row_h + shown.saturating_sub(1) as f32 * gap + pad;
                let px = ((wf - pw) * 0.5).max(12.0 * s);
                let py = (bar as f32 + ((hf - bar as f32 - bottom_inset - ph) * 0.5).max(12.0 * s))
                    .min((hf - bottom_inset - ph - 12.0 * s).max(bar as f32 + 8.0 * s));

                fill_rrect(&mut cv, px, py, pw, ph, 14.0 * s, POPOVER_BG(), 255);
                stroke_rrect(&mut cv, px, py, pw, ph, 14.0 * s, (1.2 * s).max(1.0), BORDER(), 255);
                self.popover_rect = Some([px as f64, py as f64, (px + pw) as f64, (py + ph) as f64]);

                let mut y = py + pad;
                let hdr = visor_core::i18n::pick("Contents", "Sumario", "Inhalt", "Table des matières", "Sumário", "Indice");
                bold.draw(&mut cv, px + pad, y + 17.0 * s, hdr, 15.0 * s, TEXT_PRIMARY());
                let cs = 24.0 * s;
                let cx0 = px + pw - pad - cs;
                fill_rrect(&mut cv, cx0, y, cs, cs, cs * 0.5, SURFACE_ALT(), 255);
                icon_close(&mut cv, cx0 + cs * 0.5, y + cs * 0.5, s * 0.78, TEXT_SECONDARY());
                self.popover_hits.push((PopHit::Close, [cx0 as f64, y as f64, (cx0 + cs) as f64, (y + cs) as f64]));
                y += 26.0 * s;

                let sx = px + pad;
                if flat.is_empty() {
                    let empty = visor_core::i18n::pick(
                        "This PDF has no bookmarks.",
                        "Este PDF no tiene sumario.",
                        "Diese PDF hat keine Lesezeichen.",
                        "Ce PDF n'a pas de signets.",
                        "Este PDF não tem sumário.",
                        "Questo PDF non ha segnalibri.",
                    );
                    let lbl = t.fit(empty, 13.0 * s, inner_w);
                    t.draw(&mut cv, sx, y + row_h * 0.5 + 13.0 * s * 0.36, &lbl, 13.0 * s, TEXT_SECONDARY());
                } else {
                    for (idx, (title, target)) in flat.iter().enumerate().take(shown) {
                        let page = target.as_ref().and_then(|t| match t {
                            visor_core::motor::nav::NavTarget::Page { page, .. } => Some(*page),
                            _ => None,
                        });
                        let is_cur = page.is_some() && page == cur_page;
                        fill_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, if is_cur { ACCENT_SOFT } else { SURFACE_ALT() }, 255);
                        stroke_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, (1.0 * s).max(1.0), if is_cur { ACCENT } else { BORDER() }, 220);
                        let lbl = t.fit(title, 13.6 * s, inner_w - 24.0 * s);
                        let font_color = if is_cur { ACCENT } else { TEXT_PRIMARY() };
                        if is_cur {
                            bold.draw(&mut cv, sx + 12.0 * s, y + row_h * 0.5 + 13.6 * s * 0.36, &lbl, 13.6 * s, font_color);
                        } else {
                            t.draw(&mut cv, sx + 12.0 * s, y + row_h * 0.5 + 13.6 * s * 0.36, &lbl, 13.6 * s, font_color);
                        }
                        self.popover_hits.push((
                            PopHit::PdfGoto(idx),
                            [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64],
                        ));
                        y += row_h + gap;
                    }
                }
            }
            Popover::Signature => {
                use visor_core::i18n::pick;
                let pw = (320.0 * s).min(wf - 28.0 * s);
                let pad = 16.0 * s;
                let inner_w = pw - 2.0 * pad;
                let pad_h = 150.0 * s;
                let has_saved = self.saved_signature.is_some();
                let btn_h = 40.0 * s;
                let ph = pad + 24.0 * s + pad_h + 10.0 * s + btn_h + 10.0 * s + (if has_saved { btn_h + 10.0 * s } else { 0.0 }) + pad;
                let px = ((wf - pw) * 0.5).max(12.0 * s);
                let py = (bar as f32 + ((hf - bar as f32 - bottom_inset - ph) * 0.5).max(12.0 * s))
                    .min((hf - bottom_inset - ph - 12.0 * s).max(bar as f32 + 8.0 * s));

                fill_rrect(&mut cv, px, py, pw, ph, 14.0 * s, POPOVER_BG(), 255);
                stroke_rrect(&mut cv, px, py, pw, ph, 14.0 * s, (1.2 * s).max(1.0), BORDER(), 255);
                self.popover_rect = Some([px as f64, py as f64, (px + pw) as f64, (py + ph) as f64]);

                let mut y = py + pad;
                let hdr = pick("Signature", "Firma", "Unterschrift", "Signature", "Assinatura", "Firma");
                bold.draw(&mut cv, px + pad, y + 17.0 * s, hdr, 15.0 * s, TEXT_PRIMARY());
                let cs = 24.0 * s;
                let cx0 = px + pw - pad - cs;
                fill_rrect(&mut cv, cx0, y, cs, cs, cs * 0.5, SURFACE_ALT(), 255);
                icon_close(&mut cv, cx0 + cs * 0.5, y + cs * 0.5, s * 0.78, TEXT_SECONDARY());
                self.popover_hits.push((PopHit::Close, [cx0 as f64, y as f64, (cx0 + cs) as f64, (y + cs) as f64]));
                y += 24.0 * s;

                let sx = px + pad;
                fill_rrect(&mut cv, sx, y, inner_w, pad_h, 10.0 * s, 0xFFFFFF, 255);
                stroke_rrect(&mut cv, sx, y, inner_w, pad_h, 10.0 * s, (1.2 * s).max(1.0), BORDER(), 255);
                self.sig_pad_rect = Some([sx as f64, y as f64, (sx + inner_w) as f64, (y + pad_h) as f64]);
                if self.sig_capture.is_empty() && self.sig_cur.is_empty() {
                    let hint = pick(
                        "Draw your signature here",
                        "Dibuja tu firma aquí",
                        "Zeichne hier deine Unterschrift",
                        "Dessine ta signature ici",
                        "Desenhe sua assinatura aqui",
                        "Disegna qui la tua firma",
                    );
                    let lbl = t.fit(hint, 13.0 * s, inner_w - 16.0 * s);
                    let tw = t.width(&lbl, 13.0 * s);
                    t.draw(&mut cv, sx + (inner_w - tw) * 0.5, y + pad_h * 0.5 + 4.0 * s, &lbl, 13.0 * s, TEXT_DISABLED());
                } else {
                    let draw_strokes = |cv: &mut Canvas, strokes: &[Vec<(f32, f32)>]| {
                        for stroke in strokes {
                            for pair in stroke.windows(2) {
                                let (ax, ay) = pair[0];
                                let (bx, by) = pair[1];
                                draw_line(cv, sx + ax, y + ay, sx + bx, y + by, (2.2 * s).max(1.6), 0x18191D, 255);
                            }
                        }
                    };
                    draw_strokes(&mut cv, &self.sig_capture);
                    if self.sig_cur.len() >= 2 {
                        draw_strokes(&mut cv, std::slice::from_ref(&self.sig_cur));
                    }
                }
                y += pad_h + 10.0 * s;

                let gap = 10.0 * s;
                let bw = (inner_w - gap) * 0.5;
                let has_draft = !self.sig_capture.is_empty();
                fill_rrect(&mut cv, sx, y, bw, btn_h, btn_h * 0.5, SURFACE_ALT(), 255);
                let lbl_clear = pick("Clear", "Borrar", "Löschen", "Effacer", "Limpar", "Pulisci");
                let tw = t.width(lbl_clear, 13.5 * s);
                t.draw(&mut cv, sx + (bw - tw) * 0.5, y + btn_h * 0.5 + 13.5 * s * 0.36, lbl_clear, 13.5 * s, TEXT_PRIMARY());
                self.popover_hits.push((PopHit::SigClear, [sx as f64, y as f64, (sx + bw) as f64, (y + btn_h) as f64]));

                let sx2 = sx + bw + gap;
                fill_rrect(&mut cv, sx2, y, bw, btn_h, btn_h * 0.5, if has_draft { ACCENT } else { SURFACE_ALT() }, 255);
                let lbl_save = pick("Save", "Guardar", "Speichern", "Enregistrer", "Salvar", "Salva");
                let tw2 = t.width(lbl_save, 13.5 * s);
                bold.draw(&mut cv, sx2 + (bw - tw2) * 0.5, y + btn_h * 0.5 + 13.5 * s * 0.36, lbl_save, 13.5 * s, if has_draft { 0xFFFFFF } else { TEXT_DISABLED() });
                if has_draft {
                    self.popover_hits.push((PopHit::SigSave, [sx2 as f64, y as f64, (sx2 + bw) as f64, (y + btn_h) as f64]));
                }
                y += btn_h + 10.0 * s;

                if has_saved {
                    let bw2 = (inner_w - gap) * 0.5;
                    fill_rrect(&mut cv, sx, y, bw2, btn_h, btn_h * 0.5, ACCENT, 255);
                    let lbl_place = pick("Place on page", "Colocar en la página", "Auf Seite setzen", "Placer sur la page", "Colocar na página", "Metti nella pagina");
                    let lbl_place = t.fit(lbl_place, 13.0 * s, bw2 - 12.0 * s);
                    let tw3 = t.width(&lbl_place, 13.0 * s);
                    bold.draw(&mut cv, sx + (bw2 - tw3) * 0.5, y + btn_h * 0.5 + 13.0 * s * 0.36, &lbl_place, 13.0 * s, 0xFFFFFF);
                    self.popover_hits.push((PopHit::SigPlace, [sx as f64, y as f64, (sx + bw2) as f64, (y + btn_h) as f64]));

                    let sx3 = sx + bw2 + gap;
                    fill_rrect(&mut cv, sx3, y, bw2, btn_h, btn_h * 0.5, SURFACE_ALT(), 255);
                    let lbl_del = pick("Delete", "Eliminar", "Entfernen", "Supprimer", "Excluir", "Elimina");
                    let tw4 = t.width(lbl_del, 13.5 * s);
                    t.draw(&mut cv, sx3 + (bw2 - tw4) * 0.5, y + btn_h * 0.5 + 13.5 * s * 0.36, lbl_del, 13.5 * s, DANGER);
                    self.popover_hits.push((PopHit::SigDelete, [sx3 as f64, y as f64, (sx3 + bw2) as f64, (y + btn_h) as f64]));
                }
            }
            Popover::Stamps => {
                use visor_core::i18n::pick;
                let pw = (280.0 * s).min(wf - 24.0 * s);
                let pad = 16.0 * s;
                let inner_w = pw - 2.0 * pad;
                let row_h = 44.0 * s;
                let gap = 8.0 * s;
                let ph = pad + 24.0 * s + 10.0 * s + 4.0 * row_h + 3.0 * gap + pad;
                let px = ((wf - pw) * 0.5).max(12.0 * s);
                let py = (bar as f32 + 8.0 * s).min((hf - bottom_inset - ph - 12.0 * s).max(bar as f32 + 8.0 * s));

                fill_rrect(&mut cv, px, py, pw, ph, 14.0 * s, POPOVER_BG(), 255);
                stroke_rrect(&mut cv, px, py, pw, ph, 14.0 * s, (1.2 * s).max(1.0), BORDER(), 255);
                self.popover_rect = Some([px as f64, py as f64, (px + pw) as f64, (py + ph) as f64]);

                let mut y = py + pad;
                let hdr = pick("Stamps", "Carimbos", "Stempel", "Tampons", "Carimbos", "Timbri");
                bold.draw(&mut cv, px + pad, y + 17.0 * s, hdr, 15.0 * s, TEXT_PRIMARY());
                let cs = 24.0 * s;
                let cx0 = px + pw - pad - cs;
                fill_rrect(&mut cv, cx0, y, cs, cs, cs * 0.5, SURFACE_ALT(), 255);
                icon_close(&mut cv, cx0 + cs * 0.5, y + cs * 0.5, s * 0.78, TEXT_SECONDARY());
                self.popover_hits.push((PopHit::Close, [cx0 as f64, y as f64, (cx0 + cs) as f64, (y + cs) as f64]));
                y += 24.0 * s + 10.0 * s;

                let sx = px + pad;
                let today = civil(days(SystemTime::now()));
                let date_lbl = format!("{:02}/{:02}/{}", today.2, today.1, today.0);
                let items: [(&str, u32); 4] = [
                    (pick("Approved", "Aprobado", "Genehmigt", "Approuvé", "Aprovado", "Approvato"), 0x168A47),
                    (pick("Rejected", "Rechazado", "Abgelehnt", "Rejeté", "Rejeitado", "Respinto"), 0xE5484D),
                    (pick("Reviewed", "Revisado", "Geprüft", "Vérifié", "Revisado", "Revisionato"), 0x1D5CE5),
                    ("", 0x545961),
                ];
                for (idx, (label, col)) in items.iter().enumerate() {
                    let label_owned = if idx == 3 { format!("{} ({date_lbl})", pick("Today's date", "Fecha de hoy", "Heutiges Datum", "Date d'aujourd'hui", "Data de hoje", "Data di oggi")) } else { label.to_string() };
                    fill_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, SURFACE_ALT(), 255);
                    stroke_rrect(&mut cv, sx, y, inner_w, row_h, 10.0 * s, (1.1 * s).max(1.0), BORDER(), 210);
                    let dot_r = 7.0 * s;
                    fill_circle(&mut cv, sx + 18.0 * s, y + row_h * 0.5, dot_r, *col, 255);
                    bold.draw(&mut cv, sx + 34.0 * s, y + row_h * 0.5 + 14.0 * s * 0.36, &label_owned, 14.0 * s, TEXT_PRIMARY());
                    self.popover_hits.push((PopHit::ApplyStamp(idx), [sx as f64, y as f64, (sx + inner_w) as f64, (y + row_h) as f64]));
                    y += row_h + gap;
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
            // El dibujo de la firma se captura directamente en `handle_popover`
            // (necesita acumular puntos en `sig_cur`, no encaja en este helper).
            DragControl::SignaturePad(_) => {}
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
                DragControl::Sv(i) | DragControl::Hue(i) | DragControl::SizeSlider(i) | DragControl::SignaturePad(i) => i == id,
            };
            if matches_id {
                match phase {
                    TouchPhase::Moved => {
                        if let DragControl::SignaturePad(_) = ctrl {
                            if let Some(r) = self.sig_pad_rect {
                                self.sig_cur.push(((x - r[0]) as f32, (y - r[1]) as f32));
                            }
                        } else {
                            self.update_popover_drag(ctrl, x, y);
                        }
                        return Some(true);
                    }
                    TouchPhase::Ended | TouchPhase::Cancelled => {
                        self.drag_control = None;
                        if let DragControl::SignaturePad(_) = ctrl {
                            if self.sig_cur.len() >= 2 {
                                let stroke = std::mem::take(&mut self.sig_cur);
                                self.sig_capture.push(stroke);
                            } else {
                                self.sig_cur.clear();
                            }
                        } else {
                            self.persist_prefs();
                        }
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
                let in_palette = self
                    .palette_rect
                    .is_some_and(|r| x >= r[0] && x < r[2] && y >= r[1] && y < r[3]);
                if y < self.bar_height() || in_palette {
                    // Dejamos que la barra o la paleta decidan si alternar o cerrar el popover.
                    return None;
                }
                self.popover = None;
                self.drag_control = None;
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
            if let Some(r) = self.sig_pad_rect {
                if x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3] {
                    self.drag_control = Some(DragControl::SignaturePad(id));
                    self.sig_cur = vec![((x - r[0]) as f32, (y - r[1]) as f32)];
                    return Some(true);
                }
            }
            let hit = self
                .popover_hits
                .iter()
                .find(|(_, r)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3])
                .map(|h| h.0);
            if let Some(h) = hit {
                if let PopHit::QuickButton(b) = h {
                    self.pending_action = self.button(b);
                } else {
                    self.apply_pop_hit(h);
                }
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
                    Ink::Text => self.text_size_idx = k.min(2),
                    Ink::Eraser => self.eraser_width_idx = k.min(2),
                    Ink::Lasso | Ink::Cover | Ink::Shape => {}
                }
                self.persist_prefs();
            }
            PopHit::ToggleStraight => {
                self.straight_highlight = !self.straight_highlight;
                self.persist_prefs();
            }
            PopHit::InsertBlankPage => {
                self.add_blank_page();
            }
            PopHit::DuplicatePage => {
                self.duplicate_current_page();
            }
            PopHit::RotatePage => {
                self.rotate_current_page();
            }
            PopHit::DeletePage => {
                self.request_delete_current_page();
            }
            PopHit::MoveTarget(idx) => {
                if let Some(Popover::MovePdf { path, targets }) = self.popover.take() {
                    if let Some((_, dest)) = targets.get(idx) {
                        if let Err(e) = self.move_pdf_to(&path, dest) {
                            self.message = Some(e);
                        }
                    }
                }
            }
            PopHit::SetLang(lang) => {
                visor_core::i18n::set_in_memory(lang);
                self.persist_prefs();
                self.popover = None;
            }
            PopHit::OpenLang => {
                self.popover = Some(Popover::Lang);
            }
            PopHit::EpubGoto(idx) => {
                self.epub_goto_chapter(idx);
            }
            PopHit::PdfGoto(idx) => {
                let mut flat: Vec<(String, Option<visor_core::motor::nav::NavTarget>)> = Vec::new();
                if let Some(v) = self.viewer.as_ref() {
                    flatten_outline(v.outlines(), 0, &mut flat);
                }
                if let Some((_, Some(visor_core::motor::nav::NavTarget::Page { page, .. }))) = flat.get(idx) {
                    if let Some(v) = self.viewer.as_mut() {
                        v.goto_page(*page);
                    }
                }
                self.popover = None;
            }
            PopHit::ShowAbout => {
                self.popover = None;
                let msg = visor_core::i18n::pick(
                    "Cota PDF — read, sign and annotate your PDFs.",
                    "Cota PDF — lee, firma y anota tus PDF.",
                    "Cota PDF — PDFs lesen, unterschreiben und annotieren.",
                    "Cota PDF — lire, signer et annoter vos PDF.",
                    "Cota PDF — leia, assine e anote seus PDFs.",
                    "Cota PDF — leggi, firma e annota i tuoi PDF.",
                );
                self.message = Some(msg.to_string());
            }
            PopHit::SigClear => {
                self.sig_capture.clear();
                self.sig_cur.clear();
            }
            PopHit::SigSave => {
                if !self.sig_capture.is_empty() {
                    let norm = Self::normalize_signature(&self.sig_capture);
                    self.saved_signature = Some(norm.clone());
                    if let Some(dir) = self.library.clone() {
                        prefs::save_signature(&dir, &norm);
                    }
                    self.message = Some(
                        visor_core::i18n::pick(
                            "Signature saved",
                            "Firma guardada",
                            "Unterschrift gespeichert",
                            "Signature enregistrée",
                            "Assinatura salva",
                            "Firma salvata",
                        )
                        .to_string(),
                    );
                }
            }
            PopHit::SigDelete => {
                self.saved_signature = None;
                if let Some(dir) = self.library.clone() {
                    prefs::clear_signature(&dir);
                }
            }
            PopHit::SigPlace => {
                self.popover = None;
                self.place_saved_signature();
            }
            PopHit::ToggleLightTheme => {
                ui_tablet::set_light_theme(!ui_tablet::is_light_theme());
                self.persist_prefs();
            }
            PopHit::ApplyStamp(idx) => {
                self.popover = None;
                self.apply_stamp(idx);
            }
            PopHit::ToggleAppPin => {
                self.popover = None;
                if self.has_app_pin() {
                    self.clear_app_pin();
                } else {
                    let title = self.start_pin_setup();
                    self.pending_action = Some(Action::AskPin(title));
                }
            }
            PopHit::ToggleDrawLocked => {
                self.draw_locked = !self.draw_locked;
            }
            // Ya se intercepta en `handle_popover` antes de llegar aquí (necesita
            // `&mut self` dos veces para `self.button(b)`, que esta función no puede dar).
            PopHit::QuickButton(_) => {}
        }
    }

    /// Normaliza trazos (en píxeles locales del panel) a 0..1 preservando la
    /// proporción (se divide por el lado mayor de su propia caja).
    fn normalize_signature(strokes: &[Vec<(f32, f32)>]) -> Vec<Vec<(f32, f32)>> {
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        for s in strokes {
            for &(x, y) in s {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
        let scale = (max_x - min_x).max(max_y - min_y).max(1.0);
        strokes
            .iter()
            .map(|s| s.iter().map(|&(x, y)| ((x - min_x) / scale, (y - min_y) / scale)).collect())
            .collect()
    }

    /// Dibuja la firma guardada en la esquina inferior derecha de la página
    /// actual (como trazos reales de bolígrafo); el usuario la reubica con el
    /// lazo (seleccionar, arrastrar o borrar) si quiere otra posición.
    fn place_saved_signature(&mut self) {
        let Some(norm) = self.saved_signature.clone() else { return };
        let s = self.scale as f32;
        let unit_px = 150.0 * s;
        let margin = 28.0 * s;
        let bottom_bar = 86.0 * s;
        let x_end = self.width as f32 - margin;
        let y_end = self.height as f32 - margin - bottom_bar;
        let Some(v) = self.viewer.as_mut() else { return };
        let page = v.current_page();
        let zoom = v.zoom();
        let width_pt = (2.4 * s) as f64 / zoom;
        let mut placed = 0;
        for stroke in &norm {
            let pp: Vec<Pt> = stroke
                .iter()
                .filter_map(|&(nx, ny)| {
                    let sx = (x_end - unit_px + nx * unit_px) as f64;
                    let sy = (y_end - unit_px + ny * unit_px) as f64;
                    v.page_point_on(page, sx, sy)
                })
                .collect();
            if pp.len() < 2 {
                continue;
            }
            if v.add_pen_stroke(page, &pp, width_pt, [0.09, 0.1, 0.15], false).is_ok() {
                placed += 1;
            }
        }
        if placed > 0 {
            self.schedule_autosave();
            self.message = Some(
                visor_core::i18n::pick(
                    "Signature placed. Use the lasso to move it.",
                    "Firma colocada. Usa el lazo para moverla.",
                    "Unterschrift platziert. Mit dem Lasso verschieben.",
                    "Signature placée. Utilisez le lasso pour la déplacer.",
                    "Assinatura colocada. Use o laço para movê-la.",
                    "Firma posizionata. Usa il lazo per spostarla.",
                )
                .to_string(),
            );
        }
    }

    /// Inserta un carimbo/sello prestablecido (texto grande en un color fijo)
    /// cerca de la esquina superior derecha de la página actual.
    fn apply_stamp(&mut self, idx: usize) {
        use visor_core::i18n::pick;
        let (text, rgb): (String, [f32; 3]) = match idx {
            0 => (
                pick("APPROVED", "APROBADO", "GENEHMIGT", "APPROUVÉ", "APROVADO", "APPROVATO").to_string(),
                [0.09, 0.54, 0.28],
            ),
            1 => (
                pick("REJECTED", "RECHAZADO", "ABGELEHNT", "REJETÉ", "REJEITADO", "RESPINTO").to_string(),
                [0.90, 0.28, 0.30],
            ),
            2 => (
                pick("REVIEWED", "REVISADO", "GEPRÜFT", "VÉRIFIÉ", "REVISADO", "REVISIONATO").to_string(),
                [0.11, 0.36, 0.90],
            ),
            _ => {
                let today = civil(days(SystemTime::now()));
                (format!("{:02}/{:02}/{}", today.2, today.1, today.0), [0.33, 0.33, 0.33])
            }
        };
        let s = self.scale as f32;
        let margin = 30.0 * s;
        let top_bar = self.bar_height() as f32 + 16.0 * s;
        let sx = (self.width as f32 - margin - 160.0 * s) as f64;
        let sy = top_bar as f64;
        let Some(v) = self.viewer.as_mut() else { return };
        let page = v.current_page();
        let Some(pt) = v.page_point_on(page, sx, sy) else { return };
        let size = 20.0;
        match v.add_text_colored(page, pt, &text, size, rgb) {
            Ok(()) => {
                self.schedule_autosave();
                self.message = Some(
                    pick(
                        "Stamp placed. Use the lasso to move it.",
                        "Carimbo colocado. Usa el lazo para moverlo.",
                        "Stempel platziert. Mit dem Lasso verschieben.",
                        "Tampon placé. Utilisez le lasso pour le déplacer.",
                        "Carimbo colocado. Use o laço para movê-lo.",
                        "Timbro posizionato. Usa il lazo per spostarlo.",
                    )
                    .to_string(),
                );
            }
            Err(e) => self.message = Some(e.to_string()),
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
                            self.confirm_delete_page = None;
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
                    self.confirm_delete_page = None;
                    self.set_sidebar_open(false);
                    return Some(true);
                }
            }
            if let Some(br) = self.sidebar_add_blank_rect {
                if x >= br[0] && x < br[2] && y >= br[1] && y < br[3] {
                    self.add_blank_page();
                    return Some(true);
                }
            }
            if let Some(dr) = self.sidebar_dup_rect {
                if x >= dr[0] && x < dr[2] && y >= dr[1] && y < dr[3] {
                    self.duplicate_current_page();
                    return Some(true);
                }
            }
            if let Some(ur) = self.sidebar_move_up_rect {
                if x >= ur[0] && x < ur[2] && y >= ur[1] && y < ur[3] {
                    self.move_current_page(-1);
                    return Some(true);
                }
            }
            if let Some(mr) = self.sidebar_move_down_rect {
                if x >= mr[0] && x < mr[2] && y >= mr[1] && y < mr[3] {
                    self.move_current_page(1);
                    return Some(true);
                }
            }
            if let Some(rr) = self.sidebar_rotate_rect {
                if x >= rr[0] && x < rr[2] && y >= rr[1] && y < rr[3] {
                    self.rotate_current_page();
                    return Some(true);
                }
            }
            if let Some(tr) = self.sidebar_delete_rect {
                if x >= tr[0] && x < tr[2] && y >= tr[1] && y < tr[3] {
                    self.request_delete_current_page();
                    return Some(true);
                }
            }
            self.confirm_delete_page = None;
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

    /// Intenta consumir un toque o lápiz en la barra flotante de herramientas
    /// (pulsar sus botones o arrastrarla a arriba, abajo, izquierda o derecha).
    fn handle_palette(&mut self, id: u64, phase: TouchPhase, x: f64, y: f64) -> Option<(Option<Action>, bool)> {
        if self.viewer.is_none() {
            return None;
        }
        if self.palette_drag.as_ref().is_some_and(|d| d.id == id) {
            match phase {
                TouchPhase::Moved => {
                    let threshold = 6.0 * self.scale;
                    let now_dragging = {
                        let drag = self.palette_drag.as_mut().unwrap();
                        drag.cur_x = x;
                        drag.cur_y = y;
                        if !drag.dragging && (x - drag.start_x).hypot(y - drag.start_y) > threshold {
                            drag.dragging = true;
                        }
                        drag.dragging
                    };
                    if now_dragging {
                        self.popover = None;
                        self.drag_control = None;
                        let target = self.nearest_dock(x, y);
                        if let Some(drag) = self.palette_drag.as_mut() {
                            drag.preview = target;
                        }
                        return Some((None, true));
                    }
                    return Some((None, false));
                }
                TouchPhase::Ended => {
                    let drag = self.palette_drag.take().unwrap();
                    if drag.dragging {
                        self.dock = drag.preview;
                        self.persist_prefs();
                    }
                    return Some((None, true));
                }
                TouchPhase::Cancelled => {
                    self.palette_drag = None;
                    return Some((None, true));
                }
                TouchPhase::Started => {}
            }
        }
        // Si ya hay un trazo o gesto activo en el documento, no lo interrumpimos al pasar por encima.
        if self.stroke.is_some() || self.gestures.active() {
            return None;
        }
        let rect = self.palette_rect?;
        let inside = x >= rect[0] && x < rect[2] && y >= rect[1] && y < rect[3];
        if !inside {
            return None;
        }
        if phase == TouchPhase::Started {
            self.fling = None;
            self.gestures.cancel();
            // Asa de arrastre: empieza a mover la barra inmediatamente.
            if let Some(hr) = self.palette_handle_rect {
                if x >= hr[0] && x < hr[2] && y >= hr[1] && y < hr[3] {
                    self.popover = None;
                    self.drag_control = None;
                    let preview = self.nearest_dock(x, y);
                    self.palette_drag = Some(PaletteDrag {
                        id,
                        grab_x: x - rect[0],
                        grab_y: y - rect[1],
                        start_x: x,
                        start_y: y,
                        cur_x: x,
                        cur_y: y,
                        dragging: true,
                        preview,
                    });
                    return Some((None, true));
                }
            }
            // Botones de herramienta, color, grosor o deshacer.
            if let Some(b) = self
                .palette_buttons
                .iter()
                .find(|(_, r)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3])
                .map(|b| b.0)
            {
                return Some((self.button(b), true));
            }
            // Espacio libre dentro de la cápsula: arrastrar desde aquí también la mueve.
            let preview = self.nearest_dock(x, y);
            self.palette_drag = Some(PaletteDrag {
                id,
                grab_x: x - rect[0],
                grab_y: y - rect[1],
                start_x: x,
                start_y: y,
                cur_x: x,
                cur_y: y,
                dragging: false,
                preview,
            });
            if self.popover.is_some() {
                self.popover = None;
                self.drag_control = None;
                return Some((None, true));
            }
            return Some((None, false));
        }
        Some((None, false))
    }

    /// Intenta consumir un toque o lápiz en la pastilla flotante de resultados de búsqueda.
    fn handle_search_bar(&mut self, phase: TouchPhase, x: f64, y: f64) -> Option<(Option<Action>, bool)> {
        let sr = self.search_bar_rect?;
        if x < sr[0] || x >= sr[2] || y < sr[1] || y >= sr[3] {
            return None;
        }
        if phase != TouchPhase::Started {
            return Some((None, false));
        }
        let hit = self
            .search_hits
            .iter()
            .find(|(_, r)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3])
            .map(|(h, _)| *h);
        match hit {
            Some(SearchHit::Prev) => {
                self.search_step(false);
                Some((None, true))
            }
            Some(SearchHit::Next) => {
                self.search_step(true);
                Some((None, true))
            }
            Some(SearchHit::Close) => {
                self.clear_search();
                Some((None, true))
            }
            Some(SearchHit::Edit) => {
                self.search_input_open = true;
                Some((Some(Action::Search(self.search_query.clone().unwrap_or_default())), true))
            }
            None => Some((None, false)),
        }
    }

    /// Un dedo (o el ratón) se apoya, se mueve o se levanta.
    pub fn touch(&mut self, id: u64, phase: TouchPhase, x: f64, y: f64) -> (Option<Action>, bool) {
        let t = self.now();
        if self.app_locked {
            if phase == TouchPhase::Started {
                if let Some((b, _)) = self.buttons.iter().find(|(_, r)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3]) {
                    let b = *b;
                    return (self.button(b), true);
                }
            }
            return (None, false);
        }
        if let Some(r) = self.handle_popover(id, phase, x, y) {
            if r {
                self.invalidate_frame();
            }
            return (self.pending_action.take(), r);
        }
        if let Some(res) = self.handle_palette(id, phase, x, y) {
            if res.1 || res.0.is_some() {
                self.invalidate_frame();
            }
            return res;
        }
        if let Some(res) = self.handle_search_bar(phase, x, y) {
            if res.1 || res.0.is_some() {
                self.invalidate_frame();
            }
            return res;
        }
        if let Some(r) = self.handle_sidebar(id, phase, x, y, t) {
            if r {
                self.invalidate_frame();
            }
            return (None, r);
        }
        if let Some(r) = self.handle_lasso_ui(id, phase, x, y) {
            if r {
                self.invalidate_frame();
            }
            return (None, r);
        }
        let bar = self.bar_height();
        // Single-finger drag draws/erases with the active tool (Pen, Highlighter,
        // Eraser, Cover) directly — lets phone users without a stylus mark up the
        // PDF with a finger instead of only panning/zooming. Cover always works
        // this way; Pen/Highlighter/Eraser only do when `finger_draw` is on (it
        // defaults to off so normal one-finger scrolling keeps working). A second
        // finger joining (pinch-zoom) cancels the in-progress mark and falls
        // through to the normal gesture recognizer below.
        if self.viewer.is_some()
            && !self.draw_locked
            && (matches!(self.ink, Ink::Cover | Ink::Shape) || (self.finger_draw && matches!(self.ink, Ink::Pen | Ink::Highlighter | Ink::Eraser)))
        {
            match phase {
                TouchPhase::Started if y >= bar && t >= self.pen_until && self.draw_finger.is_none() && self.stroke.is_none() && !self.gestures.active() => {
                    self.fling = None;
                    self.swipe_drag = None;
                    self.draw_finger = Some(id);
                    self.stroke = Some((self.ink, vec![(x, y - bar)]));
                    if self.ink == Ink::Eraser {
                        self.eraser_pos = Some((x, y));
                        self.erase(x, y - bar);
                    } else {
                        self.eraser_pos = None;
                    }
                    self.invalidate_frame();
                    return (None, true);
                }
                TouchPhase::Started if self.draw_finger.is_some_and(|cid| cid != id) => {
                    // Second finger joined (pinch-zoom): cancel the mark and fall through to gestures.
                    self.draw_finger = None;
                    self.stroke = None;
                    self.eraser_pos = None;
                    self.invalidate_frame();
                }
                TouchPhase::Moved if self.draw_finger == Some(id) => {
                    if self.ink == Ink::Eraser {
                        self.eraser_pos = Some((x, y));
                        self.erase(x, y - bar);
                        self.invalidate_frame();
                        return (None, true);
                    }
                    if let Some((_, pts)) = self.stroke.as_mut() {
                        pts.push((x, y - bar));
                        self.invalidate_frame();
                        return (None, true);
                    }
                }
                TouchPhase::Ended if self.draw_finger == Some(id) => {
                    self.draw_finger = None;
                    self.eraser_pos = None;
                    if let Some((_, pts)) = self.stroke.as_mut() {
                        pts.push((x, y - bar));
                    }
                    self.commit_stroke();
                    self.invalidate_frame();
                    return (None, true);
                }
                TouchPhase::Cancelled if self.draw_finger == Some(id) => {
                    self.draw_finger = None;
                    self.stroke = None;
                    self.eraser_pos = None;
                    self.invalidate_frame();
                    return (None, true);
                }
                _ => {}
            }
        }
        // Track single-finger drag for horizontal page-by-page swipe mode.
        let mut swipe_flip: Option<isize> = None;
        if self.viewer.is_some() && self.horizontal_swipe && !self.zoomed {
            match phase {
                TouchPhase::Started if y >= bar && t >= self.pen_until && self.stroke.is_none() => {
                    if self.swipe_drag.is_none() {
                        self.swipe_drag = Some((id, x, y - bar, x, y - bar));
                    } else {
                        // Multi-touch (pinch-zoom): disable horizontal swipe for this gesture.
                        self.swipe_drag = None;
                    }
                }
                TouchPhase::Moved => {
                    if let Some((sid, _, _, cx, cy)) = self.swipe_drag.as_mut() {
                        if *sid == id {
                            *cx = x;
                            *cy = y - bar;
                        }
                    }
                }
                TouchPhase::Ended => {
                    if let Some((sid, sx, sy, _, _)) = self.swipe_drag.take() {
                        if sid == id {
                            let dx = x - sx;
                            let dy = (y - bar) - sy;
                            if dx.abs() >= 48.0 * self.scale && dx.abs() > dy.abs() * 1.25 {
                                swipe_flip = Some(if dx < 0.0 { 1 } else { -1 });
                            }
                        }
                    }
                }
                TouchPhase::Cancelled => {
                    self.swipe_drag = None;
                }
                _ => {}
            }
        } else if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.swipe_drag = None;
        }
        let events = match phase {
            TouchPhase::Started => {
                self.fling = None;
                // Los botones responden al apoyar (más rápido que esperar el «Ended»),
                // sin importar si viven en la barra de arriba o flotan en otra parte de
                // la pantalla (como el «+» de la biblioteca, abajo del todo).
                let hit = self
                    .buttons
                    .iter()
                    .find(|(_, r)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3])
                    .map(|b| b.0);
                if let Some(b) = hit {
                    return (self.button(b), true);
                }
                if y < bar {
                    let had = self.popover.take().is_some();
                    self.drag_control = None;
                    return (None, had);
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
        if let Some(delta) = swipe_flip {
            self.fling = None;
            if let Some(v) = self.viewer.as_mut() {
                let n = v.page_count();
                if n > 1 {
                    let cur = v.current_page();
                    let next = if delta > 0 {
                        (cur + 1).min(n - 1)
                    } else {
                        cur.saturating_sub(1)
                    };
                    if next != cur {
                        v.goto_page(next);
                        v.fit_page();
                        self.zoomed = false;
                        self.show_page_toast();
                        self.persist_current_page();
                        self.invalidate_frame();
                        return (None, true);
                    }
                }
            }
        }
        let any = !events.is_empty();
        let pinching = self.gestures.pinching();
        if let Some(v) = self.viewer.as_mut() {
            v.set_pinching(pinching);
        }
        if any {
            self.invalidate_frame();
        }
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
            if let Some(v) = self.viewer.as_mut() {
                v.set_pinching(false);
            }
        }
    }

    /// El lápiz toca, se mueve o se levanta (`eraser`: la goma o el botón del lápiz).
    pub fn pen(&mut self, phase: TouchPhase, x: f64, y: f64, eraser: bool) -> (Option<Action>, bool) {
        let t = self.now();
        self.pen_until = t + 0.6;
        if self.viewer.is_none() || self.draw_locked {
            return self.touch(PEN_ID, phase, x, y);
        }
        if let Some(r) = self.handle_popover(PEN_ID, phase, x, y) {
            if r {
                self.invalidate_frame();
            }
            return (None, r);
        }
        if let Some(res) = self.handle_palette(PEN_ID, phase, x, y) {
            if res.1 || res.0.is_some() {
                self.invalidate_frame();
            }
            return res;
        }
        if let Some(res) = self.handle_search_bar(phase, x, y) {
            if res.1 || res.0.is_some() {
                self.invalidate_frame();
            }
            return res;
        }
        if let Some(r) = self.handle_sidebar(PEN_ID, phase, x, y, t) {
            if r {
                self.invalidate_frame();
            }
            return (None, r);
        }
        if !eraser {
            if let Some(r) = self.handle_lasso_ui(PEN_ID, phase, x, y) {
                if r {
                    self.invalidate_frame();
                }
                return (None, r);
            }
        }
        let top = self.bar_height();
        match phase {
            TouchPhase::Started => {
                self.invalidate_frame();
                self.live.drawn_pts = 0;
                self.live.prev_hl_rect = None;
                self.gestures.cancel();
                if let Some(v) = self.viewer.as_mut() {
                    v.set_pinching(false);
                }
                self.fling = None;
                if y < top {
                    let hit = self.buttons.iter().find(|(_, r)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3]).map(|b| b.0);
                    return match hit {
                        Some(b) => (self.button(b), true),
                        None => {
                            let had = self.popover.take().is_some();
                            self.drag_control = None;
                            (None, had)
                        }
                    };
                }
                let tool = if eraser { Ink::Eraser } else { self.ink };
                if tool == Ink::Lasso {
                    self.eraser_pos = None;
                    self.stroke = None;
                    self.text_drag = None;
                    self.text_tap = None;
                    self.clear_lasso_selection();
                    self.lasso_path.push((x, y - top));
                    return (None, true);
                }
                if tool == Ink::Text {
                    self.eraser_pos = None;
                    self.stroke = None;
                    if let Some((page, info)) = self.viewer.as_ref().and_then(|v| v.free_text_at(x, y - top)) {
                        self.text_drag = Some(TextDrag {
                            page,
                            id: info.id,
                            rect: info.rect,
                            contents: info.contents,
                            start_x: x,
                            start_y: y,
                            cur_x: x,
                            cur_y: y,
                            moved: false,
                        });
                        self.text_tap = None;
                    } else {
                        self.text_drag = None;
                        self.text_tap = Some((x, y - top));
                    }
                    return (None, true);
                }
                // El interruptor "el dedo dibuja" (ver `touch()` más arriba) ahora
                // también manda sobre el lápiz real para Lápiz/Marcador/Goma: el
                // usuario pidió explícitamente que escribir -con dedo o con
                // lápiz- solo sea posible con ese interruptor encendido (antes el
                // lápiz siempre escribía sin importar el interruptor). Cover/Shape
                // siguen funcionando siempre, igual que con el dedo.
                if !self.finger_draw && matches!(tool, Ink::Pen | Ink::Highlighter | Ink::Eraser) {
                    self.stroke = None;
                    self.eraser_pos = None;
                    return (None, false);
                }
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
                if !self.lasso_path.is_empty() {
                    let (vx, vy) = (x, y - top);
                    if self.lasso_path.last().is_none_or(|&(lx, ly)| (vx - lx).hypot(vy - ly) >= 3.0) {
                        self.lasso_path.push((vx, vy));
                        self.invalidate_frame();
                        return (None, true);
                    }
                    return (None, false);
                }
                if let Some(td) = self.text_drag.as_mut() {
                    td.cur_x = x;
                    td.cur_y = y;
                    if !td.moved && (x - td.start_x).hypot(y - td.start_y) > 8.0 * self.scale {
                        td.moved = true;
                    }
                    let moved = td.moved;
                    if moved {
                        self.invalidate_frame();
                    }
                    return (None, moved);
                }
                let (vx, vy) = (x, y - top);
                let Some((tool, pts)) = self.stroke.as_mut() else { return (None, false) };
                let tool = *tool;
                if pts.last().is_some_and(|&(lx, ly)| (vx - lx).hypot(vy - ly) < 0.8) {
                    return (None, false);
                }
                pts.push((vx, vy));
                if tool == Ink::Eraser {
                    self.invalidate_frame();
                    self.eraser_pos = Some((x, y));
                    self.erase(vx, vy);
                } else if tool == Ink::Cover || tool == Ink::Shape {
                    self.invalidate_frame();
                } else if self.live.drawn_pts > 0 {
                    self.live.dirty_only = true;
                }
                (None, true)
            }
            TouchPhase::Ended => {
                self.invalidate_frame();
                self.live.drawn_pts = 0;
                self.live.prev_hl_rect = None;
                self.live.hl_base = Vec::new();
                self.eraser_pos = None;
                if !self.lasso_path.is_empty() {
                    self.lasso_path.push((x, y - top));
                    self.commit_lasso_loop();
                    return (None, true);
                }
                if let Some(td) = self.text_drag.take() {
                    if td.moved {
                        if let Some(v) = self.viewer.as_mut() {
                            if let (Some(p0), Some(p1)) = (
                                v.page_point_on(td.page, td.start_x, td.start_y - top),
                                v.page_point_on(td.page, x, y - top),
                            ) {
                                let dx = p1.x as f64 - p0.x as f64;
                                let dy = p1.y as f64 - p0.y as f64;
                                match v.move_annot(td.page, td.id, dx, dy) {
                                    Ok(()) => self.schedule_autosave(),
                                    Err(e) => self.message = Some(format!("No se pudo mover el texto: {e}")),
                                }
                            }
                        }
                        return (None, true);
                    }
                    let at = Pt::new(td.rect[0] as f32, td.rect[3] as f32);
                    self.pending_text = Some(PendingText {
                        page: td.page,
                        at,
                        existing: Some(td.id),
                        view_pos: (x, y - top),
                    });
                    return (
                        Some(Action::EditText {
                            initial: td.contents,
                            allow_delete: true,
                        }),
                        true,
                    );
                }
                if let Some((tx, ty)) = self.text_tap.take() {
                    return (self.begin_text_at(tx, ty), true);
                }
                if let Some((_, pts)) = self.stroke.as_mut() {
                    pts.push((x, y - top));
                }
                self.commit_stroke();
                (None, true)
            }
            TouchPhase::Cancelled => {
                self.invalidate_frame();
                self.live.drawn_pts = 0;
                self.live.prev_hl_rect = None;
                self.live.hl_base = Vec::new();
                self.eraser_pos = None;
                self.stroke = None;
                self.lasso_path.clear();
                self.lasso_drag = None;
                self.text_drag = None;
                self.text_tap = None;
                (None, true)
            }
        }
    }

    /// Erases any ink stroke, text box, or filled cover rectangle hit at `(x, y)`.
    fn erase(&mut self, x: f64, y: f64) {
        let r = self.eraser_radius_px();
        let Some(v) = self.viewer.as_mut() else { return };
        let hit = v
            .ink_at(x, y, r)
            .or_else(|| v.free_text_at(x, y).map(|(p, a)| (p, a.id)))
            .or_else(|| v.annot_at(x, y).filter(|(_, a)| a.is_cover()).map(|(p, a)| (p, a.id)));
        if let Some((page, id)) = hit {
            match v.delete_annot(page, id) {
                Ok(()) => self.schedule_autosave(),
                Err(e) => self.message = Some(format!("No se pudo borrar: {e}")),
            }
        }
    }

    /// Commits the completed stroke or filled cover rectangle into the PDF.
    fn commit_stroke(&mut self) {
        let Some((tool, pts)) = self.stroke.take() else { return };
        if matches!(tool, Ink::Eraser | Ink::Lasso) {
            return;
        }
        if tool == Ink::Cover {
            let Some(&a_sc) = pts.first() else { return };
            let Some(&b_sc) = pts.last() else { return };
            let (_, rgb) = self.stroke_style(Ink::Cover);
            let Some(v) = self.viewer.as_mut() else { return };
            let Some((page, pa)) = v.page_point(a_sc.0, a_sc.1) else { return };
            let Some(pb) = v.page_point_on(page, b_sc.0, b_sc.1) else { return };
            if (pb.x - pa.x).abs().max((pb.y - pa.y).abs()) < 4.0 {
                return;
            }
            match v.add_cover_color(page, pa, pb, rgb) {
                Ok(()) => self.schedule_autosave(),
                Err(e) => self.message = Some(format!("Could not draw rectangle: {e}")),
            }
            return;
        }
        if tool == Ink::Shape {
            let Some(&a_sc) = pts.first() else { return };
            let Some(&b_sc) = pts.last() else { return };
            let (px, rgb) = self.stroke_style(Ink::Shape);
            let kind = self.shape_kind;
            let Some(v) = self.viewer.as_mut() else { return };
            let Some((page, pa)) = v.page_point(a_sc.0, a_sc.1) else { return };
            let Some(pb) = v.page_point_on(page, b_sc.0, b_sc.1) else { return };
            if (pb.x - pa.x).abs().max((pb.y - pa.y).abs()) < 4.0 {
                return;
            }
            let width = px / v.zoom();
            match v.add_shape_styled(page, kind, pa, pb, rgb, width) {
                Ok(()) => self.schedule_autosave(),
                Err(e) => self.message = Some(format!("Could not draw shape: {e}")),
            }
            return;
        }
        let pts = if tool == Ink::Highlighter && self.straight_highlight {
            self.straighten_stroke(&pts)
        } else {
            pts
        };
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

    /// Interacción con la pastilla flotante del Lazo (`Copiar · Duplicar · Borrar`)
    /// y arrastre directo de la caja seleccionada (tanto con dedo como con lápiz).
    fn handle_lasso_ui(&mut self, id: u64, phase: TouchPhase, x: f64, y: f64) -> Option<bool> {
        let top = self.bar_height();
        if let Some(drag) = self.lasso_drag.as_mut() {
            if drag.id == id {
                match phase {
                    TouchPhase::Moved => {
                        drag.cur_x = x;
                        drag.cur_y = y;
                        if !drag.moved && (x - drag.start_x).hypot(y - drag.start_y) > 6.0 * self.scale {
                            drag.moved = true;
                        }
                        return Some(drag.moved);
                    }
                    TouchPhase::Ended => {
                        let d = self.lasso_drag.take()?;
                        if d.moved {
                            if let (Some(sel), Some(v)) = (self.lasso_sel.as_mut(), self.viewer.as_mut()) {
                                if let (Some(p0), Some(p1)) = (
                                    v.page_point_on(sel.page, d.start_x, d.start_y - top),
                                    v.page_point_on(sel.page, x, y - top),
                                ) {
                                    let dx = p1.x as f64 - p0.x as f64;
                                    let dy = p1.y as f64 - p0.y as f64;
                                    match v.move_annots(sel.page, &sel.ids, dx, dy) {
                                        Ok(()) => {
                                            sel.rect[0] += dx;
                                            sel.rect[1] += dy;
                                            sel.rect[2] += dx;
                                            sel.rect[3] += dy;
                                            self.schedule_autosave();
                                        }
                                        Err(e) => self.message = Some(format!("No se pudo mover la selección: {e}")),
                                    }
                                }
                            }
                        }
                        return Some(true);
                    }
                    TouchPhase::Cancelled => {
                        self.lasso_drag = None;
                        return Some(true);
                    }
                    TouchPhase::Started => {}
                }
            }
        }

        // Toque en la pastilla flotante (`Copiar · Duplicar · Borrar`).
        if let Some(mr) = self.lasso_menu_rect {
            if x >= mr[0] && x < mr[2] && y >= mr[1] && y < mr[3] {
                if phase == TouchPhase::Started {
                    let hit = self
                        .lasso_menu_hits
                        .iter()
                        .find(|(_, r)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3])
                        .map(|(a, _)| *a);
                    match hit {
                        Some(LassoAction::Copy) => self.lasso_copy(),
                        Some(LassoAction::Duplicate) => self.lasso_duplicate(),
                        Some(LassoAction::Delete) => self.lasso_delete(),
                        None => {}
                    }
                    return Some(true);
                }
                return Some(false);
            }
        }

        // Inicio de arrastre dentro de la caja seleccionada del Lazo.
        if phase == TouchPhase::Started {
            if let Some(sr) = self.lasso_screen_rect(top) {
                let pad = 8.0 * self.scale;
                if x >= sr[0] - pad && x <= sr[2] + pad && y >= sr[1] - pad && y <= sr[3] + pad {
                    self.fling = None;
                    self.gestures.cancel();
                    if let Some(v) = self.viewer.as_mut() {
                        v.set_pinching(false);
                    }
                    self.lasso_drag = Some(LassoDrag {
                        id,
                        start_x: x,
                        start_y: y,
                        cur_x: x,
                        cur_y: y,
                        moved: false,
                    });
                    return Some(true);
                }
            }
        }
        None
    }

    /// Cierra el bucle trazado con el Lazo y selecciona todas las anotaciones encerradas.
    fn commit_lasso_loop(&mut self) {
        let pts = std::mem::take(&mut self.lasso_path);
        if pts.len() < 3 {
            self.clear_lasso_selection();
            return;
        }
        let Some(v) = self.viewer.as_ref() else { return };
        let Some(page) = pts.iter().find_map(|&(x, y)| v.page_point(x, y).map(|h| h.0)) else {
            self.clear_lasso_selection();
            return;
        };
        let poly: Vec<Pt> = pts.iter().filter_map(|&(x, y)| v.page_point_on(page, x, y)).collect();
        let found = v.annots_in_polygon(page, &poly);
        if found.is_empty() {
            self.clear_lasso_selection();
            return;
        }
        let mut bbox = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        let mut ids = Vec::with_capacity(found.len());
        for (id, r) in found {
            ids.push(id);
            bbox[0] = bbox[0].min(r[0]);
            bbox[1] = bbox[1].min(r[1]);
            bbox[2] = bbox[2].max(r[2]);
            bbox[3] = bbox[3].max(r[3]);
        }
        self.lasso_sel = Some(LassoSelection { page, ids, rect: bbox });
    }

    /// Copia las anotaciones seleccionadas al portapapeles del Lazo.
    pub fn lasso_copy(&mut self) {
        let Some(sel) = self.lasso_sel.as_ref() else { return };
        let Some(v) = self.viewer.as_ref() else { return };
        match v.snapshot_annots(&sel.ids) {
            Ok(clips) if !clips.is_empty() => {
                let n = clips.len();
                self.lasso_clip = Some(LassoClipboard {
                    clips,
                    bbox: sel.rect,
                    source_page: sel.page,
                });
                self.message = Some(format!(
                    "Copiado ({n}) · pulsa Pegar aquí o en cualquier página"
                ));
            }
            Ok(_) => {}
            Err(e) => self.message = Some(format!("No se pudo copiar: {e}")),
        }
    }

    /// Duplica las anotaciones seleccionadas al lado y selecciona la copia para moverla.
    pub fn lasso_duplicate(&mut self) {
        let Some(sel) = self.lasso_sel.clone() else { return };
        let Some(v) = self.viewer.as_mut() else { return };
        let clips = match v.snapshot_annots(&sel.ids) {
            Ok(c) if !c.is_empty() => c,
            Ok(_) => return,
            Err(e) => {
                self.message = Some(format!("No se pudo duplicar: {e}"));
                return;
            }
        };
        let (dx, dy) = Self::clamp_paste_delta(sel.rect, 18.0, -18.0, v.page_media_box(sel.page));
        match v.paste_annots(sel.page, &clips, dx, dy) {
            Ok(new_ids) => {
                self.lasso_sel = Some(LassoSelection {
                    page: sel.page,
                    ids: new_ids,
                    rect: [sel.rect[0] + dx, sel.rect[1] + dy, sel.rect[2] + dx, sel.rect[3] + dy],
                });
                self.schedule_autosave();
            }
            Err(e) => self.message = Some(format!("No se pudo duplicar: {e}")),
        }
    }

    /// Pega el portapapeles del Lazo en la página visible actual y selecciona la copia.
    pub fn lasso_paste(&mut self) {
        let Some(clip) = self.lasso_clip.clone() else { return };
        let top = self.bar_height();
        let view_w = self.width.max(1.0);
        let view_h = (self.height - top).max(1.0);
        let Some(v) = self.viewer.as_mut() else { return };
        let page = v.current_page();
        let orig_visible = page == clip.source_page
            && v.page_rect_box(page, clip.bbox).is_some_and(|(x0, y0, x1, y1)| {
                x1 > 0.0 && x0 < view_w && y1 > 0.0 && y0 < view_h
            });
        let (raw_dx, raw_dy) = if orig_visible {
            (22.0, -22.0)
        } else if let Some(center) = v.page_point_on(page, view_w * 0.5, view_h * 0.5) {
            let cx = (clip.bbox[0] + clip.bbox[2]) * 0.5;
            let cy = (clip.bbox[1] + clip.bbox[3]) * 0.5;
            (center.x as f64 - cx, center.y as f64 - cy)
        } else {
            (0.0, 0.0)
        };
        let (dx, dy) = Self::clamp_paste_delta(clip.bbox, raw_dx, raw_dy, v.page_media_box(page));
        match v.paste_annots(page, &clip.clips, dx, dy) {
            Ok(new_ids) => {
                let rect = [
                    clip.bbox[0] + dx,
                    clip.bbox[1] + dy,
                    clip.bbox[2] + dx,
                    clip.bbox[3] + dy,
                ];
                self.ink = Ink::Lasso;
                self.lasso_sel = Some(LassoSelection { page, ids: new_ids, rect });
                self.message = None;
                self.schedule_autosave();
            }
            Err(e) => self.message = Some(format!("No se pudo pegar: {e}")),
        }
    }

    /// Borra todas las anotaciones seleccionadas por el Lazo en un solo paso de Deshacer.
    pub fn lasso_delete(&mut self) {
        let Some(sel) = self.lasso_sel.clone() else { return };
        let Some(v) = self.viewer.as_mut() else { return };
        match v.delete_annots(sel.page, &sel.ids) {
            Ok(()) => {
                self.clear_lasso_selection();
                self.schedule_autosave();
            }
            Err(e) => self.message = Some(format!("No se pudo borrar: {e}")),
        }
    }

    fn clamp_paste_delta(bbox: [f64; 4], dx: f64, dy: f64, page_box: Option<[f64; 4]>) -> (f64, f64) {
        let Some(mb) = page_box else { return (dx, dy) };
        let bw = bbox[2] - bbox[0];
        let bh = bbox[3] - bbox[1];
        let margin = 8.0;
        let min_x = mb[0] + margin;
        let max_x = (mb[2] - margin - bw).max(min_x);
        let min_y = mb[1] + margin;
        let max_y = (mb[3] - margin - bh).max(min_y);
        let nx = (bbox[0] + dx).clamp(min_x, max_x);
        let ny = (bbox[1] + dy).clamp(min_y, max_y);
        (nx - bbox[0], ny - bbox[1])
    }

    /// Rueda del ratón (escritorio): desplaza el panel lateral, hace zoom o desplaza la biblioteca.
    pub fn wheel(&mut self, dy: f64, x: f64, y: f64) {
        self.invalidate_frame();
        let bar = self.bar_height();
        if self.sidebar_open && y >= bar && x < self.sidebar_width {
            self.sidebar_scroll = (self.sidebar_scroll - dy).clamp(0.0, self.sidebar_max_scroll);
            return;
        }
        if let Some(epub) = self.epub.as_mut() {
            epub.scroll = (epub.scroll - dy).clamp(0.0, epub.max_scroll);
            return;
        }
        match self.viewer.as_mut() {
            Some(v) => v.zoom_at(1.0015f64.powf(dy), x, y - bar),
            None => self.list_scroll = (self.list_scroll - dy).clamp(0.0, self.list_max_scroll()),
        }
    }

    /// La tecla Atrás: cierra popover, búsqueda, panel lateral, confirmación o documento.
    pub fn back(&mut self) -> bool {
        if self.popover.take().is_some() {
            self.drag_control = None;
            self.confirm_delete_page = None;
            self.invalidate_frame();
            return true;
        }
        if self.search_query.is_some() {
            self.clear_search();
            return true;
        }
        if self.sidebar_open {
            self.confirm_delete_page = None;
            self.set_sidebar_open(false);
            self.invalidate_frame();
            return true;
        }
        if self.confirm.take().is_some() {
            self.invalidate_frame();
            return true;
        }
        if self.viewer.is_some() || self.epub.is_some() {
            return self.library.is_some() && self.close();
        }
        self.leave_folder()
    }

    fn gesture(&mut self, g: Gesture, t: f64) -> Option<Action> {
        let bar = self.bar_height();
        if let Some(epub) = self.epub.as_mut() {
            match g {
                Gesture::Pan { dy, .. } => {
                    epub.scroll = (epub.scroll + dy).clamp(0.0, epub.max_scroll);
                }
                Gesture::Fling { vx, vy } => self.fling = Some(Fling::new(vx, vy, t)),
                Gesture::Tap { x, .. } => {
                    // Zonas táctiles en los bordes para pasar de capítulo (sin botones visibles).
                    let w = self.width;
                    if x < w * 0.16 {
                        self.epub_prev_chapter();
                    } else if x > w * 0.84 {
                        self.epub_next_chapter();
                    }
                }
                _ => {}
            }
            return None;
        }
        if self.viewer.is_none() {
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
                        .find(|(_, r, _, _, _)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3])
                        .copied();
                    let Some((i, _, mv, q, fav)) = hit else {
                        self.confirm = None;
                        return None;
                    };
                    if let Some(f) = fav {
                        if x >= f[0] && x < f[2] && y >= f[1] && y < f[3] {
                            if self.merge_mode {
                                self.toggle_merge_selection(&self.entries[i].path.clone());
                            } else {
                                self.toggle_favorite(&self.entries[i].path.clone());
                            }
                            return None;
                        }
                    }
                    if x >= q[0] && x < q[2] && y >= q[1] && y < q[3] {
                        if self.confirm == Some(i) {
                            self.confirm = None;
                            return Some(Action::Remove(self.entries[i].path.clone()));
                        }
                        self.confirm = Some(i);
                        return None;
                    }
                    if let Some(m) = mv {
                        if x >= m[0] && x < m[2] && y >= m[1] && y < m[3] {
                            self.open_move_picker(self.entries[i].path.clone());
                            return None;
                        }
                    }
                    self.confirm = None;
                    if self.entries[i].is_dir {
                        let p = self.entries[i].path.clone();
                        self.enter_folder(&p);
                        return None;
                    }
                    return Some(Action::Open(self.entries[i].path.clone()));
                }
                _ => {}
            }
            return None;
        }
        if let Gesture::Tap { x, y } = g {
            self.message = None;
            if self.ink == Ink::Text {
                return self.begin_text_at(x, y);
            }
            return None;
        }
        let Some(v) = self.viewer.as_mut() else {
            return None;
        };
        let mut show_toast = false;
        match g {
            Gesture::Pan { dx, dy } => {
                // In unzoomed horizontal swipe mode, avoid vertical drift during sideways page swipes.
                if !(self.horizontal_swipe && !self.zoomed) {
                    v.scroll_by(dx, dy);
                    show_toast = true;
                }
            }
            Gesture::Zoom { factor, cx, cy } => {
                v.zoom_at(factor, cx, cy);
                self.zoomed = true;
            }
            Gesture::DoubleTap { x, y } => {
                if self.zoomed {
                    if self.horizontal_swipe {
                        v.fit_page();
                    } else {
                        v.fit_width();
                    }
                    self.zoomed = false;
                } else {
                    v.zoom_at(2.5, x, y);
                    self.zoomed = true;
                }
            }
            Gesture::Fling { vx, vy } => {
                if self.horizontal_swipe && !self.zoomed {
                    if vx.abs() >= 260.0 * self.scale && vx.abs() > vy.abs() * 1.3 {
                        let n = v.page_count();
                        let cur = v.current_page();
                        let next = if vx < 0.0 {
                            (cur + 1).min(n.saturating_sub(1))
                        } else {
                            cur.saturating_sub(1)
                        };
                        if next != cur {
                            v.goto_page(next);
                            v.fit_page();
                            show_toast = true;
                        }
                    }
                } else {
                    self.fling = Some(Fling::new(vx, vy, t));
                    show_toast = true;
                }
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
            self.popover = None;
            return self.active_library_dir().map(Action::Import);
        }
        if b == Button::ImportFolder {
            self.popover = None;
            return self.active_library_dir().map(Action::ImportFolder);
        }
        if b == Button::NewFolder {
            self.popover = None;
            self.confirm = None;
            self.folder_input_open = true;
            return Some(Action::CreateFolder);
        }
        if b == Button::FolderUp {
            self.leave_folder();
            return None;
        }
        if b == Button::Lang {
            self.confirm = None;
            if matches!(self.popover, Some(Popover::Lang)) {
                self.popover = None;
            } else {
                self.popover = Some(Popover::Lang);
            }
            return None;
        }
        if b == Button::Menu {
            self.confirm = None;
            if matches!(self.popover, Some(Popover::Menu)) {
                self.popover = None;
            } else {
                self.popover = Some(Popover::Menu);
            }
            return None;
        }
        if b == Button::Add {
            self.confirm = None;
            if matches!(self.popover, Some(Popover::Add)) {
                self.popover = None;
            } else {
                self.popover = Some(Popover::Add);
            }
            return None;
        }
        if b == Button::EpubToc {
            self.confirm = None;
            if matches!(self.popover, Some(Popover::EpubToc)) {
                self.popover = None;
            } else {
                self.popover = Some(Popover::EpubToc);
            }
            return None;
        }
        if b == Button::PdfToc {
            self.confirm = None;
            if matches!(self.popover, Some(Popover::PdfToc)) {
                self.popover = None;
            } else {
                self.popover = Some(Popover::PdfToc);
            }
            return None;
        }
        if b == Button::Signature {
            self.confirm = None;
            if matches!(self.popover, Some(Popover::Signature)) {
                self.popover = None;
            } else {
                self.sig_capture.clear();
                self.sig_cur.clear();
                self.popover = Some(Popover::Signature);
            }
            return None;
        }
        if b == Button::Bookmark {
            self.confirm = None;
            self.toggle_current_page_bookmark();
            return None;
        }
        if b == Button::Stamp {
            self.confirm = None;
            if matches!(self.popover, Some(Popover::Stamps)) {
                self.popover = None;
            } else {
                self.popover = Some(Popover::Stamps);
            }
            return None;
        }
        if b == Button::Unlock {
            return Some(Action::AskPin(self.start_unlock()));
        }
        if b == Button::MergeMode {
            self.merge_mode = !self.merge_mode;
            self.merge_selection.clear();
            self.confirm = None;
            return None;
        }
        if b == Button::MergeGo {
            self.run_merge();
            return None;
        }
        if b == Button::ExtractBookmarks {
            self.run_extract_bookmarks();
            return None;
        }
        if b == Button::Ocr {
            return self.start_ocr();
        }
        if b == Button::ToggleFingerDraw {
            self.finger_draw = !self.finger_draw;
            self.persist_prefs();
            return None;
        }
        if b == Button::LibrarySearch {
            self.confirm = None;
            if self.library_search_query.is_some() {
                self.clear_library_search();
                return None;
            }
            self.library_search_input_open = true;
            return Some(Action::SearchLibrary(String::new()));
        }
        if b == Button::Back {
            self.close();
            if let Some(path) = self.pending_original_sync.take() {
                return Some(Action::SaveOriginal { path, explicit: false });
            }
            return None;
        }
        match b {
            Button::Sidebar => {
                self.popover = None;
                self.set_sidebar_open(!self.sidebar_open);
                return None;
            }
            Button::PageMenu => {
                self.confirm_delete_page = None;
                if matches!(self.popover, Some(Popover::Page)) {
                    self.popover = None;
                } else {
                    self.open_page_menu();
                }
                return None;
            }
            Button::Search => {
                self.popover = None;
                self.confirm_delete_page = None;
                self.search_input_open = true;
                return Some(Action::Search(self.search_query.clone().unwrap_or_default()));
            }
            Button::Save => {
                self.popover = None;
                if let Some(e) = self.save() {
                    self.message = Some(e);
                    return None;
                }
                self.pending_original_sync = None;
                return self
                    .doc_path
                    .clone()
                    .map(|path| Action::SaveOriginal { path, explicit: true });
            }
            Button::Share => {
                self.popover = None;
                if let Some(e) = self.save() {
                    self.message = Some(e);
                    return None;
                }
                return self.doc_path.clone().map(Action::Share);
            }
            Button::Tool(t) => {
                if self.ink == t {
                    if t == Ink::Lasso {
                        self.popover = None;
                    } else if t == Ink::Cover {
                        if matches!(self.popover, Some(Popover::Color { .. })) {
                            self.popover = None;
                        } else {
                            self.open_color_picker();
                        }
                    } else if t == Ink::Shape {
                        use visor_core::motor::annot::Shape;
                        self.shape_kind = match self.shape_kind {
                            Shape::Rect => Shape::Ellipse,
                            Shape::Ellipse => Shape::Line,
                            Shape::Line => Shape::Arrow,
                            Shape::Arrow => Shape::Rect,
                        };
                        self.persist_prefs();
                    } else if matches!(self.popover, Some(Popover::Size)) {
                        self.popover = None;
                    } else {
                        self.open_size_picker();
                    }
                } else {
                    self.ink = t;
                    if t != Ink::Lasso {
                        self.clear_lasso_selection();
                    }
                    self.persist_prefs();
                    if t == Ink::Lasso {
                        self.popover = None;
                    } else if t == Ink::Cover {
                        if matches!(self.popover, Some(Popover::Size)) {
                            self.popover = None;
                        } else if matches!(self.popover, Some(Popover::Color { .. })) {
                            self.open_color_picker();
                        }
                    } else if t == Ink::Eraser && matches!(self.popover, Some(Popover::Color { .. })) {
                        self.popover = None;
                    } else if let Some(Popover::Color { .. }) = self.popover {
                        self.open_color_picker();
                    }
                }
                return None;
            }
            Button::Paste => {
                self.popover = None;
                self.lasso_paste();
                return None;
            }
            Button::Color(k) => {
                let already = match self.ink {
                    Ink::Highlighter => {
                        let same = self.hl_color == k;
                        self.hl_color = k;
                        same
                    }
                    Ink::Cover => {
                        let same = self.cover_color == k;
                        self.cover_color = k;
                        same
                    }
                    _ => {
                        let same = self.pen_color == k;
                        self.pen_color = k;
                        same
                    }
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
                    Ink::Text => {
                        let s = self.text_size_idx == k;
                        self.text_size_idx = k;
                        s
                    }
                    Ink::Eraser => {
                        let s = self.eraser_width_idx == k;
                        self.eraser_width_idx = k;
                        s
                    }
                    Ink::Lasso | Ink::Cover | Ink::Shape => false,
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
            Button::SwipeMode => {
                self.popover = None;
                let on = !self.horizontal_swipe;
                self.set_horizontal_swipe(on);
                self.message = Some(
                    if on {
                        visor_core::i18n::pick(
                            "Horizontal swipe mode",
                            "Modo horizontal: desliza entre páginas",
                            "Horizontales Wischen",
                            "Balayage horizontal",
                            "Deslizar horizontal",
                            "Scorrimento orizzontale",
                        )
                    } else {
                        visor_core::i18n::pick(
                            "Vertical scroll mode",
                            "Modo scroll vertical",
                            "Vertikales Scrollen",
                            "Défilement vertical",
                            "Rolagem vertical",
                            "Scorrimento verticale",
                        )
                    }
                    .into(),
                );
                return None;
            }
            _ => {}
        }
        self.popover = None;
        if matches!(b, Button::Undo | Button::Redo) {
            self.clear_lasso_selection();
        }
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
                    let prev_pages = v.page_count();
                    match v.undo() {
                        Ok(()) => {
                            let changed_pages = v.page_count() != prev_pages;
                            if changed_pages {
                                self.thumb_cache.clear();
                                self.sidebar_last_page = None;
                                self.show_page_toast();
                                self.persist_current_page();
                            }
                            self.schedule_autosave();
                        }
                        Err(e) => self.message = Some(format!("No se pudo deshacer: {e}")),
                    }
                }
            }
            Button::Redo => {
                if v.can_redo() {
                    let prev_pages = v.page_count();
                    match v.redo() {
                        Ok(()) => {
                            let changed_pages = v.page_count() != prev_pages;
                            if changed_pages {
                                self.thumb_cache.clear();
                                self.sidebar_last_page = None;
                                self.show_page_toast();
                                self.persist_current_page();
                            }
                            self.schedule_autosave();
                        }
                        Err(e) => self.message = Some(format!("No se pudo rehacer: {e}")),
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
                    if let Some(epub) = self.epub.as_mut() {
                        epub.scroll = (epub.scroll + dy).clamp(0.0, epub.max_scroll);
                    } else {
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
        if self.poll_bg_saver() {
            again = true;
        }
        // Autoguardado silencioso en segundo plano tras dejar de pintar/borrar (~2 s).
        if let Some(at) = self.autosave_at {
            if Instant::now() >= at {
                if self.stroke.is_some() {
                    self.schedule_autosave();
                } else if let Some(e) = self.autosave_background() {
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
        if again {
            self.invalidate_frame();
        }
        again
    }

    /// La ventana cambió de tamaño.
    pub fn resized(&mut self, w: u32, h: u32) {
        self.invalidate_frame();
        let bar = self.bar_height() as u32;
        self.width = w as f64;
        self.height = h as f64;
        if let Some(v) = self.viewer.as_mut() {
            v.resize(w, h.saturating_sub(bar));
        }
    }
}

/// Caja en pantalla `[x0, y0, x1, y1]` (recortada bajo `bar` y dentro de `w×h`)
/// que cubre los puntos de un trazo con su radio + margen antialiasing.
fn stroke_bounds(pts: &[(f64, f64)], bar: usize, width: f64, w: usize, h: usize) -> Option<[i32; 4]> {
    if pts.is_empty() || w == 0 || h <= bar {
        return None;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for &(x, y) in pts {
        x0 = x0.min(x);
        y0 = y0.min(y + bar as f64);
        x1 = x1.max(x);
        y1 = y1.max(y + bar as f64);
    }
    let pad = (width * 0.5).max(0.6) + 3.0;
    let ix0 = (x0 - pad).floor().clamp(0.0, w as f64) as i32;
    let iy0 = (y0 - pad).floor().clamp(bar as f64, h as f64) as i32;
    let ix1 = (x1 + pad).ceil().clamp(0.0, w as f64) as i32;
    let iy1 = (y1 + pad).ceil().clamp(bar as f64, h as f64) as i32;
    if ix1 <= ix0 || iy1 <= iy0 {
        None
    } else {
        Some([ix0, iy0, ix1, iy1])
    }
}

fn union_rect(a: Option<[i32; 4]>, b: Option<[i32; 4]>) -> Option<[i32; 4]> {
    match (a, b) {
        (Some(x), Some(y)) => Some([x[0].min(y[0]), x[1].min(y[1]), x[2].max(y[2]), x[3].max(y[3])]),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

fn rect_f64_to_i32(r: [f64; 4], w: usize, h: usize) -> [i32; 4] {
    [
        (r[0].floor() as i32 - 2).clamp(0, w as i32),
        (r[1].floor() as i32 - 2).clamp(0, h as i32),
        (r[2].ceil() as i32 + 2).clamp(0, w as i32),
        (r[3].ceil() as i32 + 2).clamp(0, h as i32),
    ]
}

fn rects_overlap(a: [i32; 4], b: [i32; 4]) -> bool {
    a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1]
}

/// Dibuja una imagen RGBA (de un EPUB) escalada en `[x0, x0+draw_w] x [y0, y0+draw_h]`,
/// con remuestreo por vecino más cercano y mezcla simple por canal alfa.
fn blit_rgba(cv: &mut Canvas, x0: f32, y0: f32, draw_w: f32, draw_h: f32, src_w: u32, src_h: u32, rgba: &[u8]) {
    if src_w == 0 || src_h == 0 || draw_w <= 0.0 || draw_h <= 0.0 {
        return;
    }
    let dst_x0 = x0.round() as i32;
    let dst_y0 = y0.round() as i32;
    let dst_x1 = (x0 + draw_w).round() as i32;
    let dst_y1 = (y0 + draw_h).round() as i32;
    let cx0 = dst_x0.clamp(0, cv.w as i32);
    let cx1 = dst_x1.clamp(0, cv.w as i32);
    let cy0 = dst_y0.clamp(0, cv.h as i32);
    let cy1 = dst_y1.clamp(0, cv.h as i32);
    if cx1 <= cx0 || cy1 <= cy0 {
        return;
    }
    let dw = (dst_x1 - dst_x0).max(1) as f32;
    let dh = (dst_y1 - dst_y0).max(1) as f32;
    for py in cy0..cy1 {
        let v = (py - dst_y0) as f32 / dh;
        let sy = ((v * src_h as f32) as u32).min(src_h - 1);
        for px in cx0..cx1 {
            let u = (px - dst_x0) as f32 / dw;
            let sx = ((u * src_w as f32) as u32).min(src_w - 1);
            let idx = ((sy * src_w + sx) * 4) as usize;
            if idx + 3 >= rgba.len() {
                continue;
            }
            let (r, g, b, a) = (rgba[idx] as u32, rgba[idx + 1] as u32, rgba[idx + 2] as u32, rgba[idx + 3] as u32);
            let dst_idx = py as usize * cv.w + px as usize;
            if a == 255 {
                cv.px[dst_idx] = (r << 16) | (g << 8) | b;
            } else if a > 0 {
                let d = cv.px[dst_idx];
                let ia = 255 - a;
                let dr = (r * a + ((d >> 16) & 0xFF) * ia + 128) / 255;
                let dg = (g * a + ((d >> 8) & 0xFF) * ia + 128) / 255;
                let db = (b * a + (d & 0xFF) * ia + 128) / 255;
                cv.px[dst_idx] = (dr << 16) | (dg << 8) | db;
            }
        }
    }
}

/// Lo que pide el usuario y hace la app (con el sistema).
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Import(PathBuf),
    ImportFolder(PathBuf),
    CreateFolder,
    Open(PathBuf),
    Remove(PathBuf),
    EditText { initial: String, allow_delete: bool },
    Search(String),
    /// Igual que `Search`, pero el resultado se aplica a filtrar la biblioteca
    /// (no la búsqueda dentro de un PDF abierto).
    SearchLibrary(String),
    Share(PathBuf),
    SaveOriginal { path: PathBuf, explicit: bool },
    /// Pide mostrar el cuadro nativo de PIN con este título (crear, confirmar o desbloquear).
    AskPin(String),
    /// Pide reconocer el texto (OCR) de una página ya renderizada en RGBA.
    RunOcr { w: u32, h: u32, rgba: Vec<u8> },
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
        if busy {
            let progress = self.platform.import_progress();
            if self.screen.set_import_progress(progress) {
                changed = true;
            }
        }
        if let Some(tr) = self.platform.take_text() {
            self.screen.finish_text_edit(tr);
            changed = true;
        }
        if let Some(fr) = self.platform.take_folder() {
            if self.screen.finish_folder_input(fr) {
                changed = true;
            }
        }
        changed
    }

    fn act(&mut self, a: Action) {
        match a {
            Action::Import(dir) => {
                if let Err(e) = self.platform.import(&dir) {
                    self.screen.set_message(e);
                }
            }
            Action::ImportFolder(dir) => {
                if let Err(e) = self.platform.import_folder(&dir) {
                    self.screen.set_message(e);
                }
            }
            Action::CreateFolder => {
                if let Err(e) = self.platform.create_folder() {
                    self.screen.cancel_folder_input();
                    self.screen.set_message(e);
                }
            }
            Action::Open(p) => self.open(&p),
            Action::Remove(p) => {
                let res = if p.is_dir() {
                    std::fs::remove_dir_all(&p)
                } else {
                    std::fs::remove_file(&p)
                };
                if let Err(e) = res {
                    self.screen.set_message(format!("No se pudo quitar: {e}"));
                } else {
                    self.screen.forget_page(&p);
                }
                self.screen.refresh_library();
            }
            Action::EditText { initial, allow_delete } => {
                if let Err(e) = self.platform.edit_text(&initial, allow_delete) {
                    self.screen.cancel_text_edit();
                    self.screen.set_message(e);
                }
            }
            Action::Search(initial) => {
                if let Err(e) = self.platform.search(&initial) {
                    self.screen.cancel_search_input();
                    self.screen.set_message(e);
                }
            }
            Action::SearchLibrary(initial) => {
                if let Err(e) = self.platform.search(&initial) {
                    self.screen.cancel_library_search_input();
                    self.screen.set_message(e);
                }
            }
            Action::AskPin(title) => {
                if let Err(e) = self.platform.ask_pin(&title) {
                    self.screen.cancel_pin_input();
                    self.screen.set_message(e);
                }
            }
            Action::RunOcr { w, h, rgba } => {
                if let Err(e) = self.platform.run_ocr(&rgba, w, h) {
                    self.screen.finish_ocr(OcrResult::Error(e));
                }
            }
            Action::Share(p) => {
                if let Err(e) = self.platform.share(&p) {
                    self.screen.set_message(e);
                }
            }
            Action::SaveOriginal { path, explicit } => {
                if let Err(e) = self.platform.save_to_original(&path) {
                    if explicit {
                        self.screen.set_message(e);
                    }
                }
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
#[unsafe(no_mangle)]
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
        // La prueba usa el lápiz de verdad; desde que "escribir" (dedo o
        // lápiz) depende del interruptor, hay que encenderlo para probar
        // bolígrafo/subrayador/goma igual que antes.
        s.finger_draw = true;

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
    fn interruptor_dedo_dibuja_permite_marcar_con_el_dedo_sin_lapiz() {
        let dir = std::env::temp_dir().join(format!("cota-dedo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../motor/tests/fixtures/formulario.pdf");
        let pdf = dir.join("plano.pdf");
        std::fs::copy(&src, &pdf).unwrap();
        let mut s = Screen::new(1.0);
        s.set_library(dir.clone());
        s.open(&pdf, Box::new(|| {}));
        let (w, h) = (900, 1200);
        let mut buf = vec![0u32; w * h];
        s.paint(&mut buf, w, h);
        let top = s.bar_height();
        let inks = |s: &Screen| s.viewer.as_ref().unwrap().annotations(0).iter().filter(|a| a.subtype == "Ink").count();

        // Por omisión, el dedo sigue sin pintar (no rompe el desplazamiento normal).
        assert!(!s.finger_draw);
        s.set_ink(Ink::Pen);
        s.touch(7, TouchPhase::Started, 200.0, top + 700.0);
        s.touch(7, TouchPhase::Moved, 500.0, top + 760.0);
        s.touch(7, TouchPhase::Ended, 500.0, top + 760.0);
        assert_eq!(inks(&s), 0, "con el interruptor apagado, el dedo no debe pintar");

        // Activa el interruptor desde la barra flotante de herramientas (el mismo
        // botón que toca el usuario en la pantalla).
        let toggle_r = s.palette_buttons.iter().find(|(b, _)| *b == Button::ToggleFingerDraw).expect("interruptor de dedo").1;
        let (tx, ty) = ((toggle_r[0] + toggle_r[2]) * 0.5, (toggle_r[1] + toggle_r[3]) * 0.5);
        s.touch(1, TouchPhase::Started, tx, ty);
        s.touch(1, TouchPhase::Ended, tx, ty);
        assert!(s.finger_draw);

        // Ahora el mismo arrastre con el dedo sí pinta con el Lápiz.
        s.touch(7, TouchPhase::Started, 200.0, top + 700.0);
        s.touch(7, TouchPhase::Moved, 500.0, top + 760.0);
        s.touch(7, TouchPhase::Ended, 500.0, top + 760.0);
        assert_eq!(inks(&s), 1, "con el interruptor encendido, el dedo debe pintar con el Lápiz");

        // Un segundo dedo (pellizco) cancela el trazo en curso en vez de pintarlo.
        s.touch(8, TouchPhase::Started, 210.0, top + 705.0);
        s.touch(9, TouchPhase::Started, 400.0, top + 705.0);
        s.touch(8, TouchPhase::Cancelled, 210.0, top + 705.0);
        s.touch(9, TouchPhase::Cancelled, 400.0, top + 705.0);
        assert_eq!(inks(&s), 1, "pellizco con dos dedos no debe agregar un trazo");

        // Persiste tras reabrir la biblioteca.
        s.close();
        let mut s2 = Screen::new(1.0);
        s2.set_library(dir.clone());
        assert!(s2.finger_draw, "el interruptor debe persistir");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn herramienta_forma_dibuja_rectangulo_ovalo_linea_y_flecha_con_el_dedo() {
        let dir = std::env::temp_dir().join(format!("cota-forma-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../motor/tests/fixtures/formulario.pdf");
        let pdf = dir.join("plano.pdf");
        std::fs::copy(&src, &pdf).unwrap();
        let mut s = Screen::new(1.0);
        s.set_library(dir.clone());
        s.open(&pdf, Box::new(|| {}));
        let (w, h) = (900, 1200);
        let mut buf = vec![0u32; w * h];
        s.paint(&mut buf, w, h);
        let top = s.bar_height();
        let count_sub = |s: &Screen, sub: &str| s.viewer.as_ref().unwrap().annotations(0).iter().filter(|a| a.subtype == sub).count();

        // Selecciona la herramienta Forma desde la barra flotante.
        let tool_r = s.palette_buttons.iter().find(|(b, _)| *b == Button::Tool(Ink::Shape)).expect("botón de forma").1;
        let (tx, ty) = ((tool_r[0] + tool_r[2]) * 0.5, (tool_r[1] + tool_r[3]) * 0.5);
        s.touch(1, TouchPhase::Started, tx, ty);
        s.touch(1, TouchPhase::Ended, tx, ty);
        assert_eq!(s.ink, Ink::Shape);
        assert_eq!(s.shape_kind, visor_core::motor::annot::Shape::Arrow, "por omisión dibuja flechas");

        // Con el dedo (sin activar el interruptor «el dedo dibuja») ya se puede marcar.
        assert!(!s.finger_draw);
        s.touch(7, TouchPhase::Started, 200.0, top + 700.0);
        s.touch(7, TouchPhase::Moved, 500.0, top + 760.0);
        s.touch(7, TouchPhase::Ended, 500.0, top + 760.0);
        assert_eq!(count_sub(&s, "Line"), 1, "la flecha se guarda como anotación Line con punta abierta");

        // Toca otra vez el botón ya activo para ciclar: Arrow -> Rect.
        s.touch(2, TouchPhase::Started, tx, ty);
        s.touch(2, TouchPhase::Ended, tx, ty);
        assert_eq!(s.shape_kind, visor_core::motor::annot::Shape::Rect);
        s.touch(7, TouchPhase::Started, 200.0, top + 700.0);
        s.touch(7, TouchPhase::Moved, 500.0, top + 760.0);
        s.touch(7, TouchPhase::Ended, 500.0, top + 760.0);
        assert_eq!(count_sub(&s, "Square"), 1);

        // Rect -> Ellipse.
        s.touch(3, TouchPhase::Started, tx, ty);
        s.touch(3, TouchPhase::Ended, tx, ty);
        assert_eq!(s.shape_kind, visor_core::motor::annot::Shape::Ellipse);
        s.touch(7, TouchPhase::Started, 200.0, top + 700.0);
        s.touch(7, TouchPhase::Moved, 500.0, top + 760.0);
        s.touch(7, TouchPhase::Ended, 500.0, top + 760.0);
        assert_eq!(count_sub(&s, "Circle"), 1);

        // Ellipse -> Line.
        s.touch(4, TouchPhase::Started, tx, ty);
        s.touch(4, TouchPhase::Ended, tx, ty);
        assert_eq!(s.shape_kind, visor_core::motor::annot::Shape::Line);
        s.touch(7, TouchPhase::Started, 200.0, top + 700.0);
        s.touch(7, TouchPhase::Moved, 500.0, top + 760.0);
        s.touch(7, TouchPhase::Ended, 500.0, top + 760.0);
        assert_eq!(count_sub(&s, "Line"), 2, "ya había 1 Line de la flecha; ahora hay 2");

        // Line -> Arrow (vuelve al principio del ciclo).
        s.touch(5, TouchPhase::Started, tx, ty);
        s.touch(5, TouchPhase::Ended, tx, ty);
        assert_eq!(s.shape_kind, visor_core::motor::annot::Shape::Arrow);

        // Un arrastre demasiado corto no deja nada (igual que Cover).
        s.touch(7, TouchPhase::Started, 200.0, top + 700.0);
        s.touch(7, TouchPhase::Ended, 201.0, top + 701.0);
        assert_eq!(count_sub(&s, "Square") + count_sub(&s, "Circle") + count_sub(&s, "Line"), 4, "el arrastre mínimo no debe crear nada nuevo");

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
        let (_, row_r, _, q_r, _) = s.rows[0];
        let y = (row_r[1] + row_r[3]) * 0.5;
        s.touch(1, TouchPhase::Started, row_r[0] + 80.0, y);
        let (a, _) = s.touch(1, TouchPhase::Ended, row_r[0] + 80.0, y);
        assert_eq!(a, Some(Action::Open(dir.join("Planta baja.pdf"))));
        // «Quitar»: el primer toque pregunta, el segundo quita.
        let qx = (q_r[0] + q_r[2]) * 0.5;
        s.touch(1, TouchPhase::Started, qx, y);
        assert_eq!(s.touch(1, TouchPhase::Ended, qx, y).0, None);
        s.paint(&mut buf, w, h);
        let (_, _, _, q_r2, _) = s.rows[0];
        let qx2 = (q_r2[0] + q_r2[2]) * 0.5;
        s.touch(1, TouchPhase::Started, qx2, y);
        std::thread::sleep(std::time::Duration::from_millis(350));
        let (a, _) = s.touch(1, TouchPhase::Ended, qx2, y);
        assert_eq!(a, Some(Action::Remove(dir.join("Planta baja.pdf"))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdf_protegido_pide_contrasena_y_reintenta() {
        let dir = std::env::temp_dir().join(format!("cota-pwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../motor/tests/fixtures/aes_256_clave.pdf");
        let pdf_path = dir.join("secreto.pdf");
        std::fs::copy(&src, &pdf_path).unwrap();

        let mut s = Screen::new(1.0);
        s.set_library(dir.clone());

        // 1. Abrir sin contraseña: no debe mostrarse como error genérico, sino
        // dejar pendiente la pregunta de contraseña.
        s.open(&pdf_path, Box::new(|| {}));
        assert!(s.is_asking_password());
        assert!(s.viewer.is_none());

        // 2. Contraseña incorrecta: sigue pidiéndola, y avisa que estuvo mal.
        assert!(s.finish_password_input(PasswordResult::Submit("mala".into()), Box::new(|| {})));
        assert!(s.is_asking_password());
        assert!(s.viewer.is_none());
        assert!(s.message.is_some(), "debe avisar que la contraseña no sirvió");

        // 3. Contraseña correcta: abre el documento y deja de pedirla.
        assert!(s.finish_password_input(PasswordResult::Submit("abc".into()), Box::new(|| {})));
        assert!(!s.is_asking_password());
        assert!(s.viewer.is_some(), "debió abrir el PDF con la contraseña correcta");

        s.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdf_protegido_cancelar_no_reintenta() {
        let dir = std::env::temp_dir().join(format!("cota-pwd-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../motor/tests/fixtures/aes_256_clave.pdf");
        let pdf_path = dir.join("secreto.pdf");
        std::fs::copy(&src, &pdf_path).unwrap();

        let mut s = Screen::new(1.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        assert!(s.is_asking_password());
        assert!(s.finish_password_input(PasswordResult::Cancel, Box::new(|| {})));
        assert!(!s.is_asking_password());
        assert!(s.viewer.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sumario_pdf_navega_entre_capitulos() {
        let dir = std::env::temp_dir().join(format!("cota-toc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("con_sumario.pdf");

        // PDF mínimo de 2 páginas con /Outlines: «Capítulo 1» (pág. 1, con un hijo
        // «Sección 1.1») y «Capítulo 2» (pág. 2).
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offs = vec![0usize];
        let mut add = |body: &[u8], out: &mut Vec<u8>| -> usize {
            let id = offs.len();
            offs.push(out.len());
            out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
            id
        };
        add(b"<< /Type /Page /Parent 3 0 R /MediaBox [0 0 612 792] >>", &mut out);
        add(b"<< /Type /Page /Parent 3 0 R /MediaBox [0 0 612 792] >>", &mut out);
        add(b"<< /Type /Pages /Kids [1 0 R 2 0 R] /Count 2 >>", &mut out);
        add(b"<< /Type /Outlines /First 5 0 R /Last 6 0 R /Count 2 >>", &mut out);
        add(
            b"<< /Title (Capitulo 1) /Parent 4 0 R /Next 6 0 R /First 7 0 R /Last 7 0 R /Count 1 /Dest [1 0 R /XYZ 0 750 0] >>",
            &mut out,
        );
        add(b"<< /Title (Capitulo 2) /Parent 4 0 R /Prev 5 0 R /Dest [2 0 R /XYZ 0 750 0] >>", &mut out);
        add(b"<< /Title (Seccion 1.1) /Parent 5 0 R /Dest [1 0 R /FitH 500] >>", &mut out);
        add(b"<< /Type /Catalog /Pages 3 0 R /Outlines 4 0 R >>", &mut out);
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offs.len()).as_bytes());
        for &o in &offs[1..] {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 8 0 R >>\nstartxref\n{xref}\n%%EOF\n", offs.len()).as_bytes());
        std::fs::write(&pdf_path, &out).unwrap();

        let mut s = Screen::new(1.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        assert!(s.viewer.is_some(), "el PDF con sumario debe abrir sin problemas");
        assert!(s.viewer.as_ref().unwrap().has_outlines());
        assert_eq!(s.viewer.as_ref().unwrap().current_page(), 0);

        let (w, h) = (900, 1200);
        let mut buf = vec![0u32; w * h];
        s.paint(&mut buf, w, h);
        let toc_r = s.buttons.iter().find(|(b, _)| *b == Button::PdfToc).expect("botón de sumario").1;
        s.touch(1, TouchPhase::Started, (toc_r[0] + toc_r[2]) * 0.5, (toc_r[1] + toc_r[3]) * 0.5);
        assert_eq!(s.popover, Some(Popover::PdfToc));

        s.paint(&mut buf, w, h);
        // Debe listar 3 filas (2 capítulos + 1 sección hija, sangrada) en orden.
        assert_eq!(s.popover_hits.iter().filter(|(h, _)| matches!(h, PopHit::PdfGoto(_))).count(), 3);
        // Orden del aplanado (profundidad primero): Capítulo 1 (0), Sección 1.1 (1,
        // hija de Capítulo 1), Capítulo 2 (2).
        let cap2_r = s
            .popover_hits
            .iter()
            .find(|(h, _)| *h == PopHit::PdfGoto(2))
            .expect("fila «Capítulo 2»")
            .1;
        s.touch(2, TouchPhase::Started, (cap2_r[0] + cap2_r[2]) * 0.5, (cap2_r[1] + cap2_r[3]) * 0.5);
        assert_eq!(s.viewer.as_ref().unwrap().current_page(), 1, "debió saltar a la página 2");
        assert_eq!(s.popover, None, "el sumario se cierra al tocar un elemento");

        s.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tema_claro_se_activa_desde_el_menu_y_persiste() {
        let dir = std::env::temp_dir().join(format!("cota-tema-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        ui_tablet::set_light_theme(false);
        let mut s = Screen::new(1.0);
        s.set_library(dir.clone());
        assert!(!ui_tablet::is_light_theme(), "oscuro por defecto");

        let (w, h) = (900, 1200);
        let mut buf = vec![0u32; w * h];
        // Abre el menú ☰ y toca la fila «Tema claro».
        assert!(s.button(Button::Menu).is_none());
        s.paint(&mut buf, w, h);
        let row = s
            .popover_hits
            .iter()
            .find(|(h, _)| *h == PopHit::ToggleLightTheme)
            .map(|h| h.1)
            .expect("fila de tema claro en el menú");
        let (rx, ry) = ((row[0] + row[2]) * 0.5, (row[1] + row[3]) * 0.5);
        s.touch(1, TouchPhase::Started, rx, ry);
        s.touch(1, TouchPhase::Ended, rx, ry);
        assert!(ui_tablet::is_light_theme(), "se activó al tocar la fila");

        // Persiste: una Screen nueva sobre la misma biblioteca lo carga activado.
        let mut s2 = Screen::new(1.0);
        ui_tablet::set_light_theme(false); // simula reinicio de la app (variable global reseteada)
        s2.set_library(dir.clone());
        assert!(ui_tablet::is_light_theme(), "la preferencia persistida reactiva el tema claro");

        // Lo apaga de nuevo y deja el estado global limpio para el resto de tests.
        ui_tablet::set_light_theme(false);
        s2.persist_prefs();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trabar_desenho_impide_marcar_con_el_dedo_y_con_el_lapiz() {
        let dir = std::env::temp_dir().join(format!("cota-traba-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../motor/tests/fixtures/formulario.pdf");
        let pdf = dir.join("plano.pdf");
        std::fs::copy(&src, &pdf).unwrap();
        let mut s = Screen::new(1.0);
        s.set_library(dir.clone());
        s.open(&pdf, Box::new(|| {}));
        let (w, h) = (900, 1200);
        let mut buf = vec![0u32; w * h];
        s.paint(&mut buf, w, h);
        let top = s.bar_height();
        let inks = |s: &Screen| s.viewer.as_ref().unwrap().annotations(0).iter().filter(|a| a.subtype == "Ink").count();

        // Activa el interruptor «el dedo dibuja» y selecciona el Lápiz: sin la
        // traba, un arrastre con el dedo ya pintaría (lo confirmamos luego).
        s.finger_draw = true;
        s.set_ink(Ink::Pen);
        assert!(!s.draw_locked);

        // Activa «Trabar el dibujo» desde el menú ☰.
        assert!(s.button(Button::Menu).is_none());
        s.paint(&mut buf, w, h);
        let row = s.popover_hits.iter().find(|(h, _)| *h == PopHit::ToggleDrawLocked).map(|h| h.1).expect("fila de trabar el dibujo");
        let (rx, ry) = ((row[0] + row[2]) * 0.5, (row[1] + row[3]) * 0.5);
        s.touch(1, TouchPhase::Started, rx, ry);
        s.touch(1, TouchPhase::Ended, rx, ry);
        assert!(s.draw_locked, "se activó al tocar la fila");

        // Con el dedo y Lápiz + «el dedo dibuja» ON: ya no pinta nada (antes sí pintaría).
        s.touch(7, TouchPhase::Started, 200.0, top + 700.0);
        s.touch(7, TouchPhase::Moved, 500.0, top + 760.0);
        s.touch(7, TouchPhase::Ended, 500.0, top + 760.0);
        assert_eq!(inks(&s), 0, "trabado: el dedo no debe pintar aunque el interruptor esté activo");

        // Con Cover (que normalmente siempre pinta con cualquier toque) tampoco.
        s.set_ink(Ink::Cover);
        s.touch(8, TouchPhase::Started, 200.0, top + 700.0);
        s.touch(8, TouchPhase::Moved, 500.0, top + 760.0);
        s.touch(8, TouchPhase::Ended, 500.0, top + 760.0);
        assert!(s.viewer.as_ref().unwrap().annotations(0).iter().all(|a| a.subtype != "Square"), "trabado: ni Cover debe pintar");

        // El lápiz (S Pen) de verdad tampoco pinta: cae en el camino de desplazamiento.
        s.set_ink(Ink::Pen);
        let (r0, _) = s.pen(TouchPhase::Started, 300.0, top + 500.0, false);
        assert!(r0.is_none());
        s.pen(TouchPhase::Moved, 300.0, top + 650.0, false);
        s.pen(TouchPhase::Ended, 300.0, top + 650.0, false);
        assert_eq!(inks(&s), 0, "trabado: ni el lápiz real debe pintar");

        // Al destrabar, todo vuelve a funcionar igual que antes.
        s.draw_locked = false;
        s.pen_until = 0.0; // simula que pasó el período de gracia tras usar el lápiz real arriba.
        s.touch(9, TouchPhase::Started, 200.0, top + 700.0);
        s.touch(9, TouchPhase::Moved, 500.0, top + 760.0);
        s.touch(9, TouchPhase::Ended, 500.0, top + 760.0);
        assert_eq!(inks(&s), 1, "destrabado: el dedo vuelve a pintar con el Lápiz");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn firma_reutilizable_se_dibuja_guarda_coloca_y_persiste() {
        let dir = std::env::temp_dir().join(format!("cota-firma-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("contrato.pdf");
        {
            use visor_core::motor::object::{Dict, Object};
            use visor_core::motor::writer::write_fresh;
            let mut cat = Dict::new();
            cat.insert(b"Type".to_vec(), Object::Name(b"Catalog".to_vec()));
            cat.insert(b"Pages".to_vec(), Object::Ref(ObjRef::new(2, 0)));
            let mut pages = Dict::new();
            pages.insert(b"Type".to_vec(), Object::Name(b"Pages".to_vec()));
            pages.insert(b"Kids".to_vec(), Object::Array(vec![Object::Ref(ObjRef::new(3, 0))]));
            pages.insert(b"Count".to_vec(), Object::Int(1));
            let mut pg = Dict::new();
            pg.insert(b"Type".to_vec(), Object::Name(b"Page".to_vec()));
            pg.insert(b"Parent".to_vec(), Object::Ref(ObjRef::new(2, 0)));
            pg.insert(
                b"MediaBox".to_vec(),
                Object::Array(vec![Object::Int(0), Object::Int(0), Object::Int(595), Object::Int(842)]),
            );
            let bytes = write_fresh(&[Object::Dict(cat), Object::Dict(pages), Object::Dict(pg)], ObjRef::new(1, 0), None);
            std::fs::write(&pdf_path, bytes).unwrap();
        }

        let (w, h) = (1000, 1400);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        assert_eq!(s.viewer.as_ref().unwrap().annotations(0).len(), 0);

        // 1. Abre el panel de firma y dibuja 2 trazos dentro del cuadro.
        assert!(s.button(Button::Signature).is_none());
        assert!(matches!(s.popover, Some(Popover::Signature)));
        s.paint(&mut buf, w, h);
        let pad = s.sig_pad_rect.expect("panel de dibujo de firma");
        let (px, py) = (pad[0] + 20.0, pad[1] + 60.0);
        s.touch(1, TouchPhase::Started, px, py);
        s.touch(1, TouchPhase::Moved, px + 40.0, py - 20.0);
        s.touch(1, TouchPhase::Ended, px + 40.0, py - 20.0);
        s.touch(1, TouchPhase::Started, px + 10.0, py + 10.0);
        s.touch(1, TouchPhase::Moved, px + 60.0, py + 10.0);
        s.touch(1, TouchPhase::Ended, px + 60.0, py + 10.0);
        assert_eq!(s.sig_capture.len(), 2, "2 trazos capturados en el panel");

        // 2. Guardar la firma: queda normalizada y persistida en disco.
        s.paint(&mut buf, w, h);
        let save_r = s
            .popover_hits
            .iter()
            .find(|(h, _)| *h == PopHit::SigSave)
            .map(|h| h.1)
            .expect("botón Guardar habilitado con trazos dibujados");
        let (sx, sy) = ((save_r[0] + save_r[2]) * 0.5, (save_r[1] + save_r[3]) * 0.5);
        s.touch(2, TouchPhase::Started, sx, sy);
        s.touch(2, TouchPhase::Ended, sx, sy);
        assert!(s.saved_signature.is_some());
        assert!(dir.join(".cota_firma.txt").exists());

        // 3. Colocar la firma guardada en la página actual: añade trazos reales.
        s.paint(&mut buf, w, h);
        let place_r = s
            .popover_hits
            .iter()
            .find(|(h, _)| *h == PopHit::SigPlace)
            .map(|h| h.1)
            .expect("botón «Colocar en la página» visible con firma guardada");
        let (plx, ply) = ((place_r[0] + place_r[2]) * 0.5, (place_r[1] + place_r[3]) * 0.5);
        s.touch(3, TouchPhase::Started, plx, ply);
        s.touch(3, TouchPhase::Ended, plx, ply);
        assert!(s.popover.is_none(), "el panel se cierra al colocar");
        assert_eq!(s.viewer.as_ref().unwrap().annotations(0).len(), 2, "2 trazos de la firma insertados");

        // 4. La firma sigue disponible al recargar la biblioteca desde cero.
        s.viewer = None;
        let mut s2 = Screen::new(2.0);
        s2.set_library(dir.clone());
        assert!(s2.saved_signature.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn estrella_de_favorito_fija_pdf_primero_y_persiste() {
        let dir = std::env::temp_dir().join(format!("cota-fav-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a_viejo.pdf"), b"%PDF-1.4").unwrap();
        std::fs::write(dir.join("z_nuevo.pdf"), b"%PDF-1.4").unwrap();
        // Fuerza orden por nombre distinto del de fecha para notar el cambio al fijar.
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        let f = std::fs::File::open(dir.join("z_nuevo.pdf")).unwrap();
        f.set_modified(old).unwrap();

        let mut s = Screen::new(1.0);
        s.set_library(dir.clone());
        // Sin favoritos: el más reciente (a_viejo.pdf, mtime real/ahora) va primero.
        assert_eq!(s.entries()[0].name, "a_viejo");

        let (w, h) = (900, 1200);
        let mut buf = vec![0u32; w * h];
        s.paint(&mut buf, w, h);
        // Toca la estrella de la 2ª tarjeta (z_nuevo) para fijarla como favorita.
        let fav_r = s.rows[1].4.expect("estrella de favorito en tarjeta PDF");
        let (fx, fy) = ((fav_r[0] + fav_r[2]) * 0.5, (fav_r[1] + fav_r[3]) * 0.5);
        s.touch(1, TouchPhase::Started, fx, fy);
        s.touch(1, TouchPhase::Ended, fx, fy);
        assert!(s.is_favorite(&dir.join("z_nuevo.pdf")));
        assert_eq!(s.entries()[0].name, "z_nuevo", "favorito debe ir primero aunque sea más viejo");

        // Persiste tras recargar la biblioteca desde cero.
        let mut s2 = Screen::new(1.0);
        s2.set_library(dir.clone());
        assert!(s2.is_favorite(&dir.join("z_nuevo.pdf")));
        assert_eq!(s2.entries()[0].name, "z_nuevo");

        // Tocar la estrella otra vez lo quita.
        s2.paint(&mut buf, w, h);
        let fav_r2 = s2.rows[0].4.expect("estrella en la tarjeta ahora fijada");
        let (fx2, fy2) = ((fav_r2[0] + fav_r2[2]) * 0.5, (fav_r2[1] + fav_r2[3]) * 0.5);
        s2.touch(2, TouchPhase::Started, fx2, fy2);
        s2.touch(2, TouchPhase::Ended, fx2, fy2);
        assert!(!s2.is_favorite(&dir.join("z_nuevo.pdf")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn busqueda_de_biblioteca_encuentra_en_subcarpetas() {
        let dir = std::env::temp_dir().join(format!("cota-search-lib-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(dir.join("Matemáticas")).unwrap();
        std::fs::create_dir_all(dir.join("Historia")).unwrap();
        std::fs::write(dir.join("Matemáticas").join("Cálculo avanzado.pdf"), b"%PDF-1.4").unwrap();
        std::fs::write(dir.join("Historia").join("Revolución francesa.pdf"), b"%PDF-1.4").unwrap();
        std::fs::write(dir.join("notas sueltas.pdf"), b"%PDF-1.4").unwrap();

        let mut s = Screen::new(1.0);
        s.set_library(dir.clone());
        assert_eq!(s.entries().len(), 3, "2 carpetas + 1 PDF en la raíz");

        let (w, h) = (900, 1200);
        let mut buf = vec![0u32; w * h];
        s.paint(&mut buf, w, h);
        let search_r = s.buttons.iter().find(|(b, _)| *b == Button::LibrarySearch).expect("botón de buscar").1;
        s.touch(1, TouchPhase::Started, (search_r[0] + search_r[2]) * 0.5, (search_r[1] + search_r[3]) * 0.5);
        assert!(s.is_searching_library_input());

        // Busca «cálculo»: debe encontrar el PDF en Matemáticas, sin importar la carpeta.
        assert!(s.finish_library_search_input(SearchResult::Query("cálculo".into())));
        assert_eq!(s.entries().len(), 1);
        assert_eq!(s.entries()[0].name, "Cálculo avanzado");
        assert_eq!(s.library_search_query(), Some("cálculo"));

        // Limpiar la búsqueda vuelve a la navegación normal de la carpeta actual.
        s.clear_library_search();
        assert_eq!(s.entries().len(), 3);
        assert_eq!(s.library_search_query(), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn boton_fab_mas_abre_menu_y_dispara_importar() {
        let dir = std::env::temp_dir().join(format!("cota-fab-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Screen::new(1.0);
        s.set_library(dir.clone());
        let (w, h) = (800, 1280);
        let mut buf = vec![0u32; w * h];
        s.paint(&mut buf, w, h);

        // El «+» vive abajo del todo, lejos de la barra superior: antes se perdía
        // porque el toque solo miraba `self.buttons` dentro de la barra.
        let fab_r = s.buttons.iter().find(|(b, _)| *b == Button::Add).expect("botón +").1;
        assert!(fab_r[1] > s.bar_height(), "el FAB debe estar fuera de la barra para que esta prueba valga algo");
        let (fx, fy) = ((fab_r[0] + fab_r[2]) * 0.5, (fab_r[1] + fab_r[3]) * 0.5);
        let (a0, redraw0) = s.touch(1, TouchPhase::Started, fx, fy);
        s.touch(1, TouchPhase::Ended, fx, fy);
        assert_eq!(a0, None);
        assert!(redraw0);
        assert_eq!(s.popover, Some(Popover::Add));

        // El menú debe listar las 3 acciones y disparar Import() al tocar «Importar archivo».
        s.paint(&mut buf, w, h);
        let imp_r = s
            .popover_hits
            .iter()
            .find(|(h, _)| *h == PopHit::QuickButton(Button::Import))
            .expect("fila «Importar archivo»")
            .1;
        let (ix, iy) = ((imp_r[0] + imp_r[2]) * 0.5, (imp_r[1] + imp_r[3]) * 0.5);
        let (a1, _) = s.touch(2, TouchPhase::Started, ix, iy);
        assert_eq!(a1, Some(Action::Import(dir.clone())));
        assert_eq!(s.popover, None);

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
            s.finger_draw = true; // la prueba dibuja con el lápiz real.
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

            // Simular que pasaron 2 segundos sin cerrar ni pausar la app:
            // el autoguardado se despacha al hilo en segundo plano sin bloquear `tick()`.
            s.autosave_at = Some(Instant::now() - Duration::from_millis(10));
            s.tick();
            assert!(s.autosave_at.is_none());
            // Esperar a que termine el hilo en segundo plano y recoger el resultado con `tick()`.
            let finished = s.bg_saver.wait_idle();
            assert!(s.apply_bg_done(finished).is_none());
            assert!(
                !s.viewer.as_ref().unwrap().is_dirty(),
                "al terminar el autoguardado en segundo plano debe limpiarse dirty"
            );
            assert!(
                std::fs::metadata(&pdf_path).unwrap().len() > orig_len,
                "el autoguardado debió escribir el PDF"
            );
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
        assert_eq!(buf[10 * w + 40], TOP_BAR_BG());
        assert!(!s.buttons.is_empty());
        for (_, r) in &s.buttons {
            assert!(r[1] >= 64.0, "botón de biblioteca solapado con barra de estado: {r:?}");
        }

        // En documento: los botones de navegación y herramientas también quedan bajo la barra de estado.
        s.open(&pdf_path, Box::new(|| {}));
        s.paint(&mut buf, w, h);
        assert_eq!(buf[10 * w + 40], TOP_BAR_BG());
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

    #[test]
    fn subrayador_recto_endereza_y_permite_modo_libre() {
        let dir = std::env::temp_dir().join(format!("cota-recto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("apuntes.pdf");
        let pdf = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
            2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
            3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            xref\n0 4\n0000000000 65535 f\r\n0000000009 00000 n\r\n0000000058 00000 n\r\n0000000115 00000 n\r\n\
            trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n182\n%%EOF\n";
        std::fs::write(&pdf_path, pdf).unwrap();

        let (w, h) = (900, 1200);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(1.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        s.paint(&mut buf, w, h);

        assert!(s.straight_highlight());
        // Subrayado natural algo tembloroso casi horizontal: al soltar se endereza a
        // una recta horizontal perfecta (2 puntos) centrada en el trazo.
        let raw: Vec<(f64, f64)> = (0..=20)
            .map(|i| (100.0 + i as f64 * 15.0, 300.0 + (i as f64 * 0.35).sin() * 8.0 + i as f64 * 0.4))
            .collect();
        let straight = s.straighten_stroke(&raw);
        assert_eq!(straight.len(), 2);
        assert!((straight[0].1 - straight[1].1).abs() < 1e-6, "debe nivelarse horizontal: {straight:?}");
        assert!((straight[1].0 - raw.last().unwrap().0).abs() < 1e-6);

        // Subrayado en diagonal recta (45°): recta limpia de principio a fin sin forzar horizontal.
        let diag = s.straighten_stroke(&[(100.0, 200.0), (160.0, 260.0), (220.0, 320.0)]);
        assert_eq!(diag.len(), 2);
        assert_eq!(diag[0], (100.0, 200.0));
        assert_eq!(diag[1], (220.0, 320.0));

        // Rodear una palabra (círculo) o hacer una L / curva marcada NO se endereza: se queda libre.
        let circle: Vec<(f64, f64)> = (0..=24)
            .map(|i| {
                let a = i as f64 / 24.0 * std::f64::consts::TAU;
                (250.0 + a.cos() * 45.0, 250.0 + a.sin() * 30.0)
            })
            .collect();
        assert_eq!(s.straighten_stroke(&circle).len(), circle.len(), "un círculo debe quedarse libre");
        let l_shape = vec![(100.0, 200.0), (100.0, 300.0), (220.0, 300.0)];
        assert_eq!(s.straighten_stroke(&l_shape).len(), 3, "una L no debe convertirse en recta");

        // Subrayar en el documento con el modo recto activado: mientras se dibuja es libre
        // y al soltar se guarda recto.
        s.set_ink(Ink::Highlighter);
        let top = s.bar_height();
        s.pen(TouchPhase::Started, 150.0, top + 300.0, false);
        for i in 1..=15 {
            let wob = (i as f64 * 0.4).sin() * 7.0;
            s.pen(TouchPhase::Moved, 150.0 + i as f64 * 20.0, top + 300.0 + wob, false);
        }
        // Durante el trazo conserva todos los puntos libres.
        assert!(s.stroke.as_ref().unwrap().1.len() > 5);
        s.pen(TouchPhase::Ended, 450.0, top + 305.0, false);
        assert_eq!(s.viewer.as_ref().unwrap().annotations(0).iter().filter(|a| a.subtype == "Ink").count(), 1);
        // La altura de la caja de la anotación en PDF es solo el grosor (sin zig-zag).
        let rect = s.viewer.as_ref().unwrap().annotations(0)[0].rect;
        let span_y = (rect[3] - rect[1]).abs();
        assert!(span_y < 25.0, "el subrayado recto no debería tener altura de zig-zag: {span_y}");

        // Desactivar modo recto desde el popover y verificar que se recuerda al reiniciar.
        s.open_size_picker();
        s.paint(&mut buf, w, h);
        let toggle = s.popover_hits.iter().find(|(h, _)| *h == PopHit::ToggleStraight).expect("botón subrayado recto").1;
        s.touch(1, TouchPhase::Started, (toggle[0] + toggle[2]) * 0.5, (toggle[1] + toggle[3]) * 0.5);
        assert!(!s.straight_highlight());

        let mut s2 = Screen::new(1.0);
        s2.set_library(dir.clone());
        assert!(!s2.straight_highlight());

        s.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn barra_flotante_con_undo_se_arrastra_a_los_bordes_y_se_recuerda() {
        let dir = std::env::temp_dir().join(format!("cota-dock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("apuntes.pdf");
        let pdf = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
            2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
            3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            xref\n0 4\n0000000000 65535 f\r\n0000000009 00000 n\r\n0000000058 00000 n\r\n0000000115 00000 n\r\n\
            trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n182\n%%EOF\n";
        std::fs::write(&pdf_path, pdf).unwrap();

        let (w, h) = (1200, 1600);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        s.paint(&mut buf, w, h);

        // Undo está en la barra flotante de herramientas y NO en la barra superior.
        assert!(!s.buttons.iter().any(|(b, _)| *b == Button::Undo));
        assert!(s.palette_buttons.iter().any(|(b, _)| *b == Button::Undo));
        let pr_top = s.palette_rect.expect("paleta arriba");
        assert!(pr_top[2] - pr_top[0] > pr_top[3] - pr_top[1], "arriba debe ser horizontal");

        // Arrastrar el asa hasta el borde derecho: rota a vertical y se acopla a la derecha.
        let hr = s.palette_handle_rect.expect("asa de arrastre");
        let (hx, hy) = ((hr[0] + hr[2]) * 0.5, (hr[1] + hr[3]) * 0.5);
        s.touch(1, TouchPhase::Started, hx, hy);
        s.touch(1, TouchPhase::Moved, w as f64 - 40.0, h as f64 * 0.5);
        s.touch(1, TouchPhase::Ended, w as f64 - 40.0, h as f64 * 0.5);
        assert_eq!(s.dock(), Dock::Right);
        s.paint(&mut buf, w, h);
        let pr_right = s.palette_rect.expect("paleta derecha");
        assert!(pr_right[3] - pr_right[1] > pr_right[2] - pr_right[0], "a la derecha debe ser vertical");
        assert!(pr_right[2] <= w as f64 && pr_right[0] > w as f64 * 0.8);

        // Pintar un trazo y deshacer pulsando el botón Undo de la barra flotante lateral.
        let top = s.bar_height();
        s.pen(TouchPhase::Started, 200.0, top + 300.0, false);
        s.pen(TouchPhase::Moved, 400.0, top + 300.0, false);
        s.pen(TouchPhase::Ended, 400.0, top + 300.0, false);
        assert_eq!(s.viewer.as_ref().unwrap().annotations(0).iter().filter(|a| a.subtype == "Ink").count(), 1);
        s.paint(&mut buf, w, h);
        let undo_r = s.palette_buttons.iter().find(|(b, _)| *b == Button::Undo).unwrap().1;
        s.touch(2, TouchPhase::Started, (undo_r[0] + undo_r[2]) * 0.5, (undo_r[1] + undo_r[3]) * 0.5);
        assert_eq!(s.viewer.as_ref().unwrap().annotations(0).iter().filter(|a| a.subtype == "Ink").count(), 0);

        // La posición acoplada a la derecha se recuerda al abrir de nuevo la app.
        let mut s2 = Screen::new(2.0);
        s2.set_library(dir.clone());
        assert_eq!(s2.dock(), Dock::Right);

        s.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn anadir_pagina_en_blanco_y_duplicar_con_anotaciones_independientes() {
        let dir = std::env::temp_dir().join(format!("cota-paginas-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("cuaderno.pdf");
        // PDF de 2 páginas con tamaños distintos (pág 0 vertical 300×400, pág 1 apaisada 500×300).
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 500 300] >>",
        ];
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

        let (w, h) = (1000, 1400);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        s.paint(&mut buf, w, h);

        // Subrayar en la página 1 (índice 0).
        s.set_ink(Ink::Highlighter);
        let top = s.bar_height();
        s.pen(TouchPhase::Started, 150.0, top + 300.0, false);
        s.pen(TouchPhase::Moved, 450.0, top + 300.0, false);
        s.pen(TouchPhase::Ended, 450.0, top + 300.0, false);
        assert_eq!(s.viewer.as_ref().unwrap().annotations(0).iter().filter(|a| a.subtype == "Ink").count(), 1);

        // Abrir el menú [+Página] de la barra superior y pulsar «Duplicar página».
        s.paint(&mut buf, w, h);
        let pbtn = s.buttons.iter().find(|(b, _)| *b == Button::PageMenu).expect("botón +Página").1;
        s.touch(1, TouchPhase::Started, (pbtn[0] + pbtn[2]) * 0.5, (pbtn[1] + pbtn[3]) * 0.5);
        assert_eq!(s.popover, Some(Popover::Page));
        s.paint(&mut buf, w, h);
        let dup_hit = s.popover_hits.iter().find(|(h, _)| *h == PopHit::DuplicatePage).expect("opción Duplicar").1;
        s.touch(2, TouchPhase::Started, (dup_hit[0] + dup_hit[2]) * 0.5, (dup_hit[1] + dup_hit[3]) * 0.5);

        let v = s.viewer.as_ref().unwrap();
        assert_eq!(v.page_count(), 3);
        assert_eq!(v.current_page(), 1);
        assert_eq!(v.annotations(1).iter().filter(|a| a.subtype == "Ink").count(), 1, "la copia conserva el subrayado");

        // Pintar otro trazo en la copia (pág 1) y comprobar que la original (pág 0) NO se altera.
        s.paint(&mut buf, w, h);
        s.pen(TouchPhase::Started, 150.0, top + 450.0, false);
        s.pen(TouchPhase::Moved, 450.0, top + 450.0, false);
        s.pen(TouchPhase::Ended, 450.0, top + 450.0, false);
        assert_eq!(s.viewer.as_ref().unwrap().annotations(0).iter().filter(|a| a.subtype == "Ink").count(), 1);
        assert_eq!(s.viewer.as_ref().unwrap().annotations(1).iter().filter(|a| a.subtype == "Ink").count(), 2);

        // Ir a la página apaisada (índice 2), abrir panel lateral y pulsar [+ Blanca].
        s.viewer.as_mut().unwrap().goto_page(2);
        s.set_sidebar_open(true);
        s.paint(&mut buf, w, h);
        let blank_btn = s.sidebar_add_blank_rect.expect("botón + Blanca en sidebar");
        s.touch(3, TouchPhase::Started, (blank_btn[0] + blank_btn[2]) * 0.5, (blank_btn[1] + blank_btn[3]) * 0.5);

        let v = s.viewer.as_ref().unwrap();
        assert_eq!(v.page_count(), 4);
        assert_eq!(v.current_page(), 3);
        assert_eq!(v.annotations(3).len(), 0, "la nueva hoja debe estar en blanco");
        // La hoja en blanco hereda la proporción apaisada (300/500 = 0.6) de la página anterior.
        assert!((v.page_aspect(3) - 0.6).abs() < 0.02, "aspect={}", v.page_aspect(3));

        // Guardar y reabrir desde disco: las 4 páginas y sus anotaciones siguen ahí.
        s.close();
        let mut s2 = Screen::new(2.0);
        s2.set_library(dir.clone());
        s2.open(&pdf_path, Box::new(|| {}));
        let v2 = s2.viewer.as_ref().unwrap();
        assert_eq!(v2.page_count(), 4);
        assert_eq!(v2.annotations(0).iter().filter(|a| a.subtype == "Ink").count(), 1);
        assert_eq!(v2.annotations(1).iter().filter(|a| a.subtype == "Ink").count(), 2);
        assert_eq!(v2.annotations(3).len(), 0);

        // Deshacer sobre una inserción recién hecha la revierte limpiamente.
        s2.paint(&mut buf, w, h);
        assert!(s2.add_blank_page());
        assert_eq!(s2.viewer.as_ref().unwrap().page_count(), 5);
        s2.button(Button::Undo);
        assert_eq!(s2.viewer.as_ref().unwrap().page_count(), 4);

        s2.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn caja_de_texto_crear_editar_mover_borrar_y_persistir() {
        let dir = std::env::temp_dir().join(format!("cota-texto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("notas.pdf");
        let pdf = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
            2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
            3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 500 700] >>\nendobj\n\
            xref\n0 4\n0000000000 65535 f\r\n0000000009 00000 n\r\n0000000058 00000 n\r\n0000000115 00000 n\r\n\
            trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n182\n%%EOF\n";
        std::fs::write(&pdf_path, pdf).unwrap();

        let (w, h) = (1000, 1400);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        s.paint(&mut buf, w, h);

        // Seleccionar herramienta T, color rojo HEX y tamaño 22 pt.
        let text_btn = s
            .palette_buttons
            .iter()
            .find(|(b, _)| *b == Button::Tool(Ink::Text))
            .expect("botón T en la paleta")
            .1;
        s.touch(1, TouchPhase::Started, (text_btn[0] + text_btn[2]) * 0.5, (text_btn[1] + text_btn[3]) * 0.5);
        assert_eq!(s.ink, Ink::Text);
        assert!(s.set_active_hex("#D92D20"));
        s.set_active_width(22.0);
        s.persist_prefs();

        // Tocar en zona libre con lápiz → abre cuadro de texto nuevo.
        let top = s.bar_height();
        s.pen(TouchPhase::Started, 220.0, top + 300.0, false);
        let (act, _) = s.pen(TouchPhase::Ended, 220.0, top + 300.0, false);
        assert_eq!(
            act,
            Some(Action::EditText {
                initial: String::new(),
                allow_delete: false
            })
        );
        assert!(s.is_editing_text());

        // Confirmar texto multilínea con tildes y eñe.
        assert!(s.finish_text_edit(TextResult::Submit("Tema 3:\nResumen con ñ y áéíóú".into())));
        assert!(!s.is_editing_text());
        let ft = |s: &Screen| {
            s.viewer
                .as_ref()
                .unwrap()
                .annotations(0)
                .iter()
                .filter(|a| a.subtype == "FreeText" && !a.hidden)
                .cloned()
                .collect::<Vec<_>>()
        };
        let list = ft(&s);
        assert_eq!(list.len(), 1);
        assert!(list[0].contents.contains("Resumen"));
        let r_before = list[0].rect;

        // Tocar sobre la caja creada → abre edición precargada con opción de borrar.
        let (bx0, by0, bx1, by1) = s.viewer.as_ref().unwrap().page_rect_box(0, r_before).unwrap();
        let cx = (bx0 + bx1) * 0.5;
        let cy = (by0 + by1) * 0.5 + top;
        s.pen(TouchPhase::Started, cx, cy, false);
        let (act2, _) = s.pen(TouchPhase::Ended, cx, cy, false);
        assert!(matches!(act2, Some(Action::EditText { allow_delete: true, .. })));
        assert!(s.finish_text_edit(TextResult::Submit("Tema 3 actualizado".into())));
        let list2 = ft(&s);
        assert_eq!(list2.len(), 1);
        assert_eq!(list2[0].contents, "Tema 3 actualizado");

        // Arrastrar la caja de texto con el lápiz → se mueve de sitio.
        let r2 = list2[0].rect;
        let (mx0, my0, mx1, my1) = s.viewer.as_ref().unwrap().page_rect_box(0, r2).unwrap();
        let mcx = (mx0 + mx1) * 0.5;
        let mcy = (my0 + my1) * 0.5 + top;
        s.pen(TouchPhase::Started, mcx, mcy, false);
        s.pen(TouchPhase::Moved, mcx + 80.0, mcy + 60.0, false);
        s.pen(TouchPhase::Ended, mcx + 80.0, mcy + 60.0, false);
        let r_moved = ft(&s)[0].rect;
        assert!((r_moved[0] - r2[0]).abs() > 10.0, "debió desplazarse en X");

        // El borrador también borra cajas de texto y Deshacer la recupera.
        let (ex0, ey0, ex1, ey1) = s.viewer.as_ref().unwrap().page_rect_box(0, r_moved).unwrap();
        s.set_ink(Ink::Eraser);
        s.pen(TouchPhase::Started, (ex0 + ex1) * 0.5, (ey0 + ey1) * 0.5 + top, false);
        s.pen(TouchPhase::Ended, (ex0 + ex1) * 0.5, (ey0 + ey1) * 0.5 + top, false);
        assert_eq!(ft(&s).len(), 0);
        s.button(Button::Undo);
        assert_eq!(ft(&s).len(), 1);

        // Guardar y comprobar persistencia de la caja y de las preferencias de texto.
        s.set_ink(Ink::Text);
        s.close();
        let mut s2 = Screen::new(2.0);
        s2.set_library(dir.clone());
        assert_eq!(s2.ink, Ink::Text);
        assert!((s2.text_sizes[s2.text_size_idx] - 22.0).abs() < 0.05);
        s2.open(&pdf_path, Box::new(|| {}));
        assert_eq!(
            s2.viewer
                .as_ref()
                .unwrap()
                .annotations(0)
                .iter()
                .filter(|a| a.subtype == "FreeText" && !a.hidden)
                .count(),
            1
        );

        s2.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deshacer_tras_guardar_marca_sucio_rehacer_restaura_y_compartir_guarda() {
        let dir = std::env::temp_dir().join(format!("cota-redo-share-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("tema1.pdf");
        let pdf = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
            2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
            3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            xref\n0 4\n0000000000 65535 f\r\n0000000009 00000 n\r\n0000000058 00000 n\r\n0000000115 00000 n\r\n\
            trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n182\n%%EOF\n";
        std::fs::write(&pdf_path, pdf).unwrap();

        let (w, h) = (1000, 1400);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        s.paint(&mut buf, w, h);

        // 1. Pintar un subrayado y guardar en disco (como haría el autoguardado a los 2 s).
        s.set_ink(Ink::Highlighter);
        let top = s.bar_height();
        s.pen(TouchPhase::Started, 150.0, top + 300.0, false);
        s.pen(TouchPhase::Moved, 450.0, top + 300.0, false);
        s.pen(TouchPhase::Ended, 450.0, top + 300.0, false);
        assert!(s.save().is_none());
        assert!(!s.viewer.as_ref().unwrap().is_dirty());

        // 2. Deshacer tras guardar: DEBE volver a marcar el documento sucio para que el undo se persista.
        s.button(Button::Undo);
        assert!(s.viewer.as_ref().unwrap().is_dirty(), "deshacer tras guardar debe marcar dirty=true");
        assert!(s.viewer.as_ref().unwrap().can_redo());
        assert_eq!(s.viewer.as_ref().unwrap().annotations(0).len(), 0);
        assert!(s.save().is_none());

        // Comprobar en disco que el trazo deshecho realmente desapareció al reabrir.
        {
            let mut check = Screen::new(2.0);
            check.set_library(dir.clone());
            check.open(&pdf_path, Box::new(|| {}));
            assert_eq!(check.viewer.as_ref().unwrap().annotations(0).len(), 0);
            check.viewer = None;
        }

        // 3. Rehacer pulsando el botón Redo de la barra flotante restaura el subrayado.
        s.paint(&mut buf, w, h);
        let redo_r = s
            .palette_buttons
            .iter()
            .find(|(b, _)| *b == Button::Redo)
            .expect("botón Redo en paleta")
            .1;
        s.touch(1, TouchPhase::Started, (redo_r[0] + redo_r[2]) * 0.5, (redo_r[1] + redo_r[3]) * 0.5);
        assert_eq!(s.viewer.as_ref().unwrap().annotations(0).len(), 1);
        assert!(!s.viewer.as_ref().unwrap().can_redo());
        assert!(s.viewer.as_ref().unwrap().is_dirty());

        // 4. Pulsar Compartir en la barra superior guarda antes los cambios y emite Action::Share.
        s.paint(&mut buf, w, h);
        let share_r = s
            .buttons
            .iter()
            .find(|(b, _)| *b == Button::Share)
            .expect("botón Compartir en barra superior")
            .1;
        let (act, _) = s.touch(2, TouchPhase::Started, (share_r[0] + share_r[2]) * 0.5, (share_r[1] + share_r[3]) * 0.5);
        assert_eq!(act, Some(Action::Share(pdf_path.clone())));
        assert!(!s.viewer.as_ref().unwrap().is_dirty(), "compartir debe guardar primero los cambios");

        // Verificar que el PDF ya en disco contiene el subrayado rehecho.
        let mut s2 = Screen::new(2.0);
        s2.set_library(dir.clone());
        s2.open(&pdf_path, Box::new(|| {}));
        assert_eq!(s2.viewer.as_ref().unwrap().annotations(0).len(), 1);

        s.viewer = None;
        s2.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn autoguardado_en_segundo_plano_no_pierde_edicion_concurrente() {
        let dir = std::env::temp_dir().join(format!("cota-bg-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("concurrente.pdf");
        let pdf = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
            2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
            3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            xref\n0 4\n0000000000 65535 f\r\n0000000009 00000 n\r\n0000000058 00000 n\r\n0000000115 00000 n\r\n\
            trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n182\n%%EOF\n";
        std::fs::write(&pdf_path, pdf).unwrap();

        let (w, h) = (900, 1200);
        let mut buf = vec![0u32; w * h];
        {
            let mut s = Screen::new(2.0);
            s.set_library(dir.clone());
            s.open(&pdf_path, Box::new(|| {}));
            s.paint(&mut buf, w, h);
            s.finger_draw = true; // la prueba dibuja con el lápiz real.

            let top = s.bar_height();
            // Trazo 1 -> lanzar autoguardado en segundo plano.
            s.pen(TouchPhase::Started, 150.0, top + 200.0, false);
            s.pen(TouchPhase::Moved, 400.0, top + 200.0, false);
            s.pen(TouchPhase::Ended, 400.0, top + 200.0, false);
            s.autosave_at = Some(Instant::now() - Duration::from_millis(10));
            s.tick();

            // Trazo 2 inmediatamente (mientras el hilo de fondo puede seguir guardando el trazo 1).
            s.pen(TouchPhase::Started, 150.0, top + 340.0, false);
            s.pen(TouchPhase::Moved, 400.0, top + 340.0, false);
            s.pen(TouchPhase::Ended, 400.0, top + 340.0, false);

            // Cerrar debe sincronizar el hilo de fondo y volcar el trazo 2 sin colisiones.
            assert!(s.close());
            assert!(s.message.is_none(), "no debería haber error al guardar: {:?}", s.message);
        }

        // No debe quedar ningún fichero temporal `.guardando`.
        assert!(!visor_core::guardar::temporal(&pdf_path).exists());

        // Al reabrir deben estar ambos trazos intactos.
        let mut s2 = Screen::new(2.0);
        s2.set_library(dir.clone());
        s2.open(&pdf_path, Box::new(|| {}));
        let annots = s2.viewer.as_ref().unwrap().annotations(0);
        assert_eq!(annots.iter().filter(|a| a.subtype == "Ink").count(), 2);

        s2.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trazo_en_vivo_usa_camino_rapido_y_caja_sucia_ajustada() {
        let dir = std::env::temp_dir().join(format!("cota-live-fast-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("rapido.pdf");
        let pdf = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
            2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
            3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            xref\n0 4\n0000000000 65535 f\r\n0000000009 00000 n\r\n0000000058 00000 n\r\n0000000115 00000 n\r\n\
            trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n182\n%%EOF\n";
        std::fs::write(&pdf_path, pdf).unwrap();

        let (w, h) = (1000, 1400);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        // Esperar a que el motor deje la página nítida.
        let t0 = Instant::now();
        loop {
            s.paint(&mut buf, w, h);
            if s.settled() {
                break;
            }
            assert!(t0.elapsed() < Duration::from_secs(5), "no terminó de pintar el PDF");
            std::thread::sleep(Duration::from_millis(10));
        }

        let top = s.bar_height();
        let y = top + 360.0;
        s.finger_draw = true; // la prueba dibuja con el lápiz real.

        // 1. Bolígrafo: Started pinta fotograma completo; Moved usa camino rápido O(1) con caja sucia pequeña.
        s.set_ink(Ink::Pen);
        s.pen(TouchPhase::Started, 220.0, y, false);
        s.paint(&mut buf, w, h);
        assert!(s.last_dirty_rect().is_none());
        assert!(s.live.hl_base.is_empty(), "bolígrafo no debe duplicar el framebuffer");

        s.pen(TouchPhase::Moved, 260.0, y, false);
        s.paint(&mut buf, w, h);
        let dr = s.last_dirty_rect().expect("Moved con bolígrafo debe usar caja sucia");
        assert!(dr[2] - dr[0] < 160 && dr[3] - dr[1] < 160, "caja sucia demasiado grande: {dr:?}");
        // En el punto medio del segmento (x=240) debe haber tinta oscura, no blanco del papel.
        let px_mid = buf[y as usize * w + 240];
        assert_ne!(px_mid, 0xFFFFFF, "el segmento incremental debe haberse pintado en buf");

        s.pen(TouchPhase::Ended, 280.0, y, false);
        s.paint(&mut buf, w, h);
        assert!(s.last_dirty_rect().is_none());
        assert_eq!(s.viewer.as_ref().unwrap().annotations(0).len(), 1);

        // Esperar a que el motor re-componga con el trazo guardado.
        let t1 = Instant::now();
        loop {
            s.paint(&mut buf, w, h);
            if s.settled() {
                break;
            }
            assert!(t1.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        }

        // 2. Subrayador: guarda base en Started, restaura solo franja en Moved y libera memoria en Ended.
        s.set_ink(Ink::Highlighter);
        let y2 = top + 520.0;
        s.pen(TouchPhase::Started, 200.0, y2, false);
        s.paint(&mut buf, w, h);
        assert!(!s.live.hl_base.is_empty());

        s.pen(TouchPhase::Moved, 320.0, y2, false);
        s.paint(&mut buf, w, h);
        let dr_hl = s.last_dirty_rect().expect("Moved con subrayador debe usar caja sucia");
        assert!(dr_hl[3] - dr_hl[1] < 220, "franja del subrayador demasiado alta: {dr_hl:?}");

        s.pen(TouchPhase::Ended, 360.0, y2, false);
        assert!(s.live.hl_base.is_empty(), "al soltar debe liberarse hl_base");
        assert_eq!(s.viewer.as_ref().unwrap().annotations(0).len(), 2);

        s.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gestion_paginas_girar_mover_y_borrar_con_confirmacion() {
        use visor_core::motor::object::{Dict, ObjRef, Object};
        use visor_core::motor::writer::write_fresh;

        let dir = std::env::temp_dir().join(format!("cota-pages-ops-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("paginas.pdf");

        let mk_page = |w: i64, h: i64| {
            let mut d = Dict::new();
            d.insert(b"Type".to_vec(), Object::Name(b"Page".to_vec()));
            d.insert(b"Parent".to_vec(), Object::Ref(ObjRef::new(2, 0)));
            d.insert(
                b"MediaBox".to_vec(),
                Object::Array(vec![Object::Int(0), Object::Int(0), Object::Int(w), Object::Int(h)]),
            );
            Object::Dict(d)
        };
        let mut cat = Dict::new();
        cat.insert(b"Type".to_vec(), Object::Name(b"Catalog".to_vec()));
        cat.insert(b"Pages".to_vec(), Object::Ref(ObjRef::new(2, 0)));
        let mut pages = Dict::new();
        pages.insert(b"Type".to_vec(), Object::Name(b"Pages".to_vec()));
        pages.insert(
            b"Kids".to_vec(),
            Object::Array(vec![
                Object::Ref(ObjRef::new(3, 0)),
                Object::Ref(ObjRef::new(4, 0)),
                Object::Ref(ObjRef::new(5, 0)),
            ]),
        );
        pages.insert(b"Count".to_vec(), Object::Int(3));
        let bytes = write_fresh(
            &[
                Object::Dict(cat),
                Object::Dict(pages),
                mk_page(400, 600), // pág 0: aspecto 1.5
                mk_page(500, 500), // pág 1: aspecto 1.0
                mk_page(300, 600), // pág 2: aspecto 2.0
            ],
            ObjRef::new(1, 0),
            None,
        );
        std::fs::write(&pdf_path, bytes).unwrap();

        let (w, h) = (1000, 1400);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        s.set_sidebar_open(true);
        s.paint(&mut buf, w, h);

        // 1. Girar pág 0 (aspecto 600/400 = 1.5 -> 400/600 = 0.666).
        let asp0 = s.viewer.as_ref().unwrap().page_aspect(0);
        assert!((asp0 - 1.5).abs() < 0.05);
        let rot_r = s.sidebar_rotate_rect.expect("botón girar en sidebar");
        s.touch(1, TouchPhase::Started, (rot_r[0] + rot_r[2]) * 0.5, (rot_r[1] + rot_r[3]) * 0.5);
        let asp0_rot = s.viewer.as_ref().unwrap().page_aspect(0);
        assert!((asp0_rot - (400.0 / 600.0)).abs() < 0.05, "debió girar 90°: {asp0_rot}");

        // 2. Bajar pág 0 -> pasa a índice 1; la cuadrada (aspecto 1.0) sube a índice 0.
        s.paint(&mut buf, w, h);
        let down_r = s.sidebar_move_down_rect.expect("botón bajar en sidebar");
        s.touch(2, TouchPhase::Started, (down_r[0] + down_r[2]) * 0.5, (down_r[1] + down_r[3]) * 0.5);
        assert_eq!(s.viewer.as_ref().unwrap().current_page(), 1);
        assert!((s.viewer.as_ref().unwrap().page_aspect(0) - 1.0).abs() < 0.05);
        assert!((s.viewer.as_ref().unwrap().page_aspect(1) - (400.0 / 600.0)).abs() < 0.05);

        // 3. Subir pág 1 -> vuelve a índice 0.
        s.paint(&mut buf, w, h);
        let up_r = s.sidebar_move_up_rect.expect("botón subir en sidebar");
        s.touch(3, TouchPhase::Started, (up_r[0] + up_r[2]) * 0.5, (up_r[1] + up_r[3]) * 0.5);
        assert_eq!(s.viewer.as_ref().unwrap().current_page(), 0);
        assert!((s.viewer.as_ref().unwrap().page_aspect(0) - (400.0 / 600.0)).abs() < 0.05);

        // 4. Borrar pág 0 requiere confirmación en 2 toques.
        s.paint(&mut buf, w, h);
        let del_r = s.sidebar_delete_rect.expect("botón borrar en sidebar");
        s.touch(4, TouchPhase::Started, (del_r[0] + del_r[2]) * 0.5, (del_r[1] + del_r[3]) * 0.5);
        assert_eq!(s.viewer.as_ref().unwrap().page_count(), 3, "primer toque solo pide confirmación");
        assert_eq!(s.confirm_delete_page, Some(0));

        s.paint(&mut buf, w, h);
        s.touch(5, TouchPhase::Started, (del_r[0] + del_r[2]) * 0.5, (del_r[1] + del_r[3]) * 0.5);
        assert_eq!(s.viewer.as_ref().unwrap().page_count(), 2, "segundo toque borra la página");
        assert!(s.confirm_delete_page.is_none());

        // 5. Deshacer restaura la página borrada.
        s.button(Button::Undo);
        assert_eq!(s.viewer.as_ref().unwrap().page_count(), 3);

        s.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn buscar_texto_en_pdf_y_navegar_coincidencias() {
        use visor_core::motor::object::{Dict, ObjRef, Object};
        use visor_core::motor::writer::{new_stream, write_fresh};

        let dir = std::env::temp_dir().join(format!("cota-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("apuntes.pdf");

        let mut font = Dict::new();
        font.insert(b"Type".to_vec(), Object::Name(b"Font".to_vec()));
        font.insert(b"Subtype".to_vec(), Object::Name(b"Type1".to_vec()));
        font.insert(b"BaseFont".to_vec(), Object::Name(b"Helvetica".to_vec()));
        let mut fonts = Dict::new();
        fonts.insert(b"F1".to_vec(), Object::Ref(ObjRef::new(3, 0)));
        let mut res = Dict::new();
        res.insert(b"Font".to_vec(), Object::Dict(fonts));

        let mk_page = |contents_id: u32| {
            let mut d = Dict::new();
            d.insert(b"Type".to_vec(), Object::Name(b"Page".to_vec()));
            d.insert(b"Parent".to_vec(), Object::Ref(ObjRef::new(2, 0)));
            d.insert(
                b"MediaBox".to_vec(),
                Object::Array(vec![Object::Int(0), Object::Int(0), Object::Int(400), Object::Int(600)]),
            );
            d.insert(b"Resources".to_vec(), Object::Dict(res.clone()));
            d.insert(b"Contents".to_vec(), Object::Ref(ObjRef::new(contents_id, 0)));
            Object::Dict(d)
        };
        let mut cat = Dict::new();
        cat.insert(b"Type".to_vec(), Object::Name(b"Catalog".to_vec()));
        cat.insert(b"Pages".to_vec(), Object::Ref(ObjRef::new(2, 0)));
        let mut pages = Dict::new();
        pages.insert(b"Type".to_vec(), Object::Name(b"Pages".to_vec()));
        pages.insert(
            b"Kids".to_vec(),
            Object::Array(vec![Object::Ref(ObjRef::new(4, 0)), Object::Ref(ObjRef::new(6, 0))]),
        );
        pages.insert(b"Count".to_vec(), Object::Int(2));

        let c1 = new_stream(None, b"BT /F1 18 Tf 50 500 Td (Tema de algebra lineal) Tj ET");
        let c2 = new_stream(None, b"BT /F1 18 Tf 50 500 Td (Ejercicios de algebra) Tj ET");
        let bytes = write_fresh(
            &[
                Object::Dict(cat),
                Object::Dict(pages),
                Object::Dict(font),
                mk_page(5),
                c1,
                mk_page(7),
                c2,
            ],
            ObjRef::new(1, 0),
            None,
        );
        std::fs::write(&pdf_path, bytes).unwrap();

        let (w, h) = (1000, 1400);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        s.paint(&mut buf, w, h);

        // 1. Pulsar botón lupa en la barra superior emite Action::Search.
        let sr_r = s
            .buttons
            .iter()
            .find(|(b, _)| *b == Button::Search)
            .expect("botón buscar en barra superior")
            .1;
        let (act, _) = s.touch(1, TouchPhase::Started, (sr_r[0] + sr_r[2]) * 0.5, (sr_r[1] + sr_r[3]) * 0.5);
        assert_eq!(act, Some(Action::Search(String::new())));
        assert!(s.is_searching_input());

        // 2. Enviar consulta y esperar resultados en las 2 páginas.
        assert!(s.finish_search_input(SearchResult::Query("algebra".into())));
        let t0 = Instant::now();
        loop {
            s.paint(&mut buf, w, h);
            if let Some((count, cur, done, _, _)) = s.viewer.as_ref().unwrap().search_status() {
                if done && count == 2 && cur == Some(1) {
                    break;
                }
            }
            assert!(t0.elapsed() < Duration::from_secs(5), "la búsqueda no encontró las 2 coincidencias");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(s.search_bar_rect.is_some(), "debe mostrarse la pastilla de búsqueda");

        // 3. Tocar [›] salta a la segunda coincidencia (página 1) y [‹] vuelve a página 0.
        let next_r = s
            .search_hits
            .iter()
            .find(|(h, _)| *h == SearchHit::Next)
            .expect("botón siguiente en búsqueda")
            .1;
        s.touch(2, TouchPhase::Started, (next_r[0] + next_r[2]) * 0.5, (next_r[1] + next_r[3]) * 0.5);
        assert_eq!(s.viewer.as_ref().unwrap().search_status().and_then(|x| x.1), Some(2));
        assert_eq!(s.viewer.as_ref().unwrap().current_page(), 1);

        s.paint(&mut buf, w, h);
        let prev_r = s
            .search_hits
            .iter()
            .find(|(h, _)| *h == SearchHit::Prev)
            .expect("botón anterior en búsqueda")
            .1;
        s.touch(3, TouchPhase::Started, (prev_r[0] + prev_r[2]) * 0.5, (prev_r[1] + prev_r[3]) * 0.5);
        assert_eq!(s.viewer.as_ref().unwrap().search_status().and_then(|x| x.1), Some(1));
        assert_eq!(s.viewer.as_ref().unwrap().current_page(), 0);

        // 4. Pulsar Atrás cierra la búsqueda sin cerrar el documento.
        assert!(s.back());
        assert!(s.search_query.is_none());
        assert!(s.has_document());

        s.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lazo_rodear_mover_copiar_pegar_otra_pagina_duplicar_y_borrar() {
        let dir = std::env::temp_dir().join(format!("cota_lasso_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("apuntes.pdf");
        {
            use visor_core::motor::object::{Dict, Object};
            use visor_core::motor::writer::write_fresh;
            let mut cat = Dict::new();
            cat.insert(b"Type".to_vec(), Object::Name(b"Catalog".to_vec()));
            cat.insert(b"Pages".to_vec(), Object::Ref(ObjRef::new(2, 0)));
            let mut pages = Dict::new();
            pages.insert(b"Type".to_vec(), Object::Name(b"Pages".to_vec()));
            pages.insert(b"Kids".to_vec(), Object::Array(vec![Object::Ref(ObjRef::new(3, 0))]));
            pages.insert(b"Count".to_vec(), Object::Int(1));
            let mut pg = Dict::new();
            pg.insert(b"Type".to_vec(), Object::Name(b"Page".to_vec()));
            pg.insert(b"Parent".to_vec(), Object::Ref(ObjRef::new(2, 0)));
            pg.insert(
                b"MediaBox".to_vec(),
                Object::Array(vec![Object::Int(0), Object::Int(0), Object::Int(595), Object::Int(842)]),
            );
            let bytes = write_fresh(&[Object::Dict(cat), Object::Dict(pages), Object::Dict(pg)], ObjRef::new(1, 0), None);
            std::fs::write(&pdf_path, bytes).unwrap();
        }

        let (w, h) = (1000, 1400);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        assert!(s.add_blank_page());
        s.viewer.as_mut().unwrap().goto_page(0);
        s.paint(&mut buf, w, h);
        let top = s.bar_height();

        // 1. Pintar 2 trazos de bolígrafo + 1 subrayado dentro de [200..420, 320..460]
        //    y 1 trazo fuera (abajo a la derecha) que NO debe quedar seleccionado.
        s.set_ink(Ink::Pen);
        s.pen(TouchPhase::Started, 230.0, top + 350.0, false);
        s.pen(TouchPhase::Moved, 360.0, top + 360.0, false);
        s.pen(TouchPhase::Ended, 360.0, top + 360.0, false);

        s.pen(TouchPhase::Started, 240.0, top + 400.0, false);
        s.pen(TouchPhase::Moved, 350.0, top + 410.0, false);
        s.pen(TouchPhase::Ended, 350.0, top + 410.0, false);

        s.set_ink(Ink::Highlighter);
        s.pen(TouchPhase::Started, 225.0, top + 435.0, false);
        s.pen(TouchPhase::Moved, 380.0, top + 435.0, false);
        s.pen(TouchPhase::Ended, 380.0, top + 435.0, false);

        // Trazo fuera del lazo.
        s.set_ink(Ink::Pen);
        s.pen(TouchPhase::Started, 700.0, top + 900.0, false);
        s.pen(TouchPhase::Moved, 820.0, top + 920.0, false);
        s.pen(TouchPhase::Ended, 820.0, top + 920.0, false);

        assert_eq!(s.viewer.as_ref().unwrap().annotations(0).len(), 4);

        // 2. Seleccionar la herramienta Lazo y rodear solo los 3 primeros trazos.
        s.set_ink(Ink::Lasso);
        s.paint(&mut buf, w, h);
        assert!(s.palette_buttons.iter().any(|(b, _)| *b == Button::Tool(Ink::Lasso)));
        let loop_pts = [
            (180.0, top + 310.0),
            (430.0, top + 310.0),
            (430.0, top + 480.0),
            (180.0, top + 480.0),
            (180.0, top + 310.0),
        ];
        s.pen(TouchPhase::Started, loop_pts[0].0, loop_pts[0].1, false);
        for &(x, y) in &loop_pts[1..] {
            s.pen(TouchPhase::Moved, x, y, false);
        }
        s.pen(TouchPhase::Ended, loop_pts[0].0, loop_pts[0].1, false);

        let sel = s.lasso_sel.clone().expect("el lazo debe seleccionar los 3 trazos");
        assert_eq!(sel.page, 0);
        assert_eq!(sel.ids.len(), 3, "solo los 3 trazos rodeados, no el de abajo");
        let rect_before = sel.rect;

        // 3. Arrastrar la caja seleccionada para mover los 3 juntos (1 solo Undo).
        s.paint(&mut buf, w, h);
        assert!(s.lasso_menu_rect.is_some(), "debe aparecer la pastilla Copiar/Duplicar/Borrar");
        let sr = s.lasso_screen_rect(top).unwrap();
        let (cx, cy) = ((sr[0] + sr[2]) * 0.5, (sr[1] + sr[3]) * 0.5);
        s.touch(10, TouchPhase::Started, cx, cy);
        s.touch(10, TouchPhase::Moved, cx + 110.0, cy + 70.0);
        s.touch(10, TouchPhase::Ended, cx + 110.0, cy + 70.0);
        let rect_after = s.lasso_sel.as_ref().unwrap().rect;
        assert!((rect_after[0] - rect_before[0]).abs() > 20.0, "los 3 trazos debieron moverse juntos");

        // 4. Copiar desde la pastilla flotante -> aparece el botón «Pegar» en la barra.
        s.paint(&mut buf, w, h);
        let copy_r = s
            .lasso_menu_hits
            .iter()
            .find(|(a, _)| *a == LassoAction::Copy)
            .expect("botón Copiar")
            .1;
        s.touch(11, TouchPhase::Started, (copy_r[0] + copy_r[2]) * 0.5, (copy_r[1] + copy_r[3]) * 0.5);
        assert!(s.lasso_clip.is_some());
        s.paint(&mut buf, w, h);
        let paste_r = s
            .palette_buttons
            .iter()
            .find(|(b, _)| *b == Button::Paste)
            .expect("botón Pegar en la barra flotante")
            .1;

        // 5. Cambiar a la página 2 (índice 1) y pulsar «Pegar» -> pega los 3 trazos allí.
        s.viewer.as_mut().unwrap().goto_page(1);
        assert_eq!(s.viewer.as_ref().unwrap().annotations(1).len(), 0);
        s.touch(12, TouchPhase::Started, (paste_r[0] + paste_r[2]) * 0.5, (paste_r[1] + paste_r[3]) * 0.5);
        assert_eq!(s.viewer.as_ref().unwrap().annotations(1).len(), 3, "debe pegar los 3 trazos en página 2");
        assert_eq!(s.lasso_sel.as_ref().map(|x| (x.page, x.ids.len())), Some((1, 3)));

        // 6. Duplicar la selección pegada en página 2 -> pasa de 3 a 6 anotaciones.
        s.paint(&mut buf, w, h);
        let dup_r = s
            .lasso_menu_hits
            .iter()
            .find(|(a, _)| *a == LassoAction::Duplicate)
            .expect("botón Duplicar")
            .1;
        s.touch(13, TouchPhase::Started, (dup_r[0] + dup_r[2]) * 0.5, (dup_r[1] + dup_r[3]) * 0.5);
        assert_eq!(s.viewer.as_ref().unwrap().annotations(1).len(), 6);

        // 7. Borrar el duplicado -> vuelve a 3, y un solo Undo recupera los 3 borrados.
        s.paint(&mut buf, w, h);
        let del_r = s
            .lasso_menu_hits
            .iter()
            .find(|(a, _)| *a == LassoAction::Delete)
            .expect("botón Borrar")
            .1;
        s.touch(14, TouchPhase::Started, (del_r[0] + del_r[2]) * 0.5, (del_r[1] + del_r[3]) * 0.5);
        assert_eq!(s.viewer.as_ref().unwrap().annotations(1).len(), 3);
        assert!(s.lasso_sel.is_none());

        s.button(Button::Undo);
        assert_eq!(s.viewer.as_ref().unwrap().annotations(1).len(), 6, "un solo Undo restaura los 3 trazos borrados");

        // 8. Guardar y reabrir para verificar persistencia en el PDF.
        s.close();
        let mut s2 = Screen::new(2.0);
        s2.set_library(dir.clone());
        s2.open(&pdf_path, Box::new(|| {}));
        assert_eq!(s2.viewer.as_ref().unwrap().annotations(0).len(), 4);
        assert_eq!(s2.viewer.as_ref().unwrap().annotations(1).len(), 6);

        s2.viewer = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn biblioteca_carpetas_crear_entrar_mover_y_borrar() {
        let dir = std::env::temp_dir().join(format!("cota_folders_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../motor/tests/fixtures/formulario.pdf");
        let pdf_root = dir.join("tema1.pdf");
        std::fs::copy(&src, &pdf_root).unwrap();

        let (w, h) = (900, 1200);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.paint(&mut buf, w, h);

        // 1. Pulsar «+» y luego «Nueva carpeta» emite Action::CreateFolder y crea «Matemáticas».
        let fab_r = s.buttons.iter().find(|(b, _)| *b == Button::Add).expect("botón +").1;
        s.touch(1, TouchPhase::Started, (fab_r[0] + fab_r[2]) * 0.5, (fab_r[1] + fab_r[3]) * 0.5);
        assert_eq!(s.popover, Some(Popover::Add));
        s.paint(&mut buf, w, h);
        let nf_r = s
            .popover_hits
            .iter()
            .find(|(h, _)| *h == PopHit::QuickButton(Button::NewFolder))
            .expect("fila «Nueva carpeta» en el menú del +")
            .1;
        let (act, _) = s.touch(1, TouchPhase::Started, (nf_r[0] + nf_r[2]) * 0.5, (nf_r[1] + nf_r[3]) * 0.5);
        assert_eq!(act, Some(Action::CreateFolder));
        assert!(s.is_creating_folder());
        assert!(s.finish_folder_input(FolderResult::Create("Matemáticas".into())));
        assert!(!s.is_creating_folder());

        // Carpetas primero, luego PDFs.
        assert_eq!(s.entries().len(), 2);
        assert!(s.entries()[0].is_dir);
        assert_eq!(s.entries()[0].name, "Matemáticas");
        assert_eq!(s.entries()[0].item_count, 0);
        assert!(!s.entries()[1].is_dir);
        assert_eq!(s.entries()[1].name, "tema1");

        // 2. Pulsar «Mover» en el PDF -> abre selector y mueve tema1.pdf a Matemáticas.
        s.paint(&mut buf, w, h);
        let mv_r = s.rows[1].2.expect("botón Mover en tarjeta PDF");
        let (mx, my) = ((mv_r[0] + mv_r[2]) * 0.5, (mv_r[1] + mv_r[3]) * 0.5);
        s.touch(2, TouchPhase::Started, mx, my);
        s.touch(2, TouchPhase::Ended, mx, my);
        s.paint(&mut buf, w, h);
        assert!(matches!(s.popover, Some(Popover::MovePdf { .. })));
        let target_r = s
            .popover_hits
            .iter()
            .find(|(h, _)| *h == PopHit::MoveTarget(0))
            .expect("destino Matemáticas en selector Mover")
            .1;
        s.touch(3, TouchPhase::Started, (target_r[0] + target_r[2]) * 0.5, (target_r[1] + target_r[3]) * 0.5);
        assert!(!pdf_root.exists(), "el PDF salió de la raíz");
        assert!(dir.join("Matemáticas").join("tema1.pdf").is_file(), "el PDF llegó a la carpeta");
        assert_eq!(s.entries().len(), 1);
        assert_eq!(s.entries()[0].item_count, 1);

        // 3. Tocar la carpeta entra dentro; el «+ → Importar archivo» apunta a la carpeta actual; Atrás sube.
        s.paint(&mut buf, w, h);
        let folder_r = s.rows[0].1;
        let (fx, fy) = (folder_r[0] + 60.0, (folder_r[1] + folder_r[3]) * 0.5);
        s.touch(4, TouchPhase::Started, fx, fy);
        s.touch(4, TouchPhase::Ended, fx, fy);
        assert!(s.is_in_subfolder());
        assert_eq!(s.entries().len(), 1);
        assert_eq!(s.entries()[0].name, "tema1");

        s.paint(&mut buf, w, h);
        let fab_r2 = s.buttons.iter().find(|(b, _)| *b == Button::Add).unwrap().1;
        s.touch(5, TouchPhase::Started, (fab_r2[0] + fab_r2[2]) * 0.5, (fab_r2[1] + fab_r2[3]) * 0.5);
        s.paint(&mut buf, w, h);
        let imp_r = s.popover_hits.iter().find(|(h, _)| *h == PopHit::QuickButton(Button::Import)).unwrap().1;
        let (act_imp, _) = s.touch(5, TouchPhase::Started, (imp_r[0] + imp_r[2]) * 0.5, (imp_r[1] + imp_r[3]) * 0.5);
        assert_eq!(act_imp, Some(Action::Import(dir.join("Matemáticas"))));

        // Atrás sale de la subcarpeta de vuelta a la raíz.
        assert!(s.back());
        assert!(!s.is_in_subfolder());
        assert_eq!(s.entries().len(), 1);

        // 4. Dos toques en «Quitar» de la carpeta emiten Action::Remove(carpeta).
        s.paint(&mut buf, w, h);
        let q_r = s.rows[0].3;
        let (qx, qy) = ((q_r[0] + q_r[2]) * 0.5, (q_r[1] + q_r[3]) * 0.5);
        s.touch(6, TouchPhase::Started, qx, qy);
        assert_eq!(s.touch(6, TouchPhase::Ended, qx, qy).0, None);
        s.paint(&mut buf, w, h);
        let q_r2 = s.rows[0].3;
        let (qx2, qy2) = ((q_r2[0] + q_r2[2]) * 0.5, (q_r2[1] + q_r2[3]) * 0.5);
        s.touch(7, TouchPhase::Started, qx2, qy2);
        assert_eq!(s.touch(7, TouchPhase::Ended, qx2, qy2).0, Some(Action::Remove(dir.join("Matemáticas"))));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn filled_cover_rectangle_draw_erase_undo_and_persist() {
        let dir = std::env::temp_dir().join(format!("cota_cover_rect_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../motor/tests/fixtures/formulario.pdf");
        let pdf_path = dir.join("doc.pdf");
        std::fs::copy(&src, &pdf_path).unwrap();

        let (w, h) = (900, 1200);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        s.paint(&mut buf, w, h);

        // Select the filled Cover rectangle tool from the floating toolbar.
        let cover_btn = s
            .palette_buttons
            .iter()
            .find(|(b, _)| *b == Button::Tool(Ink::Cover))
            .expect("Cover tool button in toolbar")
            .1;
        s.touch(1, TouchPhase::Started, (cover_btn[0] + cover_btn[2]) * 0.5, (cover_btn[1] + cover_btn[3]) * 0.5);
        assert_eq!(s.ink, Ink::Cover);

        // Drag a filled Cover rectangle with a finger (works on phones without a stylus too).
        let top = s.bar_height();
        let (x0, y0, x1, y1) = (260.0, top + 280.0, 520.0, top + 400.0);
        s.touch(2, TouchPhase::Started, x0, y0);
        s.touch(2, TouchPhase::Moved, x1, y1);
        s.touch(2, TouchPhase::Ended, x1, y1);

        let covers = |s: &Screen| {
            s.viewer
                .as_ref()
                .unwrap()
                .annotations(0)
                .iter()
                .filter(|a| a.is_cover() && !a.hidden)
                .count()
        };
        assert_eq!(covers(&s), 1, "finger drag should place a filled Cover rectangle");

        // Eraser removes the Cover rectangle and Undo restores it.
        s.set_ink(Ink::Eraser);
        let (cx, cy) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
        s.pen(TouchPhase::Started, cx, cy, false);
        s.pen(TouchPhase::Ended, cx, cy, false);
        assert_eq!(covers(&s), 0, "eraser should delete Cover rectangle");
        s.button(Button::Undo);
        assert_eq!(covers(&s), 1, "undo should restore Cover rectangle");

        // Tool preference persists across restart.
        s.set_ink(Ink::Cover);
        s.close();
        let mut s2 = Screen::new(2.0);
        s2.set_library(dir.clone());
        assert_eq!(s2.ink, Ink::Cover);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn horizontal_page_swipe_navigation_and_persist() {
        let dir = std::env::temp_dir().join(format!("cota_hswipe_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("multi.pdf");
        let pdf = b"%PDF-1.7\n\
            1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
            2 0 obj\n<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>\nendobj\n\
            3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            4 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            5 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            xref\n0 6\n0000000000 65535 f \n0000000009 00000 n \n0000000058 00000 n \n\
            0000000127 00000 n \n0000000202 00000 n \n0000000277 00000 n \n\
            trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n352\n%%EOF\n";
        std::fs::write(&pdf_path, pdf).unwrap();

        let (w, h) = (900, 1200);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        s.paint(&mut buf, w, h);
        assert!(!s.horizontal_swipe());

        // Toggle horizontal swipe mode via top bar button.
        let sw_btn = s
            .buttons
            .iter()
            .find(|(b, _)| *b == Button::SwipeMode)
            .expect("SwipeMode toggle button in top bar")
            .1;
        s.touch(1, TouchPhase::Started, (sw_btn[0] + sw_btn[2]) * 0.5, (sw_btn[1] + sw_btn[3]) * 0.5);
        assert!(s.horizontal_swipe());
        assert_eq!(s.viewer.as_ref().unwrap().current_page(), 0);
        // Save button emits Action::SaveOriginal { explicit: true }.
        let save_btn = s
            .buttons
            .iter()
            .find(|(b, _)| *b == Button::Save)
            .expect("Save button in top bar")
            .1;
        let (save_act, _) = s.touch(
            9,
            TouchPhase::Started,
            (save_btn[0] + save_btn[2]) * 0.5,
            (save_btn[1] + save_btn[3]) * 0.5,
        );
        assert_eq!(
            save_act,
            Some(Action::SaveOriginal {
                path: pdf_path.clone(),
                explicit: true
            })
        );

        // Swipe left -> advances to page 2 (index 1).
        let mid_y = s.bar_height() + 450.0;
        s.touch(2, TouchPhase::Started, 680.0, mid_y);
        s.touch(2, TouchPhase::Moved, 450.0, mid_y + 8.0);
        s.touch(2, TouchPhase::Ended, 220.0, mid_y + 12.0);
        assert_eq!(s.viewer.as_ref().unwrap().current_page(), 1, "swiping left should move to next page");

        // Swipe right -> returns to page 1 (index 0).
        s.touch(3, TouchPhase::Started, 220.0, mid_y);
        s.touch(3, TouchPhase::Moved, 460.0, mid_y - 6.0);
        s.touch(3, TouchPhase::Ended, 680.0, mid_y - 10.0);
        assert_eq!(s.viewer.as_ref().unwrap().current_page(), 0, "swiping right should return to previous page");

        // Preference persists across restart.
        s.close();
        let mut s2 = Screen::new(2.0);
        s2.set_library(dir.clone());
        assert!(s2.horizontal_swipe(), "horizontal_swipe preference should persist");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scroll_continuo_vertical_cruza_paginas_sin_saltos() {
        let dir = std::env::temp_dir().join(format!("cota_vscroll_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("multi.pdf");
        let pdf = b"%PDF-1.7\n\
            1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
            2 0 obj\n<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>\nendobj\n\
            3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            4 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            5 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            xref\n0 6\n0000000000 65535 f \n0000000009 00000 n \n0000000058 00000 n \n\
            0000000127 00000 n \n0000000202 00000 n \n0000000277 00000 n \n\
            trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n352\n%%EOF\n";
        std::fs::write(&pdf_path, pdf).unwrap();

        let (w, h) = (900, 1200);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        s.paint(&mut buf, w, h);
        // Modo por defecto: scroll vertical continuo (NO paginado por toques horizontales).
        assert!(!s.horizontal_swipe());
        assert_eq!(s.viewer.as_ref().unwrap().current_page(), 0);

        // Arrastre vertical largo hacia arriba (lejos de la paleta de colores del
        // borde superior): sin soltar ni «pasar de página», el contenido se
        // desplaza en continuo y cruza a la página 2 (índice 1).
        let bar = s.bar_height();
        s.touch(1, TouchPhase::Started, 450.0, bar + 1150.0);
        s.touch(1, TouchPhase::Moved, 450.0, bar + 50.0);
        s.touch(1, TouchPhase::Ended, 450.0, bar + 50.0);
        assert_eq!(s.viewer.as_ref().unwrap().current_page(), 1, "el arrastre continuo debe cruzar a la página 2");

        // Arrastre en sentido contrario (empieza bien dentro del contenido, no
        // sobre la paleta): vuelve a la página 1 (índice 0), de forma continua.
        s.touch(2, TouchPhase::Started, 450.0, bar + 300.0);
        s.touch(2, TouchPhase::Moved, 450.0, bar + 1400.0);
        s.touch(2, TouchPhase::Ended, 450.0, bar + 1400.0);
        assert_eq!(s.viewer.as_ref().unwrap().current_page(), 0, "el arrastre en sentido contrario debe volver a la página 1");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn marcador_manual_de_pagina_persiste_y_se_puede_quitar() {
        let dir = std::env::temp_dir().join(format!("cota_marcador_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("multi.pdf");
        let pdf = b"%PDF-1.7\n\
            1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
            2 0 obj\n<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>\nendobj\n\
            3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            4 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            5 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            xref\n0 6\n0000000000 65535 f \n0000000009 00000 n \n0000000058 00000 n \n\
            0000000127 00000 n \n0000000202 00000 n \n0000000277 00000 n \n\
            trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n352\n%%EOF\n";
        std::fs::write(&pdf_path, pdf).unwrap();

        let (w, h) = (1400, 1800);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        assert_eq!(s.viewer.as_ref().unwrap().current_page(), 0);
        assert!(s.current_bookmarks().is_empty());

        // Marca la página 1 (índice 0) tocando el botón de la barra.
        s.paint(&mut buf, w, h);
        let bm_r = s.buttons.iter().find(|(b, _)| *b == Button::Bookmark).expect("botón de marcador").1;
        let (bx, by) = ((bm_r[0] + bm_r[2]) * 0.5, (bm_r[1] + bm_r[3]) * 0.5);
        s.touch(1, TouchPhase::Started, bx, by);
        s.touch(1, TouchPhase::Ended, bx, by);
        assert!(s.is_page_bookmarked(0));
        assert_eq!(s.current_bookmarks(), vec![0]);

        // Salta a la página 2 (índice 1) y márcala también.
        s.viewer.as_mut().unwrap().goto_page(1);
        s.paint(&mut buf, w, h);
        let bm_r2 = s.buttons.iter().find(|(b, _)| *b == Button::Bookmark).expect("botón de marcador").1;
        let (bx2, by2) = ((bm_r2[0] + bm_r2[2]) * 0.5, (bm_r2[1] + bm_r2[3]) * 0.5);
        s.touch(2, TouchPhase::Started, bx2, by2);
        s.touch(2, TouchPhase::Ended, bx2, by2);
        assert!(s.is_page_bookmarked(1));
        assert_eq!(s.current_bookmarks(), vec![0, 1]);

        // Persiste tras recargar la biblioteca y reabrir el mismo PDF desde cero.
        s.viewer = None;
        let mut s2 = Screen::new(2.0);
        s2.set_library(dir.clone());
        s2.open(&pdf_path, Box::new(|| {}));
        assert_eq!(s2.current_bookmarks(), vec![0, 1]);

        // Quitar el marcador de la página actual (0) lo elimina y persiste.
        s2.paint(&mut buf, w, h);
        let bm_r3 = s2.buttons.iter().find(|(b, _)| *b == Button::Bookmark).expect("botón de marcador").1;
        let (bx3, by3) = ((bm_r3[0] + bm_r3[2]) * 0.5, (bm_r3[1] + bm_r3[3]) * 0.5);
        s2.touch(3, TouchPhase::Started, bx3, by3);
        s2.touch(3, TouchPhase::Ended, bx3, by3);
        assert!(!s2.is_page_bookmarked(0));
        assert_eq!(s2.current_bookmarks(), vec![1]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn carimbo_prestablecido_inserta_texto_coloreado_en_la_pagina() {
        let dir = std::env::temp_dir().join(format!("cota_carimbo_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("contrato.pdf");
        let pdf = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
            2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
            3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 500 700] >>\nendobj\n\
            xref\n0 4\n0000000000 65535 f\r\n0000000009 00000 n\r\n0000000058 00000 n\r\n0000000115 00000 n\r\n\
            trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n182\n%%EOF\n";
        std::fs::write(&pdf_path, pdf).unwrap();

        let (w, h) = (1400, 1800);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));
        assert_eq!(s.viewer.as_ref().unwrap().annotations(0).iter().filter(|a| a.subtype == "FreeText").count(), 0);

        // Abre el panel de carimbos y aplica «Aprobado» (índice 0).
        s.paint(&mut buf, w, h);
        let stamp_btn = s.buttons.iter().find(|(b, _)| *b == Button::Stamp).expect("botón de carimbos").1;
        s.touch(1, TouchPhase::Started, (stamp_btn[0] + stamp_btn[2]) * 0.5, (stamp_btn[1] + stamp_btn[3]) * 0.5);
        s.touch(1, TouchPhase::Ended, (stamp_btn[0] + stamp_btn[2]) * 0.5, (stamp_btn[1] + stamp_btn[3]) * 0.5);
        assert!(matches!(s.popover, Some(Popover::Stamps)));

        s.paint(&mut buf, w, h);
        let approved_r = s
            .popover_hits
            .iter()
            .find(|(h, _)| *h == PopHit::ApplyStamp(0))
            .map(|h| h.1)
            .expect("fila «Aprobado»");
        let (ax, ay) = ((approved_r[0] + approved_r[2]) * 0.5, (approved_r[1] + approved_r[3]) * 0.5);
        s.touch(2, TouchPhase::Started, ax, ay);
        s.touch(2, TouchPhase::Ended, ax, ay);
        assert!(s.popover.is_none(), "el panel se cierra al aplicar el carimbo");

        let texts = s.viewer.as_ref().unwrap().annotations(0);
        let stamp = texts.iter().find(|a| a.subtype == "FreeText").expect("carimbo insertado como texto");
        assert!(stamp.contents.to_uppercase().contains("APROBADO") || stamp.contents.to_uppercase().contains("APPROVED"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pin_de_la_app_se_crea_bloquea_y_desbloquea_y_persiste() {
        let dir = std::env::temp_dir().join(format!("cota_pin_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let (w, h) = (1400, 1800);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        assert!(!s.has_app_pin());
        assert!(!s.is_app_locked());

        // Abre el menú y activa el interruptor de PIN -> arranca el flujo de creación.
        s.paint(&mut buf, w, h);
        assert!(s.button(Button::Menu).is_none());
        s.paint(&mut buf, w, h);
        let pin_r = s.popover_hits.iter().find(|(h, _)| *h == PopHit::ToggleAppPin).expect("fila de PIN").1;
        let (act, _) = s.touch(1, TouchPhase::Started, (pin_r[0] + pin_r[2]) * 0.5, (pin_r[1] + pin_r[3]) * 0.5);
        s.touch(1, TouchPhase::Ended, (pin_r[0] + pin_r[2]) * 0.5, (pin_r[1] + pin_r[3]) * 0.5);
        assert!(matches!(act, Some(Action::AskPin(_))));
        assert!(s.is_asking_pin());

        // Primer PIN (4 dígitos) -> pide confirmación.
        let confirm_title = s.finish_pin_input(PinResult::Submit("1234".into()));
        assert!(confirm_title.is_some(), "debe pedir confirmación");
        assert!(s.is_asking_pin());

        // Confirmación correcta -> PIN creado y guardado.
        let done = s.finish_pin_input(PinResult::Submit("1234".into()));
        assert!(done.is_none());
        assert!(!s.is_asking_pin());
        assert!(s.has_app_pin());

        // Al reabrir la biblioteca desde cero, la app aparece bloqueada.
        let mut s2 = Screen::new(2.0);
        s2.set_library(dir.clone());
        assert!(s2.has_app_pin());
        assert!(s2.is_app_locked());

        // PIN incorrecto: sigue bloqueada y pide reintentar.
        let title = s2.start_unlock();
        assert!(!title.is_empty());
        let retry = s2.finish_pin_input(PinResult::Submit("0000".into()));
        assert!(retry.is_some(), "PIN incorrecto debe reintentar");
        assert!(s2.is_app_locked());

        // PIN correcto: desbloquea.
        let _ = s2.finish_pin_input(PinResult::Submit("1234".into()));
        assert!(!s2.is_app_locked());

        // Quitar el PIN lo borra y persiste.
        s2.clear_app_pin();
        assert!(!s2.has_app_pin());
        let mut s3 = Screen::new(2.0);
        s3.set_library(dir.clone());
        assert!(!s3.has_app_pin());
        assert!(!s3.is_app_locked());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fusionar_pdfs_seleccionados_combina_todas_las_paginas() {
        let dir = std::env::temp_dir().join(format!("cota_fusion_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let one_page = |n: u32| -> Vec<u8> {
            format!(
                "%PDF-1.7\n\
                1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
                2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
                3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} 600] >>\nendobj\n\
                trailer\n<< /Size 4 /Root 1 0 R >>\n%%EOF\n",
                300 + n
            )
            .into_bytes()
        };
        let pdf_a = dir.join("a.pdf");
        let pdf_b = dir.join("b.pdf");
        std::fs::write(&pdf_a, one_page(1)).unwrap();
        std::fs::write(&pdf_b, one_page(2)).unwrap();

        let (w, h) = (1400, 1800);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());

        // Activa el modo de selección desde el encabezado de la biblioteca.
        s.paint(&mut buf, w, h);
        let merge_btn = s.buttons.iter().find(|(b, _)| *b == Button::MergeMode).expect("botón de selección").1;
        s.touch(1, TouchPhase::Started, (merge_btn[0] + merge_btn[2]) * 0.5, (merge_btn[1] + merge_btn[3]) * 0.5);
        s.touch(1, TouchPhase::Ended, (merge_btn[0] + merge_btn[2]) * 0.5, (merge_btn[1] + merge_btn[3]) * 0.5);
        assert!(s.merge_mode);

        // Selecciona las dos tarjetas tocando su insignia (ahora una casilla).
        s.paint(&mut buf, w, h);
        for row in s.rows.clone() {
            let (idx, row_r, _, _, badge) = row;
            if let Some(b) = badge {
                let y = (row_r[1] + row_r[3]) * 0.5;
                let (bx, by) = ((b[0] + b[2]) * 0.5, (b[1] + b[3]) * 0.5);
                let _ = y;
                s.touch(10 + idx as u64, TouchPhase::Started, bx, by);
                s.touch(10 + idx as u64, TouchPhase::Ended, bx, by);
            }
        }
        assert_eq!(s.merge_selection.len(), 2);

        // Toca el botón flotante «Fusionar» y confirma el resultado.
        s.paint(&mut buf, w, h);
        let go = s.buttons.iter().find(|(b, _)| *b == Button::MergeGo).expect("botón de fusionar").1;
        s.touch(1, TouchPhase::Started, (go[0] + go[2]) * 0.5, (go[1] + go[3]) * 0.5);
        s.touch(1, TouchPhase::Ended, (go[0] + go[2]) * 0.5, (go[1] + go[3]) * 0.5);
        assert!(!s.merge_mode, "debe salir del modo de selección");
        assert!(s.message.is_some(), "debe mostrar un mensaje de resultado");

        let merged_path = dir.join("Fusionado.pdf");
        assert!(merged_path.exists(), "debe crear Fusionado.pdf");
        let merged_bytes = std::fs::read(&merged_path).unwrap();
        let doc = visor_core::motor::document::Document::from_bytes(merged_bytes).unwrap();
        assert_eq!(doc.page_count(), 2, "debe combinar las páginas de los dos PDF");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extraer_paginas_marcadas_crea_un_pdf_nuevo_con_esas_paginas() {
        let dir = std::env::temp_dir().join(format!("cota_extraer_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("multi.pdf");
        let pdf = b"%PDF-1.7\n\
            1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
            2 0 obj\n<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>\nendobj\n\
            3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            4 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            5 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            xref\n0 6\n0000000000 65535 f \n0000000009 00000 n \n0000000058 00000 n \n\
            0000000127 00000 n \n0000000202 00000 n \n0000000277 00000 n \n\
            trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n352\n%%EOF\n";
        std::fs::write(&pdf_path, pdf).unwrap();

        let (w, h) = (1400, 1800);
        let mut buf = vec![0u32; w * h];
        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));

        // Marca las páginas 1 y 3 (índices 0 y 2).
        s.paint(&mut buf, w, h);
        let bm_r = s.buttons.iter().find(|(b, _)| *b == Button::Bookmark).expect("marcador").1;
        let (bx, by) = ((bm_r[0] + bm_r[2]) * 0.5, (bm_r[1] + bm_r[3]) * 0.5);
        s.touch(1, TouchPhase::Started, bx, by);
        s.touch(1, TouchPhase::Ended, bx, by);
        s.viewer.as_mut().unwrap().goto_page(2);
        s.paint(&mut buf, w, h);
        let bm_r2 = s.buttons.iter().find(|(b, _)| *b == Button::Bookmark).expect("marcador").1;
        let (bx2, by2) = ((bm_r2[0] + bm_r2[2]) * 0.5, (bm_r2[1] + bm_r2[3]) * 0.5);
        s.touch(2, TouchPhase::Started, bx2, by2);
        s.touch(2, TouchPhase::Ended, bx2, by2);
        assert_eq!(s.current_bookmarks(), vec![0, 2]);

        // Toca el botón de extraer (icono de compartir, junto al de marcador).
        s.paint(&mut buf, w, h);
        let ex_r = s.buttons.iter().find(|(b, _)| *b == Button::ExtractBookmarks).expect("botón de extraer").1;
        s.touch(3, TouchPhase::Started, (ex_r[0] + ex_r[2]) * 0.5, (ex_r[1] + ex_r[3]) * 0.5);
        s.touch(3, TouchPhase::Ended, (ex_r[0] + ex_r[2]) * 0.5, (ex_r[1] + ex_r[3]) * 0.5);
        assert!(s.message.is_some());

        let out_path = dir.join("multi (extracted).pdf");
        assert!(out_path.exists(), "debe crear el PDF extraído");
        let out_bytes = std::fs::read(&out_path).unwrap();
        let doc = visor_core::motor::document::Document::from_bytes(out_bytes).unwrap();
        assert_eq!(doc.page_count(), 2, "debe tener solo las 2 páginas marcadas");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ocr_de_la_pagina_actual_reconoce_texto_y_guarda_el_txt() {
        let dir = std::env::temp_dir().join(format!("cota_ocr_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("recibo.pdf");
        let pdf = b"%PDF-1.7\n\
            1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
            2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
            3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>\nendobj\n\
            trailer\n<< /Size 4 /Root 1 0 R >>\n%%EOF\n";
        std::fs::write(&pdf_path, pdf).unwrap();

        let mut s = Screen::new(2.0);
        s.set_library(dir.clone());
        s.open(&pdf_path, Box::new(|| {}));

        // Arranca el OCR desde el botón: debe renderizar la página y marcar «ocupado».
        let act = s.button(Button::Ocr);
        let Some(Action::RunOcr { w, h, rgba }) = act else {
            panic!("se esperaba Action::RunOcr, llegó {act:?}");
        };
        assert!(w > 0 && h > 0);
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        assert!(s.is_ocr_busy());

        // Un segundo toque mientras está ocupado no arranca otro OCR.
        assert_eq!(s.button(Button::Ocr), None);

        // Resultado con texto: se guarda en un .txt junto al PDF.
        s.finish_ocr(OcrResult::Done("Total: 42,00\nGracias por su compra".into()));
        assert!(!s.is_ocr_busy());
        assert!(s.message.is_some());
        let out = dir.join("recibo (OCR p1).txt");
        assert!(out.exists(), "debe crear el .txt con el texto reconocido");
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "Total: 42,00\nGracias por su compra");

        // Resultado vacío: avisa pero no crea un segundo archivo.
        let act2 = s.button(Button::Ocr).expect("debe poder reintentar");
        assert!(matches!(act2, Action::RunOcr { .. }));
        s.finish_ocr(OcrResult::Done("   ".into()));
        assert!(!s.is_ocr_busy());
        let siblings: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("OCR"))
            .collect();
        assert_eq!(siblings.len(), 1, "texto vacío no debe crear otro .txt");

        // Resultado con error: avisa con el mensaje del error.
        let act3 = s.button(Button::Ocr).expect("debe poder reintentar");
        assert!(matches!(act3, Action::RunOcr { .. }));
        s.finish_ocr(OcrResult::Error("ML Kit no disponible".into()));
        assert!(!s.is_ocr_busy());
        assert_eq!(s.message.as_deref(), Some("ML Kit no disponible"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
