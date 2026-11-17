//! Geometría de la página para medir con precisión: todos los segmentos del
//! dibujo (líneas, contornos, curvas aproximadas) en una rejilla espacial,
//! para "enganchar" el cursor a extremos, puntos medios, cruces y líneas
//! en microsegundos, aunque el plano tenga cientos de miles de trazos.

use crate::render::display::{DisplayList, Item};
use crate::render::geom::{Pt, Seg};

/// A qué se ha enganchado el cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapKind {
    /// Extremo de una línea (o esquina).
    End,
    /// Cruce de dos líneas.
    Cross,
    /// Punto medio de una línea.
    Mid,
    /// Sobre una línea (el punto más cercano).
    Line,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Snap {
    pub pt: Pt,
    pub kind: SnapKind,
}

/// Segmentos de la página indexados en una rejilla.
pub struct Geometry {
    segs: Vec<[f32; 4]>,
    x0: f32,
    y0: f32,
    cell: f32,
    nx: usize,
    ny: usize,
    /// Rejilla en formato compacto: los segmentos de la celda `c` son
    /// `idx[start[c]..start[c + 1]]`.
    start: Vec<u32>,
    idx: Vec<u32>,
}

/// Puntos de una curva de Bézier para aproximarla con segmentos.
const CURVE_STEPS: usize = 8;

impl Geometry {
    /// Saca los segmentos de los rellenos y trazos de la página.
    pub fn from_display_list(list: &DisplayList) -> Geometry {
        let mut segs: Vec<[f32; 4]> = Vec::new();
        for it in &list.items {
            if let Item::Fill { path, .. } | Item::Stroke { path, .. } = it {
                path_segments(list, *path, &mut segs);
            }
        }
        Geometry::from_segments(segs)
    }

    pub fn from_segments(segs: Vec<[f32; 4]>) -> Geometry {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for s in &segs {
            x0 = x0.min(s[0].min(s[2]));
            y0 = y0.min(s[1].min(s[3]));
            x1 = x1.max(s[0].max(s[2]));
            y1 = y1.max(s[1].max(s[3]));
        }
        if segs.is_empty() {
            return Geometry { segs, x0: 0.0, y0: 0.0, cell: 1.0, nx: 1, ny: 1, start: vec![0, 0], idx: Vec::new() };
        }
        // Unas pocas líneas por celda; sin pasarse de memoria.
        let (w, h) = ((x1 - x0).max(1.0), (y1 - y0).max(1.0));
        let target = (segs.len() as f32 / 3.0).clamp(1.0, 2_000_000.0);
        let cell = (w * h / target).sqrt().max(1.0);
        let nx = ((w / cell) as usize + 1).min(4096);
        let ny = ((h / cell) as usize + 1).min(4096);
        let cell = (w / nx as f32).max(h / ny as f32).max(0.5) * 1.0001;
        let mut g = Geometry { segs, x0, y0, cell, nx, ny, start: Vec::new(), idx: Vec::new() };
        // Dos pasadas: contar y luego colocar.
        let mut count = vec![0u32; nx * ny + 1];
        for i in 0..g.segs.len() {
            g.cells_of(i, |c| count[c] += 1);
        }
        let mut start = vec![0u32; nx * ny + 1];
        let mut acc = 0u32;
        for c in 0..nx * ny {
            start[c] = acc;
            acc += count[c];
        }
        start[nx * ny] = acc;
        let mut fill = start.clone();
        let mut idx = vec![0u32; acc as usize];
        for i in 0..g.segs.len() {
            g.cells_of(i, |c| {
                idx[fill[c] as usize] = i as u32;
                fill[c] += 1;
            });
        }
        g.start = start;
        g.idx = idx;
        g
    }

    pub fn len(&self) -> usize {
        self.segs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.segs.is_empty()
    }

    fn cell_xy(&self, x: f32, y: f32) -> (usize, usize) {
        let cx = ((x - self.x0) / self.cell).floor().clamp(0.0, (self.nx - 1) as f32) as usize;
        let cy = ((y - self.y0) / self.cell).floor().clamp(0.0, (self.ny - 1) as f32) as usize;
        (cx, cy)
    }

    /// Celdas que toca el segmento `i` (recorriéndolo, sin duplicados seguidos).
    fn cells_of(&self, i: usize, mut f: impl FnMut(usize)) {
        let s = self.segs[i];
        let len = (s[2] - s[0]).hypot(s[3] - s[1]);
        let steps = ((len / (self.cell * 0.5)).ceil() as usize).max(1);
        let mut last = usize::MAX;
        for k in 0..=steps {
            let t = k as f32 / steps as f32;
            let (cx, cy) = self.cell_xy(s[0] + (s[2] - s[0]) * t, s[1] + (s[3] - s[1]) * t);
            let c = cy * self.nx + cx;
            if c != last {
                f(c);
                last = c;
            }
        }
    }

