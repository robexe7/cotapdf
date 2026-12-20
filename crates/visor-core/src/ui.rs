//! Interfaz dibujada por nosotros (sin biblioteca de interfaz): texto con
//! nuestro propio motor de fuentes y el panel de capas. Todo pinta en un
//! búfer de píxeles 0RGB, así sirve igual en escritorio, tablets y e-ink.

use std::collections::HashMap;
use std::sync::Arc;

use motor::render::geom::{flatten, Matrix, Polylines, Pt};
use motor::render::raster::Rasterizer;
use motor::render::truetype::TrueType;
use motor::{Layer, ObjRef};

/// Una fila del panel: todas las capas del documento con el mismo nombre.
/// (Los planos de AutoCAD repiten cada capa en cada hoja: en uno de 24
/// hojas hay 219 capas pero solo 45 nombres distintos.)
#[derive(Clone, Debug)]
pub struct LayerRow {
    pub name: String,
    pub ids: Vec<ObjRef>,
    /// Alguna de sus capas está visible.
    pub visible: bool,
    /// Unas visibles y otras no.
    pub mixed: bool,
}

/// Agrupa las capas por nombre, en el orden en que aparecen.
pub fn group_layers(layers: &[Layer]) -> Vec<LayerRow> {
    let mut rows: Vec<LayerRow> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    let mut on: Vec<(usize, usize)> = Vec::new();
    for l in layers {
        let i = *index.entry(l.name.as_str()).or_insert_with(|| {
            rows.push(LayerRow {
                name: l.name.clone(),
                ids: Vec::new(),
                visible: false,
                mixed: false,
            });
            on.push((0, 0));
            rows.len() - 1
        });
        rows[i].ids.push(l.id);
        on[i].0 += l.visible as usize;
        on[i].1 += 1;
    }
    for (r, (v, n)) in rows.iter_mut().zip(on) {
        r.visible = v > 0;
        r.mixed = v > 0 && v < n;
    }
    rows
}

/// Búfer de pantalla 0RGB.
pub struct Canvas<'a> {
    pub px: &'a mut [u32],
    pub w: usize,
    pub h: usize,
}

impl Canvas<'_> {
    pub fn fill(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: u32) {
        let x0 = x0.clamp(0, self.w as i32) as usize;
        let x1 = x1.clamp(0, self.w as i32) as usize;
        let y0 = y0.clamp(0, self.h as i32) as usize;
        let y1 = y1.clamp(0, self.h as i32) as usize;
        if x0 >= x1 {
            return;
        }
        for y in y0..y1 {
            self.px[y * self.w + x0..y * self.w + x1].fill(c);
        }
    }

    /// Tints a rectangle using Multiply blending so underlying page text remains sharp.
    pub fn multiply_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: u32) {
        let x0 = x0.clamp(0, self.w as i32) as usize;
        let x1 = x1.clamp(0, self.w as i32) as usize;
        let y0 = y0.clamp(0, self.h as i32) as usize;
        let y1 = y1.clamp(0, self.h as i32) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let cr = (c >> 16) & 0xFF;
        let cg = (c >> 8) & 0xFF;
        let cb = c & 0xFF;
        for y in y0..y1 {
            let row = &mut self.px[y * self.w + x0..y * self.w + x1];
            for d in row.iter_mut() {
                let dv = *d;
                let r = (((dv >> 16) & 0xFF) * cr + 127) / 255;
                let g = (((dv >> 8) & 0xFF) * cg + 127) / 255;
                let b = ((dv & 0xFF) * cb + 127) / 255;
                *d = (r << 16) | (g << 8) | b;
            }
        }
    }

    /// Mezcla una cobertura 0..255 con un color.
    #[inline]
    fn blend(&mut self, x: i32, y: i32, cov: u8, c: u32) {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h || cov == 0 {
            return;
        }
        let d = &mut self.px[y as usize * self.w + x as usize];
        if cov == 255 {
            *d = c;
            return;
        }
        let a = cov as u32;
        let ia = 255 - a;
        let dv = *d;
        let r = (((((c >> 16) & 0xFF) * a + ((dv >> 16) & 0xFF) * ia) + 128) * 257) >> 16;
        let g = (((((c >> 8) & 0xFF) * a + ((dv >> 8) & 0xFF) * ia) + 128) * 257) >> 16;
        let b = ((((c & 0xFF) * a + (dv & 0xFF) * ia) + 128) * 257) >> 16;
        *d = (r << 16) | (g << 8) | b;
    }

    /// Rellena un polígono con antialiasing (rasteriza solo en su caja envolvente).
    pub fn poly(&mut self, pts: &[(f32, f32)], c: u32) {
        if pts.len() < 3 {
            return;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        for &(x, y) in pts {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        let bx0 = (x0.floor() as i32).clamp(0, self.w as i32);
        let by0 = (y0.floor() as i32).clamp(0, self.h as i32);
        let bx1 = (x1.ceil() as i32).clamp(0, self.w as i32);
        let by1 = (y1.ceil() as i32).clamp(0, self.h as i32);
        if bx1 <= bx0 || by1 <= by0 {
            return;
        }
        let mut ras = Rasterizer::new((bx1 - bx0) as u32, (by1 - by0) as u32);
        let ox = bx0 as f32;
        let oy = by0 as f32;
        let p: Vec<Pt> = pts.iter().map(|&(x, y)| Pt::new(x - ox, y - oy)).collect();
        ras.add_polygon(&p);
        ras.render(false, |y, x, cov| {
            let py = by0 + y as i32;
            let px0 = bx0 + x as i32;
            for (i, &v) in cov.iter().enumerate() {
                self.blend(px0 + i as i32, py, v, c);
            }
        });
    }

    /// Rectángulo redondeado con antialiasing SDF (rápido y nítido en 1× y Retina).
    pub fn rrect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, c: u32) {
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let r = r.max(0.0).min((x1 - x0) * 0.5).min((y1 - y0) * 0.5);
        if r < 0.5 {
            self.fill(x0.round() as i32, y0.round() as i32, x1.round() as i32, y1.round() as i32, c);
            return;
        }
        let ix0 = (x0.floor() as i32).clamp(0, self.w as i32);
        let iy0 = (y0.floor() as i32).clamp(0, self.h as i32);
        let ix1 = (x1.ceil() as i32).clamp(0, self.w as i32);
        let iy1 = (y1.ceil() as i32).clamp(0, self.h as i32);
        let cx = (x0 + x1) * 0.5;
        let cy = (y0 + y1) * 0.5;
        let hx = (x1 - x0) * 0.5 - r;
        let hy = (y1 - y0) * 0.5 - r;
        let inner_y0 = (y0 + r).ceil() as i32;
        let inner_y1 = (y1 - r).floor() as i32;
        let solid_x0 = (x0 + 1.0).ceil() as i32;
        let solid_x1 = (x1 - 1.0).floor() as i32;
        for y in iy0..iy1 {
            let py = y as f32 + 0.5;
            if y >= inner_y0 && y < inner_y1 && solid_x0 < solid_x1 {
                let row = y as usize * self.w;
                let sx0 = solid_x0.clamp(ix0, ix1) as usize;
                let sx1 = solid_x1.clamp(ix0, ix1) as usize;
                self.px[row + sx0..row + sx1].fill(c);
                for x in ix0..sx0 as i32 {
                    let dx = ((x as f32 + 0.5) - cx).abs() - hx;
                    let dy = (py - cy).abs() - hy;
                    let d = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
                    let cov = ((0.5 - d).clamp(0.0, 1.0) * 255.0).round() as u8;
                    self.blend(x, y, cov, c);
                }
                for x in sx1 as i32..ix1 {
                    let dx = ((x as f32 + 0.5) - cx).abs() - hx;
                    let dy = (py - cy).abs() - hy;
                    let d = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
                    let cov = ((0.5 - d).clamp(0.0, 1.0) * 255.0).round() as u8;
                    self.blend(x, y, cov, c);
                }
                continue;
            }
            let dy = (py - cy).abs() - hy;
            let dy_pos = dy.max(0.0);
            for x in ix0..ix1 {
                let dx = ((x as f32 + 0.5) - cx).abs() - hx;
                let d = dx.max(0.0).hypot(dy_pos) + dx.max(dy).min(0.0) - r;
                if d <= -0.5 {
                    self.px[y as usize * self.w + x as usize] = c;
                } else if d < 0.5 {
                    let cov = ((0.5 - d) * 255.0).round() as u8;
                    self.blend(x, y, cov, c);
                }
            }
        }
    }

    /// Rectángulo redondeado con relleno y borde fino de 1 px (en dos capas limpias).
    pub fn rrect_framed(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, fill: u32, border: u32) {
        self.rrect(x0, y0, x1, y1, r, border);
        self.rrect(x0 + 1.0, y0 + 1.0, x1 - 1.0, y1 - 1.0, (r - 1.0).max(0.0), fill);
    }

    /// Antialiased hollow rounded rectangle outline of thickness `t`.
    pub fn rrect_stroke(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, t: f32, c: u32) {
        if x1 <= x0 || y1 <= y0 || t <= 0.0 {
            return;
        }
        let r = r.max(0.0).min((x1 - x0) * 0.5).min((y1 - y0) * 0.5);
        let half_t = t * 0.5;
        let ix0 = ((x0 - half_t - 1.0).floor() as i32).clamp(0, self.w as i32);
        let iy0 = ((y0 - half_t - 1.0).floor() as i32).clamp(0, self.h as i32);
        let ix1 = ((x1 + half_t + 1.0).ceil() as i32).clamp(0, self.w as i32);
        let iy1 = ((y1 + half_t + 1.0).ceil() as i32).clamp(0, self.h as i32);
        let cx = (x0 + x1) * 0.5;
        let cy = (y0 + y1) * 0.5;
        let hx = (x1 - x0) * 0.5 - r;
        let hy = (y1 - y0) * 0.5 - r;
        for y in iy0..iy1 {
            let dy = (y as f32 + 0.5 - cy).abs() - hy;
            let dy_pos = dy.max(0.0);
            for x in ix0..ix1 {
                let dx = (x as f32 + 0.5 - cx).abs() - hx;
                let sd = dx.max(0.0).hypot(dy_pos) + dx.max(dy).min(0.0) - r;
                let d = sd.abs() - half_t;
                if d < 0.5 {
                    let cov = ((0.5 - d).clamp(0.0, 1.0) * 255.0).round() as u8;
                    self.blend(x, y, cov, c);
                }
            }
        }
    }

    /// Rounded rectangle whose top two corners are rounded and bottom edge is flat
    /// (for modern browser-style tabs that merge cleanly into the toolbar below).
    pub fn rrect_top(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, c: u32) {
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let r = r.max(0.0).min((x1 - x0) * 0.5).min(y1 - y0);
        let ix0 = (x0.floor() as i32).clamp(0, self.w as i32);
        let iy0 = (y0.floor() as i32).clamp(0, self.h as i32);
        let ix1 = (x1.ceil() as i32).clamp(0, self.w as i32);
        let iy1 = (y1.ceil() as i32).clamp(0, self.h as i32);
        let split = (y0 + r).ceil() as i32;
        if split < iy1 {
            self.fill(ix0, split.max(iy0), ix1, iy1, c);
        }
        let cx = (x0 + x1) * 0.5;
        let hx = (x1 - x0) * 0.5 - r;
        let top_cy = y0 + r;
        for y in iy0..split.min(iy1) {
            let py = y as f32 + 0.5;
            let dy = (top_cy - py).max(0.0);
            for x in ix0..ix1 {
                let dx = ((x as f32 + 0.5) - cx).abs() - hx;
                let d = dx.max(0.0).hypot(dy) + dx.max(-dy).min(0.0) - r;
                if d <= -0.5 {
                    self.px[y as usize * self.w + x as usize] = c;
                } else if d < 0.5 {
                    let cov = ((0.5 - d) * 255.0).round() as u8;
                    self.blend(x, y, cov, c);
                }
            }
        }
    }

    /// Círculo relleno con antialiasing.
    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, c: u32) {
        if r <= 0.0 {
            return;
        }
        let ix0 = ((cx - r - 1.0).floor() as i32).clamp(0, self.w as i32);
        let iy0 = ((cy - r - 1.0).floor() as i32).clamp(0, self.h as i32);
        let ix1 = ((cx + r + 1.0).ceil() as i32).clamp(0, self.w as i32);
        let iy1 = ((cy + r + 1.0).ceil() as i32).clamp(0, self.h as i32);
        for y in iy0..iy1 {
            let dy = y as f32 + 0.5 - cy;
            for x in ix0..ix1 {
                let dx = x as f32 + 0.5 - cx;
                let d = dx.hypot(dy) - r;
                if d <= -0.5 {
                    self.px[y as usize * self.w + x as usize] = c;
                } else if d < 0.5 {
                    let cov = ((0.5 - d) * 255.0).round() as u8;
                    self.blend(x, y, cov, c);
                }
            }
        }
    }
}

struct Glyph {
    left: i32,
    top: i32,
    w: usize,
    h: usize,
    cov: Vec<u8>,
}

/// Texto de la interfaz con una fuente del sistema y caché de glifos.
pub struct Text {
    font: Arc<TrueType>,
    glyphs: HashMap<(u16, u32), Arc<Glyph>>,
}

impl Text {
    pub fn new(bold: bool) -> Option<Text> {
        Some(Text {
            font: motor::render::font::ui_font(bold)?,
            glyphs: HashMap::new(),
        })
    }

    fn gid(&self, ch: char) -> u16 {
        self.font.unicode_gid(ch as u32).unwrap_or(0)
    }

    fn advance(&self, gid: u16, size: f32) -> f32 {
        self.font.advance(gid) as f32 / self.font.units_per_em.max(1) as f32 * size
    }

    pub fn width(&self, s: &str, size: f32) -> f32 {
        s.chars().map(|c| self.advance(self.gid(c), size)).sum()
    }

    /// Recorta `s` con "…" para que quepa en `max` píxeles.
    pub fn fit(&self, s: &str, size: f32, max: f32) -> String {
        if self.width(s, size) <= max {
            return s.to_string();
        }
        let ell = self.width("…", size);
        let mut out = String::new();
        let mut w = 0.0;
        for c in s.chars() {
            let a = self.advance(self.gid(c), size);
            if w + a + ell > max {
                break;
            }
            w += a;
            out.push(c);
        }
        out.push('…');
        out
    }

    fn glyph(&mut self, gid: u16, size: f32) -> Arc<Glyph> {
        let key = (gid, (size * 4.0) as u32);
        if let Some(g) = self.glyphs.get(&key) {
            return g.clone();
        }
        let path = self.font.outline(gid);
        let b = path.bbox();
        let g = if b.is_empty() {
            Glyph {
                left: 0,
                top: 0,
                w: 0,
                h: 0,
                cov: Vec::new(),
            }
        } else {
            let left = (b.x0 * size).floor() as i32 - 1;
            let top = (-b.y1 * size).floor() as i32 - 1;
            let w = ((b.x1 * size).ceil() as i32 - left + 2).max(1) as usize;
            let h = ((-b.y0 * size).ceil() as i32 - top + 2).max(1) as usize;
            let m = Matrix::new(
                size as f64,
                0.0,
                0.0,
                -size as f64,
                -left as f64,
                -top as f64,
            );
            let mut lines = Polylines::default();
            flatten(path.segs.iter().copied(), &m, &mut lines);
            let mut ras = Rasterizer::new(w as u32, h as u32);
            for (pts, _) in lines.iter() {
                if pts.len() > 1 {
                    ras.add_polygon(pts);
                }
            }
            let mut cov = vec![0u8; w * h];
            ras.render(false, |y, x, c| {
                let o = y as usize * w + x as usize;
                cov[o..o + c.len()].copy_from_slice(c);
            });
            Glyph {
                left,
                top,
                w,
                h,
                cov,
            }
        };
        let g = Arc::new(g);
        self.glyphs.insert(key, g.clone());
        g
    }

    /// Dibuja `s` con la línea base en `y`. Devuelve la x final.
    pub fn draw(&mut self, cv: &mut Canvas, x: f32, y: f32, s: &str, size: f32, c: u32) -> f32 {
        let mut pen = x;
        for ch in s.chars() {
            let gid = self.gid(ch);
            let g = self.glyph(gid, size);
            let (ox, oy) = (pen.round() as i32 + g.left, y.round() as i32 + g.top);
            for gy in 0..g.h {
                for gx in 0..g.w {
                    let v = g.cov[gy * g.w + gx];
                    if v > 0 {
                        cv.blend(ox + gx as i32, oy + gy as i32, v, c);
                    }
                }
            }
            pen += self.advance(gid, size);
        }
        pen
    }
}

// ----------------------------------------------------------------------
// Panel de capas
// ----------------------------------------------------------------------

const BG: u32 = 0x1F222A;
const EDGE: u32 = 0x2E3340;
const BORDER: u32 = 0x363C4B;
const HOVER: u32 = 0x2B303C;
const TEXT: u32 = 0xEDF0F5;
const DIM: u32 = 0x8F96A6;
const ACCENT: u32 = 0x4C8BF5;
const BUTTON: u32 = 0x282C36;
const SURFACE_DARK: u32 = 0x15181F;

/// Qué hacer tras un clic en el panel.
pub enum PanelAction {
    /// Encender o apagar todas las capas de una fila.
    Toggle(Vec<ObjRef>, bool),
    All(bool),
}

pub struct LayerPanel {
    pub open: bool,
    /// Aviso en la cabecera (p. ej. "Esta hoja no usa capas").
    pub note: Option<String>,
    /// Desplazamiento de la lista, en píxeles.
    scroll: f32,
    text: Option<Text>,
    bold: Option<Text>,
}

impl Default for LayerPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl LayerPanel {
    pub fn new() -> LayerPanel {
        LayerPanel {
            open: false,
            note: None,
            scroll: 0.0,
            text: Text::new(false),
            bold: Text::new(true),
        }
    }

    /// Ancho del panel en píxeles de pantalla.
    pub fn width(&self, scale: f32) -> u32 {
        if self.open {
            (300.0 * scale) as u32
        } else {
            0
        }
    }

    fn metrics(scale: f32) -> (f32, f32, f32) {
        // (alto de la cabecera, alto de fila, tamaño de letra)
        (78.0 * scale, 26.0 * scale, 13.5 * scale)
    }

    pub fn reset_scroll(&mut self) {
        self.scroll = 0.0;
    }

    pub fn wheel(&mut self, dy: f32, layers: usize, h: u32, scale: f32) {
        let (head, row, _) = Self::metrics(scale);
        let content = layers as f32 * row;
        let view = h as f32 - head;
        self.scroll = (self.scroll - dy).clamp(0.0, (content - view).max(0.0));
    }

    /// Clic en (x, y) relativo a la esquina del panel.
    pub fn click(&self, x: f32, y: f32, layers: &[LayerRow], w: f32, scale: f32) -> Option<PanelAction> {
        let (head, row, _) = Self::metrics(scale);
        if y < head {
            let (by0, by1) = (44.0 * scale, 66.0 * scale);
            if (by0..by1).contains(&y) {
                let half = w / 2.0;
                return Some(PanelAction::All(x < half));
            }
            return None;
        }
        let i = ((y - head + self.scroll) / row) as usize;
        let l = layers.get(i)?;
        // Una fila a medias se enciende entera.
        Some(PanelAction::Toggle(l.ids.clone(), !l.visible || l.mixed))
    }

    /// Dibuja el panel ocupando las columnas [x0, x0 + ancho) de `cv`.
    /// `mouse` es la posición del ratón relativa al panel, si está encima.
    pub fn draw(&mut self, cv: &mut Canvas, x0: i32, layers: &[LayerRow], mouse: Option<(f32, f32)>, scale: f32) {
        let pw = self.width(scale) as i32;
        let h = cv.h as i32;
        let (head, row, size) = Self::metrics(scale);
        cv.fill(x0, 0, x0 + pw, h, BG);
        cv.fill(x0, 0, x0 + (1.0 * scale).max(1.0) as i32, h, EDGE);
        let pad = 14.0 * scale;
        let fx = x0 as f32;

        // Lista (debajo de la cabecera).
        let shown = layers.iter().filter(|l| l.visible).count();
        let first = (self.scroll / row) as usize;
        let rows_visible = ((h as f32 - head) / row) as usize + 2;
        let hover_row = mouse
            .filter(|&(_, my)| my >= head)
            .map(|(_, my)| ((my - head + self.scroll) / row) as usize);
        if let Some(t) = self.text.as_mut() {
            for (i, l) in layers.iter().enumerate().skip(first).take(rows_visible) {
                let ry = head + i as f32 * row - self.scroll;
                if ry + row <= head {
                    continue;
                }
                if hover_row == Some(i) {
                    cv.fill(x0 + 1, ry as i32, x0 + pw, (ry + row) as i32, HOVER);
                }
                // Casilla.
                let bs = 14.0 * scale;
                let bx = fx + pad;
                let by = ry + (row - bs) / 2.0;
                if l.mixed {
                    // A medias: casilla con un guion.
                    cv.rrect(bx, by, bx + bs, by + bs, 3.5 * scale, ACCENT);
                    let s = bs / 14.0;
                    cv.fill(
                        (bx + 3.5 * s) as i32,
                        (by + 6.0 * s) as i32,
                        (bx + 10.5 * s) as i32,
                        (by + 8.2 * s) as i32,
                        0xFFFFFF,
                    );
                } else if l.visible {
                    cv.rrect(bx, by, bx + bs, by + bs, 3.5 * scale, ACCENT);
                    let s = bs / 14.0;
                    cv.poly(
                        &[
                            (bx + 3.0 * s, by + 7.0 * s),
                            (bx + 5.8 * s, by + 9.8 * s),
                            (bx + 11.0 * s, by + 3.6 * s),
                            (bx + 12.4 * s, by + 5.0 * s),
                            (bx + 5.8 * s, by + 12.4 * s),
                            (bx + 1.6 * s, by + 8.4 * s),
                        ],
                        0xFFFFFF,
                    );
                } else {
                    cv.rrect_framed(
                        bx,
                        by,
                        bx + bs,
                        by + bs,
                        3.5 * scale,
                        if hover_row == Some(i) { HOVER } else { BG },
                        DIM,
                    );
                }
                let tx = bx + bs + 10.0 * scale;
                let name = t.fit(&l.name, size, fx + pw as f32 - tx - pad);
                let base = ry + row / 2.0 + size * 0.36;
                t.draw(cv, tx, base, &name, size, if l.visible { TEXT } else { DIM });
            }
        }

        // Barra de desplazamiento.
        let content = layers.len() as f32 * row;
        let view = h as f32 - head;
        if content > view {
            let bh = (view * view / content).max(24.0 * scale);
            let by = head + (view - bh) * self.scroll / (content - view);
            let bw = 4.0 * scale;
            cv.rrect(fx + pw as f32 - bw - 3.0 * scale, by, fx + pw as f32 - 3.0 * scale, by + bh, bw * 0.5, 0x555964);
        }

        // Header (above the list).
        cv.fill(x0 + 1, 0, x0 + pw, head as i32, BG);
        cv.fill(x0 + 1, head as i32 - 1, x0 + pw, head as i32, EDGE);
        if let Some(b) = self.bold.as_mut() {
            let layers_title = crate::i18n::pick("Layers", "Capas", "Ebenen", "Calques", "Camadas", "Livelli");
            b.draw(cv, fx + pad, 26.0 * scale, layers_title, 15.0 * scale, TEXT);
        }
        if let Some(t) = self.text.as_mut() {
            let (info, color) = match &self.note {
                Some(n) => (n.clone(), 0xE0A84A),
                None => {
                    let of_vis = match crate::i18n::current() {
                        crate::i18n::Lang::En => format!("{shown} of {} visible", layers.len()),
                        crate::i18n::Lang::Es => format!("{shown} de {} visibles", layers.len()),
                        crate::i18n::Lang::De => format!("{shown} von {} sichtbar", layers.len()),
                        crate::i18n::Lang::Fr => format!("{shown} sur {} visibles", layers.len()),
                        crate::i18n::Lang::Pt => format!("{shown} de {} visíveis", layers.len()),
                        crate::i18n::Lang::It => format!("{shown} di {} visibili", layers.len()),
                    };
                    (of_vis, DIM)
                }
            };
            let iw = t.width(&info, 12.0 * scale);
            t.draw(cv, fx + pw as f32 - pad - iw, 26.0 * scale, &info, 12.0 * scale, color);
            // "Show all" / "Hide all" buttons.
            let (by0, by1) = (44.0 * scale, 66.0 * scale);
            let half = pw as f32 / 2.0;
            let show_all = crate::i18n::pick("Show all", "Mostrar todas", "Alle zeigen", "Tout afficher", "Mostrar todas", "Mostra tutti");
            let hide_all = crate::i18n::pick("Hide all", "Ocultar todas", "Alle ausblenden", "Tout masquer", "Ocultar todas", "Nascondi tutti");
            for (k, label) in [show_all, hide_all].iter().enumerate() {
                let bx0 = fx + if k == 0 { pad } else { half + 4.0 * scale };
                let bx1 = fx + if k == 0 { half - 4.0 * scale } else { pw as f32 - pad };
                let over = mouse.is_some_and(|(mx, my)| {
                    (by0..by1).contains(&my) && (mx < half) == (k == 0)
                });
                cv.rrect_framed(
                    bx0,
                    by0,
                    bx1,
                    by1,
                    6.0 * scale,
                    if over { 0x383C46 } else { BUTTON },
                    BORDER,
                );
                let ls = 12.0 * scale;
                let lw = t.width(label, ls);
                t.draw(
                    cv,
                    (bx0 + bx1 - lw) / 2.0,
                    (by0 + by1) / 2.0 + ls * 0.36,
                    label,
                    ls,
                    TEXT,
                );
            }
        }
    }
}

// ----------------------------------------------------------------------
// Barra de búsqueda
// ----------------------------------------------------------------------

/// Dibuja la barra de búsqueda arriba a la derecha de la zona del documento
/// (`area_w` = ancho de esa zona).
pub fn draw_search_bar(
    cv: &mut Canvas,
    text: &mut Text,
    area_w: i32,
    query: &str,
    status: &str,
    mouse: Option<(f64, f64)>,
    scale: f32,
) -> BarHits {
    draw_input_bar(
        cv,
        text,
        area_w,
        query,
        crate::i18n::pick(
            "Search in document",
            "Buscar en el documento",
            "Im Dokument suchen",
            "Rechercher dans le document",
            "Pesquisar no documento",
            "Cerca nel documento",
        ),
        status,
        true,
        mouse,
        scale,
    )
}

/// Botones de la barra de búsqueda / edición.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarButton {
    Prev,
    Next,
    Close,
}

/// Dónde quedaron la barra y sus botones (para los clics).
#[derive(Clone, Debug)]
pub struct BarHits {
    pub rect: (i32, i32, i32, i32),
    buttons: Vec<(BarButton, (i32, i32, i32, i32))>,
}

impl BarHits {
    pub fn hit(&self, x: f64, y: f64) -> Option<BarButton> {
        let (x, y) = (x as i32, y as i32);
        self.buttons
            .iter()
            .find(|(_, r)| x >= r.0 && x < r.2 && y >= r.1 && y < r.3)
            .map(|(b, _)| *b)
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as i32, y as i32);
        x >= self.rect.0 && x < self.rect.2 && y >= self.rect.1 && y < self.rect.3
    }
}

/// Barra con un campo de texto (búsqueda o edición) arriba a la derecha.
/// Con `nav`, lleva botones de anterior y siguiente; siempre lleva cerrar.
#[allow(clippy::too_many_arguments)]
pub fn draw_input_bar(
    cv: &mut Canvas,
    text: &mut Text,
    area_w: i32,
    query: &str,
    placeholder: &str,
    status: &str,
    nav: bool,
    mouse: Option<(f64, f64)>,
    scale: f32,
) -> BarHits {
    draw_input_bar_at(cv, text, area_w, query, query.len(), None, placeholder, status, nav, mouse, scale)
}

