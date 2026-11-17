//! Visor PDF de escritorio.
//!
//!   visor [fichero.pdf]
//!
//! Rueda: desplazar · Ctrl+rueda / pellizco: zoom hacia el cursor ·
//! arrastrar: mover · número + Intro: ir a página · Ctrl+0 página entera ·
//! Ctrl+1 tamaño real · Ctrl+2 ancho · Ctrl+O abrir · arrastrar un PDF a la ventana.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use softbuffer::{Context, Surface};
use visor_core::Viewer;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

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
        match Viewer::open_with_password(&path, password.as_bytes(), notify) {
            Ok(v) => {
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
                    "{} — página {} de {} — {:.0}%",
                    v.title(),
                    v.current_page() + 1,
                    v.page_count(),
                    v.zoom() / real * 100.0
                );
                if !self.goto.is_empty() {
                    t.push_str(&format!(" — ir a la página: {}", self.goto));
                }
                t
            }
            (None, None) => "Motor PDF — arrastra un PDF aquí o pulsa Ctrl+O".into(),
        };
        w.set_title(&t);
    }

    fn zoom_center(&mut self, factor: f64) {
        let Some(win) = &self.window else { return };
        let s = win.inner_size();
        if let Some(v) = &mut self.viewer {
            v.zoom_at(factor, s.width as f64 / 2.0, s.height as f64 / 2.0);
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
                "q" | "w" => el.exit(),
                _ => {}
            },
            Key::Character(c) if c.chars().all(|ch| ch.is_ascii_digit()) => {
                if self.goto.len() < 9 {
                    self.goto.push_str(c);
                }
            }
            Key::Named(NamedKey::Enter) => {
                if let (Ok(n), Some(v)) = (self.goto.parse::<usize>(), &mut self.viewer) {
                    v.goto_page(n.saturating_sub(1));
                }
                self.goto.clear();
            }
            Key::Named(NamedKey::Escape) => self.goto.clear(),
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
            WindowEvent::CloseRequested => el.exit(),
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
                let wake = match &mut self.viewer {
                    Some(v) => v.render(&mut buf, w.get(), h.get()),
                    None => {
                        buf.fill(0x3B3E43);
                        None
                    }
                };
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
            WindowEvent::CursorMoved { position, .. } => {
                if self.dragging {
                    if let Some(v) = &mut self.viewer {
                        v.scroll_by(self.mouse.x - position.x, self.mouse.y - position.y);
                        self.redraw();
                    }
                }
                self.mouse = position;
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left | MouseButton::Middle,
                ..
            } => {
                self.dragging = state == ElementState::Pressed;
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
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
    };
    let _ = event_loop.run_app(&mut app);
}
