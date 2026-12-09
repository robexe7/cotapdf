//! Cota PDF: visor y editor de PDF de escritorio.
//!
//!   visor [fichero.pdf]
//!
//! Rueda: desplazar · Ctrl+rueda / pellizco: zoom hacia el cursor ·
//! arrastrar: mover · número + Intro: ir a página · Ctrl+0 página entera ·
//! Ctrl+1 tamaño real · Ctrl+2 ancho · Ctrl+O abrir · arrastrar un PDF a la ventana ·
//! L: panel de capas (clic en una capa la enciende o apaga) ·
//! Ctrl+F buscar (Intro siguiente, Mayús+Intro anterior, Esc cerrar) ·
//! arrastrar sobre texto: seleccionar (también entre páginas) · Ctrl+C copiar · Ctrl+A seleccionar todo el documento ·
//! Intro o F2 con texto seleccionado: editarlo · Ctrl+Z deshacer · Ctrl+S guardar.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use visor_core::motor::sync::LockExt;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use softbuffer::{Context, Surface};
use visor_core::ui::{
    draw_color_picker, draw_inline_editor_at, draw_input_bar_at, draw_link_pill, draw_rgba_preview, EditorAction,
    EditorBox, draw_search_bar, draw_sign_bar, draw_style_bar, draw_tab_bar, draw_toolbar_at,
    draw_welcome_with_recents, format_hex, group_layers, ActionBar, AnnotStyle, ColorPickerLayout,
    ColorPickerState, draw_scroll_bubble, BarButton, BarHits, Canvas, LayerPanel, LayerRow, OutlineAction,
    OutlinePanel, PanelAction, PickerDrag, RecentEntry, Scrollbar, draw_annot_frame, draw_note_popup, handle_at,
    resized_box, draw_scale_badge, draw_stroke, draw_tag, IRect, Menu, PadButton, SelAction, SignBar, SignBarHit,
    StyleBar, StyleHit, StyleTarget, TabBar, TabHit, TabItem, annot_actions, freetext_actions, SignPad, Text,
    ThumbAction, Thumbs, Tool, Toolbar, ToolbarState, WelcomeHit, WelcomeHits, ANNOT_PALETTE, COVER_PALETTE,
    DRAW_WIDTH_PRESETS, MARKUP_WIDTH_PRESETS,
};
use visor_core::motor::annot::{decode_image, AnnotInfo, ImageData, Markup, Shape};
use visor_core::motor::measure::{Scale, ScaleSource, Trust};
use visor_core::motor::medidas::{Kind as MKind, Measure};
use visor_core::motor::nav::{LinkInfo, NavTarget};
use visor_core::motor::ObjRef;
use visor_core::panel_medidas::{build_rows, describe, kind_label, MeasureAction, MeasurePanel, Row as MRow, ScaleLine};
use visor_core::i18n::{esc_hint, failed, pick, save_hint, undo_hint};
use visor_core::tr;
use visor_core::motor::snap::{Snap, SnapKind};
use visor_core::motor::render::geom::Pt;
use visor_core::textedit::TextEdit;

mod instancia;
#[cfg(target_os = "macos")]
mod macos;
mod print;
mod registro;
mod session;
use visor_core::{PageLayout, PageTheme, Viewer};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Fullscreen, Window, WindowId};

/// Aviso de los hilos de trabajo: hay mosaicos nuevos.
struct Wake;

/// Per-document state stored for inactive tabs while another tab is active.
struct DocTab {
    viewer: Viewer,
    path: PathBuf,
    password: String,
    disk_stamp: Option<(std::time::SystemTime, u64)>,
    watch_dirty_notified: bool,
    layers: Vec<LayerRow>,
    thumbs: Thumbs,
    outlines: OutlinePanel,
    panel: LayerPanel,
    mpanel: MeasurePanel,
    search_open: bool,
    query: String,
    annot_sel: Option<(usize, AnnotInfo)>,
    hover_annot: Option<(usize, AnnotInfo)>,
    last_autosave: std::time::Instant,
    autosaved_edits: u64,
}

fn file_stamp(path: &std::path::Path) -> Option<(std::time::SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn same_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

struct App {
    proxy: EventLoopProxy<Wake>,
    wake_pending: Arc<AtomicBool>,
    window: Option<Arc<Window>>,
    surface: Option<Surface<Arc<Window>, Arc<Window>>>,
    viewer: Option<Viewer>,
    /// Multi-PDF tabs; slot `active_tab` is `None` while its fields live on `App`.
    tabs: Vec<Option<DocTab>>,
    active_tab: usize,
    tab_bar: Option<TabBar>,
    style_bar: Option<StyleBar>,
    sign_bar: Option<SignBar>,
    sign_width: f64,
    color_picker: Option<ColorPickerState>,
    color_picker_layout: Option<ColorPickerLayout>,
    annot_style: AnnotStyle,
    active_password: String,
    disk_stamp: Option<(std::time::SystemTime, u64)>,
    watch_dirty_notified: bool,
    last_watch_check: std::time::Instant,
    render_wake_due: Option<std::time::Instant>,
    pending_open: Vec<PathBuf>,
    /// PDFs that other launches (Explorer, «Open with») sent to this window.
    incoming: Arc<std::sync::Mutex<Vec<PathBuf>>>,
    mouse: PhysicalPosition<f64>,
    dragging: bool,
    mods: ModifiersState,
    /// Número de página que se está tecleando.
    goto: String,
    /// PDF protegido esperando contraseña, y lo tecleado hasta ahora.
    locked: Option<PathBuf>,
    password: String,
    error: Option<String>,
    /// Panel de capas y la lista de capas del documento (con su estado).
    panel: LayerPanel,
    layers: Vec<LayerRow>,
    /// Búfer donde se pinta el documento cuando el panel ocupa parte de la ventana.
    view_buf: Vec<u32>,
    /// Búferes reutilizados para las miniaturas y el panel lateral (evita reservar cada fotograma).
    thumb_buf: Vec<u32>,
    panel_buf: Vec<u32>,
    /// El arrastre empezó sobre el documento (no sobre el panel).
    drag_view: bool,
    /// Arrastrando para seleccionar texto (en vez de mover la página).
    drag_select: bool,
    /// Barra de búsqueda abierta y lo escrito.
    search_open: bool,
    query: String,
    ui_text: Option<Text>,
    cursor_text: bool,
    cursor_field: bool,
    /// Aviso pasajero en la barra de título (p. ej. "Copiado: …").
    status: Arc<std::sync::Mutex<Option<String>>>,
    /// Fichero abierto (para guardar).
    path: Option<PathBuf>,
    /// Editando el texto seleccionado: lo que se va escribiendo.
    editing: Option<TextEdit>,
    /// Barra flotante sobre la selección (Copiar, Editar, Buscar, Resaltar).
    action_bar: Option<ActionBar>,
    /// Barra de búsqueda o edición de arriba (con sus botones).
    top_bar: Option<BarHits>,
    /// Barra de herramientas (dónde quedó cada botón) y miniaturas.
    toolbar: Option<Toolbar>,
    thumbs: Thumbs,
    outlines: OutlinePanel,
    hover_link: Option<LinkInfo>,
    welcome_hits: Option<WelcomeHits>,
    session: session::SessionData,
    page_theme: PageTheme,
    page_layout: PageLayout,
    fullscreen: bool,
    /// Escribiendo un número de página en el campo de la barra.
    goto_focus: bool,
    /// Barras de desplazamiento (vertical, horizontal) del último fotograma.
    scrollbars: (Option<Scrollbar>, Option<Scrollbar>),
    /// Arrastrando un tirador: (vertical, dónde se cogió).
    drag_scroll: Option<(bool, f64)>,
    /// Botón pulsado sobre una miniatura (altura del clic): puede ser un arrastre.
    thumb_press: Option<f64>,
    /// Escribiendo en un campo de texto: (campo, widget, texto).
    field_edit: Option<(usize, usize, TextEdit)>,
    /// Desplegable abierto de un campo: (campo, menú).
    field_menu: Option<(usize, Menu)>,
    /// Open "Measure" dropdown menu.
    measure_menu: Option<Menu>,
    /// Open "Settings & Language" dropdown menu (anchored to full window).
    settings_menu: Option<Menu>,
    /// Etiqueta de la escala al medir y su botón «Es correcta» (en la vista).
    badge_rect: Option<IRect>,
    badge_btn: Option<IRect>,
    /// La etiqueta del fotograma anterior (para saber si el ratón va hacia ella).
    last_badge: Option<IRect>,
    /// Punto de la hoja cuya escala muestra la etiqueta (el último bajo el
    /// ratón: al ir a pulsar «Es correcta» no cambia).
    scale_at: Option<(usize, Pt)>,
    /// Escribiendo el grupo de las medidas nuevas, o el nombre o el grupo
    /// de una medida de la lista.
    group_input: Option<(MInput, TextEdit)>,
    /// Panel «Medidas» (a la derecha, en lugar del de capas).
    mpanel: MeasurePanel,
    /// Opciones de una medida de la lista: (hoja, medida, menú).
    measure_edit: Option<(usize, ObjRef, Menu)>,
    /// Colocando algo en la página con el próximo clic.
    place: Option<Place>,
    /// Escribiendo texto libre: (página, punto PDF, punto en pantalla, texto).
    text_input: Option<(usize, visor_core::motor::render::geom::Pt, (f64, f64), TextEdit)>,
    /// Dónde quedó dibujado el campo de edición activo (para los clics).
    editor_box: Option<EditorBox>,
    /// Arrastrando dentro del campo de edición (seleccionando texto).
    editor_drag: bool,
    /// Panel de dibujar la firma (y si se está dibujando un trazo).
    pad: Option<SignPad>,
    pad_drawing: bool,
    /// Saved signature (either drawn strokes or an imported PNG/JPEG image).
    signature: Option<SavedSignature>,
    /// Image waiting to be placed on the page (for `Tool::Image`).
    pending_image: Option<Arc<ImageData>>,
    image_width: f64,
    /// Last click on document text (timestamp + screen pos) for double-click word selection.
    last_text_click: Option<(std::time::Instant, (f64, f64))>,
    /// A qué va lo que se escribe en `text_input`.
    text_target: TextTarget,
    /// Dibujando con el ratón (lápiz o forma): página y puntos en pantalla.
    drawing: Option<(usize, Vec<(f64, f64)>)>,
    /// Selected annotation (page index and metadata).
    annot_sel: Option<(usize, AnnotInfo)>,
    /// Timestamp and ID of the last annotation click (for double-click editing).
    last_annot_click: Option<(std::time::Instant, ObjRef)>,
    /// Arrastrando la anotación seleccionada: dónde empezó (pantalla).
    annot_drag: Option<(f64, f64)>,
    /// Marca de texto bajo el clic: se selecciona si el clic no arrastra.
    markup_click: Option<(usize, AnnotInfo)>,
    /// Anotación con comentario bajo el ratón.
    hover_annot: Option<(usize, AnnotInfo)>,
    /// Cursor en cruz (dibujando).
    cursor_cross: bool,
    /// Midiendo un área: página y esquinas (en puntos de la página).
    area_pts: Option<(usize, Vec<Pt>)>,
    /// Punto del dibujo al que se ha enganchado el cursor al medir.
    snap: Option<(usize, Snap)>,
    /// Autoguardado de recuperación: cuándo fue el último y con qué edición.
    last_autosave: std::time::Instant,
    autosaved_edits: u64,
    /// Cambiando el tamaño de la anotación seleccionada: tirador y dónde empezó.
    annot_resize: Option<(usize, (f64, f64))>,
    /// Tirador bajo el ratón (para el cursor de redimensionar).
    cursor_handle: Option<usize>,
}

/// Cómo se describe una escala al usuario.
/// Color de cada fiabilidad de escala.
fn trust_color(t: Trust) -> u32 {
    match t {
        Trust::Verified => 0x3DBE6B,
        Trust::Pdf => 0x5B9BFF,
        Trust::Detected => 0xE8A93C,
        Trust::None => 0xE5574A,
    }
}

/// Returns a localized short reliability label for a scale trust level.
fn trust_text(t: Trust) -> &'static str {
    use visor_core::i18n::pick;
    match t {
        Trust::Verified => pick("verified", "verificada", "bestätigt", "vérifiée", "verificada", "verificata"),
        Trust::Pdf => pick("from PDF", "del PDF", "aus PDF", "du PDF", "do PDF", "dal PDF"),
        Trust::Detected => pick("unconfirmed", "sin confirmar", "unbestätigt", "non confirmée", "não confirmada", "non confermata"),
        Trust::None => pick("calibrate for meters", "calibra para medir en metros", "für Meter kalibrieren", "calibrer pour les mètres", "calibre para metros", "calibra per i metri"),
    }
}

fn describe_scale(s: &Scale) -> String {
    use visor_core::i18n::{current, Lang};
    match s.source {
        ScaleSource::Pdf if s.ratio.is_empty() => visor_core::i18n::pick("PDF scale", "escala del PDF", "PDF-Maßstab", "échelle PDF", "escala do PDF", "scala PDF").into(),
        ScaleSource::Pdf => match current() {
            Lang::En => format!("scale {} (from PDF)", ratio_text(&s.ratio)),
            Lang::Es => format!("escala {} (del PDF)", ratio_text(&s.ratio)),
            Lang::De => format!("Maßstab {} (aus PDF)", ratio_text(&s.ratio)),
            Lang::Fr => format!("échelle {} (du PDF)", ratio_text(&s.ratio)),
            Lang::Pt => format!("escala {} (do PDF)", ratio_text(&s.ratio)),
            Lang::It => format!("scala {} (dal PDF)", ratio_text(&s.ratio)),
        },
        ScaleSource::Calibrated => match current() {
            Lang::En => format!("scale {} (calibrated)", ratio_text(&s.ratio)),
            Lang::Es => format!("escala {} (calibrada)", ratio_text(&s.ratio)),
            Lang::De => format!("Maßstab {} (kalibriert)", ratio_text(&s.ratio)),
            Lang::Fr => format!("échelle {} (calibrée)", ratio_text(&s.ratio)),
            Lang::Pt => format!("escala {} (calibrada)", ratio_text(&s.ratio)),
            Lang::It => format!("scala {} (calibrata)", ratio_text(&s.ratio)),
        },
        ScaleSource::Bar if s.ratio.is_empty() => match current() {
            Lang::En => format!("graphic scale in {}", s.unit),
            Lang::Es => format!("escala gráfica en {}", s.unit),
            Lang::De => format!("grafischer Maßstab in {}", s.unit),
            Lang::Fr => format!("échelle graphique en {}", s.unit),
            Lang::Pt => format!("escala gráfica em {}", s.unit),
            Lang::It => format!("scala grafica in {}", s.unit),
        },
        ScaleSource::Bar => match current() {
            Lang::En => format!("scale {} (graphic scale bar)", ratio_text(&s.ratio)),
            Lang::Es => format!("escala {} (escala gráfica del plano)", ratio_text(&s.ratio)),
            Lang::De => format!("Maßstab {} (Maßstabsleiste)", ratio_text(&s.ratio)),
            Lang::Fr => format!("échelle {} (échelle graphique)", ratio_text(&s.ratio)),
            Lang::Pt => format!("escala {} (escala gráfica)", ratio_text(&s.ratio)),
            Lang::It => format!("scala {} (scala grafica)", ratio_text(&s.ratio)),
        },
        ScaleSource::Text => match current() {
            Lang::En => format!("scale {} (title block)", ratio_text(&s.ratio)),
            Lang::Es => format!("escala {} (rótulo del plano)", ratio_text(&s.ratio)),
            Lang::De => format!("Maßstab {} (Plankopf)", ratio_text(&s.ratio)),
            Lang::Fr => format!("échelle {} (cartouche)", ratio_text(&s.ratio)),
            Lang::Pt => format!("escala {} (legenda)", ratio_text(&s.ratio)),
            Lang::It => format!("scala {} (cartiglio)", ratio_text(&s.ratio)),
        },
        ScaleSource::Paper => visor_core::i18n::pick(
            "no scale: paper mm (use Calibrate)",
            "sin escala: mide mm de papel (usa Calibrar)",
            "kein Maßstab: Papier-mm (Kalibrieren nutzen)",
            "sans échelle : mm papier (utiliser Calibrer)",
            "sem escala: mm do papel (use Calibrar)",
            "senza scala: mm carta (usa Calibra)",
        ).into(),
    }
}

/// Destino del texto que se está escribiendo sobre la página.
#[derive(Clone, Copy, PartialEq)]
enum TextTarget {
    /// Medida real de la línea trazada al calibrar (largo en puntos).
    Calibrate(f64),
    /// Texto libre en la página.
    Free,
    /// Nota adhesiva nueva.
    Note,
    /// Comentario de una anotación existente.
    Comment(visor_core::motor::ObjRef),
}

/// Marcas sobre texto: un clic sin arrastrar las selecciona; si se arrastra,
/// se selecciona el texto de debajo.
fn is_text_markup(subtype: &str) -> bool {
    matches!(subtype, "Highlight" | "Underline" | "StrikeOut" | "Squiggly")
}

/// Qué se coloca con el próximo clic sobre la página.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Text,
    EditText,
    Sign,
    Image,
    Note,
    Pen,
    Shape(Shape),
    Cover,
    /// Distancia entre dos puntos (arrastrando).
    Measure,
    /// Medida de varios puntos con clics: tramos, área o perímetro.
    Path(MKind),
    /// Contar elementos: un clic en cada uno.
    Count,
    Calibrate,
}

/// Stored signature: either freehand vector strokes or an imported PNG/JPEG image.
#[derive(Clone)]
enum SavedSignature {
    Strokes(Vec<Vec<(f32, f32)>>),
    Image(Arc<ImageData>),
}

/// Qué se escribe en la barra de medidas.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MInput {
    /// Grupo de las medidas nuevas.
    Group,
    /// Nombre de una medida.
    Name(usize, ObjRef),
    /// Grupo de una medida.
    Regroup(usize, ObjRef),
}

/// Ancho con que se coloca la firma, en puntos.
const SIGN_WIDTH: f64 = 150.0;

/// Fichero donde se recuerda la firma.
fn signature_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("MotorPDF").join("firma.txt"))
}

/// Default image placement width in PDF points.
const DEFAULT_IMAGE_WIDTH: f64 = 220.0;

fn signature_image_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("MotorPDF").join("firma.img"))
}

fn load_signature() -> Option<SavedSignature> {
    if let Some(img_bytes) = signature_image_path().and_then(|p| std::fs::read(p).ok()) {
        if let Ok(img) = decode_image(&img_bytes) {
            return Some(SavedSignature::Image(Arc::new(img)));
        }
    }
    let s = std::fs::read_to_string(signature_path()?).ok()?;
    let strokes: Vec<Vec<(f32, f32)>> = s
        .lines()
        .map(|l| {
            l.split_whitespace()
                .filter_map(|p| {
                    let (x, y) = p.split_once(',')?;
                    Some((x.parse().ok()?, y.parse().ok()?))
                })
                .collect()
        })
        .filter(|v: &Vec<(f32, f32)>| !v.is_empty())
        .collect();
    (!strokes.is_empty()).then_some(SavedSignature::Strokes(strokes))
}

fn save_signature(sig: &[Vec<(f32, f32)>]) {
    if let Some(ip) = signature_image_path() {
        let _ = std::fs::remove_file(ip);
    }
    let Some(p) = signature_path() else { return };
    let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
    let text: Vec<String> = sig
        .iter()
        .map(|s| s.iter().map(|(x, y)| format!("{x:.4},{y:.4}")).collect::<Vec<_>>().join(" "))
        .collect();
    let _ = std::fs::write(p, text.join("\n"));
}

fn save_signature_image(raw_bytes: &[u8]) {
    if let Some(tp) = signature_path() {
        let _ = std::fs::remove_file(tp);
    }
    let Some(p) = signature_image_path() else { return };
    let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
    let _ = std::fs::write(p, raw_bytes);
}

fn delete_saved_signature_file() {
    if let Some(p) = signature_path() {
        let _ = std::fs::remove_file(p);
    }
    if let Some(p) = signature_image_path() {
        let _ = std::fs::remove_file(p);
    }
}

fn sign_place_hint() -> &'static str {
    visor_core::i18n::pick(
        "Click to place signature · +/− resize · N draw new · Esc cancel",
        "Clic para colocar la firma · +/− tamaño · N dibujar otra · Esc cancela",
        "Klicken zum Platzieren · +/− Größe · N neu zeichnen · Esc Abbrechen",
        "Cliquez pour placer la signature · +/− taille · N redessiner · Échap annule",
        "Clique para colocar a assinatura · +/− tamanho · N desenhar nova · Esc cancela",
        "Fai clic per inserire la firma · +/− dimensione · N ridisegna · Esc annulla",
    )
}

/// Tamaño (ancho, alto) normalizado de una firma.
fn sig_size(sig: &[Vec<(f32, f32)>]) -> (f32, f32) {
    let (mut w, mut h) = (0f32, 0f32);
    for &(x, y) in sig.iter().flatten() {
        w = w.max(x);
        h = h.max(y);
    }
    (w.max(0.01), h.max(0.01))
}

/// Zonas de la ventana: barra arriba, miniaturas a la izquierda, capas a la
/// derecha y el documento en medio.
#[derive(Clone, Copy)]
struct Zones {
    left: u32,
    top: u32,
    vw: u32,
    vh: u32,
    pw: u32,
}

impl App {
    fn open(&mut self, path: PathBuf) {
        self.open_with(path, "");
    }

    /// Opens as tabs the PDFs another launch handed over, and brings the
    /// window to the front.
    fn open_incoming(&mut self) {
        if self.window.is_none() {
            return;
        }
        let paths = std::mem::take(&mut *self.incoming.lk());
        if paths.is_empty() {
            return;
        }
        for p in paths {
            self.open(p);
        }
        if let Some(w) = self.window.as_ref() {
            // Only if it is minimized: on Windows "restore" would also un-maximize.
            if w.is_minimized() == Some(true) {
                w.set_minimized(false);
            }
            w.focus_window();
        }
        self.update_title();
        self.redraw();
    }

    fn open_files_dialog(&mut self) {
        if let Some(paths) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_files() {
            for p in paths {
                self.open(p);
            }
        }
    }

    fn find_open_tab(&self, path: &std::path::Path) -> Option<usize> {
        for (i, slot) in self.tabs.iter().enumerate() {
            let p = if i == self.active_tab {
                self.path.as_deref()
            } else {
                slot.as_ref().map(|t| t.path.as_path())
            };
            if p.is_some_and(|existing| same_path(existing, path)) {
                return Some(i);
            }
        }
        None
    }

    fn clear_transient_ui(&mut self) {
        self.commit_field();
        self.editing = None;
        self.text_input = None;
        self.drawing = None;
        self.annot_drag = None;
        self.annot_resize = None;
        self.markup_click = None;
        self.field_menu = None;
        self.measure_menu = None;
        self.measure_edit = None;
        self.settings_menu = None;
        self.color_picker = None;
        self.color_picker_layout = None;
        self.group_input = None;
        self.area_pts = None;
        self.snap = None;
        self.goto.clear();
        self.goto_focus = false;
        self.drag_select = false;
        self.dragging = false;
        self.drag_scroll = None;
        self.thumb_press = None;
    }

    fn park_active_tab(&mut self) {
        if let (Some(viewer), Some(path)) = (self.viewer.take(), self.path.take()) {
            let tab = DocTab {
                viewer,
                path,
                password: std::mem::take(&mut self.active_password),
                disk_stamp: self.disk_stamp.take(),
                watch_dirty_notified: self.watch_dirty_notified,
                layers: std::mem::take(&mut self.layers),
                thumbs: std::mem::replace(&mut self.thumbs, Thumbs::new()),
                outlines: std::mem::take(&mut self.outlines),
                panel: std::mem::replace(&mut self.panel, LayerPanel::new()),
                mpanel: std::mem::replace(&mut self.mpanel, MeasurePanel::new()),
                search_open: self.search_open,
                query: std::mem::take(&mut self.query),
                annot_sel: self.annot_sel.take(),
                hover_annot: self.hover_annot.take(),
                last_autosave: self.last_autosave,
                autosaved_edits: self.autosaved_edits,
            };
            self.search_open = false;
            self.watch_dirty_notified = false;
            if self.active_tab < self.tabs.len() {
                self.tabs[self.active_tab] = Some(tab);
            }
        }
    }

