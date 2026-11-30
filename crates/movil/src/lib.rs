//! Cota PDF para tablet y móvil.
//!
//! Primero Android (después iPad): la misma ventana (winit) y el mismo
//! dibujo por software (softbuffer) que el escritorio, con el núcleo del
//! visor de siempre. Lo nuevo es el manejo con los dedos (visor_core::gestos),
//! una barra grande, cómoda de tocar, y la **biblioteca**: los planos
//! importados desde Archivos, Drive, el correo... quedan en la app.
//!
//! - Biblioteca: «Importar» abre el selector del sistema; tocar un plano lo
//!   abre; «Quitar» (dos toques) lo borra de la biblioteca.
//! - Un dedo: desplazar (y soltar rápido sigue deslizando).
//! - Dos dedos: pellizcar para el zoom.
//! - Doble toque: acercar ahí; otro doble toque: volver al ancho de página.
//! - «‹ Biblioteca» o la tecla Atrás: volver a la lista (guarda lo pintado).
//! - Lápiz (S Pen): escribe con el bolígrafo, subraya con el subrayador o
//!   borra trazos; la mano nunca pinta: solo desplaza y hace zoom (y mientras
//!   el lápiz está cerca de la pantalla, la palma apoyada no hace nada).
//!
//! En el escritorio se puede probar con `cargo run -p movil --example escritorio`
//! (el ratón hace de dedo y la rueda de pellizco).

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use softbuffer::{Context, Surface};
use visor_core::gestos::{Fling, Gesture, Gestures};
use visor_core::motor::render::geom::Pt;
use visor_core::ui::{draw_stroke, Canvas, Text};
use visor_core::Viewer;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, StartCause, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

#[cfg(target_os = "android")]
mod android;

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
}

/// Escritorio (pruebas): sin importar.
pub struct Desktop;
impl Platform for Desktop {}

const BAR: u32 = 0x232428;
const BG: u32 = 0x3B3E43;
const LIST_BG: u32 = 0x2B2D31;
const ROW_HOVER: u32 = 0x34373C;
const TEXT: u32 = 0xE8E8EA;
const DIM: u32 = 0x9A9DA3;
const BUTTON: u32 = 0x34373C;
const ACCENT: u32 = 0x1764AC;
const ORANGE: u32 = 0xFF9A32;
const DANGER: u32 = 0xC8463C;

/// Botones de la barra.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    Prev,
    Next,
    FitPage,
    FitWidth,
    Back,
    Import,
    Tool(Ink),
    Color(usize),
    Undo,
}

/// Qué hace el lápiz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    Pen,
    Highlighter,
    Eraser,
}

/// Colores del bolígrafo (negro, azul, rojo) y del subrayador (amarillo,
/// verde, rosa).
const PEN_COLORS: [[f32; 3]; 3] = [[0.10, 0.10, 0.12], [0.08, 0.35, 0.85], [0.85, 0.15, 0.15]];
const HL_COLORS: [[f32; 3]; 3] = [[1.0, 0.90, 0.15], [0.50, 0.93, 0.40], [1.0, 0.55, 0.80]];
/// Grosor del trazo en la pantalla al pintarlo (por unidad de escala).
const PEN_PX: f64 = 2.2;
const HL_PX: f64 = 18.0;
/// Identificador del lápiz cuando hace de dedo (en la biblioteca).
const PEN_ID: u64 = u64::MAX - 1;

fn rgb_u32(c: [f32; 3]) -> u32 {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (b(c[0]) << 16) | (b(c[1]) << 8) | b(c[2])
}