/// Igual, con el cursor en `cursor` (índice en bytes de `query`).
#[allow(clippy::too_many_arguments)]
pub fn draw_input_bar_at(
    cv: &mut Canvas,
    text: &mut Text,
    area_w: i32,
    query: &str,
    cursor: usize,
    selection: Option<(usize, usize)>,
    placeholder: &str,
    status: &str,
    nav: bool,
    mouse: Option<(f64, f64)>,
    scale: f32,
) -> BarHits {
    let bw = (32.0 * scale) as i32;
    let nbut = if nav { 3 } else { 1 };
    let w = (420.0 * scale) as i32 + bw * nbut;
    let h = (40.0 * scale) as i32;
    let m = (12.0 * scale) as i32;
    let x0 = (area_w - w - m).max(0);
    let y0 = m;
    cv.rrect_framed(x0 as f32, y0 as f32, (x0 + w) as f32, (y0 + h) as f32, 7.0 * scale, BG, BORDER);
    let size = 14.0 * scale;
    let base = y0 as f32 + h as f32 / 2.0 + size * 0.36;
    let pad = 12.0 * scale;
    let sw = text.width(status, 12.5 * scale);
    let right = (x0 + w - bw * nbut) as f32;
    let field = right - x0 as f32 - pad * 3.0 - sw;
    // Si no cabe, se ve el final de lo escrito (o lo que rodea al cursor).
    let cursor = cursor.min(query.len());
    let mut from = 0usize;
    while text.width(&query[from..], size) > field - 8.0 * scale && from < cursor {
        from += query[from..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    let mut to = query.len();
    while text.width(&query[from..to], size) > field - 8.0 * scale && to > cursor {
        to = query[..to].char_indices().next_back().map(|(p, _)| p).unwrap_or(0);
    }
    let shown = (!query.is_empty()).then(|| &query[from..to]);
    if let Some((a, b)) = selection {
        let (a, b) = (a.clamp(from, to), b.clamp(from, to));
        if a < b {
            let xa = x0 as f32 + pad + text.width(&query[from..a], size);
            let xb = x0 as f32 + pad + text.width(&query[from..b], size);
            cv.fill(xa as i32, (base - size * 0.9) as i32, xb.ceil() as i32, (base + size * 0.28) as i32, 0xB7D3FF);
        }
    }
    match shown {
        Some(s) => {
            text.draw(cv, x0 as f32 + pad, base, s, size, TEXT);
        }
        None => {
            text.draw(cv, x0 as f32 + pad, base, placeholder, size, DIM);
        }
    }
    // Cursor de escritura.
    let cx = x0 as f32 + pad + if shown.is_some() { text.width(&query[from..cursor], size) + 1.0 } else { 0.0 };
    cv.fill(
        cx as i32,
        (base - size * 0.85) as i32,
        (cx + (1.5 * scale).max(1.0)) as i32,
        (base + size * 0.2) as i32,
        ACCENT,
    );
    text.draw(cv, right - pad - sw, base, status, 12.5 * scale, DIM);

    // Botones: ▲ anterior, ▼ siguiente, ✕ cerrar (dibujados, sin depender de la fuente).
    let kinds: &[BarButton] = if nav {
        &[BarButton::Prev, BarButton::Next, BarButton::Close]
    } else {
        &[BarButton::Close]
    };
    let mut buttons = Vec::new();
    let sep = (1.0 * scale).max(1.0) as i32;
    cv.fill(right as i32 - sep, y0 + h / 5, right as i32, y0 + h - h / 5, EDGE);
    for (i, &k) in kinds.iter().enumerate() {
        let r = (right as i32 + bw * i as i32, y0, right as i32 + bw * (i as i32 + 1), y0 + h);
        let over = mouse.is_some_and(|(mx, my)| {
            let (mx, my) = (mx as i32, my as i32);
            mx >= r.0 && mx < r.2 && my >= r.1 && my < r.3
        });
        if over {
            cv.rrect(
                r.0 as f32 + 2.0 * scale,
                r.1 as f32 + 4.0 * scale,
                r.2 as f32 - 2.0 * scale,
                r.3 as f32 - 4.0 * scale,
                5.0 * scale,
                if k == BarButton::Close { 0x8F3232 } else { 0x3A3E47 },
            );
        }
        let (cx, cy) = ((r.0 + r.2) as f32 / 2.0, (r.1 + r.3) as f32 / 2.0);
        let s = 5.0 * scale;
        let col = if over { 0xFFFFFF } else { TEXT };
        match k {
            BarButton::Prev => cv.poly(&[(cx - s, cy + s * 0.55), (cx + s, cy + s * 0.55), (cx, cy - s * 0.7)], col),
            BarButton::Next => cv.poly(&[(cx - s, cy - s * 0.55), (cx + s, cy - s * 0.55), (cx, cy + s * 0.7)], col),
            BarButton::Close => {
                let t = 0.9 * scale;
                let d = s * 0.95;
                cv.poly(&[(cx - d - t, cy - d + t), (cx - d + t, cy - d - t), (cx + d + t, cy + d - t), (cx + d - t, cy + d + t)], col);
                cv.poly(&[(cx + d - t, cy - d - t), (cx + d + t, cy - d + t), (cx - d + t, cy + d + t), (cx - d - t, cy + d - t)], col);
            }
        }
        buttons.push((k, r));
    }
    BarHits {
        rect: (x0, y0, x0 + w, y0 + h),
        buttons,
    }
}

// ----------------------------------------------------------------------
// Barra flotante sobre la selección y edición en el sitio
// ----------------------------------------------------------------------

/// Curated annotation color entry: UI swatch hex, Multiply-safe highlight RGB,
/// and vivid stroke RGB (used for underline, strikeout, pen, and shapes).
#[derive(Clone, Copy, Debug)]
pub struct SwatchColor {
    pub hex: u32,
    pub highlight: [f32; 3],
    pub stroke: [f32; 3],
}

/// 7-color palette for text markups and drawing annotations.
pub const ANNOT_PALETTE: [SwatchColor; 7] = [
    // Yellow (classic highlighter + amber stroke)
    SwatchColor { hex: 0xFCD34D, highlight: [1.0, 0.87, 0.25], stroke: [0.85, 0.56, 0.04] },
    // Emerald green
    SwatchColor { hex: 0x4ADE80, highlight: [0.55, 0.94, 0.65], stroke: [0.10, 0.62, 0.30] },
    // Sky blue
    SwatchColor { hex: 0x60A5FA, highlight: [0.60, 0.82, 1.0], stroke: [0.15, 0.44, 0.90] },
    // Rose pink
    SwatchColor { hex: 0xF472B6, highlight: [1.0, 0.68, 0.84], stroke: [0.84, 0.19, 0.52] },
    // Warm orange
    SwatchColor { hex: 0xFB923C, highlight: [1.0, 0.74, 0.47], stroke: [0.88, 0.40, 0.06] },
    // Vivid red
    SwatchColor { hex: 0xF87171, highlight: [1.0, 0.62, 0.62], stroke: [0.84, 0.14, 0.14] },
    // Charcoal ink
    SwatchColor { hex: 0x374151, highlight: [0.76, 0.79, 0.84], stroke: [0.12, 0.15, 0.20] },
];

/// 4-color palette for whiteout / cover rectangles.
pub const COVER_PALETTE: [(u32, [f32; 3]); 4] = [
    (0xFFFFFF, [1.0, 1.0, 1.0]),
    (0xFDF6E3, [0.99, 0.96, 0.89]),
    (0xE5E7EB, [0.90, 0.91, 0.92]),
    (0x111827, [0.07, 0.09, 0.15]),
];

/// Active annotation style (arbitrary `0xRRGGBB` color + continuous width) for
/// desktop text markups, freehand pen, geometric shapes, and cover boxes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnnotStyle {
    /// Independent `0xRRGGBB` color for Highlight (default Yellow `#FCD34D`).
    pub highlight_color: u32,
    /// Continuous freehand highlighter stroke width in PDF points (`4.0..=36.0`, default `14.0`).
    pub highlight_width_pt: f64,
    /// When true, the Highlight tool drags rectangular Area Highlights (ideal for scanned PDFs).
    pub highlight_area: bool,
    /// Independent `0xRRGGBB` color for Underline (default Blue `#60A5FA`).
    pub underline_color: u32,
    /// Continuous thickness multiplier (`0.5..=3.0`, default `1.0`) for Underline.
    pub underline_width_scale: f64,
    /// Independent `0xRRGGBB` color for Strikethrough (default Red `#F87171`).
    pub strikeout_color: u32,
    /// Continuous thickness multiplier (`0.5..=3.0`, default `1.0`) for Strikethrough.
    pub strikeout_width_scale: f64,
    /// Active `0xRRGGBB` color for pen & shapes (default Red `#F87171`).
    pub draw_color: u32,
    /// Continuous stroke width in PDF points (`0.5..=12.0`) for pen & shapes.
    pub draw_width_pt: f64,
    /// Active `0xRRGGBB` fill color for cover boxes (default White `#FFFFFF`).
    pub cover_color: u32,
}

impl Default for AnnotStyle {
    fn default() -> Self {
        Self {
            highlight_color: ANNOT_PALETTE[0].hex,
            highlight_width_pt: 14.0,
            highlight_area: false,
            underline_color: ANNOT_PALETTE[3].hex,
            underline_width_scale: 1.0,
            strikeout_color: ANNOT_PALETTE[5].hex,
            strikeout_width_scale: 1.0,
            draw_color: ANNOT_PALETTE[5].hex,
            draw_width_pt: 2.0,
            cover_color: COVER_PALETTE[0].0,
        }
    }
}

/// Quick preset multipliers for text markup width (`S`, `M`, `L`).
pub const MARKUP_WIDTH_PRESETS: [f64; 3] = [0.7, 1.05, 1.75];
/// Quick preset widths in PDF points for drawing & shapes (`S`, `M`, `L`).
pub const DRAW_WIDTH_PRESETS: [f64; 3] = [1.1, 2.0, 3.8];

impl AnnotStyle {
    fn palette_highlight_rgb(hex: u32) -> [f32; 3] {
        if let Some(p) = ANNOT_PALETTE.iter().find(|p| p.hex == hex) {
            return p.highlight;
        }
        u32_to_rgb_f32(hex)
    }

    fn palette_stroke_rgb(hex: u32) -> [f32; 3] {
        if let Some(p) = ANNOT_PALETTE.iter().find(|p| p.hex == hex) {
            return p.stroke;
        }
        u32_to_rgb_f32(hex)
    }

    pub fn highlight_rgb(self) -> [f32; 3] {
        Self::palette_highlight_rgb(self.highlight_color)
    }

    pub fn underline_rgb(self) -> [f32; 3] {
        Self::palette_stroke_rgb(self.underline_color)
    }

    pub fn strikeout_rgb(self) -> [f32; 3] {
        Self::palette_stroke_rgb(self.strikeout_color)
    }

    pub fn draw_stroke_rgb(self) -> [f32; 3] {
        Self::palette_stroke_rgb(self.draw_color)
    }

    pub fn cover_rgb(self) -> (u32, [f32; 3]) {
        if let Some(&p) = COVER_PALETTE.iter().find(|(h, _)| *h == self.cover_color) {
            return p;
        }
        (self.cover_color, u32_to_rgb_f32(self.cover_color))
    }

    pub fn color_for(self, target: StyleTarget) -> u32 {
        match target {
            StyleTarget::Highlight => self.highlight_color,
            StyleTarget::Underline => self.underline_color,
            StyleTarget::StrikeOut => self.strikeout_color,
            StyleTarget::Draw => self.draw_color,
            StyleTarget::Cover => self.cover_color,
        }
    }

    pub fn set_color_for(&mut self, target: StyleTarget, col: u32) {
        match target {
            StyleTarget::Highlight => self.highlight_color = col,
            StyleTarget::Underline => self.underline_color = col,
            StyleTarget::StrikeOut => self.strikeout_color = col,
            StyleTarget::Draw => self.draw_color = col,
            StyleTarget::Cover => self.cover_color = col,
        }
    }

    /// Normalized `[0.0, 1.0]` slider position for `target`'s thickness meter.
    pub fn width_t_for(self, target: StyleTarget) -> f32 {
        match target {
            StyleTarget::Highlight => ((self.highlight_width_pt - 4.0) / 32.0).clamp(0.0, 1.0) as f32,
            StyleTarget::Underline => ((self.underline_width_scale - 0.5) / 2.5).clamp(0.0, 1.0) as f32,
            StyleTarget::StrikeOut => ((self.strikeout_width_scale - 0.5) / 2.5).clamp(0.0, 1.0) as f32,
            StyleTarget::Draw => ((self.draw_width_pt - 0.5) / 11.5).clamp(0.0, 1.0) as f32,
            StyleTarget::Cover => 0.0,
        }
    }

    /// Updates `target`'s thickness from normalized slider position `t in 0.0..=1.0`.
    pub fn set_width_t_for(&mut self, target: StyleTarget, t: f32) {
        let t = t.clamp(0.0, 1.0) as f64;
        match target {
            StyleTarget::Highlight => {
                self.highlight_width_pt = ((4.0 + t * 32.0) * 2.0).round() / 2.0;
            }
            StyleTarget::Underline => {
                self.underline_width_scale = ((0.5 + t * 2.5) * 20.0).round() / 20.0;
            }
            StyleTarget::StrikeOut => {
                self.strikeout_width_scale = ((0.5 + t * 2.5) * 20.0).round() / 20.0;
            }
            StyleTarget::Draw => {
                self.draw_width_pt = ((0.5 + t * 11.5) * 10.0).round() / 10.0;
            }
            StyleTarget::Cover => {}
        }
    }

    /// Increments or decrements `target`'s thickness by one clean step (`delta` > 0 or < 0).
    pub fn step_width(&mut self, target: StyleTarget, delta: f64) {
        let dir = if delta >= 0.0 { 1.0 } else { -1.0 };
        match target {
            StyleTarget::Highlight => {
                self.highlight_width_pt = (self.highlight_width_pt + dir * 2.0).clamp(4.0, 36.0);
            }
            StyleTarget::Underline => {
                self.underline_width_scale = ((self.underline_width_scale + dir * 0.2) * 20.0).round() / 20.0;
                self.underline_width_scale = self.underline_width_scale.clamp(0.5, 3.0);
            }
            StyleTarget::StrikeOut => {
                self.strikeout_width_scale = ((self.strikeout_width_scale + dir * 0.2) * 20.0).round() / 20.0;
                self.strikeout_width_scale = self.strikeout_width_scale.clamp(0.5, 3.0);
            }
            StyleTarget::Draw => {
                self.draw_width_pt = ((self.draw_width_pt + dir * 0.5) * 10.0).round() / 10.0;
                self.draw_width_pt = self.draw_width_pt.clamp(0.5, 12.0);
            }
            StyleTarget::Cover => {}
        }
    }

    /// Formatted value label for `target`'s thickness meter (e.g. `"14 pt"`, `"1.2×"`, `"2.0 pt"`).
    pub fn width_label_for(self, target: StyleTarget) -> String {
        match target {
            StyleTarget::Highlight => format!("{:.0} pt", self.highlight_width_pt),
            StyleTarget::Underline => format!("{:.1}×", self.underline_width_scale),
            StyleTarget::StrikeOut => format!("{:.1}×", self.strikeout_width_scale),
            StyleTarget::Draw => format!("{:.1} pt", self.draw_width_pt),
            StyleTarget::Cover => String::new(),
        }
    }

    pub fn markup_width_preset(self) -> Option<usize> {
        MARKUP_WIDTH_PRESETS
            .iter()
            .position(|&w| (w - self.underline_width_scale).abs() < 0.08)
    }

    pub fn draw_width_preset(self) -> Option<usize> {
        DRAW_WIDTH_PRESETS
            .iter()
            .position(|&w| (w - self.draw_width_pt).abs() < 0.15)
    }
}

/// HSV (`h` in `0..360`, `s` and `v` in `0..=1`) to `0xRRGGBB`.
pub fn hsv_to_u32(h: f32, s: f32, v: f32) -> u32 {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to8 = |f: f32| ((f + m).clamp(0.0, 1.0) * 255.0).round() as u32;
    (to8(r) << 16) | (to8(g) << 8) | to8(b)
}

/// `0xRRGGBB` to HSV (`h` in `0..360`, `s` and `v` in `0..=1`).
pub fn u32_to_hsv(col: u32) -> (f32, f32, f32) {
    let r = ((col >> 16) & 0xFF) as f32 / 255.0;
    let g = ((col >> 8) & 0xFF) as f32 / 255.0;
    let b = (col & 0xFF) as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d < 1e-6 {
        0.0
    } else if (max - r).abs() < 1e-6 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-6 {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max < 1e-6 { 0.0 } else { d / max };
    (h, s, max)
}

pub fn u32_to_rgb_f32(col: u32) -> [f32; 3] {
    [
        ((col >> 16) & 0xFF) as f32 / 255.0,
        ((col >> 8) & 0xFF) as f32 / 255.0,
        (col & 0xFF) as f32 / 255.0,
    ]
}

pub fn format_hex(col: u32) -> String {
    format!("{:06X}", col & 0xFF_FFFF)
}

pub fn parse_hex(s: &str) -> Option<u32> {
    let clean = s.trim().trim_start_matches('#');
    if clean.len() == 6 {
        u32::from_str_radix(clean, 16).ok()
    } else if clean.len() == 3 {
        let mut chars = clean.chars();
        let r = chars.next()?.to_digit(16)?;
        let g = chars.next()?.to_digit(16)?;
        let b = chars.next()?.to_digit(16)?;
        Some(((r * 17) << 16) | ((g * 17) << 8) | (b * 17))
    } else {
        None
    }
}

/// Antialiased rainbow ring icon for opening the custom HSV/HEX color picker.
fn draw_color_wheel_icon(cv: &mut Canvas, cx: f32, cy: f32, r: f32) {
    let outer = r + 1.0;
    let inner = (r * 0.44).max(1.5);
    let x0 = ((cx - outer).floor() as i32).max(0);
    let y0 = ((cy - outer).floor() as i32).max(0);
    let x1 = ((cx + outer).ceil() as i32).min(cv.w as i32);
    let y1 = ((cy + outer).ceil() as i32).min(cv.h as i32);
    for py in y0..y1 {
        let dy = py as f32 + 0.5 - cy;
        for px in x0..x1 {
            let dx = px as f32 + 0.5 - cx;
            let d = dx.hypot(dy);
            let cov_out = (r + 0.5 - d).clamp(0.0, 1.0);
            let cov_in = (d - inner + 0.5).clamp(0.0, 1.0);
            let cov = cov_out.min(cov_in);
            if cov > 0.0 {
                let mut deg = dy.atan2(dx).to_degrees();
                if deg < 0.0 {
                    deg += 360.0;
                }
                let col = hsv_to_u32(deg, 0.92, 0.98);
                cv.blend(px, py, (cov * 255.0 + 0.5) as u8, col);
            }
        }
    }
}

/// Actions in the floating bar shown over text or annotation selections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelAction {
    Copy,
    Edit,
    Search,
    Highlight,
    Underline,
    StrikeOut,
    /// Select markup color index from `ANNOT_PALETTE`.
    SetColor(usize),
    /// Open custom HSV/HEX color + fine width popover.
    OpenCustomColor,
    /// Select markup width preset (`0 = S`, `1 = M`, `2 = L`).
    SetWidth(usize),
    /// Sobre una anotación seleccionada: escribir su comentario.
    Comment,
    /// Sobre una anotación seleccionada: borrarla.
    Delete,
}

/// Localized buttons for the text selection floating action bar.
pub fn text_actions() -> [(SelAction, &'static str); 6] {
    use crate::i18n::pick;
    [
        (SelAction::Copy, pick("Copy", "Copiar", "Kopieren", "Copier", "Copiar", "Copia")),
        (SelAction::Edit, pick("Edit", "Editar", "Bearbeiten", "Modifier", "Editar", "Modifica")),
        (SelAction::Search, pick("Search", "Buscar", "Suchen", "Rechercher", "Pesquisar", "Cerca")),
        (SelAction::Highlight, pick("Highlight", "Resaltar", "Markieren", "Surligner", "Realçar", "Evidenzia")),
        (SelAction::Underline, pick("Underline", "Subrayar", "Unterstreichen", "Souligner", "Sublinhar", "Sottolinea")),
        (SelAction::StrikeOut, pick("Strikeout", "Tachar", "Durchstreichen", "Barrer", "Riscar", "Barrato")),
    ]
}

/// Localized buttons for the annotation selection floating action bar.
pub fn annot_actions() -> [(SelAction, &'static str); 2] {
    use crate::i18n::pick;
    [
        (SelAction::Comment, pick("Comment", "Comentario", "Kommentar", "Commentaire", "Comentário", "Commento")),
        (SelAction::Delete, pick("Delete", "Borrar", "Löschen", "Supprimer", "Excluir", "Elimina")),
    ]
}

/// Localized buttons for FreeText annotations (lets users edit text directly).
pub fn freetext_actions() -> [(SelAction, &'static str); 2] {
    use crate::i18n::pick;
    [
        (SelAction::Edit, pick("Edit", "Editar", "Bearbeiten", "Modifier", "Editar", "Modifica")),
        (SelAction::Delete, pick("Delete", "Borrar", "Löschen", "Supprimer", "Excluir", "Elimina")),
    ]
}

pub type IRect = (i32, i32, i32, i32);

/// Floating action bar positioned on screen, optionally with a second row of
/// color swatches and line-width selectors for text markup customization.
pub struct ActionBar {
    pub rect: IRect,
    buttons: Vec<(SelAction, &'static str, IRect)>,
    style: Option<AnnotStyle>,
    style_items: Vec<(SelAction, IRect)>,
    divider_y: Option<i32>,
}

impl ActionBar {
    /// Places the action bar above the selection (or below if it doesn't fit).
    pub fn layout(text: &Text, sel: (f64, f64, f64, f64), area: (i32, i32), scale: f32) -> ActionBar {
        Self::layout_styled(text, sel, area, AnnotStyle::default(), scale)
    }

    /// Places the text selection action bar with an integrated color + width
    /// customization row underneath the main actions.
    pub fn layout_styled(
        text: &Text,
        sel: (f64, f64, f64, f64),
        area: (i32, i32),
        style: AnnotStyle,
        scale: f32,
    ) -> ActionBar {
        let items = text_actions();
        let size = 13.0 * scale;
        let pad = (11.0 * scale) as i32;
        let row1_h = (34.0 * scale) as i32;
        let row2_h = (30.0 * scale) as i32;
        let h = row1_h + row2_h;
        let widths: Vec<i32> = items
            .iter()
            .map(|(a, l)| {
                let extra = if matches!(a, SelAction::Highlight | SelAction::Underline | SelAction::StrikeOut) {
                    (16.0 * scale) as i32
                } else {
                    0
                };
                text.width(l, size) as i32 + 2 * pad + extra
            })
            .collect();
        let inner = (5.0 * scale) as i32;
        let dot_step = (24.0 * scale) as i32;
        let width_btn_w = (28.0 * scale) as i32;
        let sep_w = (14.0 * scale) as i32;
        // 7 preset swatches + 1 custom HSV/HEX color wheel + divider + 3 width buttons
        let style_w = (ANNOT_PALETTE.len() as i32 + 1) * dot_step + sep_w + 3 * width_btn_w + inner * 2;
        let row1_w: i32 = widths.iter().sum::<i32>() + inner * 2;
        let w = row1_w.max(style_w);
        let gap = (8.0 * scale) as i32;
        let cx = ((sel.0 + sel.2) / 2.0) as i32;
        let x0 = (cx - w / 2).clamp(4, (area.0 - w - 4).max(4));
        let mut y0 = sel.1 as i32 - h - gap;
        if y0 < 4 {
            y0 = (sel.3 as i32 + gap).min(area.1 - h - 4);
        }
        let mut buttons = Vec::new();
        let mut x = x0 + (w - row1_w) / 2 + inner;
        for ((a, l), bw) in items.iter().zip(&widths) {
            buttons.push((*a, *l, (x, y0 + (4.0 * scale) as i32, x + bw, y0 + row1_h - (3.0 * scale) as i32)));
            x += bw;
        }
        let mut style_items = Vec::new();
        let sy0 = y0 + row1_h + (2.0 * scale) as i32;
        let sy1 = y0 + h - (3.0 * scale) as i32;
        let mut sx = x0 + (w - style_w) / 2 + inner;
        for i in 0..ANNOT_PALETTE.len() {
            style_items.push((SelAction::SetColor(i), (sx, sy0, sx + dot_step, sy1)));
            sx += dot_step;
        }
        style_items.push((SelAction::OpenCustomColor, (sx, sy0, sx + dot_step, sy1)));
        sx += dot_step + sep_w;
        for wi in 0..3 {
            style_items.push((SelAction::SetWidth(wi), (sx, sy0, sx + width_btn_w, sy1)));
            sx += width_btn_w;
        }
        ActionBar {
            rect: (x0, y0, x0 + w, y0 + h),
            buttons,
            style: Some(style),
            style_items,
            divider_y: Some(y0 + row1_h),
        }
    }

    /// Single-row floating action bar with custom items (e.g. annotation selection).
    pub fn layout_items(
        text: &Text,
        items: &[(SelAction, &'static str)],
        sel: (f64, f64, f64, f64),
        area: (i32, i32),
        scale: f32,
    ) -> ActionBar {
        let size = 13.0 * scale;
        let pad = (12.0 * scale) as i32;
        let h = (34.0 * scale) as i32;
        let widths: Vec<i32> = items
            .iter()
            .map(|(a, l)| {
                let extra = if swatch(*a, None).is_some() {
                    (16.0 * scale) as i32
                } else {
                    0
                };
                text.width(l, size) as i32 + 2 * pad + extra
            })
            .collect();
        let inner = (4.0 * scale) as i32;
        let w: i32 = widths.iter().sum::<i32>() + inner * 2;
        let gap = (8.0 * scale) as i32;
        let cx = ((sel.0 + sel.2) / 2.0) as i32;
        let x0 = (cx - w / 2).clamp(4, (area.0 - w - 4).max(4));
        let mut y0 = sel.1 as i32 - h - gap;
        if y0 < 4 {
            y0 = (sel.3 as i32 + gap).min(area.1 - h - 4);
        }
        let mut buttons = Vec::new();
        let mut x = x0 + inner;
        for ((a, l), bw) in items.iter().zip(&widths) {
            buttons.push((*a, *l, (x, y0 + inner - 1, x + bw, y0 + h - inner + 1)));
            x += bw;
        }
        ActionBar {
            rect: (x0, y0, x0 + w, y0 + h),
            buttons,
            style: None,
            style_items: Vec::new(),
            divider_y: None,
        }
    }

    pub fn hit(&self, x: f64, y: f64) -> Option<SelAction> {
        let (x, y) = (x as i32, y as i32);
        if let Some((a, _, _)) = self
            .buttons
            .iter()
            .find(|(_, _, r)| x >= r.0 && x < r.2 && y >= r.1 && y < r.3)
        {
            return Some(*a);
        }
        self.style_items
            .iter()
            .find(|(_, r)| x >= r.0 && x < r.2 && y >= r.1 && y < r.3)
            .map(|(a, _)| *a)
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as i32, y as i32);
        x >= self.rect.0 && x < self.rect.2 && y >= self.rect.1 && y < self.rect.3
    }

    pub fn draw(&self, cv: &mut Canvas, text: &mut Text, mouse: Option<(f64, f64)>, scale: f32) {
        let (x0, y0, x1, y1) = self.rect;
        cv.rrect_framed(x0 as f32, y0 as f32, x1 as f32, y1 as f32, 9.0 * scale, BG, BORDER);
        let size = 12.5 * scale;
        let hit = mouse.and_then(|(mx, my)| self.hit(mx, my));
        for (a, label, r) in &self.buttons {
            let over = hit == Some(*a);
            if over {
                cv.rrect(r.0 as f32, r.1 as f32, r.2 as f32, r.3 as f32, 6.0 * scale, HOVER);
            }
            let mut tx = r.0 as f32 + 11.0 * scale;
            if let Some(col) = swatch(*a, self.style) {
                let s = (10.0 * scale) as i32;
                let yy = (r.1 + r.3) / 2 - s / 2;
                let ws = match a {
                    SelAction::Underline => self.style.map(|st| st.underline_width_scale).unwrap_or(1.0),
                    SelAction::StrikeOut => self.style.map(|st| st.strikeout_width_scale).unwrap_or(1.0),
                    _ => 1.0,
                };
                let lt = ((2.2 * ws as f32) * scale).round().clamp(1.0, 5.0 * scale) as i32;
                match a {
                    SelAction::Highlight => cv.rrect(tx, yy as f32, tx + s as f32, (yy + s) as f32, 2.5 * scale, col),
                    SelAction::Underline => cv.fill(tx as i32, yy + s - lt, tx as i32 + s, yy + s, col),
                    _ => cv.fill(tx as i32, yy + s / 2 - lt / 2, tx as i32 + s, yy + s / 2 - lt / 2 + lt, col),
                }
                tx += 16.0 * scale;
            }
            let base = (r.1 + r.3) as f32 / 2.0 + size * 0.36;
            text.draw(cv, tx, base, label, size, TEXT);
        }
        if let (Some(dy), Some(style)) = (self.divider_y, self.style) {
            cv.fill(x0 + (8.0 * scale) as i32, dy, x1 - (8.0 * scale) as i32, dy + 1, EDGE);
            // Draw vertical separator between custom color wheel and width pills.
            if let (Some((_, last_col)), Some((_, first_w))) = (
                self.style_items.get(ANNOT_PALETTE.len()),
                self.style_items.get(ANNOT_PALETTE.len() + 1),
            ) {
                let sx = (last_col.2 + first_w.0) / 2;
                cv.fill(sx, last_col.1 + (4.0 * scale) as i32, sx + 1, last_col.3 - (4.0 * scale) as i32, EDGE);
            }
            let is_custom = !ANNOT_PALETTE.iter().any(|p| p.hex == style.highlight_color);
            for &(act, r) in &self.style_items {
                let over = hit == Some(act);
                let cx = (r.0 + r.2) as f32 * 0.5;
                let cy = (r.1 + r.3) as f32 * 0.5;
                match act {
                    SelAction::SetColor(idx) => {
                        let hex = ANNOT_PALETTE[idx].hex;
                        let active = style.highlight_color == hex;
                        if active {
                            cv.circle(cx, cy, 8.2 * scale, 0xFFFFFF);
                            cv.circle(cx, cy, 6.7 * scale, BG);
                        } else if over {
                            cv.circle(cx, cy, 8.0 * scale, BORDER);
                        } else if hex == 0x374151 {
                            cv.circle(cx, cy, 6.7 * scale, 0x6B7280);
                        }
                        cv.circle(cx, cy, if active { 5.4 * scale } else { 5.8 * scale }, hex);
                    }
                    SelAction::OpenCustomColor => {
                        if is_custom {
                            cv.circle(cx, cy, 8.4 * scale, 0xFFFFFF);
                            cv.circle(cx, cy, 7.0 * scale, BG);
                        } else if over {
                            cv.circle(cx, cy, 8.4 * scale, HOVER);
                        }
                        draw_color_wheel_icon(cv, cx, cy, 6.4 * scale);
                        if is_custom {
                            cv.circle(cx, cy, 2.7 * scale, style.highlight_color);
                        }
                    }
                    SelAction::SetWidth(wi) => {
                        let active = style.markup_width_preset() == Some(wi);
                        if active {
                            cv.rrect_framed(
                                r.0 as f32 + 1.0,
                                r.1 as f32 + 2.0 * scale,
                                r.2 as f32 - 1.0,
                                r.3 as f32 - 2.0 * scale,
                                5.0 * scale,
                                ACTIVE_BG,
                                ACTIVE_BORDER,
                            );
                        } else if over {
                            cv.rrect(
                                r.0 as f32 + 1.0,
                                r.1 as f32 + 2.0 * scale,
                                r.2 as f32 - 1.0,
                                r.3 as f32 - 2.0 * scale,
                                5.0 * scale,
                                HOVER,
                            );
                        }
                        let bar_h = match wi {
                            0 => (1.4 * scale).max(1.0),
                            1 => (2.6 * scale).max(2.0),
                            _ => (4.2 * scale).max(3.0),
                        };
                        let col = if active { ACTIVE_ICON } else { TEXT };
                        cv.rrect(
                            cx - 7.0 * scale,
                            cy - bar_h * 0.5,
                            cx + 7.0 * scale,
                            cy + bar_h * 0.5,
                            bar_h * 0.5,
                            col,
                        );
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Color swatch shown inside text-markup buttons of `ActionBar`.
fn swatch(a: SelAction, style: Option<AnnotStyle>) -> Option<u32> {
    if let Some(st) = style {
        return match a {
            SelAction::Highlight => Some(st.highlight_color),
            SelAction::Underline => Some(st.underline_color),
            SelAction::StrikeOut => Some(st.strikeout_color),
            _ => None,
        };
    }
    match a {
        SelAction::Highlight => Some(0xFCD34D),
        SelAction::Underline => Some(0x60A5FA),
        SelAction::StrikeOut => Some(0xF87171),
        _ => None,
    }
}

/// Hit result for the floating contextual style bar (Highlight, Underline,
/// StrikeOut, Pen, Shapes, or Cover).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StyleHit {
    Color(usize),
    CustomColor,
    WidthDec,
    WidthInc,
    WidthSlider(f32),
    /// Toggle Highlight mode: `false` = Text / Freehand, `true` = Area rectangle.
    HighlightArea(bool),
}

/// Floating contextual pill for choosing per-tool color and continuous value-based thickness.
pub struct StyleBar {
    pub rect: IRect,
    pub target: StyleTarget,
    pub width_track: Option<IRect>,
    items: Vec<(StyleHit, IRect)>,
}

impl StyleBar {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as i32, y as i32);
        x >= self.rect.0 && x < self.rect.2 && y >= self.rect.1 && y < self.rect.3
    }

    pub fn width_t_at(&self, x: f64) -> Option<f32> {
        let tr = self.width_track?;
        Some(((x as f32 - tr.0 as f32) / (tr.2 - tr.0).max(1) as f32).clamp(0.0, 1.0))
    }

    pub fn hit(&self, x: f64, y: f64) -> Option<StyleHit> {
        let (xi, yi) = (x as i32, y as i32);
        if let Some(tr) = self.width_track {
            if xi >= tr.0 - 4 && xi < tr.2 + 4 && yi >= tr.1 && yi < tr.3 {
                let t = ((x as f32 - tr.0 as f32) / (tr.2 - tr.0).max(1) as f32).clamp(0.0, 1.0);
                return Some(StyleHit::WidthSlider(t));
            }
        }
        self.items
            .iter()
            .find(|(_, r)| xi >= r.0 && xi < r.2 && yi >= r.1 && yi < r.3)
            .map(|(h, _)| *h)
    }
}

/// Backwards-compatible wrapper for drawing `StyleBar` in `Draw` or `Cover` mode.
pub fn draw_style_bar(
    cv: &mut Canvas,
    text: &mut Text,
    style: AnnotStyle,
    cover_mode: bool,
    mouse: Option<(f64, f64)>,
    scale: f32,
) -> StyleBar {
    let target = if cover_mode { StyleTarget::Cover } else { StyleTarget::Draw };
    draw_style_bar_for(cv, text, style, target, mouse, scale)
}

/// Draws a sleek floating style pill centered at the top of the document canvas
/// for selecting an individual tool's color (presets + HSV/HEX wheel) and
/// continuous value-based thickness meter (`−` | slider | live value | `+`).
pub fn draw_style_bar_for(
    cv: &mut Canvas,
    text: &mut Text,
    style: AnnotStyle,
    target: StyleTarget,
    mouse: Option<(f64, f64)>,
    scale: f32,
) -> StyleBar {
    use crate::i18n::pick;
    let cover_mode = target == StyleTarget::Cover;
    let is_highlight = target == StyleTarget::Highlight;
    let show_width = !cover_mode && !(is_highlight && style.highlight_area);
    let colors: Vec<u32> = if cover_mode {
        COVER_PALETTE.iter().map(|(h, _)| *h).collect()
    } else {
        ANNOT_PALETTE.iter().map(|c| c.hex).collect()
    };
    let active_hex = style.color_for(target);
    let is_custom = !colors.contains(&active_hex);
    let pad = (8.0 * scale) as i32;
    let dot_step = (26.0 * scale) as i32;
    let mode_sz = 11.5 * scale;
    let txt_lbl = pick("Text", "Texto", "Text", "Texte", "Texto", "Testo");
    let area_lbl = pick("Area", "Área", "Bereich", "Zone", "Área", "Area");
    let mode_btn_pad = (16.0 * scale) as i32;
    let txt_w = if is_highlight {
        (text.width(txt_lbl, mode_sz) as i32 + mode_btn_pad).max((42.0 * scale) as i32)
    } else {
        0
    };
    let area_w = if is_highlight {
        (text.width(area_lbl, mode_sz) as i32 + mode_btn_pad).max((42.0 * scale) as i32)
    } else {
        0
    };
    let mode_gap = if is_highlight { (2.0 * scale) as i32 } else { 0 };
    let mode_sep = if is_highlight { (12.0 * scale) as i32 } else { 0 };
    let mode_total = if is_highlight { txt_w + mode_gap + area_w + mode_sep } else { 0 };

    let sep_w = if show_width { (14.0 * scale) as i32 } else { 0 };
    let step_btn = if show_width { (24.0 * scale) as i32 } else { 0 };
    let slider_w = if show_width { (92.0 * scale) as i32 } else { 0 };
    let val_w = if show_width { (44.0 * scale) as i32 } else { 0 };
    let h = (36.0 * scale) as i32;
    let w = pad * 2 + mode_total + (colors.len() as i32 + 1) * dot_step + sep_w + step_btn * 2 + slider_w + val_w;
    let x0 = ((cv.w as i32 - w) / 2).max(8);
    let y0 = (10.0 * scale) as i32;
    let rect = (x0, y0, x0 + w, y0 + h);

    cv.rrect_framed(x0 as f32, y0 as f32, (x0 + w) as f32, (y0 + h) as f32, 10.0 * scale, SURFACE_DARK, BORDER);

    let mut items = Vec::new();
    let mut x = x0 + pad;
    let cy = y0 as f32 + h as f32 * 0.5;

    if is_highlight {
        let seg_y0 = y0 + (5.0 * scale) as i32;
        let seg_y1 = y0 + h - (5.0 * scale) as i32;
        let seg_x1 = x + txt_w + mode_gap + area_w;
        cv.rrect(x as f32, seg_y0 as f32, seg_x1 as f32, seg_y1 as f32, 7.0 * scale, 0x161920);
        for (is_area, lbl, bw) in [(false, txt_lbl, txt_w), (true, area_lbl, area_w)] {
            let r = (x, seg_y0, x + bw, seg_y1);
            let active = style.highlight_area == is_area;
            let over = mouse.is_some_and(|(mx, my)| {
                let (mx, my) = (mx as i32, my as i32);
                mx >= r.0 && mx < r.2 && my >= r.1 && my < r.3
            });
            if active {
                cv.rrect_framed(
                    r.0 as f32 + 1.0,
                    r.1 as f32 + 1.0,
                    r.2 as f32 - 1.0,
                    r.3 as f32 - 1.0,
                    6.0 * scale,
                    ACTIVE_BG,
                    ACTIVE_BORDER,
                );
            } else if over {
                cv.rrect(
                    r.0 as f32 + 1.0,
                    r.1 as f32 + 1.0,
                    r.2 as f32 - 1.0,
                    r.3 as f32 - 1.0,
                    6.0 * scale,
                    HOVER,
                );
            }
            let lw = text.width(lbl, mode_sz);
            let tc = if active { ACTIVE_ICON } else if over { TEXT } else { DIM };
            text.draw(cv, (r.0 + r.2) as f32 * 0.5 - lw * 0.5, cy + mode_sz * 0.35, lbl, mode_sz, tc);
            items.push((StyleHit::HighlightArea(is_area), r));
            x += bw + if !is_area { mode_gap } else { 0 };
        }
        let sx = x + mode_sep / 2;
        cv.fill(sx, y0 + (8.0 * scale) as i32, sx + 1, y0 + h - (8.0 * scale) as i32, EDGE);
        x += mode_sep;
    }

    for (i, &hex) in colors.iter().enumerate() {
        let r = (x, y0 + (4.0 * scale) as i32, x + dot_step, y0 + h - (4.0 * scale) as i32);
        let over = mouse.is_some_and(|(mx, my)| {
            let (mx, my) = (mx as i32, my as i32);
            mx >= r.0 && mx < r.2 && my >= r.1 && my < r.3
        });
        let cx = (r.0 + r.2) as f32 * 0.5;
        let active = active_hex == hex;
        if active {
            cv.circle(cx, cy, 8.8 * scale, ACCENT);
            cv.circle(cx, cy, 7.2 * scale, SURFACE_DARK);
        } else if over {
            cv.circle(cx, cy, 8.4 * scale, BORDER);
        } else if hex == 0x374151 || hex == 0x111827 {
            cv.circle(cx, cy, 7.1 * scale, 0x6B7280);
        }
        cv.circle(cx, cy, if active { 5.8 * scale } else { 6.2 * scale }, hex);
        items.push((StyleHit::Color(i), r));
        x += dot_step;
    }

    // Rainbow color wheel button for custom HSV / #HEX + fine width slider.
    {
        let r = (x, y0 + (4.0 * scale) as i32, x + dot_step, y0 + h - (4.0 * scale) as i32);
        let over = mouse.is_some_and(|(mx, my)| {
            let (mx, my) = (mx as i32, my as i32);
            mx >= r.0 && mx < r.2 && my >= r.1 && my < r.3
        });
        let cx = (r.0 + r.2) as f32 * 0.5;
        if is_custom {
            cv.circle(cx, cy, 9.0 * scale, ACCENT);
            cv.circle(cx, cy, 7.5 * scale, SURFACE_DARK);
        } else if over {
            cv.circle(cx, cy, 9.0 * scale, HOVER);
        }
        draw_color_wheel_icon(cv, cx, cy, 6.8 * scale);
        if is_custom {
            cv.circle(cx, cy, 2.9 * scale, active_hex);
        }
        items.push((StyleHit::CustomColor, r));
        x += dot_step;
    }

    let mut width_track = None;
    if show_width {
        let sx = x + sep_w / 2;
        cv.fill(sx, y0 + (8.0 * scale) as i32, sx + 1, y0 + h - (8.0 * scale) as i32, EDGE);
        x += sep_w;

        // `−` step button.
        let r_dec = (x, y0 + (4.0 * scale) as i32, x + step_btn, y0 + h - (4.0 * scale) as i32);
        let over_dec = mouse.is_some_and(|(mx, my)| {
            let (mx, my) = (mx as i32, my as i32);
            mx >= r_dec.0 && mx < r_dec.2 && my >= r_dec.1 && my < r_dec.3
        });
        if over_dec {
            cv.rrect(r_dec.0 as f32 + 1.0, r_dec.1 as f32 + 1.0, r_dec.2 as f32 - 1.0, r_dec.3 as f32 - 1.0, 6.0 * scale, HOVER);
        }
        let dcx = (r_dec.0 + r_dec.2) as f32 * 0.5;
        draw_stroke(cv, &[(dcx - 4.0 * scale, cy), (dcx + 4.0 * scale, cy)], (1.5 * scale).max(1.2), TEXT);
        items.push((StyleHit::WidthDec, r_dec));
        x += step_btn;

        // Continuous draggable thickness meter track.
        let pad_s = (6.0 * scale) as i32;
        let tr = (x + pad_s, y0 + (4.0 * scale) as i32, x + slider_w - pad_s, y0 + h - (4.0 * scale) as i32);
        let t = style.width_t_for(target);
        let bar_h = 3.5 * scale;
        cv.rrect(tr.0 as f32, cy - bar_h * 0.5, tr.2 as f32, cy + bar_h * 0.5, bar_h * 0.5, 0x323846);
        let kx = tr.0 as f32 + t * (tr.2 - tr.0) as f32;
        cv.rrect(tr.0 as f32, cy - bar_h * 0.5, kx, cy + bar_h * 0.5, bar_h * 0.5, ACCENT);
        cv.circle(kx, cy, 5.5 * scale, 0xFFFFFF);
        cv.circle(kx, cy, 3.2 * scale, ACCENT);
        width_track = Some(tr);
        x += slider_w;

        // `+` step button.
        let r_inc = (x, y0 + (4.0 * scale) as i32, x + step_btn, y0 + h - (4.0 * scale) as i32);
        let over_inc = mouse.is_some_and(|(mx, my)| {
            let (mx, my) = (mx as i32, my as i32);
            mx >= r_inc.0 && mx < r_inc.2 && my >= r_inc.1 && my < r_inc.3
        });
        if over_inc {
            cv.rrect(r_inc.0 as f32 + 1.0, r_inc.1 as f32 + 1.0, r_inc.2 as f32 - 1.0, r_inc.3 as f32 - 1.0, 6.0 * scale, HOVER);
        }
        let icx = (r_inc.0 + r_inc.2) as f32 * 0.5;
        let pw = (1.5 * scale).max(1.2);
        draw_stroke(cv, &[(icx - 4.0 * scale, cy), (icx + 4.0 * scale, cy)], pw, TEXT);
        draw_stroke(cv, &[(icx, cy - 4.0 * scale), (icx, cy + 4.0 * scale)], pw, TEXT);
        items.push((StyleHit::WidthInc, r_inc));
        x += step_btn;

        // Live exact value readout pill (clickable to open full custom color & slider popover).
        let vr = (x + (2.0 * scale) as i32, y0 + (4.0 * scale) as i32, x + val_w, y0 + h - (4.0 * scale) as i32);
        let over_v = mouse.is_some_and(|(mx, my)| {
            let (mx, my) = (mx as i32, my as i32);
            mx >= vr.0 && mx < vr.2 && my >= vr.1 && my < vr.3
        });
        if over_v {
            cv.rrect(vr.0 as f32, vr.1 as f32, vr.2 as f32, vr.3 as f32, 6.0 * scale, HOVER);
        }
        let lbl = style.width_label_for(target);
        let sz = 11.0 * scale;
        let lw = text.width(&lbl, sz);
        text.draw(cv, (vr.0 + vr.2) as f32 * 0.5 - lw * 0.5, cy + sz * 0.35, &lbl, sz, TEXT);
        items.push((StyleHit::CustomColor, vr));
    }

    StyleBar { rect, target, width_track, items }
}

/// Target category edited by the floating style bar and custom HSV / HEX popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StyleTarget {
    Highlight,
    Underline,
    StrikeOut,
    Draw,
    Cover,
}

/// Which slider inside `ColorPicker` is currently being dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerDrag {
    Sv,
    Hue,
    Width,
}

/// Interactive state for the desktop HSV + `#HEX` + continuous width popover.
#[derive(Clone, Debug)]
pub struct ColorPickerState {
    pub target: StyleTarget,
    pub hue: f32,
    pub sat: f32,
    pub val: f32,
    pub hex_buf: String,
    /// First typed character replaces the initial hex string cleanly.
    pub hex_fresh: bool,
    /// Anchor rectangle in document viewport coordinates (e.g. `StyleBar` or `ActionBar`).
    pub anchor: IRect,
    pub dragging: Option<PickerDrag>,
}

impl ColorPickerState {
    pub fn open(target: StyleTarget, col: u32, anchor: IRect) -> Self {
        let (hue, sat, val) = u32_to_hsv(col);
        Self {
            target,
            hue,
            sat,
            val,
            hex_buf: format_hex(col),
            hex_fresh: true,
            anchor,
            dragging: None,
        }
    }

    pub fn current_color(&self) -> u32 {
        hsv_to_u32(self.hue, self.sat, self.val)
    }

    pub fn set_from_u32(&mut self, col: u32) {
        let (h, s, v) = u32_to_hsv(col);
        self.hue = h;
        self.sat = s;
        self.val = v;
        self.hex_buf = format_hex(col);
        self.hex_fresh = false;
    }

    /// Handles a typed character in the `#HEX` field; returns `Some(color)` when
    /// the buffer parses as a valid 3- or 6-digit hex color.
    pub fn push_hex_char(&mut self, ch: char) -> Option<u32> {
        if !ch.is_ascii_hexdigit() {
            return None;
        }
        if self.hex_fresh {
            self.hex_buf.clear();
            self.hex_fresh = false;
        }
        if self.hex_buf.len() < 6 {
            self.hex_buf.push(ch.to_ascii_uppercase());
        }
        let col = parse_hex(&self.hex_buf)?;
        let (h, s, v) = u32_to_hsv(col);
        self.hue = h;
        self.sat = s;
        self.val = v;
        Some(col)
    }

    pub fn backspace_hex(&mut self) -> Option<u32> {
        self.hex_fresh = false;
        self.hex_buf.pop();
        let col = parse_hex(&self.hex_buf)?;
        let (h, s, v) = u32_to_hsv(col);
        self.hue = h;
        self.sat = s;
        self.val = v;
        Some(col)
    }

    pub fn paste_hex(&mut self, text: &str) -> Option<u32> {
        let clean: String = text
            .trim()
            .trim_start_matches('#')
            .chars()
            .filter(|c| c.is_ascii_hexdigit())
            .take(6)
            .map(|c| c.to_ascii_uppercase())
            .collect();
        if clean.is_empty() {
            return None;
        }
        self.hex_buf = clean;
        self.hex_fresh = false;
        let col = parse_hex(&self.hex_buf)?;
        let (h, s, v) = u32_to_hsv(col);
        self.hue = h;
        self.sat = s;
        self.val = v;
        Some(col)
    }
}

/// Rendered layout geometry for `ColorPickerState` hit-testing and smooth dragging.
#[derive(Clone, Copy, Debug)]
pub struct ColorPickerLayout {
    pub rect: IRect,
    pub sv_rect: IRect,
    pub hue_rect: IRect,
    pub width_rect: Option<IRect>,
    pub close_rect: IRect,
}

impl ColorPickerLayout {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as i32, y as i32);
        x >= self.rect.0 && x < self.rect.2 && y >= self.rect.1 && y < self.rect.3
    }

    pub fn hit_drag(&self, x: f64, y: f64) -> Option<PickerDrag> {
        let (ix, iy) = (x as i32, y as i32);
        let in_r = |r: IRect| ix >= r.0 && ix < r.2 && iy >= r.1 && iy < r.3;
        if in_r(self.sv_rect) {
            return Some(PickerDrag::Sv);
        }
        if in_r(self.hue_rect) {
            return Some(PickerDrag::Hue);
        }
        if self.width_rect.is_some_and(in_r) {
            return Some(PickerDrag::Width);
        }
        None
    }

    pub fn hit_close(&self, x: f64, y: f64) -> bool {
        let (ix, iy) = (x as i32, y as i32);
        ix >= self.close_rect.0 && ix < self.close_rect.2 && iy >= self.close_rect.1 && iy < self.close_rect.3
    }

    /// Maps `(x, y)` inside `sv_rect` to clamped `(sat, val)` in `0..=1`.
    pub fn sv_at(&self, x: f64, y: f64) -> (f32, f32) {
        let r = self.sv_rect;
        let s = ((x as f32 - r.0 as f32) / (r.2 - r.0).max(1) as f32).clamp(0.0, 1.0);
        let v = (1.0 - (y as f32 - r.1 as f32) / (r.3 - r.1).max(1) as f32).clamp(0.0, 1.0);
        (s, v)
    }

    /// Maps `x` inside `hue_rect` to clamped hue in `0..360`.
    pub fn hue_at(&self, x: f64) -> f32 {
        let r = self.hue_rect;
        ((x as f32 - r.0 as f32) / (r.2 - r.0).max(1) as f32).clamp(0.0, 0.999) * 360.0
    }

    /// Maps `x` inside `width_rect` to normalized slider fraction `0..=1`.
    pub fn width_t_at(&self, x: f64) -> Option<f64> {
        let r = self.width_rect?;
        Some(((x - r.0 as f64) / (r.2 - r.0).max(1) as f64).clamp(0.0, 1.0))
    }
}

/// Draws the 2D Saturation/Value gradient square for `hue`.
fn draw_sv_square(cv: &mut Canvas, r: IRect, hue: f32) {
    let x0 = r.0.max(0);
    let y0 = r.1.max(0);
    let x1 = r.2.min(cv.w as i32);
    let y1 = r.3.min(cv.h as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let hue_col = hsv_to_u32(hue, 1.0, 1.0);
    let (hr, hg, hb) = (
        ((hue_col >> 16) & 0xFF) as f32,
        ((hue_col >> 8) & 0xFF) as f32,
        (hue_col & 0xFF) as f32,
    );
    let inv_w = 1.0 / (x1 - x0).max(1) as f32;
    let inv_h = 1.0 / (y1 - y0).max(1) as f32;
    for py in y0..y1 {
        let v = 1.0 - (py - y0) as f32 * inv_h;
        let row = &mut cv.px[py as usize * cv.w + x0 as usize..py as usize * cv.w + x1 as usize];
        for (i, p) in row.iter_mut().enumerate() {
            let s = i as f32 * inv_w;
            let rr = ((255.0 + (hr - 255.0) * s) * v).round() as u32;
            let gg = ((255.0 + (hg - 255.0) * s) * v).round() as u32;
            let bb = ((255.0 + (hb - 255.0) * s) * v).round() as u32;
            *p = (rr << 16) | (gg << 8) | bb;
        }
    }
}

/// Draws a horizontal rainbow Hue slider bar (`0..360`).
fn draw_hue_bar(cv: &mut Canvas, r: IRect) {
    let x0 = r.0.max(0);
    let y0 = r.1.max(0);
    let x1 = r.2.min(cv.w as i32);
    let y1 = r.3.min(cv.h as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let span = (x1 - x0).max(1) as f32;
    let cols: Vec<u32> = (0..(x1 - x0))
        .map(|i| hsv_to_u32(i as f32 / span * 360.0, 1.0, 1.0))
        .collect();
    for py in y0..y1 {
        cv.px[py as usize * cv.w + x0 as usize..py as usize * cv.w + x1 as usize].copy_from_slice(&cols);
    }
}

/// Draws the floating custom HSV + `#HEX` color & continuous width slider popover.
pub fn draw_color_picker(
    cv: &mut Canvas,
    text: &mut Text,
    picker: &ColorPickerState,
    style: AnnotStyle,
    mouse: Option<(f64, f64)>,
    scale: f32,
) -> ColorPickerLayout {
    use crate::i18n::pick;
    let has_width = picker.target != StyleTarget::Cover;
    let pad = (12.0 * scale) as i32;
    let w = (224.0 * scale) as i32;
    let header_h = (26.0 * scale) as i32;
    let sv_h = (118.0 * scale) as i32;
    let hue_h = (14.0 * scale) as i32;
    let hex_h = (30.0 * scale) as i32;
    let width_sec_h = if has_width { (48.0 * scale) as i32 } else { 0 };
    let gap = (10.0 * scale) as i32;
    let h = pad + header_h + sv_h + gap + hue_h + gap + hex_h + width_sec_h + pad;

    let ax = (picker.anchor.0 + picker.anchor.2) / 2;
    let x0 = (ax - w / 2).clamp(8, (cv.w as i32 - w - 8).max(8));
    let mut y0 = picker.anchor.3 + (8.0 * scale) as i32;
    if y0 + h > cv.h as i32 - 8 {
        y0 = (picker.anchor.1 - h - (8.0 * scale) as i32).max(8);
    }
    let rect = (x0, y0, x0 + w, y0 + h);

    cv.rrect_framed(x0 as f32, y0 as f32, (x0 + w) as f32, (y0 + h) as f32, 11.0 * scale, BG, BORDER);

    // Header title + close '×' button.
    let title = pick("Color & Width", "Color y grosor", "Farbe & Stärke", "Couleur et épaisseur", "Cor e espessura", "Colore e spessore");
    let title_sz = 12.5 * scale;
    text.draw(cv, (x0 + pad) as f32, (y0 + pad) as f32 + title_sz * 0.9, title, title_sz, TEXT);

    let close_sz = (20.0 * scale) as i32;
    let close_rect = (x0 + w - pad - close_sz, y0 + pad - (2.0 * scale) as i32, x0 + w - pad, y0 + pad - (2.0 * scale) as i32 + close_sz);
    let over_close = mouse.is_some_and(|(mx, my)| {
        let (ix, iy) = (mx as i32, my as i32);
        ix >= close_rect.0 && ix < close_rect.2 && iy >= close_rect.1 && iy < close_rect.3
    });
    if over_close {
        cv.rrect(close_rect.0 as f32, close_rect.1 as f32, close_rect.2 as f32, close_rect.3 as f32, 5.0 * scale, HOVER);
    }
    let (ccx, ccy) = ((close_rect.0 + close_rect.2) as f32 * 0.5, (close_rect.1 + close_rect.3) as f32 * 0.5);
    let cd = 3.8 * scale;
    draw_stroke(cv, &[(ccx - cd, ccy - cd), (ccx + cd, ccy + cd)], (1.4 * scale).max(1.1), if over_close { TEXT } else { DIM });
    draw_stroke(cv, &[(ccx + cd, ccy - cd), (ccx - cd, ccy + cd)], (1.4 * scale).max(1.1), if over_close { TEXT } else { DIM });

    // 1. Saturation / Value square.
    let sv_y = y0 + pad + header_h;
    let sv_rect = (x0 + pad, sv_y, x0 + w - pad, sv_y + sv_h);
    draw_sv_square(cv, sv_rect, picker.hue);
    frame(cv, sv_rect.0 as f32, sv_rect.1 as f32, sv_rect.2 as f32, sv_rect.3 as f32, 1.0, BORDER);
    let svx = sv_rect.0 as f32 + picker.sat * (sv_rect.2 - sv_rect.0) as f32;
    let svy = sv_rect.1 as f32 + (1.0 - picker.val) * (sv_rect.3 - sv_rect.1) as f32;
    cv.circle(svx, svy, 6.5 * scale, 0x000000);
    cv.circle(svx, svy, 5.2 * scale, 0xFFFFFF);
    cv.circle(svx, svy, 3.4 * scale, picker.current_color());

    // 2. Hue rainbow slider bar.
    let hue_y = sv_rect.3 + gap;
    let hue_rect = (x0 + pad, hue_y, x0 + w - pad, hue_y + hue_h);
    draw_hue_bar(cv, hue_rect);
    frame(cv, hue_rect.0 as f32, hue_rect.1 as f32, hue_rect.2 as f32, hue_rect.3 as f32, 1.0, BORDER);
    let hx = hue_rect.0 as f32 + (picker.hue / 360.0) * (hue_rect.2 - hue_rect.0) as f32;
    let hy = (hue_rect.1 + hue_rect.3) as f32 * 0.5;
    cv.circle(hx, hy, 7.2 * scale, 0x000000);
    cv.circle(hx, hy, 5.8 * scale, 0xFFFFFF);
    cv.circle(hx, hy, 3.8 * scale, hsv_to_u32(picker.hue, 1.0, 1.0));

    // 3. Live color swatch + `#HEX` keyboard input field.
    let hex_y = hue_rect.3 + gap;
    let sw_sz = hex_h;
    let cur_col = picker.current_color();
    cv.rrect_framed(
        (x0 + pad) as f32,
        hex_y as f32,
        (x0 + pad + sw_sz) as f32,
        (hex_y + sw_sz) as f32,
        6.0 * scale,
        cur_col,
        BORDER,
    );
    let fx0 = (x0 + pad + sw_sz + (8.0 * scale) as i32) as f32;
    let fx1 = (x0 + w - pad) as f32;
    let valid = parse_hex(&picker.hex_buf).is_some();
    cv.rrect_framed(
        fx0,
        hex_y as f32,
        fx1,
        (hex_y + hex_h) as f32,
        6.0 * scale,
        0x14171D,
        if valid { ACCENT } else { 0xE05252 },
    );
    let hex_sz = 13.0 * scale;
    let hex_base = hex_y as f32 + hex_h as f32 * 0.5 + hex_sz * 0.36;
    text.draw(cv, fx0 + 9.0 * scale, hex_base, "#", hex_sz, DIM);
    let hx_off = fx0 + 9.0 * scale + text.width("#", hex_sz) + 2.0 * scale;
    let shown_hex = format!("{}|", picker.hex_buf);
    text.draw(cv, hx_off, hex_base, &shown_hex, hex_sz, TEXT);

    // 4. Continuous width slider (for Markup & Draw modes).
    let width_rect = if has_width {
        let wy0 = hex_y + hex_h + gap;
        cv.fill(x0 + pad, wy0, x0 + w - pad, wy0 + 1, EDGE);
        let (label, val_txt, t) = (
            pick("Thickness", "Grosor", "Stärke", "Épaisseur", "Espessura", "Spessore"),
            style.width_label_for(picker.target),
            style.width_t_for(picker.target),
        );
        let lsz = 11.5 * scale;
        let ly = wy0 as f32 + 16.0 * scale;
        text.draw(cv, (x0 + pad) as f32, ly, label, lsz, DIM);
        let vw_px = text.width(&val_txt, lsz);
        text.draw(cv, (x0 + w - pad) as f32 - vw_px, ly, &val_txt, lsz, TEXT);

        let track_y = wy0 + (26.0 * scale) as i32;
        let track_h = (16.0 * scale) as i32;
        let tr = (x0 + pad, track_y, x0 + w - pad, track_y + track_h);
        let tcy = (tr.1 + tr.3) as f32 * 0.5;
        let bar_h = 4.0 * scale;
        cv.rrect(tr.0 as f32, tcy - bar_h * 0.5, tr.2 as f32, tcy + bar_h * 0.5, bar_h * 0.5, 0x323846);
        let kx = tr.0 as f32 + t * (tr.2 - tr.0) as f32;
        cv.rrect(tr.0 as f32, tcy - bar_h * 0.5, kx, tcy + bar_h * 0.5, bar_h * 0.5, ACCENT);
        cv.circle(kx, tcy, 6.5 * scale, 0xFFFFFF);
        cv.circle(kx, tcy, 4.0 * scale, ACCENT);
        Some(tr)
    } else {
        None
    };

    ColorPickerLayout {
        rect,
        sv_rect,
        hue_rect,
        width_rect,
        close_rect,
    }
}

/// Marco de una anotación seleccionada, con tiradores en las esquinas.
pub fn draw_annot_frame(cv: &mut Canvas, b: (f64, f64, f64, f64), resizable: bool, scale: f32) {
    let m = 3.0 * scale;
    let (x0, y0, x1, y1) = (b.0 as f32 - m, b.1 as f32 - m, b.2 as f32 + m, b.3 as f32 + m);
    let t = (1.5 * scale).max(1.0);
    frame(cv, x0, y0, x1, y1, t, ACCENT);
    if !resizable {
        return;
    }
    // Tiradores para cambiar el tamaño: esquinas y centro de cada lado.
    let hs = 4.5 * scale;
    for (x, y) in annot_handles(b, scale) {
        let (x, y) = (x as f32, y as f32);
        cv.fill((x - hs) as i32, (y - hs) as i32, (x + hs) as i32, (y + hs) as i32, ACCENT);
        cv.fill((x - hs + t) as i32, (y - hs + t) as i32, (x + hs - t) as i32, (y + hs - t) as i32, 0xFFFFFF);
    }
}

/// Tiradores de una caja en pantalla, en este orden: arriba-izq., arriba,
/// arriba-der., derecha, abajo-der., abajo, abajo-izq., izquierda.
pub fn annot_handles(b: (f64, f64, f64, f64), scale: f32) -> [(f64, f64); 8] {
    let m = 3.0 * scale as f64;
    let (x0, y0, x1, y1) = (b.0 - m, b.1 - m, b.2 + m, b.3 + m);
    let (xm, ym) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    [(x0, y0), (xm, y0), (x1, y0), (x1, ym), (x1, y1), (xm, y1), (x0, y1), (x0, ym)]
}

/// Tirador bajo el punto (x, y), si lo hay.
pub fn handle_at(b: (f64, f64, f64, f64), scale: f32, x: f64, y: f64) -> Option<usize> {
    let r = 7.0 * scale as f64;
    annot_handles(b, scale)
        .iter()
        .enumerate()
        .filter(|(_, h)| (h.0 - x).abs() <= r && (h.1 - y).abs() <= r)
        .min_by(|a, c| ((a.1 .0 - x).hypot(a.1 .1 - y)).total_cmp(&(c.1 .0 - x).hypot(c.1 .1 - y)))
        .map(|(i, _)| i)
}

/// Caja tras arrastrar el tirador `h` (dx, dy) píxeles (el lado o la
/// esquina opuesta se queda quieta).
pub fn resized_box(b: (f64, f64, f64, f64), h: usize, dx: f64, dy: f64) -> (f64, f64, f64, f64) {
    let (mut x0, mut y0, mut x1, mut y1) = b;
    if matches!(h, 0 | 6 | 7) {
        x0 += dx;
    }
    if matches!(h, 2 | 3 | 4) {
        x1 += dx;
    }
    if matches!(h, 0 | 1 | 2) {
        y0 += dy;
    }
    if matches!(h, 4 | 5 | 6) {
        y1 += dy;
    }
    (x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1))
}

/// Parte `s` en líneas de como mucho `max_w` de ancho.
fn wrap(text: &Text, s: &str, size: f32, max_w: f32) -> Vec<String> {
    let mut out = Vec::new();
    for para in s.split('\n') {
        let mut line = String::new();
        for word in para.split(' ') {
            let cand = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if !line.is_empty() && text.width(&cand, size) > max_w {
                out.push(std::mem::take(&mut line));
                line = word.to_string();
            } else {
                line = cand;
            }
        }
        out.push(line);
    }
    out
}

/// Comentario de una anotación (al pasar el ratón por encima), como un
/// papelito amarillo junto a la caja `b`.
pub fn draw_note_popup(cv: &mut Canvas, text: &mut Text, b: (f64, f64, f64, f64), author: &str, body: &str, scale: f32) {
    let size = 13.0 * scale;
    let pad = 10.0 * scale;
    let lead = size * 1.35;
    let max_w = 280.0 * scale;
    let mut lines = wrap(text, body, size, max_w);
    lines.truncate(14);
    let head = (!author.is_empty()).then(|| author.to_string());
    let tw = lines
        .iter()
        .chain(head.iter())
        .map(|l| text.width(l, size))
        .fold(80.0 * scale, f32::max);
    let w = tw + 2.0 * pad;
    let h = lead * (lines.len() + head.is_some() as usize) as f32 + 2.0 * pad - (lead - size);
    // A la derecha de la caja; si no cabe, a la izquierda; y dentro de la vista.
    let mut x0 = b.2 as f32 + 8.0 * scale;
    if x0 + w > cv.w as f32 - 4.0 {
        x0 = (b.0 as f32 - 8.0 * scale - w).max(4.0);
    }
    let y0 = (b.1 as f32).clamp(4.0, (cv.h as f32 - h - 4.0).max(4.0));
    let (ix0, iy0, ix1, iy1) = (x0 as i32, y0 as i32, (x0 + w) as i32, (y0 + h) as i32);
    let sh = (3.0 * scale) as i32;
    for yy in iy0 + sh..iy1 + sh {
        for xx in ix0 + sh..ix1 + sh {
            cv.blend(xx, yy, 60, 0x000000);
        }
    }
    cv.fill(ix0 - 1, iy0 - 1, ix1 + 1, iy1 + 1, 0xC9A800);
    cv.fill(ix0, iy0, ix1, iy1, 0xFFF6C4);
    let mut y = y0 + pad + size * 0.8;
    if let Some(a) = &head {
        text.draw(cv, x0 + pad, y, a, size, 0x7A6400);
        y += lead;
    }
    for l in &lines {
        text.draw(cv, x0 + pad, y, l, size, 0x1E1E1E);
        y += lead;
    }
}

/// Campo de edición dibujado encima del texto seleccionado (cursor al final).
pub fn draw_inline_editor(
    cv: &mut Canvas,
    text: &mut Text,
    sel: (f64, f64, f64, f64),
    value: &str,
    scale: f32,
) -> EditorBox {
    let hint = crate::i18n::pick(
        "Enter: apply · Esc: cancel",
        "Intro: aplicar · Esc: cancelar",
        "Eingabe: übernehmen · Esc: abbrechen",
        "Entrée : appliquer · Échap : annuler",
        "Enter: aplicar · Esc: cancelar",
        "Invio: applica · Esc: annulla",
    );
    draw_inline_editor_at(cv, text, sel, value, value.len(), None, hint, scale)
}

/// Igual, con una ayuda propia debajo (cursor al final).
pub fn draw_inline_editor_hint(
    cv: &mut Canvas,
    text: &mut Text,
    sel: (f64, f64, f64, f64),
    value: &str,
    hint: &str,
    scale: f32,
) -> EditorBox {
    draw_inline_editor_at(cv, text, sel, value, value.len(), None, hint, scale)
}

/// Blits an RGBA image scaled into `(x0, y0, x1, y1)` with alpha blending
/// (for live cursor previews of inserted images and image signatures).
pub fn draw_rgba_preview(
    cv: &mut Canvas,
    rgba: &[u8],
    img_w: u32,
    img_h: u32,
    rect: (f32, f32, f32, f32),
    opacity: u8,
) {
    if img_w == 0 || img_h == 0 || rgba.len() < (img_w as usize * img_h as usize * 4) {
        return;
    }
    let (x0, y0, x1, y1) = rect;
    let rw = (x1 - x0).max(1.0);
    let rh = (y1 - y0).max(1.0);
    let ix0 = (x0.floor() as i32).clamp(0, cv.w as i32);
    let iy0 = (y0.floor() as i32).clamp(0, cv.h as i32);
    let ix1 = (x1.ceil() as i32).clamp(0, cv.w as i32);
    let iy1 = (y1.ceil() as i32).clamp(0, cv.h as i32);
    let op = opacity as u32;
    for py in iy0..iy1 {
        let sy = (((py as f32 + 0.5 - y0) / rh) * img_h as f32) as i32;
        let sy = sy.clamp(0, img_h as i32 - 1) as usize;
        for px in ix0..ix1 {
            let sx = (((px as f32 + 0.5 - x0) / rw) * img_w as f32) as i32;
            let sx = sx.clamp(0, img_w as i32 - 1) as usize;
            let o = (sy * img_w as usize + sx) * 4;
            let a = (rgba[o + 3] as u32 * op / 255) as u8;
            if a > 0 {
                let col = ((rgba[o] as u32) << 16) | ((rgba[o + 1] as u32) << 8) | (rgba[o + 2] as u32);
                cv.blend(px, py, a, col);
            }
        }
    }
}

/// Clickable action pill buttons rendered underneath `EditorBox`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorAction {
    Apply,
    Cancel,
    /// Step font size down (`−`).
    Smaller,
    /// Step font size up (`+`).
    Bigger,
    /// Open the numeric font-size dropdown (`12 pt ▾`).
    SizeMenu,
    /// Toggle bold (`B`).
    Bold,
}

/// Dónde quedó dibujado un campo de edición: para saber en qué letra cae
/// un clic del ratón.
#[derive(Clone, Debug)]
pub struct EditorBox {
    /// Recuadro (x0, y0, x1, y1) en pantalla.
    pub rect: (i32, i32, i32, i32),
    /// Bounding rectangle of the bottom action/typography bar.
    bar_rect: IRect,
    /// Dónde empieza el texto, tamaño de letra y distancia entre líneas.
    x: f32,
    top: f32,
    size: f32,
    lead: f32,
    apply_rect: IRect,
    cancel_rect: IRect,
    smaller_rect: Option<IRect>,
    size_rect: Option<IRect>,
    bigger_rect: Option<IRect>,
    bold_rect: Option<IRect>,
}

impl EditorBox {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as i32, y as i32);
        x >= self.rect.0 && x < self.rect.2 && y >= self.rect.1 && y < self.rect.3
    }

    pub fn bar_contains(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as i32, y as i32);
        x >= self.bar_rect.0 && x < self.bar_rect.2 && y >= self.bar_rect.1 && y < self.bar_rect.3
    }

    pub fn size_rect(&self) -> Option<IRect> {
        self.size_rect
    }

    pub fn hit_action(&self, x: f64, y: f64) -> Option<EditorAction> {
        let (x, y) = (x as i32, y as i32);
        let in_r = |r: IRect| x >= r.0 && x < r.2 && y >= r.1 && y < r.3;
        if in_r(self.apply_rect) {
            Some(EditorAction::Apply)
        } else if in_r(self.cancel_rect) {
            Some(EditorAction::Cancel)
        } else if self.smaller_rect.is_some_and(in_r) {
            Some(EditorAction::Smaller)
        } else if self.size_rect.is_some_and(in_r) {
            Some(EditorAction::SizeMenu)
        } else if self.bigger_rect.is_some_and(in_r) {
            Some(EditorAction::Bigger)
        } else if self.bold_rect.is_some_and(in_r) {
            Some(EditorAction::Bold)
        } else {
            None
        }
    }

    /// Posición (índice en bytes de `value`) más cercana al punto (x, y).
    pub fn index_at(&self, text: &Text, value: &str, x: f64, y: f64) -> usize {
        let line = (((y as f32 - self.top) / self.lead).floor().max(0.0)) as usize;
        let mut start = 0usize;
        let mut lines = value.split('\n');
        let mut cur = lines.next().unwrap_or("");
        for _ in 0..line {
            match lines.next() {
                Some(l) => {
                    start += cur.len() + 1;
                    cur = l;
                }
                None => break,
            }
        }
        // La letra cuyo centro queda más cerca del clic.
        let target = x as f32 - self.x;
        let mut best = (start, target.abs());
        for (i, c) in cur.char_indices() {
            let after = i + c.len_utf8();
            let d = (text.width(&cur[..after], self.size) - target).abs();
            if d < best.1 {
                best = (start + after, d);
            }
        }
        best.0
    }
}

/// Campo de edición encima de una caja, con varias líneas si el texto lleva
/// saltos (el recuadro crece hacia abajo), el cursor en `cursor` (índice en
/// bytes), la selección resaltada (si hay) y una ayuda debajo.
#[allow(clippy::too_many_arguments)]
pub fn draw_inline_editor_at(
    cv: &mut Canvas,
    text: &mut Text,
    sel: (f64, f64, f64, f64),
    value: &str,
    cursor: usize,
    selection: Option<(usize, usize)>,
    hint: &str,
    scale: f32,
) -> EditorBox {
    draw_inline_editor_styled(cv, text, sel, value, cursor, selection, hint, None, None, None, scale)
}

/// Backwards-compatible helper for inline editors with font size + bold controls.
#[allow(clippy::too_many_arguments)]
pub fn draw_inline_editor_sized(
    cv: &mut Canvas,
    text: &mut Text,
    sel: (f64, f64, f64, f64),
    value: &str,
    cursor: usize,
    selection: Option<(usize, usize)>,
    hint: &str,
    style: Option<(&str, bool)>,
    scale: f32,
) -> EditorBox {
    draw_inline_editor_styled(cv, text, sel, value, cursor, selection, hint, style, None, None, scale)
}

/// Draws the inline text editor with an optional crisp typography bar
/// (`[ Apply ] [ Cancel ] | [ − | 12 pt ▾ | + ] | [ B ]`), live true-scale
/// font preview (`live_px`), and hover highlights (`mouse`).
#[allow(clippy::too_many_arguments)]
pub fn draw_inline_editor_styled(
    cv: &mut Canvas,
    text: &mut Text,
    sel: (f64, f64, f64, f64),
    value: &str,
    cursor: usize,
    selection: Option<(usize, usize)>,
    hint: &str,
    style: Option<(&str, bool)>,
    live_px: Option<f32>,
    mouse: Option<(f64, f64)>,
    scale: f32,
) -> EditorBox {
    let size_label = style.map(|s| s.0);
    let bold_on = style.is_some_and(|s| s.1);
    let line_h = (sel.3 - sel.1) as f32;
    // Use true scaled font size when provided so changing 8pt -> 12pt -> 24pt scales live!
    let size = match live_px {
        Some(px) => px.clamp(8.0 * scale, 88.0 * scale),
        None => (line_h * 0.62).clamp(13.0 * scale, 40.0 * scale),
    };
    let pad = 6.0 * scale;
    let lines: Vec<&str> = value.split('\n').collect();
    let lead = size * 1.3;
    let tw = lines.iter().map(|l| text.width(l, size)).fold(0.0f32, f32::max);
    let x0 = sel.0 as f32 - pad;
    let y0 = sel.1 as f32 - pad;
    let w = (tw + 3.0 * pad)
        .max((sel.2 - sel.0) as f32 + 2.0 * pad)
        .max(160.0 * scale);
    let one = (size * 1.48).max(line_h + 2.0 * pad);
    let h = one + lead * (lines.len() - 1) as f32;
    let (bx0, by0, bx1, by1) = (x0 as i32, y0 as i32, (x0 + w) as i32, (y0 + h) as i32);
    let b = (2.0 * scale).max(1.0) as i32;
    // Soft shadow + rounded input box with crisp accent border.
    cv.rrect(
        (bx0 - b) as f32 + 2.0 * scale,
        (by0 - b) as f32 + 3.0 * scale,
        (bx1 + b) as f32 + 2.0 * scale,
        (by1 + b) as f32 + 3.0 * scale,
        6.0 * scale,
        0x14171E,
    );
    cv.rrect((bx0 - b) as f32, (by0 - b) as f32, (bx1 + b) as f32, (by1 + b) as f32, 6.0 * scale, ACCENT);
    cv.rrect(bx0 as f32, by0 as f32, bx1 as f32, by1 as f32, 4.5 * scale, 0xFFFFFF);
    let first_base = y0 + one / 2.0 + size * 0.36;
    // Line and column of cursor.
    let cursor = cursor.min(value.len());
    let before = &value[..cursor];
    let cl = before.matches('\n').count();
    let col = &before[before.rfind('\n').map(|p| p + 1).unwrap_or(0)..];
    // Highlighted selection per line.
    if let Some((a, b)) = selection {
        let mut start = 0usize;
        for (i, l) in lines.iter().enumerate() {
            let end = start + l.len();
            let (s0, s1) = (a.max(start), b.min(end));
            let nl = b > end && a <= end && i + 1 < lines.len();
            if s0 < s1 || nl {
                let xa = x0 + pad + text.width(&l[..s0.min(end).max(start) - start], size);
                let xb = x0 + pad + text.width(&l[..s1.max(start).min(end) - start], size) + if nl { size * 0.3 } else { 0.0 };
                let base = first_base + lead * i as f32;
                cv.fill(xa as i32, (base - size * 0.9) as i32, xb.ceil() as i32, (base + size * 0.28) as i32, 0xB7D3FF);
            }
            start = end + 1;
        }
    }
    for (i, l) in lines.iter().enumerate() {
        text.draw(cv, x0 + pad, first_base + lead * i as f32, l, size, 0x111111);
        if bold_on {
            text.draw(cv, x0 + pad + (size * 0.055).max(0.8), first_base + lead * i as f32, l, size, 0x111111);
        }
    }
    let base = first_base + lead * cl as f32;
    let cx = x0 + pad + text.width(col, size);
    cv.fill(
        cx as i32,
        (base - size * 0.85) as i32,
        (cx + (1.5 * scale).max(1.0)) as i32,
        (base + size * 0.2) as i32,
        ACCENT,
    );

    // Compact modern floating bar underneath:
    //   [ Apply ] [ Cancel ]  |  [ − | 12 pt ▾ | + ]  |  [ B ]
    use crate::i18n::pick;
    let apply_lbl = pick("Apply", "Aplicar", "Anwenden", "Appliquer", "Aplicar", "Applica");
    let cancel_lbl = pick("Cancel", "Cancelar", "Abbrechen", "Annuler", "Cancelar", "Annulla");
    let bsz = 12.0 * scale;
    let bpad = (10.0 * scale) as i32;
    let aw = text.width(apply_lbl, bsz) as i32 + bpad * 2;
    let cw = text.width(cancel_lbl, bsz) as i32 + bpad * 2;
    // Keep the typography bar sleek & compact (omit verbose hint sentence when font controls are shown).
    let show_hint = size_label.is_none() && !hint.is_empty();
    let hw = if show_hint { text.width(hint, 11.5 * scale) as i32 } else { 0 };
    let bar_pad = (6.0 * scale) as i32;
    let bar_h = (34.0 * scale) as i32;
    let gap = (6.0 * scale) as i32;
    let sep_w = (12.0 * scale) as i32;
    let step_w = (26.0 * scale) as i32;
    let pill_w = size_label
        .map(|l| (text.width(l, bsz) as i32 + (26.0 * scale) as i32).max((64.0 * scale) as i32))
        .unwrap_or(0);
    let bold_w = (28.0 * scale) as i32;
    let typo_w = if size_label.is_some() {
        sep_w + step_w + pill_w + step_w + gap + bold_w
    } else {
        0
    };
    let bar_w = bar_pad * 2 + aw + gap + cw + typo_w + if hw > 0 { sep_w + hw + (4.0 * scale) as i32 } else { 0 };
    // Place below the box, or flip cleanly above the box if near the bottom of the viewport.
    let hy0 = if by1 + b + (6.0 * scale) as i32 + bar_h <= cv.h as i32 - 4 {
        by1 + b + (6.0 * scale) as i32
    } else {
        (by0 - b - (6.0 * scale) as i32 - bar_h).max(4)
    };
    let hx0 = (bx0 - b).clamp(4, (cv.w as i32 - bar_w - 4).max(4));
    let bar_rect = (hx0, hy0, hx0 + bar_w, hy0 + bar_h);

    cv.rrect_framed(
        hx0 as f32,
        hy0 as f32,
        (hx0 + bar_w) as f32,
        (hy0 + bar_h) as f32,
        9.0 * scale,
        SURFACE_DARK,
        BORDER,
    );

    let is_over = |r: IRect| {
        mouse.is_some_and(|(mx, my)| {
            let (ix, iy) = (mx as i32, my as i32);
            ix >= r.0 && ix < r.2 && iy >= r.1 && iy < r.3
        })
    };

    let btn_y0 = hy0 + (4.0 * scale) as i32;
    let btn_y1 = hy0 + bar_h - (4.0 * scale) as i32;
    let cy = (btn_y0 + btn_y1) as f32 * 0.5;
    let bbase = cy + bsz * 0.35;

    // Apply button
    let apply_rect = (hx0 + bar_pad, btn_y0, hx0 + bar_pad + aw, btn_y1);
    let apply_bg = if is_over(apply_rect) { 0x5E9BFF } else { ACCENT };
    cv.rrect(apply_rect.0 as f32, apply_rect.1 as f32, apply_rect.2 as f32, apply_rect.3 as f32, 6.0 * scale, apply_bg);
    text.draw(cv, (apply_rect.0 + bpad) as f32, bbase, apply_lbl, bsz, 0xFFFFFF);

    // Cancel button
    let cancel_rect = (apply_rect.2 + gap, btn_y0, apply_rect.2 + gap + cw, btn_y1);
    let cancel_bg = if is_over(cancel_rect) { HOVER } else { BUTTON };
    cv.rrect(cancel_rect.0 as f32, cancel_rect.1 as f32, cancel_rect.2 as f32, cancel_rect.3 as f32, 6.0 * scale, cancel_bg);
    text.draw(cv, (cancel_rect.0 + bpad) as f32, bbase, cancel_lbl, bsz, TEXT);

    let mut x = cancel_rect.2;
    let (mut smaller_rect, mut size_rect, mut bigger_rect, mut bold_rect) = (None, None, None, None);

    if let Some(lbl) = size_label {
        // Subtle vertical divider
        let sx = x + sep_w / 2;
        cv.fill(sx, hy0 + (7.0 * scale) as i32, sx + 1, hy0 + bar_h - (7.0 * scale) as i32, EDGE);
        x += sep_w;

        // Unified dark rounded stepper + clickable numeric size dropdown: [ − | 12 pt ▾ | + ]
        let grp_x0 = x;
        let grp_x1 = x + step_w + pill_w + step_w;
        let r_sm = (grp_x0, btn_y0, grp_x0 + step_w, btn_y1);
        let r_sz = (r_sm.2, btn_y0, r_sm.2 + pill_w, btn_y1);
        let r_bg = (r_sz.2, btn_y0, grp_x1, btn_y1);
        let over_sz = is_over(r_sz);

        cv.rrect_framed(
            grp_x0 as f32,
            btn_y0 as f32,
            grp_x1 as f32,
            btn_y1 as f32,
            6.0 * scale,
            0x14171D,
            if over_sz { 0x5B9BFF } else { 0x333947 },
        );

        // '−' stepper button
        if is_over(r_sm) {
            cv.rrect(
                r_sm.0 as f32 + 1.0,
                r_sm.1 as f32 + 1.0,
                r_sm.2 as f32,
                r_sm.3 as f32 - 1.0,
                5.0 * scale,
                HOVER,
            );
        }
        let sm_cx = (r_sm.0 + r_sm.2) as f32 * 0.5;
        let lw_s = (1.5 * scale).max(1.2);
        draw_stroke(cv, &[(sm_cx - 4.2 * scale, cy), (sm_cx + 4.2 * scale, cy)], lw_s, TEXT);
        // Inner vertical hairline
        cv.fill(r_sm.2, btn_y0 + (4.0 * scale) as i32, r_sm.2 + 1, btn_y1 - (4.0 * scale) as i32, 0x2B303B);

        // Numeric size readout + dropdown chevron ("12 pt ▾")
        if over_sz {
            cv.fill(r_sz.0 + 1, r_sz.1 + 1, r_sz.2, r_sz.3 - 1, 0x222733);
        }
        let chev_space = 11.0 * scale;
        let lw_txt = text.width(lbl, bsz);
        let content_w = lw_txt + chev_space;
        let tx = (r_sz.0 + r_sz.2) as f32 * 0.5 - content_w * 0.5;
        text.draw(cv, tx, bbase, lbl, bsz, if over_sz { 0xFFFFFF } else { TEXT });
        let chx = tx + lw_txt + 5.5 * scale;
        let ch_k = 2.6 * scale;
        draw_stroke(
            cv,
            &[(chx - ch_k, cy - ch_k * 0.35), (chx, cy + ch_k * 0.55), (chx + ch_k, cy - ch_k * 0.35)],
            (1.3 * scale).max(1.0),
            if over_sz { ACTIVE_ICON } else { DIM },
        );

        // Inner vertical hairline before '+'
        cv.fill(r_sz.2, btn_y0 + (4.0 * scale) as i32, r_sz.2 + 1, btn_y1 - (4.0 * scale) as i32, 0x2B303B);

        // '+' stepper button
        if is_over(r_bg) {
            cv.rrect(
                r_bg.0 as f32 + 1.0,
                r_bg.1 as f32 + 1.0,
                r_bg.2 as f32 - 1.0,
                r_bg.3 as f32 - 1.0,
                5.0 * scale,
                HOVER,
            );
        }
        let bg_cx = (r_bg.0 + r_bg.2) as f32 * 0.5;
        draw_stroke(cv, &[(bg_cx - 4.2 * scale, cy), (bg_cx + 4.2 * scale, cy)], lw_s, TEXT);
        draw_stroke(cv, &[(bg_cx, cy - 4.2 * scale), (bg_cx, cy + 4.2 * scale)], lw_s, TEXT);

        smaller_rect = Some(r_sm);
        size_rect = Some(r_sz);
        bigger_rect = Some(r_bg);

        // Bold 'B' toggle button
        let r_bd = (grp_x1 + gap, btn_y0, grp_x1 + gap + bold_w, btn_y1);
        let over_bd = is_over(r_bd);
        if bold_on {
            cv.rrect_framed(
                r_bd.0 as f32,
                r_bd.1 as f32,
                r_bd.2 as f32,
                r_bd.3 as f32,
                6.0 * scale,
                ACTIVE_BG,
                ACTIVE_BORDER,
            );
        } else {
            cv.rrect_framed(
                r_bd.0 as f32,
                r_bd.1 as f32,
                r_bd.2 as f32,
                r_bd.3 as f32,
                6.0 * scale,
                if over_bd { HOVER } else { BUTTON },
                0x333947,
            );
        }
        let bc = if bold_on { ACTIVE_ICON } else { TEXT };
        let bw_txt = text.width("B", bsz);
        let btx = (r_bd.0 + r_bd.2) as f32 * 0.5 - bw_txt * 0.5 - 0.4 * scale;
        text.draw(cv, btx, bbase, "B", bsz, bc);
        text.draw(cv, btx + (0.9 * scale).max(1.0), bbase, "B", bsz, bc);
        bold_rect = Some(r_bd);
        x = r_bd.2;
    }

    if hw > 0 {
        let sx = x + sep_w / 2;
        cv.fill(sx, hy0 + (7.0 * scale) as i32, sx + 1, hy0 + bar_h - (7.0 * scale) as i32, EDGE);
        text.draw(cv, (x + sep_w) as f32, bbase, hint, 11.5 * scale, DIM);
    }

    EditorBox {
        rect: (bx0 - b, by0 - b, bx1 + b, by1 + b),
        bar_rect,
        x: x0 + pad,
        top: first_base - size * 0.85 - (lead - size) / 2.0,
        size,
        lead,
        apply_rect,
        cancel_rect,
        smaller_rect,
        size_rect,
        bigger_rect,
        bold_rect,
    }
}

/// Interactive hit results for the floating Text style bar (shown when `Tool::AddText` is armed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextStyleHit {
    Smaller,
    SizeMenu,
    Bigger,
    Bold,
}

/// Rendered floating typography bar shown at the top of the viewport while `AddText` is armed.
pub struct TextStyleBar {
    pub rect: IRect,
    size_rect: IRect,
    items: Vec<(TextStyleHit, IRect)>,
}

impl TextStyleBar {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as i32, y as i32);
        x >= self.rect.0 && x < self.rect.2 && y >= self.rect.1 && y < self.rect.3
    }

    pub fn size_rect(&self) -> IRect {
        self.size_rect
    }

    pub fn hit(&self, x: f64, y: f64) -> Option<TextStyleHit> {
        let (x, y) = (x as i32, y as i32);
        self.items
            .iter()
            .find(|(_, r)| x >= r.0 && x < r.2 && y >= r.1 && y < r.3)
            .map(|(h, _)| *h)
    }
}