    fn activate_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() || (idx == self.active_tab && self.viewer.is_some()) {
            return;
        }
        self.clear_transient_ui();
        self.park_active_tab();
        if let Some(tab) = self.tabs[idx].take() {
            self.viewer = Some(tab.viewer);
            self.path = Some(tab.path.clone());
            self.active_password = tab.password;
            self.disk_stamp = tab.disk_stamp;
            self.watch_dirty_notified = tab.watch_dirty_notified;
            self.layers = tab.layers;
            self.thumbs = tab.thumbs;
            self.outlines = tab.outlines;
            self.hover_link = None;
            self.panel = tab.panel;
            self.mpanel = tab.mpanel;
            self.search_open = tab.search_open;
            self.query = tab.query;
            self.annot_sel = tab.annot_sel;
            self.hover_annot = tab.hover_annot;
            self.last_autosave = tab.last_autosave;
            self.autosaved_edits = tab.autosaved_edits;
            self.active_tab = idx;
            self.error = None;
            self.locked = None;
            registro::documento(Some(&tab.path));
            *self.status.lk() = None;
        }
        self.update_title();
        self.redraw();
    }

    fn switch_tab_delta(&mut self, delta: isize) {
        let n = self.tabs.len();
        if n <= 1 {
            return;
        }
        let next = (self.active_tab as isize + delta).rem_euclid(n as isize) as usize;
        self.activate_tab(next);
    }

    fn close_tab(&mut self, idx: usize) -> bool {
        if idx >= self.tabs.len() {
            return true;
        }
        if idx != self.active_tab {
            self.activate_tab(idx);
        }
        if !self.confirm_discard() {
            return false;
        }
        self.clear_transient_ui();
        if let (Some(v), Some(p)) = (self.viewer.as_ref(), self.path.as_ref()) {
            self.session.record(p, v.current_page(), v.scroll_v().0, v.zoom());
        }
        self.viewer = None;
        self.path = None;
        self.active_password.clear();
        self.disk_stamp = None;
        self.watch_dirty_notified = false;
        self.layers.clear();
        self.thumbs = Thumbs::new();
        self.outlines = OutlinePanel::default();
        self.hover_link = None;
        self.panel = LayerPanel::new();
        self.mpanel = MeasurePanel::new();
        self.search_open = false;
        self.query.clear();
        self.annot_sel = None;
        self.hover_annot = None;
        self.tabs.remove(idx);
        if self.tabs.is_empty() {
            self.active_tab = 0;
            self.place = None;
            self.error = None;
            self.locked = None;
            *self.status.lk() = None;
            registro::documento(None);
        } else {
            let next = idx.min(self.tabs.len() - 1);
            // Active slot was already removed, so load `next` directly.
            if let Some(tab) = self.tabs[next].take() {
                self.viewer = Some(tab.viewer);
                self.path = Some(tab.path.clone());
                self.active_password = tab.password;
                self.disk_stamp = tab.disk_stamp;
                self.watch_dirty_notified = tab.watch_dirty_notified;
                self.layers = tab.layers;
                self.thumbs = tab.thumbs;
                self.outlines = tab.outlines;
                self.hover_link = None;
                self.panel = tab.panel;
                self.mpanel = tab.mpanel;
                self.search_open = tab.search_open;
                self.query = tab.query;
                self.annot_sel = tab.annot_sel;
                self.hover_annot = tab.hover_annot;
                self.last_autosave = tab.last_autosave;
                self.autosaved_edits = tab.autosaved_edits;
                self.active_tab = next;
                registro::documento(Some(&tab.path));
                *self.status.lk() = None;
            }
        }
        self.save_session_state();
        self.update_title();
        self.redraw();
        true
    }

    fn confirm_discard_all(&mut self) -> bool {
        let count = self.tabs.len();
        for i in 0..count {
            let dirty = if i == self.active_tab {
                self.viewer.as_ref().is_some_and(|v| v.is_dirty())
            } else {
                self.tabs[i].as_ref().is_some_and(|t| t.viewer.is_dirty())
            };
            if dirty {
                if i != self.active_tab {
                    self.activate_tab(i);
                }
                if !self.confirm_discard() {
                    return false;
                }
            }
        }
        true
    }

    fn reload_current(&mut self, auto: bool) {
        let Some(path) = self.path.clone() else { return };
        let is_dirty = self.viewer.as_ref().is_some_and(|v| v.is_dirty());
        if auto && is_dirty {
            if !self.watch_dirty_notified {
                self.watch_dirty_notified = true;
                *self.status.lk() = Some(
                    visor_core::i18n::pick(
                        "File changed on disk · press F5 to reload",
                        "El archivo cambió en disco · pulsa F5 para recargar",
                        "Datei auf Datenträger geändert · F5 zum Neuladen",
                        "Fichier modifié sur le disque · F5 pour recharger",
                        "Arquivo alterado no disco · pressione F5 para recarregar",
                        "File modificato su disco · premi F5 per ricaricare",
                    )
                    .into(),
                );
                self.update_title();
                self.redraw();
            }
            return;
        }
        if !auto && is_dirty && !self.confirm_discard() {
            return;
        }
        let pw = self.active_password.clone();
        let res = {
            let Some(v) = self.viewer.as_mut() else { return };
            visor_core::motor::sync::guard(|| v.reload_from_disk(&path, pw.as_bytes()))
                .unwrap_or_else(|| Err(visor_core::motor::Error::invalid(pick("internal error", "error interno", "interner Fehler", "erreur interne", "erro interno", "errore interno"))))
        };
        match res {
            Ok(()) => {
                self.clear_transient_ui();
                self.annot_sel = None;
                self.hover_annot = None;
                self.disk_stamp = file_stamp(&path);
                self.watch_dirty_notified = false;
                if let Some(v) = self.viewer.as_ref() {
                    self.layers = group_layers(&v.layers());
                }
                let msg = if auto {
                    visor_core::i18n::pick(
                        "Auto-reloaded from disk",
                        "Recargado automáticamente desde disco",
                        "Automatisch neu geladen",
                        "Rechargé automatiquement depuis le disque",
                        "Recarregado automaticamente do disco",
                        "Ricaricato automaticamente dal disco",
                    )
                } else {
                    visor_core::i18n::pick(
                        "Reloaded from disk",
                        "Recargado desde disco",
                        "Von Festplatte neu geladen",
                        "Rechargé depuis le disque",
                        "Recarregado do disco",
                        "Ricaricato dal disco",
                    )
                };
                *self.status.lk() = Some(msg.into());
                self.update_title();
                self.redraw();
            }
            Err(e) => {
                if !auto {
                    *self.status.lk() = Some(failed(pick("reload", "recargar", "Neuladen", "Rechargement", "recarregar", "ricaricare"), e));
                    self.update_title();
                    self.redraw();
                }
                // On auto-reload, keep old `disk_stamp` so we retry once an
                // external LaTeX/Typst compiler finishes writing the file.
            }
        }
    }

    fn check_file_watch(&mut self) -> bool {
        if self.last_watch_check.elapsed() < std::time::Duration::from_millis(650) {
            return false;
        }
        self.last_watch_check = std::time::Instant::now();
        let Some(path) = self.path.as_ref() else { return false };
        if self.viewer.is_none() {
            return false;
        }
        let Some(stamp) = file_stamp(path) else { return false };
        if stamp.1 == 0 {
            return false;
        }
        if self.disk_stamp.is_some_and(|prev| prev != stamp) {
            self.reload_current(true);
            return true;
        }
        false
    }

    fn open_with(&mut self, path: PathBuf, password: &str) {
        if let Some(existing) = self.find_open_tab(&path) {
            self.activate_tab(existing);
            return;
        }
        let proxy = self.proxy.clone();
        let pending = self.wake_pending.clone();
        let notify = Box::new(move || {
            // Varios mosaicos seguidos producen un solo repintado.
            if !pending.swap(true, Ordering::AcqRel) {
                let _ = proxy.send_event(Wake);
            }
        });
        let opened = visor_core::motor::sync::guard(|| Viewer::open_with_password(&path, password.as_bytes(), notify))
            .unwrap_or_else(|| Err(visor_core::motor::Error::invalid(pick("internal error while opening (written to the error log)", "fallo interno al abrirlo (anotado en el registro de errores)", "interner Fehler beim Öffnen (im Fehlerprotokoll vermerkt)", "erreur interne à l'ouverture (notée dans le journal d'erreurs)", "erro interno ao abrir (registrado no log de erros)", "errore interno all'apertura (annotato nel registro errori)"))));
        match opened {
            Ok(mut v) => {
                self.clear_transient_ui();
                self.park_active_tab();
                registro::documento(Some(&path));
                v.set_backup_dir(registro::carpeta().map(|c| c.join("copias")));
                if v.is_signed() {
                    v.set_edit_confirm(Box::new(|| {
                        rfd::MessageDialog::new()
                            .set_title(pick("Signed PDF", "PDF firmado", "Signiertes PDF", "PDF signé", "PDF assinado", "PDF firmato"))
                            .set_description(pick(
                                "This PDF is digitally signed. If you change it (annotate, measure, fill in, organize pages...), the signature may no longer be valid.\n\nDo you want to edit it anyway?",
                                "Este PDF está firmado digitalmente. Si lo cambias (anotar, medir, rellenar, organizar páginas...), la firma puede dejar de ser válida.\n\n¿Quieres editarlo igualmente?",
                                "Dieses PDF ist digital signiert. Wenn Sie es ändern (kommentieren, messen, ausfüllen, Seiten organisieren...), kann die Signatur ungültig werden.\n\nTrotzdem bearbeiten?",
                                "Ce PDF est signé numériquement. Si vous le modifiez (annoter, mesurer, remplir, organiser les pages...), la signature peut ne plus être valide.\n\nVoulez-vous le modifier quand même ?",
                                "Este PDF está assinado digitalmente. Se você alterá-lo (anotar, medir, preencher, organizar páginas...), a assinatura pode deixar de ser válida.\n\nDeseja editá-lo mesmo assim?",
                                "Questo PDF è firmato digitalmente. Se lo modifichi (annotare, misurare, compilare, organizzare le pagine...), la firma potrebbe non essere più valida.\n\nVuoi modificarlo comunque?",
                            ))
                            .set_buttons(rfd::MessageButtons::YesNo)
                            .show()
                            == rfd::MessageDialogResult::Yes
                    }));
                    *self.status.lk() = Some(pick("Note: this PDF is digitally signed; editing it may invalidate the signature", "Ojo: este PDF está firmado digitalmente; editarlo puede invalidar la firma", "Hinweis: Dieses PDF ist digital signiert; Bearbeiten kann die Signatur ungültig machen", "Attention : ce PDF est signé numériquement ; le modifier peut invalider la signature", "Atenção: este PDF está assinado digitalmente; editá-lo pode invalidar a assinatura", "Attenzione: questo PDF è firmato digitalmente; modificarlo può invalidare la firma").into());
                } else {
                    *self.status.lk() = None;
                }
                self.tabs.push(None);
                self.active_tab = self.tabs.len() - 1;
                self.autosaved_edits = 0;
                self.last_autosave = std::time::Instant::now();
                self.path = Some(path.clone());
                self.active_password = password.to_string();
                self.disk_stamp = file_stamp(&path);
                self.watch_dirty_notified = false;
                self.editing = None;
                self.layers = group_layers(&v.layers());
                self.thumbs = Thumbs::new();
                self.outlines = OutlinePanel::default();
                self.hover_link = None;
                self.panel = LayerPanel::new();
                self.mpanel = MeasurePanel::new();
                self.search_open = false;
                self.query.clear();
                self.annot_sel = None;
                self.hover_annot = None;
                // Documents with layers (CAD drawings) open with the layer panel visible.
                self.panel.open = !self.layers.is_empty();
                self.measure_edit = None;
                v.set_page_theme(self.page_theme);
                if self.page_layout != PageLayout::Single {
                    v.set_page_layout(self.page_layout);
                }
                let saved_view = self.session.view_for(&path);
                let z_cur = self.zones();
                v.set_viewport(z_cur.vw, z_cur.vh);
                if let Some((pg, sy, zm)) = saved_view {
                    if zm > 0.0 {
                        v.restore_view(pg, sy, zm);
                    }
                }
                self.viewer = Some(v);
                self.error = None;
                self.locked = None;
                self.save_session_state();
                self.offer_recovery(&path);
            }
            Err(visor_core::motor::Error::Password) => {
                self.error = Some(if password.is_empty() {
                    pick("Protected PDF: type the password and press Enter (Esc cancels)", "PDF protegido: escribe la contraseña y pulsa Intro (Esc cancela)", "Geschütztes PDF: Passwort eingeben und Enter drücken (Esc bricht ab)", "PDF protégé : saisissez le mot de passe et appuyez sur Entrée (Échap annule)", "PDF protegido: digite a senha e pressione Enter (Esc cancela)", "PDF protetto: digita la password e premi Invio (Esc annulla)").into()
                } else {
                    pick("Wrong password: try again (Esc cancels)", "Contraseña incorrecta: vuelve a intentarlo (Esc cancela)", "Falsches Passwort: erneut versuchen (Esc bricht ab)", "Mot de passe incorrect : réessayez (Échap annule)", "Senha incorreta: tente novamente (Esc cancela)", "Password errata: riprova (Esc annulla)").into()
                });
                self.locked = Some(path);
            }
            Err(e) => {
                let what = tr!("open {}", "abrir {}", "Öffnen von {}", "Ouverture de {}", "abrir {}", "aprire {}", path.display());
                self.error = Some(failed(&what, e));
            }
        }
        self.update_title();
        self.redraw();
    }

    fn redraw(&self) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn update_title(&self) {
        let Some(w) = &self.window else { return };
        let t = match (&self.viewer, &self.error) {
            (_, Some(e)) if self.locked.is_some() => {
                format!(
                    "Cota PDF — {e} — {}",
                    "•".repeat(self.password.chars().count())
                )
            }
            (_, Some(e)) => format!("Cota PDF — {e}"),
            (Some(v), None) => {
                use visor_core::i18n::{current, Lang};
                let real = 96.0 / 72.0 * w.scale_factor();
                let page_str = match current() {
                    Lang::En => format!("page {} of {}", v.current_page() + 1, v.page_count()),
                    Lang::Es => format!("página {} de {}", v.current_page() + 1, v.page_count()),
                    Lang::De => format!("Seite {} von {}", v.current_page() + 1, v.page_count()),
                    Lang::Fr => format!("page {} sur {}", v.current_page() + 1, v.page_count()),
                    Lang::Pt => format!("página {} de {}", v.current_page() + 1, v.page_count()),
                    Lang::It => format!("pagina {} di {}", v.current_page() + 1, v.page_count()),
                };
                let mut t = format!(
                    "{}{} — {} — {:.0}%",
                    if v.is_dirty() { "• " } else { "" },
                    v.title(),
                    page_str,
                    v.zoom() / real * 100.0
                );
                if !self.goto.is_empty() {
                    let go = visor_core::i18n::pick("go to page", "ir a la página", "gehe zu Seite", "aller à la page", "ir para página", "vai a pagina");
                    t.push_str(&format!(" — {go}: {}", self.goto));
                }
                if let Some(s) = self.status.lk().as_ref() {
                    t.push_str(&format!(" — {}", visor_core::i18n::platform_keys(s)));
                }
                t
            }
            (None, None) => {
                #[cfg(target_os = "macos")]
                let k = "Cmd+O";
                #[cfg(not(target_os = "macos"))]
                let k = "Ctrl+O";
                match visor_core::i18n::current() {
                    visor_core::i18n::Lang::En => format!("Cota PDF — drop a PDF here or press {k}"),
                    visor_core::i18n::Lang::Es => format!("Cota PDF — arrastra un PDF aquí o pulsa {k}"),
                    visor_core::i18n::Lang::De => format!("Cota PDF — PDF hier ablegen oder {k} drücken"),
                    visor_core::i18n::Lang::Fr => format!("Cota PDF — déposez un PDF ici ou appuyez sur {k}"),
                    visor_core::i18n::Lang::Pt => format!("Cota PDF — arraste um PDF aqui ou pressione {k}"),
                    visor_core::i18n::Lang::It => format!("Cota PDF — trascina un PDF qui o premi {k}"),
                }
            }
        };
        w.set_title(&t);
    }

    fn scale(&self) -> f32 {
        self.window.as_ref().map(|w| w.scale_factor() as f32).unwrap_or(1.0)
    }

    fn tab_bar_height(&self) -> u32 {
        if !self.tabs.is_empty() {
            TabBar::height(self.scale())
        } else {
            0
        }
    }

    fn zones(&self) -> Zones {
        let (w, h) = self
            .window
            .as_ref()
            .map(|w| (w.inner_size().width.max(1), w.inner_size().height.max(1)))
            .unwrap_or((1, 1));
        let scale = self.scale();
        let top = if self.fullscreen {
            0
        } else {
            (self.tab_bar_height() + Toolbar::height(scale)).min(h - 1)
        };
        let left = if self.viewer.is_some() {
            if self.outlines.open {
                self.outlines.width(scale).min(w / 3)
            } else {
                self.thumbs.width(scale).min(w / 3)
            }
        } else {
            0
        };
        let pw = if self.mpanel.open { self.mpanel.width(scale) } else { self.panel.width(scale) }.min(w / 2);
        Zones {
            left,
            top,
            vw: w.saturating_sub(left + pw).max(1),
            vh: (h - top).max(1),
            pw,
        }
    }

    /// Ratón en coordenadas de la zona del documento.
    fn local(&self) -> (f64, f64) {
        let z = self.zones();
        (self.mouse.x - z.left as f64, self.mouse.y - z.top as f64)
    }

    fn in_view(&self) -> bool {
        let z = self.zones();
        let (x, y) = self.local();
        x >= 0.0 && y >= 0.0 && x < z.vw as f64 && y < z.vh as f64
    }

    /// Borde izquierdo del panel de capas.
    fn view_width(&self) -> f64 {
        let z = self.zones();
        (z.left + z.vw) as f64
    }

    /// ¿Está el ratón sobre el panel de capas?
    fn over_panel(&self) -> bool {
        (self.panel.open || self.mpanel.open) && self.mouse.x >= self.view_width() && self.mouse.y >= self.zones().top as f64
    }

    fn over_thumbs(&self) -> bool {
        let z = self.zones();
        self.thumbs.open && !self.outlines.open && self.mouse.x < z.left as f64 && self.mouse.y >= z.top as f64
    }

    fn over_outlines(&self) -> bool {
        let z = self.zones();
        self.outlines.open && self.mouse.x < z.left as f64 && self.mouse.y >= z.top as f64
    }

    fn save_session_state(&mut self) {
        if let (Some(v), Some(p)) = (self.viewer.as_ref(), self.path.as_ref()) {
            self.session.record(p, v.current_page(), v.scroll_v().0, v.zoom());
        }
        let mut open_paths = Vec::new();
        for (i, slot) in self.tabs.iter().enumerate() {
            if i == self.active_tab {
                if let Some(p) = &self.path {
                    open_paths.push(p.clone());
                }
            } else if let Some(tab) = slot {
                self.session.record(
                    &tab.path,
                    tab.viewer.current_page(),
                    tab.viewer.scroll_v().0,
                    tab.viewer.zoom(),
                );
                open_paths.push(tab.path.clone());
            }
        }
        self.session.open_tabs = open_paths;
        self.session.active_tab = self.active_tab;
        self.track_window_geom();
        self.session.save();
    }

    /// Notes the window's size and place for the next launch. While it is
    /// maximized, minimized or full screen only the "maximized" flag changes,
    /// so the normal size it goes back to is kept.
    fn track_window_geom(&mut self) {
        let Some(w) = self.window.as_ref() else { return };
        let maximized = w.is_maximized();
        if maximized || w.is_minimized() == Some(true) || w.fullscreen().is_some() {
            if let Some(g) = self.session.window.as_mut() {
                g.maximized = maximized;
            } else if maximized {
                // Opened maximized with no saved size yet: a sensible normal size.
                let s = w.inner_size();
                let (gw, gh) = ((s.width * 3 / 4).max(800), (s.height * 3 / 4).max(600));
                self.session.window = Some(session::WindowGeom { pos: None, w: gw, h: gh, maximized: true });
            }
            return;
        }
        let size = w.inner_size();
        if size.width < 200 || size.height < 150 {
            return;
        }
        // While maximizing, the new size arrives a moment before the window
        // says it is maximized: a window that fills the screen is not kept as
        // the normal size (the previous one stays).
        if let Some(m) = w.current_monitor() {
            let (mw, mh) = (m.size().width as f32, m.size().height as f32);
            let (fw, fh) = (size.width as f32 / mw.max(1.0), size.height as f32 / mh.max(1.0));
            if fw >= 0.85 && fh >= 0.85 && (fw >= 0.96 || fh >= 0.96) {
                return;
            }
        }
        // Wayland does not give the position: only the size is kept there
        // (the compositor decides where windows go).
        let pos = w.outer_position().ok().map(|p| (p.x, p.y));
        self.session.window = Some(session::WindowGeom { pos, w: size.width, h: size.height, maximized: false });
    }

    fn toggle_outlines(&mut self) {
        if self.viewer.is_none() {
            return;
        }
        if self.outlines.open {
            self.outlines.open = false;
        } else {
            self.thumbs.open = false;
            self.outlines.open = true;
        }
        self.redraw();
    }

    fn cycle_page_layout(&mut self) {
        let next = self.page_layout.next();
        self.page_layout = next;
        visor_core::i18n::save_setting("page_layout", next.code());
        if let Some(v) = &mut self.viewer {
            v.set_page_layout(next);
        }
        for tab in self.tabs.iter_mut().flatten() {
            tab.viewer.set_page_layout(next);
        }
        let label = match next {
            PageLayout::Single => visor_core::i18n::pick("Layout: Single page", "Vista: Página única", "Layout: Einzelseite", "Affichage : Page unique", "Layout: Página única", "Layout: Pagina singola"),
            PageLayout::Facing => visor_core::i18n::pick("Layout: 2-page spread", "Vista: Doble página", "Layout: Doppelseite", "Affichage : Double page", "Layout: Página dupla", "Layout: Doppia pagina"),
            PageLayout::Book => visor_core::i18n::pick("Layout: Book view (cover + spreads)", "Vista: Libro (portada + dobles)", "Layout: Buchansicht", "Affichage : Livre (couverture + doubles)", "Layout: Livro (capa + duplas)", "Layout: Libro (copertina + doppie)"),
        };
        *self.status.lk() = Some(label.into());
        self.update_title();
        self.redraw();
    }

    fn cycle_page_theme(&mut self) {
        let next = self.page_theme.next();
        self.page_theme = next;
        visor_core::i18n::save_setting("page_theme", next.code());
        if let Some(v) = &mut self.viewer {
            v.set_page_theme(next);
        }
        for tab in self.tabs.iter_mut().flatten() {
            tab.viewer.set_page_theme(next);
        }
        let label = match next {
            PageTheme::Normal => visor_core::i18n::pick("Reading theme: Normal", "Modo lectura: Normal", "Lesemodus: Normal", "Mode lecture : Normal", "Modo leitura: Normal", "Modalità lettura: Normale"),
            PageTheme::Sepia => visor_core::i18n::pick("Reading theme: Sepia", "Modo lectura: Sepia", "Lesemodus: Sepia", "Mode lecture : Sépia", "Modo leitura: Sépia", "Modalità lettura: Seppia"),
            PageTheme::Dark => visor_core::i18n::pick("Reading theme: Dark", "Modo lectura: Oscuro", "Lesemodus: Dunkel", "Mode lecture : Sombre", "Modo leitura: Escuro", "Modalità lettura: Scuro"),
        };
        *self.status.lk() = Some(label.into());
        self.update_title();
        self.redraw();
    }

    fn toggle_fullscreen(&mut self) {
        self.fullscreen = !self.fullscreen;
        if let Some(win) = &self.window {
            win.set_fullscreen(if self.fullscreen {
                Some(Fullscreen::Borderless(None))
            } else {
                None
            });
        }
        self.redraw();
    }

    fn print_current(&mut self) {
        let Some(v) = self.viewer.as_ref() else { return };
        let title = v.title().to_string();
        let res = print::print_document(v, self.path.as_deref(), &title);
        let msg = match res {
            Ok(Some(count)) => match visor_core::i18n::current() {
                visor_core::i18n::Lang::En => format!("Sent {count} page(s) to printer"),
                visor_core::i18n::Lang::Es => format!("Enviadas {count} página(s) a la impresora"),
                visor_core::i18n::Lang::De => format!("{count} Seite(n) an Drucker gesendet"),
                visor_core::i18n::Lang::Fr => format!("{count} page(s) envoyée(s) à l'imprimante"),
                visor_core::i18n::Lang::Pt => format!("{count} página(s) enviada(s) à impressora"),
                visor_core::i18n::Lang::It => format!("{count} pagina/e inviata/e alla stampante"),
            },
            Ok(None) => return,
            Err(e) => failed(pick("print", "imprimir", "Drucken", "Impression", "imprimir", "stampare"), e),
        };
        *self.status.lk() = Some(msg);
        self.update_title();
        self.redraw();
    }

    fn follow_nav_target(&mut self, target: NavTarget) {
        match target {
            NavTarget::Page { page, y_pt } => {
                if let Some(v) = &mut self.viewer {
                    v.jump_to_dest(page, y_pt);
                }
            }
            NavTarget::Uri(uri) => {
                if let Err(e) = print::open_external_uri(&uri) {
                    *self.status.lk() = Some(e);
                }
            }
        }
        self.update_title();
        self.redraw();
    }

    fn open_pad(&mut self) {
        let Some(win) = &self.window else { return };
        let s = win.inner_size();
        self.pad = Some(SignPad::new(s.width as i32, s.height as i32, self.scale()));
        self.place = None;
    }

    /// Activa una herramienta de colocar o dibujar (o la desactiva si ya lo estaba).
    fn toggle_place(&mut self, p: Place, msg: &str) {
        self.annot_sel = None;
        self.area_pts = None;
        if matches!(p, Place::Measure | Place::Path(_) | Place::Calibrate) {
            if let Some(v) = self.viewer.as_ref() {
                let c = v.current_page();
                for pg in [c, c + 1, c.saturating_sub(1)] {
                    if pg < v.page_count() {
                        v.want_measure(pg);
                    }
                }
            }
        }
        if self.place == Some(p) {
            self.place = None;
            *self.status.lk() = None;
        } else {
            self.place = Some(p);
            *self.status.lk() = Some(msg.into());
        }
    }

    /// Herramienta de medir activa.
    fn measuring(&self) -> bool {
        matches!(self.place, Some(Place::Measure | Place::Path(_) | Place::Count | Place::Calibrate))
    }

    /// Localized items for the Measure dropdown menu.
    fn measure_menu_items(&self) -> (Vec<String>, Option<usize>) {
        use visor_core::i18n::{current, pick, Lang};
        let group = self.viewer.as_ref().map(|v| v.measure_group().to_string()).unwrap_or_default();
        let group_item = if group.is_empty() {
            pick(
                "Measurement group: none…",
                "Grupo de las medidas: ninguno…",
                "Messgruppe: keine…",
                "Groupe de mesures : aucun…",
                "Grupo de medidas: nenhum…",
                "Gruppo di misure: nessuno…",
            ).to_string()
        } else {
            let pfx = pick("Measurement group", "Grupo de las medidas", "Messgruppe", "Groupe de mesures", "Grupo de medidas", "Gruppo di misure");
            format!("{pfx}: {group}…")
        };
        let list_item = if self.mpanel.open {
            pick(
                "Hide measure list",
                "Ocultar la lista de medidas",
                "Messliste ausblenden",
                "Masquer la liste des mesures",
                "Ocultar lista de medidas",
                "Nascondi elenco misure",
            ).to_string()
        } else {
            pick(
                "Measure list & totals (M)",
                "Lista de medidas y totales (M)",
                "Messliste & Summen (M)",
                "Liste des mesures et totaux (M)",
                "Lista de medidas e totais (M)",
                "Elenco misure e totali (M)",
            ).to_string()
        };
        let mut items = vec![
            pick("Distance  (drag between two points)", "Distancia  (arrastra entre dos puntos)", "Strecke  (zwischen zwei Punkten ziehen)", "Distance  (glisser entre deux points)", "Distância  (arraste entre dois pontos)", "Distanza  (trascina tra due punti)").to_string(),
            pick("Polyline length  (click each point)", "Longitud con tramos  (clic en cada punto)", "Linienzug  (jeden Punkt anklicken)", "Longueur polyligne  (cliquer chaque point)", "Comprimento com trechos  (clique cada ponto)", "Lunghezza polilinea  (clic su ogni punto)").to_string(),
            pick("Area  (click each corner)", "Área  (clic en cada esquina)", "Fläche  (jede Ecke anklicken)", "Aire  (cliquer chaque coin)", "Área  (clique cada canto)", "Area  (clic su ogni angolo)").to_string(),
            pick("Perimeter  (click each corner)", "Perímetro  (clic en cada esquina)", "Umfang  (jede Ecke anklicken)", "Périmètre  (cliquer chaque coin)", "Perímetro  (clique cada canto)", "Perimetro  (clic su ogni angolo)").to_string(),
            pick("Count items  (click each item)", "Contar elementos  (clic en cada uno)", "Elemente zählen  (jedes anklicken)", "Compter les éléments  (cliquer chacun)", "Contar elementos  (clique cada um)", "Conta elementi  (clic su ciascuno)").to_string(),
            pick("Calibrate sheet scale", "Calibrar la escala de la hoja", "Blattmaßstab kalibrieren", "Calibrer l'échelle de la feuille", "Calibrar escala da folha", "Calibra scala del foglio").to_string(),
            group_item,
            list_item,
        ];
        if let (Some(v), Some((page, at))) = (self.viewer.as_ref(), self.scale_at) {
            let s = v.measure_scale(page, at);
            if page < v.page_count() && s.trust() == Trust::Detected {
                let confirm = match current() {
                    Lang::En => format!("Scale {} is correct (confirm)", ratio_text(&s.ratio)),
                    Lang::Es => format!("La escala {} es correcta (confirmarla)", ratio_text(&s.ratio)),
                    Lang::De => format!("Maßstab {} ist korrekt (bestätigen)", ratio_text(&s.ratio)),
                    Lang::Fr => format!("L'échelle {} est correcte (confirmer)", ratio_text(&s.ratio)),
                    Lang::Pt => format!("A escala {} está correta (confirmar)", ratio_text(&s.ratio)),
                    Lang::It => format!("La scala {} è corretta (conferma)", ratio_text(&s.ratio)),
                };
                items.push(confirm);
            }
        }
        let sel = match self.place {
            Some(Place::Measure) => Some(0),
            Some(Place::Path(MKind::Polyline)) => Some(1),
            Some(Place::Path(MKind::Area)) => Some(2),
            Some(Place::Path(MKind::Perimeter)) => Some(3),
            Some(Place::Count) => Some(4),
            Some(Place::Calibrate) => Some(5),
            _ => None,
        };
        (items, sel)
    }

    /// Opens or closes the Settings & Language dropdown under the gear icon.
    fn open_settings_menu(&mut self) {
        if self.settings_menu.take().is_some() {
            return;
        }
        self.measure_menu = None;
        let Some(w) = &self.window else { return };
        let sz = w.inner_size();
        let scale = self.scale();
        let Some(r) = self.toolbar.as_ref().and_then(|tb| tb.rect_of(Tool::Settings)) else { return };
        let anchor = (r.0 as f64, r.1 as f64, r.2 as f64, r.3 as f64);
        let cur = visor_core::i18n::current();
        let lang_lbl = visor_core::i18n::pick("Language", "Idioma", "Sprache", "Langue", "Idioma", "Lingua");
        let items: Vec<String> = visor_core::i18n::Lang::ALL
            .iter()
            .map(|l| format!("{lang_lbl}: {}", l.native_name()))
            .collect();
        let sel = visor_core::i18n::Lang::ALL.iter().position(|&l| l == cur);
        if let Some(text) = self.ui_text.as_ref() {
            self.settings_menu = Some(Menu::layout(text, items, anchor, (sz.width as i32, sz.height as i32), sel, scale));
        }
    }

    /// Applies a selection from the Settings & Language dropdown menu.
    fn settings_menu_pick(&mut self, i: usize) {
        if let Some(&lang) = visor_core::i18n::Lang::ALL.get(i) {
            visor_core::i18n::set(lang);
            *self.status.lk() = None;
            self.update_title();
        }
    }

    /// Abre (o cierra) el desplegable «Medir ▾» bajo su botón.
    fn open_measure_menu(&mut self) {
        if self.measure_menu.take().is_some() {
            return;
        }
        let z = self.zones();
        let scale = self.scale();
        let Some(r) = self.toolbar.as_ref().and_then(|tb| tb.rect_of(Tool::Measure)) else { return };
        let (l, t) = (z.left as f64, z.top as f64);
        let anchor = (r.0 as f64 - l, r.1 as f64 - t, r.2 as f64 - l, r.3 as f64 - t);
        let (items, sel) = self.measure_menu_items();
        if let Some(text) = self.ui_text.as_ref() {
            self.measure_menu = Some(Menu::layout(text, items, anchor, (z.vw as i32, z.vh as i32), sel, scale));
        }
    }

    /// Elige una opción del desplegable «Medir ▾».
    fn measure_menu_pick(&mut self, i: usize) {
        let hint = self.scale_hint();
        match i {
            0 => self.toggle_place(Place::Measure, &tr!("Drag between two points to measure · {hint} · Esc to finish", "Arrastra entre dos puntos para medir · {hint} · Esc para terminar", "Zwischen zwei Punkten ziehen zum Messen · {hint} · Esc zum Beenden", "Glissez entre deux points pour mesurer · {hint} · Échap pour terminer", "Arraste entre dois pontos para medir · {hint} · Esc para concluir", "Trascina tra due punti per misurare · {hint} · Esc per terminare")),
            1 => self.toggle_place(
                Place::Path(MKind::Polyline),
                &tr!("Click each point; Enter or click the last one again to finish · {hint}", "Clic en cada punto; Intro o clic otra vez en el último para terminar · {hint}", "Jeden Punkt anklicken; Enter oder letzten Punkt erneut klicken zum Beenden · {hint}", "Cliquez sur chaque point ; Entrée ou recliquez sur le dernier pour terminer · {hint}", "Clique em cada ponto; Enter ou clique de novo no último para concluir · {hint}", "Clic su ogni punto; Invio o clic di nuovo sull'ultimo per terminare · {hint}"),
            ),
            2 => self.toggle_place(
                Place::Path(MKind::Area),
                &tr!("Click each corner; Enter or click the first one to close · {hint}", "Clic en cada esquina; Intro o clic en la primera para cerrar · {hint}", "Jede Ecke anklicken; Enter oder erste Ecke klicken zum Schließen · {hint}", "Cliquez sur chaque coin ; Entrée ou cliquez sur le premier pour fermer · {hint}", "Clique em cada canto; Enter ou clique no primeiro para fechar · {hint}", "Clic su ogni angolo; Invio o clic sul primo per chiudere · {hint}"),
            ),
            3 => self.toggle_place(
                Place::Path(MKind::Perimeter),
                &tr!("Click each corner; Enter or click the first one to close · {hint}", "Clic en cada esquina; Intro o clic en la primera para cerrar · {hint}", "Jede Ecke anklicken; Enter oder erste Ecke klicken zum Schließen · {hint}", "Cliquez sur chaque coin ; Entrée ou cliquez sur le premier pour fermer · {hint}", "Clique em cada canto; Enter ou clique no primeiro para fechar · {hint}", "Clic su ogni angolo; Invio o clic sul primo per chiudere · {hint}"),
            ),
            4 => {
                let group = self.viewer.as_ref().map(|v| v.measure_group().to_string()).unwrap_or_default();
                let msg = if group.is_empty() {
                    pick("Click each item to count it · Tip: set a group (“Doors”, “Outlets”...) to count each thing separately", "Clic en cada elemento para contarlo · Consejo: pon un grupo («Puertas», «Enchufes»...) para contar cada cosa aparte", "Jedes Element anklicken zum Zählen · Tipp: eine Gruppe („Türen“, „Steckdosen“...) setzen, um jedes getrennt zu zählen", "Cliquez sur chaque élément pour le compter · Astuce : définissez un groupe (« Portes », « Prises »...) pour compter chaque chose à part", "Clique em cada item para contá-lo · Dica: defina um grupo («Portas», «Tomadas»...) para contar cada coisa separadamente", "Clic su ogni elemento per contarlo · Suggerimento: imposta un gruppo («Porte», «Prese»...) per contare ogni cosa a parte").to_string()
                } else {
                    tr!("Counting “{group}”: click each one · {} · {}", "Contando «{group}»: clic en cada uno · {} · {}", "Zähle „{group}“: jedes anklicken · {} · {}", "Comptage « {group} » : cliquez sur chacun · {} · {}", "Contando «{group}»: clique em cada um · {} · {}", "Conteggio «{group}»: clic su ognuno · {} · {}", undo_hint(), esc_hint())
                };
                self.toggle_place(Place::Count, &msg)
            }
            5 => self.toggle_place(
                Place::Calibrate,
                pick("Draw a line over a known length (a dimension, a door...) and type how long it is", "Traza una línea sobre una medida conocida (una cota, una puerta...) y escribe cuánto mide", "Linie über eine bekannte Länge ziehen (Bemaßung, Tür...) und ihre Länge eingeben", "Tracez une ligne sur une longueur connue (une cote, une porte...) et saisissez sa mesure", "Trace uma linha sobre uma medida conhecida (uma cota, uma porta...) e digite quanto mede", "Traccia una linea su una misura nota (una quota, una porta...) e scrivi quanto misura"),
            ),
            6 => {
                let group = self.viewer.as_ref().map(|v| v.measure_group().to_string()).unwrap_or_default();
                let mut te = TextEdit::new(group);
                te.select_all();
                self.group_input = Some((MInput::Group, te));
                self.search_open = false;
            }
            7 => self.toggle_measures(),
            8 => {
                if let Some((page, at)) = self.scale_at {
                    self.confirm_scale_here(page, at);
                }
            }
            _ => {}
        }
    }

    /// «Es correcta»: la escala detectada en ese punto pasa a verificada.
    fn confirm_scale_here(&mut self, page: usize, at: Pt) {
        let Some(v) = self.viewer.as_mut() else { return };
        let zones = v.has_zones(page);
        let msg = match v.confirm_scale(page, at) {
            Ok(s) => {
                let r = ratio_text(&s.ratio);
                let u = undo_hint();
                if zones {
                    tr!("Scale {r} confirmed for this drawing on the sheet. Saved in the PDF · {u}", "Escala {r} confirmada para este dibujo de la hoja. Se guarda en el PDF · {u}", "Maßstab {r} für diese Zeichnung des Blatts bestätigt. Wird im PDF gespeichert · {u}", "Échelle {r} confirmée pour ce dessin de la feuille. Enregistrée dans le PDF · {u}", "Escala {r} confirmada para este desenho da folha. Salva no PDF · {u}", "Scala {r} confermata per questo disegno del foglio. Salvata nel PDF · {u}")
                } else {
                    tr!("Scale {r} confirmed for the whole sheet. Saved in the PDF · {u}", "Escala {r} confirmada para toda la hoja. Se guarda en el PDF · {u}", "Maßstab {r} für das ganze Blatt bestätigt. Wird im PDF gespeichert · {u}", "Échelle {r} confirmée pour toute la feuille. Enregistrée dans le PDF · {u}", "Escala {r} confirmada para toda a folha. Salva no PDF · {u}", "Scala {r} confermata per tutto il foglio. Salvata nel PDF · {u}")
                }
            }
            Err(e) => failed(pick("confirm", "confirmar", "Bestätigen", "Confirmation", "confirmar", "confermare"), e),
        };
        *self.status.lk() = Some(msg);
    }

    /// Nombre del modo de medir activo (para la etiqueta de arriba).
    fn measure_mode(&self) -> &'static str {
        match self.place {
            Some(Place::Measure) => kind_label(MKind::Distance),
            Some(Place::Path(k)) => kind_label(k),
            Some(Place::Count) => pick("Count", "Contar", "Zählen", "Compter", "Contar", "Contare"),
            Some(Place::Calibrate) => pick("Calibrate", "Calibrar", "Kalibrieren", "Calibrer", "Calibrar", "Calibrare"),
            _ => pick("Measure", "Medir", "Messen", "Mesurer", "Medir", "Misurare"),
        }
    }

    /// Cuenta un elemento en (lx, ly).
    fn add_count(&mut self, lx: f64, ly: f64) {
        let px = self.scale() as f64;
        let Some(v) = self.viewer.as_mut() else { return };
        let Some((page, p)) = v.page_point(lx, ly) else { return };
        let msg = match v.add_measure(page, MKind::Count, &[p], px / v.zoom()) {
            Ok(l) => format!("{l} · {} · {}", undo_hint(), esc_hint()),
            Err(e) => failed(pick("count", "contar", "Zählen", "Comptage", "contar", "contare"), e),
        };
        *self.status.lk() = Some(msg);
    }

    /// Busca a qué engancharse bajo el ratón (si se está midiendo; Alt lo evita).
    fn update_snap(&mut self) -> bool {
        let before = self.snap.map(|(p, s)| (p, s.pt, s.kind));
        self.snap = None;
        if self.measuring() && self.place != Some(Place::Count) && !self.mods.alt_key() && !self.mods.shift_key() {
            let (lx, ly) = self.local();
            let r = 10.0 * self.scale() as f64;
            if let Some(v) = self.viewer.as_ref() {
                if let Some((page, p)) = v.page_point(lx, ly) {
                    self.snap = v.snap(page, p, (r / v.zoom()) as f32).map(|s| (page, s));
                }
            }
        }
        before != self.snap.map(|(p, s)| (p, s.pt, s.kind))
    }

    /// Punto donde cae la medida para el ratón en (lx, ly): el enganchado si
    /// lo hay; con Mayús, en línea recta (0°, 45°, 90°...) desde el anterior.
    fn measure_point(&self, lx: f64, ly: f64) -> (f64, f64) {
        let Some(v) = self.viewer.as_ref() else { return (lx, ly) };
        if self.mods.shift_key() {
            let anchor = match (&self.drawing, &self.area_pts) {
                (Some((_, pts)), _) if !pts.is_empty() => Some(pts[0]),
                (_, Some((page, pts))) => pts.last().and_then(|p| v.page_to_screen(*page, *p)),
                _ => None,
            };
            if let Some((ax, ay)) = anchor {
                let (dx, dy) = (lx - ax, ly - ay);
                let len = dx.hypot(dy);
                let step = std::f64::consts::FRAC_PI_4;
                let ang = (dy.atan2(dx) / step).round() * step;
                return (ax + len * ang.cos(), ay + len * ang.sin());
            }
        }
        if let Some((page, s)) = self.snap {
            if let Some(p) = v.page_to_screen(page, s.pt) {
                return p;
            }
        }
        (lx, ly)
    }

    /// Escala con la que se medirá en el centro de la vista.
    fn scale_hint(&self) -> String {
        let Some(v) = self.viewer.as_ref() else { return String::new() };
        let z = self.zones();
        let (page, p) = v
            .page_point(z.vw as f64 / 2.0, z.vh as f64 / 2.0)
            .unwrap_or((v.current_page(), Pt::new(0.0, 0.0)));
        describe_scale(&v.measure_scale(page, p))
    }

    /// Termina la medida de varios puntos (tramos, área o perímetro) y la añade.
    fn finish_area(&mut self) {
        let kind = match self.place {
            Some(Place::Path(k)) => k,
            _ => MKind::Area,
        };
        let Some((page, pts)) = self.area_pts.take() else { return };
        if pts.len() < kind.min_points() {
            let m = if kind == MKind::Polyline {
                pick("At least two points are needed", "Hacen falta al menos dos puntos", "Mindestens zwei Punkte nötig", "Il faut au moins deux points", "São necessários pelo menos dois pontos", "Servono almeno due punti")
            } else {
                pick("At least three corners are needed", "Hacen falta al menos tres esquinas", "Mindestens drei Ecken nötig", "Il faut au moins trois coins", "São necessários pelo menos três cantos", "Servono almeno tre angoli")
            };
            *self.status.lk() = Some(m.into());
            self.area_pts = Some((page, pts));
            return;
        }
        let px = self.scale() as f64;
        let Some(v) = self.viewer.as_mut() else { return };
        if v.page_measure(page).is_none() {
            v.want_measure(page);
            self.area_pts = Some((page, pts));
            *self.status.lk() =
                Some(pick("One moment: still reading this sheet's scale. Press Enter in a second", "Un momento: aún estoy leyendo la escala de esta hoja. Pulsa Intro en un segundo", "Einen Moment: Der Maßstab dieses Blatts wird noch gelesen. In einer Sekunde Enter drücken", "Un instant : lecture de l'échelle de cette feuille en cours. Appuyez sur Entrée dans une seconde", "Um momento: ainda lendo a escala desta folha. Pressione Enter em um segundo", "Un attimo: sto ancora leggendo la scala di questo foglio. Premi Invio tra un secondo").into());
            return;
        }
        let paper = v.measure_scale(page, pts[0]).trust() == Trust::None;
        let msg = match v.add_measure(page, kind, &pts, px / v.zoom()) {
            Ok(l) if paper => paper_msg(kind_label(kind), &l),
            Ok(l) => format!("{}: {l} · {} · {}", kind_label(kind), undo_hint(), esc_hint()),
            Err(e) => failed(pick("measure", "medir", "Messen", "Mesure", "medir", "misurare"), e),
        };
        *self.status.lk() = Some(msg);
    }

    /// Guarda el texto que se está escribiendo (texto libre, nota o comentario).
    fn commit_text_input(&mut self) {
        let Some((page, at, _, text)) = self.text_input.take() else { return };
        let text = text.text().to_string();
        let target = std::mem::replace(&mut self.text_target, TextTarget::Free);
        if text.trim().is_empty() && !matches!(target, TextTarget::Comment(_)) {
            return;
        }
        if let Some(v) = self.viewer.as_mut() {
            if let TextTarget::Calibrate(len) = target {
                let msg = match visor_core::motor::measure::parse_calibration(&text) {
                    Some(c) => match v.calibrate(page, at, len, c) {
                        Ok(s) => {
                            self.place = Some(Place::Measure);
                            tr!(
                                "Sheet scale calibrated: {}. Saved in the PDF · You can measure now (drag)",
                                "Escala de esta hoja calibrada: {}. Se guarda en el PDF · Ya puedes medir (arrastra)",
                                "Maßstab des Blatts kalibriert: {}. Wird im PDF gespeichert · Jetzt messen (ziehen)",
                                "Échelle de la feuille calibrée : {}. Enregistrée dans le PDF · Vous pouvez mesurer (glisser)",
                                "Escala da folha calibrada: {}. Salva no PDF · Já pode medir (arraste)",
                                "Scala del foglio calibrata: {}. Salvata nel PDF · Ora puoi misurare (trascina)",
                                ratio_text(&s.ratio)
                            )
                        }
                        Err(e) => failed(pick("calibrate", "calibrar", "Kalibrieren", "Calibrage", "calibrar", "calibrare"), e),
                    },
                    None => tr!("Can't read “{}”: type e.g. 3.5 m, 350 cm or 1:50", "No entiendo «{}»: escribe por ejemplo 3,5 m, 350 cm o 1:50", "„{}“ nicht verstanden: z. B. 3,5 m, 350 cm oder 1:50 eingeben", "« {} » non compris : saisissez par ex. 3,5 m, 350 cm ou 1:50", "Não entendi «{}»: digite por exemplo 3,5 m, 350 cm ou 1:50", "Non capisco «{}»: scrivi ad esempio 3,5 m, 350 cm o 1:50", text.trim()),
                };
                *self.status.lk() = Some(msg);
                return;
            }
            let r = match target {
                TextTarget::Free => v.add_text(page, at, &text, 12.0).map(|_| pick("Text added", "Texto añadido", "Text hinzugefügt", "Texte ajouté", "Texto adicionado", "Testo aggiunto")),
                TextTarget::Note => v.add_note(page, at, &text).map(|_| pick("Note added", "Nota añadida", "Notiz hinzugefügt", "Note ajoutée", "Nota adicionada", "Nota aggiunta")),
                TextTarget::Comment(id) => {
                    let is_free = self.annot_sel.as_ref().is_some_and(|(_, a)| a.id == id && a.subtype == "FreeText");
                    if is_free && text.trim().is_empty() {
                        self.annot_sel = None;
                        v.delete_annot(page, id).map(|_| {
                            visor_core::i18n::pick("Deleted", "Borrado", "Gelöscht", "Supprimé", "Excluído", "Eliminato")
                        })
                    } else {
                        let res = v.set_annot_contents(page, id, &text);
                        if res.is_ok() {
                            // Refresh selected annotation cache so bounds and text stay in sync.
                            if let Some(updated) = v.annotations(page).iter().find(|a| a.id == id).cloned() {
                                self.annot_sel = Some((page, updated));
                            }
                        }
                        res.map(|_| {
                            visor_core::i18n::pick("Saved", "Guardado", "Gespeichert", "Enregistré", "Salvo", "Salvato")
                        })
                    }
                }
                TextTarget::Calibrate(_) => return,
            };
            let msg = match r {
                Ok(m) => format!("{m}. {}, {}", undo_hint(), save_hint()),
                Err(e) => failed(pick("save", "guardar", "Speichern", "Enregistrement", "salvar", "salvare"), e),
            };
            *self.status.lk() = Some(msg);
        }
    }

    /// Termina un trazo o una forma dibujados con el ratón.
    fn finish_drawing(&mut self, page: usize, pts: Vec<(f64, f64)>) {
        let Some(place) = self.place else { return };
        let px = self.scale() as f64;
        let Some(v) = self.viewer.as_mut() else { return };
        if matches!(place, Place::Measure | Place::Calibrate) {
            let (Some(&a), Some(&b)) = (pts.first(), pts.last()) else { return };
            if (a.0 - b.0).hypot(a.1 - b.1) < 4.0 {
                *self.status.lk() = Some(pick("Drag between the two points (Esc to finish)", "Arrastra entre los dos puntos (Esc para terminar)", "Zwischen den zwei Punkten ziehen (Esc zum Beenden)", "Glissez entre les deux points (Échap pour terminer)", "Arraste entre os dois pontos (Esc para concluir)", "Trascina tra i due punti (Esc per terminare)").into());
                return;
            }
            let (Some(pa), Some(pb)) = (v.page_point_on(page, a.0, a.1), v.page_point_on(page, b.0, b.1)) else {
                return;
            };
            if place == Place::Calibrate {
                let len = ((pb.x - pa.x) as f64).hypot((pb.y - pa.y) as f64);
                self.text_input = Some((page, pb, (b.0, b.1 + 10.0 * px), TextEdit::default()));
                self.text_target = TextTarget::Calibrate(len);
                return;
            }
            if v.page_measure(page).is_none() {
                v.want_measure(page);
                *self.status.lk() =
                    Some(pick("One moment: still reading this sheet's scale. Measure again in a second", "Un momento: aún estoy leyendo la escala de esta hoja. Vuelve a medir en un segundo", "Einen Moment: Der Maßstab dieses Blatts wird noch gelesen. In einer Sekunde erneut messen", "Un instant : lecture de l'échelle de cette feuille en cours. Mesurez à nouveau dans une seconde", "Um momento: ainda lendo a escala desta folha. Meça de novo em um segundo", "Un attimo: sto ancora leggendo la scala di questo foglio. Misura di nuovo tra un secondo").into());
                return;
            }
            let paper = v.measure_scale(page, pa).trust() == Trust::None;
            let msg = match v.add_distance(page, pa, pb, px / v.zoom()) {
                Ok(l) if paper => paper_msg(pick("Measurement", "Medida", "Messung", "Mesure", "Medida", "Misura"), &l),
                Ok(l) => format!("{}: {l} · {} · {}", pick("Measurement", "Medida", "Messung", "Mesure", "Medida", "Misura"), undo_hint(), esc_hint()),
                Err(e) => failed(pick("measure", "medir", "Messen", "Mesure", "medir", "misurare"), e),
            };
            *self.status.lk() = Some(msg);
            return;
        }
        let pp: Vec<Pt> = pts.iter().filter_map(|&(x, y)| v.page_point_on(page, x, y)).collect();
        let draw_rgb = self.annot_style.draw_stroke_rgb();
        let draw_w = self.annot_style.draw_width_pt;
        let cover_rgb = self.annot_style.cover_rgb().1;
        let r = match place {
            Place::Cover if pts.len() >= 2 => {
                let (a, b) = (pts[0], pts[pts.len() - 1]);
                if (a.0 - b.0).abs() < 3.0 || (a.1 - b.1).abs() < 3.0 {
                    *self.status.lk() = Some(pick("Drag to draw the rectangle (Esc to finish)", "Arrastra para dibujar el rectángulo (Esc para terminar)", "Ziehen, um das Rechteck zu zeichnen (Esc zum Beenden)", "Glissez pour dessiner le rectangle (Échap pour terminer)", "Arraste para desenhar o retângulo (Esc para concluir)", "Trascina per disegnare il rettangolo (Esc per terminare)").into());
                    return;
                }
                v.add_cover_color(page, pp[0], pp[pp.len() - 1], cover_rgb)
            }
            Place::Pen if pp.len() >= 2 => v.add_drawing_styled(page, &pp, draw_rgb, draw_w),
            Place::Shape(kind) if pts.len() >= 2 => {
                let (a, b) = (pts[0], pts[pts.len() - 1]);
                if (a.0 - b.0).hypot(a.1 - b.1) < 4.0 {
                    *self.status.lk() = Some(pick("Drag to draw the shape (Esc to finish)", "Arrastra para dibujar la forma (Esc para terminar)", "Ziehen, um die Form zu zeichnen (Esc zum Beenden)", "Glissez pour dessiner la forme (Échap pour terminer)", "Arraste para desenhar a forma (Esc para concluir)", "Trascina per disegnare la forma (Esc per terminare)").into());
                    return;
                }
                v.add_shape_styled(page, kind, pp[0], pp[pp.len() - 1], draw_rgb, draw_w)
            }
            _ => return,
        };
        let msg = match r {
            Ok(()) => format!("{} · {}", undo_hint(), esc_hint()),
            Err(e) => failed(pick("draw", "dibujar", "Zeichnen", "Dessin", "desenhar", "disegnare"), e),
        };
        *self.status.lk() = Some(msg);
    }

    /// Suelta la anotación arrastrada en su nuevo sitio.
    fn finish_annot_drag(&mut self, start: (f64, f64), end: (f64, f64)) {
        if (end.0 - start.0).hypot(end.1 - start.1) < 3.0 {
            return;
        }
        let (Some((page, a)), Some(v)) = (self.annot_sel.clone(), self.viewer.as_mut()) else { return };
        let (Some(p0), Some(p1)) = (v.page_point_on(page, start.0, start.1), v.page_point_on(page, end.0, end.1)) else {
            return;
        };
        if let Err(e) = v.move_annot(page, a.id, (p1.x - p0.x) as f64, (p1.y - p0.y) as f64) {
            *self.status.lk() = Some(failed(pick("move", "mover", "Verschieben", "Déplacement", "mover", "spostare"), e));
        }
    }

    /// Tirador de la anotación seleccionada bajo el punto (si se puede redimensionar).
    fn handle_under(&self, x: f64, y: f64) -> Option<usize> {
        let (page, a) = self.annot_sel.as_ref()?;
        if !a.resizable() {
            return None;
        }
        let b = self.viewer.as_ref()?.page_rect_box(*page, a.rect)?;
        handle_at(b, self.scale(), x, y)
    }

    /// Suelta un tirador: la anotación toma el nuevo tamaño.
    fn finish_annot_resize(&mut self, h: usize, start: (f64, f64), end: (f64, f64)) {
        if (end.0 - start.0).hypot(end.1 - start.1) < 2.0 {
            return;
        }
        let (Some((page, a)), Some(v)) = (self.annot_sel.clone(), self.viewer.as_mut()) else { return };
        let Some(b) = v.page_rect_box(page, a.rect) else { return };
        let nb = resized_box(b, h, end.0 - start.0, end.1 - start.1);
        let (Some(p0), Some(p1)) = (v.page_point_on(page, nb.0, nb.1), v.page_point_on(page, nb.2, nb.3)) else {
            return;
        };
        let rect = [p0.x.min(p1.x) as f64, p0.y.min(p1.y) as f64, p0.x.max(p1.x) as f64, p0.y.max(p1.y) as f64];
        if let Err(e) = v.resize_annot(page, a.id, rect) {
            *self.status.lk() = Some(failed(pick("resize", "cambiar el tamaño", "Größenänderung", "Redimensionnement", "redimensionar", "ridimensionare"), e));
        }
    }

    /// Borra la anotación seleccionada.
    fn delete_selected_annot(&mut self) {
        let (Some((page, a)), Some(v)) = (self.annot_sel.take(), self.viewer.as_mut()) else { return };
        let msg = match v.delete_annot(page, a.id) {
            Ok(()) => format!("{}. {}", pick("Annotation deleted", "Anotación borrada", "Anmerkung gelöscht", "Annotation supprimée", "Anotação excluída", "Annotazione eliminata"), undo_hint()),
            Err(e) => failed(pick("delete", "borrar", "Löschen", "Suppression", "excluir", "eliminare"), e),
        };
        *self.status.lk() = Some(msg);
    }

    /// Edits the text or comment of the currently selected annotation.
    fn comment_selected_annot(&mut self) {
        let (Some((page, a)), Some(v)) = (self.annot_sel.clone(), self.viewer.as_ref()) else { return };
        let Some(b) = v.page_rect_box(page, a.rect) else { return };
        let at = Pt::new(a.rect[0] as f32, a.rect[1] as f32);
        let pos = if a.subtype == "FreeText" { (b.0, b.1) } else { (b.0, b.3 + 12.0 * self.scale() as f64) };
        self.text_input = Some((page, at, pos, TextEdit::new(a.contents.clone())));
        self.text_target = TextTarget::Comment(a.id);
    }

    /// Places the saved signature (drawn strokes or imported PNG/JPEG image)
    /// centered at screen coordinates `(lx, ly)` using `self.sign_width`.
    fn place_signature(&mut self, lx: f64, ly: f64) {
        let sign_w = self.sign_width;
        let (Some(sig), Some(v)) = (self.signature.clone(), self.viewer.as_mut()) else { return };
        let Some((page, c)) = v.page_point(lx, ly) else {
            *self.status.lk() = Some(
                visor_core::i18n::pick(
                    "Place the signature inside a page",
                    "Coloca la firma dentro de una página",
                    "Unterschrift innerhalb einer Seite platzieren",
                    "Placez la signature sur une page",
                    "Coloque a assinatura dentro de uma página",
                    "Inserisci la firma all'interno di una pagina",
                )
                .into(),
            );
            return;
        };
        let res = match sig {
            SavedSignature::Strokes(strokes_norm) => {
                let (w, h) = sig_size(&strokes_norm);
                let k = sign_w / w as f64;
                let stroke_w = (1.6 * (sign_w / SIGN_WIDTH).sqrt()).clamp(0.8, 3.6);
                let strokes: Vec<Vec<visor_core::motor::render::geom::Pt>> = strokes_norm
                    .iter()
                    .map(|s| {
                        s.iter()
                            .map(|&(x, y)| {
                                visor_core::motor::render::geom::Pt::new(
                                    (c.x as f64 + (x as f64 - w as f64 / 2.0) * k) as f32,
                                    (c.y as f64 + (y as f64 - h as f64 / 2.0) * k) as f32,
                                )
                            })
                            .collect()
                    })
                    .collect();
                v.add_ink(page, &strokes, stroke_w)
            }
            SavedSignature::Image(img) => {
                let aspect = img.height.max(1) as f64 / img.width.max(1) as f64;
                let hw = sign_w * 0.5;
                let hh = sign_w * aspect * 0.5;
                let rect = [c.x as f64 - hw, c.y as f64 - hh, c.x as f64 + hw, c.y as f64 + hh];
                v.add_image(page, rect, &img)
            }
        };
        let msg = match res {
            Ok(()) => visor_core::i18n::pick(
                "Signature placed (click to move or resize) · Ctrl+Z undo · Ctrl+S save",
                "Firma colocada (clic para mover o cambiar tamaño) · Ctrl+Z deshace · Ctrl+S guarda",
                "Unterschrift platziert (klicken zum Verschieben/Skalieren) · Strg+Z Rückgängig",
                "Signature placée (cliquer pour déplacer/redimensionner) · Ctrl+Z annuler",
                "Assinatura colocada (clique para mover ou redimensionar) · Ctrl+Z desfaz",
                "Firma inserita (clic per spostare o ridimensionare) · Ctrl+Z annulla",
            )
            .to_string(),
            Err(e) => failed(pick("place the signature", "colocar la firma", "Platzieren der Unterschrift", "Placement de la signature", "colocar a assinatura", "inserire la firma"), e),
        };
        *self.status.lk() = Some(msg);
    }

    fn import_signature_image(&mut self) {
        let Some(p) = rfd::FileDialog::new()
            .add_filter("Image (PNG / JPEG)", &["png", "jpg", "jpeg"])
            .pick_file()
        else {
            return;
        };
        match std::fs::read(&p).map_err(|e| e.to_string()).and_then(|raw| {
            decode_image(&raw).map(|img| (raw, img)).map_err(|e| e.to_string())
        }) {
            Ok((raw, img)) => {
                save_signature_image(&raw);
                self.signature = Some(SavedSignature::Image(Arc::new(img)));
                self.pad = None;
                self.place = Some(Place::Sign);
                *self.status.lk() = Some(sign_place_hint().into());
            }
            Err(e) => {
                *self.status.lk() = Some(failed(pick("load the image", "cargar la imagen", "Laden des Bildes", "Chargement de l'image", "carregar a imagem", "caricare l'immagine"), e));
            }
        }
    }

    fn pick_image_to_place(&mut self) {
        let Some(p) = rfd::FileDialog::new()
            .add_filter("Image (PNG / JPEG)", &["png", "jpg", "jpeg"])
            .pick_file()
        else {
            return;
        };
        match std::fs::read(&p).map_err(|e| e.to_string()).and_then(|raw| {
            decode_image(&raw).map_err(|e| e.to_string())
        }) {
            Ok(img) => {
                self.pending_image = Some(Arc::new(img));
                self.image_width = DEFAULT_IMAGE_WIDTH;
                self.annot_sel = None;
                self.place = Some(Place::Image);
                *self.status.lk() = Some(
                    visor_core::i18n::pick(
                        "Click to place image · +/− resize · Esc cancel",
                        "Clic para colocar la imagen · +/− tamaño · Esc cancela",
                        "Klicken zum Platzieren · +/− Größe · Esc Abbrechen",
                        "Cliquez pour placer l'image · +/− taille · Échap annule",
                        "Clique para colocar a imagem · +/− tamanho · Esc cancela",
                        "Fai clic per inserire l'immagine · +/− dimensione · Esc annulla",
                    )
                    .into(),
                );
            }
            Err(e) => {
                *self.status.lk() = Some(failed(pick("load the image", "cargar la imagen", "Laden des Bildes", "Chargement de l'image", "carregar a imagem", "caricare l'immagine"), e));
            }
        }
    }

    fn place_image(&mut self, lx: f64, ly: f64) {
        let img_w = self.image_width;
        let (Some(img), Some(v)) = (self.pending_image.take(), self.viewer.as_mut()) else { return };
        let Some((page, c)) = v.page_point(lx, ly) else {
            self.pending_image = Some(img);
            return;
        };
        let aspect = img.height.max(1) as f64 / img.width.max(1) as f64;
        let hw = img_w * 0.5;
        let hh = img_w * aspect * 0.5;
        let rect = [c.x as f64 - hw, c.y as f64 - hh, c.x as f64 + hw, c.y as f64 + hh];
        let msg = match v.add_image(page, rect, &img) {
            Ok(()) => visor_core::i18n::pick(
                "Image inserted (click to move or resize) · Ctrl+Z undo · Ctrl+S save",
                "Imagen insertada (clic para mover o cambiar tamaño) · Ctrl+Z deshace · Ctrl+S guarda",
                "Bild eingefügt (klicken zum Verschieben/Skalieren) · Strg+Z Rückgängig",
                "Image insérée (cliquer pour déplacer/redimensionner) · Ctrl+Z annuler",
                "Imagem inserida (clique para mover ou redimensionar) · Ctrl+Z desfaz",
                "Immagine inserita (clic per spostare o ridimensionare) · Ctrl+Z annulla",
            )
            .to_string(),
            Err(e) => failed(pick("insert the image", "insertar la imagen", "Einfügen des Bildes", "Insertion de l'image", "inserir a imagem", "inserire l'immagine"), e),
        };
        *self.status.lk() = Some(msg);
    }

    fn commit_inline_edit(&mut self) {
        if let Some(text) = self.editing.take() {
            let msg = match self.viewer.as_mut().map(|v| v.edit_selection(text.text())) {
                Some(Ok(visor_core::motor::edit::EditKind::SameFont)) => visor_core::i18n::pick(
                    "Text updated (original font) · Ctrl+Z undo · Ctrl+S save",
                    "Texto cambiado (con la fuente original) · Ctrl+Z deshace · Ctrl+S guarda",
                    "Text geändert (Original-Schriftart) · Strg+Z Rückgängig",
                    "Texte modifié (police d'origine) · Ctrl+Z annuler",
                    "Texto alterado (fonte original) · Ctrl+Z desfaz",
                    "Testo modificato (font originale) · Ctrl+Z annulla",
                )
                .to_string(),
                Some(Ok(_)) => visor_core::i18n::pick(
                    "Text updated (fallback font: original lacked some glyphs) · Ctrl+Z undo",
                    "Texto cambiado con fuente parecida: la original no tenía esas letras · Ctrl+Z deshace",
                    "Text mit Ersatzschrift geändert · Strg+Z Rückgängig",
                    "Texte modifié avec police de remplacement · Ctrl+Z annuler",
                    "Texto alterado com fonte substituta · Ctrl+Z desfaz",
                    "Testo modificato con font sostitutivo · Ctrl+Z annulla",
                )
                .to_string(),
                Some(Err(e)) => failed(pick("edit the text", "editar el texto", "Bearbeiten des Textes", "Modification du texte", "editar o texto", "modificare il testo"), e),
                None => String::new(),
            };
            *self.status.lk() = Some(msg);
        }
    }

    /// Guarda lo escrito en el campo que se está editando.
    fn commit_field(&mut self) {
        let Some((fi, _, text)) = self.field_edit.take() else { return };
        let text = text.text().to_string();
        let Some(v) = self.viewer.as_mut() else { return };
        let Some(f) = v.form_fields().get(fi).cloned() else { return };
        if f.value == text {
            return;
        }
        if let Err(e) = v.fill_fields(&[(f.id, visor_core::motor::forms::Value::Text(text))]) {
            *self.status.lk() = Some(failed(pick("fill in the field", "rellenar el campo", "Ausfüllen", "Remplissage", "preencher o campo", "compilare il campo"), e));
        }
    }

    /// Siguiente campo de texto (Tab).
    fn field_multiline(&self, fi: usize) -> bool {
        self.viewer.as_ref().and_then(|v| v.form_fields().get(fi)).is_some_and(field_is_multiline)
    }

    fn next_text_field(&self, from: usize) -> Option<(usize, usize, TextEdit)> {
        let v = self.viewer.as_ref()?;
        let fs = v.form_fields();
        let n = fs.len();
        (1..=n).map(|k| (from + k) % n).find_map(|i| {
            let f = &fs[i];
            (matches!(f.kind, visor_core::motor::forms::FieldKind::Text { .. }) && !f.read_only && !f.widgets.is_empty())
                .then(|| (i, 0, TextEdit::new(f.value.clone())))
        })
    }

    /// Clic en un campo: escribir, marcar, elegir.
    fn field_click(&mut self, fi: usize, wi: usize) {
        use visor_core::motor::forms::{FieldKind, Value};
        self.commit_field();
        let Some(v) = self.viewer.as_mut() else { return };
        let Some(f) = v.form_fields().get(fi).cloned() else { return };
        let res = match &f.kind {
            FieldKind::Text { .. } => {
                self.field_edit = Some((fi, wi, TextEdit::new(f.value.clone())));
                Ok(())
            }
            FieldKind::Check => v.fill_fields(&[(f.id, Value::Check(!f.checked()))]),
            FieldKind::Radio => {
                let on = f.widgets[wi].on_state.clone().unwrap_or_else(|| b"Yes".to_vec());
                // Todas las opciones del grupo (pueden ser campos aparte con el mismo nombre).
                let changes: Vec<_> = v
                    .form_fields()
                    .iter()
                    .filter(|g| g.name == f.name && g.kind == FieldKind::Radio)
                    .map(|g| {
                        let mine = g.widgets.iter().any(|w| w.on_state.as_ref() == Some(&on));
                        (g.id, Value::Radio(if mine { on.clone() } else { b"Off".to_vec() }))
                    })
                    .collect();
                v.fill_fields(&changes)
            }
            FieldKind::Choice { options, .. } => {
                if let (Some(b), Some(t)) = (v.widget_box(fi, wi), self.ui_text.as_ref()) {
                    let z = self.zones();
                    let items: Vec<String> = options.iter().map(|(_, d)| d.clone()).collect();
                    let sel = options.iter().position(|(val, _)| *val == f.value);
                    let scale = self.scale();
                    self.field_menu = Some((fi, Menu::layout(t, items, b, (z.vw as i32, z.vh as i32), sel, scale)));
                }
                Ok(())
            }
            _ => Ok(()),
        };
        if let Err(e) = res {
            *self.status.lk() = Some(failed(pick("fill in the field", "rellenar el campo", "Ausfüllen", "Remplissage", "preencher o campo", "compilare il campo"), e));
        }
        self.redraw();
    }

    /// Páginas sobre las que actúan los botones de miniaturas: las
    /// seleccionadas o, si no hay, la actual.
    fn target_pages(&self) -> Vec<usize> {
        if self.thumbs.selected.is_empty() {
            self.viewer.as_ref().map(|v| vec![v.current_page()]).unwrap_or_default()
        } else {
            self.thumbs.selected.iter().copied().collect()
        }
    }

    fn thumb_action(&mut self, a: ThumbAction) {
        let pages = self.target_pages();
        let Some(v) = self.viewer.as_mut() else { return };
        let n = pages.len();
        let plural = |n: usize| {
            if n == 1 {
                pick("page", "página", "Seite", "page", "página", "pagina")
            } else {
                pick("pages", "páginas", "Seiten", "pages", "páginas", "pagine")
            }
        };
        let msg = match a {
            ThumbAction::RotateLeft | ThumbAction::RotateRight => {
                let deg = if a == ThumbAction::RotateRight { 90 } else { -90 };
                match v.rotate_pages(&pages, deg) {
                    Ok(()) => {
                        let done = if n == 1 {
                            pick("rotated", "girada", "gedreht", "pivotée", "girada", "ruotata")
                        } else {
                            pick("rotated", "giradas", "gedreht", "pivotées", "giradas", "ruotate")
                        };
                        format!("{n} {} {done}. {}", plural(n), undo_hint())
                    }
                    Err(e) => failed(pick("rotate", "girar", "Drehen", "Rotation", "girar", "ruotare"), e),
                }
            }
            ThumbAction::Delete => match v.delete_pages(&pages) {
                Ok(()) => {
                    self.thumbs.selected.clear();
                    let done = if n == 1 {
                        pick("deleted", "borrada", "gelöscht", "supprimée", "excluída", "eliminata")
                    } else {
                        pick("deleted", "borradas", "gelöscht", "supprimées", "excluídas", "eliminate")
                    };
                    format!("{n} {} {done}. {}", plural(n), undo_hint())
                }
                Err(e) => failed(pick("delete", "borrar", "Löschen", "Suppression", "excluir", "eliminare"), e),
            },
            ThumbAction::Insert => {
                let at = pages.iter().max().map(|p| p + 1).unwrap_or(0);
                match rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_file() {
                    None => return,
                    Some(path) => match v.insert_pdf(&path, at) {
                        Ok(k) => {
                            self.thumbs.selected = (at..at + k).collect();
                            format!(
                                "{} {k} {} · {} · {}",
                                pick("Inserted", "Insertadas", "Eingefügt:", "Insérées :", "Inseridas", "Inserite"),
                                plural(k),
                                path.display(),
                                undo_hint()
                            )
                        }
                        Err(e) => failed(pick("insert", "insertar", "Einfügen", "Insertion", "inserir", "inserire"), e),
                    },
                }
            }
            ThumbAction::Extract => {
                let base = self
                    .path
                    .as_ref()
                    .and_then(|p| p.file_stem())
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| pick("document", "documento", "Dokument", "document", "documento", "documento").into());
                let name = if n == 1 {
                    format!("{base} ({} {}).pdf", plural(1), pages[0] + 1)
                } else {
                    format!("{base} ({n} {}).pdf", plural(n))
                };
                let mut dlg = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).set_file_name(&name);
                if let Some(dir) = self.path.as_ref().and_then(|p| p.parent()) {
                    dlg = dlg.set_directory(dir);
                }
                match dlg.save_file() {
                    None => return,
                    Some(out) => match v.extract_pages(&pages).and_then(|b| std::fs::write(&out, b).map_err(Into::into)) {
                        Ok(()) => format!(
                            "{} {n} {} → {}",
                            pick("Extracted", "Extraídas", "Extrahiert:", "Extraites :", "Extraídas", "Estratte"),
                            plural(n),
                            out.display()
                        ),
                        Err(e) => failed(pick("extract", "extraer", "Extrahieren", "Extraction", "extrair", "estrarre"), e),
                    },
                }
            }
        };
        *self.status.lk() = Some(msg);
        self.redraw();
    }

    /// Acción de un botón de la barra de herramientas.
    fn tool(&mut self, t: Tool) {
        match t {
            Tool::Thumbs => {
                if !self.thumbs.open {
                    self.outlines.open = false;
                }
                self.thumbs.open = !self.thumbs.open;
            }
            Tool::Outlines => self.toggle_outlines(),
            Tool::Spread => self.cycle_page_layout(),
            Tool::PageTheme => self.cycle_page_theme(),
            Tool::Print => self.print_current(),
            Tool::Open => self.open_files_dialog(),
            Tool::Reload => self.reload_current(false),
            Tool::Save => self.save(),
            Tool::Undo => {
                if let Some(v) = &mut self.viewer {
                    let msg = match v.undo() {
                        Ok(()) => pick("Undone", "Deshecho", "Rückgängig gemacht", "Annulé", "Desfeito", "Annullato").to_string(),
                        Err(e) => failed(pick("undo", "deshacer", "Rückgängigmachen", "Annulation", "desfazer", "annullare"), e),
                    };
                    *self.status.lk() = Some(msg);
                }
            }
            Tool::PrevPage | Tool::NextPage => {
                if let Some(v) = &mut self.viewer {
                    let p = v.current_page();
                    let to = if t == Tool::NextPage { p + 1 } else { p.saturating_sub(1) };
                    v.goto_page(to);
                }
            }
            Tool::PageField => {
                self.goto_focus = true;
                self.goto.clear();
            }
            Tool::ZoomOut => self.zoom_center(0.8),
            Tool::ZoomIn => self.zoom_center(1.25),
            Tool::FitPage => {
                if let Some(v) = &mut self.viewer {
                    v.fit_page();
                }
            }
            Tool::FitWidth => {
                if let Some(v) = &mut self.viewer {
                    v.fit_width();
                }
            }
            Tool::Search => {
                if self.search_open {
                    self.search_open = false;
                    self.query.clear();
                    if let Some(v) = &mut self.viewer {
                        v.clear_search();
                    }
                } else {
                    self.search_open = true;
                }
            }
            Tool::Layers => self.toggle_panel(),
            Tool::Settings => self.open_settings_menu(),
            Tool::MeasureList => self.toggle_measures(),
            Tool::AddText => {
                self.annot_sel = None;
                self.place = Some(Place::Text);
                *self.status.lk() = Some(
                    visor_core::i18n::pick(
                        "Click where you want to add text (Esc to cancel)",
                        "Haz clic donde quieras escribir (Esc cancela)",
                        "Klicken Sie, wo Text eingefügt werden soll (Esc bricht ab)",
                        "Cliquez où vous souhaitez ajouter du texte (Échap annule)",
                        "Clique onde deseja adicionar texto (Esc cancela)",
                        "Fai clic dove vuoi aggiungere testo (Esc annulla)",
                    )
                    .into(),
                );
            }
            Tool::EditText => self.toggle_place(
                Place::EditText,
                visor_core::i18n::pick(
                    "Click any text line to edit it in place · Esc to finish",
                    "Haz clic en cualquier línea de texto para editarla · Esc para terminar",
                    "Textzeile anklicken zum direkten Bearbeiten · Esc zum Beenden",
                    "Cliquez sur une ligne de texte pour la modifier · Échap pour terminer",
                    "Clique em qualquer linha de texto para editar · Esc para concluir",
                    "Fai clic su una riga di testo per modificarla · Esc per terminare",
                ),
            ),
            Tool::Image => {
                if self.place == Some(Place::Image) {
                    self.place = None;
                    self.pending_image = None;
                    *self.status.lk() = None;
                } else {
                    self.pick_image_to_place();
                }
            }
            Tool::Note => self.toggle_place(Place::Note, pick("Click where you want to leave the note (Esc cancels)", "Haz clic donde quieras dejar la nota (Esc cancela)", "Klicken Sie, wo die Notiz hin soll (Esc bricht ab)", "Cliquez où vous voulez placer la note (Échap annule)", "Clique onde quer deixar a nota (Esc cancela)", "Fai clic dove vuoi lasciare la nota (Esc annulla)")),
            Tool::Pen => self.toggle_place(Place::Pen, pick("Draw by dragging over the page · Esc to finish", "Dibuja arrastrando sobre la página · Esc para terminar", "Zum Zeichnen über die Seite ziehen · Esc zum Beenden", "Dessinez en glissant sur la page · Échap pour terminer", "Desenhe arrastando sobre a página · Esc para concluir", "Disegna trascinando sulla pagina · Esc per terminare")),
            Tool::Rect => self.toggle_place(Place::Shape(Shape::Rect), pick("Drag to draw a rectangle · Esc to finish", "Arrastra para dibujar un rectángulo · Esc para terminar", "Ziehen, um ein Rechteck zu zeichnen · Esc zum Beenden", "Glissez pour dessiner un rectangle · Échap pour terminer", "Arraste para desenhar um retângulo · Esc para concluir", "Trascina per disegnare un rettangolo · Esc per terminare")),
            Tool::Ellipse => self.toggle_place(Place::Shape(Shape::Ellipse), pick("Drag to draw an ellipse · Esc to finish", "Arrastra para dibujar una elipse · Esc para terminar", "Ziehen, um eine Ellipse zu zeichnen · Esc zum Beenden", "Glissez pour dessiner une ellipse · Échap pour terminer", "Arraste para desenhar uma elipse · Esc para concluir", "Trascina per disegnare un'ellisse · Esc per terminare")),
            Tool::Arrow => self.toggle_place(Place::Shape(Shape::Arrow), pick("Drag from the start to the tip · Esc to finish", "Arrastra desde el origen hasta la punta · Esc para terminar", "Vom Anfang bis zur Spitze ziehen · Esc zum Beenden", "Glissez de l'origine jusqu'à la pointe · Échap pour terminer", "Arraste da origem até a ponta · Esc para concluir", "Trascina dall'origine alla punta · Esc per terminare")),
            Tool::Cover => self.toggle_place(
                Place::Cover,
                "Tapar: arrastra un rectángulo blanco (luego puedes moverlo y cambiar su tamaño). \
                 Ojo: tapa a la vista, pero lo de debajo sigue en el PDF y se puede copiar o buscar",
            ),
            Tool::Measure => self.open_measure_menu(),
            Tool::Sign => {
                if self.place == Some(Place::Sign) {
                    self.place = None;
                    *self.status.lk() = None;
                } else if self.signature.is_some() {
                    self.place = Some(Place::Sign);
                    *self.status.lk() = Some(sign_place_hint().into());
                } else {
                    self.open_pad();
                }
            }
        }
        self.redraw();
    }

    fn panel_click(&mut self) {
        if self.mpanel.open {
            self.measure_panel_click();
            return;
        }
        let scale = self.scale();
        let pw = self.panel.width(scale) as f32;
        let top = self.zones().top as f64;
        let (x, y) = ((self.mouse.x - self.view_width()) as f32, (self.mouse.y - top) as f32);
        let Some(action) = self.panel.click(x, y, &self.layers, pw, scale) else {
            return;
        };
        let Some(v) = &mut self.viewer else { return };
        match action {
            PanelAction::Toggle(ids, on) => {
                let changes: Vec<_> = ids.into_iter().map(|id| (id, on)).collect();
                v.set_layers(&changes);
            }
            PanelAction::All(on) => {
                let changes: Vec<_> = v
                    .layers()
                    .iter()
                    .filter(|l| l.visible != on)
                    .map(|l| (l.id, on))
                    .collect();
                v.set_layers(&changes);
            }
        }
        self.layers = group_layers(&v.layers());
        self.redraw();
    }

    fn zoom_center(&mut self, factor: f64) {
        let z = self.zones();
        if let Some(v) = &mut self.viewer {
            v.zoom_at(factor, z.vw as f64 / 2.0, z.vh as f64 / 2.0);
        }
    }

    fn key(&mut self, key: Key, el: &ActiveEventLoop) {
        // Tecleando la contraseña de un PDF protegido.
        if let Some(path) = self.locked.clone() {
            match key.as_ref() {
                Key::Named(NamedKey::Enter) => {
                    let pw = std::mem::take(&mut self.password);
                    self.locked = None;
                    self.open_with(path, &pw);
                }
                Key::Named(NamedKey::Escape) => {
                    self.locked = None;
                    self.password.clear();
                    self.error = None;
                }
                Key::Named(NamedKey::Backspace) => {
                    self.password.pop();
                }
                Key::Named(NamedKey::Space) => self.password.push(' '),
                Key::Character(c) => self.password.push_str(c),
                _ => {}
            }
            return;
        }
        let ctrl = self.mods.control_key() || self.mods.super_key();
        // Panel de firma abierto: Esc lo cierra.
        if self.pad.is_some() {
            if key.as_ref() == Key::Named(NamedKey::Escape) {
                self.pad = None;
            }
            self.redraw();
            return;
        }
        // Custom HSV / #HEX color & width picker popover: capture hex typing and Esc/Enter.
        if self.color_picker.is_some() {
            match key.as_ref() {
                Key::Named(NamedKey::Escape | NamedKey::Enter) => {
                    self.color_picker = None;
                    self.color_picker_layout = None;
                }
                Key::Named(NamedKey::Backspace) => {
                    let applied = self
                        .color_picker
                        .as_mut()
                        .and_then(|p| p.backspace_hex().map(|c| (p.target, c)));
                    if let Some((target, col)) = applied {
                        self.apply_picker_color(target, col);
                    }
                }
                Key::Character("v" | "V") if ctrl => {
                    if let Some(clip) = get_clipboard_text() {
                        let applied = self
                            .color_picker
                            .as_mut()
                            .and_then(|p| p.paste_hex(&clip).map(|c| (p.target, c)));
                        if let Some((target, col)) = applied {
                            self.apply_picker_color(target, col);
                        }
                    }
                }
                Key::Character(s) if !ctrl => {
                    let mut applied = None;
                    if let Some(p) = self.color_picker.as_mut() {
                        for ch in s.chars() {
                            if let Some(c) = p.push_hex_char(ch) {
                                applied = Some((p.target, c));
                            }
                        }
                    }
                    if let Some((target, col)) = applied {
                        self.apply_picker_color(target, col);
                    }
                }
                _ => {}
            }
            self.redraw();
            return;
        }
        // Escribiendo el grupo de las medidas.
        if let Some((what, mut text)) = self.group_input.take() {
            if ctrl && !ctrl_edit_key(&key.as_ref()) {
                self.group_input = Some((what, text));
            } else {
                match key.as_ref() {
                    Key::Named(NamedKey::Enter) => {
                        if let Some(v) = self.viewer.as_mut() {
                            let t = text.text().trim();
                            let msg = match what {
                                MInput::Group => {
                                    v.set_measure_group(t);
                                    let g = v.measure_group().to_string();
                                    if g.is_empty() {
                                        pick("New measurements have no group", "Las medidas nuevas van sin grupo", "Neue Messungen ohne Gruppe", "Les nouvelles mesures sont sans groupe", "As novas medidas ficam sem grupo", "Le nuove misure sono senza gruppo").into()
                                    } else {
                                        tr!("New measurements go to the group “{g}” (with its own color)", "Las medidas nuevas van al grupo «{g}» (con su propio color)", "Neue Messungen kommen in die Gruppe „{g}“ (mit eigener Farbe)", "Les nouvelles mesures vont dans le groupe « {g} » (avec sa propre couleur)", "As novas medidas vão para o grupo «{g}» (com cor própria)", "Le nuove misure vanno nel gruppo «{g}» (con il proprio colore)")
                                    }
                                }
                                MInput::Name(page, id) => match v.set_measure_meta(page, id, None, Some(t)) {
                                    Ok(()) => format!("{}. {}", pick("Name changed", "Nombre cambiado", "Name geändert", "Nom modifié", "Nome alterado", "Nome modificato"), undo_hint()),
                                    Err(e) => failed(pick("change it", "cambiar", "Ändern", "Modification", "alterar", "modificare"), e),
                                },
                                MInput::Regroup(page, id) => match v.set_measure_meta(page, id, Some(t), None) {
                                    Ok(()) if t.is_empty() => format!("{}. {}", pick("The measurement has no group now", "La medida queda sin grupo", "Messung jetzt ohne Gruppe", "La mesure n'a plus de groupe", "A medida ficou sem grupo", "La misura ora è senza gruppo"), undo_hint()),
                                    Ok(()) => tr!("Measurement moved to group “{t}”. {}", "Medida movida al grupo «{t}». {}", "Messung in Gruppe „{t}“ verschoben. {}", "Mesure déplacée dans le groupe « {t} ». {}", "Medida movida para o grupo «{t}». {}", "Misura spostata nel gruppo «{t}». {}", undo_hint()),
                                    Err(e) => failed(pick("change it", "cambiar", "Ändern", "Modification", "alterar", "modificare"), e),
                                },
                            };
                            *self.status.lk() = Some(msg);
                        }
                    }
                    Key::Named(NamedKey::Escape) => {}
                    k => {
                        edit_key(&mut text, k, ctrl, self.mods.shift_key(), false);
                        self.group_input = Some((what, text));
                    }
                }
                self.redraw();
                return;
            }
        }
        // Desplegable «Medir ▾» abierto: Esc lo cierra.
        if (self.measure_menu.is_some() || self.measure_edit.is_some() || self.settings_menu.is_some()) && key.as_ref() == Key::Named(NamedKey::Escape) {
            self.measure_menu = None;
            self.measure_edit = None;
            self.settings_menu = None;
            self.redraw();
            return;
        }
        // Escribiendo texto libre en la página.
        if let Some((page, at, sp, mut text)) = self.text_input.take() {
            match key.as_ref() {
                Key::Named(NamedKey::Enter) if self.mods.shift_key() => {
                    text.insert("\n");
                    self.text_input = Some((page, at, sp, text));
                }
                Key::Named(NamedKey::Enter) => {
                    self.text_input = Some((page, at, sp, text));
                    self.commit_text_input();
                }
                Key::Named(NamedKey::Escape) => {}
                k => {
                    edit_key(&mut text, k, ctrl, self.mods.shift_key(), true);
                    self.text_input = Some((page, at, sp, text));
                }
            }
            self.redraw();
            return;
        }
        // Midiendo un área: Intro cierra, Retroceso quita la última esquina,
        // Esc la descarta (un segundo Esc suelta la herramienta).
        if self.area_pts.is_some() {
            match key.as_ref() {
                Key::Named(NamedKey::Enter) => {
                    self.finish_area();
                    self.redraw();
                    return;
                }
                Key::Named(NamedKey::Backspace) => {
                    if let Some((_, pts)) = self.area_pts.as_mut() {
                        pts.pop();
                        if pts.is_empty() {
                            self.area_pts = None;
                        }
                    }
                    self.redraw();
                    return;
                }
                Key::Named(NamedKey::Escape) => {
                    self.area_pts = None;
                    self.redraw();
                    return;
                }
                _ => {}
            }
        }
        // Placement mode: Esc cancels; when signing, N redraws and +/− resize live.
        if self.place.is_some() {
            match key.as_ref() {
                Key::Named(NamedKey::Escape) => {
                    self.place = None;
                    *self.status.lk() = None;
                    self.redraw();
                    return;
                }
                Key::Character("n" | "N") if self.place == Some(Place::Sign) && !ctrl => {
                    self.open_pad();
                    self.redraw();
                    return;
                }
                Key::Character("+" | "=") if self.place == Some(Place::Sign) && !ctrl => {
                    self.sign_width = (self.sign_width * 1.15).clamp(40.0, 420.0);
                    self.redraw();
                    return;
                }
                Key::Character("-") if self.place == Some(Place::Sign) && !ctrl => {
                    self.sign_width = (self.sign_width / 1.15).clamp(40.0, 420.0);
                    self.redraw();
                    return;
                }
                Key::Character("+" | "=") if self.place == Some(Place::Image) && !ctrl => {
                    self.image_width = (self.image_width * 1.15).clamp(32.0, 560.0);
                    self.redraw();
                    return;
                }
                Key::Character("-") if self.place == Some(Place::Image) && !ctrl => {
                    self.image_width = (self.image_width / 1.15).clamp(32.0, 560.0);
                    self.redraw();
                    return;
                }
                _ => {}
            }
        }
        // Selected annotation: Enter/F2 edits FreeText, Delete removes it, Esc clears selection.
        if self.annot_sel.is_some() && !ctrl {
            match key.as_ref() {
                Key::Named(NamedKey::Enter | NamedKey::F2)
                    if self.annot_sel.as_ref().is_some_and(|(_, a)| a.subtype == "FreeText") =>
                {
                    self.comment_selected_annot();
                    self.redraw();
                    return;
                }
                Key::Named(NamedKey::Delete | NamedKey::Backspace) => {
                    self.delete_selected_annot();
                    self.redraw();
                    return;
                }
                Key::Named(NamedKey::Escape) => {
                    self.annot_sel = None;
                    self.redraw();
                    return;
                }
                _ => {}
            }
        }
        // Escribiendo en un campo del formulario.
        if let Some((fi, wi, mut text)) = self.field_edit.take() {
            if ctrl && !ctrl_edit_key(&key.as_ref()) {
                self.field_edit = Some((fi, wi, text));
            } else {
                match key.as_ref() {
                    // Mayús+Intro: salto de línea si el campo admite varias;
                    // si no, pasa al siguiente campo (como Tab).
                    Key::Named(NamedKey::Enter) if self.mods.shift_key() => {
                        if self.field_multiline(fi) {
                            text.insert("\n");
                            self.field_edit = Some((fi, wi, text));
                        } else {
                            self.field_edit = Some((fi, wi, text));
                            self.commit_field();
                            self.field_edit = self.next_text_field(fi);
                        }
                    }
                    Key::Named(NamedKey::Enter) => {
                        self.field_edit = Some((fi, wi, text));
                        self.commit_field();
                    }
                    Key::Named(NamedKey::Tab) => {
                        self.field_edit = Some((fi, wi, text));
                        self.commit_field();
                        self.field_edit = self.next_text_field(fi);
                    }
                    Key::Named(NamedKey::Escape) => {}
                    k => {
                        let multi = self.field_multiline(fi);
                        edit_key(&mut text, k, ctrl, self.mods.shift_key(), multi);
                        self.field_edit = Some((fi, wi, text));
                    }
                }
                self.redraw();
                return;
            }
        }
        // Editando el texto seleccionado.
        if let Some(mut text) = self.editing.take() {
            if ctrl && !ctrl_edit_key(&key.as_ref()) {
                self.editing = Some(text);
            } else {
                match key.as_ref() {
                    Key::Named(NamedKey::Enter) => {
                        self.editing = Some(text);
                        self.commit_inline_edit();
                    }
                    Key::Named(NamedKey::Escape) => {}
                    k => {
                        edit_key(&mut text, k, ctrl, self.mods.shift_key(), false);
                        self.editing = Some(text);
                    }
                }
                self.redraw();
                return;
            }
        }
        // Escribiendo en la barra de búsqueda.
        if self.search_open && !ctrl {
            let mut changed = false;
            match key.as_ref() {
                // F2: cambiar el resultado actual (buscar y reemplazar).
                Key::Named(NamedKey::F2) => {
                    if let Some(v) = &mut self.viewer {
                        if v.select_search_hit() {
                            self.editing = v.editable_selection().map(TextEdit::new);
                            self.search_open = false;
                        }
                    }
                }
                Key::Named(NamedKey::Enter) => {
                    let back = self.mods.shift_key();
                    if let Some(v) = &mut self.viewer {
                        v.search_step(!back);
                    }
                }
                Key::Named(NamedKey::Escape) => {
                    self.search_open = false;
                    self.query.clear();
                    if let Some(v) = &mut self.viewer {
                        v.clear_search();
                    }
                }
                Key::Named(NamedKey::Backspace) => {
                    changed = self.query.pop().is_some();
                }
                Key::Named(NamedKey::Space) => {
                    self.query.push(' ');
                    changed = true;
                }
                Key::Character(c) => {
                    self.query.push_str(c);
                    changed = true;
                }
                _ => {}
            }
            if changed {
                if let Some(v) = &mut self.viewer {
                    v.search(&self.query);
                }
            }
            self.redraw();
            return;
        }
        let height = self.zones().vh as f64;
        let scale = self
            .window
            .as_ref()
            .map(|w| w.scale_factor())
            .unwrap_or(1.0);
        match key.as_ref() {
            Key::Named(NamedKey::Tab) if ctrl => {
                self.switch_tab_delta(if self.mods.shift_key() { -1 } else { 1 });
            }
            Key::Named(NamedKey::F5) => self.reload_current(false),
            Key::Named(NamedKey::F11) => self.toggle_fullscreen(),
            Key::Named(NamedKey::ArrowLeft) if self.mods.alt_key() => {
                if let Some(v) = &mut self.viewer {
                    let _ = v.nav_back();
                }
            }
            Key::Named(NamedKey::ArrowRight) if self.mods.alt_key() => {
                if let Some(v) = &mut self.viewer {
                    let _ = v.nav_forward();
                }
            }
            Key::Character("d" | "D") if self.mods.alt_key() && !ctrl => {
                self.cycle_page_theme();
            }
            Key::Character(c) if ctrl => match c {
                "o" | "O" | "t" | "T" => self.open_files_dialog(),
                "p" | "P" => self.print_current(),
                "b" | "B" => self.toggle_outlines(),
                "g" | "G" => {
                    self.goto_focus = true;
                    self.goto.clear();
                }
                "r" | "R" => self.reload_current(false),
                "+" | "=" => self.zoom_center(1.25),
                "-" => self.zoom_center(0.8),
                "0" => self.viewer.as_mut().map(|v| v.fit_page()).unwrap_or(()),
                "1" => {
                    if let Some(v) = &mut self.viewer {
                        let target = 96.0 / 72.0 * scale;
                        let f = target / v.zoom();
                        self.zoom_center(f);
                    }
                }
                "2" => self.viewer.as_mut().map(|v| v.fit_width()).unwrap_or(()),
                "3" => self.cycle_page_layout(),
                "l" | "L" => self.toggle_panel(),
                "f" | "F" => self.search_open = true,
                "c" | "C" => self.copy(),
                "s" | "S" if self.mods.shift_key() => self.save_as(),
                "s" | "S" => self.save(),
                "z" | "Z" => {
                    if let Some(v) = &mut self.viewer {
                        let msg = if self.mods.shift_key() {
                            match v.redo() {
                                Ok(()) => pick("Redone", "Rehecho", "Wiederhergestellt", "Rétabli", "Refeito", "Ripristinato").to_string(),
                                Err(e) => failed(pick("redo", "rehacer", "Wiederherstellen", "Rétablissement", "refazer", "ripristinare"), e),
                            }
                        } else {
                            match v.undo() {
                                Ok(()) => pick("Undone", "Deshecho", "Rückgängig gemacht", "Annulé", "Desfeito", "Annullato").to_string(),
                                Err(e) => failed(pick("undo", "deshacer", "Rückgängigmachen", "Annulation", "desfazer", "annullare"), e),
                            }
                        };
                        *self.status.lk() = Some(msg);
                    }
                }
                "y" | "Y" => {
                    if let Some(v) = &mut self.viewer {
                        let msg = match v.redo() {
                            Ok(()) => pick("Redone", "Rehecho", "Wiederhergestellt", "Rétabli", "Refeito", "Ripristinato").to_string(),
                            Err(e) => failed(pick("redo", "rehacer", "Wiederherstellen", "Rétablissement", "refazer", "ripristinare"), e),
                        };
                        *self.status.lk() = Some(msg);
                    }
                }
                "a" | "A" => {
                    if let Some(v) = &mut self.viewer {
                        v.select_all();
                    }
                    *self.status.lk() =
                        Some(pick("All selected: Ctrl+C to copy", "Todo seleccionado: Ctrl+C para copiar", "Alles ausgewählt: Strg+C zum Kopieren", "Tout sélectionné : Ctrl+C pour copier", "Tudo selecionado: Ctrl+C para copiar", "Tutto selezionato: Ctrl+C per copiare").into());
                }
                "w" | "W" => {
                    if !self.tabs.is_empty() {
                        self.close_tab(self.active_tab);
                    } else {
                        self.save_session_state();
                        el.exit();
                    }
                }
                "q" | "Q" => {
                    if self.confirm_discard_all() {
                        self.save_session_state();
                        el.exit();
                    }
                }
                _ => {}
            },
            Key::Character(c) if c == "l" || c == "L" => self.toggle_panel(),
            Key::Character(c) if c == "m" || c == "M" => self.toggle_measures(),
            Key::Character("j" | "J") if self.goto.is_empty() && !self.goto_focus => {
                if let Some(v) = &mut self.viewer {
                    v.scroll_by(0.0, 96.0);
                }
            }
            Key::Character("k" | "K") if self.goto.is_empty() && !self.goto_focus => {
                if let Some(v) = &mut self.viewer {
                    v.scroll_by(0.0, -96.0);
                }
            }
            Key::Character(c) if c.chars().all(|ch| ch.is_ascii_digit()) => {
                if self.goto.len() < 9 {
                    self.goto.push_str(c);
                }
            }
            Key::Named(NamedKey::Enter | NamedKey::Escape) if self.goto_focus && self.goto.is_empty() => {
                self.goto_focus = false;
            }
            Key::Named(NamedKey::Enter | NamedKey::F2) if self.goto.is_empty() => {
                // Con texto seleccionado: editarlo.
                match self.viewer.as_ref().map(|v| (v.has_selection(), v.editable_selection())) {
                    Some((_, Some(t))) => self.editing = Some(TextEdit::new(t)),
                    Some((true, None)) => {
                        *self.status.lk() =
                            Some(pick("To edit, select text from a single page", "Para editar, selecciona texto de una sola página", "Zum Bearbeiten Text auf nur einer Seite auswählen", "Pour modifier, sélectionnez du texte sur une seule page", "Para editar, selecione texto de uma única página", "Per modificare, seleziona testo di una sola pagina").into())
                    }
                    _ => {}
                }
            }
            Key::Named(NamedKey::Enter) => {
                if let (Ok(n), Some(v)) = (self.goto.parse::<usize>(), &mut self.viewer) {
                    v.goto_page(n.saturating_sub(1));
                }
                self.goto.clear();
                self.goto_focus = false;
            }
            Key::Named(NamedKey::Delete) if self.thumbs.open && !self.thumbs.selected.is_empty() => {
                self.thumb_action(ThumbAction::Delete);
            }
            Key::Named(NamedKey::Escape) => {
                if self.fullscreen && self.goto.is_empty() && !self.viewer.as_ref().is_some_and(|v| v.has_selection()) {
                    self.toggle_fullscreen();
                    return;
                }
                self.thumbs.selected.clear();
                self.goto.clear();
                self.goto_focus = false;
                if let Some(v) = &mut self.viewer {
                    v.clear_selection();
                }
            }
            Key::Named(NamedKey::Backspace) => {
                self.goto.pop();
            }
            Key::Named(k) => {
                let Some(v) = &mut self.viewer else { return };
                match k {
                    NamedKey::PageDown => v.scroll_by(0.0, height * 0.9),
                    NamedKey::Space => {
                        let dir = if self.mods.shift_key() { -1.0 } else { 1.0 };
                        v.scroll_by(0.0, height * 0.9 * dir);
                    }
                    NamedKey::PageUp => v.scroll_by(0.0, -height * 0.9),
                    NamedKey::ArrowDown => v.scroll_by(0.0, 80.0),
                    NamedKey::ArrowUp => v.scroll_by(0.0, -80.0),
                    NamedKey::ArrowRight => v.scroll_by(80.0, 0.0),
                    NamedKey::ArrowLeft => v.scroll_by(-80.0, 0.0),
                    NamedKey::Home => v.goto_page(0),
                    NamedKey::End => v.goto_page(usize::MAX),
                    _ => return,
                }
            }
            _ => return,
        }
        self.redraw();
    }
}

