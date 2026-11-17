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
    draw_inline_editor, draw_input_bar, draw_search_bar, group_layers, ActionBar, BarButton,
    BarHits, Canvas, LayerPanel, LayerRow, PanelAction, SelAction, Text,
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

    /// Ancho de la zona del documento (la ventana menos el panel).
    fn view_width(&self) -> f64 {
        let w = self.window.as_ref().map(|w| w.inner_size().width).unwrap_or(1);
        w.saturating_sub(self.panel.width(self.scale())) as f64
    }

    /// ¿Está el ratón sobre el panel de capas?
    fn over_panel(&self) -> bool {
        self.panel.open && self.mouse.x >= self.view_width()
    }

    fn panel_click(&mut self) {
        let scale = self.scale();
        let pw = self.panel.width(scale) as f32;
        let (x, y) = ((self.mouse.x - self.view_width()) as f32, self.mouse.y as f32);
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
        let Some(win) = &self.window else { return };
        let s = win.inner_size();
        let vw = self.view_width();
        if let Some(v) = &mut self.viewer {
            v.zoom_at(factor, vw / 2.0, s.height as f64 / 2.0);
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
        let height = self
            .window
            .as_ref()
            .map(|w| w.inner_size().height as f64)
            .unwrap_or(800.0);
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
            }
            Key::Named(NamedKey::Escape) => {
                self.goto.clear();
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
                let pw = self.panel.width(scale).min(w.get() - 1);
                let (fw, fh) = (w.get() as usize, h.get() as usize);
                let wake = match &mut self.viewer {
                    Some(v) if pw > 0 => {
                        self.panel.note = (!v.current_page_uses_layers())
                            .then(|| "Esta hoja no usa capas".to_string());
                        // El documento se pinta aparte y se copia a la izquierda del panel.
                        let vw = fw - pw as usize;
                        self.view_buf.resize(vw * fh, 0);
                        let wake = v.render(&mut self.view_buf, vw as u32, fh as u32);
                        for row in 0..fh {
                            buf[row * fw..row * fw + vw]
                                .copy_from_slice(&self.view_buf[row * vw..(row + 1) * vw]);
                        }
                        let mouse = (self.mouse.x >= vw as f64)
                            .then(|| ((self.mouse.x - vw as f64) as f32, self.mouse.y as f32));
                        let mut cv = Canvas {
                            px: &mut buf,
                            w: fw,
                            h: fh,
                        };
                        self.panel.draw(&mut cv, vw as i32, &self.layers, mouse, scale);
                        wake
                    }
                    Some(v) => v.render(&mut buf, w.get(), h.get()),
                    None => {
                        buf.fill(0x3B3E43);
                        None
                    }
                };
                if self.ui_text.is_none() {
                    self.ui_text = Text::new(false);
                }
                let sel_box = self.viewer.as_ref().and_then(|v| v.selection_box());
                self.action_bar = None;
                self.top_bar = None;
                if let (Some(edit), Some(sb), Some(t)) = (&self.editing, sel_box, self.ui_text.as_mut()) {
                    // Edición encima del propio texto.
                    let mut cv = Canvas {
                        px: &mut buf,
                        w: fw,
                        h: fh,
                    };
                    draw_inline_editor(&mut cv, t, sb, edit, scale);
                } else if let Some(edit) = &self.editing {
                    let area = (w.get() - self.panel.width(scale).min(w.get() - 1)) as i32;
                    if let Some(t) = self.ui_text.as_mut() {
                        let mut cv = Canvas {
                            px: &mut buf,
                            w: fw,
                            h: fh,
                        };
                        self.top_bar = Some(draw_input_bar(
                            &mut cv,
                            t,
                            area,
                            edit,
                            "Texto nuevo",
                            "Intro aplica · Esc cancela",
                            false,
                            Some((self.mouse.x, self.mouse.y)),
                            scale,
                        ));
                    }
                } else if self.search_open {
                    if self.ui_text.is_none() {
                        self.ui_text = Text::new(false);
                    }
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
                    let area = (w.get() - self.panel.width(scale).min(w.get() - 1)) as i32;
                    if let Some(t) = self.ui_text.as_mut() {
                        let mut cv = Canvas {
                            px: &mut buf,
                            w: fw,
                            h: fh,
                        };
                        let m = Some((self.mouse.x, self.mouse.y));
                        self.top_bar = Some(draw_search_bar(&mut cv, t, area, &self.query, &status, m, scale));
                    }
                }
                // Barra flotante sobre la selección (cuando se ha soltado el ratón).
                if self.editing.is_none() && !self.drag_select {
                    if let (Some(sb), Some(t)) = (sel_box, self.ui_text.as_mut()) {
                        let area_w = (w.get() - self.panel.width(scale).min(w.get() - 1)) as i32;
                        let bar = ActionBar::layout(t, sb, (area_w, h.get() as i32), scale);
                        let mut cv = Canvas {
                            px: &mut buf,
                            w: fw,
                            h: fh,
                        };
                        let m = Some((self.mouse.x, self.mouse.y));
                        bar.draw(&mut cv, t, m, scale);
                        self.action_bar = Some(bar);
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
                    let h = self.window.as_ref().map(|w| w.inner_size().height).unwrap_or(1);
                    let scale = self.scale();
                    self.panel.wheel(dy as f32, self.layers.len(), h, scale);
                    self.redraw();
                    return;
                }
                if let Some(v) = &mut self.viewer {
                    if self.mods.control_key() || self.mods.super_key() {
                        v.zoom_at(1.0015f64.powf(dy), self.mouse.x, self.mouse.y);
                    } else if self.mods.shift_key() {
                        v.scroll_by(-dy, 0.0);
                    } else {
                        v.scroll_by(-dx, -dy);
                    }
                    self.redraw();
                }
            }
            WindowEvent::PinchGesture { delta, .. } => {
                if let Some(v) = &mut self.viewer {
                    v.zoom_at(1.0 + delta, self.mouse.x, self.mouse.y);
                    self.redraw();
                }
            }
            WindowEvent::CursorMoved { position, .. } if self.drag_select => {
                self.mouse = position;
                if let Some(v) = &mut self.viewer {
                    v.select_to(position.x, position.y);
                }
                self.redraw();
            }
            WindowEvent::CursorMoved { position, .. } => {
                if self.action_bar.as_ref().is_some_and(|b| {
                    b.contains(position.x, position.y) || b.contains(self.mouse.x, self.mouse.y)
                }) || self.top_bar.as_ref().is_some_and(|b| {
                    b.contains(position.x, position.y) || b.contains(self.mouse.x, self.mouse.y)
                }) {
                    self.redraw();
                }
                // Cursor de texto sobre las letras.
                if !self.dragging && position.x < self.view_width() {
                    let over = self
                        .viewer
                        .as_ref()
                        .is_some_and(|v| v.over_text(position.x, position.y));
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
                let bar_hit = self
                    .action_bar
                    .as_ref()
                    .filter(|_| pressed && button == MouseButton::Left)
                    .map(|b| (b.contains(self.mouse.x, self.mouse.y), b.hit(self.mouse.x, self.mouse.y)));
                if let Some((true, hit)) = bar_hit {
                    if let Some(a) = hit {
                        self.sel_action(a);
                    }
                    return;
                }
                // Botones de la barra de arriba: anterior, siguiente, cerrar.
                if let Some(tb) = self.top_bar.as_ref().filter(|_| pressed && button == MouseButton::Left) {
                    if tb.contains(self.mouse.x, self.mouse.y) {
                        match tb.hit(self.mouse.x, self.mouse.y) {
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
                // Un clic fuera mientras se edita: se cancela la edición.
                if pressed && self.editing.is_some() {
                    self.editing = None;
                }
                if pressed && self.over_panel() {
                    self.panel_click();
                    self.drag_view = false;
                } else if pressed {
                    // Botón izquierdo sobre texto: seleccionar; si no, mover.
                    let (mx, my) = (self.mouse.x, self.mouse.y);
                    let select = button == MouseButton::Left
                        && self.viewer.as_mut().is_some_and(|v| v.select_start(mx, my));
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
        status: Arc::new(std::sync::Mutex::new(None)),
        path: None,
        editing: None,
        action_bar: None,
        top_bar: None,
    };
    let _ = event_loop.run_app(&mut app);
}
