//! Convierte trazos (líneas con grosor) en polígonos que rellena el rasterizador.
//!
//! Cada segmento se convierte en un cuadrilátero y cada unión/remate en un
//! polígono pequeño. Todos se orientan igual y se rellenan con nonzero, así que
//! sus solapes se unen sin huecos.
//!
//! [`Stroker`] guarda sus búferes entre llamadas: trazar cientos de miles de
//! líneas no reserva memoria por línea.

use super::geom::{Polylines, Pt};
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

#[derive(Default)]
pub struct Stroker {
    pts: Vec<Pt>,
    poly: Vec<Pt>,
    circ: Vec<Pt>,
}

/// Añade un polígono con orientación positiva (para que nonzero una los solapes).
fn emit(poly: &mut Vec<Pt>, pts: &[Pt], r: &mut Rasterizer) {
    let mut area = 0.0f32;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        area += a.x * b.y - b.x * a.y;
    }
    if area < 0.0 {
        poly.clear();
        poly.extend(pts.iter().rev());
        r.add_polygon(poly);
    } else {
        r.add_polygon(pts);
    }
}

/// Círculos unidad precalculados, por número de lados (8..=96).
fn unit_circle(n: usize) -> &'static [Pt] {
    static TABLE: std::sync::OnceLock<Vec<Vec<Pt>>> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        (0..=96)
            .map(|n| {
                (0..n)
                    .map(|i| {
                        let a = i as f32 / n as f32 * std::f32::consts::TAU;
                        Pt::new(a.cos(), a.sin())
                    })
                    .collect()
            })
            .collect()
    });
    &t[n]
}

/// Círculo aproximado por un polígono, escrito en `out`.
fn circle(c: Pt, r: f32, out: &mut Vec<Pt>) {
    out.clear();
    let n = ((r.max(0.5).sqrt() * 6.0).ceil() as usize).clamp(8, 96);
    out.extend(
        unit_circle(n)
            .iter()
            .map(|u| Pt::new(c.x + r * u.x, c.y + r * u.y)),
    );
}

/// Por debajo de este semigrosor (px) las uniones y los remates redondos no se
/// distinguen a simple vista: se omiten (como en los motores profesionales).
const HAIRLINE: f32 = 0.75;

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

impl Stroker {
    pub fn new() -> Stroker {
        Stroker::default()
    }

