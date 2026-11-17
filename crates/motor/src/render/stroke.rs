//! Convierte trazos (líneas con grosor) en polígonos que rellena el rasterizador.
//!
//! Cada segmento se convierte en un cuadrilátero y cada unión/remate en un
//! polígono pequeño. Todos se orientan igual y se rellenan con nonzero, así que
//! sus solapes se unen sin huecos.

use super::geom::{Polyline, Pt};
use super::raster::Rasterizer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    Butt,
    Round,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Join {
    Miter,
    Round,
    Bevel,
}

#[derive(Debug, Clone)]
pub struct StrokeParams {
    /// Mitad del grosor en píxeles.
    pub half_width: f32,
    pub cap: Cap,
    pub join: Join,
    pub miter_limit: f32,
}

/// Añade al rasterizador los polígonos del trazo.
pub fn stroke(lines: &[Polyline], p: &StrokeParams, r: &mut Rasterizer) {
    let mut poly: Vec<Pt> = Vec::with_capacity(64);
    let mut emit = |pts: &[Pt], r: &mut Rasterizer| {
        // Orientación uniforme para que nonzero una los solapes.
        let mut area = 0.0f32;
        for i in 0..pts.len() {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            area += a.x * b.y - b.x * a.y;
        }
        if area < 0.0 {
            poly.clear();
            poly.extend(pts.iter().rev());
            r.add_polygon(&poly);
        } else {
            r.add_polygon(pts);
        }
    };
    let hw = p.half_width;

    for line in lines {
        // Quitamos puntos repetidos.
        let mut pts: Vec<Pt> = Vec::with_capacity(line.pts.len());
        for &q in &line.pts {
            if pts
                .last()
                .is_none_or(|l: &Pt| (l.x - q.x).abs() > 1e-4 || (l.y - q.y).abs() > 1e-4)
            {
                pts.push(q);
            }
        }
        if line.closed && pts.len() > 2 {
            let (f, l) = (pts[0], pts[pts.len() - 1]);
            if (f.x - l.x).abs() <= 1e-4 && (f.y - l.y).abs() <= 1e-4 {
                pts.pop();
            }
        }
        if pts.len() == 1 {
            // Punto: solo visible con remate redondo o cuadrado.
            match p.cap {
                Cap::Round => emit(&circle(pts[0], hw), r),
                Cap::Square => {
                    let c = pts[0];
                    emit(
                        &[
                            Pt::new(c.x - hw, c.y - hw),
                            Pt::new(c.x + hw, c.y - hw),
                            Pt::new(c.x + hw, c.y + hw),
                            Pt::new(c.x - hw, c.y + hw),
                        ],
                        r,
                    );
                }
                Cap::Butt => {}
            }
            continue;
        }
        if pts.len() < 2 {
            continue;
        }
        let closed = line.closed && pts.len() > 2;
        let n = pts.len();
        let seg_count = if closed { n } else { n - 1 };

        for i in 0..seg_count {
            let a = pts[i];
            let b = pts[(i + 1) % n];
            let Some((_, nrm)) = dir_normal(a, b) else {
                continue;
            };
            let o = Pt::new(nrm.x * hw, nrm.y * hw);
            emit(
                &[
                    Pt::new(a.x + o.x, a.y + o.y),
                    Pt::new(b.x + o.x, b.y + o.y),
                    Pt::new(b.x - o.x, b.y - o.y),
                    Pt::new(a.x - o.x, a.y - o.y),
                ],
                r,
            );
        }

        // Uniones.
        let joins: Box<dyn Iterator<Item = usize>> = if closed {
            Box::new(0..n)
        } else {
            Box::new(1..n - 1)
        };
        for i in joins {
            let prev = pts[(i + n - 1) % n];
            let cur = pts[i];
            let next = pts[(i + 1) % n];
            join(prev, cur, next, p, &mut |q: &[Pt]| emit(q, r));
        }

        // Remates.
        if !closed {
            cap(pts[1], pts[0], p, &mut |q: &[Pt]| emit(q, r));
            cap(pts[n - 2], pts[n - 1], p, &mut |q: &[Pt]| emit(q, r));
        }
    }
}

fn dir_normal(a: Pt, b: Pt) -> Option<(Pt, Pt)> {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-6 {
        return None;
    }
    let d = Pt::new(dx / len, dy / len);
    Some((d, Pt::new(-d.y, d.x)))
}

fn circle(c: Pt, r: f32) -> Vec<Pt> {
    let n = ((r.max(0.5).sqrt() * 6.0).ceil() as usize).clamp(8, 96);
    (0..n)
        .map(|i| {
            let t = i as f32 / n as f32 * std::f32::consts::TAU;
            Pt::new(c.x + r * t.cos(), c.y + r * t.sin())
        })
        .collect()
}