    /// Segmentos que pasan cerca de `p` (a menos de `r`, aproximadamente).
    pub fn near(&self, p: Pt, r: f32) -> Vec<[f32; 4]> {
        let mut out: Vec<u32> = Vec::new();
        if self.segs.is_empty() {
            return Vec::new();
        }
        let (ax, ay) = self.cell_xy(p.x - r, p.y - r);
        let (bx, by) = self.cell_xy(p.x + r, p.y + r);
        for cy in ay..=by {
            for cx in ax..=bx {
                let c = cy * self.nx + cx;
                out.extend_from_slice(&self.idx[self.start[c] as usize..self.start[c + 1] as usize]);
            }
        }
        out.sort_unstable();
        out.dedup();
        out.into_iter()
            .map(|i| self.segs[i as usize])
            .filter(|s| dist_seg(p, s) <= r)
            .collect()
    }

    /// Segmentos que tocan (aproximadamente) el rectángulo dado.
    pub fn in_rect(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<[f32; 4]> {
        if self.segs.is_empty() {
            return Vec::new();
        }
        let (ax, ay) = self.cell_xy(x0, y0);
        let (bx, by) = self.cell_xy(x1, y1);
        let mut out: Vec<u32> = Vec::new();
        for cy in ay..=by {
            for cx in ax..=bx {
                let c = cy * self.nx + cx;
                out.extend_from_slice(&self.idx[self.start[c] as usize..self.start[c + 1] as usize]);
            }
        }
        out.sort_unstable();
        out.dedup();
        out.into_iter()
            .map(|i| self.segs[i as usize])
            .filter(|s| s[0].max(s[2]) >= x0 && s[0].min(s[2]) <= x1 && s[1].max(s[3]) >= y0 && s[1].min(s[3]) <= y1)
            .collect()
    }

    /// Todos los segmentos (para quien quiera recorrerlos).
    pub fn segments(&self) -> &[[f32; 4]] {
        &self.segs
    }

    /// Punto del dibujo al que engancharse cerca de `p` (radio `r`).
    /// Prioridad: extremos y cruces; si no, puntos medios; si no, la línea.
    pub fn snap(&self, p: Pt, r: f32) -> Option<Snap> {
        let near = self.near(p, r);
        if near.is_empty() {
            return None;
        }
        let d = |q: Pt| (q.x - p.x).hypot(q.y - p.y);
        let mut best: Option<(f32, Snap)> = None;
        let take = |q: Pt, kind: SnapKind, lim: f32, best: &mut Option<(f32, Snap)>| {
            let dq = d(q);
            if dq <= lim && best.as_ref().is_none_or(|b| dq < b.0) {
                *best = Some((dq, Snap { pt: q, kind }));
            }
        };
        // Extremos.
        for s in &near {
            take(Pt::new(s[0], s[1]), SnapKind::End, r, &mut best);
            take(Pt::new(s[2], s[3]), SnapKind::End, r, &mut best);
        }
        // Cruces (entre las líneas cercanas; se limita por si hay muchísimas).
        let m = near.len().min(400);
        for i in 0..m {
            for j in i + 1..m {
                if let Some(q) = intersect(&near[i], &near[j]) {
                    take(q, SnapKind::Cross, r, &mut best);
                }
            }
        }
        if let Some((_, s)) = best {
            return Some(s);
        }
        for s in &near {
            take(Pt::new((s[0] + s[2]) / 2.0, (s[1] + s[3]) / 2.0), SnapKind::Mid, r * 0.6, &mut best);
        }
        if let Some((_, s)) = best {
            return Some(s);
        }
        for s in &near {
            take(project(p, s), SnapKind::Line, r, &mut best);
        }
        best.map(|b| b.1)
    }
}

/// Segmentos de un trazado (las curvas, en tramos rectos).
fn path_segments(list: &DisplayList, path: crate::render::display::PathRef, segs: &mut Vec<[f32; 4]>) {
    let (mut cur, mut first) = (Pt::new(0.0, 0.0), Pt::new(0.0, 0.0));
    for s in list.path(path).iter() {
        match s {
            Seg::Move(p) => {
                cur = p;
                first = p;
            }
            Seg::Line(p) => {
                push(segs, cur, p);
                cur = p;
            }
            Seg::Cubic(c1, c2, p) => {
                let mut prev = cur;
                for k in 1..=CURVE_STEPS {
                    let t = k as f32 / CURVE_STEPS as f32;
                    let u = 1.0 - t;
                    let q = Pt::new(
                        u * u * u * cur.x + 3.0 * u * u * t * c1.x + 3.0 * u * t * t * c2.x + t * t * t * p.x,
                        u * u * u * cur.y + 3.0 * u * u * t * c1.y + 3.0 * u * t * t * c2.y + t * t * t * p.y,
                    );
                    push(segs, prev, q);
                    prev = q;
                }
                cur = p;
            }
            Seg::Close => {
                push(segs, cur, first);
                cur = first;
            }
        }
    }
}

/// Algo que da los segmentos de una zona de la página.
pub trait Segments {
    fn in_rect(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<[f32; 4]>;
}

impl Segments for Geometry {
    fn in_rect(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<[f32; 4]> {
        Geometry::in_rect(self, x0, y0, x1, y1)
    }
}

/// Segmentos leídos directamente de la display list, sin índice: para unas
/// pocas consultas (buscar la escala) sale mucho más barato que indexar toda
/// la página.
pub struct ListSegments<'a>(pub &'a DisplayList);

impl Segments for ListSegments<'_> {
    fn in_rect(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<[f32; 4]> {
        let mut segs = Vec::new();
        for it in &self.0.items {
            if let Item::Fill { path, bbox, .. } | Item::Stroke { path, bbox, .. } = it {
                if bbox.x1 >= x0 && bbox.x0 <= x1 && bbox.y1 >= y0 && bbox.y0 <= y1 {
                    path_segments(self.0, *path, &mut segs);
                }
            }
        }
        segs.retain(|s| s[0].max(s[2]) >= x0 && s[0].min(s[2]) <= x1 && s[1].max(s[3]) >= y0 && s[1].min(s[3]) <= y1);
        segs
    }
}

fn push(segs: &mut Vec<[f32; 4]>, a: Pt, b: Pt) {
    if (a.x - b.x).abs() + (a.y - b.y).abs() > 1e-4 && a.x.is_finite() && b.x.is_finite() && a.y.is_finite() && b.y.is_finite() {
        segs.push([a.x, a.y, b.x, b.y]);
    }
}

/// Punto del segmento más cercano a `p`.
pub fn project(p: Pt, s: &[f32; 4]) -> Pt {
    let (dx, dy) = (s[2] - s[0], s[3] - s[1]);
    let l2 = dx * dx + dy * dy;
    if l2 <= 1e-12 {
        return Pt::new(s[0], s[1]);
    }
    let t = (((p.x - s[0]) * dx + (p.y - s[1]) * dy) / l2).clamp(0.0, 1.0);
    Pt::new(s[0] + dx * t, s[1] + dy * t)
}

pub fn dist_seg(p: Pt, s: &[f32; 4]) -> f32 {
    let q = project(p, s);
    (q.x - p.x).hypot(q.y - p.y)
}

/// Cruce de dos segmentos (si se cortan, sin contar los paralelos).
fn intersect(a: &[f32; 4], b: &[f32; 4]) -> Option<Pt> {
    let (r1, r2) = (a[2] - a[0], a[3] - a[1]);
    let (s1, s2) = (b[2] - b[0], b[3] - b[1]);
    let den = r1 * s2 - r2 * s1;
    let la = r1.hypot(r2);
    let lb = s1.hypot(s2);
    if den.abs() <= 1e-6 * la * lb {
        return None;
    }
    let (qx, qy) = (b[0] - a[0], b[1] - a[1]);
    let t = (qx * s2 - qy * s1) / den;
    let u = (qx * r2 - qy * r1) / den;
    let e = 1e-4;
    ((-e..=1.0 + e).contains(&t) && (-e..=1.0 + e).contains(&u)).then(|| Pt::new(a[0] + r1 * t, a[1] + r2 * t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engancha_extremos_cruces_medios_y_lineas() {
        // Una cruz y una línea suelta.
        let g = Geometry::from_segments(vec![[0.0, 50.0, 100.0, 50.0], [50.0, 0.0, 50.0, 100.0], [200.0, 0.0, 300.0, 0.0]]);
        assert_eq!(g.snap(Pt::new(2.0, 51.0), 5.0).unwrap().kind, SnapKind::End);
        let c = g.snap(Pt::new(52.0, 48.0), 5.0).unwrap();
        assert_eq!((c.kind, c.pt), (SnapKind::Cross, Pt::new(50.0, 50.0)));
        let m = g.snap(Pt::new(251.0, 2.0), 5.0).unwrap();
        assert_eq!((m.kind, m.pt), (SnapKind::Mid, Pt::new(250.0, 0.0)));
        let l = g.snap(Pt::new(220.0, 3.0), 5.0).unwrap();
        assert_eq!((l.kind, l.pt), (SnapKind::Line, Pt::new(220.0, 0.0)));
        assert!(g.snap(Pt::new(150.0, 150.0), 5.0).is_none());
    }

    #[test]
    fn rejilla_con_muchas_lineas() {
        // 200.000 líneas cortas en una malla: buscar sigue siendo inmediato.
        let mut segs = Vec::new();
        for i in 0..200_000 {
            let x = (i % 1000) as f32 * 3.0;
            let y = (i / 1000) as f32 * 3.0;
            segs.push([x, y, x + 2.0, y]);
        }
        let g = Geometry::from_segments(segs);
        let t = std::time::Instant::now();
        for k in 0..1000 {
            let p = Pt::new((k * 7 % 3000) as f32 + 0.3, (k * 13 % 600) as f32 + 0.2);
            let _ = g.snap(p, 2.0);
        }
        assert!(t.elapsed().as_millis() < 500, "{:?}", t.elapsed());
        let s = g.snap(Pt::new(1500.2, 300.4), 1.0).unwrap();
        assert_eq!(s.pt, Pt::new(1500.0, 300.0));
    }
}
