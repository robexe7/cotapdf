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

use std::path::Path;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use motor::Document;

use crate::engine::{Bitmap, Budgets, Engine, Job, TileKey, TILE};
use crate::layout::Layout;

/// Tiempo sin cambios de zoom tras el que se piden mosaicos nítidos.
const SETTLE: Duration = Duration::from_millis(140);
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
    /// Zoom asentado anterior: sus mosaicos sirven de respaldo.
    prev_settled: Option<f64>,
    zoom_changed: Option<Instant>,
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
}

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
        let engine = Engine::new(doc, Budgets::default(), notify);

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
            prev_settled: None,
            zoom_changed: None,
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
        })
    }

    /// true si en el último fotograma todo lo visible estaba nítido.
    pub fn sharp(&self) -> bool {
        self.sharp && self.zoom_changed.is_none()
    }

    /// Capas del documento con su visibilidad actual.
    pub fn layers(&self) -> Vec<motor::Layer> {
        self.engine.shared.doc.layers()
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
            self.old_gen = Some(shared.gen());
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
            self.fit_page();
            self.fitted = true;
        }
        self.clamp();
    }

    /// Ajusta para ver la página actual entera.
    pub fn fit_page(&mut self) {
        if self.layout.is_empty() {
            return;
        }
        let p = self.current_page();
        let (_, top, pw, ph) = self.layout.rect(p);
        let z = (self.w as f64 / (pw + 2.0 * crate::layout::GAP))
            .min(self.h as f64 / (ph + 2.0 * crate::layout::GAP));
        self.set_zoom_now(z);
        self.y = top - crate::layout::GAP;
        self.center_x_on(p);
    }

    /// Ajusta al ancho de la página actual.
    pub fn fit_width(&mut self) {
        let p = self.current_page();
        let (_, top, pw, _) = self.layout.rect(p);
        let z = self.w as f64 / (pw + 2.0 * crate::layout::GAP);
        self.set_zoom_now(z);
        self.y = top - crate::layout::GAP;
        self.center_x_on(p);
    }

    /// Centra horizontalmente la página `p` (útil con páginas de tamaños distintos).
    fn center_x_on(&mut self, p: usize) {
        let (px, _, pw, _) = self.layout.rect(p);
        self.x = px + pw / 2.0 - self.w as f64 / self.zoom / 2.0;
        self.clamp();
    }

    fn set_zoom_now(&mut self, z: f64) {
        let z = z.clamp(MIN_ZOOM, MAX_ZOOM);
        self.zoom = z;
        self.prev_settled = Some(self.settled);
        self.settled = z;
        self.zoom_changed = None;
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
        self.zoom_changed = Some(Instant::now());
        self.clamp();
    }

    pub fn goto_page(&mut self, i: usize) {
        if self.layout.is_empty() {
            return;
        }
        self.touched = true;
        let i = i.min(self.layout.len() - 1);
        self.y = self.layout.rect(i).1 - crate::layout::GAP;
        self.center_x_on(i);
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
        self.layout = Layout::new(sizes);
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
        if w != self.w || h != self.h {
            self.resize(w, h);
        }
        self.poll_sizes();
        let shared = self.engine.shared.clone();
        shared
            .frame
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        // ¿Se ha quedado quieto el zoom?
        let mut wake = None;
        if let Some(t) = self.zoom_changed {
            if t.elapsed() >= SETTLE {
                if (self.settled - self.zoom).abs() > 1e-9 {
                    self.prev_settled = Some(self.settled);
                    self.settled = self.zoom;
                }
                self.zoom_changed = None;
            } else {
                wake = Some(t + SETTLE);
            }
        }

        fb.fill(BACKGROUND);
        let gen = shared.gen();
        let old = self.old_gen;
        let (fw, fh) = (w as usize, h as usize);
        let z = self.zoom;
        let mut want_preview = Vec::new();
        let mut want_tiles: Vec<(f64, Job)> = Vec::new();
        let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);

        if !self.layout.is_empty() {
            let first = self.layout.page_at(self.y);
            let last = self.layout.page_at(self.y + h as f64 / z);
            for i in first..=last {
                let (px, py, pw, ph) = self.layout.rect(i);
                let sx = (px - self.x) * z;
                let sy = (py - self.y) * z;
                let (sw, sh) = (pw * z, ph * z);
                if sy > h as f64 || sy + sh < 0.0 {
                    continue;
                }
                // 1. Hoja con borde.
                fill_rect(
                    fb,
                    fw,
                    fh,
                    sx - 1.0,
                    sy - 1.0,
                    sw + 2.0,
                    sh + 2.0,
                    PAGE_BORDER,
                );
                fill_rect(fb, fw, fh, sx, sy, sw, sh, 0xFFFFFF);

                // 2. Vista previa.
                let pj = Job::Preview(i, gen);
                match shared.tile(&pj) {
                    Some(b) => blit(fb, fw, fh, &b, sx, sy, z / b.zoom),
                    None => {
                        if let Some(b) = old.and_then(|g| shared.tile(&Job::Preview(i, g))) {
                            blit(fb, fw, fh, &b, sx, sy, z / b.zoom);
                        }
                        want_preview.push(pj)
                    }
                }

                // 3 y 4. Mosaicos (zoom anterior como respaldo, luego el actual).
                let mut layers = Vec::with_capacity(2);
                if let Some(p) = self.prev_settled {
                    let s = z / p;
                    if (p - self.settled).abs() > 1e-9 && (0.25..=4.0).contains(&s) {
                        layers.push((p, false));
                    }
                }
                layers.push((self.settled, true));
                for (lz, request) in layers {
                    let s = z / lz;
                    let (tw, th) = (
                        ((pw * lz).ceil() as u32).max(1),
                        ((ph * lz).ceil() as u32).max(1),
                    );
                    let step = TILE as f64 * s;
                    // Solo los mosaicos que se ven.
                    let tx0 = ((-sx / step).floor().max(0.0)) as u32;
                    let ty0 = ((-sy / step).floor().max(0.0)) as u32;
                    let tx1 =
                        (((w as f64 - sx) / step).ceil().max(0.0) as u32).min(tw.div_ceil(TILE));
                    let ty1 =
                        (((h as f64 - sy) / step).ceil().max(0.0) as u32).min(th.div_ceil(TILE));
                    for ty in ty0..ty1 {
                        for tx in tx0..tx1 {
                            let job = Job::Tile(TileKey::new(i, gen, lz, tx, ty));
                            let ox = sx + tx as f64 * step;
                            let oy = sy + ty as f64 * step;
                            match shared.tile(&job) {
                                Some(b) => blit(fb, fw, fh, &b, ox, oy, s),
                                None if request => {
                                    // Mientras llega, lo pintado antes del cambio de capas.
                                    let stale = old.and_then(|g| {
                                        shared.tile(&Job::Tile(TileKey::new(i, g, lz, tx, ty)))
                                    });
                                    if let Some(b) = stale {
                                        blit(fb, fw, fh, &b, ox, oy, s);
                                    }
                                    let d = (ox + step / 2.0 - cx).hypot(oy + step / 2.0 - cy);
                                    want_tiles.push((d, job));
                                }
                                None => {}
                            }
                        }
                    }
                }
            }

            // Cola: vistas previas visibles, mosaicos por cercanía al centro y,
            // con menos prioridad, interpretar las páginas vecinas.
            want_tiles.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
            let visible_done = want_preview.is_empty() && want_tiles.is_empty();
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
                if i < n && !shared.has_tile(&Job::Preview(i, gen)) {
                    jobs.push(Job::Preview(i, gen));
                }
            }
            shared.set_jobs(jobs);
        }
        wake
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rect(fb: &mut [u32], fw: usize, fh: usize, x: f64, y: f64, w: f64, h: f64, c: u32) {
    let x0 = x.floor().max(0.0) as usize;
    let y0 = y.floor().max(0.0) as usize;
    let x1 = ((x + w).ceil().max(0.0) as usize).min(fw);
    let y1 = ((y + h).ceil().max(0.0) as usize).min(fh);
    if x0 >= x1 {
        return;
    }
    for row in y0..y1 {
        fb[row * fw + x0..row * fw + x1].fill(c);
    }
}

