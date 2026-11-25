//! Degradados (shadings) y patrones de mosaico.
//!
//! Degradados: tipo 1 (por función), 2 (axial), 3 (radial), 4 y 5 (mallas de
//! triángulos) y 6 y 7 (parches de Coons y de producto tensorial). Los
//! colores se precalculan al interpretar la página (tablas de 1024 colores o
//! rejillas), así pintar cada píxel cuesta unas pocas operaciones aunque el
//! PDF use funciones lentas (PostScript, muestreadas...).
//!
//! Patrones de mosaico: la celda se interpreta una vez como una display list
//! propia; al pintar se rasteriza una sola celda a la resolución de pantalla
//! (con su transparencia) y se repite muestreándola.

use crate::sync::LockExt;
use std::sync::{Arc, Mutex};

use super::color::{ColorSpace, Function};
use super::display::DisplayList;
use super::geom::{BBox, Matrix, Pt};
use super::paint::paint;
use super::pixmap::{Mask, Pixmap};
use crate::document::Document;
use crate::object::{Dict, Object};

const LUT: usize = 1024;

/// Vértice de una malla: posición y color (RGB 0..255, o `[s, 0, 0]` con
/// s en 0..1 si los colores salen de una función a través de la tabla).
#[derive(Clone, Copy, Debug)]
pub struct Vertex {
    pub p: Pt,
    pub c: [f32; 3],
}

/// Parche de producto tensorial: `p[i * 4 + j]` es el punto de control con
/// u = i/3, v = j/3. Colores de las esquinas (0,0), (0,1), (1,1), (1,0).
#[derive(Clone, Debug)]
pub struct Patch {
    pub p: [Pt; 16],
    pub c: [[f32; 3]; 4],
}

pub enum Kind {
    Function {
        /// Espacio del degradado → dominio de la función.
        inv: Matrix,
        domain: [f32; 4],
        grid: Vec<[u8; 3]>,
        gw: usize,
        gh: usize,
    },
    Axial {
        p0: (f64, f64),
        p1: (f64, f64),
        extend: (bool, bool),
        lut: Vec<[u8; 3]>,
    },
    Radial {
        c0: (f64, f64),
        r0: f64,
        c1: (f64, f64),
        r1: f64,
        extend: (bool, bool),
        lut: Vec<[u8; 3]>,
    },
    Mesh {
        tris: Vec<[Vertex; 3]>,
        lut: Option<Vec<[u8; 3]>>,
    },
    Patches {
        patches: Vec<Patch>,
        lut: Option<Vec<[u8; 3]>>,
    },
}

pub struct Shading {
    pub kind: Kind,
    /// Zona que ocupa, en el espacio del degradado (None = infinita).
    pub bounds: Option<BBox>,
    /// Color medio: para trazos con patrón y como respaldo.
    pub average: [u8; 3],
}

fn eval(funcs: &[Function], input: &[f32]) -> Vec<f32> {
    if funcs.len() == 1 {
        return funcs[0].eval(input);
    }
    funcs.iter().flat_map(|f| f.eval(input)).collect()
}

fn nums(o: Option<&Object>) -> Option<Vec<f64>> {
    Some(o?.as_array()?.iter().filter_map(|v| v.as_f64()).collect())
}

fn make_lut(cs: &ColorSpace, funcs: &[Function], t0: f32, t1: f32) -> Vec<[u8; 3]> {
    (0..LUT)
        .map(|i| {
            let t = t0 + (t1 - t0) * i as f32 / (LUT - 1) as f32;
            if funcs.is_empty() {
                cs.to_rgb8(&[t])
            } else {
                cs.to_rgb8(&eval(funcs, &[t]))
            }
        })
        .collect()
}

fn average(colors: impl Iterator<Item = [f32; 3]>) -> [u8; 3] {
    let (mut s, mut n) = ([0f64; 3], 0f64);
    for c in colors {
        for k in 0..3 {
            s[k] += c[k] as f64;
        }
        n += 1.0;
    }
    if n == 0.0 {
        return [128; 3];
    }
    [
        (s[0] / n).round().clamp(0.0, 255.0) as u8,
        (s[1] / n).round().clamp(0.0, 255.0) as u8,
        (s[2] / n).round().clamp(0.0, 255.0) as u8,
    ]
}

fn lut_avg(lut: &[[u8; 3]]) -> [u8; 3] {
    average(lut.iter().map(|c| [c[0] as f32, c[1] as f32, c[2] as f32]))
}

