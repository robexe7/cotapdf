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

const BG: u32 = 0x24262B;
const EDGE: u32 = 0x343740;
const BORDER: u32 = 0x3C404A;
const HOVER: u32 = 0x31343C;
const TEXT: u32 = 0xECEEF2;
const DIM: u32 = 0x8E939E;
const ACCENT: u32 = 0x4C8BF5;
const BUTTON: u32 = 0x2E3138;
const SURFACE_DARK: u32 = 0x181A1F;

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

/// Acciones de la barra que aparece al seleccionar texto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelAction {
    Copy,
    Edit,
    Search,
    Highlight,
    Underline,
    StrikeOut,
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

/// Barra flotante ya colocada en pantalla.
pub struct ActionBar {
    pub rect: IRect,
    buttons: Vec<(SelAction, &'static str, IRect)>,
}

impl ActionBar {
    /// Places the action bar above the selection (or below if it doesn't fit).
    pub fn layout(text: &Text, sel: (f64, f64, f64, f64), area: (i32, i32), scale: f32) -> ActionBar {
        let items = text_actions();
        Self::layout_items(text, &items, sel, area, scale)
    }

    /// Igual, con los botones que se quieran.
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
                let extra = if swatch(*a).is_some() {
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
        }
    }

    pub fn hit(&self, x: f64, y: f64) -> Option<SelAction> {
        let (x, y) = (x as i32, y as i32);
        self.buttons
            .iter()
            .find(|(_, _, r)| x >= r.0 && x < r.2 && y >= r.1 && y < r.3)
            .map(|(a, _, _)| *a)
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as i32, y as i32);
        x >= self.rect.0 && x < self.rect.2 && y >= self.rect.1 && y < self.rect.3
    }

    pub fn draw(&self, cv: &mut Canvas, text: &mut Text, mouse: Option<(f64, f64)>, scale: f32) {
        let (x0, y0, x1, y1) = self.rect;
        cv.rrect_framed(x0 as f32, y0 as f32, x1 as f32, y1 as f32, 7.0 * scale, BG, BORDER);
        let size = 13.0 * scale;
        for (a, label, r) in &self.buttons {
            let over = mouse.is_some_and(|(mx, my)| self.hit(mx, my) == Some(*a));
            if over {
                cv.rrect(r.0 as f32, r.1 as f32, r.2 as f32, r.3 as f32, 5.0 * scale, HOVER);
            }
            let mut tx = r.0 as f32 + 12.0 * scale;
            if let Some(col) = swatch(*a) {
                // Muestra: cuadro del resaltado o línea del subrayado/tachado.
                let s = (10.0 * scale) as i32;
                let yy = (r.1 + r.3) / 2 - s / 2;
                let lt = (2.0 * scale).max(1.0) as i32;
                match a {
                    SelAction::Highlight => cv.fill(tx as i32, yy, tx as i32 + s, yy + s, col),
                    SelAction::Underline => cv.fill(tx as i32, yy + s - lt, tx as i32 + s, yy + s, col),
                    _ => cv.fill(tx as i32, yy + s / 2 - lt / 2, tx as i32 + s, yy + s / 2 - lt / 2 + lt, col),
                }
                tx += 16.0 * scale;
            }
            let base = (r.1 + r.3) as f32 / 2.0 + size * 0.36;
            text.draw(cv, tx, base, label, size, TEXT);
        }
    }
}

