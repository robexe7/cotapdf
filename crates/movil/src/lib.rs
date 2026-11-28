//! Cota PDF para tablet y móvil.
//!
//! Primero Android (después iPad): la misma ventana (winit) y el mismo
//! dibujo por software (softbuffer) que el escritorio, con el núcleo del
//! visor de siempre. Lo nuevo es el manejo con los dedos (visor_core::gestos)
//! y una barra grande, cómoda de tocar.
//!
//! - Un dedo: desplazar (y soltar rápido sigue deslizando).
//! - Dos dedos: pellizcar para el zoom.
//! - Doble toque: acercar ahí; otro doble toque: volver al ancho de página.
//!
//! En el escritorio se puede probar con `cargo run -p movil --example escritorio`
//! (el ratón hace de dedo y la rueda de pellizco).

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use softbuffer::{Context, Surface};
use visor_core::gestos::{Fling, Gesture, Gestures};
use visor_core::ui::{Canvas, Text};
use visor_core::Viewer;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, StartCause, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

#[cfg(target_os = "android")]
mod android;

/// Aviso de que hay mosaicos nuevos que pintar.
pub struct Wake;

const BAR: u32 = 0x232428;
const BG: u32 = 0x3B3E43;
const TEXT: u32 = 0xE8E8EA;
const DIM: u32 = 0x9A9DA3;
const BUTTON: u32 = 0x34373C;
const ACCENT: u32 = 0x1764AC;

/// Botones de la barra.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    Prev,
    Next,
    FitPage,
    FitWidth,
}