impl App {
    fn apply_picker_color(&mut self, target: StyleTarget, col: u32) {
        match target {
            StyleTarget::Markup => self.annot_style.markup_color = col,
            StyleTarget::Draw => self.annot_style.draw_color = col,
            StyleTarget::Cover => self.annot_style.cover_color = col,
        }
    }

    fn toggle_color_picker(&mut self, target: StyleTarget, anchor: IRect) {
        if self.color_picker.as_ref().is_some_and(|p| p.target == target) {
            self.color_picker = None;
            self.color_picker_layout = None;
            return;
        }
        let col = match target {
            StyleTarget::Markup => self.annot_style.markup_color,
            StyleTarget::Draw => self.annot_style.draw_color,
            StyleTarget::Cover => self.annot_style.cover_color,
        };
        self.color_picker = Some(ColorPickerState::open(target, col, anchor));
    }

    fn apply_picker_drag(&mut self, lx: f64, ly: f64) {
        let Some(layout) = self.color_picker_layout else { return };
        let Some(p) = self.color_picker.as_mut() else { return };
        let Some(drag) = p.dragging else { return };
        let target = p.target;
        match drag {
            PickerDrag::Sv => {
                let (s, v) = layout.sv_at(lx, ly);
                p.sat = s;
                p.val = v;
                let col = p.current_color();
                p.hex_buf = format_hex(col);
                p.hex_fresh = false;
                self.apply_picker_color(target, col);
            }
            PickerDrag::Hue => {
                p.hue = layout.hue_at(lx);
                let col = p.current_color();
                p.hex_buf = format_hex(col);
                p.hex_fresh = false;
                self.apply_picker_color(target, col);
            }
            PickerDrag::Width => {
                if let Some(t) = layout.width_t_at(lx) {
                    match target {
                        StyleTarget::Markup => {
                            self.annot_style.markup_width_scale = ((0.5 + t * 2.0) * 20.0).round() / 20.0;
                        }
                        StyleTarget::Draw => {
                            self.annot_style.draw_width_pt = ((0.5 + t * 11.5) * 10.0).round() / 10.0;
                        }
                        StyleTarget::Cover => {}
                    }
                }
            }
        }
    }