/// Draws the floating typography bar (`Text  [ − | 12 pt ▾ | + ]  [ B ]`) centered at
/// the top of the viewport while `Tool::AddText` is armed before placing a text box.
pub fn draw_text_style_bar(
    cv: &mut Canvas,
    text: &mut Text,
    size_label: &str,
    bold_on: bool,
    mouse: Option<(f64, f64)>,
    scale: f32,
) -> TextStyleBar {
    use crate::i18n::pick;
    let lbl_head = pick("Text", "Texto", "Text", "Texte", "Texto", "Testo");
    let fsz = 12.0 * scale;
    let pad = (10.0 * scale) as i32;
    let gap = (8.0 * scale) as i32;
    let head_w = text.width(lbl_head, fsz) as i32;
    let step_w = (26.0 * scale) as i32;
    let pill_w = (text.width(size_label, fsz) as i32 + (26.0 * scale) as i32).max((64.0 * scale) as i32);
    let bold_w = (28.0 * scale) as i32;
    let h = (36.0 * scale) as i32;
    let w = pad * 2 + head_w + gap + step_w + pill_w + step_w + gap + bold_w;
    let x0 = ((cv.w as i32 - w) / 2).max(8);
    let y0 = (10.0 * scale) as i32;
    let rect = (x0, y0, x0 + w, y0 + h);

    cv.rrect_framed(x0 as f32, y0 as f32, (x0 + w) as f32, (y0 + h) as f32, 10.0 * scale, SURFACE_DARK, BORDER);

    let is_over = |r: IRect| {
        mouse.is_some_and(|(mx, my)| {
            let (ix, iy) = (mx as i32, my as i32);
            ix >= r.0 && ix < r.2 && iy >= r.1 && iy < r.3
        })
    };

    let by0 = y0 + (5.0 * scale) as i32;
    let by1 = y0 + h - (5.0 * scale) as i32;
    let cy = (by0 + by1) as f32 * 0.5;
    let base = cy + fsz * 0.35;

    let mut x = x0 + pad;
    text.draw(cv, x as f32, base, lbl_head, fsz, DIM);
    x += head_w + gap;

    let grp_x0 = x;
    let grp_x1 = x + step_w + pill_w + step_w;
    let r_sm = (grp_x0, by0, grp_x0 + step_w, by1);
    let r_sz = (r_sm.2, by0, r_sm.2 + pill_w, by1);
    let r_bg = (r_sz.2, by0, grp_x1, by1);
    let over_sz = is_over(r_sz);

    cv.rrect_framed(
        grp_x0 as f32,
        by0 as f32,
        grp_x1 as f32,
        by1 as f32,
        6.0 * scale,
        0x14171D,
        if over_sz { 0x5B9BFF } else { 0x333947 },
    );

    let lw_s = (1.5 * scale).max(1.2);
    if is_over(r_sm) {
        cv.rrect(r_sm.0 as f32 + 1.0, r_sm.1 as f32 + 1.0, r_sm.2 as f32, r_sm.3 as f32 - 1.0, 5.0 * scale, HOVER);
    }
    let sm_cx = (r_sm.0 + r_sm.2) as f32 * 0.5;
    draw_stroke(cv, &[(sm_cx - 4.2 * scale, cy), (sm_cx + 4.2 * scale, cy)], lw_s, TEXT);
    cv.fill(r_sm.2, by0 + (4.0 * scale) as i32, r_sm.2 + 1, by1 - (4.0 * scale) as i32, 0x2B303B);

    if over_sz {
        cv.fill(r_sz.0 + 1, r_sz.1 + 1, r_sz.2, r_sz.3 - 1, 0x222733);
    }
    let chev_space = 11.0 * scale;
    let lw_txt = text.width(size_label, fsz);
    let tx = (r_sz.0 + r_sz.2) as f32 * 0.5 - (lw_txt + chev_space) * 0.5;
    text.draw(cv, tx, base, size_label, fsz, if over_sz { 0xFFFFFF } else { TEXT });
    let chx = tx + lw_txt + 5.5 * scale;
    let ch_k = 2.6 * scale;
    draw_stroke(
        cv,
        &[(chx - ch_k, cy - ch_k * 0.35), (chx, cy + ch_k * 0.55), (chx + ch_k, cy - ch_k * 0.35)],
        (1.3 * scale).max(1.0),
        if over_sz { ACTIVE_ICON } else { DIM },
    );
    cv.fill(r_sz.2, by0 + (4.0 * scale) as i32, r_sz.2 + 1, by1 - (4.0 * scale) as i32, 0x2B303B);

    if is_over(r_bg) {
        cv.rrect(r_bg.0 as f32 + 1.0, r_bg.1 as f32 + 1.0, r_bg.2 as f32 - 1.0, r_bg.3 as f32 - 1.0, 5.0 * scale, HOVER);
    }
    let bg_cx = (r_bg.0 + r_bg.2) as f32 * 0.5;
    draw_stroke(cv, &[(bg_cx - 4.2 * scale, cy), (bg_cx + 4.2 * scale, cy)], lw_s, TEXT);
    draw_stroke(cv, &[(bg_cx, cy - 4.2 * scale), (bg_cx, cy + 4.2 * scale)], lw_s, TEXT);

    let r_bd = (grp_x1 + gap, by0, grp_x1 + gap + bold_w, by1);
    if bold_on {
        cv.rrect_framed(r_bd.0 as f32, r_bd.1 as f32, r_bd.2 as f32, r_bd.3 as f32, 6.0 * scale, ACTIVE_BG, ACTIVE_BORDER);
    } else {
        cv.rrect_framed(
            r_bd.0 as f32,
            r_bd.1 as f32,
            r_bd.2 as f32,
            r_bd.3 as f32,
            6.0 * scale,
            if is_over(r_bd) { HOVER } else { BUTTON },
            0x333947,
        );
    }
    let bc = if bold_on { ACTIVE_ICON } else { TEXT };
    let bw_txt = text.width("B", fsz);
    let btx = (r_bd.0 + r_bd.2) as f32 * 0.5 - bw_txt * 0.5 - 0.4 * scale;
    text.draw(cv, btx, base, "B", fsz, bc);
    text.draw(cv, btx + (0.9 * scale).max(1.0), base, "B", fsz, bc);

    TextStyleBar {
        rect,
        size_rect: r_sz,
        items: vec![
            (TextStyleHit::Smaller, r_sm),
            (TextStyleHit::SizeMenu, r_sz),
            (TextStyleHit::Bigger, r_bg),
            (TextStyleHit::Bold, r_bd),
        ],
    }
}