/// Color de muestra de los botones que marcan texto.
fn swatch(a: SelAction) -> Option<u32> {
    match a {
        SelAction::Highlight => Some(0xFFD400),
        SelAction::Underline => Some(0x3D7BFF),
        SelAction::StrikeOut => Some(0xFF4A4A),
        _ => None,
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

/// Dónde quedó dibujado un campo de edición: para saber en qué letra cae
/// un clic del ratón.
#[derive(Clone, Debug)]
pub struct EditorBox {
    /// Recuadro (x0, y0, x1, y1) en pantalla.
    pub rect: (i32, i32, i32, i32),
    /// Dónde empieza el texto, tamaño de letra y distancia entre líneas.
    x: f32,
    top: f32,
    size: f32,
    lead: f32,
}

impl EditorBox {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x as i32, y as i32);
        x >= self.rect.0 && x < self.rect.2 && y >= self.rect.1 && y < self.rect.3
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
    // Letra parecida a la del documento (con un mínimo legible).
    let line_h = (sel.3 - sel.1) as f32;
    let size = (line_h * 0.62).clamp(13.0 * scale, 40.0 * scale);
    let pad = 6.0 * scale;
    let lines: Vec<&str> = value.split('\n').collect();
    let lead = size * 1.3;
    let tw = lines.iter().map(|l| text.width(l, size)).fold(0.0f32, f32::max);
    let x0 = sel.0 as f32 - pad;
    let y0 = sel.1 as f32 - pad;
    let w = (tw + 3.0 * pad)
        .max((sel.2 - sel.0) as f32 + 2.0 * pad)
        .max(160.0 * scale);
    let one = (size * 1.5).max(line_h + 2.0 * pad);
    let h = one + lead * (lines.len() - 1) as f32;
    let (bx0, by0, bx1, by1) = (x0 as i32, y0 as i32, (x0 + w) as i32, (y0 + h) as i32);
    let b = (2.0 * scale).max(1.0) as i32;
    cv.fill(bx0 - b, by0 - b, bx1 + b, by1 + b, ACCENT);
    cv.fill(bx0, by0, bx1, by1, 0xFFFFFF);
    let first_base = y0 + one / 2.0 + size * 0.36;
    // Línea y columna del cursor.
    let cursor = cursor.min(value.len());
    let before = &value[..cursor];
    let cl = before.matches('\n').count();
    let col = &before[before.rfind('\n').map(|p| p + 1).unwrap_or(0)..];
    // Selección resaltada, línea a línea.
    if let Some((a, b)) = selection {
        let mut start = 0usize;
        for (i, l) in lines.iter().enumerate() {
            let end = start + l.len();
            let (s0, s1) = (a.max(start), b.min(end));
            // También el salto de línea seleccionado (un poquito de ancho).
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
    // Ayuda debajo.
    let hs = 11.5 * scale;
    let hw = text.width(hint, hs);
    let hy0 = by1 + b + (4.0 * scale) as i32;
    let hy1 = hy0 + (20.0 * scale) as i32;
    cv.fill(
        bx0 - b,
        hy0,
        bx0 - b + hw as i32 + (12.0 * scale) as i32,
        hy1,
        BG,
    );
    text.draw(
        cv,
        bx0 as f32 - b as f32 + 6.0 * scale,
        hy1 as f32 - 6.0 * scale,
        hint,
        hs,
        TEXT,
    );
    EditorBox {
        rect: (bx0 - b, by0 - b, bx1 + b, by1 + b),
        x: x0 + pad,
        // Cada línea "ocupa" desde media línea por encima de su base.
        top: first_base - size * 0.85 - (lead - size) / 2.0,
        size,
        lead,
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
    Sign,
    Note,
    Pen,
    Rect,
    Ellipse,
    Arrow,
    Cover,
    Measure,
    MeasureList,
    Search,
    Layers,
    Settings,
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
            Tool::Sign => pick("Sign", "Firmar", "Unterschreiben", "Signer", "Assinar", "Firma"),
            Tool::Note => pick("Sticky note: click on page and type", "Nota adhesiva: clic en la página y escribe", "Notiz: auf die Seite klicken und schreiben", "Note : cliquez sur la page et écrivez", "Nota adesiva: clique na página e digite", "Nota: fai clic sulla pagina e scrivi"),
            Tool::Pen => pick("Freehand ink (Esc to finish)", "Dibujar a mano alzada (Esc para terminar)", "Freihand zeichnen (Esc zum Beenden)", "Dessin à main levée (Échap pour terminer)", "Desenhar à mão livre (Esc para concluir)", "Disegno a mano libera (Esc per terminare)"),
            Tool::Rect => pick("Rectangle: drag on page", "Rectángulo: arrastra sobre la página", "Rechteck: auf der Seite ziehen", "Rectangle : glisser sur la page", "Retângulo: arraste sobre a página", "Rettangolo: trascina sulla pagina"),
            Tool::Ellipse => pick("Ellipse: drag on page", "Elipse: arrastra sobre la página", "Ellipse: auf der Seite ziehen", "Ellipse : glisser sur la page", "Elipse: arraste sobre a página", "Ellisse: trascina sulla pagina"),
            Tool::Arrow => pick("Arrow: drag from start to tip", "Flecha: arrastra desde el origen hasta la punta", "Pfeil: vom Start zur Spitze ziehen", "Flèche : glisser du début à la pointe", "Seta: arraste do início até a ponta", "Freccia: trascina dall'origine alla punta"),
            Tool::Cover => pick("Whiteout rectangle (drag). Note: underlying PDF content remains", "Tapar con un rectángulo blanco (arrastra). Ojo: lo de debajo sigue en el PDF", "Weißes Abdeckrechteck (ziehen). Hinweis: Inhalt darunter bleibt im PDF", "Masque blanc (glisser). Attention : le contenu dessous reste dans le PDF", "Cobrir com retângulo branco (arraste). Aviso: o conteúdo abaixo permanece no PDF", "Rettangolo coprente bianco (trascina). Nota: il contenuto sottostante resta nel PDF"),
            Tool::Measure => pick("Measure: distance, polyline, area, perimeter, count or calibrate scale", "Medir: distancia, tramos, área, perímetro, contar o calibrar la escala", "Messen: Strecke, Linienzug, Fläche, Umfang, Zählen oder Maßstab kalibrieren", "Mesurer : distance, polyligne, aire, périmètre, compter ou calibrer l'échelle", "Medir: distância, trechos, área, perímetro, contar ou calibrar escala", "Misura: distanza, polilinea, area, perimetro, conta o calibra scala"),
            Tool::Search => pick("Search (Cmd+F)", "Buscar (Cmd+F)", "Suchen (Cmd+F)", "Rechercher (Cmd+F)", "Pesquisar (Cmd+F)", "Cerca (Cmd+F)"),
            Tool::MeasureList => pick("Measure list: groups, totals & Excel CSV export (M)", "Lista de medidas: grupos, totales y exportar a Excel (M)", "Messliste: Gruppen, Summen & Excel-CSV-Export (M)", "Liste des mesures : groupes, totaux et export Excel CSV (M)", "Lista de medidas: grupos, totais e exportar CSV para Excel (M)", "Elenco misure: gruppi, totali ed esportazione CSV Excel (M)"),
            Tool::Layers => pick("Layers (L)", "Capas (L)", "Ebenen (L)", "Calques (L)", "Camadas (L)", "Livelli (L)"),
            Tool::Settings => pick("Settings & Language", "Ajustes e idioma", "Einstellungen & Sprache", "Paramètres et langue", "Configurações e idioma", "Impostazioni e lingua"),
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
            Tool::Sign => pick("Sign", "Firmar", "Unterschreiben", "Signer", "Assinar", "Firma"),
            Tool::Note => pick("Sticky note: click on page and type", "Nota adhesiva: clic en la página y escribe", "Notiz: auf die Seite klicken und schreiben", "Note : cliquez sur la page et écrivez", "Nota adesiva: clique na página e digite", "Nota: fai clic sulla pagina e scrivi"),
            Tool::Pen => pick("Freehand ink (Esc to finish)", "Dibujar a mano alzada (Esc para terminar)", "Freihand zeichnen (Esc zum Beenden)", "Dessin à main levée (Échap pour terminer)", "Desenhar à mão livre (Esc para concluir)", "Disegno a mano libera (Esc per terminare)"),
            Tool::Rect => pick("Rectangle: drag on page", "Rectángulo: arrastra sobre la página", "Rechteck: auf der Seite ziehen", "Rectangle : glisser sur la page", "Retângulo: arraste sobre a página", "Rettangolo: trascina sulla pagina"),
            Tool::Ellipse => pick("Ellipse: drag on page", "Elipse: arrastra sobre la página", "Ellipse: auf der Seite ziehen", "Ellipse : glisser sur la page", "Elipse: arraste sobre a página", "Ellisse: trascina sulla pagina"),
            Tool::Arrow => pick("Arrow: drag from start to tip", "Flecha: arrastra desde el origen hasta la punta", "Pfeil: vom Start zur Spitze ziehen", "Flèche : glisser du début à la pointe", "Seta: arraste do início até a ponta", "Freccia: trascina dall'origine alla punta"),
            Tool::Cover => pick("Whiteout rectangle (drag). Note: underlying PDF content remains", "Tapar con un rectángulo blanco (arrastra). Ojo: lo de debajo sigue en el PDF", "Weißes Abdeckrechteck (ziehen). Hinweis: Inhalt darunter bleibt im PDF", "Masque blanc (glisser). Attention : le contenu dessous reste dans le PDF", "Cobrir com retângulo branco (arraste). Aviso: o conteúdo abaixo permanece no PDF", "Rettangolo coprente bianco (trascina). Nota: il contenuto sottostante resta nel PDF"),
            Tool::Measure => pick("Measure: distance, polyline, area, perimeter, count or calibrate scale", "Medir: distancia, tramos, área, perímetro, contar o calibrar la escala", "Messen: Strecke, Linienzug, Fläche, Umfang, Zählen oder Maßstab kalibrieren", "Mesurer : distance, polyligne, aire, périmètre, compter ou calibrer l'échelle", "Medir: distância, trechos, área, perímetro, contar ou calibrar escala", "Misura: distanza, polilinea, area, perimetro, conta o calibra scala"),
            Tool::Search => pick("Search (Ctrl+F)", "Buscar (Ctrl+F)", "Suchen (Strg+F)", "Rechercher (Ctrl+F)", "Pesquisar (Ctrl+F)", "Cerca (Ctrl+F)"),
            Tool::MeasureList => pick("Measure list: groups, totals & Excel CSV export (M)", "Lista de medidas: grupos, totales y exportar a Excel (M)", "Messliste: Gruppen, Summen & Excel-CSV-Export (M)", "Liste des mesures : groupes, totaux et export Excel CSV (M)", "Lista de medidas: grupos, totais e exportar CSV para Excel (M)", "Elenco misure: gruppi, totali ed esportazione CSV Excel (M)"),
            Tool::Layers => pick("Layers (L)", "Capas (L)", "Ebenen (L)", "Calques (L)", "Camadas (L)", "Livelli (L)"),
            Tool::Settings => pick("Settings & Language", "Ajustes e idioma", "Einstellungen & Sprache", "Paramètres et langue", "Configurações e idioma", "Impostazioni e lingua"),
        }
    }
}

/// Lo que la barra necesita saber para dibujarse.
pub struct ToolbarState {
    pub has_doc: bool,
    pub page: usize,
    pub pages: usize,
    pub zoom_pct: f64,
    pub dirty: bool,
    pub can_undo: bool,
    pub has_layers: bool,
    pub thumbs_on: bool,
    pub layers_on: bool,
    /// Panel de la lista de medidas abierto.
    pub measures_on: bool,
    pub search_on: bool,
    /// Número de página que se está escribiendo (si se está escribiendo).
    pub goto: Option<String>,
    /// Herramienta de dibujo o colocación activa.
    pub placing: Option<Tool>,
}

/// Barra ya dibujada: dónde quedó cada botón.
pub struct Toolbar {
    items: Vec<(Tool, IRect, bool)>,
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

    fn item_at(&self, x: f64, y: f64) -> Option<&(Tool, IRect, bool)> {
        let (x, y) = (x as i32, y as i32);
        self.items
            .iter()
            .find(|(_, r, _)| x >= r.0 && x < r.2 && y >= r.1 && y < r.3)
    }
}

const BAR: u32 = 0x1D1F23;
const BAR_EDGE: u32 = 0x30333B;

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

/// Dibuja el icono de una herramienta centrado en (cx, cy); `s` = medio lado.
fn icon(cv: &mut Canvas, tool: Tool, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (s / 6.0).max(1.2);
    match tool {
        Tool::Thumbs => {
            frame(cv, cx - s, cy - s * 0.8, cx + s, cy + s * 0.8, t, c);
            cv.fill((cx - s) as i32, (cy - s * 0.8) as i32, (cx - s * 0.25) as i32, (cy + s * 0.8) as i32, c);
        }
        Tool::Open => {
            // Carpeta: pestaña y cuerpo.
            cv.poly(
                &[
                    (cx - s, cy - s * 0.7),
                    (cx - s * 0.25, cy - s * 0.7),
                    (cx, cy - s * 0.4),
                    (cx + s, cy - s * 0.4),
                    (cx + s, cy + s * 0.75),
                    (cx - s, cy + s * 0.75),
                ],
                c,
            );
            cv.fill(
                (cx - s + t) as i32,
                (cy - s * 0.15) as i32,
                (cx + s - t) as i32,
                (cy - s * 0.15 + t) as i32,
                BAR,
            );
        }
        Tool::Save => {
            frame(cv, cx - s * 0.85, cy - s * 0.85, cx + s * 0.85, cy + s * 0.85, t, c);
            cv.fill((cx - s * 0.45) as i32, (cy - s * 0.85) as i32, (cx + s * 0.4) as i32, (cy - s * 0.2) as i32, c);
            frame(cv, cx - s * 0.5, cy + s * 0.15, cx + s * 0.5, cy + s * 0.85, t, c);
        }
        Tool::Undo => {
            // Flecha curva hacia la izquierda.
            let r = s * 0.62;
            cv.poly(&arc_band(cx + s * 0.1, cy + s * 0.15, r, t * 1.3, -2.6, 1.3), c);
            let (ax, ay) = (cx + s * 0.1 + r * (-2.6f32).cos(), cy + s * 0.15 + r * (-2.6f32).sin());
            cv.poly(&[(ax - s * 0.55, ay + s * 0.05), (ax + s * 0.35, ay - s * 0.45), (ax + s * 0.25, ay + s * 0.5)], c);
        }
        Tool::PrevPage => cv.poly(&[(cx - s * 0.7, cy + s * 0.4), (cx + s * 0.7, cy + s * 0.4), (cx, cy - s * 0.5)], c),
        Tool::NextPage => cv.poly(&[(cx - s * 0.7, cy - s * 0.4), (cx + s * 0.7, cy - s * 0.4), (cx, cy + s * 0.5)], c),
        Tool::ZoomOut | Tool::ZoomIn => {
            cv.fill((cx - s * 0.75) as i32, (cy - t / 2.0) as i32, (cx + s * 0.75) as i32, (cy + t / 2.0).ceil() as i32, c);
            if tool == Tool::ZoomIn {
                cv.fill((cx - t / 2.0) as i32, (cy - s * 0.75) as i32, (cx + t / 2.0).ceil() as i32, (cy + s * 0.75) as i32, c);
            }
        }
        Tool::FitPage => {
            frame(cv, cx - s * 0.6, cy - s * 0.85, cx + s * 0.6, cy + s * 0.85, t, c);
            cv.fill((cx - s * 0.3) as i32, (cy - s * 0.35) as i32, (cx + s * 0.3) as i32, (cy - s * 0.35 + t) as i32, c);
            cv.fill((cx - s * 0.3) as i32, (cy + s * 0.05) as i32, (cx + s * 0.3) as i32, (cy + s * 0.05 + t) as i32, c);
        }
        Tool::FitWidth => {
            cv.fill((cx - s) as i32, (cy - s * 0.7) as i32, (cx - s + t) as i32, (cy + s * 0.7) as i32, c);
            cv.fill((cx + s - t) as i32, (cy - s * 0.7) as i32, (cx + s) as i32, (cy + s * 0.7) as i32, c);
            cv.fill((cx - s * 0.5) as i32, (cy - t / 2.0) as i32, (cx + s * 0.5) as i32, (cy + t / 2.0).ceil() as i32, c);
            cv.poly(&[(cx - s * 0.75, cy), (cx - s * 0.35, cy - s * 0.35), (cx - s * 0.35, cy + s * 0.35)], c);
            cv.poly(&[(cx + s * 0.75, cy), (cx + s * 0.35, cy - s * 0.35), (cx + s * 0.35, cy + s * 0.35)], c);
        }
        Tool::Search => {
            let r = s * 0.5;
            cv.poly(&arc_band(cx - s * 0.15, cy - s * 0.15, r, t * 1.2, 0.0, std::f32::consts::TAU), c);
            let d = std::f32::consts::FRAC_1_SQRT_2;
            let (hx, hy) = (cx - s * 0.15 + r * d, cy - s * 0.15 + r * d);
            cv.poly(
                &[
                    (hx - t * 0.6, hy + t * 0.6),
                    (hx + t * 0.6, hy - t * 0.6),
                    (cx + s * 0.85 + t * 0.6, cy + s * 0.85 - t * 0.6),
                    (cx + s * 0.85 - t * 0.6, cy + s * 0.85 + t * 0.6),
                ],
                c,
            );
        }
        Tool::Layers => {
            for (k, dy) in [(0, -0.45f32), (1, 0.0), (2, 0.45)] {
                let col = if k == 0 { c } else { c };
                let y = cy + dy * s;
                cv.poly(
                    &[(cx - s * 0.9, y), (cx, y - s * 0.35), (cx + s * 0.9, y), (cx, y + s * 0.35)],
                    col,
                );
                if k < 2 {
                    // Separación entre capas.
                    cv.poly(
                        &[
                            (cx - s * 0.9, y + s * 0.22),
                            (cx, y + s * 0.57),
                            (cx + s * 0.9, y + s * 0.22),
                            (cx + s * 0.9, y + s * 0.3),
                            (cx, y + s * 0.65),
                            (cx - s * 0.9, y + s * 0.3),
                        ],
                        BAR,
                    );
                }
            }
        }
        Tool::AddText => {
            // Una "T".
            cv.fill((cx - s * 0.75) as i32, (cy - s * 0.8) as i32, (cx + s * 0.75) as i32, (cy - s * 0.8 + t * 1.3) as i32, c);
            cv.fill((cx - t * 0.65) as i32, (cy - s * 0.8) as i32, (cx + t * 0.65).ceil() as i32, (cy + s * 0.85) as i32, c);
        }
        Tool::Sign => {
            // Pluma inclinada sobre una línea.
            cv.poly(
                &[
                    (cx - s * 0.7, cy + s * 0.45),
                    (cx + s * 0.45, cy - s * 0.7),
                    (cx + s * 0.75, cy - s * 0.4),
                    (cx - s * 0.4, cy + s * 0.75),
                    (cx - s * 0.85, cy + s * 0.85),
                ],
                c,
            );
            cv.fill((cx - s) as i32, (cy + s * 0.95) as i32, (cx + s) as i32, (cy + s * 0.95 + t) as i32, c);
        }
        Tool::Note => {
            // Bocadillo con colita.
            cv.poly(
                &[
                    (cx - s * 0.9, cy - s * 0.75),
                    (cx + s * 0.9, cy - s * 0.75),
                    (cx + s * 0.9, cy + s * 0.45),
                    (cx - s * 0.1, cy + s * 0.45),
                    (cx - s * 0.55, cy + s * 0.95),
                    (cx - s * 0.5, cy + s * 0.45),
                    (cx - s * 0.9, cy + s * 0.45),
                ],
                c,
            );
            for k in [-0.35f32, 0.0] {
                let y = cy + k * s;
                cv.fill((cx - s * 0.55) as i32, y as i32, (cx + s * 0.55) as i32, (y + t * 0.9) as i32, BAR);
            }
        }
        Tool::Pen => {
            // Trazo ondulado.
            let pts: Vec<(f32, f32)> = (0..=24)
                .map(|i| {
                    let f = i as f32 / 24.0;
                    (cx - s * 0.9 + f * s * 1.8, cy + s * 0.15 - (f * 7.0).sin() * s * 0.45 + f * s * 0.3)
                })
                .collect();
            draw_stroke(cv, &pts, t * 1.3, c);
        }
        Tool::Rect => frame(cv, cx - s * 0.85, cy - s * 0.65, cx + s * 0.85, cy + s * 0.65, t * 1.1, c),
        Tool::Ellipse => cv.poly(&arc_band(cx, cy, s * 0.72, t * 1.2, 0.0, std::f32::consts::TAU), c),
        Tool::Cover => {
            // Hoja con un rectángulo blanco encima.
            frame(cv, cx - s * 0.75, cy - s * 0.95, cx + s * 0.75, cy + s * 0.95, t, c);
            for k in [-0.5f32, -0.15, 0.2, 0.55] {
                let y = cy + k * s;
                cv.fill((cx - s * 0.45) as i32, y as i32, (cx + s * 0.45) as i32, (y + t * 0.9) as i32, c);
            }
            cv.fill((cx - s * 0.95) as i32, (cy - s * 0.35) as i32, (cx + s * 0.95) as i32, (cy + s * 0.35) as i32, c);
            cv.fill((cx - s * 0.95 + t) as i32, (cy - s * 0.35 + t) as i32, (cx + s * 0.95 - t) as i32, (cy + s * 0.35 - t) as i32, 0xFFFFFF);
        }
        Tool::Arrow => {
            let (ax, ay, bx, by) = (cx - s * 0.75, cy + s * 0.75, cx + s * 0.75, cy - s * 0.75);
            draw_stroke(cv, &[(ax, ay), (bx, by)], t * 1.2, c);
            draw_stroke(cv, &[(bx - s * 0.7, by), (bx, by), (bx, by + s * 0.7)], t * 1.2, c);
        }
        Tool::Measure => {
            // Cota: línea con topes.
            cv.fill((cx - s) as i32, (cy - t / 2.0) as i32, (cx + s) as i32, (cy + t / 2.0).ceil() as i32, c);
            for x in [cx - s, cx + s - t] {
                cv.fill(x as i32, (cy - s * 0.55) as i32, (x + t).ceil() as i32, (cy + s * 0.55) as i32, c);
            }
            cv.poly(&[(cx - s + t, cy), (cx - s * 0.5, cy - s * 0.3), (cx - s * 0.5, cy + s * 0.3)], c);
            cv.poly(&[(cx + s - t, cy), (cx + s * 0.5, cy - s * 0.3), (cx + s * 0.5, cy + s * 0.3)], c);
        }
        Tool::MeasureList => {
            // Lista: viñetas y renglones.
            for k in [-1.0f32, 0.0, 1.0] {
                let y = cy + k * s * 0.6;
                cv.fill((cx - s) as i32, (y - t * 0.7) as i32, (cx - s + t * 1.6).ceil() as i32, (y + t * 0.9).ceil() as i32, c);
                cv.fill((cx - s * 0.45) as i32, (y - t / 2.0) as i32, (cx + s) as i32, (y + t / 2.0).ceil() as i32, c);
            }
        }
        Tool::Settings => {
            // Crisp gear icon: antialiased ring + 8 radial teeth.
            cv.poly(&arc_band(cx, cy, s * 0.54, t * 1.15, 0.0, std::f32::consts::TAU), c);
            let r_in = s * 0.62;
            let r_out = s * 0.96;
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                let (ca, sa) = (a.cos(), a.sin());
                draw_stroke(
                    cv,
                    &[(cx + ca * r_in, cy + sa * r_in), (cx + ca * r_out, cy + sa * r_out)],
                    t * 1.25,
                    c,
                );
            }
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

/// Dibuja la barra de herramientas (ancho de `cv`, alto `Toolbar::height`).
/// Si el ratón está sobre un botón, dibuja también su ayuda debajo.
pub fn draw_toolbar(
    cv: &mut Canvas,
    text: &mut Text,
    st: &ToolbarState,
    mouse: Option<(f64, f64)>,
    scale: f32,
) -> Toolbar {
    let h = Toolbar::height(scale) as i32;
    let w = cv.w as i32;
    cv.fill(0, 0, w, h, BAR);
    cv.fill(0, h - 1, w, h, BAR_EDGE);
    let bw = (38.0 * scale) as i32;
    let bh = (32.0 * scale) as i32;
    let y0 = (h - bh) / 2;
    let gap = (10.0 * scale) as i32;
    let s = 8.5 * scale;
    let mut items: Vec<(Tool, IRect, bool)> = Vec::new();
    let mut x = (6.0 * scale) as i32;
    let d = st.has_doc;
    let sep = |x: &mut i32, cv: &mut Canvas| {
        *x += gap / 2;
        cv.fill(*x, y0 + bh / 5, *x + (1.0 * scale).max(1.0) as i32, y0 + bh - bh / 5, 0x3A3C42);
        *x += gap / 2;
    };
    let mut push = |x: &mut i32, t: Tool, on: bool, wid: i32| {
        items.push((t, (*x, y0, *x + wid, y0 + bh), on));
        *x += wid;
    };
    push(&mut x, Tool::Thumbs, d, bw);
    sep(&mut x, cv);
    push(&mut x, Tool::Open, true, bw);
    push(&mut x, Tool::Save, d && st.dirty, bw);
    push(&mut x, Tool::Undo, d && st.can_undo, bw);
    sep(&mut x, cv);
    push(&mut x, Tool::PrevPage, d && st.page > 0, bw);
    let field_w = (92.0 * scale) as i32;
    push(&mut x, Tool::PageField, d, field_w);
    push(&mut x, Tool::NextPage, d && st.page + 1 < st.pages, bw);
    sep(&mut x, cv);
    push(&mut x, Tool::ZoomOut, d, bw);
    let zoom_w = (58.0 * scale) as i32;
    let zoom_x = x;
    x += zoom_w;
    push(&mut x, Tool::ZoomIn, d, bw);
    push(&mut x, Tool::FitPage, d, bw);
    push(&mut x, Tool::FitWidth, d, bw);
    sep(&mut x, cv);
    push(&mut x, Tool::AddText, d, bw);
    push(&mut x, Tool::Sign, d, bw);
    sep(&mut x, cv);
    push(&mut x, Tool::Note, d, bw);
    push(&mut x, Tool::Pen, d, bw);
    push(&mut x, Tool::Rect, d, bw);
    push(&mut x, Tool::Ellipse, d, bw);
    push(&mut x, Tool::Arrow, d, bw);
    push(&mut x, Tool::Cover, d, bw);
    sep(&mut x, cv);
    // Medir con su desplegable (▾).
    push(&mut x, Tool::Measure, d, bw + (10.0 * scale) as i32);
    push(&mut x, Tool::MeasureList, d, bw);
    // Right side: search, layers, and settings.
    let mut rx = w - (6.0 * scale) as i32 - bw;
    items.push((Tool::Settings, (rx, y0, rx + bw, y0 + bh), true));
    rx -= bw;
    items.push((Tool::Layers, (rx, y0, rx + bw, y0 + bh), d && st.has_layers));
    rx -= bw;
    items.push((Tool::Search, (rx, y0, rx + bw, y0 + bh), d));

    let hover = mouse.and_then(|(mx, my)| {
        let (mx, my) = (mx as i32, my as i32);
        items
            .iter()
            .find(|(_, r, _)| mx >= r.0 && mx < r.2 && my >= r.1 && my < r.3)
            .map(|(t, _, on)| (*t, *on))
    });
    for (t, r, on) in &items {
        let active = match t {
            Tool::Thumbs => st.thumbs_on,
            Tool::Layers => st.layers_on,
            Tool::MeasureList => st.measures_on,
            Tool::Search => st.search_on,
            _ => st.placing == Some(*t),
        };
        let over = hover == Some((*t, true)) && *on;
        if *t == Tool::PageField {
            // Campo "12 / 247" (o lo que se está escribiendo).
            let fx0 = r.0 as f32 + 4.0 * scale;
            let fx1 = r.2 as f32 - 4.0 * scale;
            let fy0 = r.1 as f32 + 3.0 * scale;
            let fy1 = r.3 as f32 - 3.0 * scale;
            let editing = st.goto.is_some();
            if editing {
                cv.rrect_framed(fx0, fy0, fx1, fy1, 6.0 * scale, 0xFFFFFF, ACCENT);
            } else {
                cv.rrect_framed(
                    fx0,
                    fy0,
                    fx1,
                    fy1,
                    6.0 * scale,
                    0x16181C,
                    if over { 0x585D68 } else { 0x343842 },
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
                6.0 * scale,
                0x283A56,
                0x3F6194,
            );
        } else if over {
            cv.rrect(
                r.0 as f32 + 2.0 * scale,
                r.1 as f32 + 1.0 * scale,
                r.2 as f32 - 2.0 * scale,
                r.3 as f32 - 1.0 * scale,
                6.0 * scale,
                0x2E313A,
            );
        }
        let col = if !on {
            0x555964
        } else if active {
            0x9CC2FF
        } else {
            TEXT
        };
        let (mut cx, cy) = ((r.0 + r.2) as f32 / 2.0, (r.1 + r.3) as f32 / 2.0);
        if *t == Tool::Measure {
            // Flechita del desplegable a la derecha.
            cx -= 5.0 * scale;
            let (ax, ay, k) = (r.2 as f32 - 9.0 * scale, cy + 1.0 * scale, 3.0 * scale);
            cv.poly(&[(ax - k, ay - k * 0.6), (ax + k, ay - k * 0.6), (ax, ay + k * 0.6)], col);
        }
        icon(cv, *t, cx, cy, s, col);
        if *t == Tool::Save && st.dirty {
            // Punto de "cambios sin guardar".
            cv.circle(r.2 as f32 - 7.5 * scale, r.1 as f32 + 6.5 * scale, 2.8 * scale, 0xF5B041);
        }
    }
    // Zoom en porcentaje.
    if d {
        let label = format!("{:.0}%", st.zoom_pct);
        let size = 12.5 * scale;
        let lw = text.width(&label, size);
        let base = (y0 + y0 + bh) as f32 / 2.0 + size * 0.36;
        text.draw(cv, zoom_x as f32 + (zoom_w as f32 - lw) / 2.0, base, &label, size, TEXT);
    }
    // Ayuda del botón bajo el ratón.
    if let Some((t, _)) = hover {
        let bar = Toolbar { items: items.clone() };
        if let Some((_, r, _)) = bar.item_at(mouse.unwrap().0, mouse.unwrap().1) {
            let tip = t.tip();
            let size = 12.0 * scale;
            let tw = text.width(tip, size) as i32 + (18.0 * scale) as i32;
            let th = (26.0 * scale) as i32;
            let tx = ((r.0 + r.2) / 2 - tw / 2).clamp(6, (w - tw - 6).max(6));
            let ty = h + (6.0 * scale) as i32;
            cv.rrect_framed(tx as f32, ty as f32, (tx + tw) as f32, (ty + th) as f32, 6.0 * scale, SURFACE_DARK, BORDER);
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
    Toolbar { items }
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
    pub selected: Option<usize>,
}

impl Menu {
    pub fn layout(text: &Text, items: Vec<String>, anchor: (f64, f64, f64, f64), area: (i32, i32), selected: Option<usize>, scale: f32) -> Menu {
        let size = 13.0 * scale;
        let item_h = (28.0 * scale) as i32;
        let pad_y = (5.0 * scale) as i32;
        let w = items
            .iter()
            .map(|s| text.width(s, size) as i32)
            .max()
            .unwrap_or(0)
            .max((anchor.2 - anchor.0) as i32)
            + (30.0 * scale) as i32;
        let h = item_h * items.len().min(12) as i32 + 2 * pad_y;
        let margin = (6.0 * scale) as i32;
        let x0 = (anchor.0 as i32).clamp(margin, (area.0 - w - margin).max(margin));
        let mut y0 = anchor.3 as i32 + (6.0 * scale) as i32;
        if y0 + h > area.1 - margin {
            y0 = (anchor.1 as i32 - h - (6.0 * scale) as i32).max(margin);
        }
        Menu {
            items,
            rect: (x0, y0, x0 + w, y0 + h),
            item_h,
            pad_y,
            selected,
        }
    }

    pub fn hit(&self, x: f64, y: f64) -> Option<usize> {
        let (x, y) = (x as i32, y as i32);
        if x < self.rect.0 || x >= self.rect.2 || y < self.rect.1 + self.pad_y || y >= self.rect.3 - self.pad_y {
            return None;
        }
        let i = ((y - (self.rect.1 + self.pad_y)) / self.item_h) as usize;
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
        for (i, item) in self.items.iter().enumerate().take(12) {
            let iy = y0 + self.pad_y + self.item_h * i as i32;
            if hover == Some(i) {
                cv.rrect(
                    x0 as f32 + inset,
                    iy as f32 + 1.0 * scale,
                    x1 as f32 - inset,
                    (iy + self.item_h) as f32 - 1.0 * scale,
                    5.0 * scale,
                    0x2D4B7A,
                );
            } else if self.selected == Some(i) {
                cv.rrect(
                    x0 as f32 + inset,
                    iy as f32 + 1.0 * scale,
                    x1 as f32 - inset,
                    (iy + self.item_h) as f32 - 1.0 * scale,
                    5.0 * scale,
                    0x2A3649,
                );
            }
            let tc = if hover == Some(i) { 0xFFFFFF } else { TEXT };
            text.draw(cv, x0 as f32 + 15.0 * scale, iy as f32 + self.item_h as f32 / 2.0 + size * 0.36, item, size, tc);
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
    /// Panel centrado en una ventana de `w`×`h`.
    pub fn new(w: i32, h: i32, scale: f32) -> SignPad {
        let pw = ((560.0 * scale) as i32).min(w - 20);
        let ph = (320.0 * scale) as i32;
        let x0 = (w - pw) / 2;
        let y0 = ((h - ph) / 2).max(10);
        let m = (20.0 * scale) as i32;
        let area = (x0 + m, y0 + (44.0 * scale) as i32, x0 + pw - m, y0 + ph - (64.0 * scale) as i32);
        let bh = (32.0 * scale) as i32;
        let by = y0 + ph - m / 2 - bh - (6.0 * scale) as i32;
        let bw = (110.0 * scale) as i32;
        let buttons = vec![
            (PadButton::Clear, "Borrar", (x0 + m, by, x0 + m + bw, by + bh)),
            (PadButton::Cancel, "Cancelar", (x0 + pw - m - 2 * bw - 10, by, x0 + pw - m - bw - 10, by + bh)),
            (PadButton::Accept, "Usar firma", (x0 + pw - m - bw, by, x0 + pw - m, by + bh)),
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
        // Oscurece lo de detrás.
        for p in cv.px.iter_mut() {
            let (r, g, b) = (*p >> 16 & 0xFF, *p >> 8 & 0xFF, *p & 0xFF);
            *p = (r * 2 / 5) << 16 | (g * 2 / 5) << 8 | (b * 2 / 5);
        }
        let (x0, y0, x1, y1) = self.rect;
        cv.rrect_framed(x0 as f32, y0 as f32, x1 as f32, y1 as f32, 10.0 * scale, BG, BORDER);
        text.draw(cv, x0 as f32 + 20.0 * scale, y0 as f32 + 28.0 * scale, "Dibuja tu firma", 15.0 * scale, TEXT);
        let (a0, a1, a2, a3) = self.area;
        cv.rrect(a0 as f32, a1 as f32, a2 as f32, a3 as f32, 6.0 * scale, 0xFFFFFF);
        // Línea de firma.
        cv.fill(a0 + 20, a3 - (40.0 * scale) as i32, a2 - 20, a3 - (40.0 * scale) as i32 + 1, 0xB0B4BC);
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
                (false, true) => 0x3E424D,
                (false, false) => BUTTON,
            };
            cv.rrect(r.0 as f32, r.1 as f32, r.2 as f32, r.3 as f32, 6.0 * scale, col);
            let size = 13.0 * scale;
            let lw = text.width(label, size);
            text.draw(cv, (r.0 + r.2) as f32 / 2.0 - lw / 2.0, (r.1 + r.3) as f32 / 2.0 + size * 0.36, label, size, 0xFFFFFF);
        }
    }
}