    /// Ejecuta una acción de la barra flotante.
    fn sel_action(&mut self, a: SelAction) {
        match a {
            SelAction::SetColor(idx) => {
                let hex = ANNOT_PALETTE[idx.min(ANNOT_PALETTE.len() - 1)].hex;
                self.annot_style.markup_color = hex;
                if let Some(p) = self.color_picker.as_mut().filter(|p| p.target == StyleTarget::Markup) {
                    p.set_from_u32(hex);
                }
                self.redraw();
                return;
            }
            SelAction::OpenCustomColor => {
                if let Some(anchor) = self.action_bar.as_ref().map(|b| b.rect) {
                    self.toggle_color_picker(StyleTarget::Markup, anchor);
                }
                self.redraw();
                return;
            }
            SelAction::SetWidth(wi) => {
                self.annot_style.markup_width_scale = MARKUP_WIDTH_PRESETS[wi.min(MARKUP_WIDTH_PRESETS.len() - 1)];
                self.redraw();
                return;
            }
            SelAction::Comment => {
                self.comment_selected_annot();
                self.redraw();
                return;
            }
            SelAction::Edit if self.annot_sel.as_ref().is_some_and(|(_, an)| an.subtype == "FreeText") => {
                self.comment_selected_annot();
                self.redraw();
                return;
            }
            SelAction::Delete => {
                self.delete_selected_annot();
                self.redraw();
                return;
            }
            _ => {}
        }
        self.color_picker = None;
        self.color_picker_layout = None;
        let style = self.annot_style;
        let Some(v) = self.viewer.as_mut() else { return };
        match a {
            SelAction::Comment
            | SelAction::Delete
            | SelAction::SetColor(_)
            | SelAction::OpenCustomColor
            | SelAction::SetWidth(_) => {}
            SelAction::Underline | SelAction::StrikeOut => {
                let (kind, done) = if a == SelAction::Underline {
                    (Markup::Underline, pick("Underlined", "Subrayado", "Unterstrichen", "Souligné", "Sublinhado", "Sottolineato"))
                } else {
                    (Markup::StrikeOut, pick("Struck out", "Tachado", "Durchgestrichen", "Barré", "Riscado", "Barrato"))
                };
                let rgb = style.markup_stroke_rgb();
                let wscale = style.markup_width_scale;
                let msg = match v.markup_selection_styled(kind, rgb, wscale) {
                    Ok(()) => format!("{done}. {}, {}", undo_hint(), save_hint()),
                    Err(e) => failed(pick("mark it", "marcar", "Markieren", "Marquage", "marcar", "marcare"), e),
                };
                *self.status.lk() = Some(msg);
            }
            SelAction::Copy => self.copy(),
            SelAction::Edit => match v.editable_selection() {
                Some(t) => self.editing = Some(TextEdit::new(t)),
                None => {
                    *self.status.lk() =
                        Some(pick("To edit, select text from a single page", "Para editar, selecciona texto de una sola página", "Zum Bearbeiten Text auf nur einer Seite auswählen", "Pour modifier, sélectionnez du texte sur une seule page", "Para editar, selecione texto de uma única página", "Per modificare, seleziona testo di una sola pagina").into())
                }
            },
            SelAction::Search => {
                if let Some(t) = v.selection_text_now() {
                    let q: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
                    let q: String = q.chars().take(120).collect();
                    v.search(&q);
                    self.query = q;
                    self.search_open = true;
                }
            }
            SelAction::Highlight => {
                let rgb = style.markup_highlight_rgb();
                let msg = match v.markup_selection_styled(Markup::Highlight, rgb, 1.0) {
                    Ok(()) => format!("{}. {}, {}", pick("Highlighted", "Resaltado", "Hervorgehoben", "Surligné", "Destacado", "Evidenziato"), undo_hint(), save_hint()),
                    Err(e) => failed(pick("highlight", "resaltar", "Hervorheben", "Surlignage", "destacar", "evidenziare"), e),
                };
                *self.status.lk() = Some(msg);
            }
        }
        self.redraw();
    }

