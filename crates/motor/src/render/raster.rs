//! Rasterizador de polígonos con antialiasing por cobertura de área exacta.
//!
//! Misma familia de algoritmo que FreeType/AGG: cada arista deja en las celdas
//! (píxeles) que cruza su "cobertura" (altura recorrida) y su "área" (parte del
//! píxel a la derecha de la arista). Después se barre cada fila acumulando, y los
//! tramos sin aristas se rellenan de golpe. Coste proporcional al número de
//! píxeles que tocan las aristas, no al área rellenada.
//!
//! Admite las reglas nonzero y even-odd del PDF.

use super::geom::Pt;

#[derive(Clone, Copy)]
struct Cell {
    x: i32,
    cover: f32,
    area: f32,
}

pub struct Rasterizer {
    width: i32,
    height: i32,
    rows: Vec<Vec<Cell>>,
    dense: bool,
    dense_cover: Vec<f32>,
    dense_area: Vec<f32>,
    ymin: i32,
    ymax: i32,
    scratch: Vec<u8>,
}

impl Rasterizer {
    pub fn new(width: u32, height: u32) -> Rasterizer {
        Rasterizer {
            width: width as i32,
            height: height as i32,
            rows: (0..height).map(|_| Vec::new()).collect(),
            dense: false,
            dense_cover: Vec::new(),
            dense_area: Vec::new(),
            ymin: i32::MAX,
            ymax: i32::MIN,
            scratch: Vec::new(),
        }
    }

    pub fn width(&self) -> u32 {
        self.width as u32
    }

    pub fn height(&self) -> u32 {
        self.height as u32
    }