// ----------------------------------------------------------------------
// Barra de herramientas
// ----------------------------------------------------------------------

/// Botones de la barra de herramientas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Thumbs,
    Open,
    Save,
    Undo,
    PrevPage,
    PageField,
    NextPage,
    ZoomOut,
    ZoomIn,
    FitPage,
    FitWidth,
    AddText,
    EditText,
    Sign,
    Image,
    Highlight,
    Underline,
    StrikeOut,
    Note,
    Pen,
    Rect,
    Ellipse,
    Arrow,
    Cover,
    Measure,
    MeasureList,
    Outlines,
    RotateCcw,
    RotateCw,
    SplitView,
    Spread,
    PageTheme,
    Print,
    Reload,
    Search,
    Layers,
    Settings,
    Overflow,
}

impl Tool {
    fn tip(self) -> &'static str {
        use crate::i18n::pick;
        #[cfg(target_os = "macos")]
        return match self {
            Tool::Thumbs => pick("Page thumbnails", "Miniaturas de las páginas", "Seitenminiaturen", "Miniatures des pages", "Miniaturas das páginas", "Miniature delle pagine"),
            Tool::Open => pick("Open… (Cmd+O)", "Abrir… (Cmd+O)", "Öffnen… (Cmd+O)", "Ouvrir… (Cmd+O)", "Abrir… (Cmd+O)", "Apri… (Cmd+O)"),
            Tool::Save => pick("Save (Cmd+S) · Save As: Cmd+Shift+S", "Guardar (Cmd+S) · Guardar como: Cmd+Mayús+S", "Speichern (Cmd+S) · Speichern unter: Cmd+Umschalt+S", "Enregistrer (Cmd+S) · Enregistrer sous : Cmd+Maj+S", "Salvar (Cmd+S) · Salvar como: Cmd+Shift+S", "Salva (Cmd+S) · Salva con nome: Cmd+Maiusc+S"),
            Tool::Undo => pick("Undo (Cmd+Z)", "Deshacer (Cmd+Z)", "Rückgängig (Cmd+Z)", "Annuler (Cmd+Z)", "Desfazer (Cmd+Z)", "Annulla (Cmd+Z)"),
            Tool::PrevPage => pick("Previous page (Page Up)", "Página anterior (RePág)", "Vorherige Seite (Bild↑)", "Page précédente (Pg. préc.)", "Página anterior (Page Up)", "Pagina precedente (Pag↑)"),
            Tool::PageField => pick("Go to page: type number and press Enter", "Ir a una página: escribe el número y pulsa Intro", "Zur Seite gehen: Nummer eingeben und Eingabe drücken", "Aller à la page : saisir le numéro puis Entrée", "Ir para página: digite o número e pressione Enter", "Vai a pagina: digita il numero e premi Invio"),
            Tool::NextPage => pick("Next page (Page Down)", "Página siguiente (AvPág)", "Nächste Seite (Bild↓)", "Page suivante (Pg. suiv.)", "Próxima página (Page Down)", "Pagina successiva (Pag↓)"),
            Tool::ZoomOut => pick("Zoom out (Cmd + −)", "Alejar (Cmd + −)", "Verkleinern (Cmd + −)", "Zoom arrière (Cmd + −)", "Diminuir zoom (Cmd + −)", "Riduci zoom (Cmd + −)"),
            Tool::ZoomIn => pick("Zoom in (Cmd + +)", "Acercar (Cmd + +)", "Vergrößern (Cmd + +)", "Zoom avant (Cmd + +)", "Aumentar zoom (Cmd + +)", "Aumenta zoom (Cmd + +)"),
            Tool::FitPage => pick("Fit page (Cmd+0)", "Página entera (Cmd+0)", "Ganze Seite (Cmd+0)", "Page entière (Cmd+0)", "Ajustar à página (Cmd+0)", "Adatta alla pagina (Cmd+0)"),
            Tool::FitWidth => pick("Fit width (Cmd+2)", "Ancho de página (Cmd+2)", "Seitenbreite (Cmd+2)", "Largeur de page (Cmd+2)", "Ajustar à largura (Cmd+2)", "Adatta larghezza (Cmd+2)"),
            Tool::AddText => pick("Add text on page", "Escribir texto en la página", "Text auf der Seite einfügen", "Ajouter du texte sur la page", "Adicionar texto na página", "Aggiungi testo sulla pagina"),
            Tool::EditText => pick("Edit existing PDF text (click any line)", "Editar texto existente del PDF (clic en una línea)", "Vorhandenen PDF-Text bearbeiten (Zeile anklicken)", "Modifier le texte PDF existant (cliquer une ligne)", "Editar texto existente do PDF (clique numa linha)", "Modifica testo PDF esistente (clic su una riga)"),
            Tool::Sign => pick("Sign (draw or import image)", "Firmar (dibujar o importar imagen)", "Unterschreiben (zeichnen oder Bild importieren)", "Signer (dessiner ou importer une image)", "Assinar (desenhar ou importar imagem)", "Firma (disegna o importa immagine)"),
            Tool::Image => pick("Insert image (PNG / JPEG)", "Insertar imagen (PNG / JPEG)", "Bild einfügen (PNG / JPEG)", "Insérer une image (PNG / JPEG)", "Inserir imagem (PNG / JPEG)", "Inserisci immagine (PNG / JPEG)"),
            Tool::Highlight => pick("Highlight: drag over text or draw freehand on scanned PDFs (Shift: straight)", "Resaltar: arrastra sobre texto o a mano alzada en PDFs escaneados (Mayús: recto)", "Hervorheben: über Text ziehen oder frei auf Scans zeichnen (Umschalt: gerade)", "Surligner : glisser sur le texte ou à main levée sur les scans (Maj : droit)", "Destacar: arraste sobre texto ou à mão livre em PDFs digitalizados (Shift: reto)", "Evidenzia: trascina sul testo o a mano libera su PDF scansionati (Maiusc: dritto)"),
            Tool::Underline => pick("Underline: drag over text", "Subrayar: arrastra sobre texto", "Unterstreichen: über Text ziehen", "Souligner : glisser sur le texte", "Sublinhar: arraste sobre texto", "Sottolinea: trascina sul testo"),
            Tool::StrikeOut => pick("Strikethrough: drag over text", "Tachar: arrastra sobre texto", "Durchstreichen: über Text ziehen", "Barrer : glisser sur le texte", "Riscar: arraste sobre texto", "Barrato: trascina sul testo"),
            Tool::Note => pick("Sticky note: click on page and type", "Nota adhesiva: clic en la página y escribe", "Notiz: auf die Seite klicken und schreiben", "Note : cliquez sur la page et écrivez", "Nota adesiva: clique na página e digite", "Nota: fai clic sulla pagina e scrivi"),
            Tool::Pen => pick("Freehand ink (Esc to finish)", "Dibujar a mano alzada (Esc para terminar)", "Freihand zeichnen (Esc zum Beenden)", "Dessin à main levée (Échap pour terminer)", "Desenhar à mão livre (Esc para concluir)", "Disegno a mano libera (Esc per terminare)"),
            Tool::Rect => pick("Rectangle: drag on page", "Rectángulo: arrastra sobre la página", "Rechteck: auf der Seite ziehen", "Rectangle : glisser sur la page", "Retângulo: arraste sobre a página", "Rettangolo: trascina sulla pagina"),
            Tool::Ellipse => pick("Ellipse: drag on page", "Elipse: arrastra sobre la página", "Ellipse: auf der Seite ziehen", "Ellipse : glisser sur la page", "Elipse: arraste sobre a página", "Ellisse: trascina sulla pagina"),
            Tool::Arrow => pick("Arrow: drag from start to tip", "Flecha: arrastra desde el origen hasta la punta", "Pfeil: vom Start zur Spitze ziehen", "Flèche : glisser du début à la pointe", "Seta: arraste do início até a ponta", "Freccia: trascina dall'origine alla punta"),
            Tool::Cover => pick("Whiteout rectangle (drag). Note: underlying PDF content remains", "Tapar con un rectángulo blanco (arrastra). Ojo: lo de debajo sigue en el PDF", "Weißes Abdeckrechteck (ziehen). Hinweis: Inhalt darunter bleibt im PDF", "Masque blanc (glisser). Attention : le contenu dessous reste dans le PDF", "Cobrir com retângulo branco (arraste). Aviso: o conteúdo abaixo permanece no PDF", "Rettangolo coprente bianco (trascina). Nota: il contenuto sottostante resta nel PDF"),
            Tool::Measure => pick("Measure: distance, polyline, area, perimeter, count or calibrate scale", "Medir: distancia, tramos, área, perímetro, contar o calibrar la escala", "Messen: Strecke, Linienzug, Fläche, Umfang, Zählen oder Maßstab kalibrieren", "Mesurer : distance, polyligne, aire, périmètre, compter ou calibrer l'échelle", "Medir: distância, trechos, área, perímetro, contar ou calibrar escala", "Misura: distanza, polilinea, area, perimetro, conta o calibra scala"),
            Tool::Outlines => pick("Table of contents / Bookmarks (Cmd+B)", "Índice / Marcadores (Cmd+B)", "Inhaltsverzeichnis / Lesezeichen (Cmd+B)", "Table des matières / Signets (Cmd+B)", "Índice / Marcadores (Cmd+B)", "Indice / Segnalibri (Cmd+B)"),
            Tool::RotateCcw => pick("Rotate page 90° CCW (Shift+R / Cmd+[)", "Girar página 90° izquierda (Mayús+R / Cmd+[)", "Seite 90° gegen Uhrzeigersinn drehen (Umschalt+R / Cmd+[)", "Pivoter la page 90° antihoraire (Maj+R / Cmd+[)", "Girar página 90° anti-horário (Shift+R / Cmd+[)", "Ruota pagina 90° antiorario (Maiusc+R / Cmd+[)"),
            Tool::RotateCw => pick("Rotate page 90° CW (R / Cmd+])", "Girar página 90° derecha (R / Cmd+])", "Seite 90° im Uhrzeigersinn drehen (R / Cmd+])", "Pivoter la page 90° horaire (R / Cmd+])", "Girar página 90° horário (R / Cmd+])", "Ruota pagina 90° orario (R / Cmd+])"),
            Tool::SplitView => pick("Split view: Off / Side-by-side / Stacked (Cmd+\\ · Shift+Click link opens in other pane)", "Vista dividida: No / Lado a lado / Arriba-abajo (Cmd+\\ · Mayús+Clic en enlace abre en el otro panel)", "Geteilte Ansicht: Aus / Nebeneinander / Übereinander (Cmd+\\ · Umschalt+Klick auf Link im anderen Bereich)", "Vue partagée : Non / Côte à côte / Empilée (Cmd+\\ · Maj+Clic lien dans l'autre volet)", "Vista dividida: Não / Lado a lado / Empilhada (Cmd+\\ · Shift+Clique link abre no outro painel)", "Vista divisa: No / Affiancata / Impilata (Cmd+\\ · Maiusc+Clic link nell'altro pannello)"),
            Tool::Spread => pick("Page layout: Single / 2-page / Book (Cmd+3)", "Vista: 1 página / 2 páginas / Libro (Cmd+3)", "Seitenlayout: Einzeln / 2 Seiten / Buch (Cmd+3)", "Affichage : 1 page / 2 pages / Livre (Cmd+3)", "Layout: 1 página / 2 páginas / Livro (Cmd+3)", "Layout: 1 pagina / 2 pagine / Libro (Cmd+3)"),
            Tool::PageTheme => pick("Reading theme: Normal / Sepia / Dark (Alt+D)", "Modo lectura: Normal / Sepia / Oscuro (Alt+D)", "Lesemodus: Normal / Sepia / Dunkel (Alt+D)", "Mode lecture : Normal / Sépia / Sombre (Alt+D)", "Modo leitura: Normal / Sépia / Escuro (Alt+D)", "Modalità lettura: Normale / Seppia / Scuro (Alt+D)"),
            Tool::Print => pick("Print (Cmd+P)", "Imprimir (Cmd+P)", "Drucken (Cmd+P)", "Imprimer (Cmd+P)", "Imprimir (Cmd+P)", "Stampa (Cmd+P)"),
            Tool::Reload => pick("Reload from disk (Cmd+R · auto-reloads on external edits)", "Recargar desde disco (Cmd+R · recarga automática)", "Von Festplatte neu laden (Cmd+R · lädt automatisch neu)", "Recharger depuis le disque (Cmd+R · rechargement auto)", "Recarregar do disco (Cmd+R · recarrega automaticamente)", "Ricarica dal disco (Cmd+R · ricarica automatica)"),
            Tool::Search => pick("Search (Cmd+F)", "Buscar (Cmd+F)", "Suchen (Cmd+F)", "Rechercher (Cmd+F)", "Pesquisar (Cmd+F)", "Cerca (Cmd+F)"),
            Tool::MeasureList => pick("Measure list: groups, totals & Excel CSV export (M)", "Lista de medidas: grupos, totales y exportar a Excel (M)", "Messliste: Gruppen, Summen & Excel-CSV-Export (M)", "Liste des mesures : groupes, totaux et export Excel CSV (M)", "Lista de medidas: grupos, totais e exportar CSV para Excel (M)", "Elenco misure: gruppi, totali ed esportazione CSV Excel (M)"),
            Tool::Layers => pick("Layers (L)", "Capas (L)", "Ebenen (L)", "Calques (L)", "Camadas (L)", "Livelli (L)"),
            Tool::Settings => pick("Settings & Language", "Ajustes e idioma", "Einstellungen & Sprache", "Paramètres et langue", "Configurações e idioma", "Impostazioni e lingua"),
            Tool::Overflow => pick("More tools", "Más herramientas", "Weitere Werkzeuge", "Plus d'outils", "Mais ferramentas", "Altri strumenti"),
        };
        #[cfg(not(target_os = "macos"))]
        match self {
            Tool::Thumbs => pick("Page thumbnails", "Miniaturas de las páginas", "Seitenminiaturen", "Miniatures des pages", "Miniaturas das páginas", "Miniature delle pagine"),
            Tool::Open => pick("Open… (Ctrl+O)", "Abrir… (Ctrl+O)", "Öffnen… (Strg+O)", "Ouvrir… (Ctrl+O)", "Abrir… (Ctrl+O)", "Apri… (Ctrl+O)"),
            Tool::Save => pick("Save (Ctrl+S) · Save As: Ctrl+Shift+S", "Guardar (Ctrl+S) · Guardar como: Ctrl+Mayús+S", "Speichern (Strg+S) · Speichern unter: Strg+Umschalt+S", "Enregistrer (Ctrl+S) · Enregistrer sous : Ctrl+Maj+S", "Salvar (Ctrl+S) · Salvar como: Ctrl+Shift+S", "Salva (Ctrl+S) · Salva con nome: Ctrl+Maiusc+S"),
            Tool::Undo => pick("Undo (Ctrl+Z)", "Deshacer (Ctrl+Z)", "Rückgängig (Strg+Z)", "Annuler (Ctrl+Z)", "Desfazer (Ctrl+Z)", "Annulla (Ctrl+Z)"),
            Tool::PrevPage => pick("Previous page (Page Up)", "Página anterior (RePág)", "Vorherige Seite (Bild↑)", "Page précédente (Pg. préc.)", "Página anterior (Page Up)", "Pagina precedente (Pag↑)"),
            Tool::PageField => pick("Go to page: type number and press Enter", "Ir a una página: escribe el número y pulsa Intro", "Zur Seite gehen: Nummer eingeben und Eingabe drücken", "Aller à la page : saisir le numéro puis Entrée", "Ir para página: digite o número e pressione Enter", "Vai a pagina: digita il numero e premi Invio"),
            Tool::NextPage => pick("Next page (Page Down)", "Página siguiente (AvPág)", "Nächste Seite (Bild↓)", "Page suivante (Pg. suiv.)", "Próxima página (Page Down)", "Pagina successiva (Pag↓)"),
            Tool::ZoomOut => pick("Zoom out (Ctrl + −)", "Alejar (Ctrl + −)", "Verkleinern (Strg + −)", "Zoom arrière (Ctrl + −)", "Diminuir zoom (Ctrl + −)", "Riduci zoom (Ctrl + −)"),
            Tool::ZoomIn => pick("Zoom in (Ctrl + +)", "Acercar (Ctrl + +)", "Vergrößern (Strg + +)", "Zoom avant (Ctrl + +)", "Aumentar zoom (Ctrl + +)", "Aumenta zoom (Ctrl + +)"),
            Tool::FitPage => pick("Fit page (Ctrl+0)", "Página entera (Ctrl+0)", "Ganze Seite (Strg+0)", "Page entière (Ctrl+0)", "Ajustar à página (Ctrl+0)", "Adatta alla pagina (Ctrl+0)"),
            Tool::FitWidth => pick("Fit width (Ctrl+2)", "Ancho de página (Ctrl+2)", "Seitenbreite (Strg+2)", "Largeur de page (Ctrl+2)", "Ajustar à largura (Ctrl+2)", "Adatta larghezza (Ctrl+2)"),
            Tool::AddText => pick("Add text on page", "Escribir texto en la página", "Text auf der Seite einfügen", "Ajouter du texte sur la page", "Adicionar texto na página", "Aggiungi testo sulla pagina"),
            Tool::EditText => pick("Edit existing PDF text (click any line)", "Editar texto existente del PDF (clic en una línea)", "Vorhandenen PDF-Text bearbeiten (Zeile anklicken)", "Modifier le texte PDF existant (cliquer une ligne)", "Editar texto existente do PDF (clique numa linha)", "Modifica testo PDF esistente (clic su una riga)"),
            Tool::Sign => pick("Sign (draw or import image)", "Firmar (dibujar o importar imagen)", "Unterschreiben (zeichnen oder Bild importieren)", "Signer (dessiner ou importer une image)", "Assinar (desenhar ou importar imagem)", "Firma (disegna o importa immagine)"),
            Tool::Image => pick("Insert image (PNG / JPEG)", "Insertar imagen (PNG / JPEG)", "Bild einfügen (PNG / JPEG)", "Insérer une image (PNG / JPEG)", "Inserir imagem (PNG / JPEG)", "Inserisci immagine (PNG / JPEG)"),
            Tool::Highlight => pick("Highlight: drag over text or draw freehand on scanned PDFs (Shift: straight)", "Resaltar: arrastra sobre texto o a mano alzada en PDFs escaneados (Mayús: recto)", "Hervorheben: über Text ziehen oder frei auf Scans zeichnen (Umschalt: gerade)", "Surligner : glisser sur le texte ou à main levée sur les scans (Maj : droit)", "Destacar: arraste sobre texto ou à mão livre em PDFs digitalizados (Shift: reto)", "Evidenzia: trascina sul testo o a mano libera su PDF scansionati (Maiusc: dritto)"),
            Tool::Underline => pick("Underline: drag over text", "Subrayar: arrastra sobre texto", "Unterstreichen: über Text ziehen", "Souligner : glisser sur le texte", "Sublinhar: arraste sobre texto", "Sottolinea: trascina sul testo"),
            Tool::StrikeOut => pick("Strikethrough: drag over text", "Tachar: arrastra sobre texto", "Durchstreichen: über Text ziehen", "Barrer : glisser sur le texte", "Riscar: arraste sobre texto", "Barrato: trascina sul testo"),
            Tool::Note => pick("Sticky note: click on page and type", "Nota adhesiva: clic en la página y escribe", "Notiz: auf die Seite klicken und schreiben", "Note : cliquez sur la page et écrivez", "Nota adesiva: clique na página e digite", "Nota: fai clic sulla pagina e scrivi"),
            Tool::Pen => pick("Freehand ink (Esc to finish)", "Dibujar a mano alzada (Esc para terminar)", "Freihand zeichnen (Esc zum Beenden)", "Dessin à main levée (Échap pour terminer)", "Desenhar à mão livre (Esc para concluir)", "Disegno a mano libera (Esc per terminare)"),
            Tool::Rect => pick("Rectangle: drag on page", "Rectángulo: arrastra sobre la página", "Rechteck: auf der Seite ziehen", "Rectangle : glisser sur la page", "Retângulo: arraste sobre a página", "Rettangolo: trascina sulla pagina"),
            Tool::Ellipse => pick("Ellipse: drag on page", "Elipse: arrastra sobre la página", "Ellipse: auf der Seite ziehen", "Ellipse : glisser sur la page", "Elipse: arraste sobre a página", "Ellisse: trascina sulla pagina"),
            Tool::Arrow => pick("Arrow: drag from start to tip", "Flecha: arrastra desde el origen hasta la punta", "Pfeil: vom Start zur Spitze ziehen", "Flèche : glisser du début à la pointe", "Seta: arraste do início até a ponta", "Freccia: trascina dall'origine alla punta"),
            Tool::Cover => pick("Whiteout rectangle (drag). Note: underlying PDF content remains", "Tapar con un rectángulo blanco (arrastra). Ojo: lo de debajo sigue en el PDF", "Weißes Abdeckrechteck (ziehen). Hinweis: Inhalt darunter bleibt im PDF", "Masque blanc (glisser). Attention : le contenu dessous reste dans le PDF", "Cobrir com retângulo branco (arraste). Aviso: o conteúdo abaixo permanece no PDF", "Rettangolo coprente bianco (trascina). Nota: il contenuto sottostante resta nel PDF"),
            Tool::Measure => pick("Measure: distance, polyline, area, perimeter, count or calibrate scale", "Medir: distancia, tramos, área, perímetro, contar o calibrar la escala", "Messen: Strecke, Linienzug, Fläche, Umfang, Zählen oder Maßstab kalibrieren", "Mesurer : distance, polyligne, aire, périmètre, compter ou calibrer l'échelle", "Medir: distância, trechos, área, perímetro, contar ou calibrar escala", "Misura: distanza, polilinea, area, perimetro, conta o calibra scala"),
            Tool::Outlines => pick("Table of contents / Bookmarks (Ctrl+B)", "Índice / Marcadores (Ctrl+B)", "Inhaltsverzeichnis / Lesezeichen (Strg+B)", "Table des matières / Signets (Ctrl+B)", "Índice / Marcadores (Ctrl+B)", "Indice / Segnalibri (Ctrl+B)"),
            Tool::RotateCcw => pick("Rotate page 90° CCW (Shift+R / Ctrl+[)", "Girar página 90° izquierda (Mayús+R / Ctrl+[)", "Seite 90° gegen Uhrzeigersinn drehen (Umschalt+R / Strg+[)", "Pivoter la page 90° antihoraire (Maj+R / Ctrl+[)", "Girar página 90° anti-horário (Shift+R / Ctrl+[)", "Ruota pagina 90° antiorario (Maiusc+R / Ctrl+[)"),
            Tool::RotateCw => pick("Rotate page 90° CW (R / Ctrl+])", "Girar página 90° derecha (R / Ctrl+])", "Seite 90° im Uhrzeigersinn drehen (R / Strg+])", "Pivoter la page 90° horaire (R / Ctrl+])", "Girar página 90° horário (R / Ctrl+])", "Ruota pagina 90° orario (R / Ctrl+])"),
            Tool::SplitView => pick("Split view: Off / Side-by-side / Stacked (Ctrl+\\ · Shift+Click link opens in other pane)", "Vista dividida: No / Lado a lado / Arriba-abajo (Ctrl+\\ · Mayús+Clic en enlace abre en el otro panel)", "Geteilte Ansicht: Aus / Nebeneinander / Übereinander (Strg+\\ · Umschalt+Klick auf Link im anderen Bereich)", "Vue partagée : Non / Côte à côte / Empilée (Ctrl+\\ · Maj+Clic lien dans l'autre volet)", "Vista dividida: Não / Lado a lado / Empilhada (Ctrl+\\ · Shift+Clique link abre no outro painel)", "Vista divisa: No / Affiancata / Impilata (Ctrl+\\ · Maiusc+Clic link nell'altro pannello)"),
            Tool::Spread => pick("Page layout: Single / 2-page / Book (Ctrl+3)", "Vista: 1 página / 2 páginas / Libro (Ctrl+3)", "Seitenlayout: Einzeln / 2 Seiten / Buch (Strg+3)", "Affichage : 1 page / 2 pages / Livre (Ctrl+3)", "Layout: 1 página / 2 páginas / Livro (Ctrl+3)", "Layout: 1 pagina / 2 pagine / Libro (Ctrl+3)"),
            Tool::PageTheme => pick("Reading theme: Normal / Sepia / Dark (Alt+D)", "Modo lectura: Normal / Sepia / Oscuro (Alt+D)", "Lesemodus: Normal / Sepia / Dunkel (Alt+D)", "Mode lecture : Normal / Sépia / Sombre (Alt+D)", "Modo leitura: Normal / Sépia / Escuro (Alt+D)", "Modalità lettura: Normale / Seppia / Scuro (Alt+D)"),
            Tool::Print => pick("Print (Ctrl+P)", "Imprimir (Ctrl+P)", "Drucken (Strg+P)", "Imprimer (Ctrl+P)", "Imprimir (Ctrl+P)", "Stampa (Ctrl+P)"),
            Tool::Reload => pick("Reload from disk (F5 / Ctrl+R · auto-reloads on external edits)", "Recargar desde disco (F5 / Ctrl+R · recarga automática)", "Von Festplatte neu laden (F5 / Strg+R · lädt automatisch neu)", "Recharger depuis le disque (F5 / Ctrl+R · rechargement auto)", "Recarregar do disco (F5 / Ctrl+R · recarrega automaticamente)", "Ricarica dal disco (F5 / Ctrl+R · ricarica automatica)"),
            Tool::Search => pick("Search (Ctrl+F)", "Buscar (Ctrl+F)", "Suchen (Strg+F)", "Rechercher (Ctrl+F)", "Pesquisar (Ctrl+F)", "Cerca (Ctrl+F)"),
            Tool::MeasureList => pick("Measure list: groups, totals & Excel CSV export (M)", "Lista de medidas: grupos, totales y exportar a Excel (M)", "Messliste: Gruppen, Summen & Excel-CSV-Export (M)", "Liste des mesures : groupes, totaux et export Excel CSV (M)", "Lista de medidas: grupos, totais e exportar CSV para Excel (M)", "Elenco misure: gruppi, totali ed esportazione CSV Excel (M)"),
            Tool::Layers => pick("Layers (L)", "Capas (L)", "Ebenen (L)", "Calques (L)", "Camadas (L)", "Livelli (L)"),
            Tool::Settings => pick("Settings & Language", "Ajustes e idioma", "Einstellungen & Sprache", "Paramètres et langue", "Configurações e idioma", "Impostazioni e lingua"),
            Tool::Overflow => pick("More tools", "Más herramientas", "Weitere Werkzeuge", "Plus d'outils", "Mais ferramentas", "Altri strumenti"),
        }
    }

    /// Short localized menu label used in the responsive overflow menu.
    pub fn label(self) -> &'static str {
        use crate::i18n::pick;
        match self {
            Tool::Thumbs => pick("Page thumbnails", "Miniaturas", "Seitenminiaturen", "Miniatures", "Miniaturas", "Miniature"),
            Tool::Open => pick("Open…", "Abrir…", "Öffnen…", "Ouvrir…", "Abrir…", "Apri…"),
            Tool::Save => pick("Save", "Guardar", "Speichern", "Enregistrer", "Salvar", "Salva"),
            Tool::Undo => pick("Undo", "Deshacer", "Rückgängig", "Annuler", "Desfazer", "Annulla"),
            Tool::PrevPage => pick("Previous page", "Página anterior", "Vorherige Seite", "Page précédente", "Página anterior", "Pagina precedente"),
            Tool::PageField => pick("Go to page…", "Ir a página…", "Zur Seite…", "Aller à la page…", "Ir para página…", "Vai a pagina…"),
            Tool::NextPage => pick("Next page", "Página siguiente", "Nächste Seite", "Page suivante", "Próxima página", "Pagina successiva"),
            Tool::ZoomOut => pick("Zoom out", "Alejar", "Verkleinern", "Zoom arrière", "Diminuir zoom", "Riduci zoom"),
            Tool::ZoomIn => pick("Zoom in", "Acercar", "Vergrößern", "Zoom avant", "Aumentar zoom", "Aumenta zoom"),
            Tool::FitPage => pick("Fit page", "Página entera", "Ganze Seite", "Page entière", "Ajustar à página", "Adatta alla pagina"),
            Tool::FitWidth => pick("Fit width", "Ancho de página", "Seitenbreite", "Largeur de page", "Ajustar à largura", "Adatta larghezza"),
            Tool::AddText => pick("Add text", "Añadir texto", "Text hinzufügen", "Ajouter du texte", "Adicionar texto", "Aggiungi testo"),
            Tool::EditText => pick("Edit PDF text", "Editar texto PDF", "PDF-Text bearbeiten", "Modifier le texte PDF", "Editar texto PDF", "Modifica testo PDF"),
            Tool::Sign => pick("Sign", "Firmar", "Unterschreiben", "Signer", "Assinar", "Firma"),
            Tool::Image => pick("Insert image", "Insertar imagen", "Bild einfügen", "Insérer une image", "Inserir imagem", "Inserisci immagine"),
            Tool::Highlight => pick("Highlight", "Resaltar", "Hervorheben", "Surligner", "Destacar", "Evidenzia"),
            Tool::Underline => pick("Underline", "Subrayar", "Unterstreichen", "Souligner", "Sublinhar", "Sottolinea"),
            Tool::StrikeOut => pick("Strikethrough", "Tachar", "Durchstreichen", "Barrer", "Riscar", "Barrato"),
            Tool::Note => pick("Sticky note", "Nota adhesiva", "Notiz", "Note", "Nota adesiva", "Nota"),
            Tool::Pen => pick("Freehand pen", "Lápiz libre", "Freihandstift", "Stylo libre", "Caneta livre", "Penna libera"),
            Tool::Rect => pick("Rectangle", "Rectángulo", "Rechteck", "Rectangle", "Retângulo", "Rettangolo"),
            Tool::Ellipse => pick("Ellipse", "Elipse", "Ellipse", "Ellipse", "Elipse", "Ellisse"),
            Tool::Arrow => pick("Arrow", "Flecha", "Pfeil", "Flèche", "Seta", "Freccia"),
            Tool::Cover => pick("Whiteout box", "Rectángulo blanco", "Abdeckrechteck", "Masque blanc", "Retângulo branco", "Rettangolo bianco"),
            Tool::Measure => pick("Measure…", "Medir…", "Messen…", "Mesurer…", "Medir…", "Misura…"),
            Tool::MeasureList => pick("Measure list", "Lista de medidas", "Messliste", "Liste des mesures", "Lista de medidas", "Elenco misure"),
            Tool::Outlines => pick("Table of contents", "Índice / Marcadores", "Inhaltsverzeichnis", "Table des matières", "Índice / Marcadores", "Indice / Segnalibri"),
            Tool::RotateCcw => pick("Rotate 90° CCW", "Girar 90° izquierda", "90° links drehen", "Pivoter 90° gauche", "Girar 90° esquerda", "Ruota 90° sinistra"),
            Tool::RotateCw => pick("Rotate 90° CW", "Girar 90° derecha", "90° rechts drehen", "Pivoter 90° droite", "Girar 90° direita", "Ruota 90° destra"),
            Tool::SplitView => pick("Split view", "Vista dividida", "Geteilte Ansicht", "Vue partagée", "Vista dividida", "Vista divisa"),
            Tool::Spread => pick("Page layout", "Vista de páginas", "Seitenlayout", "Mise en page", "Layout de página", "Layout pagine"),
            Tool::PageTheme => pick("Reading theme", "Modo lectura", "Lesemodus", "Mode lecture", "Modo leitura", "Modalità lettura"),
            Tool::Print => pick("Print", "Imprimir", "Drucken", "Imprimer", "Imprimir", "Stampa"),
            Tool::Reload => pick("Reload from disk", "Recargar", "Neu laden", "Recharger", "Recarregar", "Ricarica"),
            Tool::Search => pick("Search", "Buscar", "Suchen", "Rechercher", "Pesquisar", "Cerca"),
            Tool::Layers => pick("Layers", "Capas", "Ebenen", "Calques", "Camadas", "Livelli"),
            Tool::Settings => pick("Settings & Language", "Ajustes e idioma", "Einstellungen", "Paramètres", "Configurações", "Impostazioni"),
            Tool::Overflow => pick("More tools", "Más herramientas", "Weitere Werkzeuge", "Plus d'outils", "Mais ferramentas", "Altri strumenti"),
        }
    }
}