    /// Guarda los cambios en el mismo fichero.
    fn save(&mut self) {
        let (Some(v), Some(path)) = (self.viewer.as_mut(), self.path.clone()) else {
            return;
        };
        if !v.is_dirty() {
            *self.status.lk() = Some(pick("No changes to save", "No hay cambios que guardar", "Keine Änderungen zu speichern", "Aucune modification à enregistrer", "Não há alterações para salvar", "Nessuna modifica da salvare").into());
            return;
        }
        let saved = v.save_to(&path);
        let msg = match saved {
            Ok(()) => {
                if let Some(dir) = recovery_dir() {
                    visor_core::guardar::borrar_recuperacion(&dir, &path);
                }
                let backup = v.last_backup().is_some();
                self.disk_stamp = file_stamp(&path);
                self.watch_dirty_notified = false;
                if backup {
                    tr!(
                        "Saved to {} (backup of the previous version in the backups folder)",
                        "Guardado en {} (copia de seguridad del anterior en la carpeta de copias)",
                        "Gespeichert in {} (Sicherung der vorherigen Version im Sicherungsordner)",
                        "Enregistré dans {} (sauvegarde de la version précédente dans le dossier des copies)",
                        "Salvo em {} (cópia de segurança da versão anterior na pasta de cópias)",
                        "Salvato in {} (backup della versione precedente nella cartella dei backup)",
                        path.display()
                    )
                } else {
                    tr!("Saved to {}", "Guardado en {}", "Gespeichert in {}", "Enregistré dans {}", "Salvo em {}", "Salvato in {}", path.display())
                }
            }
            Err(e) => failed(pick("save", "guardar", "Speichern", "Enregistrement", "salvar", "salvare"), e),
        };
        *self.status.lk() = Some(msg);
    }

    /// Copia de recuperación del trabajo sin guardar, cada minuto como mucho
    /// y solo si hay cambios nuevos (en segundo plano).
    fn autosave_tick(&mut self) {
        let (Some(v), Some(path), Some(dir)) = (self.viewer.as_ref(), self.path.clone(), recovery_dir()) else {
            return;
        };
        if !v.is_dirty() || v.edit_count() == self.autosaved_edits || self.last_autosave.elapsed() < std::time::Duration::from_secs(60) {
            return;
        }
        self.autosaved_edits = v.edit_count();
        self.last_autosave = std::time::Instant::now();
        let data = v.document_data().to_vec();
        std::thread::spawn(move || {
            if let Err(e) = visor_core::guardar::guardar_recuperacion(&dir, &path, &data) {
                registro::anotar(&format!("no se pudo autoguardar {}: {e}", path.display()));
            }
        });
    }

    /// Al abrir: si quedó trabajo sin guardar de una sesión que se cerró de
    /// golpe, se ofrece recuperarlo.
    fn offer_recovery(&mut self, path: &std::path::Path) {
        let Some(dir) = recovery_dir() else { return };
        let Some((rec, cuando)) = visor_core::guardar::recuperacion_pendiente(&dir, path) else { return };
        let hace = cuando.elapsed().map(|d| d.as_secs() / 60).unwrap_or(0);
        let cuando = match hace {
            0 => pick("a moment ago", "hace un momento", "vor einem Moment", "il y a un instant", "há um momento", "un momento fa").to_string(),
            1 => pick("1 minute ago", "hace 1 minuto", "vor 1 Minute", "il y a 1 minute", "há 1 minuto", "1 minuto fa").to_string(),
            m if m < 120 => tr!("{m} minutes ago", "hace {m} minutos", "vor {m} Minuten", "il y a {m} minutes", "há {m} minutos", "{m} minuti fa"),
            m if m < 48 * 60 => tr!("{} hours ago", "hace {} horas", "vor {} Stunden", "il y a {} heures", "há {} horas", "{} ore fa", m / 60),
            m => tr!("{} days ago", "hace {} días", "vor {} Tagen", "il y a {} jours", "há {} dias", "{} giorni fa", m / (24 * 60)),
        };
        let r = rfd::MessageDialog::new()
            .set_title(pick("Recover changes", "Recuperar cambios", "Änderungen wiederherstellen", "Récupérer les modifications", "Recuperar alterações", "Recupera modifiche"))
            .set_description(tr!(
                "This document has unsaved changes from a session that closed unexpectedly (copy from {cuando}).\n\nDo you want to recover them?",
                "Este documento tiene cambios sin guardar de una sesión que se cerró de forma inesperada (copia de {cuando}).\n\n¿Quieres recuperarlos?",
                "Dieses Dokument hat ungespeicherte Änderungen aus einer unerwartet beendeten Sitzung (Kopie: {cuando}).\n\nMöchten Sie sie wiederherstellen?",
                "Ce document contient des modifications non enregistrées d'une session fermée de façon inattendue (copie : {cuando}).\n\nVoulez-vous les récupérer ?",
                "Este documento tem alterações não salvas de uma sessão que foi fechada inesperadamente (cópia: {cuando}).\n\nDeseja recuperá-las?",
                "Questo documento ha modifiche non salvate da una sessione chiusa in modo imprevisto (copia di {cuando}).\n\nVuoi recuperarle?"
            ))
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        if r != rfd::MessageDialogResult::Yes {
            visor_core::guardar::borrar_recuperacion(&dir, path);
            return;
        }
        let msg = match (std::fs::read(&rec), self.viewer.as_mut()) {
            (Ok(bytes), Some(v)) => match v.load_recovered(bytes) {
                Ok(()) => pick(
                    "Changes recovered: review them and save (Ctrl+S). Ctrl+Z goes back to the file as it was",
                    "Cambios recuperados: revísalos y guarda (Ctrl+S). Ctrl+Z vuelve al fichero tal como estaba",
                    "Änderungen wiederhergestellt: prüfen und speichern (Strg+S). Strg+Z kehrt zur ursprünglichen Datei zurück",
                    "Modifications récupérées : vérifiez-les et enregistrez (Ctrl+S). Ctrl+Z revient au fichier d'origine",
                    "Alterações recuperadas: revise-as e salve (Ctrl+S). Ctrl+Z volta ao arquivo como estava",
                    "Modifiche recuperate: controllale e salva (Ctrl+S). Ctrl+Z torna al file com'era",
                )
                .to_string(),
                Err(e) => failed(pick("recover the changes", "recuperar los cambios", "Wiederherstellen", "Récupération", "recuperar as alterações", "recuperare le modifiche"), e),
            },
            (Err(e), _) => failed(pick("read the recovery copy", "leer la copia de recuperación", "Lesen der Wiederherstellungskopie", "Lecture de la copie de récupération", "ler a cópia de recuperação", "leggere la copia di recupero"), e),
            _ => return,
        };
        *self.status.lk() = Some(msg);
    }

    /// Guarda en otro fichero (elegido por el usuario) y sigue trabajando en él.
    fn save_as(&mut self) {
        let Some(v) = self.viewer.as_mut() else { return };
        let current = self.path.clone();
        let mut dlg = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).set_title(pick("Save as", "Guardar como", "Speichern unter", "Enregistrer sous", "Salvar como", "Salva con nome"));
        if let Some(p) = &current {
            if let Some(dir) = p.parent() {
                dlg = dlg.set_directory(dir);
            }
            if let Some(name) = p.file_name() {
                dlg = dlg.set_file_name(name.to_string_lossy());
            }
        }
        let Some(mut out) = dlg.save_file() else { return };
        if !out.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")) {
            out.set_extension("pdf");
        }
        let msg = match v.save_to(&out) {
            Ok(()) => {
                if let (Some(dir), Some(old)) = (recovery_dir(), current.as_ref()) {
                    visor_core::guardar::borrar_recuperacion(&dir, old);
                }
                registro::documento(Some(&out));
                self.path = Some(out.clone());
                self.disk_stamp = file_stamp(&out);
                self.watch_dirty_notified = false;
                tr!("Saved as {}", "Guardado como {}", "Gespeichert als {}", "Enregistré sous {}", "Salvo como {}", "Salvato come {}", out.display())
            }
            Err(e) => failed(pick("save", "guardar", "Speichern", "Enregistrement", "salvar", "salvare"), e),
        };
        *self.status.lk() = Some(msg);
        self.update_title();
    }

    /// Si hay cambios sin guardar, pregunta. Devuelve false si se cancela.
    fn confirm_discard(&mut self) -> bool {
        if !self.viewer.as_ref().is_some_and(|v| v.is_dirty()) {
            return true;
        }
        let desc = visor_core::i18n::pick(
            "You have unsaved changes. Would you like to save them?",
            "Hay cambios sin guardar. ¿Quieres guardarlos?",
            "Es gibt ungespeicherte Änderungen. Möchten Sie sie speichern?",
            "Vous avez des modifications non enregistrées. Voulez-vous les enregistrer ?",
            "Há alterações não salvas. Deseja salvá-las?",
            "Ci sono modifiche non salvate. Vuoi salvarle?",
        );
        let r = rfd::MessageDialog::new()
            .set_title("Cota PDF")
            .set_description(desc)
            .set_buttons(rfd::MessageButtons::YesNoCancel)
            .show();
        match r {
            rfd::MessageDialogResult::Yes => {
                self.save();
                !self.viewer.as_ref().is_some_and(|v| v.is_dirty())
            }
            rfd::MessageDialogResult::No => {
                if let (Some(dir), Some(p)) = (recovery_dir(), self.path.as_ref()) {
                    visor_core::guardar::borrar_recuperacion(&dir, p);
                }
                true
            }
            _ => false,
        }
    }

    /// Copia el texto seleccionado al portapapeles (en segundo plano: con
    /// miles de páginas tarda un poco y la ventana no debe congelarse).
    fn copy(&mut self) {
        let Some(v) = self.viewer.as_ref().filter(|v| v.has_selection()) else {
            return;
        };
        *self.status.lk() = Some(pick("Copying…", "Copiando…", "Kopiere…", "Copie…", "Copiando…", "Copia in corso…").into());
        let status = self.status.clone();
        let proxy = self.proxy.clone();
        v.copy_selection(Box::new(move |text, pages| {
            let chars = text.chars().count();
            let ok = set_clipboard_text(text);
            *status.lk() = Some(if ok {
                if pages == 1 {
                    tr!("Copied: {chars} characters from 1 page", "Copiado: {chars} caracteres de 1 página", "Kopiert: {chars} Zeichen von 1 Seite", "Copié : {chars} caractères (1 page)", "Copiado: {chars} caracteres de 1 página", "Copiato: {chars} caratteri da 1 pagina")
                } else {
                    tr!("Copied: {chars} characters from {pages} pages", "Copiado: {chars} caracteres de {pages} páginas", "Kopiert: {chars} Zeichen von {pages} Seiten", "Copié : {chars} caractères ({pages} pages)", "Copiado: {chars} caracteres de {pages} páginas", "Copiato: {chars} caratteri da {pages} pagine")
                }
            } else {
                pick("Couldn't copy to the clipboard", "No se pudo copiar al portapapeles", "Kopieren in die Zwischenablage fehlgeschlagen", "Impossible de copier dans le presse-papiers", "Não foi possível copiar para a área de transferência", "Impossibile copiare negli appunti").into()
            });
            let _ = proxy.send_event(Wake);
        }));
    }

    fn toggle_panel(&mut self) {
        if !self.layers.is_empty() {
            self.panel.open = !self.panel.open || self.mpanel.open;
            self.mpanel.open = false;
        }
    }

    /// Abre o cierra el panel «Medidas» (ocupa el sitio del de capas).
    fn toggle_measures(&mut self) {
        if self.viewer.is_none() {
            return;
        }
        self.mpanel.open = !self.mpanel.open;
        self.measure_edit = None;
        if self.mpanel.open {
            self.mpanel.reset_scroll();
        }
    }

    /// Línea de escalas del documento para el panel (y pone en marcha el
    /// repaso de todas las hojas si hace falta).
    fn scale_line(&self) -> ScaleLine {
        let Some(v) = self.viewer.as_ref() else { return ScaleLine::default() };
        v.scan_scales();
        let s = v.scale_summary();
        let (done, total) = v.scan_progress();
        let count = |t: Trust| s.pages[t as usize].len();
        use visor_core::i18n::{current, pick, Lang};
        let mut parts = Vec::new();
        for (t, one, many) in [
            (
                Trust::Verified,
                pick("verified", "verificada", "bestätigt", "vérifiée", "verificada", "verificata"),
                pick("verified", "verificadas", "bestätigt", "vérifiées", "verificadas", "verificate"),
            ),
            (
                Trust::Pdf,
                pick("from PDF", "del PDF", "aus PDF", "du PDF", "do PDF", "dal PDF"),
                pick("from PDF", "del PDF", "aus PDF", "du PDF", "do PDF", "dal PDF"),
            ),
            (
                Trust::Detected,
                pick("unconfirmed", "sin confirmar", "unbestätigt", "non confirmée", "não confirmada", "non confermata"),
                pick("unconfirmed", "sin confirmar", "unbestätigt", "non confirmées", "não confirmadas", "non confermate"),
            ),
            (
                Trust::None,
                pick("no scale", "sin escala", "ohne Maßstab", "sans échelle", "sem escala", "senza scala"),
                pick("no scale", "sin escala", "ohne Maßstab", "sans échelle", "sem escala", "senza scala"),
            ),
        ] {
            match count(t) {
                0 => {}
                1 => parts.push(format!("1 {one}")),
                n => parts.push(format!("{n} {many}")),
            }
        }
        let sheets_lbl = pick("Sheets", "Hojas", "Seiten", "Feuilles", "Folhas", "Fogli");
        let mut text = if parts.is_empty() { String::new() } else { format!("{sheets_lbl}: {}", parts.join(" · ")) };
        if done < total {
            text = match current() {
                Lang::En => format!("Scanning scales… {done} of {total}"),
                Lang::Es => format!("Revisando escalas… {done} de {total}"),
                Lang::De => format!("Maßstäbe prüfen… {done} von {total}"),
                Lang::Fr => format!("Analyse des échelles… {done} sur {total}"),
                Lang::Pt => format!("Verificando escalas… {done} de {total}"),
                Lang::It => format!("Analisi scale… {done} di {total}"),
            };
        }
        let worst = [Trust::None, Trust::Detected, Trust::Pdf, Trust::Verified].into_iter().find(|&t| count(t) > 0);
        ScaleLine { text, color: worst.map(trust_color).unwrap_or(0x8C8F95), review: !s.to_check().is_empty() }
    }

    /// Lleva a la siguiente hoja con la escala por revisar.
    fn review_next(&mut self) {
        let Some(v) = self.viewer.as_mut() else { return };
        let list = v.scale_summary().to_check();
        let cur = v.current_page();
        let Some(&page) = list.iter().find(|&&p| p > cur).or(list.first()) else {
            *self.status.lk() = Some(pick("All scanned sheets have a verified or PDF scale", "Todas las hojas analizadas tienen la escala verificada o del PDF", "Alle geprüften Blätter haben einen bestätigten oder PDF-Maßstab", "Toutes les feuilles analysées ont une échelle vérifiée ou du PDF", "Todas as folhas analisadas têm escala verificada ou do PDF", "Tutti i fogli analizzati hanno una scala verificata o del PDF").into());
            return;
        };
        v.goto_page(page);
        let at = v.page_center(page);
        let s = v.measure_scale(page, at);
        self.scale_at = Some((page, at));
        let left = list.len();
        let msg = if s.trust() == Trust::None {
            tr!(
                "Sheet {}: no scale. If it has a drawing, Measure → Calibrate · {left} left to review",
                "Hoja {}: sin escala. Si tiene un plano, Medir → Calibrar · quedan {left} por revisar",
                "Blatt {}: kein Maßstab. Bei einer Zeichnung: Messen → Kalibrieren · noch {left} zu prüfen",
                "Feuille {} : sans échelle. S'il y a un plan, Mesurer → Calibrer · encore {left} à vérifier",
                "Folha {}: sem escala. Se tiver um desenho, Medir → Calibrar · faltam {left} para revisar",
                "Foglio {}: senza scala. Se c'è un disegno, Misurare → Calibrare · ne restano {left} da controllare",
                page + 1
            )
        } else {
            tr!(
                "Sheet {}: {} unconfirmed. If it's right, press “Confirm” while measuring (or in Measure) · {left} left to review",
                "Hoja {}: {} sin confirmar. Si es correcta, pulsa «Es correcta» al medir (o en Medir) · quedan {left} por revisar",
                "Blatt {}: {} unbestätigt. Wenn korrekt, beim Messen „Bestätigen“ drücken (oder unter Messen) · noch {left} zu prüfen",
                "Feuille {} : {} non confirmée. Si elle est correcte, appuyez sur « Confirmer » en mesurant (ou dans Mesurer) · encore {left} à vérifier",
                "Folha {}: {} não confirmada. Se estiver correta, toque em «Confirmar» ao medir (ou em Medir) · faltam {left} para revisar",
                "Foglio {}: {} non confermata. Se è corretta, premi «Conferma» durante la misura (o in Misura) · ne restano {left} da controllare",
                page + 1,
                describe_scale(&s)
            )
        };
        *self.status.lk() = Some(msg);
    }

    /// Medidas del documento y filas del panel (todas o las de la hoja).
    fn measure_rows(&self) -> (Arc<Vec<(usize, Measure)>>, Vec<MRow>) {
        let Some(v) = self.viewer.as_ref() else { return (Arc::new(Vec::new()), Vec::new()) };
        let ms = v.all_measures();
        let rows = build_rows(&ms, self.mpanel.only_page.then(|| v.current_page()));
        (ms, rows)
    }

    fn measure_panel_click(&mut self) {
        let scale = self.scale();
        let pw = self.mpanel.width(scale) as f32;
        let top = self.zones().top as f64;
        let (x, y) = ((self.mouse.x - self.view_width()) as f32, (self.mouse.y - top) as f32);
        let (ms, rows) = self.measure_rows();
        let Some(action) = self.mpanel.click(x, y, &rows, pw, scale) else { return };
        match action {
            MeasureAction::Scope(only) => {
                self.mpanel.only_page = only;
                self.mpanel.reset_scroll();
            }
            MeasureAction::Export => self.export_measures(),
            MeasureAction::Review => self.review_next(),
            MeasureAction::Go(i) => {
                let Some((page, m)) = ms.get(i).cloned() else { return };
                let Some(v) = self.viewer.as_mut() else { return };
                v.show_rect(page, m.rect);
                self.annot_sel = v.annotations(page).iter().find(|a| a.id == m.id).cloned().map(|a| (page, a));
                let what = describe(&m);
                let value = if m.kind == MKind::Count { String::new() } else { format!(": {}", m.label) };
                *self.status.lk() = Some(tr!("Sheet {} · {what}{value} · Del deletes it", "Hoja {} · {what}{value} · Supr la borra", "Blatt {} · {what}{value} · Entf löscht sie", "Feuille {} · {what}{value} · Suppr la supprime", "Folha {} · {what}{value} · Del a exclui", "Foglio {} · {what}{value} · Canc la elimina", page + 1));
            }
            MeasureAction::Edit(i, ry) => {
                let Some((page, m)) = ms.get(i).cloned() else { return };
                let z = self.zones();
                let row = 26.0 * scale as f64;
                let anchor = (z.vw as f64 - 4.0, ry as f64, z.vw as f64, ry as f64 + row);
                let items = vec![
                    visor_core::i18n::pick("Rename…", "Cambiar el nombre…", "Umbenennen…", "Renommer…", "Renomear…", "Rinomina…").to_string(),
                    visor_core::i18n::pick("Move to another group…", "Mover a otro grupo…", "In andere Gruppe verschieben…", "Déplacer vers un autre groupe…", "Mover para outro grupo…", "Sposta in un altro gruppo…").to_string(),
                ];
                if let Some(t) = self.ui_text.as_ref() {
                    self.measure_edit = Some((page, m.id, Menu::layout(t, items, anchor, (z.vw as i32, z.vh as i32), None, scale)));
                }
            }
        }
    }

    /// Abre la barra para cambiar el nombre o el grupo de una medida.
    fn start_meta_input(&mut self, page: usize, id: ObjRef, group: bool) {
        let Some(v) = self.viewer.as_ref() else { return };
        let ms = v.all_measures();
        let Some((_, m)) = ms.iter().find(|(p, m)| *p == page && m.id == id) else { return };
        let mut te = TextEdit::new(if group { m.group.clone() } else { m.name.clone() });
        te.select_all();
        let what = if group { MInput::Regroup(page, id) } else { MInput::Name(page, id) };
        self.group_input = Some((what, te));
        self.search_open = false;
    }

    /// Guarda las medidas que se ven en el panel como CSV para Excel.
    fn export_measures(&mut self) {
        let Some(v) = self.viewer.as_ref() else { return };
        let page = self.mpanel.only_page.then(|| v.current_page());
        let ms: Vec<(usize, Measure)> = v.all_measures().iter().filter(|(p, _)| page.is_none_or(|c| *p == c)).cloned().collect();
        if ms.is_empty() {
            *self.status.lk() = Some(pick("No measurements to export", "No hay medidas que exportar", "Keine Messungen zum Exportieren", "Aucune mesure à exporter", "Não há medidas para exportar", "Nessuna misura da esportare").into());
            return;
        }
        let stem = self
            .path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| pick("document", "documento", "Dokument", "document", "documento", "documento").into());
        let name = match page {
            Some(p) => tr!("{stem} - measurements sheet {}.csv", "{stem} - medidas hoja {}.csv", "{stem} - Messungen Blatt {}.csv", "{stem} - mesures feuille {}.csv", "{stem} - medidas folha {}.csv", "{stem} - misure foglio {}.csv", p + 1),
            None => tr!("{stem} - measurements.csv", "{stem} - medidas.csv", "{stem} - Messungen.csv", "{stem} - mesures.csv", "{stem} - medidas.csv", "{stem} - misure.csv"),
        };
        let mut dlg = rfd::FileDialog::new().add_filter("Excel (CSV)", &["csv"]).set_file_name(&name);
        if let Some(dir) = self.path.as_ref().and_then(|p| p.parent()) {
            dlg = dlg.set_directory(dir);
        }
        let Some(out) = dlg.save_file() else { return };
        let msg = match std::fs::write(&out, visor_core::panel_medidas::csv(&ms)) {
            Ok(()) => tr!(
                "Exported {} measurements to {} (opens in Excel)",
                "Exportadas {} medidas a {} (se abre con Excel)",
                "{} Messungen exportiert nach {} (öffnet in Excel)",
                "{} mesures exportées vers {} (s'ouvre avec Excel)",
                "Exportadas {} medidas para {} (abre no Excel)",
                "Esportate {} misure in {} (si apre con Excel)",
                ms.len(),
                out.display()
            ),
            Err(e) => failed(pick("export", "exportar", "Exportieren", "Exportation", "exportar", "esportare"), e),
        };
        *self.status.lk() = Some(msg);
    }
}