impl Shading {
    /// Lee un degradado (diccionario o stream). `res` sirve para los espacios
    /// de color con nombre.
    pub fn parse(doc: &Document, o: &Object, res: Option<&Dict>) -> Option<Shading> {
        let r = doc.resolve(o).ok()?;
        let (d, stream) = match &*r {
            Object::Dict(d) => (d.clone(), None),
            Object::Stream(s) => (s.dict.clone(), Some(s.clone())),
            _ => return None,
        };
        let get = |k: &[u8]| d.get(k).map(|v| doc.resolve_deep(v, 0));
        let cs = ColorSpace::parse(doc, d.get(b"ColorSpace")?, res)?;
        let funcs: Vec<Function> = match get(b"Function") {
            Some(Object::Array(a)) => a.iter().filter_map(|f| Function::parse(doc, f)).collect(),
            Some(_) => d
                .get(b"Function")
                .and_then(|f| Function::parse(doc, f))
                .into_iter()
                .collect(),
            None => Vec::new(),
        };
        let bbox = nums(get(b"BBox").as_ref()).filter(|v| v.len() >= 4).map(|v| BBox {
            x0: v[0].min(v[2]) as f32,
            y0: v[1].min(v[3]) as f32,
            x1: v[0].max(v[2]) as f32,
            y1: v[1].max(v[3]) as f32,
        });
        let extend = match get(b"Extend") {
            Some(Object::Array(a)) => (
                a.first().and_then(|v| v.as_bool()).unwrap_or(false),
                a.get(1).and_then(|v| v.as_bool()).unwrap_or(false),
            ),
            _ => (false, false),
        };
        let kind = d.get_int(b"ShadingType")?;
        match kind {
            1 => {
                let dom = nums(get(b"Domain").as_ref()).unwrap_or(vec![0.0, 1.0, 0.0, 1.0]);
                if dom.len() < 4 || funcs.is_empty() {
                    return None;
                }
                let m = nums(get(b"Matrix").as_ref())
                    .and_then(|v| Matrix::from_slice(&v))
                    .unwrap_or(Matrix::IDENTITY);
                let domain = [dom[0] as f32, dom[1] as f32, dom[2] as f32, dom[3] as f32];
                let (gw, gh) = (64usize, 64usize);
                let mut grid = Vec::with_capacity(gw * gh);
                for j in 0..gh {
                    for i in 0..gw {
                        let x = domain[0] + (domain[1] - domain[0]) * i as f32 / (gw - 1) as f32;
                        let y = domain[2] + (domain[3] - domain[2]) * j as f32 / (gh - 1) as f32;
                        grid.push(cs.to_rgb8(&eval(&funcs, &[x, y])));
                    }
                }
                let dbox = BBox {
                    x0: domain[0].min(domain[1]),
                    y0: domain[2].min(domain[3]),
                    x1: domain[0].max(domain[1]),
                    y1: domain[2].max(domain[3]),
                }
                .transform(&m);
                let average = lut_avg(&grid);
                Some(Shading {
                    kind: Kind::Function {
                        inv: m.invert()?,
                        domain,
                        grid,
                        gw,
                        gh,
                    },
                    bounds: Some(bbox.map_or(dbox, |b| intersect(&b, &dbox))),
                    average,
                })
            }
            2 | 3 => {
                let c = nums(get(b"Coords").as_ref())?;
                let dom = nums(get(b"Domain").as_ref()).unwrap_or(vec![0.0, 1.0]);
                let (t0, t1) = (
                    *dom.first().unwrap_or(&0.0) as f32,
                    *dom.get(1).unwrap_or(&1.0) as f32,
                );
                let lut = make_lut(&cs, &funcs, t0, t1);
                let average = lut_avg(&lut);
                if kind == 2 {
                    if c.len() < 4 {
                        return None;
                    }
                    Some(Shading {
                        kind: Kind::Axial {
                            p0: (c[0], c[1]),
                            p1: (c[2], c[3]),
                            extend,
                            lut,
                        },
                        bounds: bbox,
                        average,
                    })
                } else {
                    if c.len() < 6 {
                        return None;
                    }
                    // Sin extensión, el degradado no sale de los dos círculos.
                    let bounds = if !extend.0 && !extend.1 {
                        let mut b = BBox::EMPTY;
                        for (x, y, r) in [(c[0], c[1], c[2]), (c[3], c[4], c[5])] {
                            b.add(Pt::new((x - r) as f32, (y - r) as f32));
                            b.add(Pt::new((x + r) as f32, (y + r) as f32));
                        }
                        Some(bbox.map_or(b, |bb| intersect(&bb, &b)))
                    } else {
                        bbox
                    };
                    Some(Shading {
                        kind: Kind::Radial {
                            c0: (c[0], c[1]),
                            r0: c[2],
                            c1: (c[3], c[4]),
                            r1: c[5],
                            extend,
                            lut,
                        },
                        bounds,
                        average,
                    })
                }
            }
            4..=7 => {
                let s = stream?;
                let data = doc.decode_stream(&s).ok()?;
                let decode = nums(get(b"Decode").as_ref())?;
                let ncomp = if funcs.is_empty() { cs.ncomps() } else { 1 };
                if decode.len() < 4 + 2 * ncomp {
                    return None;
                }
                let mut rd = MeshReader {
                    data: &data,
                    pos: 0,
                    bpcoord: d.get_int(b"BitsPerCoordinate").unwrap_or(8).clamp(1, 32) as u32,
                    bpcomp: d.get_int(b"BitsPerComponent").unwrap_or(8).clamp(1, 16) as u32,
                    bpflag: d.get_int(b"BitsPerFlag").unwrap_or(8).clamp(1, 8) as u32,
                    decode: &decode,
                    ncomp,
                };
                // Color de un vértice: RGB, o posición normalizada en la tabla.
                let (lut, t0, t1) = if funcs.is_empty() {
                    (None, 0.0, 1.0)
                } else {
                    let (t0, t1) = (decode[4] as f32, decode[5] as f32);
                    (Some(make_lut(&cs, &funcs, t0, t1)), t0, t1)
                };
                let color = |comps: &[f32]| -> [f32; 3] {
                    if lut.is_some() {
                        let s = if t1 != t0 {
                            (comps[0] - t0) / (t1 - t0)
                        } else {
                            0.0
                        };
                        [s.clamp(0.0, 1.0), 0.0, 0.0]
                    } else {
                        let [r, g, b] = cs.to_rgb(comps);
                        [r * 255.0, g * 255.0, b * 255.0]
                    }
                };
                let mut bounds = BBox::EMPTY;
                let shading_kind = if kind <= 5 {
                    let tris = if kind == 4 {
                        rd.free_triangles(&color)
                    } else {
                        let per_row = d.get_int(b"VerticesPerRow").unwrap_or(2).max(2) as usize;
                        rd.lattice(per_row, &color)
                    };
                    for t in &tris {
                        for v in t {
                            bounds.add(v.p);
                        }
                    }
                    Kind::Mesh {
                        tris,
                        lut: lut.clone(),
                    }
                } else {
                    let patches = rd.patches(kind == 7, &color);
                    for p in &patches {
                        for q in &p.p {
                            bounds.add(*q);
                        }
                    }
                    Kind::Patches {
                        patches,
                        lut: lut.clone(),
                    }
                };
                let average = match (&shading_kind, &lut) {
                    (_, Some(l)) => lut_avg(l),
                    (Kind::Mesh { tris, .. }, None) => {
                        average(tris.iter().flat_map(|t| t.iter().map(|v| v.c)))
                    }
                    (Kind::Patches { patches, .. }, None) => {
                        average(patches.iter().flat_map(|p| p.c.iter().copied()))
                    }
                    _ => [128; 3],
                };
                if bounds.is_empty() {
                    return None;
                }
                Some(Shading {
                    kind: shading_kind,
                    bounds: Some(bbox.map_or(bounds, |b| intersect(&b, &bounds))),
                    average,
                })
            }
            _ => None,
        }
    }
}