/// Vuelca `b` en (ox, oy) escalado por `s` (vecino más cercano; copia directa a escala 1).
fn blit(fb: &mut [u32], fw: usize, fh: usize, b: &Arc<Bitmap>, ox: f64, oy: f64, s: f64) {
    let (bw, bh) = (b.w as usize, b.h as usize);
    let x0 = ox.floor().max(0.0) as usize;
    let y0 = oy.floor().max(0.0) as usize;
    let x1 = ((ox + bw as f64 * s).ceil().max(0.0) as usize).min(fw);
    let y1 = ((oy + bh as f64 * s).ceil().max(0.0) as usize).min(fh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let exact = (s - 1.0).abs() < 1e-9 && ox.fract() == 0.0 && oy.fract() == 0.0;
    if exact {
        let sx0 = (x0 as f64 - ox) as usize;
        let n = (x1 - x0).min(bw - sx0);
        for row in y0..y1 {
            let sy = (row as f64 - oy) as usize;
            if sy >= bh {
                break;
            }
            fb[row * fw + x0..row * fw + x0 + n]
                .copy_from_slice(&b.px[sy * bw + sx0..sy * bw + sx0 + n]);
        }
        return;
    }
    let cols: Vec<usize> = (x0..x1)
        .map(|x| (((x as f64 + 0.5 - ox) / s) as usize).min(bw - 1))
        .collect();
    for row in y0..y1 {
        let sy = (((row as f64 + 0.5 - oy) / s) as usize).min(bh - 1);
        let src = &b.px[sy * bw..sy * bw + bw];
        let dst = &mut fb[row * fw + x0..row * fw + x1];
        for (d, &c) in dst.iter_mut().zip(&cols) {
            *d = src[c];
        }
    }
}
