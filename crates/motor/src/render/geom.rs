//! Geometría: matrices afines, trazados y aplanado de curvas.

/// Matriz afín PDF `[a b c d e f]`: x' = a·x + c·y + e, y' = b·x + d·y + f.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matrix {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Matrix {
    pub const IDENTITY: Matrix = Matrix {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    pub fn new(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Matrix {
        Matrix { a, b, c, d, e, f }
    }

    pub fn translate(tx: f64, ty: f64) -> Matrix {
        Matrix::new(1.0, 0.0, 0.0, 1.0, tx, ty)
    }

    pub fn scale(sx: f64, sy: f64) -> Matrix {
        Matrix::new(sx, 0.0, 0.0, sy, 0.0, 0.0)
    }

    /// Aplica primero `self` y después `o`.
    pub fn then(&self, o: &Matrix) -> Matrix {
        Matrix {
            a: self.a * o.a + self.b * o.c,
            b: self.a * o.b + self.b * o.d,
            c: self.c * o.a + self.d * o.c,
            d: self.c * o.b + self.d * o.d,
            e: self.e * o.a + self.f * o.c + o.e,
            f: self.e * o.b + self.f * o.d + o.f,
        }
    }

    #[inline]
    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }

    #[inline]
    pub fn apply_f32(&self, p: Pt) -> Pt {
        let (x, y) = self.apply(p.x as f64, p.y as f64);
        Pt::new(x as f32, y as f32)
    }

    pub fn det(&self) -> f64 {
        self.a * self.d - self.b * self.c
    }

    pub fn invert(&self) -> Option<Matrix> {
        let det = self.det();
        if det == 0.0 || !det.is_finite() {
            return None;
        }
        let ia = self.d / det;
        let ib = -self.b / det;
        let ic = -self.c / det;
        let id = self.a / det;
        let ie = -(self.e * ia + self.f * ic);
        let if_ = -(self.e * ib + self.f * id);
        if !(ia.is_finite()
            && ib.is_finite()
            && ic.is_finite()
            && id.is_finite()
            && ie.is_finite()
            && if_.is_finite())
        {
            return None;
        }
        Some(Matrix {
            a: ia,
            b: ib,
            c: ic,
            d: id,
            e: ie,
            f: if_,
        })
    }

    /// Factor de escala medio (para grosores de línea).
    pub fn expansion(&self) -> f64 {
        self.det().abs().sqrt()
    }

    pub fn from_slice(v: &[f64]) -> Option<Matrix> {
        if v.len() < 6 {
            return None;
        }
        Some(Matrix::new(v[0], v[1], v[2], v[3], v[4], v[5]))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Pt {
    pub x: f32,
    pub y: f32,
}

impl Pt {
    #[inline]
    pub fn new(x: f32, y: f32) -> Pt {
        Pt { x, y }
    }
}

/// Caja envolvente.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BBox {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl BBox {
    pub const EMPTY: BBox = BBox {
        x0: f32::INFINITY,
        y0: f32::INFINITY,
        x1: f32::NEG_INFINITY,
        y1: f32::NEG_INFINITY,
    };

    #[inline]
    pub fn add(&mut self, p: Pt) {
        self.x0 = self.x0.min(p.x);
        self.y0 = self.y0.min(p.y);
        self.x1 = self.x1.max(p.x);
        self.y1 = self.y1.max(p.y);
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        !(self.x0 <= self.x1 && self.y0 <= self.y1)
    }

    #[inline]
    pub fn expand(&self, d: f32) -> BBox {
        BBox {
            x0: self.x0 - d,
            y0: self.y0 - d,
            x1: self.x1 + d,
            y1: self.y1 + d,
        }
    }

    #[inline]
    pub fn intersects(&self, o: &BBox) -> bool {
        self.x0 <= o.x1 && o.x0 <= self.x1 && self.y0 <= o.y1 && o.y0 <= self.y1
    }

    /// Caja de las 4 esquinas transformadas.
    #[inline]
    pub fn transform(&self, m: &Matrix) -> BBox {
        if self.is_empty() {
            return BBox::EMPTY;
        }
        let ax0 = m.a * self.x0 as f64;
        let ax1 = m.a * self.x1 as f64;
        let cx0 = m.c * self.y0 as f64;
        let cx1 = m.c * self.y1 as f64;
        let bx0 = m.b * self.x0 as f64;
        let bx1 = m.b * self.x1 as f64;
        let dx0 = m.d * self.y0 as f64;
        let dx1 = m.d * self.y1 as f64;
        BBox {
            x0: (ax0.min(ax1) + cx0.min(cx1) + m.e) as f32,
            y0: (bx0.min(bx1) + dx0.min(dx1) + m.f) as f32,
            x1: (ax0.max(ax1) + cx0.max(cx1) + m.e) as f32,
            y1: (bx0.max(bx1) + dx0.max(dx1) + m.f) as f32,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seg {
    Move(Pt),
    Line(Pt),
    Cubic(Pt, Pt, Pt),
    Close,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Path {
    pub segs: Vec<Seg>,
}

impl Path {
    pub fn new() -> Path {
        Path { segs: Vec::new() }
    }
    pub fn move_to(&mut self, p: Pt) {
        self.segs.push(Seg::Move(p));
    }
    pub fn line_to(&mut self, p: Pt) {
        self.segs.push(Seg::Line(p));
    }
    pub fn cubic_to(&mut self, c1: Pt, c2: Pt, p: Pt) {
        self.segs.push(Seg::Cubic(c1, c2, p));
    }
    pub fn close(&mut self) {
        self.segs.push(Seg::Close);
    }
    pub fn is_empty(&self) -> bool {
        self.segs.is_empty()
    }

    pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Path {
        let mut p = Path::new();
        p.move_to(Pt::new(x, y));
        p.line_to(Pt::new(x + w, y));
        p.line_to(Pt::new(x + w, y + h));
        p.line_to(Pt::new(x, y + h));
        p.close();
        p
    }

    /// Caja envolvente (de los puntos de control: suficiente para descartar).
    pub fn bbox(&self) -> BBox {
        bbox_of(&self.segs)
    }

    pub fn transform(&self, m: &Matrix) -> Path {
        Path {
            segs: self.segs.iter().map(|s| s.transform(m)).collect(),
        }
    }

    /// Si el trazado es un rectángulo alineado con los ejes tras `m`, lo devuelve.
    pub fn as_axis_rect(&self, m: &Matrix) -> Option<BBox> {
        axis_rect(self.segs.iter().copied(), m)
    }
}

impl Seg {
    #[inline]
    pub fn transform(&self, m: &Matrix) -> Seg {
        match *self {
            Seg::Move(p) => Seg::Move(m.apply_f32(p)),
            Seg::Line(p) => Seg::Line(m.apply_f32(p)),
            Seg::Cubic(a, b, c) => Seg::Cubic(m.apply_f32(a), m.apply_f32(b), m.apply_f32(c)),
            Seg::Close => Seg::Close,
        }
    }
}

/// Caja envolvente de unos segmentos (puntos de control incluidos).
pub fn bbox_of(segs: &[Seg]) -> BBox {
    let mut b = BBox::EMPTY;
    for s in segs {
        match *s {
            Seg::Move(p) | Seg::Line(p) => b.add(p),
            Seg::Cubic(c1, c2, p) => {
                b.add(c1);
                b.add(c2);
                b.add(p);
            }
            Seg::Close => {}
        }
    }
    b
}

/// Si los segmentos forman un rectángulo alineado con los ejes tras `m`, lo devuelve.
pub fn axis_rect(segs: impl IntoIterator<Item = Seg>, m: &Matrix) -> Option<BBox> {
    let mut pts = Vec::with_capacity(5);
    for s in segs {
        match s {
            Seg::Move(p) if pts.is_empty() => pts.push(m.apply_f32(p)),
            Seg::Line(p) => pts.push(m.apply_f32(p)),
            Seg::Close => {}
            _ => return None,
        }
    }
    if pts.len() == 5 && pts[4] == pts[0] {
        pts.pop();
    }
    if pts.len() != 4 {
        return None;
    }
    let eq = |a: f32, b: f32| (a - b).abs() < 0.01;
    let horizontal_first = eq(pts[0].y, pts[1].y)
        && eq(pts[1].x, pts[2].x)
        && eq(pts[2].y, pts[3].y)
        && eq(pts[3].x, pts[0].x);
    let vertical_first = eq(pts[0].x, pts[1].x)
        && eq(pts[1].y, pts[2].y)
        && eq(pts[2].x, pts[3].x)
        && eq(pts[3].y, pts[0].y);
    if !(horizontal_first || vertical_first) {
        return None;
    }
    let mut b = BBox::EMPTY;
    for p in pts {
        b.add(p);
    }
    Some(b)
}

/// Polilíneas en coordenadas de dispositivo (píxeles), en un único búfer.
///
/// Se reutiliza entre elementos: `clear()` conserva la memoria reservada, así
/// que pintar cientos de miles de líneas no hace ni una reserva por línea.
#[derive(Debug, Clone, Default)]
pub struct Polylines {
    pub pts: Vec<Pt>,
    /// (inicio, longitud, cerrada)
    pub lines: Vec<(u32, u32, bool)>,
}

impl Polylines {
    pub fn clear(&mut self) {
        self.pts.clear();
        self.lines.clear();
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&[Pt], bool)> {
        self.lines
            .iter()
            .map(|&(s, n, c)| (&self.pts[s as usize..(s + n) as usize], c))
    }

    /// Añade una polilínea completa.
    pub fn push(&mut self, pts: &[Pt], closed: bool) {
        let s = self.pts.len() as u32;
        self.pts.extend_from_slice(pts);
        self.lines.push((s, pts.len() as u32, closed));
    }
}

/// Tolerancia de aplanado de curvas en píxeles: invisible a simple vista.
pub const FLATTEN_TOLERANCE: f32 = 0.2;

/// Transforma a dispositivo y aplana las curvas en polilíneas (se añaden a `out`).
pub fn flatten(segs: impl IntoIterator<Item = Seg>, m: &Matrix, out: &mut Polylines) {
    let mut begin = out.pts.len();
    let mut last = Pt::default();
    let mut start = Pt::default();
    // Cierra la polilínea en curso. Un punto aislado se conserva (remates).
    let flush = |out: &mut Polylines, begin: &mut usize, closed: bool| {
        let n = out.pts.len() - *begin;
        if n >= 1 {
            out.lines.push((*begin as u32, n as u32, closed));
        }
        *begin = out.pts.len();
    };
    for s in segs {
        match s {
            Seg::Move(p) => {
                flush(out, &mut begin, false);
                let p = m.apply_f32(p);
                out.pts.push(p);
                last = p;
                start = p;
            }
            Seg::Line(p) => {
                let p = m.apply_f32(p);
                if out.pts.len() == begin {
                    out.pts.push(last);
                }
                out.pts.push(p);
                last = p;
            }
            Seg::Cubic(c1, c2, p) => {
                let (c1, c2, p) = (m.apply_f32(c1), m.apply_f32(c2), m.apply_f32(p));
                if out.pts.len() == begin {
                    out.pts.push(last);
                }
                flatten_cubic(last, c1, c2, p, &mut out.pts);
                last = p;
            }
            Seg::Close => {
                if out.pts.len() > begin {
                    flush(out, &mut begin, true);
                }
                last = start;
            }
        }
    }
    flush(out, &mut begin, false);
}

/// Aplana una cúbica con el número de segmentos justo (fórmula de Wang).
pub fn flatten_cubic(p0: Pt, p1: Pt, p2: Pt, p3: Pt, out: &mut Vec<Pt>) {
    let ddx = (p0.x - 2.0 * p1.x + p2.x)
        .abs()
        .max((p1.x - 2.0 * p2.x + p3.x).abs());
    let ddy = (p0.y - 2.0 * p1.y + p2.y)
        .abs()
        .max((p1.y - 2.0 * p2.y + p3.y).abs());
    let dd = (ddx * ddx + ddy * ddy).sqrt();
    let n = ((0.75 * dd / FLATTEN_TOLERANCE).sqrt().ceil() as usize).clamp(1, 512);
    if !dd.is_finite() {
        out.push(p3);
        return;
    }
    let step = 1.0 / n as f32;
    for i in 1..n {
        let t = i as f32 * step;
        let mt = 1.0 - t;
        let a = mt * mt * mt;
        let b = 3.0 * mt * mt * t;
        let c = 3.0 * mt * t * t;
        let d = t * t * t;
        out.push(Pt::new(
            a * p0.x + b * p1.x + c * p2.x + d * p3.x,
            a * p0.y + b * p1.y + c * p2.y + d * p3.y,
        ));
    }
    out.push(p3);
}

/// Streams a filled path directly into `emit(p0, p1)` without allocating an
/// intermediate polyline buffer, using the cubic Bezier convex-hull property
/// and vertical winding invariance to replace curves wholly outside `[0..w, 0..h]`
/// with a single straight chord (mathematically identical raster coverage).
pub fn stream_fill_edges(
    segs: impl IntoIterator<Item = Seg>,
    m: &Matrix,
    w: f32,
    h: f32,
    mut emit: impl FnMut(Pt, Pt),
) {
    let mut last = Pt::default();
    let mut start = Pt::default();
    let mut open = false;
    for s in segs {
        match s {
            Seg::Move(p) => {
                if open {
                    emit(last, start);
                }
                let p = m.apply_f32(p);
                last = p;
                start = p;
                open = true;
            }
            Seg::Line(p) => {
                let p = m.apply_f32(p);
                emit(last, p);
                last = p;
                open = true;
            }
            Seg::Cubic(c1, c2, p) => {
                let (c1, c2, p) = (m.apply_f32(c1), m.apply_f32(c2), m.apply_f32(p));
                // Convex-hull cull: any curve completely outside Y=[0,h] or X=[0,w]
                // has the exact same rasterization & left-edge winding as its chord.
                if (last.y <= 0.0 && c1.y <= 0.0 && c2.y <= 0.0 && p.y <= 0.0)
                    || (last.y >= h && c1.y >= h && c2.y >= h && p.y >= h)
                    || (last.x >= w && c1.x >= w && c2.x >= w && p.x >= w)
                    || (last.x <= 0.0 && c1.x <= 0.0 && c2.x <= 0.0 && p.x <= 0.0)
                {
                    emit(last, p);
                } else {
                    let p0 = last;
                    let ddx = (p0.x - 2.0 * c1.x + c2.x)
                        .abs()
                        .max((c1.x - 2.0 * c2.x + p.x).abs());
                    let ddy = (p0.y - 2.0 * c1.y + c2.y)
                        .abs()
                        .max((c1.y - 2.0 * c2.y + p.y).abs());
                    let dd2 = ddx * ddx + ddy * ddy;
                    if !dd2.is_finite() || dd2 <= (FLATTEN_TOLERANCE / 0.75) * (FLATTEN_TOLERANCE / 0.75) {
                        emit(p0, p);
                    } else {
                        let dd = dd2.sqrt();
                        let n = ((0.75 * dd / FLATTEN_TOLERANCE).sqrt().ceil() as usize).clamp(1, 512);
                        let step = 1.0 / n as f32;
                        let mut prev = p0;
                        for i in 1..n {
                            let t = i as f32 * step;
                            let mt = 1.0 - t;
                            let a = mt * mt * mt;
                            let b = 3.0 * mt * mt * t;
                            let c = 3.0 * mt * t * t;
                            let d = t * t * t;
                            let pt = Pt::new(
                                a * p0.x + b * c1.x + c * c2.x + d * p.x,
                                a * p0.y + b * c1.y + c * c2.y + d * p.y,
                            );
                            emit(prev, pt);
                            prev = pt;
                        }
                        emit(prev, p);
                    }
                }
                last = p;
                open = true;
            }
            Seg::Close => {
                if open {
                    emit(last, start);
                    open = false;
                }
                last = start;
            }
        }
    }
    if open {
        emit(last, start);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inversa_y_composicion() {
        let m = Matrix::new(2.0, 0.5, -0.3, 1.5, 10.0, -4.0);
        let inv = m.invert().unwrap();
        let (x, y) = m.then(&inv).apply(3.0, 7.0);
        assert!((x - 3.0).abs() < 1e-9 && (y - 7.0).abs() < 1e-9);
    }

    #[test]
    fn detecta_rectangulo() {
        let p = Path::rect(10.0, 20.0, 30.0, 40.0);
        let b = p.as_axis_rect(&Matrix::IDENTITY).unwrap();
        assert_eq!((b.x0, b.y0, b.x1, b.y1), (10.0, 20.0, 40.0, 60.0));
    }
}