    /// Añade al rasterizador los polígonos del trazo de `lines`.
    pub fn stroke(&mut self, lines: &Polylines, p: &StrokeParams, r: &mut Rasterizer) {
        let hw = p.half_width;
        for (line, closed) in lines.iter() {
            // Caso más común en planos CAD: un segmento recto de 2 puntos.
            if line.len() == 2 && !closed {
                let (a, b) = (line[0], line[1]);
                if (a.x - b.x).abs() > 1e-4 || (a.y - b.y).abs() > 1e-4 {
                    if let Some((_, nrm)) = dir_normal(a, b) {
                        let o = Pt::new(nrm.x * hw, nrm.y * hw);
                        // Orientación positiva garantizada (d × nrm = +1): no hace
                        // falta calcular el área ni invertir en `emit`.
                        r.add_polygon(&[
                            Pt::new(a.x - o.x, a.y - o.y),
                            Pt::new(b.x - o.x, b.y - o.y),
                            Pt::new(b.x + o.x, b.y + o.y),
                            Pt::new(a.x + o.x, a.y + o.y),
                        ]);
                        if hw > HAIRLINE || p.cap == Cap::Square {
                            let poly = &mut self.poly;
                            let circ = &mut self.circ;
                            cap(b, a, p, poly, circ, r);
                            cap(a, b, p, poly, circ, r);
                        }
                        continue;
                    }
                }
            }
            // Quitamos puntos repetidos.
            self.pts.clear();
            for &q in line {
                if self
                    .pts
                    .last()
                    .is_none_or(|l| (l.x - q.x).abs() > 1e-4 || (l.y - q.y).abs() > 1e-4)
                {
                    self.pts.push(q);
                }
            }
            if closed && self.pts.len() > 2 {
                let (f, l) = (self.pts[0], self.pts[self.pts.len() - 1]);
                if (f.x - l.x).abs() <= 1e-4 && (f.y - l.y).abs() <= 1e-4 {
                    self.pts.pop();
                }
            }
            let pts = &self.pts;
            let poly = &mut self.poly;
            let circ = &mut self.circ;
            if pts.len() == 1 {
                // Punto: solo visible con remate redondo o cuadrado.
                let c = pts[0];
                match p.cap {
                    Cap::Round => {
                        circle(c, hw, circ);
                        emit(poly, circ, r);
                    }
                    Cap::Square => emit(
                        poly,
                        &[
                            Pt::new(c.x - hw, c.y - hw),
                            Pt::new(c.x + hw, c.y - hw),
                            Pt::new(c.x + hw, c.y + hw),
                            Pt::new(c.x - hw, c.y + hw),
                        ],
                        r,
                    ),
                    Cap::Butt => {}
                }
                continue;
            }
            if pts.len() < 2 {
                continue;
            }
            let closed = closed && pts.len() > 2;
            let n = pts.len();
            let seg_count = if closed { n } else { n - 1 };

            for i in 0..seg_count {
                let a = pts[i];
                let b = pts[(i + 1) % n];
                let Some((_, nrm)) = dir_normal(a, b) else {
                    continue;
                };
                let o = Pt::new(nrm.x * hw, nrm.y * hw);
                r.add_polygon(&[
                    Pt::new(a.x - o.x, a.y - o.y),
                    Pt::new(b.x - o.x, b.y - o.y),
                    Pt::new(b.x + o.x, b.y + o.y),
                    Pt::new(a.x + o.x, a.y + o.y),
                ]);
            }

            // Línea fina: basta con los segmentos (y remates cuadrados si se piden).
            if hw <= HAIRLINE && p.cap != Cap::Square {
                continue;
            }

            // Uniones.
            let (j0, j1) = if closed { (0, n) } else { (1, n - 1) };
            for i in j0..j1 {
                let prev = pts[(i + n - 1) % n];
                let cur = pts[i];
                let next = pts[(i + 1) % n];
                join(prev, cur, next, p, poly, circ, r);
            }

            // Remates.
            if !closed {
                cap(pts[1], pts[0], p, poly, circ, r);
                cap(pts[n - 2], pts[n - 1], p, poly, circ, r);
            }
        }
    }
}

fn join(
    prev: Pt,
    cur: Pt,
    next: Pt,
    p: &StrokeParams,
    poly: &mut Vec<Pt>,
    circ: &mut Vec<Pt>,
    r: &mut Rasterizer,
) {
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
        Join::Round => {
            circle(cur, hw, circ);
            emit(poly, circ, r);
        }
        Join::Bevel => emit(poly, &[cur, a, b], r),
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
                emit(poly, &[cur, a, tip, b], r);
            } else {
                emit(poly, &[cur, a, b], r);
            }
        }
    }
}

/// Remate en `end`, siendo `from` el punto anterior del trazo.
fn cap(
    from: Pt,
    end: Pt,
    p: &StrokeParams,
    poly: &mut Vec<Pt>,
    circ: &mut Vec<Pt>,
    r: &mut Rasterizer,
) {
    let hw = p.half_width;
    let Some((d, nrm)) = dir_normal(from, end) else {
        return;
    };
    match p.cap {
        Cap::Butt => {}
        Cap::Round => {
            circle(end, hw, circ);
            emit(poly, circ, r);
        }
        Cap::Square => {
            let o = Pt::new(nrm.x * hw, nrm.y * hw);
            let e = Pt::new(end.x + d.x * hw, end.y + d.y * hw);
            emit(
                poly,
                &[
                    Pt::new(end.x + o.x, end.y + o.y),
                    Pt::new(e.x + o.x, e.y + o.y),
                    Pt::new(e.x - o.x, e.y - o.y),
                    Pt::new(end.x - o.x, end.y - o.y),
                ],
                r,
            );
        }
    }
}

/// Computes the average visible coverage (duty cycle in `0..=1`) of a dash pattern
/// whose cycle length is smaller than a pixel, accounting for PDF odd-length doubling
/// (ISO 32000 §8.4.3.6) and line caps extending into gaps.
pub fn dash_duty(pattern: &[f32], cap: Cap, half_width: f32) -> Option<f32> {
    if pattern.is_empty() || pattern.iter().any(|&v| !v.is_finite() || v < 0.0) {
        return None;
    }
    let total: f32 = pattern.iter().sum();
    if total <= 0.0 {
        return None;
    }
    let ext = match cap {
        Cap::Butt => 0.0,
        Cap::Square => 2.0 * half_width,
        Cap::Round => std::f32::consts::FRAC_PI_2 * half_width,
    };
    let (on, period) = if pattern.len() % 2 == 1 {
        let mut gap_ext = 0.0f32;
        for &v in pattern {
            gap_ext += v.min(ext);
        }
        (total + gap_ext, total * 2.0)
    } else {
        let mut on = 0.0f32;
        for pair in pattern.chunks_exact(2) {
            on += pair[0] + pair[1].min(ext);
        }
        (on, total)
    };
    Some((on / period).clamp(0.0, 1.0))
}