fn intersect(a: &BBox, b: &BBox) -> BBox {
    BBox {
        x0: a.x0.max(b.x0),
        y0: a.y0.max(b.y0),
        x1: a.x1.min(b.x1),
        y1: a.y1.min(b.y1),
    }
}

// ----------------------------------------------------------------------
// Lectura de mallas
// ----------------------------------------------------------------------

struct MeshReader<'a> {
    data: &'a [u8],
    pos: usize, // bits
    bpcoord: u32,
    bpcomp: u32,
    bpflag: u32,
    decode: &'a [f64],
    ncomp: usize,
}

impl MeshReader<'_> {
    fn has_data(&self) -> bool {
        self.pos + 8 <= self.data.len() * 8 || (self.pos < self.data.len() * 8 && self.bpflag < 8)
    }

    fn bits(&mut self, n: u32) -> Option<u64> {
        if self.pos + n as usize > self.data.len() * 8 {
            return None;
        }
        let mut v = 0u64;
        let mut left = n;
        while left > 0 {
            let byte = self.data[self.pos / 8];
            let off = (self.pos % 8) as u32;
            let take = (8 - off).min(left);
            let chunk = (byte >> (8 - off - take)) & ((1u16 << take) - 1) as u8;
            v = (v << take) | chunk as u64;
            left -= take;
            self.pos += take as usize;
        }
        Some(v)
    }

    fn align(&mut self) {
        self.pos = (self.pos + 7) & !7;
    }

    fn scaled(&mut self, bits: u32, lo: f64, hi: f64) -> Option<f32> {
        let v = self.bits(bits)? as f64;
        let max = ((1u64 << bits) - 1) as f64;
        Some((lo + v * (hi - lo) / max) as f32)
    }

    fn flag(&mut self) -> Option<u32> {
        self.bits(self.bpflag).map(|v| v as u32)
    }

    fn point(&mut self) -> Option<Pt> {
        let d = self.decode;
        let x = self.scaled(self.bpcoord, d[0], d[1])?;
        let y = self.scaled(self.bpcoord, d[2], d[3])?;
        Some(Pt::new(x, y))
    }

    fn comps(&mut self) -> Option<[f32; 8]> {
        let mut c = [0f32; 8];
        for i in 0..self.ncomp.min(8) {
            let (lo, hi) = (self.decode[4 + 2 * i], self.decode[5 + 2 * i]);
            c[i] = self.scaled(self.bpcomp, lo, hi)?;
        }
        Some(c)
    }

    fn vertex(&mut self, color: &dyn Fn(&[f32]) -> [f32; 3]) -> Option<Vertex> {
        let p = self.point()?;
        let c = self.comps()?;
        Some(Vertex {
            p,
            c: color(&c[..self.ncomp]),
        })
    }

    /// Tipo 4: triángulos libres con banderas para compartir lados.
    fn free_triangles(&mut self, color: &dyn Fn(&[f32]) -> [f32; 3]) -> Vec<[Vertex; 3]> {
        let mut tris: Vec<[Vertex; 3]> = Vec::new();
        let mut pending: Vec<Vertex> = Vec::new();
        while self.has_data() && tris.len() < 4_000_000 {
            let Some(f) = self.flag() else { break };
            let Some(v) = self.vertex(color) else { break };
            self.align();
            if pending.is_empty() {
                match (f, tris.last()) {
                    (1, Some(t)) => {
                        tris.push([t[1], t[2], v]);
                        continue;
                    }
                    (2, Some(t)) => {
                        tris.push([t[0], t[2], v]);
                        continue;
                    }
                    _ => {}
                }
            }
            pending.push(v);
            if pending.len() == 3 {
                tris.push([pending[0], pending[1], pending[2]]);
                pending.clear();
            }
        }
        tris
    }

    /// Tipo 5: rejilla de vértices.
    fn lattice(&mut self, per_row: usize, color: &dyn Fn(&[f32]) -> [f32; 3]) -> Vec<[Vertex; 3]> {
        let mut vs = Vec::new();
        while self.has_data() && vs.len() < 4_000_000 {
            match self.vertex(color) {
                Some(v) => vs.push(v),
                None => break,
            }
        }
        let rows = vs.len() / per_row;
        let mut tris = Vec::new();
        for r in 0..rows.saturating_sub(1) {
            for c in 0..per_row - 1 {
                let a = vs[r * per_row + c];
                let b = vs[r * per_row + c + 1];
                let cc = vs[(r + 1) * per_row + c];
                let dd = vs[(r + 1) * per_row + c + 1];
                tris.push([a, b, cc]);
                tris.push([b, dd, cc]);
            }
        }
        tris
    }

    /// Tipos 6 y 7: parches (los de Coons se pasan a producto tensorial).
    fn patches(&mut self, tensor: bool, color: &dyn Fn(&[f32]) -> [f32; 3]) -> Vec<Patch> {
        let mut out: Vec<Patch> = Vec::new();
        // Puntos del parche anterior en orden de lectura (12 de borde) y colores.
        let mut prev_q: Option<[Pt; 12]> = None;
        let mut prev_c = [[0f32; 3]; 4];
        while self.has_data() && out.len() < 1_000_000 {
            let Some(f) = self.flag() else { break };
            let mut q = [Pt::default(); 16];
            let mut c = [[0f32; 3]; 4];
            let shared = if f == 0 { None } else { prev_q };
            let (start, cstart) = if let Some(pq) = shared {
                let (edge, cols) = match f {
                    1 => ([pq[3], pq[4], pq[5], pq[6]], [prev_c[1], prev_c[2]]),
                    2 => ([pq[6], pq[7], pq[8], pq[9]], [prev_c[2], prev_c[3]]),
                    _ => ([pq[9], pq[10], pq[11], pq[0]], [prev_c[3], prev_c[0]]),
                };
                q[..4].copy_from_slice(&edge);
                c[0] = cols[0];
                c[1] = cols[1];
                (4, 2)
            } else {
                (0, 0)
            };
            let npts = if tensor { 16 } else { 12 };
            let mut ok = true;
            for qi in q.iter_mut().take(npts).skip(start) {
                match self.point() {
                    Some(p) => *qi = p,
                    None => ok = false,
                }
            }
            for ci in c.iter_mut().skip(cstart) {
                match self.comps() {
                    Some(v) => *ci = color(&v[..self.ncomp]),
                    None => ok = false,
                }
            }
            if !ok {
                break;
            }
            // Orden de lectura → p[u][v].
            const MAP: [usize; 16] = [0, 1, 2, 3, 7, 11, 15, 14, 13, 12, 8, 4, 5, 6, 10, 9];
            let mut p = [Pt::default(); 16];
            for (k, &idx) in MAP.iter().enumerate().take(npts) {
                p[idx] = q[k];
            }
            if !tensor {
                coons_interior(&mut p);
            }
            let mut pq = [Pt::default(); 12];
            pq.copy_from_slice(&q[..12]);
            prev_q = Some(pq);
            prev_c = c;
            out.push(Patch { p, c });
        }
        out
    }
}