impl ApplicationHandler<Wake> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        // Icono de la ventana y de la barra de tareas (el del .exe va en build.rs).
        let icon = winit::window::Icon::from_rgba(include_bytes!("../icono_64.rgba").to_vec(), 64, 64).ok();
        let mut attrs = Window::default_attributes()
            .with_title("Cota PDF")
            .with_window_icon(icon.clone())
            .with_inner_size(LogicalSize::new(1400.0, 900.0));
        // Same size, place and maximized state as the last time it was closed.
        if let Some(g) = self.session.window {
            attrs = attrs.with_inner_size(PhysicalSize::new(g.w, g.h)).with_maximized(g.maximized);
            // Only if that place is still on a screen (a monitor may be gone).
            if let Some((x, y)) = g.pos {
                let visible = el.available_monitors().any(|m| {
                    let (p, s) = (m.position(), m.size());
                    let (cx, cy) = (x + 80, y + 20);
                    cx >= p.x && cy >= p.y && cx < p.x + s.width as i32 && cy < p.y + s.height as i32
                });
                if visible {
                    attrs = attrs.with_position(PhysicalPosition::new(x, y));
                }
            }
        }
        #[cfg(windows)]
        let attrs = {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs.with_taskbar_icon(icon)
        };
        let window = Arc::new(
            el.create_window(attrs)
                .expect("no se pudo crear la ventana"),
        );
        let context = Context::new(window.clone()).expect("softbuffer: contexto");
        let surface = Surface::new(&context, window.clone()).expect("softbuffer: superficie");
        self.window = Some(window);
        self.surface = Some(surface);
        let initial = std::mem::take(&mut self.pending_open);
        if initial.is_empty() {
            // Restore previous session's open tabs when launching with no CLI files.
            let prev_tabs: Vec<PathBuf> = self
                .session
                .open_tabs
                .iter()
                .filter(|p| p.is_file())
                .take(8)
                .cloned()
                .collect();
            let prev_active = self.session.active_tab;
            for p in prev_tabs {
                self.open(p);
            }
            if prev_active < self.tabs.len() {
                self.activate_tab(prev_active);
            }
        } else {
            for p in initial {
                self.open(p);
            }
        }
        self.update_title();
        self.open_incoming();
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, _e: Wake) {
        self.wake_pending.store(false, Ordering::Release);
        self.open_incoming();
        self.autosave_tick();
        let _ = self.check_file_watch();
        self.redraw();
    }

    fn new_events(&mut self, el: &ActiveEventLoop, cause: StartCause) {
        if let StartCause::ResumeTimeReached { .. } = cause {
            let now = std::time::Instant::now();
            let watched = self.check_file_watch();
            let render_due = self.render_wake_due.is_some_and(|t| now >= t);
            if render_due {
                self.render_wake_due = None;
            }
            if watched || render_due {
                self.redraw();
            } else if self.viewer.is_some() {
                el.set_control_flow(ControlFlow::WaitUntil(now + std::time::Duration::from_millis(750)));
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let ok = visor_core::motor::sync::guard(|| self.window_event_inner(el, id, event)).is_some();
        if ok {
            self.autosave_tick();
        }
        if !ok {
            // Lo que se estaba haciendo se suelta; el documento sigue abierto.
            self.dragging = false;
            self.drawing = None;
            self.annot_drag = None;
            self.annot_resize = None;
            self.editor_drag = false;
            let msg = registro::ultimo().unwrap_or_else(|| pick("internal error", "fallo interno", "interner Fehler", "erreur interne", "erro interno", "errore interno").into());
            *self.status.lk() = Some(tr!(
                "Internal error ({msg}). It was written to the error log; you can keep working and save",
                "Error interno ({msg}). Se ha anotado en el registro de errores; puedes seguir trabajando y guardar",
                "Interner Fehler ({msg}). Im Fehlerprotokoll vermerkt; Sie können weiterarbeiten und speichern",
                "Erreur interne ({msg}). Notée dans le journal d'erreurs ; vous pouvez continuer et enregistrer",
                "Erro interno ({msg}). Foi registrado no log de erros; você pode continuar trabalhando e salvar",
                "Errore interno ({msg}). Annotato nel registro errori; puoi continuare a lavorare e salvare"
            ));
            self.update_title();
            self.redraw();
        }
    }
}

impl App {
    fn window_event_inner(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                if self.confirm_discard_all() {
                    self.save_session_state();
                    el.exit();
                }
            }
            WindowEvent::Resized(_) => {
                self.track_window_geom();
                self.redraw();
            }
            WindowEvent::Moved(_) => self.track_window_geom(),
            WindowEvent::RedrawRequested => {
                let z = self.zones();
                let local = Some(self.local());
                let measure_pt = local.map(|(x, y)| self.measure_point(x, y)).unwrap_or((0.0, 0.0));
                let measuring = self.measuring();
                let mode = self.measure_mode();
                let mrows = if self.mpanel.open { self.measure_rows().1 } else { Vec::new() };
                let mscales = if self.mpanel.open { self.scale_line() } else { ScaleLine::default() };
                let (Some(win), Some(surface)) = (&self.window, &mut self.surface) else {
                    return;
                };
                let size = win.inner_size();
                let (Some(w), Some(h)) =
                    (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
                else {
                    return;
                };
                if surface.resize(w, h).is_err() {
                    return;
                }
                let Ok(mut buf) = surface.buffer_mut() else {
                    return;
                };
                let scale = win.scale_factor() as f32;
                let (fw, fh) = (w.get() as usize, h.get() as usize);
                let (vw, vh) = (z.vw as usize, z.vh as usize);
                if self.ui_text.is_none() {
                    self.ui_text = Text::new(false);
                }
                // 1. Documento y lo que va encima: cuando no hay paneles laterales,
                // pintamos directamente en `buf` sin copiar un búfer intermedio.
                let direct = z.left == 0 && vw == fw && (z.top as usize + vh) <= fh;
                let view_px: &mut [u32] = if direct {
                    let top = z.top as usize * fw;
                    &mut buf[top..top + vw * vh]
                } else {
                    if self.viewer.is_none() {
                        buf.fill(0x3B3E43);
                    }
                    self.view_buf.resize(vw * vh, 0);
                    &mut self.view_buf
                };
                let wake = match &mut self.viewer {
                    Some(v) => {
                        self.panel.note = (!v.current_page_uses_layers())
                            .then(|| {
                                pick("This sheet doesn't use layers", "Esta hoja no usa capas", "Dieses Blatt verwendet keine Ebenen", "Cette feuille n'utilise pas de calques", "Esta folha não usa camadas", "Questo foglio non usa livelli")
                                    .to_string()
                            });
                        v.render(view_px, vw as u32, vh as u32)
                    }
                    None => {
                        if let Some(t) = self.ui_text.as_mut() {
                            let mut cv = Canvas {
                                px: view_px,
                                w: vw,
                                h: vh,
                            };
                            let existing: Vec<(String, String, usize)> = self
                                .session
                                .existing_recents()
                                .into_iter()
                                .take(7)
                                .map(|r| {
                                    let name = r
                                        .path
                                        .file_name()
                                        .map(|s| s.to_string_lossy().into_owned())
                                        .unwrap_or_else(|| r.path.to_string_lossy().into_owned());
                                    let folder = r
                                        .path
                                        .parent()
                                        .map(|p| p.to_string_lossy().into_owned())
                                        .unwrap_or_default();
                                    (name, folder, r.page)
                                })
                                .collect();
                            let entries: Vec<RecentEntry<'_>> = existing
                                .iter()
                                .map(|(n, f, p)| RecentEntry {
                                    name: n.as_str(),
                                    folder: f.as_str(),
                                    page: *p,
                                })
                                .collect();
                            self.welcome_hits = Some(draw_welcome_with_recents(&mut cv, t, &entries, local, scale));
                        } else {
                            self.welcome_hits = None;
                            view_px.fill(0x20232B);
                        }
                        None
                    }
                };
                let sel_box = self.viewer.as_ref().and_then(|v| v.selection_box());
                if let (Some((page, a)), Some(v)) = (self.annot_sel.as_ref(), self.viewer.as_ref()) {
                    let fresh = v.annotations(*page).iter().find(|x| x.id == a.id).cloned();
                    self.annot_sel = fresh.map(|f| (*page, f));
                }
                if let (Some((page, a)), Some(v)) = (self.hover_annot.as_ref(), self.viewer.as_ref()) {
                    let fresh = v.annotations(*page).iter().find(|x| x.id == a.id).cloned();
                    self.hover_annot = fresh.filter(|f| !f.contents.trim().is_empty()).map(|f| (*page, f));
                }
                let cross = matches!(
                    self.place,
                    Some(Place::Pen | Place::Shape(_) | Place::Cover | Place::Measure | Place::Path(_) | Place::Count | Place::Calibrate)
                );
                if cross != self.cursor_cross {
                    self.cursor_cross = cross;
                    win.set_cursor(if cross { CursorIcon::Crosshair } else { CursorIcon::Default });
                    self.cursor_text = false;
                    self.cursor_field = false;
                }
                self.action_bar = None;
                self.style_bar = None;
                self.sign_bar = None;
                self.color_picker_layout = None;
                self.editor_box = None;
                self.top_bar = None;
                self.badge_rect = None;
                self.badge_btn = None;
                {
                    let mut cv = Canvas {
                        px: view_px,
                        w: vw,
                        h: vh,
                    };
                    if let (Some(edit), Some(sb), Some(t)) = (&self.editing, sel_box, self.ui_text.as_mut()) {
                        let hint = visor_core::i18n::pick(
                            "Enter · Esc",
                            "Intro · Esc",
                            "Eingabe · Esc",
                            "Entrée · Échap",
                            "Enter · Esc",
                            "Invio · Esc",
                        );
                        self.editor_box = Some(draw_inline_editor_at(
                            &mut cv,
                            t,
                            sb,
                            edit.text(),
                            edit.cursor(),
                            edit.selection(),
                            hint,
                            scale,
                        ));
                    } else if let (Some(edit), Some(t)) = (&self.editing, self.ui_text.as_mut()) {
                        self.top_bar = Some(draw_input_bar_at(
                            &mut cv,
                            t,
                            vw as i32,
                            edit.text(),
                            edit.cursor(),
                            edit.selection(),
                            pick("New text", "Texto nuevo", "Neuer Text", "Nouveau texte", "Novo texto", "Nuovo testo"),
                            pick("Enter applies · Esc cancels", "Intro aplica · Esc cancela", "Enter übernimmt · Esc bricht ab", "Entrée applique · Échap annule", "Enter aplica · Esc cancela", "Invio applica · Esc annulla"),
                            false,
                            local,
                            scale,
                        ));
                    } else if let (Some((what, edit)), Some(t)) = (&self.group_input, self.ui_text.as_mut()) {
                        let (ph, hint) = match what {
                            MInput::Group => (
                                visor_core::i18n::pick("Group for new measurements (Flooring, Walls, Doors…)", "Grupo de las medidas nuevas (Solados, Muros, Puertas...)", "Gruppe für neue Messungen (Böden, Wände, Türen…)", "Groupe des nouvelles mesures (Sols, Murs, Portes…)", "Grupo das novas medidas (Pisos, Paredes, Portas…)", "Gruppo per nuove misure (Pavimenti, Muri, Porte…)"),
                                visor_core::i18n::pick("Enter applies · empty = ungrouped · Esc cancels", "Intro aplica · vacío = sin grupo · Esc cancela", "Eingabe übernimmt · leer = ohne Gruppe · Esc bricht ab", "Entrée applique · vide = sans groupe · Échap annule", "Enter aplica · vazio = sem grupo · Esc cancela", "Invio applica · vuoto = senza gruppo · Esc annulla"),
                            ),
                            MInput::Name(..) => (
                                visor_core::i18n::pick("Measurement name (Living room, North wall…)", "Nombre de la medida (Salón, Muro norte...)", "Name der Messung (Wohnzimmer, Nordwand…)", "Nom de la mesure (Salon, Mur nord…)", "Nome da medida (Sala, Parede norte…)", "Nome della misura (Soggiorno, Muro nord…)"),
                                visor_core::i18n::pick("Enter applies · Esc cancels", "Intro aplica · Esc cancela", "Eingabe übernimmt · Esc bricht ab", "Entrée applique · Échap annule", "Enter aplica · Esc cancela", "Invio applica · Esc annulla"),
                            ),
                            MInput::Regroup(..) => (
                                visor_core::i18n::pick("Group for this measurement", "Grupo de esta medida", "Gruppe dieser Messung", "Groupe de cette mesure", "Grupo desta medida", "Gruppo di questa misura"),
                                visor_core::i18n::pick("Enter applies · empty = ungrouped · Esc cancels", "Intro aplica · vacío = sin grupo · Esc cancela", "Eingabe übernimmt · leer = ohne Gruppe · Esc bricht ab", "Entrée applique · vide = sans groupe · Échap annule", "Enter aplica · vazio = sem grupo · Esc cancela", "Invio applica · vuoto = senza gruppo · Esc annulla"),
                            ),
                        };
                        self.top_bar = Some(draw_input_bar_at(
                            &mut cv,
                            t,
                            vw as i32,
                            edit.text(),
                            edit.cursor(),
                            edit.selection(),
                            ph,
                            hint,
                            false,
                            local,
                            scale,
                        ));
                    } else if self.search_open {
                        let status = match self.viewer.as_ref().and_then(|v| v.search_status()) {
                            None => String::new(),
                            Some((0, _, true, _, _)) => visor_core::i18n::pick(
                                "No results",
                                "Sin resultados",
                                "Keine Treffer",
                                "Aucun résultat",
                                "Sem resultados",
                                "Nessun risultato",
                            ).into(),
                            Some((n, cur, done, scanned, total)) => {
                                let of = visor_core::i18n::pick("of", "de", "von", "sur", "de", "di");
                                let mut s = match cur {
                                    Some(c) => format!("{c} {of} {n}"),
                                    None => format!("{n}"),
                                };
                                if !done {
                                    s.push_str(&format!("  ({}%)", scanned * 100 / total.max(1)));
                                }
                                s
                            }
                        };
                        if let Some(t) = self.ui_text.as_mut() {
                            self.top_bar =
                                Some(draw_search_bar(&mut cv, t, vw as i32, &self.query, &status, local, scale));
                        }
                    }
                    // Texto libre que se está escribiendo.
                    if let (Some((_, _, sp, text)), Some(v), Some(t)) =
                        (&self.text_input, self.viewer.as_ref(), self.ui_text.as_mut())
                    {
                        let hgt = (12.0 * v.zoom()).max(14.0);
                        let hint = match self.text_target {
                            TextTarget::Free => visor_core::i18n::pick("Shift+Enter: new line · Enter: place · Esc: cancel", "Mayús+Intro: nueva línea · Intro: colocar · Esc: cancelar", "Umschalt+Eingabe: neue Zeile · Eingabe: platzieren · Esc: abbrechen", "Maj+Entrée : nouvelle ligne · Entrée : placer · Échap : annuler", "Shift+Enter: nova linha · Enter: inserir · Esc: cancelar", "Maiusc+Invio: nuova riga · Invio: inserisci · Esc: annulla"),
                            TextTarget::Note => visor_core::i18n::pick("Note · Shift+Enter: new line · Enter: save · Esc: cancel", "Nota · Mayús+Intro: nueva línea · Intro: guardar · Esc: cancelar", "Notiz · Umschalt+Eingabe: neue Zeile · Eingabe: speichern · Esc: abbrechen", "Note · Maj+Entrée : nouvelle ligne · Entrée : enregistrer · Échap : annuler", "Nota · Shift+Enter: nova linha · Enter: salvar · Esc: cancelar", "Nota · Maiusc+Invio: nuova riga · Invio: salva · Esc: annulla"),
                            TextTarget::Comment(id) => {
                                let is_free = self.annot_sel.as_ref().is_some_and(|(_, a)| a.id == id && a.subtype == "FreeText");
                                if is_free {
                                    visor_core::i18n::pick("Edit text · Shift+Enter: new line · Enter: save · Esc: cancel", "Editar texto · Mayús+Intro: nueva línea · Intro: guardar · Esc: cancelar", "Text bearbeiten · Umschalt+Eingabe: neue Zeile · Eingabe: speichern · Esc: abbrechen", "Modifier le texte · Maj+Entrée : nouvelle ligne · Entrée : enregistrer · Échap : annuler", "Editar texto · Shift+Enter: nova linha · Enter: salvar · Esc: cancelar", "Modifica testo · Maiusc+Invio: nuova riga · Invio: salva · Esc: annulla")
                                } else {
                                    visor_core::i18n::pick("Comment · Shift+Enter: new line · Enter: save · Esc: cancel", "Comentario · Mayús+Intro: nueva línea · Intro: guardar · Esc: cancelar", "Kommentar · Umschalt+Eingabe: neue Zeile · Eingabe: speichern · Esc: abbrechen", "Commentaire · Maj+Entrée : nouvelle ligne · Entrée : enregistrer · Échap : annuler", "Comentário · Shift+Enter: nova linha · Enter: salvar · Esc: cancelar", "Commento · Maiusc+Invio: nuova riga · Invio: salva · Esc: annulla")
                                }
                            }
                            TextTarget::Calibrate(_) => visor_core::i18n::pick("Actual length? (e.g. 3.5 m · 350 cm · 1:50) · Enter", "¿Cuánto mide en realidad? (3,5 m · 350 cm · 1:50) · Intro", "Tatsächliche Länge? (z. B. 3,5 m · 350 cm · 1:50) · Eingabe", "Longueur réelle ? (3,5 m · 350 cm · 1:50) · Entrée", "Medida real? (3,5 m · 350 cm · 1:50) · Enter", "Misura reale? (3,5 m · 350 cm · 1:50) · Invio"),
                        };
                        self.editor_box = Some(draw_inline_editor_at(
                            &mut cv,
                            t,
                            (sp.0, sp.1, sp.0 + 220.0 * scale as f64, sp.1 + hgt),
                            text.text(),
                            text.cursor(),
                            text.selection(),
                            hint,
                            scale,
                        ));
                    }
                    // Medida o calibración que se está trazando, y área en curso.
                    if let (Some(v), Some(t), Some(place)) = (self.viewer.as_ref(), self.ui_text.as_mut(), self.place) {
                        let w = (2.0 * scale).max(1.5);
                        if let (Some((page, pts)), Place::Measure | Place::Calibrate) = (&self.drawing, place) {
                            if let (Some(&a), Some(&b)) = (pts.first(), pts.last()) {
                                let (a, b) = ((a.0 as f32, a.1 as f32), (b.0 as f32, b.1 as f32));
                                draw_stroke(&mut cv, &[a, b], w, 0x1F6FE0);
                                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                                let l = dx.hypot(dy).max(1e-3);
                                let (nx, ny) = (-dy / l * 7.0 * scale, dx / l * 7.0 * scale);
                                for p in [a, b] {
                                    draw_stroke(&mut cv, &[(p.0 - nx, p.1 - ny), (p.0 + nx, p.1 + ny)], w, 0x1F6FE0);
                                }
                                let pa = v.page_point_on(*page, a.0 as f64, a.1 as f64);
                                let pb = v.page_point_on(*page, b.0 as f64, b.1 as f64);
                                if let (Some(pa), Some(pb)) = (pa, pb) {
                                    let len = ((pb.x - pa.x) as f64).hypot((pb.y - pa.y) as f64);
                                    let label = if place == Place::Calibrate {
                                        pick("Release and type the real length", "Suelta y escribe la medida real", "Loslassen und die echte Länge eingeben", "Relâchez et saisissez la mesure réelle", "Solte e digite a medida real", "Rilascia e scrivi la misura reale").to_string()
                                    } else if v.page_measure(*page).is_none() {
                                        pick("Analyzing the sheet…", "Analizando la hoja…", "Blatt wird analysiert…", "Analyse de la feuille…", "Analisando a folha…", "Analisi del foglio…").to_string()
                                    } else {
                                        v.measure_scale(*page, pa).fmt_distance(len)
                                    };
                                    draw_tag(&mut cv, t, b.0 as f64, b.1 as f64, &label, scale);
                                }
                            }
                        }
                        if let (Some((page, pts)), Place::Path(kind)) = (&self.area_pts, place) {
                            let mut sp: Vec<(f32, f32)> = pts
                                .iter()
                                .filter_map(|p| v.page_to_screen(*page, *p))
                                .map(|(x, y)| (x as f32, y as f32))
                                .collect();
                            let mut all = pts.clone();
                            if local.is_some() {
                                let (mx, my) = measure_pt;
                                sp.push((mx as f32, my as f32));
                                if let Some(p) = v.page_point_on(*page, mx, my) {
                                    all.push(p);
                                }
                            }
                            if sp.len() >= 2 {
                                let mut line = sp.clone();
                                if kind != MKind::Polyline {
                                    line.push(sp[0]);
                                }
                                draw_stroke(&mut cv, &line, w, 0x1F6FE0);
                            }
                            for &(x, y) in &sp[..pts.len().min(sp.len())] {
                                let r = 3.5 * scale;
                                cv.fill((x - r) as i32, (y - r) as i32, (x + r) as i32, (y + r) as i32, 0x1F6FE0);
                            }
                            if let (Some(_), true) = (local, all.len() >= kind.min_points()) {
                                let s = v.measure_scale(*page, all[0]);
                                let (_, _, label) = visor_core::motor::medidas::evaluate(kind, &all, &s);
                                draw_tag(&mut cv, t, measure_pt.0, measure_pt.1, &label, scale);
                            }
                        }
                        // Imán: dónde se ha enganchado el cursor.
                        if let Some((page, sn)) = self.snap.filter(|_| measuring) {
                            if let Some((x, y)) = v.page_to_screen(page, sn.pt) {
                                let (x, y) = (x as f32, y as f32);
                                let r = 6.0 * scale;
                                let c = 0xFF7A00;
                                let lw = (1.8 * scale).max(1.5);
                                match sn.kind {
                                    SnapKind::End => draw_stroke(
                                        &mut cv,
                                        &[(x - r, y - r), (x + r, y - r), (x + r, y + r), (x - r, y + r), (x - r, y - r)],
                                        lw,
                                        c,
                                    ),
                                    SnapKind::Cross => {
                                        draw_stroke(&mut cv, &[(x - r, y - r), (x + r, y + r)], lw, c);
                                        draw_stroke(&mut cv, &[(x - r, y + r), (x + r, y - r)], lw, c);
                                    }
                                    SnapKind::Mid => draw_stroke(
                                        &mut cv,
                                        &[(x, y - r), (x + r, y + r * 0.8), (x - r, y + r * 0.8), (x, y - r)],
                                        lw,
                                        c,
                                    ),
                                    SnapKind::Line => draw_stroke(
                                        &mut cv,
                                        &[(x, y - r), (x + r, y), (x, y + r), (x - r, y), (x, y - r)],
                                        lw,
                                        c,
                                    ),
                                }
                            }
                        }
                        // Escala de la hoja bajo el ratón (siempre a la vista al medir).
                        if measuring {
                            // El punto de la escala: el de debajo del ratón, salvo
                            // si va hacia la etiqueta (para pulsar «Es correcta»).
                            let on_badge = local.is_some_and(|(x, y)| {
                                self.last_badge.is_some_and(|r| x as i32 >= r.0 - 8 && x as i32 <= r.2 + 140 && y as i32 >= r.1 - 8 && y as i32 <= r.3 + 8)
                            });
                            if let Some(h) = local.filter(|_| !on_badge).and_then(|(x, y)| v.page_point(x, y)) {
                                self.scale_at = Some(h);
                            }
                            let at = self
                                .scale_at
                                .filter(|(p, _)| *p < v.page_count())
                                .unwrap_or((v.current_page(), Pt::new(0.0, 0.0)));
                            let (label, trust) = if v.page_measure(at.0).is_none() {
                                v.want_measure(at.0);
                                (pick("Analyzing the sheet…", "Analizando la hoja…", "Blatt wird analysiert…", "Analyse de la feuille…", "Analisando a folha…", "Analisi del foglio…").to_string(), None)
                            } else {
                                let s = v.measure_scale(at.0, at.1);
                                let mut l = describe_scale(&s);
                                if let Some(w) = scale_warning(&s) {
                                    l.push_str(&format!(" · {}: {w}", pick("note", "ojo", "Achtung", "attention", "atenção", "attenzione")));
                                }
                                if v.has_zones(at.0) && s.trust() != Trust::None {
                                    l.push_str(pick(" · sheet with drawings at different scales", " · hoja con dibujos a distinta escala", " · Blatt mit Zeichnungen in verschiedenen Maßstäben", " · feuille avec des dessins à différentes échelles", " · folha com desenhos em escalas diferentes", " · foglio con disegni a scale diverse"));
                                }
                                (l, Some(s.trust()))
                            };
                            let top = if self.top_bar.is_some() { 52.0 } else { 10.0 };
                            let group = v.measure_group();
                            let badge = if group.is_empty() {
                                format!("{mode} · {label}")
                            } else {
                                tr!("{mode} · Group “{group}” · {label}", "{mode} · Grupo «{group}» · {label}", "{mode} · Gruppe „{group}“ · {label}", "{mode} · Groupe « {group} » · {label}", "{mode} · Grupo «{group}» · {label}", "{mode} · Gruppo «{group}» · {label}")
                            };
                            let (tt, color) = match trust {
                                Some(tr) => (trust_text(tr), trust_color(tr)),
                                None => ("", 0x8C8F95),
                            };
                            let button = (trust == Some(Trust::Detected)).then(|| {
                                visor_core::i18n::pick("Confirm", "Es correcta", "Bestätigen", "Confirmer", "Confirmar", "Conferma")
                            });
                            let (r, b) = draw_scale_badge(
                                &mut cv,
                                t,
                                10.0 * scale as f64,
                                top * scale as f64,
                                &badge,
                                tt,
                                color,
                                button,
                                local,
                                scale,
                            );
                            self.badge_rect = Some(r);
                            self.badge_btn = b;
                            self.last_badge = Some(r);
                        }
                    }
                    // Live stroke or shape preview using the active annotation style.
                    if let (Some((_, pts)), Some(v), Some(place)) = (&self.drawing, self.viewer.as_ref(), self.place) {
                        let draw_pt = self.annot_style.draw_width_pt;
                        let draw_col = self.annot_style.draw_color;
                        let cover_col = self.annot_style.cover_rgb().0;
                        let w = (draw_pt * v.zoom()) as f32;
                        let f: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| (x as f32, y as f32)).collect();
                        match place {
                            Place::Cover if f.len() >= 2 => {
                                let (a, b) = (f[0], f[f.len() - 1]);
                                let (x0, y0, x1, y1) = (a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1));
                                cv.fill(x0 as i32, y0 as i32, x1 as i32, y1 as i32, cover_col);
                                draw_annot_frame(&mut cv, (x0 as f64, y0 as f64, x1 as f64, y1 as f64), false, scale);
                            }
                            Place::Pen => draw_stroke(&mut cv, &f, w, draw_col),
                            Place::Shape(kind) if f.len() >= 2 => {
                                let (a, b) = (f[0], f[f.len() - 1]);
                                match kind {
                                    Shape::Rect => draw_stroke(
                                        &mut cv,
                                        &[(a.0, a.1), (b.0, a.1), (b.0, b.1), (a.0, b.1), (a.0, a.1)],
                                        w,
                                        draw_col,
                                    ),
                                    Shape::Ellipse => {
                                        let (cx, cy) = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
                                        let (rx, ry) = ((b.0 - a.0).abs() / 2.0, (b.1 - a.1).abs() / 2.0);
                                        let e: Vec<(f32, f32)> = (0..=72)
                                            .map(|i| {
                                                let t = i as f32 / 72.0 * std::f32::consts::TAU;
                                                (cx + rx * t.cos(), cy + ry * t.sin())
                                            })
                                            .collect();
                                        draw_stroke(&mut cv, &e, w, draw_col);
                                    }
                                    Shape::Line | Shape::Arrow => {
                                        draw_stroke(&mut cv, &[a, b], w, draw_col);
                                        if kind == Shape::Arrow {
                                            let [h1, h2] = visor_core::motor::annot::arrow_head(
                                                (a.0 as f64, a.1 as f64),
                                                (b.0 as f64, b.1 as f64),
                                                draw_pt * v.zoom(),
                                            );
                                            draw_stroke(
                                                &mut cv,
                                                &[(h1.0 as f32, h1.1 as f32), b, (h2.0 as f32, h2.1 as f32)],
                                                w,
                                                draw_col,
                                            );
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    // Floating annotation style bar when Pen, Shape, or Cover is active.
                    if matches!(self.place, Some(Place::Pen | Place::Shape(_) | Place::Cover))
                        && self.top_bar.is_none()
                        && self.text_input.is_none()
                        && self.viewer.is_some()
                    {
                        if let Some(t) = self.ui_text.as_mut() {
                            self.style_bar = Some(draw_style_bar(
                                &mut cv,
                                t,
                                self.annot_style,
                                self.place == Some(Place::Cover),
                                local,
                                scale,
                            ));
                        }
                    }
                    // Floating signature bar (resize / change / delete saved signature).
                    if self.place == Some(Place::Sign)
                        && self.signature.is_some()
                        && self.top_bar.is_none()
                        && self.viewer.is_some()
                    {
                        if let Some(t) = self.ui_text.as_mut() {
                            self.sign_bar = Some(draw_sign_bar(&mut cv, t, self.sign_width, local, scale));
                        }
                    }
                    // EditText hover highlight: outline the exact text line under the cursor so 1-click editing is obvious.
                    if self.place == Some(Place::EditText) && self.editing.is_none() {
                        if let (Some(v), Some((mx, my))) = (self.viewer.as_ref(), local) {
                            if let Some((_, _, _, lb)) = v.text_line_at(mx, my) {
                                draw_annot_frame(&mut cv, lb, false, scale);
                            }
                        }
                    }
                    // Live signature preview following the cursor before placing (strokes or imported image).
                    if let (Some(Place::Sign), Some(sig), Some(v), Some((mx, my))) =
                        (self.place, &self.signature, self.viewer.as_ref(), local)
                    {
                        let over_sign_bar = self.sign_bar.as_ref().is_some_and(|b| b.contains(mx, my));
                        if !over_sign_bar {
                            match sig {
                                SavedSignature::Strokes(strokes_norm) => {
                                    let (w, h) = sig_size(strokes_norm);
                                    let k = (self.sign_width * v.zoom()) as f32 / w;
                                    let stroke_w = (1.6 * (self.sign_width / SIGN_WIDTH).sqrt()).clamp(0.8, 3.6);
                                    for s in strokes_norm {
                                        let pts: Vec<(f32, f32)> = s
                                            .iter()
                                            .map(|&(x, y)| (mx as f32 + (x - w / 2.0) * k, my as f32 - (y - h / 2.0) * k))
                                            .collect();
                                        draw_stroke(&mut cv, &pts, (stroke_w * v.zoom()) as f32, 0x2A3C8A);
                                    }
                                }
                                SavedSignature::Image(img) => {
                                    let aspect = img.height.max(1) as f32 / img.width.max(1) as f32;
                                    let sw = (self.sign_width * v.zoom()) as f32;
                                    let sh = sw * aspect;
                                    let r = (mx as f32 - sw * 0.5, my as f32 - sh * 0.5, mx as f32 + sw * 0.5, my as f32 + sh * 0.5);
                                    draw_rgba_preview(&mut cv, &img.rgba, img.width, img.height, r, 220);
                                    draw_annot_frame(&mut cv, (r.0 as f64, r.1 as f64, r.2 as f64, r.3 as f64), false, scale);
                                }
                            }
                        }
                    }
                    // Live image preview following the cursor before placing (Tool::Image).
                    if let (Some(Place::Image), Some(img), Some(v), Some((mx, my))) =
                        (self.place, &self.pending_image, self.viewer.as_ref(), local)
                    {
                        let aspect = img.height.max(1) as f32 / img.width.max(1) as f32;
                        let sw = (self.image_width * v.zoom()) as f32;
                        let sh = sw * aspect;
                        let r = (mx as f32 - sw * 0.5, my as f32 - sh * 0.5, mx as f32 + sw * 0.5, my as f32 + sh * 0.5);
                        draw_rgba_preview(&mut cv, &img.rgba, img.width, img.height, r, 215);
                        draw_annot_frame(&mut cv, (r.0 as f64, r.1 as f64, r.2 as f64, r.3 as f64), false, scale);
                    }
                    // Campo de formulario en edición y desplegable abierto.
                    if let (Some((fi, wi, text)), Some(v), Some(t)) =
                        (&self.field_edit, self.viewer.as_ref(), self.ui_text.as_mut())
                    {
                        if let Some(b) = v.widget_box(*fi, *wi) {
                            // En campos altos (varias líneas), letra de tamaño normal.
                            let b = (b.0, b.1, b.2, b.3.min(b.1 + 26.0 * scale as f64));
                            let hint = if v.form_fields().get(*fi).is_some_and(field_is_multiline) {
                                pick("Shift+Enter: new line · Enter: apply · Tab: next", "Mayús+Intro: nueva línea · Intro: aplicar · Tab: siguiente", "Umschalt+Enter: neue Zeile · Enter: übernehmen · Tab: weiter", "Maj+Entrée : nouvelle ligne · Entrée : appliquer · Tab : suivant", "Shift+Enter: nova linha · Enter: aplicar · Tab: próximo", "Maiusc+Invio: nuova riga · Invio: applica · Tab: successivo")
                            } else {
                                pick("Enter: apply · Tab or Shift+Enter: next · Esc: cancel", "Intro: aplicar · Tab o Mayús+Intro: siguiente · Esc: cancelar", "Enter: übernehmen · Tab oder Umschalt+Enter: weiter · Esc: abbrechen", "Entrée : appliquer · Tab ou Maj+Entrée : suivant · Échap : annuler", "Enter: aplicar · Tab ou Shift+Enter: próximo · Esc: cancelar", "Invio: applica · Tab o Maiusc+Invio: successivo · Esc: annulla")
                            };
                            self.editor_box =
                                Some(draw_inline_editor_at(&mut cv, t, b, text.text(), text.cursor(), text.selection(), hint, scale));
                        }
                    }
                    if let (Some((_, m)), Some(t)) = (&self.field_menu, self.ui_text.as_mut()) {
                        m.draw(&mut cv, t, local, scale);
                    }
                    if let (Some(m), Some(t)) = (&self.measure_menu, self.ui_text.as_mut()) {
                        m.draw(&mut cv, t, local, scale);
                    }
                    if let (Some((_, _, m)), Some(t)) = (&self.measure_edit, self.ui_text.as_mut()) {
                        m.draw(&mut cv, t, local, scale);
                    }
                    // Páginas que el PDF trae dañadas: aviso en su lugar.
                    if let (Some(v), Some(t)) = (self.viewer.as_ref(), self.ui_text.as_mut()) {
                        for (page, b) in v.failed_pages() {
                            let (x0, y0, x1, y1) = (b.0.max(0.0), b.1.max(0.0), b.2.min(vw as f64), b.3.min(vh as f64));
                            if x1 <= x0 || y1 <= y0 {
                                continue;
                            }
                            cv.fill(x0 as i32, y0 as i32, x1 as i32, y1 as i32, 0xF1F1F1);
                            let size = 15.0 * scale;
                            let l1 = match visor_core::i18n::current() {
                                visor_core::i18n::Lang::En => format!("Could not display page {}", page + 1),
                                visor_core::i18n::Lang::Es => format!("No se pudo mostrar la página {}", page + 1),
                                visor_core::i18n::Lang::De => format!("Seite {} konnte nicht angezeigt werden", page + 1),
                                visor_core::i18n::Lang::Fr => format!("Impossible d'afficher la page {}", page + 1),
                                visor_core::i18n::Lang::Pt => format!("Não foi possível exibir a página {}", page + 1),
                                visor_core::i18n::Lang::It => format!("Impossibile visualizzare la pagina {}", page + 1),
                            };
                            let l2 = visor_core::i18n::pick(
                                "This page contains a PDF error; the rest of the document still works.",
                                "El PDF tiene un error en ella; el resto del documento funciona.",
                                "Diese Seite enthält einen PDF-Fehler; der Rest des Dokuments funktioniert.",
                                "Cette page contient une erreur PDF ; le reste du document fonctionne.",
                                "Esta página tem um erro no PDF; o restante do documento funciona.",
                                "Questa pagina contiene un errore PDF; il resto del documento funziona.",
                            );
                            let cx = (b.0 + b.2) / 2.0;
                            let cy = ((b.1 + b.3) / 2.0).clamp(y0 + 40.0, (y1 - 20.0).max(y0 + 40.0));
                            let w1 = t.width(&l1, size) as f64;
                            let w2 = t.width(l2, size * 0.85) as f64;
                            t.draw(&mut cv, (cx - w1 / 2.0) as f32, cy as f32, &l1, size, 0x444444);
                            t.draw(&mut cv, (cx - w2 / 2.0) as f32, (cy + size as f64 * 1.6) as f32, l2, size * 0.85, 0x777777);
                        }
                    }
                    // Barras de desplazamiento.
                    self.scrollbars = (None, None);
                    if let Some(v) = self.viewer.as_ref() {
                        let (py, vy, ty) = v.scroll_v();
                        let (px, vx, tx) = v.scroll_h();
                        let both = ty > vy + 0.5 && tx > vx + 0.5;
                        let sv = Scrollbar::layout(true, vw as i32, vh as i32, py, vy, ty, both, scale);
                        let sh = Scrollbar::layout(false, vw as i32, vh as i32, px, vx, tx, both, scale);
                        for sb in [sv, sh].into_iter().flatten() {
                            let dragging = self.drag_scroll.is_some_and(|(vert, _)| vert == sb.vertical);
                            let hover = local.is_some_and(|(x, y)| sb.in_track(x, y));
                            sb.draw(&mut cv, hover, dragging, scale);
                        }
                        // Al arrastrar la vertical: en qué página se está.
                        if let (Some(sb), Some((true, _)), Some(t)) = (sv, self.drag_scroll, self.ui_text.as_mut()) {
                            let label = match visor_core::i18n::current() {
                                visor_core::i18n::Lang::En => format!("Page {} of {}", v.current_page() + 1, v.page_count()),
                                visor_core::i18n::Lang::Es => format!("Página {} de {}", v.current_page() + 1, v.page_count()),
                                visor_core::i18n::Lang::De => format!("Seite {} von {}", v.current_page() + 1, v.page_count()),
                                visor_core::i18n::Lang::Fr => format!("Page {} sur {}", v.current_page() + 1, v.page_count()),
                                visor_core::i18n::Lang::Pt => format!("Página {} de {}", v.current_page() + 1, v.page_count()),
                                visor_core::i18n::Lang::It => format!("Pagina {} di {}", v.current_page() + 1, v.page_count()),
                            };
                            draw_scroll_bubble(&mut cv, t, &sb, &label, scale);
                        }
                        self.scrollbars = (sv, sh);
                    }
                    // Barra flotante sobre la selección (al soltar el ratón).
                    if self.editing.is_none() && !self.drag_select {
                        if let (Some(sb), Some(t)) = (sel_box, self.ui_text.as_mut()) {
                            let bar = ActionBar::layout_styled(t, sb, (vw as i32, vh as i32), self.annot_style, scale);
                            bar.draw(&mut cv, t, local, scale);
                            self.action_bar = Some(bar);
                        }
                    }
                    // Anotación seleccionada: marco (desplazado si se arrastra) y su barra.
                    if let (Some((page, a)), Some(v)) = (&self.annot_sel, self.viewer.as_ref()) {
                        if let Some(mut b) = v.page_rect_box(*page, a.rect) {
                            if let (Some(st), Some((mx, my))) = (self.annot_drag, local) {
                                let (dx, dy) = (mx - st.0, my - st.1);
                                b = (b.0 + dx, b.1 + dy, b.2 + dx, b.3 + dy);
                            }
                            if let (Some((h, st)), Some((mx, my))) = (self.annot_resize, local) {
                                b = resized_box(b, h, mx - st.0, my - st.1);
                                if a.is_cover() {
                                    cv.fill(b.0 as i32, b.1 as i32, b.2 as i32, b.3 as i32, 0xFFFFFF);
                                }
                            }
                            draw_annot_frame(&mut cv, b, a.resizable(), scale);
                            if self.annot_drag.is_none() && self.annot_resize.is_none() && self.text_input.is_none() && sel_box.is_none() {
                                if let Some(t) = self.ui_text.as_mut() {
                                    let items = if a.subtype == "FreeText" { freetext_actions() } else { annot_actions() };
                                    let bar = ActionBar::layout_items(t, &items, b, (vw as i32, vh as i32), scale);
                                    bar.draw(&mut cv, t, local, scale);
                                    self.action_bar = Some(bar);
                                }
                            }
                        }
                    }
                    // Comentario de la anotación bajo el ratón.
                    if let (Some((page, a)), Some(v), Some(t)) =
                        (&self.hover_annot, self.viewer.as_ref(), self.ui_text.as_mut())
                    {
                        if self.annot_drag.is_none() && self.drawing.is_none() && self.text_input.is_none() {
                            if let Some(b) = v.page_rect_box(*page, a.rect) {
                                draw_note_popup(&mut cv, t, b, &a.author, &a.contents, scale);
                            }
                        }
                    }
                    // Link destination preview pill in the bottom-left corner.
                    if let (Some(link), Some(t)) = (&self.hover_link, self.ui_text.as_mut()) {
                        let lbl = match &link.target {
                            NavTarget::Uri(u) => u.clone(),
                            NavTarget::Page { page, .. } => tr!("Page {}", "Página {}", "Seite {}", "Page {}", "Página {}", "Pagina {}", page + 1),
                        };
                        draw_link_pill(&mut cv, t, &lbl, scale);
                    }
                    // Custom HSV / #HEX color & continuous width popover (above floating bars).
                    if let (Some(picker), Some(t)) = (&self.color_picker, self.ui_text.as_mut()) {
                        let keep = match picker.target {
                            StyleTarget::Markup => sel_box.is_some(),
                            StyleTarget::Draw => matches!(self.place, Some(Place::Pen | Place::Shape(_))),
                            StyleTarget::Cover => self.place == Some(Place::Cover),
                        };
                        if keep {
                            self.color_picker_layout =
                                Some(draw_color_picker(&mut cv, t, picker, self.annot_style, local, scale));
                        } else {
                            self.color_picker = None;
                        }
                    }
                }
                if !direct {
                    for row in 0..vh {
                        let o = (row + z.top as usize) * fw + z.left as usize;
                        buf[o..o + vw].copy_from_slice(&self.view_buf[row * vw..(row + 1) * vw]);
                    }
                }
                // 2. Left sidebar: Bookmarks/Outlines or Page Thumbnails.
                if z.left > 0 {
                    if let (Some(v), Some(t)) = (self.viewer.as_ref(), self.ui_text.as_mut()) {
                        let lw = z.left as usize;
                        self.thumb_buf.resize(lw * vh, 0);
                        let mut cv = Canvas {
                            px: &mut self.thumb_buf,
                            w: lw,
                            h: vh,
                        };
                        let m = (self.mouse.x < z.left as f64)
                            .then(|| (self.mouse.x as f32, (self.mouse.y - z.top as f64) as f32));
                        if self.outlines.open {
                            self.outlines.draw(&mut cv, t, v.outlines(), v.current_page(), m, scale);
                            for row in 0..vh {
                                let o = (row + z.top as usize) * fw;
                                buf[o..o + lw].copy_from_slice(&self.thumb_buf[row * lw..(row + 1) * lw]);
                            }
                            if let Some(v) = self.viewer.as_mut() {
                                v.want_thumbnails(1, 0);
                            }
                        } else {
                            let n = v.page_count();
                            let cur = v.current_page();
                            let (a, b) = self.thumbs.draw(
                                &mut cv,
                                t,
                                n,
                                cur,
                                &|i| v.page_aspect(i),
                                &|i| v.thumbnail(i),
                                m,
                                scale,
                            );
                            for row in 0..vh {
                                let o = (row + z.top as usize) * fw;
                                buf[o..o + lw].copy_from_slice(&self.thumb_buf[row * lw..(row + 1) * lw]);
                            }
                            if let Some(v) = self.viewer.as_mut() {
                                v.want_thumbnails(a, b);
                            }
                        }
                    }
                } else if let Some(v) = self.viewer.as_mut() {
                    v.want_thumbnails(1, 0);
                }
                // 3. Panel de capas a la derecha.
                if z.pw > 0 {
                    let pw = z.pw as usize;
                    self.panel_buf.resize(pw * vh, 0);
                    let mut cv = Canvas {
                        px: &mut self.panel_buf,
                        w: pw,
                        h: vh,
                    };
                    let px0 = (z.left + z.vw) as f64;
                    let m = (self.mouse.x >= px0)
                        .then(|| ((self.mouse.x - px0) as f32, (self.mouse.y - z.top as f64) as f32));
                    if self.mpanel.open {
                        let n = mrows.iter().filter(|r| matches!(r, MRow::Item { .. })).count();
                        self.mpanel.draw(&mut cv, 0, &mrows, n, &mscales, m, scale);
                    } else {
                        self.panel.draw(&mut cv, 0, &self.layers, m, scale);
                    }
                    for row in 0..vh {
                        let o = (row + z.top as usize) * fw + (z.left + z.vw) as usize;
                        buf[o..o + pw].copy_from_slice(&self.panel_buf[row * pw..(row + 1) * pw]);
                    }
                }
                // Panel de firma (encima de todo, al final).
                let pad_frame = self.pad.is_some();
                // 4. Barra de herramientas (su ayuda puede caer sobre el documento).
                if !self.fullscreen {
                if let Some(t) = self.ui_text.as_mut() {
                    let st = match &self.viewer {
                        Some(v) => ToolbarState {
                            has_doc: true,
                            page: v.current_page(),
                            pages: v.page_count(),
                            zoom_pct: v.zoom() / (96.0 / 72.0 * win.scale_factor()) * 100.0,
                            dirty: v.is_dirty(),
                            can_undo: v.can_undo(),
                            has_layers: !self.layers.is_empty(),
                            thumbs_on: self.thumbs.open,
                            outlines_on: self.outlines.open,
                            has_outlines: v.has_outlines(),
                            layers_on: self.panel.open && !self.mpanel.open,
                            measures_on: self.mpanel.open,
                            search_on: self.search_open,
                            page_layout: self.page_layout,
                            page_theme: self.page_theme,
                            goto: (self.goto_focus || !self.goto.is_empty()).then(|| self.goto.clone()),
                            placing: self.place.map(|p| match p {
                                Place::Text => Tool::AddText,
                                Place::EditText => Tool::EditText,
                                Place::Sign => Tool::Sign,
                                Place::Image => Tool::Image,
                                Place::Note => Tool::Note,
                                Place::Pen => Tool::Pen,
                                Place::Shape(Shape::Rect) => Tool::Rect,
                                Place::Shape(Shape::Ellipse) => Tool::Ellipse,
                                Place::Shape(_) => Tool::Arrow,
                                Place::Cover => Tool::Cover,
                                Place::Measure | Place::Path(_) | Place::Count | Place::Calibrate => Tool::Measure,
                            }),
                        },
                        None => ToolbarState {
                            has_doc: false,
                            zoom_pct: 100.0,
                            page_layout: self.page_layout,
                            page_theme: self.page_theme,
                            ..Default::default()
                        },
                    };
                    let mut cv = Canvas {
                        px: &mut buf,
                        w: fw,
                        h: fh,
                    };
                    let m = Some((self.mouse.x, self.mouse.y));
                    let tab_h = if !self.tabs.is_empty() { TabBar::height(scale) as i32 } else { 0 };
                    if tab_h > 0 {
                        let tab_items: Vec<TabItem<'_>> = self
                            .tabs
                            .iter()
                            .enumerate()
                            .map(|(i, slot)| {
                                if i == self.active_tab {
                                    let (title, dirty) = self
                                        .viewer
                                        .as_ref()
                                        .map(|v| (v.title(), v.is_dirty()))
                                        .unwrap_or(("", false));
                                    TabItem { title, dirty, active: true }
                                } else if let Some(tab) = slot.as_ref() {
                                    TabItem {
                                        title: tab.viewer.title(),
                                        dirty: tab.viewer.is_dirty(),
                                        active: false,
                                    }
                                } else {
                                    TabItem { title: "", dirty: false, active: false }
                                }
                            })
                            .collect();
                        self.tab_bar = Some(draw_tab_bar(&mut cv, t, &tab_items, m, scale));
                    } else {
                        self.tab_bar = None;
                    }
                    self.toolbar = Some(draw_toolbar_at(&mut cv, t, &st, m, tab_h, scale));
                    if let Some(sm) = &self.settings_menu {
                        sm.draw(&mut cv, t, m, scale);
                    }
                }
                } else {
                    self.tab_bar = None;
                    self.toolbar = None;
                }
                if pad_frame {
                    if let (Some(pad), Some(t)) = (self.pad.as_ref(), self.ui_text.as_mut()) {
                        let mut cv = Canvas {
                            px: &mut buf,
                            w: fw,
                            h: fh,
                        };
                        pad.draw(&mut cv, t, Some((self.mouse.x, self.mouse.y)), scale);
                    }
                }
                let _ = buf.present();
                self.render_wake_due = wake;
                let watch_wake = self
                    .viewer
                    .is_some()
                    .then(|| std::time::Instant::now() + std::time::Duration::from_millis(750));
                let next_wake = match (wake, watch_wake) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                el.set_control_flow(match next_wake {
                    Some(t) => ControlFlow::WaitUntil(t),
                    None => ControlFlow::Wait,
                });
                self.update_title();
            }
            WindowEvent::ModifiersChanged(m) if self.measuring() => {
                self.mods = m.state();
                self.update_snap();
                self.redraw();
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::MouseWheel { delta, .. } => {
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x as f64 * 60.0, y as f64 * 60.0),
                    MouseScrollDelta::PixelDelta(p) => (p.x, p.y),
                };
                if self.over_panel() {
                    let h = self.zones().vh;
                    let scale = self.scale();
                    if self.mpanel.open {
                        let (_, rows) = self.measure_rows();
                        self.mpanel.wheel(dy as f32, &rows, h, scale);
                    } else {
                        self.panel.wheel(dy as f32, self.layers.len(), h, scale);
                    }
                    self.redraw();
                    return;
                }
                if self.over_outlines() {
                    let h = self.zones().vh;
                    let scale = self.scale();
                    if let Some(v) = self.viewer.as_ref() {
                        self.outlines.wheel(dy as f32, v.outlines(), h, scale);
                    }
                    self.redraw();
                    return;
                }
                if self.over_thumbs() {
                    self.thumbs.wheel(dy as f32);
                    self.redraw();
                    return;
                }
                let (lx, ly) = self.local();
                if let Some(v) = &mut self.viewer {
                    if self.mods.control_key() || self.mods.super_key() {
                        v.zoom_at(1.0015f64.powf(dy), lx, ly);
                    } else if self.mods.shift_key() {
                        v.scroll_by(-dy, 0.0);
                    } else {
                        v.scroll_by(-dx, -dy);
                    }
                    self.redraw();
                }
            }
            WindowEvent::PinchGesture { delta, .. } => {
                let (lx, ly) = self.local();
                if let Some(v) = &mut self.viewer {
                    v.zoom_at(1.0 + delta, lx, ly);
                    self.redraw();
                }
            }
            WindowEvent::CursorMoved { position, .. }
                if self.color_picker.as_ref().is_some_and(|p| p.dragging.is_some()) =>
            {
                self.mouse = position;
                let (lx, ly) = self.local();
                self.apply_picker_drag(lx, ly);
                self.redraw();
            }
            WindowEvent::CursorMoved { position, .. } if self.pad.is_some() => {
                self.mouse = position;
                if self.pad_drawing {
                    if let Some(p) = self.pad.as_mut() {
                        p.point(position.x, position.y, false);
                    }
                }
                self.redraw();
            }
            WindowEvent::CursorMoved { position, .. }
                if matches!(self.place, Some(Place::Sign | Place::Image | Place::EditText)) =>
            {
                self.mouse = position;
                self.redraw();
            }
            WindowEvent::CursorMoved { position, .. } if self.drawing.is_some() => {
                self.mouse = position;
                self.update_snap();
                let p = if self.measuring() { self.measure_point(self.local().0, self.local().1) } else { self.local() };
                let pen = self.place == Some(Place::Pen);
                if let Some((_, pts)) = self.drawing.as_mut() {
                    if pen {
                        let last = *pts.last().unwrap_or(&p);
                        if (p.0 - last.0).hypot(p.1 - last.1) >= 1.5 {
                            pts.push(p);
                        }
                    } else {
                        pts.truncate(1);
                        pts.push(p);
                    }
                }
                self.redraw();
            }
            WindowEvent::CursorMoved { position, .. } if self.editor_drag => {
                self.mouse = position;
                let (lx, ly) = self.local();
                if let (Some(eb), Some(t)) = (self.editor_box.clone(), self.ui_text.as_ref()) {
                    let te = if let Some((_, _, _, te)) = self.text_input.as_mut() {
                        Some(te)
                    } else if let Some((_, _, te)) = self.field_edit.as_mut() {
                        Some(te)
                    } else {
                        self.editing.as_mut()
                    };
                    if let Some(te) = te {
                        let i = eb.index_at(t, te.text(), lx, ly);
                        te.extend(|te| te.set_cursor(i));
                    }
                }
                self.redraw();
            }
            WindowEvent::CursorMoved { position, .. } if self.annot_resize.is_some() => {
                self.mouse = position;
                self.redraw();
            }
            WindowEvent::CursorMoved { position, .. } if self.annot_drag.is_some() => {
                self.mouse = position;
                self.redraw();
            }
            WindowEvent::CursorMoved { position, .. } if self.thumb_press.is_some() => {
                let start = self.thumb_press.unwrap_or(position.y);
                self.mouse = position;
                if (position.y - start).abs() > 6.0 || self.thumbs.drop_at.is_some() {
                    let z = self.zones();
                    let scale = self.scale();
                    if let Some(v) = self.viewer.as_ref() {
                        let n = v.page_count();
                        let aspects: Vec<f32> = (0..n).map(|i| v.page_aspect(i)).collect();
                        let y = (position.y - z.top as f64) as f32;
                        // Cerca de los bordes, la lista se desplaza sola.
                        if y < Thumbs::header_height(scale) + 20.0 {
                            self.thumbs.wheel(12.0);
                        } else if y > z.vh as f32 - 20.0 {
                            self.thumbs.wheel(-12.0);
                        }
                        self.thumbs.drop_at = Some(self.thumbs.drop_index(y, n, &|i| aspects[i], z.left as f32, scale));
                    }
                }
                self.redraw();
            }
            WindowEvent::CursorMoved { position, .. } if self.drag_scroll.is_some() => {
                self.mouse = position;
                let (lx, ly) = self.local();
                if let Some((vertical, grab)) = self.drag_scroll {
                    let bar = if vertical { self.scrollbars.0 } else { self.scrollbars.1 };
                    if let (Some(b), Some(v)) = (bar, self.viewer.as_mut()) {
                        let pos = b.pos_for(if vertical { ly } else { lx }, grab);
                        if vertical {
                            v.set_scroll_y(pos);
                        } else {
                            v.set_scroll_x(pos);
                        }
                    }
                }
                self.redraw();
            }
            WindowEvent::CursorMoved { position, .. } if self.drag_select => {
                self.mouse = position;
                let (lx, ly) = self.local();
                if let Some(v) = &mut self.viewer {
                    v.select_to(lx, ly);
                }
                self.redraw();
            }
            WindowEvent::CursorMoved { position, .. } => {
                if self.measuring() {
                    // Imán, goma elástica del área y la escala de la hoja bajo el ratón.
                    self.mouse = position;
                    self.update_snap();
                    self.redraw();
                }
                let old = self.local();
                let old_mouse = self.mouse;
                self.mouse = position;
                let new = self.local();
                self.mouse = old_mouse;
                let z = self.zones();
                // Barras y paneles que reaccionan al ratón: repintar.
                if self.action_bar.as_ref().is_some_and(|b| b.contains(new.0, new.1) || b.contains(old.0, old.1))
                    || self.style_bar.as_ref().is_some_and(|b| b.contains(new.0, new.1) || b.contains(old.0, old.1))
                    || self.sign_bar.as_ref().is_some_and(|b| b.contains(new.0, new.1) || b.contains(old.0, old.1))
                    || self.color_picker_layout.is_some_and(|b| b.contains(new.0, new.1) || b.contains(old.0, old.1))
                    || self.top_bar.as_ref().is_some_and(|b| b.contains(new.0, new.1) || b.contains(old.0, old.1))
                    || position.y < z.top as f64 + 40.0
                    || self.mouse.y < z.top as f64 + 40.0
                    || ((self.thumbs.open || self.outlines.open) && (position.x < z.left as f64 || self.mouse.x < z.left as f64))
                    || self.viewer.is_none()
                    || [self.scrollbars.0, self.scrollbars.1]
                        .iter()
                        .flatten()
                        .any(|b| b.in_track(new.0, new.1) || b.in_track(old.0, old.1))
                {
                    self.redraw();
                }
                // Cursor de texto sobre las letras.
                let inside = new.0 >= 0.0 && new.1 >= 0.0 && new.0 < z.vw as f64 && new.1 < z.vh as f64;
                let annot = inside
                    .then(|| self.viewer.as_ref().and_then(|v| v.annot_at(new.0, new.1)))
                    .flatten();
                let hover = annot.clone().filter(|(_, a)| !a.contents.trim().is_empty());
                if hover.as_ref().map(|h| h.1.id) != self.hover_annot.as_ref().map(|h| h.1.id) {
                    self.hover_annot = hover;
                    self.redraw();
                }
                let handle = self.handle_under(new.0, new.1);
                if handle != self.cursor_handle {
                    self.cursor_handle = handle;
                    if let Some(w) = &self.window {
                        w.set_cursor(match handle {
                            Some(0 | 4) => CursorIcon::NwseResize,
                            Some(2 | 6) => CursorIcon::NeswResize,
                            Some(1 | 5) => CursorIcon::NsResize,
                            Some(_) => CursorIcon::EwResize,
                            None => CursorIcon::Default,
                        });
                    }
                    self.cursor_text = false;
                    self.cursor_field = false;
                }
                let link = (inside && self.place.is_none())
                    .then(|| self.viewer.as_ref().and_then(|v| v.link_at(new.0, new.1)))
                    .flatten();
                if link != self.hover_link {
                    self.hover_link = link.clone();
                    self.redraw();
                }
                if !self.dragging && !self.cursor_cross && handle.is_none() {
                    let field = inside
                        && (link.is_some()
                            || annot.as_ref().is_some_and(|(_, a)| !is_text_markup(&a.subtype))
                            || self
                                .viewer
                                .as_ref()
                                .is_some_and(|v| v.field_at(new.0, new.1).is_some()));
                    if field != self.cursor_field {
                        self.cursor_field = field;
                        if let Some(w) = &self.window {
                            w.set_cursor(if field { CursorIcon::Pointer } else { CursorIcon::Default });
                        }
                        self.cursor_text = false;
                    }
                    let over = !field
                        && inside
                        && self
                            .viewer
                            .as_ref()
                            .is_some_and(|v| v.over_text(new.0, new.1));
                    if over != self.cursor_text {
                        self.cursor_text = over;
                        if let Some(w) = &self.window {
                            w.set_cursor(if over { CursorIcon::Text } else { CursorIcon::Default });
                        }
                    }
                }
                // Resaltado de la fila bajo el ratón.
                if (self.panel.open || self.mpanel.open)
                    && (position.x >= self.view_width() || self.mouse.x >= self.view_width())
                {
                    self.redraw();
                }
                if self.dragging && self.drag_view {
                    if let Some(v) = &mut self.viewer {
                        v.scroll_by(self.mouse.x - position.x, self.mouse.y - position.y);
                        self.redraw();
                    }
                }
                self.mouse = position;
            }
            WindowEvent::MouseInput {
                state,
                button: button @ (MouseButton::Left | MouseButton::Middle | MouseButton::Right),
                ..
            } => {
                let pressed = state == ElementState::Pressed;
                self.drag_select = false;
                let (lx, ly) = self.local();
                let left_down = pressed && button == MouseButton::Left;
                if left_down {
                    if let Some(sm) = self.settings_menu.take() {
                        if let Some(i) = sm.hit(self.mouse.x, self.mouse.y) {
                            self.settings_menu_pick(i);
                        }
                        self.redraw();
                        return;
                    }
                }
                if !pressed && self.editor_drag {
                    self.editor_drag = false;
                    return;
                }
                if left_down && self.pad.is_none() {
                    if let (Some(eb), Some(t)) = (self.editor_box.clone(), self.ui_text.as_ref()) {
                        if let Some(act) = eb.hit_action(lx, ly) {
                            match act {
                                EditorAction::Apply => {
                                    if self.text_input.is_some() {
                                        self.commit_text_input();
                                    } else if self.field_edit.is_some() {
                                        self.commit_field();
                                    } else if self.editing.is_some() {
                                        self.commit_inline_edit();
                                    }
                                }
                                EditorAction::Cancel => {
                                    self.text_input = None;
                                    self.field_edit = None;
                                    self.editing = None;
                                }
                            }
                            self.redraw();
                            return;
                        }
                        if eb.contains(lx, ly) {
                            let te = if let Some((_, _, _, te)) = self.text_input.as_mut() {
                                Some(te)
                            } else if let Some((_, _, te)) = self.field_edit.as_mut() {
                                Some(te)
                            } else {
                                self.editing.as_mut()
                            };
                            if let Some(te) = te {
                                let i = eb.index_at(t, te.text(), lx, ly);
                                if self.mods.shift_key() {
                                    te.extend(|te| te.set_cursor(i));
                                } else {
                                    te.set_cursor(i);
                                }
                                self.editor_drag = true;
                            }
                            self.redraw();
                            return;
                        }
                    }
                }
                // Desplegable «Medir ▾»: un clic elige o lo cierra.
                if left_down {
                    if let Some(m) = self.measure_menu.take() {
                        if let Some(i) = m.hit(lx, ly) {
                            self.measure_menu_pick(i);
                        }
                        self.redraw();
                        return;
                    }
                    let inside = |r: Option<IRect>| r.is_some_and(|r| (lx as i32) >= r.0 && (lx as i32) < r.2 && (ly as i32) >= r.1 && (ly as i32) < r.3);
                    if inside(self.badge_btn) {
                        if let Some((page, at)) = self.scale_at {
                            self.confirm_scale_here(page, at);
                        }
                        self.redraw();
                        return;
                    }
                    if inside(self.badge_rect) {
                        return;
                    }
                    if let Some((page, id, m)) = self.measure_edit.take() {
                        if let Some(i) = m.hit(lx, ly) {
                            self.start_meta_input(page, id, i == 1);
                        }
                        self.redraw();
                        return;
                    }
                }
                // Panel de firma.
                if self.pad.is_some() {
                    if button == MouseButton::Left {
                        let (mx, my) = (self.mouse.x, self.mouse.y);
                        if !pressed {
                            self.pad_drawing = false;
                        } else if let Some(pad) = self.pad.as_mut() {
                            match pad.hit(mx, my) {
                                Some(PadButton::Clear) => pad.strokes.clear(),
                                Some(PadButton::ImportImage) => {
                                    self.import_signature_image();
                                }
                                Some(PadButton::Cancel) => self.pad = None,
                                Some(PadButton::Accept) => {
                                    if let Some(sig) = pad.normalized() {
                                        save_signature(&sig);
                                        self.signature = Some(SavedSignature::Strokes(sig));
                                        self.place = Some(Place::Sign);
                                        *self.status.lk() = Some(sign_place_hint().into());
                                    }
                                    self.pad = None;
                                }
                                None if pad.in_area(mx, my) => {
                                    pad.point(mx, my, true);
                                    self.pad_drawing = true;
                                }
                                None => {}
                            }
                        }
                    }
                    self.redraw();
                    return;
                }
                // Soltar: termina un dibujo o el arrastre de una anotación.
                if !pressed && button == MouseButton::Left {
                    if let Some((page, pts)) = self.drawing.take() {
                        self.dragging = false;
                        self.finish_drawing(page, pts);
                        self.redraw();
                        return;
                    }
                    if let Some(start) = self.annot_drag.take() {
                        self.dragging = false;
                        self.finish_annot_drag(start, (lx, ly));
                        self.redraw();
                        return;
                    }
                    if let Some((h, start)) = self.annot_resize.take() {
                        self.dragging = false;
                        self.finish_annot_resize(h, start, (lx, ly));
                        self.redraw();
                        return;
                    }
                    if let Some(m) = self.markup_click.take() {
                        if !self.viewer.as_ref().is_some_and(|v| v.has_selection()) {
                            self.annot_sel = Some(m);
                        }
                    }
                }
                // Multi-PDF tab bar clicks (left click: select/close/new; middle click: close tab).
                let tab_h = self.tab_bar_height() as f64;
                if pressed && tab_h > 0.0 && self.mouse.y < tab_h {
                    if button == MouseButton::Middle {
                        if let Some(i) = self.tab_bar.as_ref().and_then(|tb| tb.tab_at(self.mouse.x, self.mouse.y)) {
                            self.close_tab(i);
                        }
                        return;
                    }
                    if left_down {
                        if let Some(hit) = self.tab_bar.as_ref().and_then(|tb| tb.hit(self.mouse.x, self.mouse.y)) {
                            match hit {
                                TabHit::Select(i) => self.activate_tab(i),
                                TabHit::Close(i) => {
                                    self.close_tab(i);
                                }
                                TabHit::NewTab => self.open_files_dialog(),
                            }
                        }
                        return;
                    }
                }
                // Custom HSV / #HEX color & width popover mouse handling.
                if !pressed && button == MouseButton::Left {
                    if self.color_picker.as_mut().is_some_and(|p| p.dragging.take().is_some()) {
                        self.redraw();
                        return;
                    }
                }
                if left_down {
                    if let Some(layout) = self.color_picker_layout {
                        if layout.hit_close(lx, ly) {
                            self.color_picker = None;
                            self.color_picker_layout = None;
                            self.redraw();
                            return;
                        }
                        if layout.contains(lx, ly) {
                            if let Some(drag) = layout.hit_drag(lx, ly) {
                                if let Some(p) = self.color_picker.as_mut() {
                                    p.dragging = Some(drag);
                                }
                                self.apply_picker_drag(lx, ly);
                            }
                            self.redraw();
                            return;
                        }
                        // Clicking outside the popover dismisses it cleanly unless toggling via StyleBar/ActionBar.
                        let on_bars = self.style_bar.as_ref().is_some_and(|b| b.contains(lx, ly))
                            || self.action_bar.as_ref().is_some_and(|b| b.contains(lx, ly));
                        if !on_bars {
                            self.color_picker = None;
                            self.color_picker_layout = None;
                            self.redraw();
                        }
                    }
                }
                // Floating drawing style bar (color swatches, custom HSV/HEX wheel, stroke width pills).
                if left_down && self.in_view() {
                    if let Some((rect, hit)) = self
                        .style_bar
                        .as_ref()
                        .filter(|sb| sb.contains(lx, ly))
                        .map(|sb| (sb.rect, sb.hit(lx, ly)))
                    {
                        if let Some(hit) = hit {
                            let is_cover = self.place == Some(Place::Cover);
                            match hit {
                                StyleHit::Color(i) => {
                                    if is_cover {
                                        let hex = COVER_PALETTE[i.min(COVER_PALETTE.len() - 1)].0;
                                        self.annot_style.cover_color = hex;
                                        if let Some(p) = self.color_picker.as_mut().filter(|p| p.target == StyleTarget::Cover) {
                                            p.set_from_u32(hex);
                                        }
                                    } else {
                                        let hex = ANNOT_PALETTE[i.min(ANNOT_PALETTE.len() - 1)].hex;
                                        self.annot_style.draw_color = hex;
                                        if let Some(p) = self.color_picker.as_mut().filter(|p| p.target == StyleTarget::Draw) {
                                            p.set_from_u32(hex);
                                        }
                                    }
                                }
                                StyleHit::CustomColor => {
                                    let target = if is_cover { StyleTarget::Cover } else { StyleTarget::Draw };
                                    self.toggle_color_picker(target, rect);
                                }
                                StyleHit::Width(w) => {
                                    self.annot_style.draw_width_pt = DRAW_WIDTH_PRESETS[w.min(DRAW_WIDTH_PRESETS.len() - 1)];
                                }
                            }
                            self.redraw();
                        }
                        return;
                    }
                }
                // Floating signature placement bar (resize / change / delete saved signature).
                if left_down && self.in_view() {
                    if let Some(hit) = self
                        .sign_bar
                        .as_ref()
                        .filter(|sb| sb.contains(lx, ly))
                        .map(|sb| sb.hit(lx, ly))
                    {
                        if let Some(hit) = hit {
                            match hit {
                                SignBarHit::Smaller => {
                                    self.sign_width = (self.sign_width / 1.15).clamp(40.0, 420.0);
                                }
                                SignBarHit::Larger => {
                                    self.sign_width = (self.sign_width * 1.15).clamp(40.0, 420.0);
                                }
                                SignBarHit::Redraw => {
                                    self.open_pad();
                                }
                                SignBarHit::ImportImage => {
                                    self.import_signature_image();
                                }
                                SignBarHit::DeleteSaved => {
                                    delete_saved_signature_file();
                                    self.signature = None;
                                    self.place = None;
                                    self.sign_width = SIGN_WIDTH;
                                    *self.status.lk() = Some(
                                        visor_core::i18n::pick(
                                            "Saved signature deleted",
                                            "Firma guardada eliminada",
                                            "Gespeicherte Unterschrift gelöscht",
                                            "Signature enregistrée supprimée",
                                            "Assinatura salva excluída",
                                            "Firma salvata eliminata",
                                        )
                                        .into(),
                                    );
                                }
                            }
                            self.redraw();
                        }
                        return;
                    }
                }
                // Colocar texto o firma con un clic en la página.
                if left_down && self.in_view() && self.mouse.y >= self.zones().top as f64 {
                    match self.place {
                        Some(Place::Text | Place::Note) => {
                            let note = self.place == Some(Place::Note);
                            self.place = None;
                            *self.status.lk() = None;
                            if self.text_input.is_some() {
                                self.commit_text_input();
                            }
                            if !note {
                                if let Some(hit) = self
                                    .viewer
                                    .as_ref()
                                    .and_then(|v| v.annot_at(lx, ly))
                                    .filter(|(_, a)| a.subtype == "FreeText")
                                {
                                    self.annot_sel = Some(hit);
                                    self.comment_selected_annot();
                                    self.redraw();
                                    return;
                                }
                            }
                            if let Some((page, at)) = self.viewer.as_ref().and_then(|v| v.page_point(lx, ly)) {
                                self.text_input = Some((page, at, (lx, ly), TextEdit::default()));
                                self.text_target = if note { TextTarget::Note } else { TextTarget::Free };
                            }
                            self.redraw();
                            return;
                        }
                        Some(Place::Count) => {
                            self.add_count(lx, ly);
                            self.redraw();
                            return;
                        }
                        Some(Place::Path(kind)) => {
                            let near = 10.0 * self.scale() as f64;
                            let mut finish = false;
                            let (ex, ey) = self.measure_point(lx, ly);
                            if let Some(v) = self.viewer.as_ref() {
                                let page = self.area_pts.as_ref().map(|a| a.0).or_else(|| v.page_point(lx, ly).map(|h| h.0));
                                if let Some((page, p)) = page.and_then(|pg| v.page_point_on(pg, ex, ey).map(|p| (pg, p))) {
                                    match self.area_pts.as_mut() {
                                        Some((pg, pts)) if *pg == page => {
                                            // Cerrar: clic en la primera esquina (área,
                                            // perímetro) o de nuevo en el último punto.
                                            let on = |q: Pt| v.page_to_screen(page, q).is_some_and(|f| (f.0 - ex).hypot(f.1 - ey) < near);
                                            let closes = kind != MKind::Polyline && pts.len() >= 3 && on(pts[0]);
                                            let ends = pts.len() >= kind.min_points() && pts.last().is_some_and(|&q| on(q));
                                            if closes || ends {
                                                finish = true;
                                            } else {
                                                pts.push(p);
                                            }
                                        }
                                        _ => self.area_pts = Some((page, vec![p])),
                                    }
                                }
                            }
                            if finish {
                                self.finish_area();
                            }
                            self.redraw();
                            return;
                        }
                        Some(Place::Pen | Place::Shape(_) | Place::Cover | Place::Measure | Place::Calibrate) => {
                            if self.text_input.is_some() {
                                self.commit_text_input();
                            }
                            let start = if self.measuring() { self.measure_point(lx, ly) } else { (lx, ly) };
                            if let Some((page, _)) = self.viewer.as_ref().and_then(|v| v.page_point(lx, ly)) {
                                self.drawing = Some((page, vec![start]));
                                self.dragging = true;
                                self.drag_view = false;
                            }
                            self.redraw();
                            return;
                        }
                        Some(Place::EditText) => {
                            if self.editing.is_some() {
                                self.commit_inline_edit();
                            }
                            if let Some(t) = self.viewer.as_mut().and_then(|v| v.select_line_at(lx, ly)) {
                                self.editing = Some(TextEdit::new(t));
                            } else {
                                *self.status.lk() = Some(
                                    visor_core::i18n::pick(
                                        "No editable text at this position (scanned/image PDFs cannot be text-edited)",
                                        "No hay texto editable aquí (los PDFs escaneados son imágenes)",
                                        "Kein bearbeitbarer Text an dieser Stelle",
                                        "Aucun texte modifiable à cet endroit",
                                        "Nenhum texto editável nesta posição",
                                        "Nessun testo modificabile in questa posizione",
                                    )
                                    .into(),
                                );
                            }
                            self.redraw();
                            return;
                        }
                        Some(Place::Image) => {
                            self.place = None;
                            self.place_image(lx, ly);
                            self.redraw();
                            return;
                        }
                        Some(Place::Sign) => {
                            self.place = None;
                            self.place_signature(lx, ly);
                            self.redraw();
                            return;
                        }
                        None => {}
                    }
                    if self.text_input.is_some() {
                        self.commit_text_input();
                    }
                }
                // Barra de herramientas.
                if left_down && self.mouse.y < self.zones().top as f64 {
                    if let Some(t) = self.toolbar.as_ref().and_then(|tb| tb.hit(self.mouse.x, self.mouse.y)) {
                        self.tool(t);
                    }
                    return;
                }
                // Soltar tras arrastrar miniaturas: mover las páginas.
                if !pressed && button == MouseButton::Left && self.thumb_press.take().is_some() {
                    if let (Some(k), Some(v)) = (self.thumbs.drop_at.take(), self.viewer.as_mut()) {
                        let pages: Vec<usize> = self.thumbs.selected.iter().copied().collect();
                        let msg = match v.move_pages(&pages, k) {
                            Ok(new) => {
                                self.thumbs.selected = new.into_iter().collect();
                                format!("{}. {}", pick("Pages moved", "Páginas movidas", "Seiten verschoben", "Pages déplacées", "Páginas movidas", "Pagine spostate"), undo_hint())
                            }
                            Err(e) => failed(pick("move", "mover", "Verschieben", "Déplacement", "mover", "spostare"), e),
                        };
                        *self.status.lk() = Some(msg);
                    }
                    self.redraw();
                    return;
                }
                // Welcome screen clicks (Open PDF button or Recent Files list).
                if left_down && self.viewer.is_none() && self.mouse.y >= self.zones().top as f64 {
                    if let Some(hit) = self.welcome_hits.as_ref().and_then(|wh| wh.hit(lx, ly)) {
                        match hit {
                            WelcomeHit::OpenFile => self.open_files_dialog(),
                            WelcomeHit::Recent(idx) => {
                                let p = self
                                    .session
                                    .existing_recents()
                                    .get(idx)
                                    .map(|r| r.path.clone());
                                if let Some(path) = p {
                                    self.open(path);
                                }
                            }
                        }
                        return;
                    }
                }
                // Bookmarks / Table of Contents sidebar clicks.
                if left_down && self.over_outlines() {
                    let z = self.zones();
                    let scale = self.scale();
                    let (ox, oy) = (self.mouse.x as f32, (self.mouse.y - z.top as f64) as f32);
                    let action = self
                        .viewer
                        .as_ref()
                        .and_then(|v| self.outlines.click(ox, oy, v.outlines(), scale));
                    if let Some(act) = action {
                        match act {
                            OutlineAction::Toggle(path) => {
                                if let Some(v) = self.viewer.as_ref() {
                                    self.outlines.toggle_node(path, v.outlines());
                                }
                            }
                            OutlineAction::Jump(target) => {
                                self.follow_nav_target(target);
                            }
                        }
                        self.redraw();
                    }
                    return;
                }
                // Miniaturas: botones, selección e ir a la página.
                if left_down && self.over_thumbs() {
                    let z = self.zones();
                    let scale = self.scale();
                    let (tx, ty) = (self.mouse.x as f32, (self.mouse.y - z.top as f64) as f32);
                    if let Some(a) = self.thumbs.header_hit(tx, ty, z.left as f32, scale) {
                        self.thumb_action(a);
                        return;
                    }
                    let ctrl = self.mods.control_key() || self.mods.super_key();
                    let shift = self.mods.shift_key();
                    if let Some(v) = self.viewer.as_mut() {
                        let n = v.page_count();
                        let aspects: Vec<f32> = (0..n).map(|i| v.page_aspect(i)).collect();
                        let hit = self.thumbs.click(tx, ty, n, &|i| aspects[i], z.left as f32, scale);
                        if let Some(p) = hit {
                            // Pulsar sobre una ya seleccionada (sin teclas) no
                            // deshace la selección: puede ser el inicio de un arrastre.
                            if ctrl || shift || !self.thumbs.selected.contains(&p) {
                                self.thumbs.select_click(p, ctrl, shift);
                            }
                            if !ctrl && !shift {
                                v.goto_page(p);
                            }
                            self.thumb_press = Some(self.mouse.y);
                        }
                    }
                    self.redraw();
                    return;
                }
                if left_down && self.goto_focus {
                    self.goto_focus = false;
                }
                // Barras de desplazamiento.
                if !pressed {
                    if self.drag_scroll.take().is_some() {
                        self.dragging = false;
                        self.redraw();
                        return;
                    }
                } else if left_down {
                    for b in [self.scrollbars.0, self.scrollbars.1].into_iter().flatten() {
                        if !b.in_track(lx, ly) {
                            continue;
                        }
                        let along = if b.vertical { ly } else { lx };
                        if b.in_thumb(lx, ly) {
                            self.drag_scroll = Some((b.vertical, along - b.thumb_start()));
                        } else if let Some(v) = self.viewer.as_mut() {
                            // Clic en la guía: una pantalla hacia ese lado.
                            let before = along < b.thumb_start();
                            let step = b.view * 0.9 * if before { -1.0 } else { 1.0 };
                            if b.vertical {
                                v.set_scroll_y(b.pos + step);
                            } else {
                                v.set_scroll_x(b.pos + step);
                            }
                        }
                        self.redraw();
                        return;
                    }
                }
                let bar_hit = self
                    .action_bar
                    .as_ref()
                    .filter(|_| left_down)
                    .map(|b| (b.contains(lx, ly), b.hit(lx, ly)));
                if let Some((true, hit)) = bar_hit {
                    if let Some(a) = hit {
                        self.sel_action(a);
                    }
                    return;
                }
                // Botones de la barra de arriba: anterior, siguiente, cerrar.
                if let Some(tb) = self.top_bar.as_ref().filter(|_| left_down) {
                    if tb.contains(lx, ly) {
                        match tb.hit(lx, ly) {
                            Some(BarButton::Close) => {
                                if self.group_input.take().is_some() {
                                } else if self.editing.take().is_none() {
                                    self.search_open = false;
                                    self.query.clear();
                                    if let Some(v) = &mut self.viewer {
                                        v.clear_search();
                                    }
                                }
                            }
                            Some(b @ (BarButton::Prev | BarButton::Next)) => {
                                if let Some(v) = &mut self.viewer {
                                    v.search_step(b == BarButton::Next);
                                }
                            }
                            None => {}
                        }
                        self.redraw();
                        return;
                    }
                }
                // Desplegable de un campo abierto.
                if left_down {
                    if let Some((fi, m)) = self.field_menu.take() {
                        if let Some(i) = m.hit(lx, ly) {
                            if let Some(v) = self.viewer.as_mut() {
                                let f = v.form_fields().get(fi).cloned();
                                if let Some(f) = f {
                                    if let visor_core::motor::forms::FieldKind::Choice { options, .. } = &f.kind {
                                        let val = options[i].0.clone();
                                        if let Err(e) = v.fill_fields(&[(f.id, visor_core::motor::forms::Value::Choice(val))]) {
                                            *self.status.lk() = Some(failed(pick("fill in the field", "rellenar el campo", "Ausfüllen", "Remplissage", "preencher o campo", "compilare il campo"), e));
                                        }
                                    }
                                }
                            }
                        }
                        self.redraw();
                        return;
                    }
                }
                // Clickable PDF hyperlinks (`/Subtype /Link`) when not placing/editing.
                if left_down && self.in_view() && self.place.is_none() {
                    if let Some(link) = self.viewer.as_ref().and_then(|v| v.link_at(lx, ly)) {
                        self.follow_nav_target(link.target);
                        return;
                    }
                }
                // Campos del formulario.
                if left_down && self.in_view() {
                    let hit = self.viewer.as_ref().and_then(|v| v.field_at(lx, ly));
                    match hit {
                        Some((fi, wi)) => {
                            if self.field_edit.as_ref().is_some_and(|e| e.0 == fi && e.1 == wi) {
                                return;
                            }
                            self.field_click(fi, wi);
                            return;
                        }
                        None => self.commit_field(),
                    }
                }
                // Un clic fuera mientras se edita: se cancela la edición.
                if pressed && self.editing.is_some() {
                    self.editing = None;
                }
                if pressed && self.over_panel() {
                    self.panel_click();
                    self.drag_view = false;
                } else if left_down && self.in_view() && self.handle_under(lx, ly).is_some() {
                    self.annot_resize = self.handle_under(lx, ly).map(|h| (h, (lx, ly)));
                    self.drag_select = false;
                    self.drag_view = false;
                } else if pressed && self.in_view() {
                    let hit = (button == MouseButton::Left)
                        .then(|| self.viewer.as_ref().and_then(|v| v.annot_at(lx, ly)))
                        .flatten();
                    match hit {
                        // Note, FreeText, shape, or ink: select (drag to move; double-click FreeText to edit).
                        Some(h) if !is_text_markup(&h.1.subtype) => {
                            if let Some(v) = self.viewer.as_mut() {
                                v.clear_selection();
                            }
                            let now = std::time::Instant::now();
                            let is_double = h.1.subtype == "FreeText"
                                && self.last_annot_click.is_some_and(|(t, id)| {
                                    id == h.1.id && now.duration_since(t) <= std::time::Duration::from_millis(400)
                                });
                            self.last_annot_click = if is_double { None } else { Some((now, h.1.id)) };
                            self.annot_sel = Some(h);
                            self.markup_click = None;
                            self.drag_select = false;
                            self.drag_view = false;
                            if is_double {
                                self.annot_drag = None;
                                self.comment_selected_annot();
                            } else {
                                self.annot_drag = Some((lx, ly));
                            }
                        }
                        other => {
                            self.annot_sel = None;
                            self.markup_click = other;
                            // Double-click over text selects the full word and shows Edit/Markup bar.
                            let now = std::time::Instant::now();
                            let is_dbl_text = button == MouseButton::Left
                                && self.last_text_click.is_some_and(|(t, (px, py))| {
                                    now.duration_since(t) <= std::time::Duration::from_millis(400)
                                        && (px - lx).hypot(py - ly) <= 8.0
                                });
                            if is_dbl_text && self.viewer.as_mut().is_some_and(|v| v.select_word_at(lx, ly)) {
                                self.last_text_click = None;
                                self.drag_select = false;
                                self.drag_view = false;
                            } else {
                                self.last_text_click = (button == MouseButton::Left).then_some((now, (lx, ly)));
                                // Left button over text: start drag selection; otherwise pan view.
                                let select = button == MouseButton::Left
                                    && self.viewer.as_mut().is_some_and(|v| v.select_start(lx, ly));
                                self.drag_select = select;
                                self.drag_view = !select;
                            }
                        }
                    }
                    self.redraw();
                }
                self.dragging = pressed;
                if !pressed {
                    self.drag_select = false;
                    self.redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let is_copy = matches!(event.logical_key.as_ref(), Key::Character("c" | "C" | "a" | "A"));
                if !is_copy {
                    *self.status.lk() = None;
                }
                self.key(event.logical_key, el);
                self.update_title();
            }
            WindowEvent::DroppedFile(p) => self.open(p),
            _ => {}
        }
    }
}

fn main() {
    registro::instalar();
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    // If Cota PDF is already open, the PDFs go there as tabs.
    let server = match instancia::start(&args) {
        instancia::Start::Forwarded => return,
        instancia::Start::Primary(s) => s,
    };
    let event_loop = EventLoop::<Wake>::with_user_event()
        .build()
        .expect("no se pudo iniciar el bucle de eventos");
    let mut app = App {
        proxy: event_loop.create_proxy(),
        wake_pending: Arc::new(AtomicBool::new(false)),
        window: None,
        surface: None,
        viewer: None,
        tabs: Vec::new(),
        active_tab: 0,
        tab_bar: None,
        style_bar: None,
        sign_bar: None,
        sign_width: SIGN_WIDTH,
        color_picker: None,
        color_picker_layout: None,
        annot_style: AnnotStyle::default(),
        active_password: String::new(),
        disk_stamp: None,
        watch_dirty_notified: false,
        last_watch_check: std::time::Instant::now(),
        render_wake_due: None,
        pending_open: args,
        incoming: Arc::new(std::sync::Mutex::new(Vec::new())),
        mouse: PhysicalPosition::new(0.0, 0.0),
        dragging: false,
        mods: ModifiersState::empty(),
        goto: String::new(),
        locked: None,
        password: String::new(),
        error: None,
        panel: LayerPanel::new(),
        layers: Vec::new(),
        view_buf: Vec::new(),
        thumb_buf: Vec::new(),
        panel_buf: Vec::new(),
        drag_view: false,
        drag_select: false,
        search_open: false,
        query: String::new(),
        ui_text: None,
        cursor_text: false,
        cursor_field: false,
        status: Arc::new(std::sync::Mutex::new(None)),
        path: None,
        editing: None,
        action_bar: None,
        top_bar: None,
        toolbar: None,
        thumbs: Thumbs::new(),
        outlines: OutlinePanel::default(),
        hover_link: None,
        welcome_hits: None,
        session: session::SessionData::load(),
        page_theme: visor_core::i18n::load_setting("page_theme")
            .and_then(|v| PageTheme::from_code(&v))
            .unwrap_or(PageTheme::Normal),
        page_layout: visor_core::i18n::load_setting("page_layout")
            .and_then(|v| PageLayout::from_code(&v))
            .unwrap_or(PageLayout::Single),
        fullscreen: false,
        goto_focus: false,
        scrollbars: (None, None),
        drag_scroll: None,
        thumb_press: None,
        field_edit: None,
        field_menu: None,
        measure_menu: None,
        settings_menu: None,
        badge_rect: None,
        badge_btn: None,
        last_badge: None,
        scale_at: None,
        group_input: None,
        mpanel: MeasurePanel::new(),
        measure_edit: None,
        place: None,
        text_input: None,
        editor_box: None,
        editor_drag: false,
        pad: None,
        pad_drawing: false,
        signature: load_signature(),
        pending_image: None,
        image_width: DEFAULT_IMAGE_WIDTH,
        last_text_click: None,
        text_target: TextTarget::Free,
        drawing: None,
        annot_sel: None,
        last_annot_click: None,
        annot_drag: None,
        markup_click: None,
        hover_annot: None,
        cursor_cross: false,
        area_pts: None,
        snap: None,
        last_autosave: std::time::Instant::now(),
        autosaved_edits: 0,
        annot_resize: None,
        cursor_handle: None,
    };
    if let Some(server) = server {
        let proxy = app.proxy.clone();
        let queue = app.incoming.clone();
        server.run(move |paths| {
            queue.lk().extend(paths);
            let _ = proxy.send_event(Wake);
        });
    }
    // macOS: Finder sends the PDFs to open as a message, not as arguments.
    #[cfg(target_os = "macos")]
    {
        let proxy = app.proxy.clone();
        let queue = app.incoming.clone();
        macos::listen_open_documents(move |paths| {
            queue.lk().extend(paths);
            let _ = proxy.send_event(Wake);
        });
    }
    {
        let proxy = app.proxy.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(30));
            if proxy.send_event(Wake).is_err() {
                break;
            }
        });
    }
    let _ = event_loop.run_app(&mut app);
}

/// Campo de texto que admite varias líneas.
fn field_is_multiline(f: &visor_core::motor::forms::Field) -> bool {
    matches!(f.kind, visor_core::motor::forms::FieldKind::Text { multiline: true, .. })
}

/// Teclas de edición comunes a todos los campos: escribir en el cursor,
/// borrar a los dos lados (Retroceso, Supr; con Ctrl, palabras enteras),
/// moverse (flechas, Ctrl+flechas por palabras, Inicio, Fin, y arriba/abajo
/// si admite varias líneas), seleccionar (Ctrl+A, Mayús+movimiento), copiar,
/// cortar y pegar (Ctrl+C, X, V). Devuelve true si la usó.
fn edit_key(te: &mut TextEdit, key: Key<&str>, ctrl: bool, shift: bool, multiline: bool) -> bool {
    // Moverse; con Mayús, ampliando la selección.
    let mv = |te: &mut TextEdit, f: &dyn Fn(&mut TextEdit)| {
        if shift {
            te.extend(|t| f(t));
        } else {
            f(te);
        }
    };
    match key {
        Key::Named(NamedKey::ArrowLeft) => mv(te, &|t| t.left(ctrl)),
        Key::Named(NamedKey::ArrowRight) => mv(te, &|t| t.right(ctrl)),
        Key::Named(NamedKey::ArrowUp) if multiline => mv(te, &|t| {
            t.up();
        }),
        Key::Named(NamedKey::ArrowDown) if multiline => mv(te, &|t| {
            t.down();
        }),
        Key::Named(NamedKey::Home) => mv(te, &|t| t.home()),
        Key::Named(NamedKey::End) => mv(te, &|t| t.end()),
        Key::Character("a" | "A") if ctrl => te.select_all(),
        Key::Character("c" | "C") if ctrl => {
            let t = te.selected_text().to_string();
            if !t.is_empty() {
                let _ = set_clipboard_text(t);
            }
        }
        Key::Character("x" | "X") if ctrl => {
            let t = te.cut();
            if !t.is_empty() {
                let _ = set_clipboard_text(t);
            }
        }
        Key::Named(NamedKey::Backspace) => te.backspace(ctrl),
        Key::Named(NamedKey::Delete) => te.delete(ctrl),
        Key::Named(NamedKey::Space) if !ctrl => te.insert(" "),
        Key::Character("v" | "V") if ctrl => {
            if let Some(t) = get_clipboard_text() {
                let t = t.replace("\r\n", "\n");
                let t = if multiline { t } else { t.replace(['\r', '\n'], " ") };
                te.insert(&t);
            }
        }
        Key::Character(c) if !ctrl => te.insert(c),
        _ => return false,
    }
    true
}

/// Persistent system clipboard handle kept alive for the process lifetime so
/// Linux X11 clipboard ownership is not dropped immediately after copying.
fn with_clipboard<R>(f: impl FnOnce(&mut arboard::Clipboard) -> Option<R>) -> Option<R> {
    static CLIP: std::sync::OnceLock<std::sync::Mutex<Option<arboard::Clipboard>>> =
        std::sync::OnceLock::new();
    let mu = CLIP.get_or_init(|| std::sync::Mutex::new(None));
    let mut guard = mu.lk();
    if guard.is_none() {
        *guard = arboard::Clipboard::new().ok();
    }
    let cb = guard.as_mut()?;
    f(cb)
}

fn set_clipboard_text(text: String) -> bool {
    with_clipboard(|cb| cb.set_text(text).ok()).is_some()
}

fn get_clipboard_text() -> Option<String> {
    with_clipboard(|cb| cb.get_text().ok())
}

/// Combinaciones con Ctrl que son de edición (y no atajos del programa).
fn ctrl_edit_key(key: &Key<&str>) -> bool {
    matches!(
        key,
        Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowRight | NamedKey::Backspace | NamedKey::Delete | NamedKey::Home | NamedKey::End)
            | Key::Character("v" | "V" | "a" | "A" | "c" | "C" | "x" | "X")
    )
}