/// Lo que se ve y cómo responde a los dedos, sin ventana (sirve igual en
/// Android, en el escritorio y en las pruebas).
pub struct Screen {
    viewer: Option<Viewer>,
    text: Option<Text>,
    bold: Option<Text>,
    gestures: Gestures,
    fling: Option<Fling>,
    t0: Instant,
    scale: f64,
    /// Aviso en lugar del documento (o encima, abajo).
    message: Option<String>,
    buttons: Vec<(Button, [f64; 4])>,
    view: Vec<u32>,
    /// Tras un doble toque (el siguiente vuelve al ancho de página).
    zoomed: bool,
    /// Ya se ajustó la primera vez que hubo tamaño.
    fitted: bool,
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
            view: Vec::new(),
            zoomed: false,
            fitted: false,
        }
    }

    pub fn set_scale(&mut self, scale: f64) {
        self.scale = scale;
        self.gestures.set_scale(scale);
    }

    fn now(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    /// Alto de la barra de arriba, en píxeles.
    pub fn bar_height(&self) -> f64 {
        (56.0 * self.scale).round()
    }

    pub fn open(&mut self, path: &Path, notify: Box<dyn Fn() + Send + Sync>) {
        match visor_core::motor::sync::guard(|| Viewer::open(path, notify)).unwrap_or_else(|| Err(visor_core::motor::Error::invalid("fallo interno"))) {
            Ok(v) => {
                self.viewer = Some(v);
                self.message = None;
                self.fitted = false;
                self.zoomed = false;
            }
            Err(e) => self.message = Some(format!("No se pudo abrir el PDF: {e}")),
        }
    }

    pub fn set_message(&mut self, m: impl Into<String>) {
        self.message = Some(m.into());
    }

    pub fn has_document(&self) -> bool {
        self.viewer.is_some()
    }

    /// Pinta la pantalla entera en `buf` (w×h). Devuelve cuándo volver a
    /// pintar (mosaicos pendientes, deslizamiento, pulsación larga).
    pub fn paint(&mut self, buf: &mut [u32], w: usize, h: usize) -> Option<Instant> {
        let s = self.scale as f32;
        let bar = (self.bar_height() as usize).min(h);
        let (vw, vh) = (w, h - bar);
        buf.fill(BG);
        // Documento.
        let mut wake = None;
        if let Some(v) = self.viewer.as_mut() {
            if vw > 0 && vh > 0 {
                if !self.fitted {
                    v.resize(vw as u32, vh as u32);
                    v.fit_width();
                    self.fitted = true;
                }
                self.view.resize(vw * vh, 0);
                wake = v.render(&mut self.view, vw as u32, vh as u32);
                for row in 0..vh {
                    let o = (row + bar) * w;
                    buf[o..o + vw].copy_from_slice(&self.view[row * vw..(row + 1) * vw]);
                }
            }
        } else if let Some(t) = self.text.as_mut() {
            let mut cv = Canvas { px: buf, w, h };
            let cx = w as f32 / 2.0;
            let mut y = h as f32 * 0.4;
            let lines: Vec<String> = match &self.message {
                Some(m) => vec![m.clone()],
                None => vec![
                    "Abre un plano desde Archivos, Drive o el correo:".into(),
                    "mantén pulsado el PDF → Abrir con → Cota PDF".into(),
                ],
            };
            if let Some(b) = self.bold.as_mut() {
                let title = "Cota PDF";
                let tw = b.width(title, 28.0 * s);
                b.draw(&mut cv, cx - tw / 2.0, y, title, 28.0 * s, TEXT);
            }
            y += 44.0 * s;
            for l in lines {
                let l = t.fit(&l, 16.0 * s, w as f32 - 32.0 * s);
                let lw = t.width(&l, 16.0 * s);
                t.draw(&mut cv, cx - lw / 2.0, y, &l, 16.0 * s, DIM);
                y += 26.0 * s;
            }
        }
        // Aviso encima del documento (errores al abrir otro, etc.).
        if let (Some(m), true, Some(t)) = (&self.message, self.viewer.is_some(), self.text.as_mut()) {
            let mut cv = Canvas { px: buf, w, h };
            let size = 14.0 * s;
            let m = t.fit(m, size, w as f32 - 48.0 * s);
            let mw = t.width(&m, size);
            let (x0, y1) = ((w as f32 - mw) / 2.0 - 14.0 * s, h as f32 - 24.0 * s);
            let y0 = y1 - size - 20.0 * s;
            cv.fill(x0 as i32, y0 as i32, (x0 + mw + 28.0 * s) as i32, y1 as i32, 0x1F2126);
            t.draw(&mut cv, x0 + 14.0 * s, y1 - 10.0 * s - size * 0.2, &m, size, TEXT);
        }
        self.paint_bar(buf, w, h, bar);
        // Deslizamiento en curso, o pulsación larga por detectar.
        if self.fling.is_some() {
            let soon = Instant::now() + Duration::from_millis(16);
            wake = Some(wake.map_or(soon, |w: Instant| w.min(soon)));
        }
        if let Some(t) = self.gestures.next_poll() {
            let at = self.t0 + Duration::from_secs_f64(t.max(0.0));
            wake = Some(wake.map_or(at, |w: Instant| w.min(at)));
        }
        wake
    }

    fn paint_bar(&mut self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        let s = self.scale as f32;
        let mut cv = Canvas { px: buf, w, h };
        cv.fill(0, 0, w as i32, bar as i32, BAR);
        cv.fill(0, bar as i32 - (1.0 * s).max(1.0) as i32, w as i32, bar as i32, 0x161719);
        self.buttons.clear();
        let pad = 12.0 * s;
        let (bh, size) = (40.0 * s, 15.0 * s);
        let y0 = (bar as f32 - bh) / 2.0;
        // A la derecha: anterior, «3 / 12», siguiente, página entera, ancho.
        let mut x = w as f32 - pad;
        let info = self.viewer.as_ref().map(|v| (v.current_page(), v.page_count(), v.title().to_string()));
        let Some(t) = self.text.as_mut() else { return };
        if let Some((page, pages, title)) = info {
            let labels: [(Button, &str); 4] = [(Button::FitWidth, "Ancho"), (Button::FitPage, "Página"), (Button::Next, "›"), (Button::Prev, "‹")];
            for (i, (b, label)) in labels.iter().enumerate() {
                let bw = if label.chars().count() == 1 { 44.0 * s } else { t.width(label, size) + 28.0 * s };
                let x0 = x - bw;
                cv.fill(x0 as i32, y0 as i32, x as i32, (y0 + bh) as i32, BUTTON);
                let ls = if label.chars().count() == 1 { 24.0 * s } else { size };
                let lw = t.width(label, ls);
                t.draw(&mut cv, x0 + (bw - lw) / 2.0, y0 + bh / 2.0 + ls * 0.36, label, ls, TEXT);
                self.buttons.push((*b, [x0 as f64, y0 as f64, x as f64, (y0 + bh) as f64]));
                x = x0 - if i == 1 { 4.0 * s } else { 8.0 * s };
                if i == 2 {
                    // Entre «›» y «‹»: la página.
                    let p = format!("{} / {}", page + 1, pages);
                    let pw = t.width(&p, size);
                    t.draw(&mut cv, x - pw - 8.0 * s, y0 + bh / 2.0 + size * 0.36, &p, size, TEXT);
                    x -= pw + 16.0 * s;
                }
            }
            // A la izquierda: la marca y el nombre del documento.
            cv.fill(pad as i32, (y0 + 8.0 * s) as i32, (pad + 4.0 * s) as i32, (y0 + bh - 8.0 * s) as i32, ACCENT);
            let max = x - pad - 20.0 * s;
            if max > 40.0 * s {
                let name = t.fit(&title, size, max);
                t.draw(&mut cv, pad + 14.0 * s, y0 + bh / 2.0 + size * 0.36, &name, size, TEXT);
            }
        } else if let Some(b) = self.bold.as_mut() {
            b.draw(&mut cv, pad, y0 + bh / 2.0 + size * 0.36, "Cota PDF", size, TEXT);
        }
    }

    /// Un dedo (o el ratón) se apoya, se mueve o se levanta. Devuelve si hay
    /// que repintar.
    pub fn touch(&mut self, id: u64, phase: TouchPhase, x: f64, y: f64) -> bool {
        let t = self.now();
        let bar = self.bar_height();
        let events = match phase {
            TouchPhase::Started => {
                self.fling = None;
                // Los botones de la barra responden al apoyar (más rápido).
                if y < bar {
                    if let Some(&(b, _)) = self.buttons.iter().find(|(_, r)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3]) {
                        self.button(b);
                        return true;
                    }
                    return false;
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
        for e in events {
            self.gesture(e, t);
        }
        any
    }

    /// Rueda del ratón (escritorio): zoom en el punto.
    pub fn wheel(&mut self, dy: f64, x: f64, y: f64) {
        let bar = self.bar_height();
        if let Some(v) = self.viewer.as_mut() {
            v.zoom_at(1.0015f64.powf(dy), x, y - bar);
        }
    }

    fn gesture(&mut self, g: Gesture, t: f64) {
        let Some(v) = self.viewer.as_mut() else { return };
        match g {
            Gesture::Pan { dx, dy } => v.scroll_by(dx, dy),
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
            Gesture::Fling { vx, vy } => self.fling = Some(Fling::new(vx, vy, t)),
            Gesture::Tap { .. } | Gesture::LongPress { .. } => {
                self.message = None;
            }
        }
    }

    fn button(&mut self, b: Button) {
        let Some(v) = self.viewer.as_mut() else { return };
        match b {
            Button::Prev => v.goto_page(v.current_page().saturating_sub(1)),
            Button::Next => {
                let n = v.page_count();
                v.goto_page((v.current_page() + 1).min(n.saturating_sub(1)));
            }
            Button::FitPage => {
                v.fit_page();
                self.zoomed = false;
            }
            Button::FitWidth => {
                v.fit_width();
                self.zoomed = false;
            }
        }
    }

    /// Avanza el deslizamiento y la pulsación larga. Devuelve si hay que repintar.
    pub fn tick(&mut self) -> bool {
        let t = self.now();
        let mut again = false;
        if let Some(f) = self.fling.as_mut() {
            match f.step(t) {
                Some((dx, dy)) => {
                    if let Some(v) = self.viewer.as_mut() {
                        v.scroll_by(dx, dy);
                    }
                    again = true;
                }
                None => self.fling = None,
            }
        }
        if let Some(g) = self.gestures.poll(t) {
            self.gesture(g, t);
            again = true;
        }
        again
    }

    /// La ventana cambió de tamaño.
    pub fn resized(&mut self, w: u32, h: u32) {
        let bar = self.bar_height() as u32;
        if let Some(v) = self.viewer.as_mut() {
            v.resize(w, h.saturating_sub(bar));
        }
    }
}

/// La app: ventana, superficie y pantalla.
pub struct App {
    window: Option<Arc<Window>>,
    surface: Option<Surface<Arc<Window>, Arc<Window>>>,
    screen: Screen,
    proxy: EventLoopProxy<Wake>,
    pending: Arc<AtomicBool>,
    to_open: Option<PathBuf>,
    /// Ratón como dedo (escritorio).
    mouse: (f64, f64),
    mouse_down: bool,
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
}

impl ApplicationHandler<Wake> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        // En Android la ventana se pierde al salir de la app y se crea de
        // nuevo al volver; el documento sigue abierto.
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
            let notify = self.notify();
            self.screen.open(&p, notify);
        }
        self.redraw();
    }

    fn suspended(&mut self, _el: &ActiveEventLoop) {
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
            self.redraw();
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(s) => {
                self.screen.resized(s.width, s.height);
                self.redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.screen.set_scale(scale_factor);
                self.redraw();
            }
            WindowEvent::Touch(t) => {
                if self.screen.touch(t.id, t.phase, t.location.x, t.location.y) {
                    self.redraw();
                }
            }
            // Escritorio: el ratón hace de dedo y la rueda de pellizco.
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse = (position.x, position.y);
                if self.mouse_down && self.screen.touch(u64::MAX, TouchPhase::Moved, position.x, position.y) {
                    self.redraw();
                }
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => {
                let down = state == ElementState::Pressed;
                self.mouse_down = down;
                let phase = if down { TouchPhase::Started } else { TouchPhase::Ended };
                if self.screen.touch(u64::MAX, phase, self.mouse.0, self.mouse.1) {
                    self.redraw();
                }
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
                let (Some(win), Some(surface)) = (&self.window, self.surface.as_mut()) else { return };
                let size = win.inner_size();
                let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else { return };
                if surface.resize(w, h).is_err() {
                    return;
                }
                let Ok(mut buf) = surface.buffer_mut() else { return };
                let wake = visor_core::motor::sync::guard(|| self.screen.paint(&mut buf, w.get() as usize, h.get() as usize)).flatten();
                let _ = buf.present();
                el.set_control_flow(match wake {
                    Some(t) => ControlFlow::WaitUntil(t),
                    None => ControlFlow::Wait,
                });
            }
            _ => {}
        }
    }
}