/// Aplica un patrón de discontinuas (longitudes en píxeles). Escribe en `out`.
/// Devuelve false si el patrón no es usable o es sub-píxel (el llamador puede usar [`dash_duty`]).
pub fn dash(lines: &Polylines, pattern: &[f32], phase: f32, out: &mut Polylines) -> bool {
    out.clear();
    let total: f32 = pattern.iter().sum();
    if pattern.is_empty() || total < 0.5 || pattern.iter().any(|v| !v.is_finite() || *v < 0.0) {
        return false;
    }
    let mut work = 0usize;
    for (line, closed) in lines.iter() {
        if line.is_empty() {
            continue;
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
        let mut begin = out.pts.len();
        if on {
            out.pts.push(line[0]);
        }
        let n = line.len();
        let segs = if closed && n > 1 { n } else { n - 1 };
        for i in 0..segs {
            let (mut a, b) = (line[i], line[(i + 1) % n]);
            let mut seg = ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt();
            while seg > 0.0 {
                work += 1;
                if work > 2_000_000 {
                    // Patrón absurdamente denso: se dibuja sin discontinuas.
                    out.clear();
                    return false;
                }
                if left >= seg {
                    left -= seg;
                    if on {
                        out.pts.push(b);
                    }
                    seg = 0.0;
                } else {
                    let t = left / seg;
                    let m = Pt::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
                    out.pts.push(m);
                    if on {
                        // Termina un tramo visible.
                        let len = out.pts.len() - begin;
                        out.lines.push((begin as u32, len as u32, false));
                        begin = out.pts.len();
                    } else {
                        // Empieza un tramo visible en `m` (ya añadido).
                        begin = out.pts.len() - 1;
                    }
                    seg -= left;
                    a = m;
                    idx = (idx + 1) % pattern.len();
                    on = !on;
                    left = pattern[idx];
                }
            }
        }
        let len = out.pts.len() - begin;
        if on && len > 1 {
            out.lines.push((begin as u32, len as u32, false));
        } else {
            out.pts.truncate(begin);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(pts: &[Pt]) -> Polylines {
        let mut l = Polylines::default();
        l.push(pts, false);
        l
    }

    fn collect(d: &Polylines) -> Vec<Vec<Pt>> {
        d.iter().map(|(p, _)| p.to_vec()).collect()
    }

    #[test]
    fn discontinuas_basicas() {
        let l = line(&[Pt::new(0.0, 0.0), Pt::new(10.0, 0.0)]);
        let mut d = Polylines::default();
        assert!(dash(&l, &[2.0, 3.0], 0.0, &mut d));
        // Tramos: 0-2, 5-7.
        assert_eq!(
            collect(&d),
            vec![
                vec![Pt::new(0.0, 0.0), Pt::new(2.0, 0.0)],
                vec![Pt::new(5.0, 0.0), Pt::new(7.0, 0.0)],
            ]
        );
    }

    #[test]
    fn discontinuas_en_esquina() {
        // Un tramo visible que dobla una esquina conserva el vértice.
        let l = line(&[Pt::new(0.0, 0.0), Pt::new(2.0, 0.0), Pt::new(2.0, 10.0)]);
        let mut d = Polylines::default();
        assert!(dash(&l, &[4.0, 100.0], 0.0, &mut d));
        assert_eq!(
            collect(&d),
            vec![vec![
                Pt::new(0.0, 0.0),
                Pt::new(2.0, 0.0),
                Pt::new(2.0, 2.0)
            ]]
        );
    }

    #[test]
    fn linea_horizontal_de_2px() {
        let mut r = Rasterizer::new(10, 10);
        let l = line(&[Pt::new(1.0, 5.0), Pt::new(9.0, 5.0)]);
        Stroker::new().stroke(
            &l,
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