/// Carpeta de las copias de recuperación (trabajo sin guardar).
fn recovery_dir() -> Option<PathBuf> {
    registro::carpeta().map(|c| c.join("recuperacion"))
}

/// La escala tal como la escribe el motor ("1:50 (el rótulo dice 1:100)"),
/// en el idioma de la interfaz.
fn ratio_text(r: &str) -> String {
    r.replace(
        "(el rótulo dice ",
        pick("(title block says ", "(el rótulo dice ", "(Plankopf: ", "(le cartouche indique ", "(a legenda diz ", "(il cartiglio dice "),
    )
    .replace(
        "(impreso a otro tamaño)",
        pick(
            "(printed at another size)",
            "(impreso a otro tamaño)",
            "(in anderer Größe gedruckt)",
            "(imprimé à une autre taille)",
            "(impresso em outro tamanho)",
            "(stampato in altra dimensione)",
        ),
    )
}

/// Aviso de la escala (barra y rótulo que no coinciden, unidad supuesta) en
/// el idioma de la interfaz. El motor decide cuándo hay aviso.
fn scale_warning(s: &Scale) -> Option<String> {
    s.warning()?;
    let w = if s.ratio.contains("(el rótulo dice") {
        pick(
            "the scale bar and the title block don't match",
            "la barra y el rótulo no coinciden",
            "Maßstabsleiste und Plankopf stimmen nicht überein",
            "la barre d'échelle et le cartouche ne concordent pas",
            "a barra e a legenda não coincidem",
            "la barra e il cartiglio non coincidono",
        )
    } else if s.unit == "ud" {
        pick(
            "the PDF doesn't state the unit: calibrate to measure in meters",
            "el PDF no dice la unidad: calibra para medir en metros",
            "das PDF nennt keine Einheit: kalibrieren, um in Metern zu messen",
            "le PDF n'indique pas l'unité : calibrez pour mesurer en mètres",
            "o PDF não informa a unidade: calibre para medir em metros",
            "il PDF non indica l'unità: calibra per misurare in metri",
        )
    } else {
        pick(
            "the PDF doesn't state the unit: millimeters assumed",
            "el PDF no dice la unidad: se suponen milímetros",
            "das PDF nennt keine Einheit: Millimeter angenommen",
            "le PDF n'indique pas l'unité : millimètres supposés",
            "o PDF não informa a unidade: milímetros assumidos",
            "il PDF non indica l'unità: si assumono millimetri",
        )
    };
    Some(w.to_string())
}

/// Medida hecha en una hoja sin escala (sale en mm de papel).
fn paper_msg(what: &str, l: &str) -> String {
    tr!(
        "{what}: {l} on paper. This sheet has no scale: Measure → Calibrate to measure in meters",
        "{what}: {l} de papel. Esta hoja no tiene escala: Medir → Calibrar para medir en metros",
        "{what}: {l} auf dem Papier. Dieses Blatt hat keinen Maßstab: Messen → Kalibrieren, um in Metern zu messen",
        "{what} : {l} sur le papier. Cette feuille n'a pas d'échelle : Mesurer → Calibrer pour mesurer en mètres",
        "{what}: {l} no papel. Esta folha não tem escala: Medir → Calibrar para medir em metros",
        "{what}: {l} su carta. Questo foglio non ha scala: Misurare → Calibrare per misurare in metri"
    )
}
