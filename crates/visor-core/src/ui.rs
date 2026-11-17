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
        let mix = |s: u32, d: u32| (s * a + d * (255 - a) + 127) / 255;
        let r = mix(c >> 16 & 0xFF, *d >> 16 & 0xFF);
        let g = mix(c >> 8 & 0xFF, *d >> 8 & 0xFF);
        let b = mix(c & 0xFF, *d & 0xFF);
        *d = r << 16 | g << 8 | b;
    }

    /// Rellena un polígono con antialiasing.
    pub fn poly(&mut self, pts: &[(f32, f32)], c: u32) {
        let (w, h) = (self.w as u32, self.h as u32);
        let mut ras = Rasterizer::new(w, h);
        let p: Vec<Pt> = pts.iter().map(|&(x, y)| Pt::new(x, y)).collect();
        ras.add_polygon(&p);
        ras.render(false, |y, x, cov| {
            for (i, &v) in cov.iter().enumerate() {
                self.blend(x as i32 + i as i32, y as i32, v, c);
            }
        });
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

const BG: u32 = 0x2B2D31;
const EDGE: u32 = 0x1E1F22;
const HOVER: u32 = 0x35373C;
const TEXT: u32 = 0xE8E8EA;
const DIM: u32 = 0x8C8F95;
const ACCENT: u32 = 0x4C8BF5;
const BUTTON: u32 = 0x3A3D43;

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
                    cv.fill(bx as i32, by as i32, (bx + bs) as i32, (by + bs) as i32, ACCENT);
                    let s = bs / 14.0;
                    cv.fill(
                        (bx + 3.5 * s) as i32,
                        (by + 6.0 * s) as i32,
                        (bx + 10.5 * s) as i32,
                        (by + 8.2 * s) as i32,
                        0xFFFFFF,
                    );
                } else if l.visible {
                    cv.fill(bx as i32, by as i32, (bx + bs) as i32, (by + bs) as i32, ACCENT);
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
                    let t1 = (1.2 * scale).max(1.0);
                    cv.fill(bx as i32, by as i32, (bx + bs) as i32, (by + bs) as i32, DIM);
                    cv.fill(
                        (bx + t1) as i32,
                        (by + t1) as i32,
                        (bx + bs - t1) as i32,
                        (by + bs - t1) as i32,
                        if hover_row == Some(i) { HOVER } else { BG },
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
            cv.fill(
                x0 + pw - (bw + 3.0 * scale) as i32,
                by as i32,
                x0 + pw - (3.0 * scale) as i32,
                (by + bh) as i32,
                0x55585E,
            );
        }

        // Cabecera (encima de la lista).
        cv.fill(x0 + 1, 0, x0 + pw, head as i32, BG);
        cv.fill(x0 + 1, head as i32 - 1, x0 + pw, head as i32, EDGE);
        if let Some(b) = self.bold.as_mut() {
            b.draw(cv, fx + pad, 26.0 * scale, "Capas", 15.0 * scale, TEXT);
        }
        if let Some(t) = self.text.as_mut() {
            let (info, color) = match &self.note {
                Some(n) => (n.clone(), 0xE0A84A),
                None => (format!("{shown} de {} visibles", layers.len()), DIM),
            };
            let iw = t.width(&info, 12.0 * scale);
            t.draw(cv, fx + pw as f32 - pad - iw, 26.0 * scale, &info, 12.0 * scale, color);
            // Botones "Mostrar todas" / "Ocultar todas".
            let (by0, by1) = (44.0 * scale, 66.0 * scale);
            let half = pw as f32 / 2.0;
            for (k, label) in ["Mostrar todas", "Ocultar todas"].iter().enumerate() {
                let bx0 = fx + if k == 0 { pad } else { half + 4.0 * scale };
                let bx1 = fx + if k == 0 { half - 4.0 * scale } else { pw as f32 - pad };
                let over = mouse.is_some_and(|(mx, my)| {
                    (by0..by1).contains(&my) && (mx < half) == (k == 0)
                });
                cv.fill(bx0 as i32, by0 as i32, bx1 as i32, by1 as i32, if over { 0x4A4E55 } else { BUTTON });
                let lw = t.width(label, 12.5 * scale);
                t.draw(
                    cv,
                    (bx0 + bx1 - lw) / 2.0,
                    by1 - 7.0 * scale,
                    label,
                    12.5 * scale,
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
    scale: f32,
) {
    draw_input_bar(cv, text, area_w, query, "Buscar en el documento", status, scale);
}

/// Barra con un campo de texto (búsqueda o edición) arriba a la derecha.
pub fn draw_input_bar(
    cv: &mut Canvas,
    text: &mut Text,
    area_w: i32,
    query: &str,
    placeholder: &str,
    status: &str,
    scale: f32,
) {
    let w = (420.0 * scale) as i32;
    let h = (40.0 * scale) as i32;
    let m = (12.0 * scale) as i32;
    let x0 = (area_w - w - m).max(0);
    let y0 = m;
    cv.fill(x0 - 1, y0 - 1, x0 + w + 1, y0 + h + 1, EDGE);
    cv.fill(x0, y0, x0 + w, y0 + h, BG);
    let size = 14.0 * scale;
    let base = y0 as f32 + h as f32 / 2.0 + size * 0.36;
    let pad = 12.0 * scale;
    let sw = text.width(status, 12.5 * scale);
    let field = w as f32 - pad * 3.0 - sw;
    let shown = if query.is_empty() {
        None
    } else {
        // Si no cabe, se ve el final de lo escrito.
        let mut s: String = query.to_string();
        while text.width(&s, size) > field - 8.0 * scale && !s.is_empty() {
            s.remove(0);
        }
        Some(s)
    };
    let end = match &shown {
        Some(s) => text.draw(cv, x0 as f32 + pad, base, s, size, TEXT),
        None => {
            text.draw(cv, x0 as f32 + pad, base, placeholder, size, DIM);
            x0 as f32 + pad
        }
    };
    // Cursor de escritura.
    let cx = if shown.is_some() { end + 1.0 } else { x0 as f32 + pad };
    cv.fill(
        cx as i32,
        (base - size * 0.85) as i32,
        (cx + (1.5 * scale).max(1.0)) as i32,
        (base + size * 0.2) as i32,
        ACCENT,
    );
    text.draw(
        cv,
        (x0 + w) as f32 - pad - sw,
        base,
        status,
        12.5 * scale,
        DIM,
    );
}