/// Lo que la barra necesita saber para dibujarse.
#[derive(Default)]
pub struct ToolbarState {
    pub has_doc: bool,
    pub page: usize,
    pub pages: usize,
    pub zoom_pct: f64,
    pub dirty: bool,
    pub can_undo: bool,
    pub has_layers: bool,
    pub thumbs_on: bool,
    pub outlines_on: bool,
    pub has_outlines: bool,
    pub layers_on: bool,
    /// Panel de la lista de medidas abierto.
    pub measures_on: bool,
    pub search_on: bool,
    pub page_layout: crate::layout::PageLayout,
    pub page_theme: crate::viewer::PageTheme,
    /// Número de página que se está escribiendo (si se está escribiendo).
    pub goto: Option<String>,
    /// Herramienta de dibujo o colocación activa.
    pub placing: Option<Tool>,
    /// True while the toolbar overflow menu (`»`) is open.
    pub overflow_open: bool,
    /// True while Split View (`Vertical` or `Horizontal`) is active.
    pub split_on: bool,
}

/// Barra ya dibujada: dónde quedó cada botón.
pub struct Toolbar {
    items: Vec<(Tool, IRect, bool)>,
    overflow: Vec<(Tool, bool)>,
}

impl Toolbar {
    pub fn height(scale: f32) -> u32 {
        (44.0 * scale) as u32
    }

    /// Botón bajo el ratón (solo si está activo).
    pub fn hit(&self, x: f64, y: f64) -> Option<Tool> {
        let (x, y) = (x as i32, y as i32);
        self.items
            .iter()
            .find(|(_, r, on)| *on && x >= r.0 && x < r.2 && y >= r.1 && y < r.3)
            .map(|(t, _, _)| *t)
    }

    /// Dónde quedó un botón (para abrir su desplegable debajo).
    pub fn rect_of(&self, t: Tool) -> Option<IRect> {
        self.items.iter().find(|(x, _, _)| *x == t).map(|(_, r, _)| *r)
    }

    /// Tools that did not fit in the current window width and belong in the overflow menu.
    pub fn overflow(&self) -> &[(Tool, bool)] {
        &self.overflow
    }

    /// Rendered toolbar buttons with their bounding rectangles and enabled flags.
    pub fn items(&self) -> &[(Tool, IRect, bool)] {
        &self.items
    }

    fn item_at(&self, x: f64, y: f64) -> Option<&(Tool, IRect, bool)> {
        let (x, y) = (x as i32, y as i32);
        self.items
            .iter()
            .find(|(_, r, _)| x >= r.0 && x < r.2 && y >= r.1 && y < r.3)
    }
}

const TAB_STRIP: u32 = 0x13151B;
const BAR: u32 = 0x1C1F26;
const BAR_EDGE: u32 = 0x2B303B;
const ACTIVE_BG: u32 = 0x223554;
const ACTIVE_BORDER: u32 = 0x3C63A6;
const ACTIVE_ICON: u32 = 0x9EC5FF;

/// Tab descriptor passed to `draw_tab_bar`.
pub struct TabItem<'a> {
    pub title: &'a str,
    pub dirty: bool,
    pub active: bool,
}

/// Hit result for clicking the top document tab bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabHit {
    Select(usize),
    Close(usize),
    NewTab,
}

/// Rendered browser-style multi-PDF tab bar.
pub struct TabBar {
    tabs: Vec<(usize, IRect, IRect)>,
    new_btn: IRect,
    height: i32,
}

impl TabBar {
    pub fn height(scale: f32) -> u32 {
        (34.0 * scale) as u32
    }

    pub fn hit(&self, x: f64, y: f64) -> Option<TabHit> {
        let (x, y) = (x as i32, y as i32);
        if y < 0 || y >= self.height {
            return None;
        }
        let nb = self.new_btn;
        if x >= nb.0 && x < nb.2 && y >= nb.1 && y < nb.3 {
            return Some(TabHit::NewTab);
        }
        for &(i, r, cr) in &self.tabs {
            if x >= cr.0 && x < cr.2 && y >= cr.1 && y < cr.3 {
                return Some(TabHit::Close(i));
            }
            if x >= r.0 && x < r.2 && y >= r.1 && y < r.3 {
                return Some(TabHit::Select(i));
            }
        }
        None
    }

    /// Returns the tab index under `(x, y)` regardless of whether the cursor is
    /// on its label or close button (used for middle-click closing).
    pub fn tab_at(&self, x: f64, y: f64) -> Option<usize> {
        let (x, y) = (x as i32, y as i32);
        self.tabs
            .iter()
            .find(|(_, r, _)| x >= r.0 && x < r.2 && y >= r.1 && y < r.3)
            .map(|(i, _, _)| *i)
    }
}

/// Draws a modern browser-style tab strip at `y = 0..TabBar::height(scale)`.
pub fn draw_tab_bar(
    cv: &mut Canvas,
    text: &mut Text,
    items: &[TabItem<'_>],
    mouse: Option<(f64, f64)>,
    scale: f32,
) -> TabBar {
    let h = TabBar::height(scale) as i32;
    let w = cv.w as i32;
    cv.fill(0, 0, w, h, TAB_STRIP);
    cv.fill(0, h - 1, w, h, BAR_EDGE);

    let pad_l = (8.0 * scale) as i32;
    let top_gap = (5.0 * scale) as i32;
    let gap = (3.0 * scale) as i32;
    let new_w = (30.0 * scale) as i32;
    let max_tw = (210.0 * scale) as i32;
    let min_tw = (86.0 * scale) as i32;
    let strip_avail = (w - pad_l * 2 - new_w).max(min_tw + gap);
    let max_vis = ((strip_avail) / (min_tw + gap)).max(1) as usize;
    let (vis_start, vis_end) = if items.len() <= max_vis {
        (0, items.len())
    } else {
        let active_idx = items.iter().position(|t| t.active).unwrap_or(0);
        let half = max_vis / 2;
        let start = active_idx.saturating_sub(half).min(items.len() - max_vis);
        (start, start + max_vis)
    };
    let vis_count = (vis_end - vis_start).max(1) as i32;
    let avail = (w - pad_l * 2 - new_w - gap * vis_count).max(60);
    let tw = (avail / vis_count).clamp(min_tw, max_tw);

    let close_sz = (18.0 * scale) as i32;
    let size = 12.0 * scale;
    let mut tabs = Vec::with_capacity(vis_end - vis_start);
    let mut x = pad_l;

    for (i, tab) in items.iter().enumerate().take(vis_end).skip(vis_start) {
        let r = (x, top_gap, x + tw, h);
        let cr = (
            r.2 - close_sz - (6.0 * scale) as i32,
            (r.1 + r.3 - close_sz) / 2,
            r.2 - (6.0 * scale) as i32,
            (r.1 + r.3 + close_sz) / 2,
        );
        let over_tab = mouse.is_some_and(|(mx, my)| {
            let (mx, my) = (mx as i32, my as i32);
            mx >= r.0 && mx < r.2 && my >= r.1 && my < r.3
        });
        let over_close = mouse.is_some_and(|(mx, my)| {
            let (mx, my) = (mx as i32, my as i32);
            mx >= cr.0 && mx < cr.2 && my >= cr.1 && my < cr.3
        });

        if tab.active {
            // Active tab blends seamlessly into the toolbar right below it.
            cv.rrect_top(r.0 as f32, r.1 as f32, r.2 as f32, r.3 as f32, 8.0 * scale, BAR_EDGE);
            cv.rrect_top(
                r.0 as f32 + 1.0,
                r.1 as f32 + 1.0,
                r.2 as f32 - 1.0,
                r.3 as f32,
                7.0 * scale,
                BAR,
            );
            // Subtle top accent highlight on the active tab.
            cv.rrect(
                r.0 as f32 + 10.0 * scale,
                r.1 as f32 + 1.0,
                r.2 as f32 - 10.0 * scale,
                r.1 as f32 + (2.5 * scale).max(2.0),
                1.5 * scale,
                ACCENT,
            );
        } else if over_tab {
            cv.rrect_top(r.0 as f32, r.1 as f32 + 1.0, r.2 as f32, (r.3 - 1) as f32, 7.0 * scale, 0x1B1E26);
        } else if i + 1 < items.len() && !items[i + 1].active {
            // Subtle divider between adjacent inactive tabs.
            let dx = r.2 + gap / 2;
            cv.fill(dx, r.1 + (6.0 * scale) as i32, dx + 1, r.3 - (6.0 * scale) as i32, 0x262A34);
        }

        let mut tx = r.0 as f32 + 10.0 * scale;
        let cy = (r.1 + r.3) as f32 * 0.5;
        if tab.dirty {
            cv.circle(tx + 3.0 * scale, cy, 3.0 * scale, 0xF5B041);
            tx += 11.0 * scale;
        }
        let max_label_w = (cr.0 as f32 - tx - 4.0 * scale).max(20.0 * scale);
        let shown = text.fit(tab.title, size, max_label_w);
        let col = if tab.active { TEXT } else if over_tab { 0xD1D6E0 } else { DIM };
        text.draw(cv, tx, cy + size * 0.35, &shown, size, col);

        if tab.active || over_tab {
            let (ccx, ccy) = ((cr.0 + cr.2) as f32 * 0.5, (cr.1 + cr.3) as f32 * 0.5);
            if over_close {
                cv.circle(ccx, ccy, 8.0 * scale, 0x452A30);
            }
            let d = 3.4 * scale;
            let lw = (1.4 * scale).max(1.1);
            let xcol = if over_close { 0xFF8A8A } else if tab.active { 0xB8BFCC } else { DIM };
            draw_stroke(cv, &[(ccx - d, ccy - d), (ccx + d, ccy + d)], lw, xcol);
            draw_stroke(cv, &[(ccx + d, ccy - d), (ccx - d, ccy + d)], lw, xcol);
        }

        tabs.push((i, r, cr));
        x += tw + gap;
    }

    // '+' New Tab button right after the last tab.
    let nb = (
        x + (2.0 * scale) as i32,
        top_gap + (2.0 * scale) as i32,
        (x + (2.0 * scale) as i32 + new_w).min(w - (4.0 * scale) as i32),
        h - (4.0 * scale) as i32,
    );
    let over_new = mouse.is_some_and(|(mx, my)| {
        let (mx, my) = (mx as i32, my as i32);
        mx >= nb.0 && mx < nb.2 && my >= nb.1 && my < nb.3
    });
    if over_new {
        cv.rrect(nb.0 as f32, nb.1 as f32, nb.2 as f32, nb.3 as f32, 6.0 * scale, HOVER);
    }
    let (nx, ny) = ((nb.0 + nb.2) as f32 * 0.5, (nb.1 + nb.3) as f32 * 0.5);
    let ps = 5.0 * scale;
    let pw = (1.5 * scale).max(1.2);
    let pcol = if over_new { TEXT } else { DIM };
    draw_stroke(cv, &[(nx - ps, ny), (nx + ps, ny)], pw, pcol);
    draw_stroke(cv, &[(nx, ny - ps), (nx, ny + ps)], pw, pcol);

    TabBar { tabs, new_btn: nb, height: h }
}

/// Draws a clean modern empty-state welcome card on the document viewport when
/// no PDF is open.
/// Entry displayed in the Welcome screen's Recent Files list.
pub struct RecentEntry<'a> {
    pub name: &'a str,
    pub folder: &'a str,
    pub page: usize,
}

/// Interactive hit result on the Welcome screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WelcomeHit {
    OpenFile,
    Recent(usize),
}

/// Hit-test geometry returned by `draw_welcome_with_recents`.
pub struct WelcomeHits {
    pub open_btn: IRect,
    pub recents: Vec<(usize, IRect)>,
}

impl WelcomeHits {
    pub fn hit(&self, x: f64, y: f64) -> Option<WelcomeHit> {
        let (x, y) = (x as i32, y as i32);
        if x >= self.open_btn.0 && x < self.open_btn.2 && y >= self.open_btn.1 && y < self.open_btn.3 {
            return Some(WelcomeHit::OpenFile);
        }
        self.recents
            .iter()
            .find(|(_, r)| x >= r.0 && x < r.2 && y >= r.1 && y < r.3)
            .map(|(i, _)| WelcomeHit::Recent(*i))
    }
}

pub fn draw_welcome(cv: &mut Canvas, text: &mut Text, scale: f32) {
    let _ = draw_welcome_with_recents(cv, text, &[], None, scale);
}

