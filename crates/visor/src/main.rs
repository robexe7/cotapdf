//! Visor PDF de escritorio.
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

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use softbuffer::{Context, Surface};
use visor_core::ui::{
    draw_inline_editor, draw_input_bar, draw_search_bar, draw_toolbar, group_layers, ActionBar,
    draw_scroll_bubble, BarButton, BarHits, Canvas, LayerPanel, LayerRow, PanelAction, Scrollbar,
    draw_stroke, Menu, PadButton, SelAction, SignPad, Text, ThumbAction, Thumbs, Tool, Toolbar,
    ToolbarState,
};
use visor_core::Viewer;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window, WindowId};

/// Aviso de los hilos de trabajo: hay mosaicos nuevos.
struct Wake;

struct App {
    proxy: EventLoopProxy<Wake>,
    wake_pending: Arc<AtomicBool>,
    window: Option<Arc<Window>>,
    surface: Option<Surface<Arc<Window>, Arc<Window>>>,
    viewer: Option<Viewer>,
    pending_open: Option<PathBuf>,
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
    editing: Option<String>,
    /// Barra flotante sobre la selección (Copiar, Editar, Buscar, Resaltar).
    action_bar: Option<ActionBar>,
    /// Barra de búsqueda o edición de arriba (con sus botones).
    top_bar: Option<BarHits>,
    /// Barra de herramientas (dónde quedó cada botón) y miniaturas.
    toolbar: Option<Toolbar>,
    thumbs: Thumbs,
    /// Escribiendo un número de página en el campo de la barra.
    goto_focus: bool,
    /// Barras de desplazamiento (vertical, horizontal) del último fotograma.
    scrollbars: (Option<Scrollbar>, Option<Scrollbar>),
    /// Arrastrando un tirador: (vertical, dónde se cogió).
    drag_scroll: Option<(bool, f64)>,
    /// Botón pulsado sobre una miniatura (altura del clic): puede ser un arrastre.
    thumb_press: Option<f64>,
    /// Escribiendo en un campo de texto: (campo, widget, texto).
    field_edit: Option<(usize, usize, String)>,
    /// Desplegable abierto de un campo: (campo, menú).
    field_menu: Option<(usize, Menu)>,
    /// Colocando algo en la página con el próximo clic.
    place: Option<Place>,
    /// Escribiendo texto libre: (página, punto PDF, punto en pantalla, texto).
    text_input: Option<(usize, visor_core::motor::render::geom::Pt, (f64, f64), String)>,
    /// Panel de dibujar la firma (y si se está dibujando un trazo).
    pad: Option<SignPad>,
    pad_drawing: bool,
    /// Firma guardada (normalizada: ancho 1, y hacia arriba).
    signature: Option<Vec<Vec<(f32, f32)>>>,
}

/// Qué se coloca con el próximo clic sobre la página.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Text,
    Sign,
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

fn load_signature() -> Option<Vec<Vec<(f32, f32)>>> {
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
    (!strokes.is_empty()).then_some(strokes)
}