fn join(prev: Pt, cur: Pt, next: Pt, p: &StrokeParams, emit: &mut dyn FnMut(&[Pt])) {
    let hw = p.half_width;
    let (Some((d0, n0)), Some((d1, n1))) = (dir_normal(prev, cur), dir_normal(cur, next)) else {
        return;
    };
    let cross = d0.x * d1.y - d0.y * d1.x;
    let dot = d0.x * d1.x + d0.y * d1.y;
    if cross.abs() < 1e-6 && dot > 0.0 {
        return; // Colineales: no hace falta unión.
    }
    // Lado exterior del giro.
    let s = if cross > 0.0 { -1.0 } else { 1.0 };
    let a = Pt::new(cur.x + s * n0.x * hw, cur.y + s * n0.y * hw);
    let b = Pt::new(cur.x + s * n1.x * hw, cur.y + s * n1.y * hw);
    match p.join {
        Join::Round => emit(&circle(cur, hw)),
        Join::Bevel => emit(&[cur, a, b]),
        Join::Miter => {
            let ndot = n0.x * n1.x + n0.y * n1.y;
            let denom = 1.0 + ndot;
            // Relación longitud de inglete / grosor = 1/sin(θ/2) = sqrt(2/(1+cosφ)).
            let ratio = if denom > 1e-6 {
                (2.0 / denom).sqrt()
            } else {
                f32::INFINITY
            };
            if ratio <= p.miter_limit {
                let k = hw / denom;
                let tip = Pt::new(cur.x + s * (n0.x + n1.x) * k, cur.y + s * (n0.y + n1.y) * k);
                emit(&[cur, a, tip, b]);
            } else {
                emit(&[cur, a, b]);
            }
        }
    }
}

/// Remate en `end`, siendo `from` el punto anterior del trazo.
fn cap(from: Pt, end: Pt, p: &StrokeParams, emit: &mut dyn FnMut(&[Pt])) {
    let hw = p.half_width;
    let Some((d, nrm)) = dir_normal(from, end) else {
        return;
    };
    match p.cap {
        Cap::Butt => {}
        Cap::Round => emit(&circle(end, hw)),
        Cap::Square => {
            let o = Pt::new(nrm.x * hw, nrm.y * hw);
            let e = Pt::new(end.x + d.x * hw, end.y + d.y * hw);
            emit(&[
                Pt::new(end.x + o.x, end.y + o.y),
                Pt::new(e.x + o.x, e.y + o.y),
                Pt::new(e.x - o.x, e.y - o.y),
                Pt::new(end.x - o.x, end.y - o.y),
            ]);
        }
    }
}

/// Aplica un patrón de discontinuas (longitudes en píxeles).
pub fn dash(lines: &[Polyline], pattern: &[f32], phase: f32) -> Vec<Polyline> {
    let total: f32 = pattern.iter().sum();
    if pattern.is_empty() || total <= 1e-3 || pattern.iter().any(|v| *v < 0.0) {
        return lines.to_vec();
    }
    let mut out = Vec::new();
    for line in lines {
        let mut pts = line.pts.clone();
        if line.closed && pts.len() > 1 {
            pts.push(pts[0]);
        }
        // Estado inicial según la fase.
        let mut idx = 0usize;
        let mut on = true;
        let mut left = pattern[0];
        let mut ph = phase.rem_euclid(total);
        while ph > 0.0 {
            if ph >= left {
                ph -= left;
                idx = (idx + 1) % pattern.len();
                on = !on;
                left = pattern[idx];
            } else {
                left -= ph;
                ph = 0.0;
            }
        }
        let mut cur: Vec<Pt> = Vec::new();
        if on && !pts.is_empty() {
            cur.push(pts[0]);
        }
        let mut guard = 0usize;
        for w in pts.windows(2) {
            let (mut a, b) = (w[0], w[1]);
            let mut seg = ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt();
            while seg > 0.0 {
                guard += 1;
                if guard > 2_000_000 {
                    // Patrón absurdamente denso: dibujamos sin discontinuas.
                    return lines.to_vec();
                }
                if left >= seg {
                    left -= seg;
                    if on {
                        cur.push(b);
                    }
                    seg = 0.0;
                } else {
                    let t = left / seg;
                    let m = Pt::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
                    if on {
                        cur.push(m);
                        out.push(Polyline {
                            pts: std::mem::take(&mut cur),
                            closed: false,
                        });
                    } else {
                        cur.push(m);
                    }
                    seg -= left;
                    a = m;
                    idx = (idx + 1) % pattern.len();
                    on = !on;
                    left = pattern[idx];
                    if !on {
                        cur.clear();
                    }
                }
            }
        }
        if on && cur.len() > 1 {
            out.push(Polyline {
                pts: cur,
                closed: false,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discontinuas_basicas() {
        let l = Polyline {
            pts: vec![Pt::new(0.0, 0.0), Pt::new(10.0, 0.0)],
            closed: false,
        };
        let d = dash(&[l], &[2.0, 3.0], 0.0);
        // Tramos: 0-2, 5-7.
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].pts, vec![Pt::new(0.0, 0.0), Pt::new(2.0, 0.0)]);
        assert_eq!(d[1].pts, vec![Pt::new(5.0, 0.0), Pt::new(7.0, 0.0)]);
    }

    #[test]
    fn linea_horizontal_de_2px() {
        let mut r = Rasterizer::new(10, 10);
        let l = Polyline {
            pts: vec![Pt::new(1.0, 5.0), Pt::new(9.0, 5.0)],
            closed: false,
        };
        stroke(
            &[l],
            &StrokeParams {
                half_width: 1.0,
                cap: Cap::Butt,
                join: Join::Miter,
                miter_limit: 10.0,
            },
            &mut r,
        );
        let mut rows = [0u32; 10];
        r.render(false, |y, _, c| {
            rows[y as usize] += c.iter().map(|&v| v as u32).sum::<u32>()
        });
        assert_eq!(rows[4], 8 * 255);
        assert_eq!(rows[5], 8 * 255);
        assert_eq!(rows[3], 0);
        assert_eq!(rows[6], 0);
    }
}