/// Draws the modern Welcome screen with an optional clickable Recent Files list.
pub fn draw_welcome_with_recents(
    cv: &mut Canvas,
    text: &mut Text,
    recents: &[RecentEntry<'_>],
    mouse: Option<(f64, f64)>,
    scale: f32,
) -> WelcomeHits {
    use crate::i18n::pick;
    cv.fill(0, 0, cv.w as i32, cv.h as i32, 0x20232B);
    let shown_recents = recents.len().min(7);
    let card_w = (460.0 * scale).min(cv.w as f32 - 32.0 * scale).max(240.0 * scale);
    let card_h = 196.0 * scale;
    let rec_row_h = 36.0 * scale;
    let rec_head_h = 34.0 * scale;
    let rec_card_h = if shown_recents > 0 {
        rec_head_h + shown_recents as f32 * rec_row_h + 10.0 * scale
    } else {
        0.0
    };
    let gap_cards = if shown_recents > 0 { 16.0 * scale } else { 0.0 };
    let total_h = card_h + gap_cards + rec_card_h;
    let x0 = (cv.w as f32 - card_w) * 0.5;
    let y0 = ((cv.h as f32 - total_h) * 0.44).max(16.0 * scale);
    cv.rrect_framed(x0, y0, x0 + card_w, y0 + card_h, 14.0 * scale, 0x191C23, 0x2E3442);

    // Subtle PDF icon badge centered at the top of the card.
    let icx = x0 + card_w * 0.5;
    let icy = y0 + 48.0 * scale;
    cv.rrect_framed(
        icx - 22.0 * scale,
        icy - 22.0 * scale,
        icx + 22.0 * scale,
        icy + 22.0 * scale,
        11.0 * scale,
        ACTIVE_BG,
        ACTIVE_BORDER,
    );
    let ds = 10.0 * scale;
    let lw = (1.7 * scale).max(1.3);
    draw_stroke(
        cv,
        &[
            (icx - ds * 0.7, icy - ds),
            (icx + ds * 0.25, icy - ds),
            (icx + ds * 0.75, icy - ds * 0.45),
            (icx + ds * 0.75, icy + ds),
            (icx - ds * 0.7, icy + ds),
            (icx - ds * 0.7, icy - ds),
        ],
        lw,
        ACTIVE_ICON,
    );
    draw_stroke(
        cv,
        &[
            (icx + ds * 0.2, icy - ds),
            (icx + ds * 0.2, icy - ds * 0.45),
            (icx + ds * 0.75, icy - ds * 0.45),
        ],
        lw,
        ACTIVE_ICON,
    );

    let title = "Cota PDF";
    let tsize = 18.0 * scale;
    let tw = text.width(title, tsize);
    text.draw(cv, icx - tw * 0.5, y0 + 98.0 * scale, title, tsize, TEXT);

    #[cfg(target_os = "macos")]
    let hint = pick(
        "Drop PDF files here or press Cmd+O to open",
        "Arrastra tus PDF aquí o pulsa Cmd+O para abrir",
        "PDF-Dateien hier ablegen oder Cmd+O drücken",
        "Déposez des PDF ici ou appuyez sur Cmd+O",
        "Arraste arquivos PDF aqui ou pressione Cmd+O",
        "Trascina qui i file PDF o premi Cmd+O",
    );
    #[cfg(not(target_os = "macos"))]
    let hint = pick(
        "Drop PDF files here or press Ctrl+O to open",
        "Arrastra tus PDF aquí o pulsa Ctrl+O para abrir",
        "PDF-Dateien hier ablegen oder Strg+O drücken",
        "Déposez des PDF ici ou appuyez sur Ctrl+O",
        "Arraste arquivos PDF aqui ou pressione Ctrl+O",
        "Trascina qui i file PDF o premi Ctrl+O",
    );
    let hsize = 13.0 * scale;
    let hw = text.width(hint, hsize);
    text.draw(cv, icx - hw * 0.5, y0 + 124.0 * scale, hint, hsize, DIM);

    // Clickable "Open PDF" primary pill button.
    let open_lbl = pick("Open PDF…", "Abrir PDF…", "PDF öffnen…", "Ouvrir un PDF…", "Abrir PDF…", "Apri PDF…");
    let bsize = 12.5 * scale;
    let bw = (text.width(open_lbl, bsize) + 28.0 * scale).max(110.0 * scale);
    let bh = 30.0 * scale;
    let bx0 = icx - bw * 0.5;
    let by0 = y0 + 140.0 * scale;
    let open_btn = (bx0 as i32, by0 as i32, (bx0 + bw) as i32, (by0 + bh) as i32);
    let over_open = mouse.is_some_and(|(mx, my)| {
        let (ix, iy) = (mx as i32, my as i32);
        ix >= open_btn.0 && ix < open_btn.2 && iy >= open_btn.1 && iy < open_btn.3
    });
    cv.rrect(bx0, by0, bx0 + bw, by0 + bh, 8.0 * scale, if over_open { 0x5E9BFF } else { ACCENT });
    let olw = text.width(open_lbl, bsize);
    text.draw(cv, icx - olw * 0.5, by0 + bh * 0.5 + bsize * 0.35, open_lbl, bsize, 0xFFFFFF);

    #[cfg(target_os = "macos")]
    let sub = pick(
        "Cmd+T new tab  ·  Cmd+R reload  ·  Cmd+P print",
        "Cmd+T nueva pestaña  ·  Cmd+R recargar  ·  Cmd+P imprimir",
        "Cmd+T neuer Tab  ·  Cmd+R neu laden  ·  Cmd+P drucken",
        "Cmd+T nouvel onglet  ·  Cmd+R recharger  ·  Cmd+P imprimer",
        "Cmd+T nova aba  ·  Cmd+R recarregar  ·  Cmd+P imprimir",
        "Cmd+T nuova scheda  ·  Cmd+R ricarica  ·  Cmd+P stampa",
    );
    #[cfg(not(target_os = "macos"))]
    let sub = pick(
        "Ctrl+T new tab  ·  F5 reload  ·  Ctrl+P print  ·  F11 fullscreen",
        "Ctrl+T pestaña  ·  F5 recargar  ·  Ctrl+P imprimir  ·  F11 pantalla completa",
        "Strg+T Tab  ·  F5 neu laden  ·  Strg+P drucken  ·  F11 Vollbild",
        "Ctrl+T onglet  ·  F5 recharger  ·  Ctrl+P imprimer  ·  F11 plein écran",
        "Ctrl+T aba  ·  F5 recarregar  ·  Ctrl+P imprimir  ·  F11 tela cheia",
        "Ctrl+T scheda  ·  F5 ricarica  ·  Ctrl+P stampa  ·  F11 schermo intero",
    );
    let ssize = 11.0 * scale;
    let sw = text.width(sub, ssize);
    text.draw(cv, icx - sw * 0.5, y0 + 186.0 * scale, sub, ssize, 0x676E7E);

    // Recent files card right below.
    let mut rec_hits = Vec::new();
    if shown_recents > 0 {
        let ry0 = y0 + card_h + gap_cards;
        cv.rrect_framed(x0, ry0, x0 + card_w, ry0 + rec_card_h, 14.0 * scale, 0x191C23, 0x2E3442);
        let head = pick("Recent files", "Archivos recientes", "Zuletzt geöffnet", "Fichiers récents", "Arquivos recentes", "File recenti");
        let pad = 16.0 * scale;
        text.draw(cv, x0 + pad, ry0 + 22.0 * scale, head, 12.5 * scale, DIM);
        cv.fill((x0 + pad) as i32, (ry0 + rec_head_h) as i32, (x0 + card_w - pad) as i32, (ry0 + rec_head_h) as i32 + 1, 0x272C38);

        for (idx, item) in recents.iter().take(shown_recents).enumerate() {
            let row_y = ry0 + rec_head_h + 4.0 * scale + idx as f32 * rec_row_h;
            let r = (
                (x0 + 8.0 * scale) as i32,
                row_y as i32,
                (x0 + card_w - 8.0 * scale) as i32,
                (row_y + rec_row_h - 2.0 * scale) as i32,
            );
            let over = mouse.is_some_and(|(mx, my)| {
                let (ix, iy) = (mx as i32, my as i32);
                ix >= r.0 && ix < r.2 && iy >= r.1 && iy < r.3
            });
            if over {
                cv.rrect(r.0 as f32, r.1 as f32, r.2 as f32, r.3 as f32, 7.0 * scale, HOVER);
            }
            let pg_lbl = format!("p. {}", item.page + 1);
            let pg_sz = 11.5 * scale;
            let pg_w = text.width(&pg_lbl, pg_sz);
            let max_name_w = (card_w - pad * 2.0 - pg_w - 16.0 * scale).max(60.0 * scale);
            let name = text.fit(item.name, 13.0 * scale, max_name_w);
            text.draw(cv, x0 + pad, row_y + 15.0 * scale, &name, 13.0 * scale, if over { 0xFFFFFF } else { TEXT });
            if !item.folder.is_empty() {
                let folder = text.fit(item.folder, 10.5 * scale, max_name_w);
                text.draw(cv, x0 + pad, row_y + 29.0 * scale, &folder, 10.5 * scale, 0x676E7E);
            }
            text.draw(
                cv,
                x0 + card_w - pad - pg_w,
                row_y + rec_row_h * 0.5 + pg_sz * 0.25,
                &pg_lbl,
                pg_sz,
                if over { ACTIVE_ICON } else { DIM },
            );
            rec_hits.push((idx, r));
        }
    }

    // Subtle version label at the bottom center of the Welcome screen.
    let ver = concat!("Cota PDF v", env!("CARGO_PKG_VERSION"));
    let vsize = 11.0 * scale;
    let vw = text.width(ver, vsize);
    text.draw(
        cv,
        (cv.w as f32 - vw) * 0.5,
        (cv.h as f32 - 14.0 * scale).max(y0 + total_h + 22.0 * scale),
        ver,
        vsize,
        0x555C6C,
    );

    WelcomeHits {
        open_btn,
        recents: rec_hits,
    }
}

/// Rectángulo hueco.
fn frame(cv: &mut Canvas, x0: f32, y0: f32, x1: f32, y1: f32, t: f32, c: u32) {
    let t = t.max(1.0);
    cv.fill(x0 as i32, y0 as i32, x1 as i32, (y0 + t) as i32, c);
    cv.fill(x0 as i32, (y1 - t) as i32, x1 as i32, y1 as i32, c);
    cv.fill(x0 as i32, y0 as i32, (x0 + t) as i32, y1 as i32, c);
    cv.fill((x1 - t) as i32, y0 as i32, x1 as i32, y1 as i32, c);
}

/// Contorno de un círculo (o arco) como polígono.
fn arc(cx: f32, cy: f32, r: f32, a0: f32, a1: f32, n: usize) -> Vec<(f32, f32)> {
    (0..=n)
        .map(|i| {
            let a = a0 + (a1 - a0) * i as f32 / n as f32;
            (cx + r * a.cos(), cy + r * a.sin())
        })
        .collect()
}

/// Banda de un arco (anillo parcial) de grosor `t`.
fn arc_band(cx: f32, cy: f32, r: f32, t: f32, a0: f32, a1: f32) -> Vec<(f32, f32)> {
    let mut p = arc(cx, cy, r + t / 2.0, a0, a1, 24);
    let mut inner = arc(cx, cy, r - t / 2.0, a0, a1, 24);
    inner.reverse();
    p.extend(inner);
    p
}

/// Draws a crisp modern outline vector icon centered at `(cx, cy)` with half-size `s`.
fn icon(cv: &mut Canvas, tool: Tool, cx: f32, cy: f32, s: f32, c: u32) {
    let lw = (s * 0.185).max(1.4);
    let r2 = (s * 0.24).max(1.8);
    match tool {
        Tool::Thumbs => {
            // Modern rounded sidebar outline with inner vertical divider and miniature lines.
            cv.rrect_stroke(cx - s * 0.92, cy - s * 0.76, cx + s * 0.92, cy + s * 0.76, r2, lw, c);
            draw_stroke(cv, &[(cx - s * 0.24, cy - s * 0.74), (cx - s * 0.24, cy + s * 0.74)], lw, c);
            draw_stroke(cv, &[(cx - s * 0.66, cy - s * 0.32), (cx - s * 0.46, cy - s * 0.32)], lw * 0.9, c);
            draw_stroke(cv, &[(cx - s * 0.66, cy), (cx - s * 0.46, cy)], lw * 0.9, c);
            draw_stroke(cv, &[(cx - s * 0.66, cy + s * 0.32), (cx - s * 0.46, cy + s * 0.32)], lw * 0.9, c);
        }
        Tool::Open => {
            // Crisp outline folder icon.
            let pts = [
                (cx - s * 0.92, cy - s * 0.62),
                (cx - s * 0.24, cy - s * 0.62),
                (cx - s * 0.02, cy - s * 0.36),
                (cx + s * 0.92, cy - s * 0.36),
                (cx + s * 0.92, cy + s * 0.68),
                (cx - s * 0.92, cy + s * 0.68),
                (cx - s * 0.92, cy - s * 0.62),
            ];
            draw_stroke(cv, &pts, lw, c);
        }
        Tool::Save => {
            // Clean beveled floppy-disk outline icon.
            let pts = [
                (cx - s * 0.82, cy - s * 0.82),
                (cx + s * 0.44, cy - s * 0.82),
                (cx + s * 0.82, cy - s * 0.44),
                (cx + s * 0.82, cy + s * 0.82),
                (cx - s * 0.82, cy + s * 0.82),
                (cx - s * 0.82, cy - s * 0.82),
            ];
            draw_stroke(cv, &pts, lw, c);
            draw_stroke(
                cv,
                &[
                    (cx - s * 0.42, cy - s * 0.82),
                    (cx - s * 0.42, cy - s * 0.26),
                    (cx + s * 0.28, cy - s * 0.26),
                    (cx + s * 0.28, cy - s * 0.82),
                ],
                lw * 0.9,
                c,
            );
            draw_stroke(
                cv,
                &[
                    (cx - s * 0.46, cy + s * 0.82),
                    (cx - s * 0.46, cy + s * 0.16),
                    (cx + s * 0.46, cy + s * 0.16),
                    (cx + s * 0.46, cy + s * 0.82),
                ],
                lw * 0.9,
                c,
            );
        }
        Tool::Undo => {
            // Smooth curved undo arrow with clean chevron head.
            let pts = arc(cx + s * 0.08, cy + s * 0.16, s * 0.62, -2.50, 1.15, 22);
            draw_stroke(cv, &pts, lw, c);
            let (ax, ay) = pts[0];
            draw_stroke(
                cv,
                &[(ax + s * 0.02, ay - s * 0.44), (ax - s * 0.06, ay + s * 0.02), (ax + s * 0.40, ay + s * 0.06)],
                lw,
                c,
            );
        }
        Tool::Reload => {
            // Clockwise refresh arrow (like the system one): the arc is open at
            // the upper right and the chevron on its top end points clockwise.
            let r = s * 0.66;
            let (a0, a1) = (-0.35_f32, 4.85_f32);
            let pts = arc(cx, cy, r, a0, a1, 28);
            draw_stroke(cv, &pts, lw, c);
            let (px, py) = (cx + r * a1.cos(), cy + r * a1.sin());
            // Clockwise tangent on screen (y grows downward).
            let (tx, ty) = (-a1.sin(), a1.cos());
            let len = s * 0.44;
            let wing = |k: f32| {
                let (sn, cs) = k.sin_cos();
                (px - (tx * cs - ty * sn) * len, py - (tx * sn + ty * cs) * len)
            };
            draw_stroke(cv, &[wing(0.8), (px, py), wing(-0.8)], lw, c);
        }
        Tool::PrevPage => {
            // Sleek anti-aliased upward chevron.
            draw_stroke(cv, &[(cx - s * 0.56, cy + s * 0.26), (cx, cy - s * 0.30), (cx + s * 0.56, cy + s * 0.26)], lw * 1.05, c);
        }
        Tool::NextPage => {
            // Sleek anti-aliased downward chevron.
            draw_stroke(cv, &[(cx - s * 0.56, cy - s * 0.26), (cx, cy + s * 0.30), (cx + s * 0.56, cy - s * 0.26)], lw * 1.05, c);
        }
        Tool::ZoomOut | Tool::ZoomIn => {
            draw_stroke(cv, &[(cx - s * 0.66, cy), (cx + s * 0.66, cy)], lw * 1.05, c);
            if tool == Tool::ZoomIn {
                draw_stroke(cv, &[(cx, cy - s * 0.66), (cx, cy + s * 0.66)], lw * 1.05, c);
            }
        }
        Tool::FitPage => {
            // Clean page outline with subtle content lines.
            cv.rrect_stroke(cx - s * 0.64, cy - s * 0.84, cx + s * 0.64, cy + s * 0.84, r2 * 0.9, lw, c);
            draw_stroke(cv, &[(cx - s * 0.30, cy - s * 0.30), (cx + s * 0.30, cy - s * 0.30)], lw * 0.85, c);
            draw_stroke(cv, &[(cx - s * 0.30, cy + s * 0.06), (cx + s * 0.30, cy + s * 0.06)], lw * 0.85, c);
            draw_stroke(cv, &[(cx - s * 0.30, cy + s * 0.40), (cx + s * 0.08, cy + s * 0.40)], lw * 0.85, c);
        }
        Tool::FitWidth => {
            // Two vertical boundary rails with clean double-headed horizontal arrow.
            draw_stroke(cv, &[(cx - s * 0.90, cy - s * 0.66), (cx - s * 0.90, cy + s * 0.66)], lw, c);
            draw_stroke(cv, &[(cx + s * 0.90, cy - s * 0.66), (cx + s * 0.90, cy + s * 0.66)], lw, c);
            draw_stroke(cv, &[(cx - s * 0.56, cy), (cx + s * 0.56, cy)], lw, c);
            draw_stroke(cv, &[(cx - s * 0.28, cy - s * 0.30), (cx - s * 0.58, cy), (cx - s * 0.28, cy + s * 0.30)], lw, c);
            draw_stroke(cv, &[(cx + s * 0.28, cy - s * 0.30), (cx + s * 0.58, cy), (cx + s * 0.28, cy + s * 0.30)], lw, c);
        }
        Tool::Search => {
            let r = s * 0.52;
            let (ox, oy) = (cx - s * 0.16, cy - s * 0.16);
            cv.poly(&arc_band(ox, oy, r, lw, 0.0, std::f32::consts::TAU), c);
            let d = std::f32::consts::FRAC_1_SQRT_2;
            draw_stroke(cv, &[(ox + r * d, oy + r * d), (cx + s * 0.82, cy + s * 0.82)], lw * 1.1, c);
        }
        Tool::Layers => {
            // Clean Lucide-style outlined 3-layer stack.
            let dy = s * 0.36;
            draw_stroke(
                cv,
                &[
                    (cx, cy - s * 0.80),
                    (cx + s * 0.88, cy - s * 0.34),
                    (cx, cy + s * 0.12),
                    (cx - s * 0.88, cy - s * 0.34),
                    (cx, cy - s * 0.80),
                ],
                lw * 0.95,
                c,
            );
            draw_stroke(
                cv,
                &[(cx - s * 0.86, cy + s * 0.04), (cx, cy + s * 0.48), (cx + s * 0.86, cy + s * 0.04)],
                lw * 0.95,
                c,
            );
            draw_stroke(
                cv,
                &[(cx - s * 0.86, cy + dy + s * 0.02), (cx, cy + dy + s * 0.46), (cx + s * 0.86, cy + dy + s * 0.02)],
                lw * 0.95,
                c,
            );
        }
        Tool::AddText => {
            // Crisp typographic 'T' with subtle serifs.
            draw_stroke(cv, &[(cx - s * 0.68, cy - s * 0.56), (cx - s * 0.68, cy - s * 0.76), (cx + s * 0.68, cy - s * 0.76), (cx + s * 0.68, cy - s * 0.56)], lw, c);
            draw_stroke(cv, &[(cx, cy - s * 0.76), (cx, cy + s * 0.78)], lw * 1.05, c);
            draw_stroke(cv, &[(cx - s * 0.30, cy + s * 0.78), (cx + s * 0.30, cy + s * 0.78)], lw, c);
        }
        Tool::EditText => {
            // Crisp text I-beam cursor paired with a small edit pencil (edit existing text).
            draw_stroke(cv, &[(cx - s * 0.72, cy - s * 0.76), (cx - s * 0.24, cy - s * 0.76)], lw, c);
            draw_stroke(cv, &[(cx - s * 0.48, cy - s * 0.76), (cx - s * 0.48, cy + s * 0.76)], lw, c);
            draw_stroke(cv, &[(cx - s * 0.72, cy + s * 0.76), (cx - s * 0.24, cy + s * 0.76)], lw, c);
            draw_stroke(
                cv,
                &[
                    (cx + s * 0.04, cy + s * 0.68),
                    (cx + s * 0.14, cy + s * 0.28),
                    (cx + s * 0.64, cy - s * 0.22),
                    (cx + s * 0.88, cy + s * 0.02),
                    (cx + s * 0.38, cy + s * 0.52),
                    (cx + s * 0.04, cy + s * 0.68),
                ],
                lw * 0.9,
                c,
            );
        }
        Tool::Image => {
            // Crisp rounded frame with sun circle and mountain ridge (PNG/JPG image insert).
            cv.rrect_stroke(cx - s * 0.86, cy - s * 0.74, cx + s * 0.86, cy + s * 0.74, r2, lw, c);
            cv.circle(cx - s * 0.36, cy - s * 0.24, (lw * 0.95).max(1.5), c);
            draw_stroke(
                cv,
                &[
                    (cx - s * 0.74, cy + s * 0.52),
                    (cx - s * 0.20, cy + s * 0.04),
                    (cx + s * 0.12, cy + s * 0.34),
                    (cx + s * 0.44, cy - s * 0.06),
                    (cx + s * 0.76, cy + s * 0.52),
                ],
                lw * 0.95,
                c,
            );
        }
        Tool::Sign => {
            // Diagonal pen outline over a signature line.
            draw_stroke(
                cv,
                &[
                    (cx - s * 0.72, cy + s * 0.52),
                    (cx - s * 0.56, cy + s * 0.12),
                    (cx + s * 0.38, cy - s * 0.82),
                    (cx + s * 0.74, cy - s * 0.46),
                    (cx - s * 0.20, cy + s * 0.48),
                    (cx - s * 0.72, cy + s * 0.52),
                ],
                lw * 0.95,
                c,
            );
            draw_stroke(cv, &[(cx - s * 0.88, cy + s * 0.86), (cx + s * 0.88, cy + s * 0.86)], lw, c);
        }
        Tool::Highlight => {
            // Angled chisel-tip highlighter marker + clean highlight bar underneath.
            draw_stroke(
                cv,
                &[
                    (cx - s * 0.42, cy + s * 0.36),
                    (cx + s * 0.32, cy - s * 0.80),
                    (cx + s * 0.78, cy - s * 0.46),
                    (cx + s * 0.04, cy + s * 0.66),
                    (cx - s * 0.42, cy + s * 0.36),
                ],
                lw * 0.95,
                c,
            );
            draw_stroke(cv, &[(cx - s * 0.56, cy + s * 0.62), (cx - s * 0.14, cy + s * 0.62)], lw, c);
            draw_stroke(cv, &[(cx - s * 0.84, cy + s * 0.86), (cx + s * 0.84, cy + s * 0.86)], lw * 1.3, c);
        }
        Tool::Underline => {
            // Crisp 'U' letter + bold horizontal underline bar below.
            let mut u_pts = vec![(cx - s * 0.48, cy - s * 0.74), (cx - s * 0.48, cy - s * 0.04)];
            u_pts.extend(arc(cx, cy - s * 0.04, s * 0.48, std::f32::consts::PI, 0.0, 12));
            u_pts.push((cx + s * 0.48, cy - s * 0.74));
            draw_stroke(cv, &u_pts, lw, c);
            draw_stroke(cv, &[(cx - s * 0.74, cy + s * 0.78), (cx + s * 0.74, cy + s * 0.78)], lw * 1.15, c);
        }
        Tool::StrikeOut => {
            // Crisp 'S' curve with a clear horizontal strikethrough line through the center.
            let mut s_pts = arc(cx, cy - s * 0.36, s * 0.36, -0.35, -3.55, 10);
            s_pts.extend(arc(cx, cy + s * 0.36, s * 0.36, -1.57, 2.55, 10));
            draw_stroke(cv, &s_pts, lw * 0.95, c);
            draw_stroke(cv, &[(cx - s * 0.86, cy), (cx + s * 0.86, cy)], lw * 1.15, c);
        }
        Tool::Note => {
            // Clean outline speech/comment bubble with two text strokes.
            draw_stroke(
                cv,
                &[
                    (cx - s * 0.82, cy - s * 0.72),
                    (cx + s * 0.82, cy - s * 0.72),
                    (cx + s * 0.82, cy + s * 0.40),
                    (cx - s * 0.10, cy + s * 0.40),
                    (cx - s * 0.58, cy + s * 0.82),
                    (cx - s * 0.52, cy + s * 0.40),
                    (cx - s * 0.82, cy + s * 0.40),
                    (cx - s * 0.82, cy - s * 0.72),
                ],
                lw * 0.95,
                c,
            );
            draw_stroke(cv, &[(cx - s * 0.44, cy - s * 0.28), (cx + s * 0.44, cy - s * 0.28)], lw * 0.85, c);
            draw_stroke(cv, &[(cx - s * 0.44, cy + s * 0.04), (cx + s * 0.22, cy + s * 0.04)], lw * 0.85, c);
        }
        Tool::Pen => {
            // Smooth calligraphic wave stroke.
            let pts: Vec<(f32, f32)> = (0..=24)
                .map(|i| {
                    let f = i as f32 / 24.0;
                    (cx - s * 0.84 + f * s * 1.68, cy + s * 0.14 - (f * 6.6).sin() * s * 0.44 + f * s * 0.24)
                })
                .collect();
            draw_stroke(cv, &pts, lw * 1.05, c);
        }
        Tool::Rect => {
            cv.rrect_stroke(cx - s * 0.84, cy - s * 0.64, cx + s * 0.84, cy + s * 0.64, r2, lw, c);
        }
        Tool::Ellipse => {
            cv.poly(&arc_band(cx, cy, s * 0.70, lw, 0.0, std::f32::consts::TAU), c);
        }
        Tool::Cover => {
            // Document outline with a clean opaque whiteout rectangle across the middle.
            cv.rrect_stroke(cx - s * 0.66, cy - s * 0.88, cx + s * 0.66, cy + s * 0.88, r2 * 0.8, lw * 0.9, c);
            draw_stroke(cv, &[(cx - s * 0.34, cy - s * 0.46), (cx + s * 0.34, cy - s * 0.46)], lw * 0.8, c);
            draw_stroke(cv, &[(cx - s * 0.34, cy + s * 0.50), (cx + s * 0.34, cy + s * 0.50)], lw * 0.8, c);
            cv.rrect_framed(cx - s * 0.90, cy - s * 0.28, cx + s * 0.90, cy + s * 0.28, r2 * 0.6, 0xFFFFFF, c);
        }
        Tool::Arrow => {
            let (ax, ay, bx, by) = (cx - s * 0.70, cy + s * 0.70, cx + s * 0.70, cy - s * 0.70);
            draw_stroke(cv, &[(ax, ay), (bx, by)], lw, c);
            draw_stroke(cv, &[(bx - s * 0.62, by), (bx, by), (bx, by + s * 0.62)], lw, c);
        }
        Tool::Measure => {
            // Precision architectural dimension line with clean end-ticks and chevrons.
            draw_stroke(cv, &[(cx - s * 0.88, cy), (cx + s * 0.88, cy)], lw, c);
            draw_stroke(cv, &[(cx - s * 0.88, cy - s * 0.52), (cx - s * 0.88, cy + s * 0.52)], lw, c);
            draw_stroke(cv, &[(cx + s * 0.88, cy - s * 0.52), (cx + s * 0.88, cy + s * 0.52)], lw, c);
            draw_stroke(cv, &[(cx - s * 0.52, cy - s * 0.26), (cx - s * 0.84, cy), (cx - s * 0.52, cy + s * 0.26)], lw * 0.9, c);
            draw_stroke(cv, &[(cx + s * 0.52, cy - s * 0.26), (cx + s * 0.84, cy), (cx + s * 0.52, cy + s * 0.26)], lw * 0.9, c);
        }
        Tool::MeasureList => {
            // Clean 3-row bullet list with antialiased circular dots.
            for k in [-1.0f32, 0.0, 1.0] {
                let y = cy + k * s * 0.58;
                cv.circle(cx - s * 0.74, y, (lw * 0.72).max(1.3), c);
                draw_stroke(cv, &[(cx - s * 0.34, y), (cx + s * 0.88, y)], lw, c);
            }
        }
        Tool::Outlines => {
            // Bookmark ribbon + clean nested TOC lines.
            draw_stroke(
                cv,
                &[
                    (cx - s * 0.82, cy - s * 0.78),
                    (cx - s * 0.18, cy - s * 0.78),
                    (cx - s * 0.18, cy + s * 0.82),
                    (cx - s * 0.50, cy + s * 0.46),
                    (cx - s * 0.82, cy + s * 0.82),
                    (cx - s * 0.82, cy - s * 0.78),
                ],
                lw * 0.95,
                c,
            );
            draw_stroke(cv, &[(cx + s * 0.08, cy - s * 0.54), (cx + s * 0.88, cy - s * 0.54)], lw, c);
            draw_stroke(cv, &[(cx + s * 0.24, cy), (cx + s * 0.88, cy)], lw, c);
            draw_stroke(cv, &[(cx + s * 0.08, cy + s * 0.54), (cx + s * 0.78, cy + s * 0.54)], lw, c);
        }
        tool @ (Tool::RotateCcw | Tool::RotateCw) => {
            // Small page rectangle + curved directional arrow (symmetric mirror for CCW vs CW).
            let ccw = tool == Tool::RotateCcw;
            let mx = |px: f32| if ccw { px } else { 2.0 * cx - px };
            let (px0, px1) = (mx(cx - s * 0.20), mx(cx + s * 0.78));
            cv.rrect_stroke(px0.min(px1), cy - s * 0.04, px0.max(px1), cy + s * 0.86, s * 0.14, lw, c);

            let (acx, acy, r) = (cx - s * 0.08, cy + s * 0.02, s * 0.74);
            let (a0, a1) = (-2.42_f32, -0.58_f32);
            let pts: Vec<(f32, f32)> = arc(acx, acy, r, a0, a1, 18)
                .into_iter()
                .map(|(x, y)| (mx(x), y))
                .collect();
            draw_stroke(cv, &pts, lw, c);
            // Chevron arrowhead at `a0` pointing in the CCW direction (mirrored automatically for CW).
            let (tip_x, tip_y) = (acx + r * a0.cos(), acy + r * a0.sin());
            let (tx, ty) = (a0.sin(), -a0.cos());
            let len = s * 0.40;
            let wing = |k: f32| {
                let (sn, cs) = k.sin_cos();
                let wx = tip_x - (tx * cs - ty * sn) * len;
                let wy = tip_y - (tx * sn + ty * cs) * len;
                (mx(wx), wy)
            };
            draw_stroke(cv, &[wing(0.75), (mx(tip_x), tip_y), wing(-0.75)], lw, c);
        }
        Tool::SplitView => {
            // Two independent split panes with a center divider and staggered text lines.
            cv.rrect_stroke(cx - s * 0.90, cy - s * 0.72, cx + s * 0.90, cy + s * 0.72, s * 0.22, lw, c);
            draw_stroke(cv, &[(cx, cy - s * 0.72), (cx, cy + s * 0.72)], lw * 1.1, c);
            draw_stroke(cv, &[(cx - s * 0.62, cy - s * 0.26), (cx - s * 0.24, cy - s * 0.26)], lw * 0.85, c);
            draw_stroke(cv, &[(cx - s * 0.62, cy + s * 0.14), (cx - s * 0.24, cy + s * 0.14)], lw * 0.85, c);
            draw_stroke(cv, &[(cx + s * 0.24, cy - s * 0.08), (cx + s * 0.62, cy - s * 0.08)], lw * 0.85, c);
            draw_stroke(cv, &[(cx + s * 0.24, cy + s * 0.32), (cx + s * 0.62, cy + s * 0.32)], lw * 0.85, c);
        }
        Tool::Spread => {
            // Open two-page book spread icon.
            cv.rrect_stroke(cx - s * 0.92, cy - s * 0.72, cx, cy + s * 0.72, s * 0.20, lw, c);
            cv.rrect_stroke(cx, cy - s * 0.72, cx + s * 0.92, cy + s * 0.72, s * 0.20, lw, c);
        }
        Tool::PageTheme => {
            // Crisp crescent moon reading-mode icon.
            let outer = arc_band(cx + s * 0.04, cy, s * 0.72, lw * 0.95, 0.55, 5.10);
            cv.poly(&outer, c);
            let inner = arc_band(cx + s * 0.34, cy - s * 0.16, s * 0.50, lw * 0.9, 1.35, 4.35);
            cv.poly(&inner, c);
        }
        Tool::Print => {
            // Crisp printer icon: top paper, middle body, bottom output sheet.
            draw_stroke(
                cv,
                &[
                    (cx - s * 0.50, cy - s * 0.34),
                    (cx - s * 0.50, cy - s * 0.86),
                    (cx + s * 0.50, cy - s * 0.86),
                    (cx + s * 0.50, cy - s * 0.34),
                ],
                lw * 0.95,
                c,
            );
            cv.rrect_stroke(cx - s * 0.88, cy - s * 0.34, cx + s * 0.88, cy + s * 0.38, s * 0.24, lw, c);
            draw_stroke(
                cv,
                &[
                    (cx - s * 0.50, cy + s * 0.16),
                    (cx - s * 0.50, cy + s * 0.86),
                    (cx + s * 0.50, cy + s * 0.86),
                    (cx + s * 0.50, cy + s * 0.16),
                ],
                lw * 0.95,
                c,
            );
            cv.circle(cx + s * 0.52, cy - s * 0.04, (lw * 0.65).max(1.2), c);
        }
        Tool::Settings => {
            // Crisp gear icon: antialiased ring + 8 radial teeth.
            cv.poly(&arc_band(cx, cy, s * 0.50, lw, 0.0, std::f32::consts::TAU), c);
            let r_in = s * 0.58;
            let r_out = s * 0.90;
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                let (ca, sa) = (a.cos(), a.sin());
                draw_stroke(
                    cv,
                    &[(cx + ca * r_in, cy + sa * r_in), (cx + ca * r_out, cy + sa * r_out)],
                    lw * 1.1,
                    c,
                );
            }
        }
        Tool::Overflow => {
            // Double right-chevron (») for responsive overflow menu.
            let dx = s * 0.34;
            let dy = s * 0.48;
            let off = s * 0.28;
            draw_stroke(
                cv,
                &[(cx - off - dx * 0.6, cy - dy), (cx - off + dx * 0.5, cy), (cx - off - dx * 0.6, cy + dy)],
                lw * 1.05,
                c,
            );
            draw_stroke(
                cv,
                &[(cx + off - dx * 0.6, cy - dy), (cx + off + dx * 0.5, cy), (cx + off - dx * 0.6, cy + dy)],
                lw * 1.05,
                c,
            );
        }
        Tool::PageField => {}
    }
}

/// Etiqueta fija con su esquina superior izquierda en (x, y) (la escala que
/// se está usando al medir).
pub fn draw_badge(cv: &mut Canvas, text: &mut Text, x: f64, y: f64, label: &str, scale: f32) {
    let size = 13.0 * scale;
    let pad = 9.0 * scale;
    let dot = 8.0 * scale;
    let w = pad + dot + 8.0 * scale + text.width(label, size) + pad;
    let h = size + 14.0 * scale;
    let (x0, y0) = (x as f32, y as f32);
    cv.rrect_framed(x0, y0, x0 + w, y0 + h, 7.0 * scale, SURFACE_DARK, BORDER);
    cv.circle(x0 + pad + dot * 0.5, y0 + h * 0.5, dot * 0.45, ACCENT);
    text.draw(cv, x0 + pad + dot + 8.0 * scale, y0 + h * 0.5 + size * 0.36, label, size, TEXT);
}

/// Etiqueta de la escala al medir: el texto, la fiabilidad en su color y,
/// si se puede confirmar, un botón (p. ej. «Es correcta»). Devuelve el
/// recuadro de la etiqueta y el del botón.
#[allow(clippy::too_many_arguments)]
pub fn draw_scale_badge(
    cv: &mut Canvas,
    text: &mut Text,
    x: f64,
    y: f64,
    label: &str,
    trust: &str,
    color: u32,
    button: Option<&str>,
    mouse: Option<(f64, f64)>,
    scale: f32,
) -> (IRect, Option<IRect>) {
    let size = 12.5 * scale;
    let pad = 10.0 * scale;
    let gap = 10.0 * scale;
    let dot_space = 16.0 * scale;
    let tw = text.width(trust, size);
    let bw = button.map(|b| text.width(b, size) + 22.0 * scale).unwrap_or(0.0);
    let max = cv.w as f32 - x as f32 - 14.0 * scale - tw - bw - 3.0 * pad - gap - dot_space;
    let label = text.fit(label, size, max.max(60.0 * scale));
    let lw = text.width(&label, size);
    let h = (30.0 * scale).round();
    let (x0, y0) = (x as f32, y as f32);
    let w = pad + dot_space + lw + gap + tw + pad;
    cv.rrect_framed(x0, y0, x0 + w, y0 + h, 7.0 * scale, 0x1E2026, BORDER);
    cv.circle(x0 + pad + 4.0 * scale, y0 + h * 0.5, 4.0 * scale, color);
    let base = y0 + h * 0.5 + size * 0.36;
    text.draw(cv, x0 + pad + dot_space, base, &label, size, TEXT);
    text.draw(cv, x0 + pad + dot_space + lw + gap, base, trust, size, color);
    let rect = (x0 as i32, y0 as i32, (x0 + w) as i32, (y0 + h) as i32);
    let btn = button.map(|b| {
        let bx0 = x0 + w + 6.0 * scale;
        let r = (bx0 as i32, y0 as i32, (bx0 + bw) as i32, (y0 + h) as i32);
        let over = mouse.is_some_and(|(mx, my)| {
            (mx as i32) >= r.0 && (mx as i32) < r.2 && (my as i32) >= r.1 && (my as i32) < r.3
        });
        cv.rrect(bx0, y0, bx0 + bw, y0 + h, 7.0 * scale, if over { 0xF0BC5E } else { color });
        text.draw(cv, bx0 + 11.0 * scale, base, b, size, 0x181A1E);
        r
    });
    (rect, btn)
}

/// Etiqueta oscura junto al cursor (la medida mientras se dibuja).
pub fn draw_tag(cv: &mut Canvas, text: &mut Text, x: f64, y: f64, label: &str, scale: f32) {
    let size = 12.5 * scale;
    let pad = 8.0 * scale;
    let w = text.width(label, size) + 2.0 * pad;
    let h = size + 12.0 * scale;
    let mut x0 = x as f32 + 16.0 * scale;
    let mut y0 = y as f32 + 14.0 * scale;
    if x0 + w > cv.w as f32 - 4.0 {
        x0 = x as f32 - 16.0 * scale - w;
    }
    if y0 + h > cv.h as f32 - 4.0 {
        y0 = y as f32 - 14.0 * scale - h;
    }
    cv.rrect_framed(x0, y0, x0 + w, y0 + h, 6.0 * scale, SURFACE_DARK, BORDER);
    text.draw(cv, x0 + pad, y0 + h * 0.5 + size * 0.36, label, size, TEXT);
}

/// Draws the toolbar at `y = 0` (width of `cv`, height `Toolbar::height`).
pub fn draw_toolbar(
    cv: &mut Canvas,
    text: &mut Text,
    st: &ToolbarState,
    mouse: Option<(f64, f64)>,
    scale: f32,
) -> Toolbar {
    draw_toolbar_at(cv, text, st, mouse, 0, scale)
}

/// Draws the toolbar starting at vertical offset `y_off` (e.g. below `TabBar`).
/// When hovering a button, renders a crisp tooltip directly beneath the bar.
pub fn draw_toolbar_at(
    cv: &mut Canvas,
    text: &mut Text,
    st: &ToolbarState,
    mouse: Option<(f64, f64)>,
    y_off: i32,
    scale: f32,
) -> Toolbar {
    let h = Toolbar::height(scale) as i32;
    let w = cv.w as i32;
    cv.fill(0, y_off, w, y_off + h, BAR);
    cv.fill(0, y_off + h - 1, w, y_off + h, BAR_EDGE);
    let bw = (34.0 * scale) as i32;
    let bh = (32.0 * scale) as i32;
    let y0 = y_off + (h - bh) / 2;
    let gap = (10.0 * scale) as i32;
    let s = 8.2 * scale;
    let pad_l = (6.0 * scale) as i32;
    let pad_r = (6.0 * scale) as i32;
    let field_w = (114.0 * scale) as i32;
    let zoom_w = (70.0 * scale) as i32;
    let measure_w = bw + (10.0 * scale) as i32;
    let d = st.has_doc;

    enum LeftEntry {
        Btn(Tool, bool, i32),
        Sep,
        ZoomPct(i32),
    }

    let left_entries = [
        LeftEntry::Btn(Tool::Thumbs, d, bw),
        LeftEntry::Sep,
        LeftEntry::Btn(Tool::Open, true, bw),
        LeftEntry::Btn(Tool::Save, d && st.dirty, bw),
        LeftEntry::Btn(Tool::Undo, d && st.can_undo, bw),
        LeftEntry::Sep,
        LeftEntry::Btn(Tool::PrevPage, d && st.page > 0, bw),
        LeftEntry::Btn(Tool::PageField, d, field_w),
        LeftEntry::Btn(Tool::NextPage, d && st.page + 1 < st.pages, bw),
        LeftEntry::Sep,
        LeftEntry::Btn(Tool::ZoomOut, d, bw),
        LeftEntry::ZoomPct(zoom_w),
        LeftEntry::Btn(Tool::ZoomIn, d, bw),
        LeftEntry::Btn(Tool::FitPage, d, bw),
        LeftEntry::Btn(Tool::FitWidth, d, bw),
        LeftEntry::Sep,
        LeftEntry::Btn(Tool::AddText, d, bw),
        LeftEntry::Btn(Tool::EditText, d, bw),
        LeftEntry::Btn(Tool::Sign, d, bw),
        LeftEntry::Btn(Tool::Image, d, bw),
        LeftEntry::Sep,
        LeftEntry::Btn(Tool::Highlight, d, bw),
        LeftEntry::Btn(Tool::Underline, d, bw),
        LeftEntry::Btn(Tool::StrikeOut, d, bw),
        LeftEntry::Btn(Tool::Note, d, bw),
        LeftEntry::Btn(Tool::Pen, d, bw),
        LeftEntry::Btn(Tool::Rect, d, bw),
        LeftEntry::Btn(Tool::Ellipse, d, bw),
        LeftEntry::Btn(Tool::Arrow, d, bw),
        LeftEntry::Btn(Tool::Cover, d, bw),
        LeftEntry::Sep,
        LeftEntry::Btn(Tool::Measure, d, measure_w),
        LeftEntry::Btn(Tool::MeasureList, d, bw),
    ];

    let left_total: i32 = pad_l
        + left_entries
            .iter()
            .map(|e| match *e {
                LeftEntry::Btn(_, _, wid) => wid,
                LeftEntry::Sep => gap,
                LeftEntry::ZoomPct(zw) => zw,
            })
            .sum::<i32>();

    let right_core = [
        (Tool::Layers, d && st.has_layers),
        (Tool::Search, d),
        (Tool::Reload, d),
    ];
    let right_secondary = [
        (Tool::Print, d),
        (Tool::PageTheme, d),
        (Tool::Spread, d),
        (Tool::SplitView, d),
        (Tool::RotateCw, d),
        (Tool::RotateCcw, d),
        (Tool::Outlines, d),
    ];

    let sep_w = (1.0 * scale).max(1.0) as i32;
    let draw_sep = |x: &mut i32, cv: &mut Canvas| {
        let sx = *x + gap / 2;
        cv.fill(sx, y0 + bh / 4, sx + sep_w, y0 + bh - bh / 4, 0x313644);
        *x += gap;
    };

    let mut items: Vec<(Tool, IRect, bool)> = Vec::new();
    let mut overflow: Vec<(Tool, bool)> = Vec::new();
    let mut zoom_x_drawn: Option<i32> = None;

    let right_all_w = (1 + right_core.len() + right_secondary.len()) as i32 * bw + pad_r;
    if left_total + (8.0 * scale) as i32 + right_all_w <= w {
        // Everything fits cleanly without overflow; preserve exact desktop layout.
        let mut x = pad_l;
        for entry in &left_entries {
            match *entry {
                LeftEntry::Btn(t, on, wid) => {
                    items.push((t, (x, y0, x + wid, y0 + bh), on));
                    x += wid;
                }
                LeftEntry::Sep => draw_sep(&mut x, cv),
                LeftEntry::ZoomPct(zw) => {
                    zoom_x_drawn = Some(x);
                    x += zw;
                }
            }
        }
        let mut rx = w - pad_r - bw;
        items.push((Tool::Settings, (rx, y0, rx + bw, y0 + bh), true));
        for &(t, on) in right_core.iter().chain(right_secondary.iter()) {
            rx -= bw;
            items.push((t, (rx, y0, rx + bw, y0 + bh), on));
        }
    } else {
        // Responsive layout: reserve pinned right tools + overflow (`»`) button so icons never overlap.
        let overflow_pad = (4.0 * scale) as i32;
        let overflow_slot = bw + overflow_pad * 2;
        let mut rx = (w - pad_r - bw).max(0);
        if rx + bw <= w {
            items.push((Tool::Settings, (rx, y0, rx + bw, y0 + bh), true));
        } else {
            rx = w;
        }
        let mut overflow_right_core: Vec<(Tool, bool)> = Vec::new();
        for &(t, on) in &right_core {
            if rx - bw >= pad_l + overflow_slot {
                rx -= bw;
                items.push((t, (rx, y0, rx + bw, y0 + bh), on));
            } else {
                overflow_right_core.push((t, on));
            }
        }
        let left_max_x = (rx - overflow_slot).max(pad_l);
        let mut x = pad_l;
        let mut pending_sep = false;
        let mut overflowed_left = false;
        let mut overflow_left: Vec<(Tool, bool)> = Vec::new();
        for entry in &left_entries {
            match *entry {
                LeftEntry::Sep => {
                    if !overflowed_left && x > pad_l {
                        pending_sep = true;
                    }
                }
                LeftEntry::ZoomPct(zw) => {
                    if !overflowed_left && x + zw <= left_max_x {
                        zoom_x_drawn = Some(x);
                        x += zw;
                    } else {
                        overflowed_left = true;
                    }
                }
                LeftEntry::Btn(t, on, wid) => {
                    let need = wid + if pending_sep { gap } else { 0 };
                    if !overflowed_left && x + need <= left_max_x {
                        if pending_sep {
                            draw_sep(&mut x, cv);
                            pending_sep = false;
                        }
                        items.push((t, (x, y0, x + wid, y0 + bh), on));
                        x += wid;
                    } else {
                        overflowed_left = true;
                        pending_sep = false;
                        if t != Tool::PageField {
                            overflow_left.push((t, on));
                        }
                    }
                }
            }
        }
        let mut overflow_right_sec: Vec<(Tool, bool)> = Vec::new();
        for &(t, on) in &right_secondary {
            if !overflowed_left && rx - bw >= x + overflow_slot {
                rx -= bw;
                items.push((t, (rx, y0, rx + bw, y0 + bh), on));
            } else {
                overflow_right_sec.push((t, on));
            }
        }
        overflow.extend(overflow_left);
        overflow_right_sec.reverse();
        overflow.extend(overflow_right_sec);
        overflow_right_core.reverse();
        overflow.extend(overflow_right_core);

        if !overflow.is_empty() {
            let ox = rx - bw - overflow_pad;
            if ox >= x && ox + bw <= rx {
                let any_on = overflow.iter().any(|&(_, on)| on);
                items.push((Tool::Overflow, (ox, y0, ox + bw, y0 + bh), any_on));
            }
        }
    }

    let is_tool_active = |t: Tool| -> bool {
        match t {
            Tool::Thumbs => st.thumbs_on,
            Tool::Outlines => st.outlines_on,
            Tool::SplitView => st.split_on,
            Tool::Spread => st.page_layout != crate::layout::PageLayout::Single,
            Tool::PageTheme => st.page_theme != crate::viewer::PageTheme::Normal,
            Tool::Layers => st.layers_on,
            Tool::MeasureList => st.measures_on,
            Tool::Search => st.search_on,
            Tool::Overflow => st.overflow_open || overflow.iter().any(|&(ot, on)| on && match ot {
                Tool::Thumbs => st.thumbs_on,
                Tool::Outlines => st.outlines_on,
                Tool::SplitView => st.split_on,
                Tool::Spread => st.page_layout != crate::layout::PageLayout::Single,
                Tool::PageTheme => st.page_theme != crate::viewer::PageTheme::Normal,
                Tool::Layers => st.layers_on,
                Tool::MeasureList => st.measures_on,
                Tool::Search => st.search_on,
                _ => st.placing == Some(ot),
            }),
            _ => st.placing == Some(t),
        }
    };

    let hover = mouse.and_then(|(mx, my)| {
        let (mx, my) = (mx as i32, my as i32);
        items
            .iter()
            .find(|(_, r, _)| mx >= r.0 && mx < r.2 && my >= r.1 && my < r.3)
            .map(|(t, _, on)| (*t, *on))
    });
    for (t, r, on) in &items {
        let active = is_tool_active(*t);
        let over = hover == Some((*t, true)) && *on;
        if *t == Tool::PageField {
            let fx0 = r.0 as f32 + 4.0 * scale;
            let fx1 = r.2 as f32 - 4.0 * scale;
            let fy0 = r.1 as f32 + 3.0 * scale;
            let fy1 = r.3 as f32 - 3.0 * scale;
            let editing = st.goto.is_some();
            if editing {
                cv.rrect_framed(fx0, fy0, fx1, fy1, 7.0 * scale, 0xFFFFFF, ACCENT);
            } else {
                cv.rrect_framed(
                    fx0,
                    fy0,
                    fx1,
                    fy1,
                    7.0 * scale,
                    0x14171D,
                    if over { 0x4E5668 } else { 0x2F3440 },
                );
            }
            let label = match &st.goto {
                Some(g) => format!("{g}|"),
                None if d => format!("{} / {}", st.page + 1, st.pages),
                None => "—".into(),
            };
            let size = 12.5 * scale;
            let lw = text.width(&label, size);
            let base = (r.1 + r.3) as f32 / 2.0 + size * 0.36;
            text.draw(
                cv,
                (fx0 + fx1) / 2.0 - lw / 2.0,
                base,
                &label,
                size,
                if editing { 0x111111 } else { TEXT },
            );
            continue;
        }
        if active {
            cv.rrect_framed(
                r.0 as f32 + 2.0 * scale,
                r.1 as f32 + 1.0 * scale,
                r.2 as f32 - 2.0 * scale,
                r.3 as f32 - 1.0 * scale,
                7.0 * scale,
                ACTIVE_BG,
                ACTIVE_BORDER,
            );
        } else if over {
            cv.rrect(
                r.0 as f32 + 2.0 * scale,
                r.1 as f32 + 1.0 * scale,
                r.2 as f32 - 2.0 * scale,
                r.3 as f32 - 1.0 * scale,
                7.0 * scale,
                HOVER,
            );
        }
        let col = if !on {
            0x4F5563
        } else if active {
            ACTIVE_ICON
        } else {
            TEXT
        };
        let (mut cx, cy) = ((r.0 + r.2) as f32 / 2.0, (r.1 + r.3) as f32 / 2.0);
        if *t == Tool::Measure {
            cx -= 5.0 * scale;
            let (ax, ay, k) = (r.2 as f32 - 9.0 * scale, cy + 1.0 * scale, 2.8 * scale);
            draw_stroke(cv, &[(ax - k, ay - k * 0.4), (ax, ay + k * 0.5), (ax + k, ay - k * 0.4)], (1.3 * scale).max(1.0), col);
        }
        icon(cv, *t, cx, cy, s, col);
        if *t == Tool::Save && st.dirty {
            cv.circle(r.2 as f32 - 7.5 * scale, r.1 as f32 + 6.5 * scale, 2.8 * scale, 0xF5B041);
        }
    }
    // Zoom percentage pill (only drawn when it fits without colliding).
    if d {
        if let Some(zoom_x) = zoom_x_drawn {
            let label = format!("{:.0}%", st.zoom_pct);
            let size = 12.5 * scale;
            let lw = text.width(&label, size);
            let base = (y0 + y0 + bh) as f32 / 2.0 + size * 0.36;
            text.draw(cv, zoom_x as f32 + (zoom_w as f32 - lw) / 2.0, base, &label, size, TEXT);
        }
    }
    // Tooltip under hovered button.
    if let Some((t, _)) = hover {
        let bar = Toolbar { items: items.clone(), overflow: Vec::new() };
        if let Some((_, r, _)) = bar.item_at(mouse.unwrap().0, mouse.unwrap().1) {
            let tip = t.tip();
            let size = 12.0 * scale;
            let tw = text.width(tip, size) as i32 + (18.0 * scale) as i32;
            let th = (26.0 * scale) as i32;
            let tx = ((r.0 + r.2) / 2 - tw / 2).clamp(6, (w - tw - 6).max(6));
            let ty = y_off + h + (6.0 * scale) as i32;
            cv.rrect_framed(tx as f32, ty as f32, (tx + tw) as f32, (ty + th) as f32, 7.0 * scale, SURFACE_DARK, BORDER);
            text.draw(
                cv,
                tx as f32 + 9.0 * scale,
                ty as f32 + th as f32 / 2.0 + size * 0.36,
                tip,
                size,
                TEXT,
            );
        }
    }
    Toolbar { items, overflow }
}