fn save_signature(sig: &[Vec<(f32, f32)>]) {
    let Some(p) = signature_path() else { return };
    let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
    let text: Vec<String> = sig
        .iter()
        .map(|s| s.iter().map(|(x, y)| format!("{x:.4},{y:.4}")).collect::<Vec<_>>().join(" "))
        .collect();
    let _ = std::fs::write(p, text.join("\n"));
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

    fn open_with(&mut self, path: PathBuf, password: &str) {
        let proxy = self.proxy.clone();
        let pending = self.wake_pending.clone();
        let notify = Box::new(move || {
            // Varios mosaicos seguidos producen un solo repintado.
            if !pending.swap(true, Ordering::AcqRel) {
                let _ = proxy.send_event(Wake);
            }
        });
        // Cambios sin guardar en el documento actual: preguntar antes.
        if !self.confirm_discard() {
            return;
        }
        match Viewer::open_with_password(&path, password.as_bytes(), notify) {
            Ok(v) => {
                self.path = Some(path.clone());
                self.editing = None;
                self.layers = group_layers(&v.layers());
                // Los documentos con capas (planos) abren con el panel a la vista.
                self.panel.open = !self.layers.is_empty();
                self.panel.reset_scroll();
                self.viewer = Some(v);
                self.error = None;
            }
            Err(visor_core::motor::Error::Password) => {
                self.error = Some(if password.is_empty() {
                    "PDF protegido: escribe la contraseña y pulsa Intro (Esc cancela)".into()
                } else {
                    "Contraseña incorrecta: vuelve a intentarlo (Esc cancela)".into()
                });
                self.locked = Some(path);
            }
            Err(e) => self.error = Some(format!("No se pudo abrir {}: {e}", path.display())),
        }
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
                    "Motor PDF — {e} — {}",
                    "•".repeat(self.password.chars().count())
                )
            }
            (_, Some(e)) => format!("Motor PDF — {e}"),
            (Some(v), None) => {
                let real = 96.0 / 72.0 * w.scale_factor();
                let mut t = format!(
                    "{}{} — página {} de {} — {:.0}%",
                    if v.is_dirty() { "• " } else { "" },
                    v.title(),
                    v.current_page() + 1,
                    v.page_count(),
                    v.zoom() / real * 100.0
                );
                if !self.goto.is_empty() {
                    t.push_str(&format!(" — ir a la página: {}", self.goto));
                }
                if let Some(s) = self.status.lock().unwrap().as_ref() {
                    t.push_str(&format!(" — {s}"));
                }
                t
            }
            (None, None) => "Motor PDF — arrastra un PDF aquí o pulsa Ctrl+O".into(),
        };
        w.set_title(&t);
    }

    fn scale(&self) -> f32 {
        self.window.as_ref().map(|w| w.scale_factor() as f32).unwrap_or(1.0)
    }

    fn zones(&self) -> Zones {
        let (w, h) = self
            .window
            .as_ref()
            .map(|w| (w.inner_size().width.max(1), w.inner_size().height.max(1)))
            .unwrap_or((1, 1));
        let scale = self.scale();
        let top = Toolbar::height(scale).min(h - 1);
        let left = if self.viewer.is_some() {
            self.thumbs.width(scale).min(w / 3)
        } else {
            0
        };
        let pw = self.panel.width(scale).min(w / 2);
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
        self.panel.open && self.mouse.x >= self.view_width() && self.mouse.y >= self.zones().top as f64
    }

    fn over_thumbs(&self) -> bool {
        let z = self.zones();
        self.thumbs.open && self.mouse.x < z.left as f64 && self.mouse.y >= z.top as f64
    }

    fn open_pad(&mut self) {
        let Some(win) = &self.window else { return };
        let s = win.inner_size();
        self.pad = Some(SignPad::new(s.width as i32, s.height as i32, self.scale()));
        self.place = None;
    }

    /// Guarda el texto libre que se está escribiendo.
    fn commit_text_input(&mut self) {
        let Some((page, at, _, text)) = self.text_input.take() else { return };
        if text.trim().is_empty() {
            return;
        }
        if let Some(v) = self.viewer.as_mut() {
            let msg = match v.add_text(page, at, &text, 12.0) {
                Ok(()) => "Texto añadido. Ctrl+Z deshace, Ctrl+S guarda".to_string(),
                Err(e) => format!("No se pudo añadir el texto: {e}"),
            };
            *self.status.lock().unwrap() = Some(msg);
        }
    }

    /// Coloca la firma guardada centrada en el punto de la pantalla (lx, ly).
    fn place_signature(&mut self, lx: f64, ly: f64) {
        let (Some(sig), Some(v)) = (self.signature.clone(), self.viewer.as_mut()) else { return };
        let Some((page, c)) = v.page_point(lx, ly) else {
            *self.status.lock().unwrap() = Some("Coloca la firma dentro de una página".into());
            return;
        };
        let (w, h) = sig_size(&sig);
        let k = SIGN_WIDTH / w as f64;
        let strokes: Vec<Vec<visor_core::motor::render::geom::Pt>> = sig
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
        let msg = match v.add_ink(page, &strokes, 1.6) {
            Ok(()) => "Firma colocada. Ctrl+Z deshace, Ctrl+S guarda".to_string(),
            Err(e) => format!("No se pudo firmar: {e}"),
        };
        *self.status.lock().unwrap() = Some(msg);
    }

    /// Guarda lo escrito en el campo que se está editando.
    fn commit_field(&mut self) {
        let Some((fi, _, text)) = self.field_edit.take() else { return };
        let Some(v) = self.viewer.as_mut() else { return };
        let Some(f) = v.form_fields().get(fi).cloned() else { return };
        if f.value == text {
            return;
        }
        if let Err(e) = v.fill_fields(&[(f.id, visor_core::motor::forms::Value::Text(text))]) {
            *self.status.lock().unwrap() = Some(format!("No se pudo rellenar: {e}"));
        }
    }

    /// Siguiente campo de texto (Tab).
    fn next_text_field(&self, from: usize) -> Option<(usize, usize, String)> {
        let v = self.viewer.as_ref()?;
        let fs = v.form_fields();
        let n = fs.len();
        (1..=n).map(|k| (from + k) % n).find_map(|i| {
            let f = &fs[i];
            (matches!(f.kind, visor_core::motor::forms::FieldKind::Text { .. }) && !f.read_only && !f.widgets.is_empty())
                .then(|| (i, 0, f.value.clone()))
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
                self.field_edit = Some((fi, wi, f.value.clone()));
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
            *self.status.lock().unwrap() = Some(format!("No se pudo rellenar: {e}"));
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
        let plural = |n: usize| if n == 1 { "página" } else { "páginas" };
        let msg = match a {
            ThumbAction::RotateLeft | ThumbAction::RotateRight => {
                let deg = if a == ThumbAction::RotateRight { 90 } else { -90 };
                match v.rotate_pages(&pages, deg) {
                    Ok(()) => format!("{n} {} girada{}. Ctrl+Z deshace", plural(n), if n == 1 { "" } else { "s" }),
                    Err(e) => format!("No se pudo girar: {e}"),
                }
            }
            ThumbAction::Delete => match v.delete_pages(&pages) {
                Ok(()) => {
                    self.thumbs.selected.clear();
                    format!("{n} {} borrada{}. Ctrl+Z deshace", plural(n), if n == 1 { "" } else { "s" })
                }
                Err(e) => format!("No se pudo borrar: {e}"),
            },
            ThumbAction::Insert => {
                let at = pages.iter().max().map(|p| p + 1).unwrap_or(0);
                match rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_file() {
                    None => return,
                    Some(path) => match v.insert_pdf(&path, at) {
                        Ok(k) => {
                            self.thumbs.selected = (at..at + k).collect();
                            format!("Insertadas {k} {} de {}. Ctrl+Z deshace", plural(k), path.display())
                        }
                        Err(e) => format!("No se pudo insertar: {e}"),
                    },
                }
            }
            ThumbAction::Extract => {
                let base = self
                    .path
                    .as_ref()
                    .and_then(|p| p.file_stem())
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "documento".into());
                let name = if n == 1 {
                    format!("{base} (página {}).pdf", pages[0] + 1)
                } else {
                    format!("{base} ({n} páginas).pdf")
                };
                let mut dlg = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).set_file_name(&name);
                if let Some(dir) = self.path.as_ref().and_then(|p| p.parent()) {
                    dlg = dlg.set_directory(dir);
                }
                match dlg.save_file() {
                    None => return,
                    Some(out) => match v.extract_pages(&pages).and_then(|b| std::fs::write(&out, b).map_err(Into::into)) {
                        Ok(()) => format!("Extraídas {n} {} a {}", plural(n), out.display()),
                        Err(e) => format!("No se pudo extraer: {e}"),
                    },
                }
            }
        };
        *self.status.lock().unwrap() = Some(msg);
        self.redraw();
    }

    /// Acción de un botón de la barra de herramientas.
    fn tool(&mut self, t: Tool) {
        match t {
            Tool::Thumbs => self.thumbs.open = !self.thumbs.open,
            Tool::Open => {
                if let Some(p) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_file() {
                    self.open(p);
                }
            }
            Tool::Save => self.save(),
            Tool::Undo => {
                if let Some(v) = &mut self.viewer {
                    let msg = match v.undo() {
                        Ok(()) => "Deshecho".to_string(),
                        Err(e) => format!("No se pudo deshacer: {e}"),
                    };
                    *self.status.lock().unwrap() = Some(msg);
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
            Tool::AddText => {
                self.place = Some(Place::Text);
                *self.status.lock().unwrap() = Some("Haz clic donde quieras escribir (Esc cancela)".into());
            }
            Tool::Sign => {
                if self.signature.is_some() {
                    self.place = Some(Place::Sign);
                    *self.status.lock().unwrap() =
                        Some("Clic para colocar la firma · N: dibujar otra · Esc cancela".into());
                } else {
                    self.open_pad();
                }
            }
        }
        self.redraw();
    }

    fn panel_click(&mut self) {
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
        // Escribiendo texto libre en la página.
        if let Some((page, at, sp, mut text)) = self.text_input.take() {
            match key.as_ref() {
                Key::Named(NamedKey::Enter) if self.mods.shift_key() => {
                    text.push('\n');
                    self.text_input = Some((page, at, sp, text));
                }
                Key::Named(NamedKey::Enter) => {
                    self.text_input = Some((page, at, sp, text));
                    self.commit_text_input();
                }
                Key::Named(NamedKey::Escape) => {}
                Key::Named(NamedKey::Backspace) => {
                    text.pop();
                    self.text_input = Some((page, at, sp, text));
                }
                Key::Named(NamedKey::Space) => {
                    text.push(' ');
                    self.text_input = Some((page, at, sp, text));
                }
                Key::Character(c) if !ctrl => {
                    text.push_str(c);
                    self.text_input = Some((page, at, sp, text));
                }
                _ => self.text_input = Some((page, at, sp, text)),
            }
            self.redraw();
            return;
        }
        // Colocando: Esc cancela; N dibuja otra firma.
        if self.place.is_some() {
            match key.as_ref() {
                Key::Named(NamedKey::Escape) => {
                    self.place = None;
                    *self.status.lock().unwrap() = None;
                    self.redraw();
                    return;
                }
                Key::Character("n" | "N") if self.place == Some(Place::Sign) && !ctrl => {
                    self.open_pad();
                    self.redraw();
                    return;
                }
                _ => {}
            }
        }
        // Escribiendo en un campo del formulario.
        if let Some((fi, wi, mut text)) = self.field_edit.take() {
            if ctrl {
                self.field_edit = Some((fi, wi, text));
            } else {
                match key.as_ref() {
                    Key::Named(NamedKey::Enter) if self.mods.shift_key() => {
                        text.push('\n');
                        self.field_edit = Some((fi, wi, text));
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
                    Key::Named(NamedKey::Backspace) => {
                        text.pop();
                        self.field_edit = Some((fi, wi, text));
                    }
                    Key::Named(NamedKey::Space) => {
                        text.push(' ');
                        self.field_edit = Some((fi, wi, text));
                    }
                    Key::Character(c) => {
                        text.push_str(c);
                        self.field_edit = Some((fi, wi, text));
                    }
                    _ => self.field_edit = Some((fi, wi, text)),
                }
                self.redraw();
                return;
            }
        }
        // Editando el texto seleccionado.
        if let Some(mut text) = self.editing.take() {
            if ctrl {
                self.editing = Some(text);
            } else {
                match key.as_ref() {
                    Key::Named(NamedKey::Enter) => {
                        let msg = match self.viewer.as_mut().map(|v| v.edit_selection(&text)) {
                            Some(Ok(visor_core::motor::edit::EditKind::SameFont)) => {
                                "Texto cambiado (con la fuente original). Ctrl+S guarda, Ctrl+Z deshace".to_string()
                            }
                            Some(Ok(_)) => "Texto cambiado con una fuente parecida: la original no tiene esas letras. Ctrl+Z deshace".to_string(),
                            Some(Err(e)) => format!("No se pudo cambiar: {e}"),
                            None => String::new(),
                        };
                        *self.status.lock().unwrap() = Some(msg);
                    }
                    Key::Named(NamedKey::Escape) => {}
                    Key::Named(NamedKey::Backspace) => {
                        text.pop();
                        self.editing = Some(text);
                    }
                    Key::Named(NamedKey::Space) => {
                        text.push(' ');
                        self.editing = Some(text);
                    }
                    Key::Character(c) => {
                        text.push_str(c);
                        self.editing = Some(text);
                    }
                    _ => self.editing = Some(text),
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
                            self.editing = v.editable_selection();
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
            Key::Character(c) if ctrl => match c {
                "o" | "O" => {
                    if let Some(p) = rfd::FileDialog::new()
                        .add_filter("PDF", &["pdf"])
                        .pick_file()
                    {
                        self.open(p);
                    }
                }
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
                "l" | "L" => self.toggle_panel(),
                "f" | "F" => self.search_open = true,
                "c" | "C" => self.copy(),
                "s" | "S" => self.save(),
                "z" | "Z" => {
                    if let Some(v) = &mut self.viewer {
                        let msg = match v.undo() {
                            Ok(()) => "Deshecho".to_string(),
                            Err(e) => format!("No se pudo deshacer: {e}"),
                        };
                        *self.status.lock().unwrap() = Some(msg);
                    }
                }
                "a" | "A" => {
                    if let Some(v) = &mut self.viewer {
                        v.select_all();
                    }
                    *self.status.lock().unwrap() =
                        Some("Todo seleccionado: Ctrl+C para copiar".into());
                }
                "q" | "w" => el.exit(),
                _ => {}
            },
            Key::Character(c) if c == "l" || c == "L" => self.toggle_panel(),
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
                    Some((_, Some(t))) => self.editing = Some(t),
                    Some((true, None)) => {
                        *self.status.lock().unwrap() =
                            Some("Para editar, selecciona texto de una sola página".into())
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
                    NamedKey::PageDown | NamedKey::Space => v.scroll_by(0.0, height * 0.9),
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
    /// Ejecuta una acción de la barra flotante.
    fn sel_action(&mut self, a: SelAction) {
        let Some(v) = self.viewer.as_mut() else { return };
        match a {
            SelAction::Copy => self.copy(),
            SelAction::Edit => match v.editable_selection() {
                Some(t) => self.editing = Some(t),
                None => {
                    *self.status.lock().unwrap() =
                        Some("Para editar, selecciona texto de una sola página".into())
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
                let msg = match v.highlight_selection() {
                    Ok(()) => "Resaltado. Ctrl+Z deshace, Ctrl+S guarda".to_string(),
                    Err(e) => format!("No se pudo resaltar: {e}"),
                };
                *self.status.lock().unwrap() = Some(msg);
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
            *self.status.lock().unwrap() = Some("No hay cambios que guardar".into());
            return;
        }
        let msg = match v.save_to(&path) {
            Ok(()) => format!("Guardado en {}", path.display()),
            Err(e) => format!("No se pudo guardar: {e}"),
        };
        *self.status.lock().unwrap() = Some(msg);
    }

    /// Si hay cambios sin guardar, pregunta. Devuelve false si se cancela.
    fn confirm_discard(&mut self) -> bool {
        if !self.viewer.as_ref().is_some_and(|v| v.is_dirty()) {
            return true;
        }
        let r = rfd::MessageDialog::new()
            .set_title("Motor PDF")
            .set_description("Hay cambios sin guardar. ¿Quieres guardarlos?")
            .set_buttons(rfd::MessageButtons::YesNoCancel)
            .show();
        match r {
            rfd::MessageDialogResult::Yes => {
                self.save();
                !self.viewer.as_ref().is_some_and(|v| v.is_dirty())
            }
            rfd::MessageDialogResult::No => true,
            _ => false,
        }
    }

    /// Copia el texto seleccionado al portapapeles (en segundo plano: con
    /// miles de páginas tarda un poco y la ventana no debe congelarse).
    fn copy(&mut self) {
        let Some(v) = self.viewer.as_ref().filter(|v| v.has_selection()) else {
            return;
        };
        *self.status.lock().unwrap() = Some("Copiando…".into());
        let status = self.status.clone();
        let proxy = self.proxy.clone();
        v.copy_selection(Box::new(move |text, pages| {
            let chars = text.chars().count();
            let ok = arboard::Clipboard::new()
                .and_then(|mut cb| cb.set_text(text))
                .is_ok();
            *status.lock().unwrap() = Some(if ok {
                format!(
                    "Copiado: {chars} caracteres de {pages} página{}",
                    if pages == 1 { "" } else { "s" }
                )
            } else {
                "No se pudo copiar al portapapeles".into()
            });
            let _ = proxy.send_event(Wake);
        }));
    }

    fn toggle_panel(&mut self) {
        if !self.layers.is_empty() {
            self.panel.open = !self.panel.open;
        }
    }
}

impl ApplicationHandler<Wake> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("Motor PDF")
            .with_inner_size(LogicalSize::new(1400.0, 900.0));
        let window = Arc::new(
            el.create_window(attrs)
                .expect("no se pudo crear la ventana"),
        );
        let context = Context::new(window.clone()).expect("softbuffer: contexto");
        let surface = Surface::new(&context, window.clone()).expect("softbuffer: superficie");
        self.window = Some(window);
        self.surface = Some(surface);
        if let Some(p) = self.pending_open.take() {
            self.open(p);
        }
        self.update_title();
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, _e: Wake) {
        self.wake_pending.store(false, Ordering::Release);
        self.redraw();
    }

    fn new_events(&mut self, _el: &ActiveEventLoop, cause: StartCause) {
        if let StartCause::ResumeTimeReached { .. } = cause {
            self.redraw();
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                if self.confirm_discard() {
                    el.exit();
                }
            }
            WindowEvent::Resized(_) => self.redraw(),
            WindowEvent::RedrawRequested => {
                let z = self.zones();
                let local = Some(self.local());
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
                buf.fill(0x3B3E43);
                if self.ui_text.is_none() {
                    self.ui_text = Text::new(false);
                }
                // 1. Documento y lo que va encima (en su propia zona).
                self.view_buf.resize(vw * vh, 0);
                let wake = match &mut self.viewer {
                    Some(v) => {
                        self.panel.note = (!v.current_page_uses_layers())
                            .then(|| "Esta hoja no usa capas".to_string());
                        v.render(&mut self.view_buf, vw as u32, vh as u32)
                    }
                    None => {
                        self.view_buf.fill(0x3B3E43);
                        None
                    }
                };
                let sel_box = self.viewer.as_ref().and_then(|v| v.selection_box());
                self.action_bar = None;
                self.top_bar = None;
                {
                    let mut cv = Canvas {
                        px: &mut self.view_buf,
                        w: vw,
                        h: vh,
                    };
                    if let (Some(edit), Some(sb), Some(t)) = (&self.editing, sel_box, self.ui_text.as_mut()) {
                        // Edición encima del propio texto.
                        draw_inline_editor(&mut cv, t, sb, edit, scale);
                    } else if let (Some(edit), Some(t)) = (&self.editing, self.ui_text.as_mut()) {
                        self.top_bar = Some(draw_input_bar(
                            &mut cv,
                            t,
                            vw as i32,
                            edit,
                            "Texto nuevo",
                            "Intro aplica · Esc cancela",
                            false,
                            local,
                            scale,
                        ));
                    } else if self.search_open {
                        let status = match self.viewer.as_ref().and_then(|v| v.search_status()) {
                            None => String::new(),
                            Some((0, _, true, _, _)) => "Sin resultados".into(),
                            Some((n, cur, done, scanned, total)) => {
                                let mut s = match cur {
                                    Some(c) => format!("{c} de {n}"),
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
                        draw_inline_editor(&mut cv, t, (sp.0, sp.1, sp.0 + 160.0 * scale as f64, sp.1 + hgt), &text.replace('\n', " ⏎ "), scale);
                    }
                    // Firma siguiendo al ratón antes de colocarla.
                    if let (Some(Place::Sign), Some(sig), Some(v), Some((mx, my))) =
                        (self.place, &self.signature, self.viewer.as_ref(), local)
                    {
                        let (w, h) = sig_size(sig);
                        let k = (SIGN_WIDTH * v.zoom()) as f32 / w;
                        for s in sig {
                            let pts: Vec<(f32, f32)> = s
                                .iter()
                                .map(|&(x, y)| (mx as f32 + (x - w / 2.0) * k, my as f32 - (y - h / 2.0) * k))
                                .collect();
                            draw_stroke(&mut cv, &pts, (1.6 * v.zoom()) as f32, 0x2A3C8A);
                        }
                    }
                    // Campo de formulario en edición y desplegable abierto.
                    if let (Some((fi, wi, text)), Some(v), Some(t)) =
                        (&self.field_edit, self.viewer.as_ref(), self.ui_text.as_mut())
                    {
                        if let Some(b) = v.widget_box(*fi, *wi) {
                            // En campos altos (varias líneas), letra de tamaño normal.
                            let b = (b.0, b.1, b.2, b.3.min(b.1 + 26.0 * scale as f64));
                            draw_inline_editor(&mut cv, t, b, &text.replace('\n', " ⏎ "), scale);
                        }
                    }
                    if let (Some((_, m)), Some(t)) = (&self.field_menu, self.ui_text.as_mut()) {
                        m.draw(&mut cv, t, local, scale);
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
                            let label = format!("Página {} de {}", v.current_page() + 1, v.page_count());
                            draw_scroll_bubble(&mut cv, t, &sb, &label, scale);
                        }
                        self.scrollbars = (sv, sh);
                    }
                    // Barra flotante sobre la selección (al soltar el ratón).
                    if self.editing.is_none() && !self.drag_select {
                        if let (Some(sb), Some(t)) = (sel_box, self.ui_text.as_mut()) {
                            let bar = ActionBar::layout(t, sb, (vw as i32, vh as i32), scale);
                            bar.draw(&mut cv, t, local, scale);
                            self.action_bar = Some(bar);
                        }
                    }
                }
                for row in 0..vh {
                    let o = (row + z.top as usize) * fw + z.left as usize;
                    buf[o..o + vw].copy_from_slice(&self.view_buf[row * vw..(row + 1) * vw]);
                }
                // 2. Miniaturas a la izquierda.
                if z.left > 0 {
                    if let (Some(v), Some(t)) = (self.viewer.as_ref(), self.ui_text.as_mut()) {
                        let lw = z.left as usize;
                        let mut tb = vec![0u32; lw * vh];
                        let mut cv = Canvas {
                            px: &mut tb,
                            w: lw,
                            h: vh,
                        };
                        let m = (self.mouse.x < z.left as f64)
                            .then(|| (self.mouse.x as f32, (self.mouse.y - z.top as f64) as f32));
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
                            buf[o..o + lw].copy_from_slice(&tb[row * lw..(row + 1) * lw]);
                        }
                        if let Some(v) = self.viewer.as_mut() {
                            v.want_thumbnails(a, b);
                        }
                    }
                } else if let Some(v) = self.viewer.as_mut() {
                    v.want_thumbnails(1, 0);
                }
                // 3. Panel de capas a la derecha.
                if z.pw > 0 {
                    let pw = z.pw as usize;
                    let mut pb = vec![0u32; pw * vh];
                    let mut cv = Canvas {
                        px: &mut pb,
                        w: pw,
                        h: vh,
                    };
                    let px0 = (z.left + z.vw) as f64;
                    let m = (self.mouse.x >= px0)
                        .then(|| ((self.mouse.x - px0) as f32, (self.mouse.y - z.top as f64) as f32));
                    self.panel.draw(&mut cv, 0, &self.layers, m, scale);
                    for row in 0..vh {
                        let o = (row + z.top as usize) * fw + (z.left + z.vw) as usize;
                        buf[o..o + pw].copy_from_slice(&pb[row * pw..(row + 1) * pw]);
                    }
                }
                // Panel de firma (encima de todo, al final).
                let pad_frame = self.pad.is_some();
                // 4. Barra de herramientas (su ayuda puede caer sobre el documento).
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
                            layers_on: self.panel.open,
                            search_on: self.search_open,
                            goto: (self.goto_focus || !self.goto.is_empty()).then(|| self.goto.clone()),
                        },
                        None => ToolbarState {
                            has_doc: false,
                            page: 0,
                            pages: 0,
                            zoom_pct: 100.0,
                            dirty: false,
                            can_undo: false,
                            has_layers: false,
                            thumbs_on: false,
                            layers_on: false,
                            search_on: false,
                            goto: None,
                        },
                    };
                    let mut cv = Canvas {
                        px: &mut buf,
                        w: fw,
                        h: fh,
                    };
                    let m = Some((self.mouse.x, self.mouse.y));
                    self.toolbar = Some(draw_toolbar(&mut cv, t, &st, m, scale));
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
                el.set_control_flow(match wake {
                    Some(t) => ControlFlow::WaitUntil(t),
                    None => ControlFlow::Wait,
                });
                self.update_title();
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
                    self.panel.wheel(dy as f32, self.layers.len(), h, scale);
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
            WindowEvent::CursorMoved { position, .. } if self.pad.is_some() => {
                self.mouse = position;
                if self.pad_drawing {
                    if let Some(p) = self.pad.as_mut() {
                        p.point(position.x, position.y, false);
                    }
                }
                self.redraw();
            }
            WindowEvent::CursorMoved { position, .. } if self.place == Some(Place::Sign) => {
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
                let old = self.local();
                let old_mouse = self.mouse;
                self.mouse = position;
                let new = self.local();
                self.mouse = old_mouse;
                let z = self.zones();
                // Barras y paneles que reaccionan al ratón: repintar.
                if self.action_bar.as_ref().is_some_and(|b| b.contains(new.0, new.1) || b.contains(old.0, old.1))
                    || self.top_bar.as_ref().is_some_and(|b| b.contains(new.0, new.1) || b.contains(old.0, old.1))
                    || position.y < z.top as f64 + 40.0
                    || self.mouse.y < z.top as f64 + 40.0
                    || (self.thumbs.open && (position.x < z.left as f64 || self.mouse.x < z.left as f64))
                    || [self.scrollbars.0, self.scrollbars.1]
                        .iter()
                        .flatten()
                        .any(|b| b.in_track(new.0, new.1) || b.in_track(old.0, old.1))
                {
                    self.redraw();
                }
                // Cursor de texto sobre las letras.
                let inside = new.0 >= 0.0 && new.1 >= 0.0 && new.0 < z.vw as f64 && new.1 < z.vh as f64;
                if !self.dragging {
                    let field = inside
                        && self
                            .viewer
                            .as_ref()
                            .is_some_and(|v| v.field_at(new.0, new.1).is_some());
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
                if self.panel.open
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
                button: button @ (MouseButton::Left | MouseButton::Middle),
                ..
            } => {
                let pressed = state == ElementState::Pressed;
                self.drag_select = false;
                let (lx, ly) = self.local();
                let left_down = pressed && button == MouseButton::Left;
                // Panel de firma.
                if self.pad.is_some() {
                    if button == MouseButton::Left {
                        let (mx, my) = (self.mouse.x, self.mouse.y);
                        if !pressed {
                            self.pad_drawing = false;
                        } else if let Some(pad) = self.pad.as_mut() {
                            match pad.hit(mx, my) {
                                Some(PadButton::Clear) => pad.strokes.clear(),
                                Some(PadButton::Cancel) => self.pad = None,
                                Some(PadButton::Accept) => {
                                    if let Some(sig) = pad.normalized() {
                                        save_signature(&sig);
                                        self.signature = Some(sig);
                                        self.place = Some(Place::Sign);
                                        *self.status.lock().unwrap() =
                                            Some("Clic para colocar la firma · N: dibujar otra · Esc cancela".into());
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
                // Colocar texto o firma con un clic en la página.
                if left_down && self.in_view() && self.mouse.y >= self.zones().top as f64 {
                    match self.place {
                        Some(Place::Text) => {
                            self.place = None;
                            *self.status.lock().unwrap() = None;
                            if let Some((page, at)) = self.viewer.as_ref().and_then(|v| v.page_point(lx, ly)) {
                                self.text_input = Some((page, at, (lx, ly), String::new()));
                            }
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
                                "Páginas movidas. Ctrl+Z deshace".to_string()
                            }
                            Err(e) => format!("No se pudo mover: {e}"),
                        };
                        *self.status.lock().unwrap() = Some(msg);
                    }
                    self.redraw();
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
                                if self.editing.take().is_none() {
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
                                            *self.status.lock().unwrap() = Some(format!("No se pudo rellenar: {e}"));
                                        }
                                    }
                                }
                            }
                        }
                        self.redraw();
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
                } else if pressed && self.in_view() {
                    // Botón izquierdo sobre texto: seleccionar; si no, mover.
                    let select = button == MouseButton::Left
                        && self.viewer.as_mut().is_some_and(|v| v.select_start(lx, ly));
                    self.drag_select = select;
                    self.drag_view = !select;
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
                    *self.status.lock().unwrap() = None;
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
    let event_loop = EventLoop::<Wake>::with_user_event()
        .build()
        .expect("no se pudo iniciar el bucle de eventos");
    let mut app = App {
        proxy: event_loop.create_proxy(),
        wake_pending: Arc::new(AtomicBool::new(false)),
        window: None,
        surface: None,
        viewer: None,
        pending_open: std::env::args_os().nth(1).map(PathBuf::from),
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
        goto_focus: false,
        scrollbars: (None, None),
        drag_scroll: None,
        thumb_press: None,
        field_edit: None,
        field_menu: None,
        place: None,
        text_input: None,
        pad: None,
        pad_drawing: false,
        signature: load_signature(),
    };
    let _ = event_loop.run_app(&mut app);
}