/// Un plano de la biblioteca.
#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub modified: SystemTime,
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
    /// Aviso abajo (o en el centro si no hay nada más).
    message: Option<String>,
    buttons: Vec<(Button, [f64; 4])>,
    view: Vec<u32>,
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
    /// Alto de la ventana (para el desplazamiento de la lista).
    height: f64,
    /// Lápiz: herramienta, colores y trazo en curso (en píxeles de la vista).
    ink: Ink,
    pen_color: usize,
    hl_color: usize,
    stroke: Option<(Ink, Vec<(f64, f64)>)>,
    /// Hasta cuándo se ignoran los dedos (el lápiz está o acaba de estar
    /// cerca: la palma apoyada no debe mover nada).
    pen_until: f64,
    /// Fichero del documento abierto (para guardar lo pintado).
    doc_path: Option<PathBuf>,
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
            library: None,
            entries: Vec::new(),
            list_scroll: 0.0,
            rows: Vec::new(),
            confirm: None,
            importing: false,
            height: 0.0,
            ink: Ink::Pen,
            pen_color: 0,
            hl_color: 0,
            stroke: None,
            pen_until: f64::MIN,
            doc_path: None,
        }
    }

    pub fn set_scale(&mut self, scale: f64) {
        self.scale = scale;
        self.gestures.set_scale(scale);
    }

    fn now(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    /// Alto de la barra de arriba, en píxeles (con un documento abierto,
    /// más la fila de herramientas del lápiz).
    pub fn bar_height(&self) -> f64 {
        let row = self.row_height_bar();
        if self.viewer.is_some() {
            row + (52.0 * self.scale).round()
        } else {
            row
        }
    }

    fn row_height_bar(&self) -> f64 {
        (56.0 * self.scale).round()
    }

    /// Usa `dir` como biblioteca (se crea si no existe).
    pub fn set_library(&mut self, dir: PathBuf) {
        let _ = std::fs::create_dir_all(&dir);
        self.library = Some(dir);
        self.refresh_library();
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
                        Some(Entry { path, name, size: md.len(), modified: md.modified().unwrap_or(SystemTime::UNIX_EPOCH) })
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
                self.viewer = Some(v);
                self.doc_path = Some(path.to_path_buf());
                self.stroke = None;
                self.message = None;
                self.fitted = false;
                self.zoomed = false;
                self.fling = None;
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

    /// Guarda lo pintado en el documento (solo los de la biblioteca: no se
    /// toca un PDF de fuera). Devuelve un error para enseñar, si lo hay.
    pub fn save(&mut self) -> Option<String> {
        let (Some(v), Some(p)) = (self.viewer.as_mut(), self.doc_path.as_ref()) else { return None };
        if !v.is_dirty() || !self.library.as_ref().is_some_and(|d| p.starts_with(d)) {
            return None;
        }
        v.save_to(p).err().map(|e| format!("No se pudo guardar: {e}"))
    }

    /// Cierra el documento (guardando lo pintado) y vuelve a la biblioteca.
    /// Devuelve si había documento.
    pub fn close(&mut self) -> bool {
        if let Some(e) = self.save() {
            self.message = Some(e);
        }
        self.stroke = None;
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

    /// Pinta la pantalla entera en `buf` (w×h). Devuelve cuándo volver a
    /// pintar (mosaicos pendientes, deslizamiento, pulsación larga).
    pub fn paint(&mut self, buf: &mut [u32], w: usize, h: usize) -> Option<Instant> {
        let bar = (self.bar_height() as usize).min(h);
        let (vw, vh) = (w, h - bar);
        self.height = h as f64;
        buf.fill(BG);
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
            self.paint_stroke(buf, w, h, bar);
        } else if self.library.is_some() {
            self.paint_library(buf, w, h, bar);
        } else {
            self.paint_welcome(buf, w, h);
        }
        self.paint_message(buf, w, h);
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

    /// Grosor en pantalla y color de una herramienta.
    fn stroke_style(&self, tool: Ink) -> (f64, [f32; 3]) {
        match tool {
            Ink::Highlighter => (HL_PX * self.scale, HL_COLORS[self.hl_color]),
            _ => (PEN_PX * self.scale, PEN_COLORS[self.pen_color]),
        }
    }

    /// El trazo que se está pintando (el subrayador, mezclado con la página
    /// como quedará en el PDF).
    fn paint_stroke(&self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        let Some((tool, pts)) = &self.stroke else { return };
        if *tool == Ink::Eraser || pts.is_empty() {
            return;
        }
        let (width, rgb) = self.stroke_style(*tool);
        let color = rgb_u32(rgb);
        let sp: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| (x as f32, (y + bar as f64) as f32)).collect();
        if *tool == Ink::Pen {
            let mut cv = Canvas { px: buf, w, h };
            draw_stroke(&mut cv, &sp, width as f32, color);
            return;
        }
        // Subrayador: se pinta aparte sobre blanco y se multiplica.
        let m = width / 2.0 + 2.0;
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for &(x, y) in &sp {
            x0 = x0.min(x as f64);
            y0 = y0.min(y as f64);
            x1 = x1.max(x as f64);
            y1 = y1.max(y as f64);
        }
        let bx0 = (x0 - m).floor().max(0.0) as usize;
        let by0 = (y0 - m).floor().max(bar as f64) as usize;
        let bx1 = ((x1 + m).ceil() as usize).min(w);
        let by1 = ((y1 + m).ceil() as usize).min(h);
        if bx1 <= bx0 || by1 <= by0 {
            return;
        }
        let (bw, bh) = (bx1 - bx0, by1 - by0);
        let mut tmp = vec![0xFFFFFFu32; bw * bh];
        let local: Vec<(f32, f32)> = sp.iter().map(|&(x, y)| (x - bx0 as f32, y - by0 as f32)).collect();
        draw_stroke(&mut Canvas { px: &mut tmp, w: bw, h: bh }, &local, width as f32, color);
        let mul = |a: u32, b: u32, sh: u32| (((a >> sh) & 0xFF) * ((b >> sh) & 0xFF) / 255) << sh;
        for row in 0..bh {
            for col in 0..bw {
                let t = tmp[row * bw + col];
                if t != 0xFFFFFF {
                    let o = (by0 + row) * w + bx0 + col;
                    let d = buf[o];
                    buf[o] = mul(d, t, 16) | mul(d, t, 8) | mul(d, t, 0);
                }
            }
        }
    }

    fn paint_welcome(&mut self, buf: &mut [u32], w: usize, h: usize) {
        let s = self.scale as f32;
        let mut cv = Canvas { px: buf, w, h };
        let cx = w as f32 / 2.0;
        let mut y = h as f32 * 0.4;
        if let Some(b) = self.bold.as_mut() {
            let tw = b.width("Cota PDF", 28.0 * s);
            b.draw(&mut cv, cx - tw / 2.0, y, "Cota PDF", 28.0 * s, TEXT);
        }
        y += 44.0 * s;
        if let Some(t) = self.text.as_mut() {
            let l = "Abre un plano con «Abrir con» → Cota PDF";
            let lw = t.width(l, 16.0 * s);
            t.draw(&mut cv, cx - lw / 2.0, y, l, 16.0 * s, DIM);
        }
    }

    /// Alto de una fila de la biblioteca.
    fn row_height(&self) -> f64 {
        (76.0 * self.scale).round()
    }

    fn list_max_scroll(&self) -> f64 {
        let content = self.entries.len() as f64 * self.row_height() + 16.0 * self.scale;
        (content - (self.height - self.bar_height())).max(0.0)
    }

    fn paint_library(&mut self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        let s = self.scale as f32;
        let mut cv = Canvas { px: buf, w, h };
        cv.fill(0, bar as i32, w as i32, h as i32, LIST_BG);
        self.rows.clear();
        let rh = self.row_height() as f32;
        let (Some(t), Some(b)) = (self.text.as_mut(), self.bold.as_mut()) else { return };
        if self.entries.is_empty() {
            let cx = w as f32 / 2.0;
            let y = h as f32 * 0.42;
            let title = "Tu biblioteca está vacía";
            let tw = b.width(title, 22.0 * s);
            b.draw(&mut cv, cx - tw / 2.0, y, title, 22.0 * s, TEXT);
            for (k, l) in [
                "Pulsa «Importar» para traer planos desde Archivos, Drive o Descargas.",
                "También puedes abrir un PDF desde otra app con «Abrir con» o «Compartir».",
            ]
            .iter()
            .enumerate()
            {
                let l = t.fit(l, 15.0 * s, w as f32 - 40.0 * s);
                let lw = t.width(&l, 15.0 * s);
                t.draw(&mut cv, cx - lw / 2.0, y + (36.0 + 26.0 * k as f32) * s, &l, 15.0 * s, DIM);
            }
            return;
        }
        let pad = 16.0 * s;
        let top = bar as f32 + 8.0 * s - self.list_scroll as f32;
        let today = days(SystemTime::now());
        for (i, e) in self.entries.iter().enumerate() {
            let y0 = top + i as f32 * rh;
            if y0 + rh < bar as f32 || y0 > h as f32 {
                continue;
            }
            // Separador.
            cv.fill(pad as i32, (y0 + rh - 1.0) as i32, w as i32 - pad as i32, (y0 + rh) as i32, 0x3A3C42);
            // Icono: hoja con la esquina doblada y la cota.
            let (ix, iy, iw, ih) = (pad, y0 + 14.0 * s, 36.0 * s, rh - 28.0 * s);
            cv.fill(ix as i32, iy as i32, (ix + iw) as i32, (iy + ih) as i32, 0xF4F5F7);
            let f = 10.0 * s;
            cv.poly(&[(ix + iw - f, iy), (ix + iw, iy), (ix + iw, iy + f)], LIST_BG);
            cv.poly(&[(ix + iw - f, iy), (ix + iw - f, iy + f), (ix + iw, iy + f)], 0xC9CDD3);
            let ly = iy + ih * 0.68;
            cv.fill((ix + 6.0 * s) as i32, ly as i32, (ix + iw - 6.0 * s) as i32, (ly + 2.5 * s) as i32, ORANGE);
            // «Quitar» a la derecha.
            let confirming = self.confirm == Some(i);
            let label = if confirming { "¿Quitar?" } else { "Quitar" };
            let size = 14.0 * s;
            let qw = t.width(label, size) + 28.0 * s;
            let (qx1, qy0) = (w as f32 - pad, y0 + (rh - 40.0 * s) / 2.0);
            let qx0 = qx1 - qw;
            cv.fill(qx0 as i32, qy0 as i32, qx1 as i32, (qy0 + 40.0 * s) as i32, if confirming { DANGER } else { ROW_HOVER });
            t.draw(&mut cv, qx0 + 14.0 * s, qy0 + 20.0 * s + size * 0.36, label, size, if confirming { 0xFFFFFF } else { DIM });
            // Nombre y datos.
            let tx = ix + iw + 16.0 * s;
            let max = qx0 - tx - 16.0 * s;
            let name = b.fit(&e.name, 17.0 * s, max);
            b.draw(&mut cv, tx, y0 + rh * 0.42, &name, 17.0 * s, TEXT);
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
            t.draw(&mut cv, tx, y0 + rh * 0.72, &info, 13.0 * s, DIM);
            self.rows.push((i, [0.0, y0 as f64, w as f64, (y0 + rh) as f64], [qx0 as f64, qy0 as f64, qx1 as f64, (qy0 + 40.0 * s) as f64]));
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
        let (x0, y1) = ((w as f32 - mw) / 2.0 - 14.0 * s, h as f32 - 24.0 * s);
        let y0 = y1 - size - 20.0 * s;
        cv.fill(x0 as i32, y0 as i32, (x0 + mw + 28.0 * s) as i32, y1 as i32, 0x1F2126);
        t.draw(&mut cv, x0 + 14.0 * s, y1 - 10.0 * s - size * 0.2, &m, size, TEXT);
    }

    fn paint_bar(&mut self, buf: &mut [u32], w: usize, h: usize, bar: usize) {
        let s = self.scale as f32;
        let row = self.row_height_bar() as f32;
        let can_undo = self.viewer.as_ref().is_some_and(|v| v.can_undo());
        let (ink, pen_color, hl_color) = (self.ink, self.pen_color, self.hl_color);
        let mut cv = Canvas { px: buf, w, h };
        cv.fill(0, 0, w as i32, bar as i32, BAR);
        cv.fill(0, bar as i32 - (1.0 * s).max(1.0) as i32, w as i32, bar as i32, 0x161719);
        self.buttons.clear();
        let pad = 12.0 * s;
        let (bh, size) = (40.0 * s, 15.0 * s);
        let y0 = (row - bh) / 2.0;
        let info = self.viewer.as_ref().map(|v| (v.current_page(), v.page_count(), v.title().to_string()));
        let has_library = self.library.is_some();
        let (Some(t), Some(bold)) = (self.text.as_mut(), self.bold.as_mut()) else { return };
        let button = |cv: &mut Canvas, t: &mut Text, x1: f32, label: &str, bg: u32, b: Button, list: &mut Vec<(Button, [f64; 4])>| -> f32 {
            let one = label.chars().count() == 1;
            let bw = if one { 44.0 * s } else { t.width(label, size) + 28.0 * s };
            let x0 = x1 - bw;
            cv.fill(x0 as i32, y0 as i32, x1 as i32, (y0 + bh) as i32, bg);
            let ls = if one { 24.0 * s } else { size };
            let lw = t.width(label, ls);
            t.draw(cv, x0 + (bw - lw) / 2.0, y0 + bh / 2.0 + ls * 0.36, label, ls, TEXT);
            list.push((b, [x0 as f64, y0 as f64, x1 as f64, (y0 + bh) as f64]));
            x0
        };
        let mut x = w as f32 - pad;
        match info {
            Some((page, pages, title)) => {
                // A la derecha: ‹ «3 / 12» › · Página · Ancho.
                x = button(&mut cv, t, x, "Ancho", BUTTON, Button::FitWidth, &mut self.buttons) - 8.0 * s;
                x = button(&mut cv, t, x, "Página", BUTTON, Button::FitPage, &mut self.buttons) - 12.0 * s;
                x = button(&mut cv, t, x, "›", BUTTON, Button::Next, &mut self.buttons) - 8.0 * s;
                let p = format!("{} / {}", page + 1, pages);
                let pw = t.width(&p, size);
                t.draw(&mut cv, x - pw, y0 + bh / 2.0 + size * 0.36, &p, size, TEXT);
                x -= pw + 8.0 * s;
                x = button(&mut cv, t, x, "‹", BUTTON, Button::Prev, &mut self.buttons) - 12.0 * s;
                // A la izquierda: volver a la biblioteca y el nombre.
                let mut lx = pad;
                if has_library {
                    let label = "‹ Biblioteca";
                    let bw = t.width(label, size) + 28.0 * s;
                    lx = button(&mut cv, t, pad + bw, label, BUTTON, Button::Back, &mut self.buttons) + bw + 14.0 * s;
                } else {
                    cv.fill(pad as i32, (y0 + 8.0 * s) as i32, (pad + 4.0 * s) as i32, (y0 + bh - 8.0 * s) as i32, ACCENT);
                    lx += 14.0 * s;
                }
                let max = x - lx - 8.0 * s;
                if max > 40.0 * s {
                    let name = t.fit(&title, size, max);
                    t.draw(&mut cv, lx, y0 + bh / 2.0 + size * 0.36, &name, size, TEXT);
                }
                // Fila del lápiz: herramientas, colores y deshacer.
                cv.fill(0, row as i32, w as i32, (row + 1.0) as i32, 0x2E3035);
                let ty0 = row + (bar as f32 - row - bh) / 2.0;
                let mut tx = pad;
                for (tool, label) in [(Ink::Pen, "Bolígrafo"), (Ink::Highlighter, "Subrayador"), (Ink::Eraser, "Borrador")] {
                    let bw = t.width(label, size) + 28.0 * s;
                    let on = ink == tool;
                    cv.fill(tx as i32, ty0 as i32, (tx + bw) as i32, (ty0 + bh) as i32, if on { ACCENT } else { BUTTON });
                    t.draw(&mut cv, tx + 14.0 * s, ty0 + bh / 2.0 + size * 0.36, label, size, TEXT);
                    self.buttons.push((Button::Tool(tool), [tx as f64, ty0 as f64, (tx + bw) as f64, (ty0 + bh) as f64]));
                    tx += bw + 8.0 * s;
                }
                if ink != Ink::Eraser {
                    tx += 12.0 * s;
                    let (colors, sel) = if ink == Ink::Highlighter { (HL_COLORS, hl_color) } else { (PEN_COLORS, pen_color) };
                    for (k, c) in colors.iter().enumerate() {
                        let d = bh;
                        if k == sel {
                            cv.fill(tx as i32, ty0 as i32, (tx + d) as i32, (ty0 + d) as i32, 0xFFFFFF);
                        }
                        let inset = if k == sel { 4.0 * s } else { 6.0 * s };
                        cv.fill((tx + inset) as i32, (ty0 + inset) as i32, (tx + d - inset) as i32, (ty0 + d - inset) as i32, rgb_u32(*c));
                        self.buttons.push((Button::Color(k), [tx as f64, ty0 as f64, (tx + d) as f64, (ty0 + d) as f64]));
                        tx += d + 6.0 * s;
                    }
                }
                let label = "Deshacer";
                let uw = t.width(label, size) + 28.0 * s;
                let ux0 = w as f32 - pad - uw;
                cv.fill(ux0 as i32, ty0 as i32, (w as f32 - pad) as i32, (ty0 + bh) as i32, BUTTON);
                t.draw(&mut cv, ux0 + 14.0 * s, ty0 + bh / 2.0 + size * 0.36, label, size, if can_undo { TEXT } else { 0x6A6D73 });
                self.buttons.push((Button::Undo, [ux0 as f64, ty0 as f64, (w as f32 - pad) as f64, (ty0 + bh) as f64]));
                let hint = "El lápiz pinta · la mano desplaza";
                let hw = t.width(hint, 13.0 * s);
                if ux0 - tx > hw + 40.0 * s {
                    t.draw(&mut cv, ux0 - hw - 20.0 * s, ty0 + bh / 2.0 + 13.0 * s * 0.36, hint, 13.0 * s, DIM);
                }
            }
            None => {
                if has_library {
                    button(&mut cv, t, x, "Importar", ACCENT, Button::Import, &mut self.buttons);
                }
                cv.fill(pad as i32, (y0 + 8.0 * s) as i32, (pad + 4.0 * s) as i32, (y0 + bh - 8.0 * s) as i32, ACCENT);
                let title = if has_library { "Biblioteca" } else { "Cota PDF" };
                bold.draw(&mut cv, pad + 14.0 * s, y0 + bh / 2.0 + 17.0 * s * 0.36, title, 17.0 * s, TEXT);
            }
        }
    }

    /// Un dedo (o el ratón) se apoya, se mueve o se levanta. Devuelve qué
    /// pidió el usuario y si hay que repintar.
    pub fn touch(&mut self, id: u64, phase: TouchPhase, x: f64, y: f64) -> (Option<Action>, bool) {
        let t = self.now();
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

    /// El lápiz se acerca a la pantalla (sin tocarla): desde ahora la palma
    /// no mueve nada.
    pub fn pen_near(&mut self) {
        self.pen_until = self.now() + 0.6;
        if self.gestures.active() {
            self.gestures.cancel();
        }
    }

    /// El lápiz toca, se mueve o se levanta (`eraser`: la goma o el botón
    /// del lápiz). Con un documento, pinta con la herramienta elegida; en la
    /// biblioteca hace de dedo.
    pub fn pen(&mut self, phase: TouchPhase, x: f64, y: f64, eraser: bool) -> (Option<Action>, bool) {
        let t = self.now();
        self.pen_until = t + 0.6;
        if self.viewer.is_none() {
            return self.touch(PEN_ID, phase, x, y);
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
                    self.erase(x, y - top);
                }
                (None, true)
            }
            TouchPhase::Moved => {
                let (x, y) = (x, y - top);
                let Some((tool, pts)) = self.stroke.as_mut() else { return (None, false) };
                let tool = *tool;
                if pts.last().is_some_and(|&(lx, ly)| (x - lx).hypot(y - ly) < 0.8) {
                    return (None, false);
                }
                pts.push((x, y));
                if tool == Ink::Eraser {
                    self.erase(x, y);
                }
                (None, true)
            }
            TouchPhase::Ended => {
                if let Some((_, pts)) = self.stroke.as_mut() {
                    pts.push((x, y - top));
                }
                self.commit_stroke();
                (None, true)
            }
            TouchPhase::Cancelled => {
                self.stroke = None;
                (None, true)
            }
        }
    }

    /// Borra el trazo de tinta que toca el borrador en (x, y) de la vista.
    fn erase(&mut self, x: f64, y: f64) {
        let r = 10.0 * self.scale;
        let Some(v) = self.viewer.as_mut() else { return };
        if let Some((page, id)) = v.ink_at(x, y, r) {
            if let Err(e) = v.delete_annot(page, id) {
                self.message = Some(format!("No se pudo borrar: {e}"));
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
        // La hoja: la del primer punto que cae en una (se puede empezar fuera).
        let Some(page) = pts.iter().find_map(|&(x, y)| v.page_point(x, y).map(|h| h.0)) else { return };
        let pp: Vec<Pt> = pts.iter().filter_map(|&(x, y)| v.page_point_on(page, x, y)).collect();
        if pp.is_empty() {
            return;
        }
        let width = px / v.zoom();
        if let Err(e) = v.add_pen_stroke(page, &pp, width, rgb, tool == Ink::Highlighter) {
            self.message = Some(format!("No se pudo pintar: {e}"));
        }
    }

    /// Rueda del ratón (escritorio): zoom en el punto, o desplazar la lista.
    pub fn wheel(&mut self, dy: f64, x: f64, y: f64) {
        let bar = self.bar_height();
        match self.viewer.as_mut() {
            Some(v) => v.zoom_at(1.0015f64.powf(dy), x, y - bar),
            None => self.list_scroll = (self.list_scroll - dy).clamp(0.0, self.list_max_scroll()),
        }
    }

    /// La tecla Atrás: cierra el documento. Devuelve si la usó.
    pub fn back(&mut self) -> bool {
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
                    let hit = self.rows.iter().find(|(_, r, _)| y >= r[1] && y < r[3]).copied();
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
            Button::Tool(t) => {
                self.ink = t;
                return None;
            }
            Button::Color(k) => {
                if self.ink == Ink::Highlighter {
                    self.hl_color = k;
                } else {
                    self.pen_color = k;
                }
                return None;
            }
            _ => {}
        }
        let v = self.viewer.as_mut()?;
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
            Button::Undo => {
                if v.can_undo() {
                    if let Err(e) = v.undo() {
                        self.message = Some(format!("No se pudo deshacer: {e}"));
                    }
                }
            }
            Button::Back | Button::Import | Button::Tool(_) | Button::Color(_) => {}
        }
        None
    }

    /// Avanza el deslizamiento y la pulsación larga. Devuelve si hay que repintar.
    pub fn tick(&mut self) -> bool {
        let t = self.now();
        let mut again = false;
        if let Some(f) = self.fling.as_mut() {
            match f.step(t) {
                Some((dx, dy)) => {
                    match self.viewer.as_mut() {
                        Some(v) => v.scroll_by(dx, dy),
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
        if let Some(g) = self.gestures.poll(t) {
            self.gesture(g, t);
            again = true;
        }
        again
    }

    /// La ventana cambió de tamaño.
    pub fn resized(&mut self, w: u32, h: u32) {
        let bar = self.bar_height() as u32;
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

    /// Lo que llega del sistema: documentos importados o abiertos desde
    /// otra app, y si sigue copiando.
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
            self.open(&p);
        }
        // Al volver del selector de archivos o desde otra app.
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
                let back = matches!(event.logical_key, Key::Named(NamedKey::GoBack | NamedKey::BrowserBack | NamedKey::Escape));
                if back && self.screen.back() {
                    self.redraw();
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
                // Mientras se importa, mirar de vez en cuando si ya terminó.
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

/// Arranca la app con su bucle de eventos. `library`: carpeta de la
/// biblioteca; `open`: un PDF para abrir al empezar.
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

/// Punto de entrada en Android. Allí no se usa winit: lee los toques de
/// Android directamente, que dicen si son de un dedo o del lápiz.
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

        // Bolígrafo: un trazo.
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

        // Subrayador amarillo (segundo color: verde).
        s.ink = Ink::Highlighter;
        s.hl_color = 1;
        s.pen(TouchPhase::Started, 150.0, top + 500.0, false);
        s.pen(TouchPhase::Moved, 450.0, top + 500.0, false);
        s.pen(TouchPhase::Ended, 450.0, top + 500.0, false);
        let list = s.viewer.as_ref().unwrap().annotations(0);
        let hl = list.iter().find(|a| a.subject == "Subrayador").expect("subrayador");
        assert_eq!(hl.color, Some(HL_COLORS[1]));

        // Borrador: tocar cerca de la línea del subrayador lo borra; tocar
        // dentro de la caja del trazo del bolígrafo, pero lejos de su línea, no.
        s.ink = Ink::Eraser;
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
        let y = s.bar_height() + 8.0 + s.row_height() / 2.0;
        s.touch(1, TouchPhase::Started, 200.0, y);
        let (a, _) = s.touch(1, TouchPhase::Ended, 200.0, y);
        assert_eq!(a, Some(Action::Open(dir.join("Planta baja.pdf"))));
        // «Quitar»: el primer toque pregunta, el segundo quita.
        let x = w as f64 - 40.0;
        s.touch(1, TouchPhase::Started, x, y);
        assert_eq!(s.touch(1, TouchPhase::Ended, x, y).0, None);
        s.paint(&mut buf, w, h);
        s.touch(1, TouchPhase::Started, x, y + 400.0 * 0.0);
        // (el segundo toque, lejos en el tiempo del primero, no es doble toque)
        std::thread::sleep(std::time::Duration::from_millis(350));
        let (a, _) = s.touch(1, TouchPhase::Ended, x, y);
        assert_eq!(a, Some(Action::Remove(dir.join("Planta baja.pdf"))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