/// Arranca la app con su bucle de eventos. `open`: el PDF con que se abrió
/// (o un aviso si no se pudo leer).
pub fn run(el: EventLoop<Wake>, open: Result<Option<PathBuf>, String>) {
    let mut screen = Screen::new(1.0);
    let to_open = match open {
        Ok(p) => p,
        Err(e) => {
            screen.set_message(e);
            None
        }
    };
    let mut app = App {
        window: None,
        surface: None,
        screen,
        proxy: el.create_proxy(),
        pending: Arc::new(AtomicBool::new(false)),
        to_open,
        mouse: (0.0, 0.0),
        mouse_down: false,
    };
    if let Err(e) = el.run_app(&mut app) {
        log::error!("bucle de eventos: {e}");
    }
}

/// Punto de entrada en Android.
#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    use winit::platform::android::EventLoopBuilderExtAndroid;
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("CotaPDF"));
    std::panic::set_hook(Box::new(|info| log::error!("fallo: {info}")));
    let open = android::pdf_from_intent(&app);
    let el = match EventLoop::<Wake>::with_user_event().with_android_app(app).build() {
        Ok(el) => el,
        Err(e) => {
            log::error!("no se pudo crear el bucle de eventos: {e}");
            return;
        }
    };
    run(el, open);
}