/// Puntos interiores de un parche de Coons como producto tensorial (8.7.4.5.8).
fn coons_interior(p: &mut [Pt; 16]) {
    let g = |i: usize, j: usize| p[i * 4 + j];
    let comb = |terms: &[(f32, Pt)]| {
        let (mut x, mut y) = (0f32, 0f32);
        for (k, q) in terms {
            x += k * q.x;
            y += k * q.y;
        }
        Pt::new(x / 9.0, y / 9.0)
    };
    let p11 = comb(&[
        (-4.0, g(0, 0)), (6.0, g(0, 1)), (6.0, g(1, 0)), (-2.0, g(0, 3)), (-2.0, g(3, 0)),
        (3.0, g(3, 1)), (3.0, g(1, 3)), (-1.0, g(3, 3)),
    ]);
    let p12 = comb(&[
        (-4.0, g(0, 3)), (6.0, g(0, 2)), (6.0, g(1, 3)), (-2.0, g(0, 0)), (-2.0, g(3, 3)),
        (3.0, g(3, 2)), (3.0, g(1, 0)), (-1.0, g(3, 0)),
    ]);
    let p21 = comb(&[
        (-4.0, g(3, 0)), (6.0, g(3, 1)), (6.0, g(2, 0)), (-2.0, g(3, 3)), (-2.0, g(0, 0)),
        (3.0, g(0, 1)), (3.0, g(2, 3)), (-1.0, g(0, 3)),
    ]);
    let p22 = comb(&[
        (-4.0, g(3, 3)), (6.0, g(3, 2)), (6.0, g(2, 3)), (-2.0, g(3, 0)), (-2.0, g(0, 3)),
        (3.0, g(0, 2)), (3.0, g(2, 0)), (-1.0, g(0, 0)),
    ]);
    p[5] = p11;
    p[6] = p12;
    p[9] = p21;
    p[10] = p22;
}