// ----------------------------------------------------------------------
// Miniaturas
// ----------------------------------------------------------------------

/// Botones de la cabecera del panel de miniaturas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThumbAction {
    RotateLeft,
    RotateRight,
    Delete,
    Insert,
    Extract,
}

impl ThumbAction {
    fn tip(self) -> &'static str {
        use crate::i18n::pick;
        match self {
            ThumbAction::RotateLeft => pick("Rotate left", "Girar a la izquierda", "Nach links drehen", "Pivoter à gauche", "Girar à esquerda", "Ruota a sinistra"),
            ThumbAction::RotateRight => pick("Rotate right", "Girar a la derecha", "Nach rechts drehen", "Pivoter à droite", "Girar à direita", "Ruota a destra"),
            ThumbAction::Delete => pick("Delete pages (Del)", "Borrar páginas (Supr)", "Seiten löschen (Entf)", "Supprimer les pages (Suppr)", "Excluir páginas (Del)", "Elimina pagine (Canc)"),
            ThumbAction::Insert => pick("Insert another PDF after", "Insertar otro PDF detrás", "Weiteres PDF dahinter einfügen", "Insérer un autre PDF après", "Inserir outro PDF depois", "Inserisci un altro PDF dopo"),
            ThumbAction::Extract => pick("Extract to a new PDF", "Extraer a un PDF nuevo", "In neues PDF extrahieren", "Extraire vers un nouveau PDF", "Extrair para um novo PDF", "Estrai in un nuovo PDF"),
        }
    }
}

/// Panel de miniaturas de las páginas, a la izquierda: navegar y organizar.
pub struct Thumbs {
    pub open: bool,
    scroll: f32,
    /// Página actual en el último dibujo (para seguirla al cambiar).
    last_current: Option<usize>,
    /// Miniaturas ya reducidas: (página, puntero de la vista previa, ancho) → píxeles.
    cache: HashMap<(usize, usize, u32), Arc<(u32, u32, Vec<u32>)>>,
    /// Páginas seleccionadas para organizar.
    pub selected: std::collections::BTreeSet<usize>,
    /// Última página clicada (para seleccionar un rango con Mayús).
    pub anchor: Option<usize>,
    /// Arrastrando páginas: hueco donde caerían (0..=n).
    pub drop_at: Option<usize>,
}

impl Default for Thumbs {
    fn default() -> Self {
        Self::new()
    }
}

impl Thumbs {
    pub fn new() -> Thumbs {
        Thumbs {
            open: false,
            scroll: 0.0,
            last_current: None,
            cache: HashMap::new(),
            selected: Default::default(),
            anchor: None,
            drop_at: None,
        }
    }

    pub fn width(&self, scale: f32) -> u32 {
        if self.open {
            (190.0 * scale) as u32
        } else {
            0
        }
    }

    pub fn header_height(scale: f32) -> f32 {
        40.0 * scale
    }

    /// Posición vertical de cada miniatura (bajo la cabecera, sin desplazar):
    /// (inicio, alto de la imagen), y el alto total.
    fn layout(n: usize, aspect: &dyn Fn(usize) -> f32, w: f32, scale: f32) -> (Vec<(f32, f32)>, f32) {
        let pad = 16.0 * scale;
        let label = 22.0 * scale;
        let tw = w - 2.0 * pad;
        let mut y = pad;
        let mut v = Vec::with_capacity(n);
        for i in 0..n {
            let th = (tw * aspect(i)).clamp(tw * 0.3, tw * 1.8);
            v.push((y, th));
            y += th + label + 8.0 * scale;
        }
        (v, y + pad)
    }

    pub fn wheel(&mut self, dy: f32) {
        self.scroll = (self.scroll - dy).max(0.0);
    }

    /// Botones de la cabecera: (acción, rectángulo).
    fn header_buttons(w: f32, scale: f32) -> Vec<(ThumbAction, IRect)> {
        let hh = Self::header_height(scale) as i32;
        let acts = [
            ThumbAction::RotateLeft,
            ThumbAction::RotateRight,
            ThumbAction::Delete,
            ThumbAction::Insert,
            ThumbAction::Extract,
        ];
        let bw = ((w - 8.0 * scale) / acts.len() as f32) as i32;
        let x0 = (4.0 * scale) as i32;
        acts.iter()
            .enumerate()
            .map(|(i, a)| (*a, (x0 + bw * i as i32, 4, x0 + bw * (i as i32 + 1), hh - 4)))
            .collect()
    }

    /// Botón de la cabecera bajo el ratón (coordenadas relativas al panel).
    pub fn header_hit(&self, x: f32, y: f32, w: f32, scale: f32) -> Option<ThumbAction> {
        let (x, y) = (x as i32, y as i32);
        Self::header_buttons(w, scale)
            .into_iter()
            .find(|(_, r)| x >= r.0 && x < r.2 && y >= r.1 && y < r.3)
            .map(|(a, _)| a)
    }

    /// Página bajo un clic (coordenadas relativas al panel).
    pub fn click(&self, x: f32, y: f32, n: usize, aspect: &dyn Fn(usize) -> f32, w: f32, scale: f32) -> Option<usize> {
        let hh = Self::header_height(scale);
        if y < hh {
            return None;
        }
        let (pos, _) = Self::layout(n, aspect, w, scale);
        let yy = y - hh + self.scroll;
        let pad = 16.0 * scale;
        if x < pad * 0.5 || x > w - pad * 0.5 {
            return None;
        }
        pos.iter()
            .position(|&(top, th)| yy >= top - 4.0 && yy <= top + th + 22.0 * scale)
    }

    /// Hueco (0..=n) donde caerían unas páginas soltadas a la altura `y`.
    pub fn drop_index(&self, y: f32, n: usize, aspect: &dyn Fn(usize) -> f32, w: f32, scale: f32) -> usize {
        let hh = Self::header_height(scale);
        let (pos, _) = Self::layout(n, aspect, w, scale);
        let yy = y - hh + self.scroll;
        pos.iter().position(|&(top, th)| yy < top + th / 2.0).unwrap_or(n)
    }

    /// Clic en una miniatura con las teclas de selección habituales.
    pub fn select_click(&mut self, page: usize, ctrl: bool, shift: bool) {
        if shift {
            let a = self.anchor.unwrap_or(page);
            if !ctrl {
                self.selected.clear();
            }
            for i in a.min(page)..=a.max(page) {
                self.selected.insert(i);
            }
        } else if ctrl {
            if !self.selected.remove(&page) {
                self.selected.insert(page);
            }
            self.anchor = Some(page);
        } else {
            self.selected.clear();
            self.selected.insert(page);
            self.anchor = Some(page);
        }
    }

    /// Dibuja el panel en `cv` (que es solo el panel). `get` da la vista
    /// previa de una página si ya está. Devuelve las páginas visibles.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        cv: &mut Canvas,
        text: &mut Text,
        n: usize,
        current: usize,
        aspect: &dyn Fn(usize) -> f32,
        get: &dyn Fn(usize) -> Option<Arc<crate::engine::Bitmap>>,
        mouse: Option<(f32, f32)>,
        scale: f32,
    ) -> (usize, usize) {
        let (w, h) = (cv.w as f32, cv.h as f32);
        let hh = Self::header_height(scale);
        cv.fill(0, 0, cv.w as i32, cv.h as i32, BG);
        cv.fill(cv.w as i32 - (1.0 * scale).max(1.0) as i32, 0, cv.w as i32, cv.h as i32, EDGE);
        self.selected.retain(|&i| i < n);
        let mut range = (0, 0);
        if n > 0 {
            let (pos, total) = Self::layout(n, aspect, w, scale);
            let list_h = h - hh;
            // Seguir la página actual cuando cambia (al desplazar el documento).
            if self.last_current != Some(current) {
                self.last_current = Some(current);
                let (top, th) = pos[current.min(n - 1)];
                if top < self.scroll + 8.0 || top + th + 30.0 * scale > self.scroll + list_h {
                    self.scroll = top - list_h / 3.0;
                }
            }
            self.scroll = self.scroll.clamp(0.0, (total - list_h).max(0.0));
            let pad = 16.0 * scale;
            let tw = w - 2.0 * pad;
            let first = pos.partition_point(|&(top, th)| top + th + 30.0 * scale < self.scroll);
            let mut last = first;
            let hover = mouse.and_then(|(mx, my)| self.click(mx, my, n, aspect, w, scale));
            for (i, &(top, th)) in pos.iter().enumerate().skip(first) {
                let y = top - self.scroll + hh;
                if y > h {
                    break;
                }
                last = i;
                let (x0, y0) = (pad, y);
                let b = (3.0 * scale).max(2.0);
                let sel = self.selected.contains(&i);
                // Fondo de selección; marco azul la actual, gris bajo el ratón.
                if sel {
                    cv.rrect(
                        x0 - 2.0 * b,
                        y0 - 2.0 * b,
                        x0 + tw + 2.0 * b,
                        y0 + th + 22.0 * scale,
                        6.0 * scale,
                        0x2A384E,
                    );
                }
                if i == current {
                    cv.rrect(x0 - b, y0 - b, x0 + tw + b, y0 + th + b, 4.0 * scale, ACCENT);
                } else if hover == Some(i) {
                    cv.rrect(x0 - b, y0 - b, x0 + tw + b, y0 + th + b, 4.0 * scale, 0x565C68);
                } else {
                    cv.fill((x0 - 1.0) as i32, (y0 - 1.0) as i32, (x0 + tw + 1.0) as i32, (y0 + th + 1.0) as i32, 0x181A1F);
                }
                cv.fill(x0 as i32, y0 as i32, (x0 + tw) as i32, (y0 + th) as i32, 0xFFFFFF);
                if let Some(bmp) = get(i) {
                    let dw = tw.round() as u32;
                    let dh = th.round() as u32;
                    let key = (i, Arc::as_ptr(&bmp) as usize, dw);
                    let img = self
                        .cache
                        .entry(key)
                        .or_insert_with(|| Arc::new((dw, dh, downscale(&bmp, dw, dh))))
                        .clone();
                    let (iw, ih, px) = (&img.0, &img.1, &img.2);
                    for yy in 0..*ih {
                        let sy = y0 as i32 + yy as i32;
                        if sy < hh as i32 || sy >= cv.h as i32 {
                            continue;
                        }
                        let row = &px[(yy * iw) as usize..((yy + 1) * iw) as usize];
                        let dx0 = x0 as usize;
                        let len = (*iw as usize).min(cv.w.saturating_sub(dx0));
                        let o = sy as usize * cv.w + dx0;
                        cv.px[o..o + len].copy_from_slice(&row[..len]);
                    }
                }
                // Número de página.
                let label = (i + 1).to_string();
                let size = 12.0 * scale;
                let lw = text.width(&label, size);
                text.draw(
                    cv,
                    x0 + tw / 2.0 - lw / 2.0,
                    y0 + th + 16.0 * scale,
                    &label,
                    size,
                    if i == current || sel { TEXT } else { DIM },
                );
            }
            // Línea donde caerían las páginas arrastradas.
            if let Some(k) = self.drop_at {
                let y = if k < n {
                    pos[k].0 - 8.0 * scale
                } else {
                    let (top, th) = pos[n - 1];
                    top + th + 26.0 * scale
                } - self.scroll
                    + hh;
                let t = (3.0 * scale).max(2.0);
                cv.fill((pad * 0.5) as i32, (y - t / 2.0) as i32, (w - pad * 0.5) as i32, (y + t / 2.0) as i32, ACCENT);
            }
            range = (first, last);
        }
        // Cabecera (encima de la lista).
        cv.fill(0, 0, cv.w as i32 - 1, hh as i32, BG);
        cv.fill(0, hh as i32 - 1, cv.w as i32 - 1, hh as i32, EDGE);
        let hover_btn = mouse.and_then(|(mx, my)| self.header_hit(mx, my, w, scale));
        for (a, r) in Self::header_buttons(w, scale) {
            if hover_btn == Some(a) {
                cv.rrect(
                    r.0 as f32 + 2.0 * scale,
                    r.1 as f32 + 1.0 * scale,
                    r.2 as f32 - 2.0 * scale,
                    r.3 as f32 - 1.0 * scale,
                    5.0 * scale,
                    if a == ThumbAction::Delete { 0x8F3232 } else { 0x333741 },
                );
            }
            let (cx, cy) = ((r.0 + r.2) as f32 / 2.0, (r.1 + r.3) as f32 / 2.0);
            thumb_icon(cv, a, cx, cy, 8.0 * scale, TEXT);
        }
        // Ayuda del botón bajo el ratón.
        if let Some(a) = hover_btn {
            let tip = a.tip();
            let size = 11.5 * scale;
            let tw = (text.width(tip, size) + 16.0 * scale) as i32;
            let th = (24.0 * scale) as i32;
            let tx = ((w as i32 - tw) / 2).max(4);
            let ty = hh as i32 + (5.0 * scale) as i32;
            cv.rrect_framed(tx as f32, ty as f32, (tx + tw) as f32, (ty + th) as f32, 5.0 * scale, SURFACE_DARK, BORDER);
            text.draw(cv, tx as f32 + 8.0 * scale, ty as f32 + th as f32 / 2.0 + size * 0.36, tip, size, TEXT);
        }
        // Que la caché no crezca sin límite.
        if self.cache.len() > 400 {
            self.cache.clear();
        }
        range
    }
}

/// Iconos de la cabecera de miniaturas.
fn thumb_icon(cv: &mut Canvas, a: ThumbAction, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (s / 6.0).max(1.2);
    match a {
        ThumbAction::RotateLeft | ThumbAction::RotateRight => {
            let left = a == ThumbAction::RotateLeft;
            let r = s * 0.62;
            let (a0, a1) = if left { (-2.6f32, 1.3f32) } else { (1.84f32, 5.74f32) };
            cv.poly(&arc_band(cx, cy + s * 0.1, r, t * 1.3, a0, a1), c);
            let ang = if left { a0 } else { a1 };
            let (ax, ay) = (cx + r * ang.cos(), cy + s * 0.1 + r * ang.sin());
            if left {
                cv.poly(&[(ax - s * 0.55, ay + s * 0.05), (ax + s * 0.35, ay - s * 0.45), (ax + s * 0.25, ay + s * 0.5)], c);
            } else {
                cv.poly(&[(ax + s * 0.55, ay + s * 0.05), (ax - s * 0.35, ay - s * 0.45), (ax - s * 0.25, ay + s * 0.5)], c);
            }
        }
        ThumbAction::Delete => {
            // Papelera.
            cv.fill((cx - s * 0.8) as i32, (cy - s * 0.6) as i32, (cx + s * 0.8) as i32, (cy - s * 0.6 + t) as i32, c);
            cv.fill((cx - s * 0.25) as i32, (cy - s * 0.85) as i32, (cx + s * 0.25) as i32, (cy - s * 0.6) as i32, c);
            frame(cv, cx - s * 0.6, cy - s * 0.45, cx + s * 0.6, cy + s * 0.85, t, c);
            cv.fill((cx - t / 2.0) as i32, (cy - s * 0.25) as i32, (cx + t / 2.0).ceil() as i32, (cy + s * 0.65) as i32, c);
        }
        ThumbAction::Insert => {
            frame(cv, cx - s * 0.65, cy - s * 0.85, cx + s * 0.65, cy + s * 0.85, t, c);
            cv.fill((cx - s * 0.35) as i32, (cy - t / 2.0) as i32, (cx + s * 0.35) as i32, (cy + t / 2.0).ceil() as i32, c);
            cv.fill((cx - t / 2.0) as i32, (cy - s * 0.35) as i32, (cx + t / 2.0).ceil() as i32, (cy + s * 0.35) as i32, c);
        }
        ThumbAction::Extract => {
            frame(cv, cx - s * 0.85, cy - s * 0.55, cx + s * 0.35, cy + s * 0.85, t, c);
            // Flecha saliendo arriba a la derecha.
            cv.poly(
                &[
                    (cx - s * 0.2 - t * 0.6, cy + s * 0.05 + t * 0.6),
                    (cx - s * 0.2 + t * 0.6, cy + s * 0.05 - t * 0.6),
                    (cx + s * 0.55 + t * 0.6, cy - s * 0.7 + t * 0.6),
                    (cx + s * 0.55 - t * 0.6, cy - s * 0.7 - t * 0.6),
                ],
                c,
            );
            cv.poly(&[(cx + s * 0.85, cy - s * 0.95), (cx + s * 0.85, cy - s * 0.3), (cx + s * 0.2, cy - s * 0.95)], c);
        }
    }
}

/// Reduce una vista previa a `w`×`h` promediando (se lee bien el contenido).
fn downscale(b: &crate::engine::Bitmap, w: u32, h: u32) -> Vec<u32> {
    let (bw, bh) = (b.w.max(1), b.h.max(1));
    let mut out = vec![0xFFFFFFu32; (w * h) as usize];
    for y in 0..h {
        let sy0 = y * bh / h;
        let sy1 = ((y + 1) * bh / h).max(sy0 + 1).min(bh);
        for x in 0..w {
            let sx0 = x * bw / w;
            let sx1 = ((x + 1) * bw / w).max(sx0 + 1).min(bw);
            let (mut r, mut g, mut bb, mut n) = (0u32, 0u32, 0u32, 0u32);
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let c = b.px[(sy * bw + sx) as usize];
                    r += c >> 16 & 0xFF;
                    g += c >> 8 & 0xFF;
                    bb += c & 0xFF;
                    n += 1;
                }
            }
            if n > 0 {
                out[(y * w + x) as usize] = (r / n) << 16 | (g / n) << 8 | (bb / n);
            }
        }
    }
    out
}

// ----------------------------------------------------------------------
// Barras de desplazamiento
// ----------------------------------------------------------------------

/// Una barra de desplazamiento colocada en pantalla.
#[derive(Clone, Copy, Debug)]
pub struct Scrollbar {
    pub vertical: bool,
    /// Guía completa.
    pub track: IRect,
    /// Tirador.
    pub thumb: IRect,
    /// Posición, parte visible y total (en las unidades del documento).
    pub pos: f64,
    pub view: f64,
    pub total: f64,
}

impl Scrollbar {
    pub fn thickness(scale: f32) -> i32 {
        (12.0 * scale) as i32
    }

    /// Coloca la barra en el borde derecho (vertical) o inferior (horizontal)
    /// de una zona de `w`×`h`. `None` si todo cabe y no hace falta.
    pub fn layout(vertical: bool, w: i32, h: i32, pos: f64, view: f64, total: f64, both: bool, scale: f32) -> Option<Scrollbar> {
        if total <= view + 0.5 || total <= 0.0 {
            return None;
        }
        let t = Self::thickness(scale);
        // Si hay dos barras, cada una deja libre la esquina.
        let corner = if both { t } else { 0 };
        let track = if vertical {
            (w - t, 0, w, h - corner)
        } else {
            (0, h - t, w - corner, h)
        };
        let len = (if vertical { track.3 - track.1 } else { track.2 - track.0 }) as f64;
        let min_thumb = 32.0 * scale as f64;
        let tl = (len * view / total).max(min_thumb).min(len);
        let free = len - tl;
        let p = (pos / (total - view)).clamp(0.0, 1.0);
        let start = (free * p) as i32;
        let thumb = if vertical {
            (track.0, track.1 + start, track.2, track.1 + start + tl as i32)
        } else {
            (track.0 + start, track.1, track.0 + start + tl as i32, track.3)
        };
        Some(Scrollbar { vertical, track, thumb, pos, view, total })
    }

    pub fn in_track(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as i32, y as i32);
        x >= self.track.0 && x < self.track.2 && y >= self.track.1 && y < self.track.3
    }

    pub fn in_thumb(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as i32, y as i32);
        x >= self.thumb.0 && x < self.thumb.2 && y >= self.thumb.1 && y < self.thumb.3
    }

    /// Posición del documento para el tirador arrastrado: `along` es la
    /// coordenada del ratón a lo largo de la barra y `grab` dónde se cogió
    /// el tirador (desde su inicio).
    pub fn pos_for(&self, along: f64, grab: f64) -> f64 {
        let (t0, t1, th0, th1) = if self.vertical {
            (self.track.1, self.track.3, self.thumb.1, self.thumb.3)
        } else {
            (self.track.0, self.track.2, self.thumb.0, self.thumb.2)
        };
        let free = ((t1 - t0) - (th1 - th0)).max(1) as f64;
        let p = ((along - grab - t0 as f64) / free).clamp(0.0, 1.0);
        p * (self.total - self.view)
    }

    /// Inicio del tirador a lo largo de la barra.
    pub fn thumb_start(&self) -> f64 {
        (if self.vertical { self.thumb.1 } else { self.thumb.0 }) as f64
    }

    pub fn draw(&self, cv: &mut Canvas, hover: bool, dragging: bool, scale: f32) {
        let (x0, y0, x1, y1) = self.track;
        cv.fill(x0, y0, x1, y1, 0x222429);
        let m = (3.0 * scale) as i32;
        let (a, b, c, d) = self.thumb;
        let (a, b, c, d) = if self.vertical {
            (a + m, b + m / 2, c - m, d - m / 2)
        } else {
            (a + m / 2, b + m, c - m / 2, d - m)
        };
        let col = if dragging {
            0xB8BCC4
        } else if hover {
            0x8E929A
        } else {
            0x5E636E
        };
        let rad = ((c - a).min(d - b) as f32) * 0.5;
        cv.rrect(a as f32, b as f32, c as f32, d as f32, rad, col);
    }
}

/// Globo junto al tirador con la página a la que se va al arrastrar.
pub fn draw_scroll_bubble(cv: &mut Canvas, text: &mut Text, bar: &Scrollbar, label: &str, scale: f32) {
    let size = 12.5 * scale;
    let tw = text.width(label, size) as i32 + (22.0 * scale) as i32;
    let th = (30.0 * scale) as i32;
    let (_, b, _, d) = bar.thumb;
    let x1 = bar.track.0 - (8.0 * scale) as i32;
    let x0 = x1 - tw;
    let cy = (b + d) / 2;
    let y0 = (cy - th / 2).clamp(4, (cv.h as i32 - th - 4).max(4));
    cv.rrect_framed(x0 as f32, y0 as f32, x1 as f32, (y0 + th) as f32, 6.0 * scale, 0x1E2026, BORDER);
    text.draw(cv, x0 as f32 + 11.0 * scale, y0 as f32 + th as f32 / 2.0 + size * 0.36, label, size, TEXT);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tirador_ida_y_vuelta() {
        // Documento de 10.000 pt, se ven 500, en la posición 3.000.
        let b = Scrollbar::layout(true, 800, 600, 3000.0, 500.0, 10000.0, false, 1.0).unwrap();
        // Coger el tirador por su inicio y soltarlo donde está: misma posición.
        let p = b.pos_for(b.thumb_start(), 0.0);
        assert!((p - 3000.0).abs() < 30.0, "{p}");
        // Arriba del todo y abajo del todo.
        assert_eq!(b.pos_for(-50.0, 0.0), 0.0);
        assert_eq!(b.pos_for(10_000.0, 0.0), 9500.0);
        // Si todo cabe, no hay barra.
        assert!(Scrollbar::layout(true, 800, 600, 0.0, 500.0, 400.0, false, 1.0).is_none());
    }
}

// ----------------------------------------------------------------------
// Menú desplegable (opciones de un campo)
// ----------------------------------------------------------------------

/// Lista de opciones colocada bajo (o sobre) una caja.
pub struct Menu {
    pub items: Vec<String>,
    pub rect: IRect,
    item_h: i32,
    pad_y: i32,
    cols: usize,
    rows: usize,
    col_w: i32,
    pub selected: Option<usize>,
    footer: Option<String>,
    footer_h: i32,
}

impl Menu {
    pub fn layout(text: &Text, items: Vec<String>, anchor: (f64, f64, f64, f64), area: (i32, i32), selected: Option<usize>, scale: f32) -> Menu {
        Self::layout_with_footer(text, items, None, anchor, area, selected, scale)
    }

    pub fn layout_with_footer(
        text: &Text,
        items: Vec<String>,
        footer: Option<String>,
        anchor: (f64, f64, f64, f64),
        area: (i32, i32),
        selected: Option<usize>,
        scale: f32,
    ) -> Menu {
        let size = 13.0 * scale;
        let item_h = (28.0 * scale) as i32;
        let pad_y = (5.0 * scale) as i32;
        let margin = (6.0 * scale) as i32;
        let footer_h = if footer.is_some() { (26.0 * scale) as i32 } else { 0 };
        let footer_w = footer
            .as_deref()
            .map(|f| text.width(f, 11.5 * scale) as i32)
            .unwrap_or(0);
        let col_w = items
            .iter()
            .map(|s| text.width(s, size) as i32)
            .max()
            .unwrap_or(0)
            .max(footer_w)
            .max((anchor.2 - anchor.0) as i32)
            + (30.0 * scale) as i32;
        let avail_h = (area.1 - 2 * margin - 2 * pad_y - footer_h).max(item_h);
        let max_rows_vert = (avail_h / item_h).max(1) as usize;
        let below_h = (area.1 - margin - (anchor.3 as i32 + margin) - 2 * pad_y - footer_h).max(0);
        let rows_below = (below_h / item_h) as usize;

        let (cols, rows) = if items.len() <= 12 && items.len() <= max_rows_vert {
            (1, items.len().max(1))
        } else if items.len() <= rows_below.min(20) {
            (1, items.len().max(1))
        } else if items.len() > 1 && col_w * 2 <= area.0 - 2 * margin {
            (2, items.len().div_ceil(2).min(max_rows_vert).max(1))
        } else {
            (1, items.len().min(max_rows_vert).max(1))
        };

        let w = (col_w * cols as i32).min((area.0 - 2 * margin).max(col_w));
        let col_w = (w / cols as i32).max(1);
        let h = item_h * rows as i32 + 2 * pad_y + footer_h;
        let x0 = (anchor.0 as i32).clamp(margin, (area.0 - w - margin).max(margin));
        let mut y0 = anchor.3 as i32 + (6.0 * scale) as i32;
        if y0 + h > area.1 - margin {
            let above = anchor.1 as i32 - h - (6.0 * scale) as i32;
            if above >= margin {
                y0 = above;
            } else {
                // Neither side fits fully: keep on the side with more space without covering the anchor if possible.
                let space_below = area.1 - margin - (anchor.3 as i32 + (6.0 * scale) as i32);
                let space_above = anchor.1 as i32 - margin - (anchor.3 as i32 - anchor.1 as i32).max(0) - (6.0 * scale) as i32;
                let _ = space_above;
                y0 = if space_below >= anchor.1 as i32 - margin - (6.0 * scale) as i32 {
                    (area.1 - margin - h).max(margin)
                } else {
                    margin
                };
            }
        }
        Menu {
            items,
            rect: (x0, y0, x0 + w, y0 + h),
            item_h,
            pad_y,
            cols,
            rows,
            col_w,
            selected,
            footer,
            footer_h,
        }
    }

    pub fn hit(&self, x: f64, y: f64) -> Option<usize> {
        let (x, y) = (x as i32, y as i32);
        let items_bottom = self.rect.3 - self.pad_y - self.footer_h;
        if x < self.rect.0 || x >= self.rect.2 || y < self.rect.1 + self.pad_y || y >= items_bottom {
            return None;
        }
        let col = ((x - self.rect.0) / self.col_w.max(1)) as usize;
        let row = ((y - (self.rect.1 + self.pad_y)) / self.item_h) as usize;
        if col >= self.cols || row >= self.rows {
            return None;
        }
        let i = col * self.rows + row;
        (i < self.items.len()).then_some(i)
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as i32, y as i32);
        x >= self.rect.0 && x < self.rect.2 && y >= self.rect.1 && y < self.rect.3
    }

    pub fn draw(&self, cv: &mut Canvas, text: &mut Text, mouse: Option<(f64, f64)>, scale: f32) {
        let (x0, y0, x1, y1) = self.rect;
        cv.rrect_framed(x0 as f32, y0 as f32, x1 as f32, y1 as f32, 8.0 * scale, 0x22242A, BORDER);
        let hover = mouse.and_then(|(x, y)| self.hit(x, y));
        let size = 12.5 * scale;
        let inset = 5.0 * scale;
        let items_bottom = y1 - self.pad_y - self.footer_h;
        if self.cols > 1 {
            for c in 1..self.cols {
                let dx = x0 + c as i32 * self.col_w;
                cv.fill(dx, y0 + self.pad_y, dx + 1, items_bottom, 0x2E3340);
            }
        }
        let max_vis = self.cols * self.rows;
        for (i, item) in self.items.iter().enumerate().take(max_vis) {
            let col = i / self.rows;
            let row = i % self.rows;
            let cx0 = x0 + col as i32 * self.col_w;
            let cx1 = cx0 + self.col_w;
            let iy = y0 + self.pad_y + self.item_h * row as i32;
            if hover == Some(i) {
                cv.rrect(
                    cx0 as f32 + inset,
                    iy as f32 + 1.0 * scale,
                    cx1 as f32 - inset,
                    (iy + self.item_h) as f32 - 1.0 * scale,
                    5.0 * scale,
                    0x2D4B7A,
                );
            } else if self.selected == Some(i) {
                cv.rrect(
                    cx0 as f32 + inset,
                    iy as f32 + 1.0 * scale,
                    cx1 as f32 - inset,
                    (iy + self.item_h) as f32 - 1.0 * scale,
                    5.0 * scale,
                    0x2A3649,
                );
            }
            let tc = if hover == Some(i) { 0xFFFFFF } else { TEXT };
            text.draw(cv, cx0 as f32 + 15.0 * scale, iy as f32 + self.item_h as f32 / 2.0 + size * 0.36, item, size, tc);
        }
        if let Some(footer) = &self.footer {
            let fy = items_bottom + (2.0 * scale) as i32;
            cv.fill(x0 + (10.0 * scale) as i32, fy, x1 - (10.0 * scale) as i32, fy + 1, 0x2E3340);
            let fsz = 11.2 * scale;
            text.draw(
                cv,
                x0 as f32 + 15.0 * scale,
                fy as f32 + (self.footer_h as f32) * 0.55 + fsz * 0.32,
                footer,
                fsz,
                DIM,
            );
        }
    }
}

// ----------------------------------------------------------------------
// Trazos y panel para dibujar la firma
// ----------------------------------------------------------------------