    /// Reutiliza el rasterizador para un lienzo de tamaño distinto sin realocar filas.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.reset();
        self.width = width as i32;
        self.height = height as i32;
        if self.rows.len() < height as usize {
            self.rows.resize_with(height as usize, Vec::new);
        }
    }

    /// Descarta las aristas acumuladas.
    pub fn reset(&mut self) {
        if self.dense {
            if self.ymin <= self.ymax {
                let w = self.width as usize;
                let y0 = self.ymin.max(0) as usize;
                let y1 = (self.ymax + 1).min(self.height) as usize;
                let start = y0 * w;
                let end = (y1 * w).min(self.dense_cover.len());
                if start < end {
                    self.dense_cover[start..end].fill(0.0);
                    self.dense_area[start..end].fill(0.0);
                }
            }
            self.dense = false;
        } else if self.ymin <= self.ymax {
            for y in self.ymin..=self.ymax {
                self.rows[y as usize].clear();
            }
        }
        self.ymin = i32::MAX;
        self.ymax = i32::MIN;
    }

    #[cold]
    fn switch_to_dense(&mut self) {
        let w = self.width as usize;
        let total = w * self.height as usize;
        if self.dense_cover.len() < total {
            self.dense_cover.resize(total, 0.0);
            self.dense_area.resize(total, 0.0);
        }
        if self.ymin <= self.ymax {
            for y in self.ymin..=self.ymax {
                let row_off = y as usize * w;
                let cells = &mut self.rows[y as usize];
                for c in cells.drain(..) {
                    let o = row_off + c.x as usize;
                    self.dense_cover[o] += c.cover;
                    self.dense_area[o] += c.area;
                }
            }
        }
        self.dense = true;
    }

    /// Añade un polígono cerrado.
    pub fn add_polygon(&mut self, pts: &[Pt]) {
        if pts.len() < 2 {
            return;
        }
        for w in pts.windows(2) {
            self.line(w[0], w[1]);
        }
        self.line(pts[pts.len() - 1], pts[0]);
    }

    /// Añade una arista en coordenadas de dispositivo.
    pub fn line(&mut self, p0: Pt, p1: Pt) {
        let (x0, y0, x1, y1) = (p0.x, p0.y, p1.x, p1.y);
        if y0 == y1 || !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            return;
        }
        let h = self.height as f32;
        if (y0 <= 0.0 && y1 <= 0.0) || (y0 >= h && y1 >= h) {
            return;
        }
        let w = self.width as f32;
        // Caso habitual: la arista no toca los bordes laterales.
        if x0 >= 0.0 && x1 >= 0.0 && x0 <= w && x1 <= w {
            self.line_inner(x0, y0, x1, y1);
            return;
        }
        // Completamente a la derecha: no afecta a ningún píxel del lienzo.
        if x0 >= w && x1 >= w {
            return;
        }
        // Completamente a la izquierda: se aplasta entera contra x=0.
        if x0 <= 0.0 && x1 <= 0.0 {
            self.line_inner(0.0, y0, 0.0, y1);
            return;
        }
        // Recorte en X: lo que queda a la izquierda se aplasta contra x=0
        // (conserva el efecto en la cobertura); lo de la derecha no se ve.
        let mut ts = [0.0f32, 1.0, 1.0, 1.0];
        let mut n = 1;
        if x0 != x1 {
            for bound in [0.0, w] {
                let t = (bound - x0) / (x1 - x0);
                if t > 0.0 && t < 1.0 {
                    ts[n] = t;
                    n += 1;
                }
            }
        }
        ts[n] = 1.0;
        n += 1;
        ts[..n].sort_by(|a, b| a.partial_cmp(b).unwrap());
        for i in 0..n - 1 {
            let (ta, tb) = (ts[i], ts[i + 1]);
            if tb <= ta {
                continue;
            }
            let ax = x0 + (x1 - x0) * ta;
            let ay = y0 + (y1 - y0) * ta;
            let bx = x0 + (x1 - x0) * tb;
            let by = y0 + (y1 - y0) * tb;
            let mid = (ax + bx) * 0.5;
            if mid >= w {
                continue;
            } else if mid <= 0.0 {
                self.line_inner(0.0, ay, 0.0, by);
            } else {
                self.line_inner(ax.clamp(0.0, w), ay, bx.clamp(0.0, w), by);
            }
        }
    }

    fn line_inner(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        let (dir, xa, ya, xb, yb) = if y0 < y1 {
            (1.0f32, x0, y0, x1, y1)
        } else {
            (-1.0f32, x1, y1, x0, y0)
        };
        let h = self.height as f32;
        let y_start = ya.max(0.0);
        let y_end = yb.min(h);
        if y_start >= y_end {
            return;
        }
        let dxdy = (xb - xa) / (yb - ya);
        let mut y = y_start;
        let mut row = y_start.floor() as i32;
        while y < y_end && row < self.height {
            let row_end = ((row + 1) as f32).min(y_end);
            let xs = xa + (y - ya) * dxdy;
            let xe = xa + (row_end - ya) * dxdy;
            self.row_piece(row, xs, xe, (row_end - y) * dir);
            y = row_end;
            row += 1;
        }
    }

    #[inline]
    fn push(&mut self, row: i32, x: i32, cover: f32, area: f32) {
        if x >= self.width || row < 0 {
            return;
        }
        let x = x.max(0);
        self.ymin = self.ymin.min(row);
        self.ymax = self.ymax.max(row);
        if self.dense {
            let o = row as usize * self.width as usize + x as usize;
            self.dense_cover[o] += cover;
            self.dense_area[o] += area;
            return;
        }
        let r = &mut self.rows[row as usize];
        r.push(Cell { x, cover, area });
        if r.len() > (self.width as usize).max(64) {
            self.switch_to_dense();
        }
    }

    /// Tramo de arista dentro de una fila: se reparte entre las columnas que cruza.
    fn row_piece(&mut self, row: i32, xs: f32, xe: f32, dy: f32) {
        let cs = xs.floor() as i32;
        let ce = xe.floor() as i32;
        if cs == ce {
            let mid = (xs + xe) * 0.5 - cs as f32;
            self.push(row, cs, dy, dy * (1.0 - mid));
            return;
        }
        let dydx = dy / (xe - xs);
        let mut x = xs;
        if xe > xs {
            let mut c = cs;
            while x < xe {
                let nx = ((c + 1) as f32).min(xe);
                let pdy = (nx - x) * dydx;
                let mid = (x + nx) * 0.5 - c as f32;
                self.push(row, c, pdy, pdy * (1.0 - mid));
                x = nx;
                c += 1;
            }
        } else {
            let mut c = cs;
            while x > xe {
                let nx = (c as f32).max(xe);
                let pdy = (nx - x) * dydx;
                let mid = (x + nx) * 0.5 - c as f32;
                self.push(row, c, pdy, pdy * (1.0 - mid));
                x = nx;
                c -= 1;
            }
        }
    }

    /// Barre las filas y llama a `span(y, x, coberturas)` con tramos de cobertura 0..255.
    /// Deja el rasterizador vacío.
    pub fn render(&mut self, even_odd: bool, span: impl FnMut(u32, u32, &[u8])) {
        if self.ymin > self.ymax {
            return;
        }
        if even_odd {
            self.render_with(span, |a| {
                let m = a.abs() % 2.0;
                let v = if m > 1.0 { 2.0 - m } else { m };
                (v * 255.0 + 0.5) as u8
            });
        } else {
            self.render_with(span, |a| (a.abs().min(1.0) * 255.0 + 0.5) as u8);
        }
    }

    #[inline]
    fn render_with(
        &mut self,
        mut span: impl FnMut(u32, u32, &[u8]),
        cov: impl Fn(f32) -> u8,
    ) {
        let width = self.width;
        let mut buf = std::mem::take(&mut self.scratch);
        if self.dense {
            let w = width as usize;
            buf.resize(w, 0);
            for y in self.ymin..=self.ymax {
                let row_off = y as usize * w;
                let covers = &mut self.dense_cover[row_off..row_off + w];
                let areas = &mut self.dense_area[row_off..row_off + w];
                let mut acc = 0.0f32;
                let mut any = false;
                for x in 0..w {
                    let a = areas[x];
                    let c = covers[x];
                    areas[x] = 0.0;
                    covers[x] = 0.0;
                    let v = cov(acc + a);
                    buf[x] = v;
                    if v != 0 {
                        any = true;
                    }
                    acc += c;
                }
                if any {
                    span(y as u32, 0, &buf);
                }
            }
            self.dense = false;
            self.scratch = buf;
            self.ymin = i32::MAX;
            self.ymax = i32::MIN;
            return;
        }
        for y in self.ymin..=self.ymax {
            let cells = &mut self.rows[y as usize];
            let n = cells.len();
            if n == 0 {
                continue;
            }
            if n == 2 {
                if cells[0].x > cells[1].x {
                    cells.swap(0, 1);
                }
            } else if n <= 16 {
                // Ordenación por inserción: mucho más rápida en trazos finos y glifos.
                for j in 1..n {
                    let key = cells[j];
                    let mut k = j;
                    while k > 0 && cells[k - 1].x > key.x {
                        cells[k] = cells[k - 1];
                        k -= 1;
                    }
                    cells[k] = key;
                }
            } else {
                cells.sort_unstable_by_key(|c| c.x);
            }
            buf.clear();
            let mut span_x = cells[0].x;
            let mut x = span_x;
            let mut acc = 0.0f32;
            let mut i = 0;
            while i < n {
                let cx = cells[i].x;
                if cx > x {
                    let v = cov(acc);
                    let gap = (cx - x) as usize;
                    if v == 0 && gap > 32 {
                        // Hueco vacío largo: cerramos el tramo actual.
                        if !buf.is_empty() {
                            span(y as u32, span_x as u32, &buf);
                            buf.clear();
                        }
                        span_x = cx;
                    } else {
                        buf.resize(buf.len() + gap, v);
                    }
                }
                let mut area = cells[i].area;
                let mut cover = cells[i].cover;
                i += 1;
                while i < n && cells[i].x == cx {
                    area += cells[i].area;
                    cover += cells[i].cover;
                    i += 1;
                }
                buf.push(cov(acc + area));
                acc += cover;
                x = cx + 1;
            }
            let tail = cov(acc);
            if tail > 0 && x < width {
                buf.resize(buf.len() + (width - x) as usize, tail);
            }
            if !buf.is_empty() {
                span(y as u32, span_x as u32, &buf);
            }
            cells.clear();
        }
        self.scratch = buf;
        self.ymin = i32::MAX;
        self.ymax = i32::MIN;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coverage(r: &mut Rasterizer, even_odd: bool) -> Vec<u8> {
        let w = r.width() as usize;
        let mut out = vec![0u8; w * r.height() as usize];
        r.render(even_odd, |y, x, c| {
            let o = y as usize * w + x as usize;
            out[o..o + c.len()].copy_from_slice(c);
        });
        out
    }

    #[test]
    fn cuadrado_alineado_es_exacto() {
        let mut r = Rasterizer::new(10, 10);
        r.add_polygon(&[
            Pt::new(2.0, 2.0),
            Pt::new(6.0, 2.0),
            Pt::new(6.0, 5.0),
            Pt::new(2.0, 5.0),
        ]);
        let c = coverage(&mut r, false);
        for y in 0..10 {
            for x in 0..10 {
                let inside = (2..6).contains(&x) && (2..5).contains(&y);
                assert_eq!(c[y * 10 + x], if inside { 255 } else { 0 }, "({x},{y})");
            }
        }
    }

    #[test]
    fn medio_pixel_da_media_cobertura() {
        let mut r = Rasterizer::new(4, 1);
        r.add_polygon(&[
            Pt::new(0.5, 0.0),
            Pt::new(2.0, 0.0),
            Pt::new(2.0, 1.0),
            Pt::new(0.5, 1.0),
        ]);
        let c = coverage(&mut r, false);
        assert_eq!(c, vec![128, 255, 0, 0]);
    }

    #[test]
    fn even_odd_hace_agujero() {
        let outer = [
            Pt::new(0.0, 0.0),
            Pt::new(8.0, 0.0),
            Pt::new(8.0, 8.0),
            Pt::new(0.0, 8.0),
        ];
        let inner = [
            Pt::new(2.0, 2.0),
            Pt::new(6.0, 2.0),
            Pt::new(6.0, 6.0),
            Pt::new(2.0, 6.0),
        ];
        let mut r = Rasterizer::new(8, 8);
        r.add_polygon(&outer);
        r.add_polygon(&inner);
        let eo = coverage(&mut r, true);
        assert_eq!(eo[4 * 8 + 4], 0);
        assert_eq!(eo[8 + 1], 255);
        r.add_polygon(&outer);
        r.add_polygon(&inner);
        let nz = coverage(&mut r, false);
        assert_eq!(nz[4 * 8 + 4], 255);
    }

    #[test]
    fn recorte_fuera_del_lienzo() {
        // Polígono que se sale por la izquierda y por arriba.
        let mut r = Rasterizer::new(4, 4);
        r.add_polygon(&[
            Pt::new(-10.0, -10.0),
            Pt::new(2.0, -10.0),
            Pt::new(2.0, 2.0),
            Pt::new(-10.0, 2.0),
        ]);
        let c = coverage(&mut r, false);
        assert_eq!(&c[0..4], &[255, 255, 0, 0]);
        assert_eq!(&c[8..12], &[0, 0, 0, 0]);
    }
}