// ----------------------------------------------------------------------
// Pintado
// ----------------------------------------------------------------------

/// Zona de pantalla donde se puede pintar: rectángulo y máscara de recorte.
pub struct Area<'a> {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
    pub mask: Option<&'a Mask>,
}

#[inline]
fn put(pix: &mut Pixmap, area: &Area, x: u32, y: u32, c: [u8; 3], a: u32) {
    let mut k = a * 255;
    if let Some(m) = area.mask {
        k = k * m.data[(y * pix.width + x) as usize] as u32 / 255;
    }
    if k > 0 {
        pix.blend_pixel(x, y, c, k);
    }
}

#[inline]
fn lut_at(lut: &[[u8; 3]], s: f64) -> [u8; 3] {
    lut[((s.clamp(0.0, 1.0) * (LUT - 1) as f64) + 0.5) as usize]
}

/// Pinta un degradado. `m` lleva del espacio del degradado a píxeles.
pub fn draw(pix: &mut Pixmap, sh: &Shading, m: &Matrix, alpha: f32, area: &Area) {
    let a = (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    if a == 0 || area.x0 >= area.x1 || area.y0 >= area.y1 {
        return;
    }
    // Recorta la zona a los límites del degradado.
    let mut ar = Area {
        x0: area.x0,
        y0: area.y0,
        x1: area.x1,
        y1: area.y1,
        mask: area.mask,
    };
    if let Some(b) = &sh.bounds {
        let d = b.transform(m);
        ar.x0 = ar.x0.max(d.x0.floor().max(0.0) as u32);
        ar.y0 = ar.y0.max(d.y0.floor().max(0.0) as u32);
        ar.x1 = ar.x1.min(d.x1.ceil().max(0.0) as u32);
        ar.y1 = ar.y1.min(d.y1.ceil().max(0.0) as u32);
        if ar.x0 >= ar.x1 || ar.y0 >= ar.y1 {
            return;
        }
    }
    let Some(inv) = m.invert() else { return };
    match &sh.kind {
        Kind::Axial {
            p0,
            p1,
            extend,
            lut,
        } => {
            let (dx, dy) = (p1.0 - p0.0, p1.1 - p0.1);
            let l2 = dx * dx + dy * dy;
            if l2 == 0.0 {
                return;
            }
            // s es lineal en x, y de pantalla: s = A·x + B·y + C.
            let ka = (inv.a * dx + inv.b * dy) / l2;
            let kb = (inv.c * dx + inv.d * dy) / l2;
            let kc = ((inv.e - p0.0) * dx + (inv.f - p0.1) * dy) / l2;
            for y in ar.y0..ar.y1 {
                let row = kb * (y as f64 + 0.5) + kc;
                for x in ar.x0..ar.x1 {
                    let s = ka * (x as f64 + 0.5) + row;
                    if (s < 0.0 && !extend.0) || (s > 1.0 && !extend.1) {
                        continue;
                    }
                    put(pix, &ar, x, y, lut_at(lut, s), a);
                }
            }
        }
        Kind::Radial {
            c0,
            r0,
            c1,
            r1,
            extend,
            lut,
        } => {
            let (cdx, cdy, dr) = (c1.0 - c0.0, c1.1 - c0.1, r1 - r0);
            let qa = cdx * cdx + cdy * cdy - dr * dr;
            for y in ar.y0..ar.y1 {
                for x in ar.x0..ar.x1 {
                    let (px, py) = inv.apply(x as f64 + 0.5, y as f64 + 0.5);
                    let (pdx, pdy) = (px - c0.0, py - c0.1);
                    let b = pdx * cdx + pdy * cdy + r0 * dr;
                    let c = pdx * pdx + pdy * pdy - r0 * r0;
                    // Raíces de |p - c(s)| = r(s); vale la mayor que cumpla.
                    let roots: [f64; 2] = if qa.abs() < 1e-12 {
                        if b.abs() < 1e-12 {
                            continue;
                        }
                        let s = c / (2.0 * b);
                        [s, s]
                    } else {
                        let disc = b * b - qa * c;
                        if disc < 0.0 {
                            continue;
                        }
                        let sq = disc.sqrt();
                        let (s1, s2) = ((b + sq) / qa, (b - sq) / qa);
                        [s1.max(s2), s1.min(s2)]
                    };
                    let mut found = None;
                    for s in roots {
                        if r0 + s * dr < 0.0 {
                            continue;
                        }
                        if (0.0..=1.0).contains(&s)
                            || (s < 0.0 && extend.0)
                            || (s > 1.0 && extend.1)
                        {
                            found = Some(s);
                            break;
                        }
                    }
                    if let Some(s) = found {
                        put(pix, &ar, x, y, lut_at(lut, s), a);
                    }
                }
            }
        }
        Kind::Function {
            inv: finv,
            domain,
            grid,
            gw,
            gh,
        } => {
            let full = inv.then(finv);
            let (dx0, dx1, dy0, dy1) = (domain[0], domain[1], domain[2], domain[3]);
            for y in ar.y0..ar.y1 {
                for x in ar.x0..ar.x1 {
                    let (u, v) = full.apply(x as f64 + 0.5, y as f64 + 0.5);
                    let (u, v) = (u as f32, v as f32);
                    if u < dx0.min(dx1) || u > dx0.max(dx1) || v < dy0.min(dy1) || v > dy0.max(dy1)
                    {
                        continue;
                    }
                    let fx = (u - dx0) / (dx1 - dx0) * (*gw - 1) as f32;
                    let fy = (v - dy0) / (dy1 - dy0) * (*gh - 1) as f32;
                    let (ix, iy) = (fx.floor() as usize, fy.floor() as usize);
                    let (tx, ty) = (fx - ix as f32, fy - iy as f32);
                    let at = |i: usize, j: usize| grid[j.min(gh - 1) * gw + i.min(gw - 1)];
                    let mut c = [0u8; 3];
                    for (k, ck) in c.iter_mut().enumerate() {
                        let v = at(ix, iy)[k] as f32 * (1.0 - tx) * (1.0 - ty)
                            + at(ix + 1, iy)[k] as f32 * tx * (1.0 - ty)
                            + at(ix, iy + 1)[k] as f32 * (1.0 - tx) * ty
                            + at(ix + 1, iy + 1)[k] as f32 * tx * ty;
                        *ck = (v + 0.5) as u8;
                    }
                    put(pix, &ar, x, y, c, a);
                }
            }
        }
        Kind::Mesh { tris, lut } => {
            for t in tris {
                let v = t.map(|v| Vertex {
                    p: m.apply_f32(v.p),
                    c: v.c,
                });
                triangle(pix, &ar, &v, lut.as_deref(), a);
            }
        }
        Kind::Patches { patches, lut } => {
            for p in patches {
                patch(pix, &ar, p, m, lut.as_deref(), a);
            }
        }
    }
}

/// Triángulo con colores interpolados (Gouraud). Sin antialiasing en los
/// lados: así dos triángulos vecinos no dejan costuras.
fn triangle(pix: &mut Pixmap, ar: &Area, v: &[Vertex; 3], lut: Option<&[[u8; 3]]>, a: u32) {
    let [p0, p1, p2] = [v[0].p, v[1].p, v[2].p];
    let area = (p1.x - p0.x) * (p2.y - p0.y) - (p2.x - p0.x) * (p1.y - p0.y);
    if area.abs() < 1e-6 {
        return;
    }
    let minx = p0.x.min(p1.x).min(p2.x).floor().max(ar.x0 as f32) as u32;
    let maxx = (p0.x.max(p1.x).max(p2.x).ceil().max(0.0) as u32).min(ar.x1);
    let miny = p0.y.min(p1.y).min(p2.y).floor().max(ar.y0 as f32) as u32;
    let maxy = (p0.y.max(p1.y).max(p2.y).ceil().max(0.0) as u32).min(ar.y1);
    if minx >= maxx || miny >= maxy {
        return;
    }
    let inv_area = 1.0 / area;
    const EPS: f32 = -1e-4;
    for y in miny..maxy {
        let py = y as f32 + 0.5;
        for x in minx..maxx {
            let px = x as f32 + 0.5;
            let w0 = ((p2.x - p1.x) * (py - p1.y) - (p2.y - p1.y) * (px - p1.x)) * inv_area;
            let w1 = ((p0.x - p2.x) * (py - p2.y) - (p0.y - p2.y) * (px - p2.x)) * inv_area;
            let w2 = 1.0 - w0 - w1;
            if w0 < EPS || w1 < EPS || w2 < EPS {
                continue;
            }
            let c = match lut {
                Some(l) => {
                    let s = w0 * v[0].c[0] + w1 * v[1].c[0] + w2 * v[2].c[0];
                    lut_at(l, s as f64)
                }
                None => {
                    let mut c = [0u8; 3];
                    for (k, ck) in c.iter_mut().enumerate() {
                        let val = w0 * v[0].c[k] + w1 * v[1].c[k] + w2 * v[2].c[k];
                        *ck = (val + 0.5).clamp(0.0, 255.0) as u8;
                    }
                    c
                }
            };
            put(pix, ar, x, y, c, a);
        }
    }
}

#[inline]
fn bernstein(t: f32) -> [f32; 4] {
    let s = 1.0 - t;
    [s * s * s, 3.0 * t * s * s, 3.0 * t * t * s, t * t * t]
}

/// Parche: se divide en una rejilla de triángulos según su tamaño en pantalla.
fn patch(pix: &mut Pixmap, ar: &Area, p: &Patch, m: &Matrix, lut: Option<&[[u8; 3]]>, a: u32) {
    let pts: Vec<Pt> = p.p.iter().map(|q| m.apply_f32(*q)).collect();
    let mut b = BBox::EMPTY;
    for q in &pts {
        b.add(*q);
    }
    if b.x1 < ar.x0 as f32 || b.y1 < ar.y0 as f32 || b.x0 > ar.x1 as f32 || b.y0 > ar.y1 as f32 {
        return;
    }
    let size = (b.x1 - b.x0).max(b.y1 - b.y0);
    let n = ((size / 6.0).ceil() as usize).clamp(2, 48);
    let mut grid: Vec<Vertex> = Vec::with_capacity((n + 1) * (n + 1));
    for jv in 0..=n {
        let v = jv as f32 / n as f32;
        let bv = bernstein(v);
        for iu in 0..=n {
            let u = iu as f32 / n as f32;
            let bu = bernstein(u);
            let (mut x, mut y) = (0f32, 0f32);
            for i in 0..4 {
                for j in 0..4 {
                    let w = bu[i] * bv[j];
                    x += w * pts[i * 4 + j].x;
                    y += w * pts[i * 4 + j].y;
                }
            }
            let mut c = [0f32; 3];
            for (k, ck) in c.iter_mut().enumerate() {
                *ck = (1.0 - u) * (1.0 - v) * p.c[0][k]
                    + (1.0 - u) * v * p.c[1][k]
                    + u * v * p.c[2][k]
                    + u * (1.0 - v) * p.c[3][k];
            }
            grid.push(Vertex {
                p: Pt::new(x, y),
                c,
            });
        }
    }
    let w = n + 1;
    for jv in 0..n {
        for iu in 0..n {
            let q00 = grid[jv * w + iu];
            let q10 = grid[jv * w + iu + 1];
            let q01 = grid[(jv + 1) * w + iu];
            let q11 = grid[(jv + 1) * w + iu + 1];
            triangle(pix, ar, &[q00, q10, q01], lut, a);
            triangle(pix, ar, &[q10, q11, q01], lut, a);
        }
    }
}

// ----------------------------------------------------------------------
// Patrones de mosaico
// ----------------------------------------------------------------------

pub struct Tiling {
    /// Contenido de la celda en el espacio del patrón (ya recortado a /BBox).
    pub list: DisplayList,
    pub bbox: BBox,
    pub xstep: f64,
    pub ystep: f64,
    /// PaintType 1: la celda trae sus colores; 2: se pinta con el color actual.
    pub colored: bool,
    cache: Mutex<Option<(u32, u32, Arc<Cell>)>>,
}

/// Celda rasterizada: color y opacidad por píxel.
struct Cell {
    w: usize,
    h: usize,
    rgba: Vec<u8>,
}

impl Tiling {
    pub fn new(list: DisplayList, bbox: BBox, xstep: f64, ystep: f64, colored: bool) -> Tiling {
        Tiling {
            list,
            bbox,
            xstep: if xstep == 0.0 { 1.0 } else { xstep.abs() },
            ystep: if ystep == 0.0 { 1.0 } else { ystep.abs() },
            colored,
            cache: Mutex::new(None),
        }
    }

    fn cell(&self, rw: u32, rh: u32) -> Arc<Cell> {
        if let Some((w, h, c)) = &*self.cache.lk() {
            if *w == rw && *h == rh {
                return c.clone();
            }
        }
        let (kx, ky) = (rw as f64 / self.xstep, rh as f64 / self.ystep);
        // Se pinta sobre blanco y sobre negro: la diferencia da la opacidad.
        let mut white = Pixmap::new(rw, rh);
        let mut black = Pixmap::new(rw, rh);
        black.data.chunks_exact_mut(4).for_each(|p| p[..3].fill(0));
        let range = |lo: f32, hi: f32, step: f64| {
            let a = ((-(hi as f64)) / step).floor().max(-4.0) as i64;
            let b = ((step - lo as f64) / step).ceil().min(4.0) as i64;
            a..=b
        };
        for i in range(self.bbox.x0, self.bbox.x1, self.xstep) {
            for j in range(self.bbox.y0, self.bbox.y1, self.ystep) {
                let mt = Matrix::translate(i as f64 * self.xstep, j as f64 * self.ystep)
                    .then(&Matrix::scale(kx, ky));
                paint(&self.list, &mt, &mut white);
                paint(&self.list, &mt, &mut black);
            }
        }
        let n = (rw * rh) as usize;
        let mut rgba = vec![0u8; n * 4];
        for i in 0..n {
            let (wp, bp) = (&white.data[i * 4..i * 4 + 3], &black.data[i * 4..i * 4 + 3]);
            let diff: u32 = (0..3).map(|k| wp[k] as u32 - bp[k].min(wp[k]) as u32).sum::<u32>() / 3;
            let al = 255 - diff.min(255);
            let o = &mut rgba[i * 4..i * 4 + 4];
            if al > 0 {
                for k in 0..3 {
                    o[k] = ((bp[k] as u32 * 255 + al / 2) / al).min(255) as u8;
                }
            }
            o[3] = al as u8;
        }
        let c = Arc::new(Cell {
            w: rw as usize,
            h: rh as usize,
            rgba,
        });
        *self.cache.lk() = Some((rw, rh, c.clone()));
        c
    }
}

/// Pinta un patrón de mosaico. `m` lleva del espacio del patrón a píxeles.
pub fn draw_tiling(
    pix: &mut Pixmap,
    t: &Tiling,
    m: &Matrix,
    color: [u8; 3],
    alpha: f32,
    area: &Area,
) {
    let a = (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    if a == 0 || area.x0 >= area.x1 || area.y0 >= area.y1 {
        return;
    }
    let Some(inv) = m.invert() else { return };
    let sx = (m.a * m.a + m.b * m.b).sqrt();
    let sy = (m.c * m.c + m.d * m.d).sqrt();
    let rw = ((t.xstep * sx).ceil() as u32).clamp(1, 1024);
    let rh = ((t.ystep * sy).ceil() as u32).clamp(1, 1024);
    let cell = t.cell(rw, rh);
    let (kx, ky) = (rw as f64 / t.xstep, rh as f64 / t.ystep);
    let (cw, ch) = (cell.w as i64, cell.h as i64);
    for y in area.y0..area.y1 {
        for x in area.x0..area.x1 {
            let (u, v) = inv.apply(x as f64 + 0.5, y as f64 + 0.5);
            // Bilineal con continuidad entre celdas vecinas (bordes suaves).
            let fx = u.rem_euclid(t.xstep) * kx - 0.5;
            let fy = v.rem_euclid(t.ystep) * ky - 0.5;
            let (bx, by) = (fx.floor(), fy.floor());
            let (tx, ty) = ((fx - bx) as f32, (fy - by) as f32);
            let (bx, by) = (bx as i64, by as i64);
            let mut c = [0f32; 3];
            let mut sa = 0f32;
            for (dx, dy, w) in [
                (0, 0, (1.0 - tx) * (1.0 - ty)),
                (1, 0, tx * (1.0 - ty)),
                (0, 1, (1.0 - tx) * ty),
                (1, 1, tx * ty),
            ] {
                let sx = (bx + dx).rem_euclid(cw) as usize;
                let sy = (by + dy).rem_euclid(ch) as usize;
                let i = (sy * cell.w + sx) * 4;
                let wa = w * cell.rgba[i + 3] as f32;
                for k in 0..3 {
                    c[k] += wa * cell.rgba[i + k] as f32;
                }
                sa += wa;
            }
            if sa < 0.5 {
                continue;
            }
            let col = if t.colored {
                [
                    (c[0] / sa + 0.5) as u8,
                    (c[1] / sa + 0.5) as u8,
                    (c[2] / sa + 0.5) as u8,
                ]
            } else {
                color
            };
            put(pix, area, x, y, col, (sa + 0.5) as u32 * a / 255);
        }
    }
}