/// Rasteriza un trazo grueso (con uniones y remates redondeados) una sola vez
/// sobre su caja envolvente y llama a `cb(x, y, cov)` por cada tramo.
fn rasterize_stroke(
    cv_w: usize,
    cv_h: usize,
    pts: &[(f32, f32)],
    width: f32,
    mut cb: impl FnMut(i32, i32, &[u8]),
) {
    if pts.is_empty() {
        return;
    }
    let r = (width / 2.0).max(0.6);
    let (mut x0, mut y0, mut x1, mut y1) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
    for &(x, y) in pts {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    let pad = r + 2.0;
    let bx0 = ((x0 - pad).floor() as i32).clamp(0, cv_w as i32);
    let by0 = ((y0 - pad).floor() as i32).clamp(0, cv_h as i32);
    let bx1 = ((x1 + pad).ceil() as i32).clamp(0, cv_w as i32);
    let by1 = ((y1 + pad).ceil() as i32).clamp(0, cv_h as i32);
    if bx1 <= bx0 || by1 <= by0 {
        return;
    }
    let ox = bx0 as f32;
    let oy = by0 as f32;
    let mut ras = Rasterizer::new((bx1 - bx0) as u32, (by1 - by0) as u32);
    for w in pts.windows(2) {
        let ((ax, ay), (bx, by)) = (w[0], w[1]);
        let (dx, dy) = (bx - ax, by - ay);
        let len = (dx * dx + dy * dy).sqrt();
        if len < 0.01 {
            continue;
        }
        let (nx, ny) = (-dy / len * r, dx / len * r);
        let (ax, ay, bx, by) = (ax - ox, ay - oy, bx - ox, by - oy);
        // Orientación positiva garantizada para que nonzero una los solapes.
        ras.add_polygon(&[
            Pt::new(ax - nx, ay - ny),
            Pt::new(bx - nx, by - ny),
            Pt::new(bx + nx, by + ny),
            Pt::new(ax + nx, ay + ny),
        ]);
    }
    // Círculo unidad de 10 lados (orientación positiva) para uniones y remates.
    const N: usize = 10;
    const UNIT: [(f32, f32); N] = [
        (1.0, 0.0),
        (0.809017, 0.58778524),
        (0.309017, 0.95105654),
        (-0.309017, 0.95105654),
        (-0.809017, 0.58778524),
        (-1.0, 0.0),
        (-0.809017, -0.58778524),
        (-0.309017, -0.95105654),
        (0.309017, -0.95105654),
        (0.809017, -0.58778524),
    ];
    let mut ring = [Pt::default(); N];
    for &(x, y) in pts {
        let (cx, cy) = (x - ox, y - oy);
        for (dst, &(ux, uy)) in ring.iter_mut().zip(&UNIT) {
            *dst = Pt::new(cx + ux * r, cy + uy * r);
        }
        ras.add_polygon(&ring);
    }
    ras.render(false, |y, x, cov| {
        cb(bx0 + x as i32, by0 + y as i32, cov);
    });
}

/// Dibuja una línea quebrada gruesa (con extremos redondeados aproximados)
/// en una sola pasada de rasterizado sobre la caja del trazo.
pub fn draw_stroke(cv: &mut Canvas, pts: &[(f32, f32)], width: f32, c: u32) {
    draw_stroke_clipped(cv, pts, width, c, 0);
}

/// Igual que `draw_stroke`, recortando por arriba en `min_y` (p. ej. bajo la barra superior).
pub fn draw_stroke_clipped(cv: &mut Canvas, pts: &[(f32, f32)], width: f32, c: u32, min_y: i32) {
    let (w, h) = (cv.w, cv.h);
    rasterize_stroke(w, h, pts, width, |px0, py, cov| {
        if py < min_y {
            return;
        }
        for (i, &v) in cov.iter().enumerate() {
            cv.blend(px0 + i as i32, py, v, c);
        }
    });
}

/// Dibuja un trazo de subrayador (fusión multiplicar directa, sin reservar un
/// búfer temporal del tamaño del trazo).
pub fn draw_stroke_multiply(cv: &mut Canvas, pts: &[(f32, f32)], width: f32, c: u32, min_y: i32) {
    let (w, h) = (cv.w, cv.h);
    let (cr, cg, cb) = ((c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF);
    rasterize_stroke(w, h, pts, width, |px0, py, cov| {
        if py < min_y || py < 0 || py as usize >= h {
            return;
        }
        let row = py as usize * w;
        for (i, &v) in cov.iter().enumerate() {
            if v == 0 {
                continue;
            }
            let x = px0 + i as i32;
            if x < 0 || x as usize >= w {
                continue;
            }
            let d = &mut cv.px[row + x as usize];
            let dv = *d;
            let (dr, dg, db) = ((dv >> 16) & 0xFF, (dv >> 8) & 0xFF, dv & 0xFF);
            let (sr, sg, sb) = if v == 255 {
                (cr, cg, cb)
            } else {
                let a = v as u32;
                let ia = 255 - a;
                (
                    (((cr * a + 255 * ia) + 128) * 257) >> 16,
                    (((cg * a + 255 * ia) + 128) * 257) >> 16,
                    (((cb * a + 255 * ia) + 128) * 257) >> 16,
                )
            };
            let r = (((dr * sr) + 128) * 257) >> 16;
            let g = (((dg * sg) + 128) * 257) >> 16;
            let b = (((db * sb) + 128) * 257) >> 16;
            *d = (r << 16) | (g << 8) | b;
        }
    });
}

/// Botones del panel de firma.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadButton {
    Clear,
    ImportImage,
    Cancel,
    Accept,
}

/// Panel para dibujar la firma con el ratón (o el dedo).
pub struct SignPad {
    /// Trazos en píxeles relativos a la zona de dibujo.
    pub strokes: Vec<Vec<(f32, f32)>>,
    area: IRect,
    rect: IRect,
    buttons: Vec<(PadButton, &'static str, IRect)>,
}

impl SignPad {
    /// Modal signature drawing dialog centered in a `w`×`h` window.
    pub fn new(w: i32, h: i32, scale: f32) -> SignPad {
        use crate::i18n::pick;
        let pw = ((600.0 * scale) as i32).min(w - 20);
        let ph = (324.0 * scale) as i32;
        let x0 = (w - pw) / 2;
        let y0 = ((h - ph) / 2).max(10);
        let m = (20.0 * scale) as i32;
        let area = (x0 + m, y0 + (46.0 * scale) as i32, x0 + pw - m, y0 + ph - (66.0 * scale) as i32);
        let bh = (34.0 * scale) as i32;
        let by = y0 + ph - m / 2 - bh - (6.0 * scale) as i32;
        let clear_w = (88.0 * scale) as i32;
        let img_w = (132.0 * scale) as i32;
        let cancel_w = (96.0 * scale) as i32;
        let ok_w = (126.0 * scale) as i32;
        let gap = (8.0 * scale) as i32;
        let buttons = vec![
            (
                PadButton::Clear,
                pick("Clear", "Borrar", "Löschen", "Effacer", "Limpar", "Cancella"),
                (x0 + m, by, x0 + m + clear_w, by + bh),
            ),
            (
                PadButton::ImportImage,
                pick("Import image", "Usar imagen", "Bild laden", "Image…", "Usar imagem", "Usa immagine"),
                (x0 + m + clear_w + gap, by, x0 + m + clear_w + gap + img_w, by + bh),
            ),
            (
                PadButton::Cancel,
                pick("Cancel", "Cancelar", "Abbrechen", "Annuler", "Cancelar", "Annulla"),
                (x0 + pw - m - ok_w - gap - cancel_w, by, x0 + pw - m - ok_w - gap, by + bh),
            ),
            (
                PadButton::Accept,
                pick("Use signature", "Usar firma", "Verwenden", "Utiliser", "Usar assinatura", "Usa firma"),
                (x0 + pw - m - ok_w, by, x0 + pw - m, by + bh),
            ),
        ];
        SignPad {
            strokes: Vec::new(),
            area,
            rect: (x0, y0, x0 + pw, y0 + ph),
            buttons,
        }
    }

    pub fn in_area(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as i32, y as i32);
        x >= self.area.0 && x < self.area.2 && y >= self.area.1 && y < self.area.3
    }

    pub fn hit(&self, x: f64, y: f64) -> Option<PadButton> {
        let (x, y) = (x as i32, y as i32);
        self.buttons
            .iter()
            .find(|(_, _, r)| x >= r.0 && x < r.2 && y >= r.1 && y < r.3)
            .map(|(b, _, _)| *b)
    }

    /// Añade un punto (al trazo actual o a uno nuevo).
    pub fn point(&mut self, x: f64, y: f64, new_stroke: bool) {
        let p = (
            (x as i32).clamp(self.area.0, self.area.2) as f32 - self.area.0 as f32,
            (y as i32).clamp(self.area.1, self.area.3) as f32 - self.area.1 as f32,
        );
        if new_stroke || self.strokes.is_empty() {
            self.strokes.push(vec![p]);
        } else if let Some(s) = self.strokes.last_mut() {
            if s.last().is_none_or(|q| (q.0 - p.0).abs() + (q.1 - p.1).abs() > 1.0) {
                s.push(p);
            }
        }
    }

    /// Firma normalizada: ancho 1, y hacia arriba (como en PDF).
    pub fn normalized(&self) -> Option<Vec<Vec<(f32, f32)>>> {
        let pts = self.strokes.iter().flatten();
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in pts {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        if x0 > x1 {
            return None;
        }
        let s = 1.0 / (x1 - x0).max(y1 - y0).max(1.0);
        Some(
            self.strokes
                .iter()
                .map(|st| st.iter().map(|&(x, y)| ((x - x0) * s, (y1 - y) * s)).collect())
                .collect(),
        )
    }

    pub fn draw(&self, cv: &mut Canvas, text: &mut Text, mouse: Option<(f64, f64)>, scale: f32) {
        use crate::i18n::pick;
        // Dim the background behind the modal dialog.
        for p in cv.px.iter_mut() {
            let (r, g, b) = (*p >> 16 & 0xFF, *p >> 8 & 0xFF, *p & 0xFF);
            *p = (r * 2 / 5) << 16 | (g * 2 / 5) << 8 | (b * 2 / 5);
        }
        let (x0, y0, x1, y1) = self.rect;
        cv.rrect_framed(x0 as f32, y0 as f32, x1 as f32, y1 as f32, 12.0 * scale, BG, BORDER);
        let title = pick(
            "Draw your signature",
            "Dibuja tu firma",
            "Unterschrift zeichnen",
            "Dessinez votre signature",
            "Desenhe sua assinatura",
            "Disegna la tua firma",
        );
        text.draw(cv, x0 as f32 + 20.0 * scale, y0 as f32 + 30.0 * scale, title, 15.0 * scale, TEXT);
        let (a0, a1, a2, a3) = self.area;
        cv.rrect(a0 as f32, a1 as f32, a2 as f32, a3 as f32, 8.0 * scale, 0xFFFFFF);
        // Baseline guide.
        cv.fill(a0 + 20, a3 - (40.0 * scale) as i32, a2 - 20, a3 - (40.0 * scale) as i32 + 1, 0xC6CBD4);
        if self.strokes.is_empty() {
            let hint = pick(
                "Sign here with your mouse or trackpad",
                "Firma aquí con el ratón o trackpad",
                "Hier mit Maus oder Trackpad unterschreiben",
                "Signez ici avec la souris ou le trackpad",
                "Assine aqui com o mouse ou trackpad",
                "Firma qui con il mouse o il trackpad",
            );
            let hsz = 13.0 * scale;
            let hw = text.width(hint, hsz);
            text.draw(
                cv,
                (a0 + a2) as f32 * 0.5 - hw * 0.5,
                (a1 + a3) as f32 * 0.5 - 6.0 * scale,
                hint,
                hsz,
                0x9CA3AF,
            );
        }
        for s in &self.strokes {
            let pts: Vec<(f32, f32)> = s.iter().map(|&(x, y)| (x + a0 as f32, y + a1 as f32)).collect();
            draw_stroke(cv, &pts, 2.6 * scale, 0x10204A);
        }
        let hover = mouse.and_then(|(x, y)| self.hit(x, y));
        for (b, label, r) in &self.buttons {
            let accent = *b == PadButton::Accept;
            let col = match (accent, hover == Some(*b)) {
                (true, true) => 0x5E9BFF,
                (true, false) => ACCENT,
                (false, true) => HOVER,
                (false, false) => BUTTON,
            };
            cv.rrect(r.0 as f32, r.1 as f32, r.2 as f32, r.3 as f32, 7.0 * scale, col);
            let size = 13.0 * scale;
            let lw = text.width(label, size);
            text.draw(
                cv,
                (r.0 + r.2) as f32 / 2.0 - lw / 2.0,
                (r.1 + r.3) as f32 / 2.0 + size * 0.36,
                label,
                size,
                0xFFFFFF,
            );
        }
    }
}

/// Actions in the floating signature placement bar (resize before placing,
/// redraw/change saved signature, import signature image, or delete stored signature).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignBarHit {
    Smaller,
    Larger,
    Redraw,
    ImportImage,
    DeleteSaved,
}

/// Rendered floating bar shown at the top of the document viewport while
/// placing a saved signature.
pub struct SignBar {
    pub rect: IRect,
    items: Vec<(SignBarHit, IRect)>,
}

impl SignBar {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as i32, y as i32);
        x >= self.rect.0 && x < self.rect.2 && y >= self.rect.1 && y < self.rect.3
    }

    pub fn hit(&self, x: f64, y: f64) -> Option<SignBarHit> {
        let (x, y) = (x as i32, y as i32);
        self.items
            .iter()
            .find(|(_, r)| x >= r.0 && x < r.2 && y >= r.1 && y < r.3)
            .map(|(h, _)| *h)
    }
}

/// Draws the floating signature toolbar: live width adjustment (`−  150pt  +`),
/// `Change signature`, `Import image`, and `Delete`.
pub fn draw_sign_bar(
    cv: &mut Canvas,
    text: &mut Text,
    sign_width_pt: f64,
    mouse: Option<(f64, f64)>,
    scale: f32,
) -> SignBar {
    use crate::i18n::pick;
    let size = 12.5 * scale;
    let pad = (8.0 * scale) as i32;
    let btn_pad = (10.0 * scale) as i32;
    let step_w = (28.0 * scale) as i32;
    let val_lbl = format!("{:.0} pt", sign_width_pt);
    let val_w = (text.width(&val_lbl, size) as i32 + (12.0 * scale) as i32).max((52.0 * scale) as i32);
    let sep_w = (12.0 * scale) as i32;
    let redraw_lbl = pick(
        "Draw new",
        "Dibujar otra",
        "Neu zeichnen",
        "Redessiner",
        "Desenhar nova",
        "Ridisegna",
    );
    let img_lbl = pick("Import image", "Usar imagen", "Bild laden", "Importer image", "Usar imagem", "Usa immagine");
    let delete_lbl = pick("Delete", "Borrar", "Löschen", "Supprimer", "Excluir", "Elimina");
    let redraw_w = text.width(redraw_lbl, size) as i32 + btn_pad * 2;
    let img_w = text.width(img_lbl, size) as i32 + btn_pad * 2;
    let delete_w = text.width(delete_lbl, size) as i32 + btn_pad * 2;
    let gap = (4.0 * scale) as i32;
    let h = (36.0 * scale) as i32;
    let w = pad * 2 + step_w * 2 + val_w + sep_w + redraw_w + gap + img_w + gap + delete_w;
    let x0 = ((cv.w as i32 - w) / 2).max(8);
    let y0 = (10.0 * scale) as i32;
    let rect = (x0, y0, x0 + w, y0 + h);

    cv.rrect_framed(x0 as f32, y0 as f32, (x0 + w) as f32, (y0 + h) as f32, 10.0 * scale, SURFACE_DARK, BORDER);

    let mut items = Vec::new();
    let mut x = x0 + pad;
    let by0 = y0 + (4.0 * scale) as i32;
    let by1 = y0 + h - (4.0 * scale) as i32;
    let cy = (by0 + by1) as f32 * 0.5;
    let base = cy + size * 0.35;
    let is_over = |r: IRect| {
        mouse.is_some_and(|(mx, my)| {
            let (ix, iy) = (mx as i32, my as i32);
            ix >= r.0 && ix < r.2 && iy >= r.1 && iy < r.3
        })
    };

    // '−' smaller button
    let r_minus = (x, by0, x + step_w, by1);
    if is_over(r_minus) {
        cv.rrect(r_minus.0 as f32, r_minus.1 as f32, r_minus.2 as f32, r_minus.3 as f32, 6.0 * scale, HOVER);
    }
    let mcx = (r_minus.0 + r_minus.2) as f32 * 0.5;
    draw_stroke(cv, &[(mcx - 5.0 * scale, cy), (mcx + 5.0 * scale, cy)], (1.6 * scale).max(1.2), TEXT);
    items.push((SignBarHit::Smaller, r_minus));
    x += step_w;

    // Width readout ("150 pt")
    let vw = text.width(&val_lbl, size);
    text.draw(cv, x as f32 + (val_w as f32 - vw) * 0.5, base, &val_lbl, size, TEXT);
    x += val_w;

    // '+' larger button
    let r_plus = (x, by0, x + step_w, by1);
    if is_over(r_plus) {
        cv.rrect(r_plus.0 as f32, r_plus.1 as f32, r_plus.2 as f32, r_plus.3 as f32, 6.0 * scale, HOVER);
    }
    let pcx = (r_plus.0 + r_plus.2) as f32 * 0.5;
    draw_stroke(cv, &[(pcx - 5.0 * scale, cy), (pcx + 5.0 * scale, cy)], (1.6 * scale).max(1.2), TEXT);
    draw_stroke(cv, &[(pcx, cy - 5.0 * scale), (pcx, cy + 5.0 * scale)], (1.6 * scale).max(1.2), TEXT);
    items.push((SignBarHit::Larger, r_plus));
    x += step_w;

    // Vertical divider
    let sx = x + sep_w / 2;
    cv.fill(sx, y0 + (8.0 * scale) as i32, sx + 1, y0 + h - (8.0 * scale) as i32, EDGE);
    x += sep_w;

    // 'Draw new' button
    let r_redraw = (x, by0, x + redraw_w, by1);
    if is_over(r_redraw) {
        cv.rrect(r_redraw.0 as f32, r_redraw.1 as f32, r_redraw.2 as f32, r_redraw.3 as f32, 6.0 * scale, HOVER);
    }
    text.draw(cv, (r_redraw.0 + btn_pad) as f32, base, redraw_lbl, size, ACTIVE_ICON);
    items.push((SignBarHit::Redraw, r_redraw));
    x += redraw_w + gap;

    // 'Import image' button
    let r_img = (x, by0, x + img_w, by1);
    if is_over(r_img) {
        cv.rrect(r_img.0 as f32, r_img.1 as f32, r_img.2 as f32, r_img.3 as f32, 6.0 * scale, HOVER);
    }
    text.draw(cv, (r_img.0 + btn_pad) as f32, base, img_lbl, size, TEXT);
    items.push((SignBarHit::ImportImage, r_img));
    x += img_w + gap;

    // 'Delete' saved signature button
    let r_del = (x, by0, x + delete_w, by1);
    let over_del = is_over(r_del);
    if over_del {
        cv.rrect(r_del.0 as f32, r_del.1 as f32, r_del.2 as f32, r_del.3 as f32, 6.0 * scale, 0x452A30);
    }
    text.draw(cv, (r_del.0 + btn_pad) as f32, base, delete_lbl, size, if over_del { 0xFF8A8A } else { DIM });
    items.push((SignBarHit::DeleteSaved, r_del));

    SignBar { rect, items }
}

// ----------------------------------------------------------------------
// Document Outlines (Table of Contents / Bookmarks) sidebar panel
// ----------------------------------------------------------------------

/// Action emitted when clicking a row in `OutlinePanel`.
#[derive(Clone, Debug, PartialEq)]
pub enum OutlineAction {
    Jump(motor::nav::NavTarget),
    Toggle(Vec<usize>),
}

struct FlatOutlineRow<'a> {
    path: Vec<usize>,
    depth: usize,
    item: &'a motor::nav::OutlineItem,
    has_children: bool,
    expanded: bool,
}

/// Collapsible Table of Contents / Bookmarks sidebar panel.
#[derive(Clone, Default)]
pub struct OutlinePanel {
    pub open: bool,
    pub scroll: f32,
    collapsed: std::collections::HashSet<Vec<usize>>,
    expanded: std::collections::HashSet<Vec<usize>>,
}

impl OutlinePanel {
    pub fn width(&self, scale: f32) -> u32 {
        if self.open { (260.0 * scale) as u32 } else { 0 }
    }

    pub fn reset(&mut self) {
        self.scroll = 0.0;
        self.collapsed.clear();
        self.expanded.clear();
    }

    pub fn toggle_node(&mut self, path: Vec<usize>, items: &[motor::nav::OutlineItem]) {
        let default_open = Self::node_default_open(items, &path);
        let currently_open = self.is_expanded(&path, default_open);
        if currently_open {
            self.expanded.remove(&path);
            self.collapsed.insert(path);
        } else {
            self.collapsed.remove(&path);
            self.expanded.insert(path);
        }
    }

    fn is_expanded(&self, path: &[usize], default_open: bool) -> bool {
        if self.expanded.contains(path) {
            true
        } else if self.collapsed.contains(path) {
            false
        } else {
            default_open
        }
    }

    fn node_default_open(items: &[motor::nav::OutlineItem], path: &[usize]) -> bool {
        let mut cur = items;
        let mut last = None;
        for &idx in path {
            let Some(it) = cur.get(idx) else { return false };
            last = Some(it.open);
            cur = &it.children;
        }
        last.unwrap_or(false)
    }

    fn flatten<'a>(&self, items: &'a [motor::nav::OutlineItem]) -> Vec<FlatOutlineRow<'a>> {
        let mut out = Vec::new();
        let mut path = Vec::new();
        self.flatten_rec(items, 0, &mut path, &mut out);
        out
    }

    fn flatten_rec<'a>(
        &self,
        items: &'a [motor::nav::OutlineItem],
        depth: usize,
        path: &mut Vec<usize>,
        out: &mut Vec<FlatOutlineRow<'a>>,
    ) {
        for (i, item) in items.iter().enumerate() {
            path.push(i);
            let has_children = !item.children.is_empty();
            let expanded = has_children && self.is_expanded(path, item.open);
            out.push(FlatOutlineRow {
                path: path.clone(),
                depth,
                item,
                has_children,
                expanded,
            });
            if expanded {
                self.flatten_rec(&item.children, depth + 1, path, out);
            }
            path.pop();
        }
    }

    fn metrics(scale: f32) -> (f32, f32, f32) {
        (42.0 * scale, 28.0 * scale, 12.5 * scale)
    }

    pub fn wheel(&mut self, dy: f32, items: &[motor::nav::OutlineItem], h: u32, scale: f32) {
        let (head, row, _) = Self::metrics(scale);
        let rows = self.flatten(items).len();
        let content = rows as f32 * row;
        let view = (h as f32 - head).max(1.0);
        self.scroll = (self.scroll - dy).clamp(0.0, (content - view).max(0.0));
    }

    pub fn click(&self, x: f32, y: f32, items: &[motor::nav::OutlineItem], scale: f32) -> Option<OutlineAction> {
        let (head, row, _) = Self::metrics(scale);
        if y < head {
            return None;
        }
        let rows = self.flatten(items);
        let idx = ((y - head + self.scroll) / row) as usize;
        let r = rows.get(idx)?;
        let indent = 10.0 * scale + (r.depth.min(6) as f32) * 14.0 * scale;
        if r.has_children && x >= indent - 4.0 * scale && x <= indent + 18.0 * scale {
            return Some(OutlineAction::Toggle(r.path.clone()));
        }
        if let Some(target) = &r.item.target {
            return Some(OutlineAction::Jump(target.clone()));
        }
        if r.has_children {
            return Some(OutlineAction::Toggle(r.path.clone()));
        }
        None
    }

    pub fn draw(
        &mut self,
        cv: &mut Canvas,
        text: &mut Text,
        items: &[motor::nav::OutlineItem],
        current_page: usize,
        mouse: Option<(f32, f32)>,
        scale: f32,
    ) {
        use crate::i18n::pick;
        let w = cv.w as i32;
        let h = cv.h as i32;
        let (head, row, size) = Self::metrics(scale);
        cv.fill(0, 0, w, h, BG);
        cv.fill(w - (1.0 * scale).max(1.0) as i32, 0, w, h, EDGE);

        let rows = self.flatten(items);
        let content = rows.len() as f32 * row;
        let view = (h as f32 - head).max(1.0);
        self.scroll = self.scroll.clamp(0.0, (content - view).max(0.0));

        // Find the last visible row whose page <= current_page to highlight the active section.
        let mut active_idx: Option<usize> = None;
        for (i, r) in rows.iter().enumerate() {
            if let Some(motor::nav::NavTarget::Page { page, .. }) = r.item.target {
                if page <= current_page {
                    active_idx = Some(i);
                }
            }
        }

        if rows.is_empty() {
            let empty = pick(
                "No bookmarks in this PDF",
                "Este PDF no tiene índice",
                "Keine Lesezeichen in diesem PDF",
                "Aucun signet dans ce PDF",
                "Este PDF não tem índice",
                "Nessun segnalibro in questo PDF",
            );
            let ew = text.width(empty, size);
            text.draw(cv, (w as f32 - ew) * 0.5, head + 48.0 * scale, empty, size, DIM);
        } else {
            let first = (self.scroll / row) as usize;
            let visible = (view / row) as usize + 2;
            let hover_row = mouse
                .filter(|&(_, my)| my >= head)
                .map(|(_, my)| ((my - head + self.scroll) / row) as usize);

            for (i, r) in rows.iter().enumerate().skip(first).take(visible) {
                let ry = head + i as f32 * row - self.scroll;
                if ry + row <= head {
                    continue;
                }
                let is_active = active_idx == Some(i);
                let is_hover = hover_row == Some(i);
                if is_active {
                    cv.fill(0, ry as i32, w - 1, (ry + row) as i32, ACTIVE_BG);
                    cv.fill(0, ry as i32, (3.0 * scale).max(2.0) as i32, (ry + row) as i32, ACCENT);
                } else if is_hover {
                    cv.fill(0, ry as i32, w - 1, (ry + row) as i32, HOVER);
                }

                let indent = 10.0 * scale + (r.depth.min(6) as f32) * 14.0 * scale;
                let cy = ry + row * 0.5;
                if r.has_children {
                    let cx = indent + 5.0 * scale;
                    let k = 3.2 * scale;
                    let lw = (1.3 * scale).max(1.1);
                    if r.expanded {
                        draw_stroke(cv, &[(cx - k, cy - k * 0.4), (cx, cy + k * 0.6), (cx + k, cy - k * 0.4)], lw, DIM);
                    } else {
                        draw_stroke(cv, &[(cx - k * 0.4, cy - k), (cx + k * 0.6, cy), (cx - k * 0.4, cy + k)], lw, DIM);
                    }
                }

                let tx = indent + 16.0 * scale;
                let pg_str = match r.item.target {
                    Some(motor::nav::NavTarget::Page { page, .. }) => Some(format!("{}", page + 1)),
                    _ => None,
                };
                let pg_sz = 11.0 * scale;
                let pg_w = pg_str.as_deref().map(|s| text.width(s, pg_sz) + 12.0 * scale).unwrap_or(8.0 * scale);
                let max_tw = (w as f32 - tx - pg_w - 8.0 * scale).max(24.0 * scale);
                let label = text.fit(&r.item.title, size, max_tw);
                let base = cy + size * 0.35;
                let col = if is_active { ACTIVE_ICON } else if is_hover { 0xFFFFFF } else { TEXT };
                text.draw(cv, tx, base, &label, size, col);
                if let Some(ps) = pg_str {
                    let pw = text.width(&ps, pg_sz);
                    text.draw(cv, w as f32 - 10.0 * scale - pw, cy + pg_sz * 0.35, &ps, pg_sz, DIM);
                }
            }

            if content > view {
                let bh = (view * view / content).max(24.0 * scale);
                let by = head + (view - bh) * self.scroll / (content - view);
                let bw = 4.0 * scale;
                cv.rrect(w as f32 - bw - 3.0 * scale, by, w as f32 - 3.0 * scale, by + bh, bw * 0.5, 0x555964);
            }
        }

        // Header bar.
        cv.fill(0, 0, w - 1, head as i32, BG);
        cv.fill(0, head as i32 - 1, w - 1, head as i32, EDGE);
        let title = pick("Contents", "Índice", "Inhalt", "Sommaire", "Índice", "Indice");
        text.draw(cv, 14.0 * scale, 26.0 * scale, title, 14.5 * scale, TEXT);
        if !rows.is_empty() {
            let cnt = format!("{}", rows.len());
            let cw = text.width(&cnt, 11.5 * scale);
            text.draw(cv, w as f32 - 14.0 * scale - cw, 26.0 * scale, &cnt, 11.5 * scale, DIM);
        }
    }
}

/// Draws a sleek browser-style link destination preview pill in the bottom-left corner.
pub fn draw_link_pill(cv: &mut Canvas, text: &mut Text, label: &str, scale: f32) {
    let size = 11.5 * scale;
    let pad_x = 10.0 * scale;
    let max_w = (cv.w as f32 * 0.65).max(120.0 * scale);
    let shown = text.fit(label, size, max_w - pad_x * 2.0);
    let lw = text.width(&shown, size);
    let w = lw + pad_x * 2.0;
    let h = 24.0 * scale;
    let x0 = 10.0 * scale;
    let y0 = cv.h as f32 - h - 10.0 * scale;
    if y0 < 0.0 {
        return;
    }
    cv.rrect_framed(x0, y0, x0 + w, y0 + h, 6.0 * scale, SURFACE_DARK, BORDER);
    text.draw(cv, x0 + pad_x, y0 + h * 0.5 + size * 0.35, &shown, size, ACTIVE_ICON);
}

/// User choice in the in-app confirmation modal (e.g. unsaved changes on tab/window close).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmAction {
    Primary,
    Secondary,
    Cancel,
}

/// Hit-test geometry of the in-app confirmation modal.
#[derive(Clone, Copy, Debug, Default)]
pub struct ConfirmDialogLayout {
    pub card: (i32, i32, i32, i32),
    pub primary: Option<(i32, i32, i32, i32)>,
    pub secondary: (i32, i32, i32, i32),
    pub cancel: (i32, i32, i32, i32),
}

impl ConfirmDialogLayout {
    pub fn hit(&self, x: f64, y: f64) -> Option<ConfirmAction> {
        let inside = |r: (i32, i32, i32, i32)| {
            let (ix, iy) = (x as i32, y as i32);
            ix >= r.0 && ix < r.2 && iy >= r.1 && iy < r.3
        };
        if let Some(r) = self.primary {
            if inside(r) {
                return Some(ConfirmAction::Primary);
            }
        }
        if inside(self.secondary) {
            return Some(ConfirmAction::Secondary);
        }
        if inside(self.cancel) {
            return Some(ConfirmAction::Cancel);
        }
        if !inside(self.card) {
            return Some(ConfirmAction::Cancel);
        }
        None
    }

    pub fn button_at(&self, x: f64, y: f64) -> Option<ConfirmAction> {
        let inside = |r: (i32, i32, i32, i32)| {
            let (ix, iy) = (x as i32, y as i32);
            ix >= r.0 && ix < r.2 && iy >= r.1 && iy < r.3
        };
        if let Some(r) = self.primary {
            if inside(r) {
                return Some(ConfirmAction::Primary);
            }
        }
        if inside(self.secondary) {
            return Some(ConfirmAction::Secondary);
        }
        if inside(self.cancel) {
            return Some(ConfirmAction::Cancel);
        }
        None
    }
}

fn wrap_dialog_lines(text: &mut Text, msg: &str, size: f32, max_w: f32) -> Vec<String> {
    let mut out = Vec::new();
    for para in msg.split('\n') {
        let para = para.trim();
        if para.is_empty() {
            if !out.is_empty() {
                out.push(String::new());
            }
            continue;
        }
        let mut line = String::new();
        for word in para.split_whitespace() {
            let candidate = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            if text.width(&candidate, size) <= max_w || line.is_empty() {
                line = candidate;
            } else {
                out.push(line);
                line = word.to_string();
            }
        }
        if !line.is_empty() {
            out.push(line);
        }
    }
    if out.len() > 6 {
        out.truncate(6);
    }
    out
}

/// Draws a centered, non-blocking in-app confirmation modal over a dimmed backdrop.
/// Used instead of OS-modal `MessageBox` dialogs so closing tabs or the window never
/// deadlocks `winit` or locks the parent window behind an unreachable native popup.
#[allow(clippy::too_many_arguments)]
pub fn draw_confirm_dialog(
    cv: &mut Canvas,
    text: &mut Text,
    title: &str,
    message: &str,
    primary_label: Option<&str>,
    secondary_label: &str,
    cancel_label: &str,
    danger_secondary: bool,
    mouse: Option<(f64, f64)>,
    scale: f32,
) -> ConfirmDialogLayout {
    // Dim the background behind the modal card.
    for p in cv.px.iter_mut() {
        let (r, g, b) = ((*p >> 16) & 0xFF, (*p >> 8) & 0xFF, *p & 0xFF);
        *p = ((r * 2 / 5) << 16) | ((g * 2 / 5) << 8) | (b * 2 / 5);
    }

    let pad = 22.0 * scale;
    let title_sz = 15.5 * scale;
    let body_sz = 13.0 * scale;
    let btn_sz = 13.0 * scale;
    let btn_h = (34.0 * scale).round() as i32;
    let gap = (10.0 * scale).round() as i32;

    let min_btn_w = 84.0 * scale;
    let btn_w = |lbl: &str, t: &mut Text| -> i32 {
        (t.width(lbl, btn_sz) + 28.0 * scale).max(min_btn_w).round() as i32
    };
    let cw = btn_w(cancel_label, text);
    let sw = btn_w(secondary_label, text);
    let pw = primary_label.map(|l| btn_w(l, text));
    let buttons_total_w = cw + gap + sw + pw.map_or(0, |w| gap + w);

    let max_card_w = (cv.w as f32 - 32.0 * scale).max(260.0 * scale);
    let card_w = (buttons_total_w as f32 + pad * 2.0)
        .max(430.0 * scale)
        .min(max_card_w)
        .round() as i32;
    let inner_w = (card_w as f32 - pad * 2.0).max(120.0 * scale);
    let lines = wrap_dialog_lines(text, message, body_sz, inner_w);
    let line_h = 20.0 * scale;
    let body_h = (lines.len().max(1) as f32) * line_h;
    let card_h = (pad + 26.0 * scale + body_h + 22.0 * scale + btn_h as f32 + pad).round() as i32;

    let x0 = ((cv.w as i32 - card_w) / 2).max(8);
    let y0 = ((cv.h as i32 - card_h) / 2).max(8);
    let x1 = x0 + card_w;
    let y1 = y0 + card_h;

    cv.rrect_framed(x0 as f32, y0 as f32, x1 as f32, y1 as f32, 12.0 * scale, BG, BORDER);

    let shown_title = text.fit(title, title_sz, inner_w);
    text.draw(cv, x0 as f32 + pad, y0 as f32 + pad + 14.0 * scale, &shown_title, title_sz, TEXT);

    let mut ty = y0 as f32 + pad + 42.0 * scale;
    for l in &lines {
        if !l.is_empty() {
            text.draw(cv, x0 as f32 + pad, ty, l, body_sz, DIM);
        }
        ty += line_h;
    }

    let by1 = y1 - pad.round() as i32;
    let by0 = by1 - btn_h;
    let mut rx = x1 - pad.round() as i32;

    let primary_rect = pw.map(|w| {
        let r = (rx - w, by0, rx, by1);
        rx -= w + gap;
        r
    });
    let secondary_rect = (rx - sw, by0, rx, by1);
    rx -= sw + gap;
    let cancel_rect = (rx - cw, by0, rx, by1);

    let layout = ConfirmDialogLayout {
        card: (x0, y0, x1, y1),
        primary: primary_rect,
        secondary: secondary_rect,
        cancel: cancel_rect,
    };
    let hover = mouse.and_then(|(mx, my)| layout.button_at(mx, my));

    let draw_btn = |cv: &mut Canvas, text: &mut Text, r: (i32, i32, i32, i32), label: &str, col: u32, fg: u32| {
        cv.rrect(r.0 as f32, r.1 as f32, r.2 as f32, r.3 as f32, 7.0 * scale, col);
        let lw = text.width(label, btn_sz);
        text.draw(
            cv,
            (r.0 + r.2) as f32 * 0.5 - lw * 0.5,
            (r.1 + r.3) as f32 * 0.5 + btn_sz * 0.36,
            label,
            btn_sz,
            fg,
        );
    };

    let cancel_col = if hover == Some(ConfirmAction::Cancel) { HOVER } else { BUTTON };
    draw_btn(cv, text, cancel_rect, cancel_label, cancel_col, TEXT);

    let sec_col = match (danger_secondary, hover == Some(ConfirmAction::Secondary)) {
        (true, true) => 0xD64538,
        (true, false) => 0xB83A3A,
        (false, true) => 0x6A3434,
        (false, false) => BUTTON,
    };
    draw_btn(cv, text, secondary_rect, secondary_label, sec_col, 0xFFFFFF);

    if let (Some(r), Some(lbl)) = (primary_rect, primary_label) {
        let pri_col = if hover == Some(ConfirmAction::Primary) { 0x5E9BFF } else { ACCENT };
        draw_btn(cv, text, r, lbl, pri_col, 0xFFFFFF);
    }

    layout
}
