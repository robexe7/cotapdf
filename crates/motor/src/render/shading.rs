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
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::color::{ColorSpace, Function};
use super::display::DisplayList;
use super::geom::{BBox, Matrix, Pt};
use super::paint::{paint, paint_in_rect};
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

#[derive(Clone, Copy, Debug)]
pub struct LatticeVert {
    pub x: f32,
    pub y: f32,
    pub c: [u8; 4],
}

const LATTICE_BLOCK: usize = 16;

pub enum Kind {
    Function {
        /// Espacio del degradado → dominio de la función.
        inv: Matrix,
        domain: [f64; 4],
        cs: ColorSpace,
        funcs: Vec<Function>,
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
    /// Compact Type 5 Gouraud lattice mesh with 16x16 spatial block culling.
    Lattice {
        per_row: usize,
        rows: usize,
        verts: Vec<LatticeVert>,
        blocks: Vec<BBox>,
        block_cols: usize,
        block_rows: usize,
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
                let domain = [dom[0], dom[1], dom[2], dom[3]];
                let mut probe = Vec::with_capacity(16);
                for j in 0..4usize {
                    for i in 0..4usize {
                        let x = (domain[0] + (domain[1] - domain[0]) * (i as f64 + 0.5) / 4.0) as f32;
                        let y = (domain[2] + (domain[3] - domain[2]) * (j as f64 + 0.5) / 4.0) as f32;
                        probe.push(cs.to_rgb8(&eval(&funcs, &[x, y])));
                    }
                }
                let dbox = BBox {
                    x0: domain[0].min(domain[1]) as f32,
                    y0: domain[2].min(domain[3]) as f32,
                    x1: domain[0].max(domain[1]) as f32,
                    y1: domain[2].max(domain[3]) as f32,
                }
                .transform(&m);
                let average = lut_avg(&probe);
                Some(Shading {
                    kind: Kind::Function {
                        inv: m.invert()?,
                        domain,
                        cs,
                        funcs,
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
                let shading_kind = if kind == 5
                    && rd.bpcoord == 16
                    && rd.bpcomp == 8
                    && ncomp == 3
                    && lut.is_none()
                    && matches!(cs, ColorSpace::Rgb)
                {
                    let per_row = d.get_int(b"VerticesPerRow").unwrap_or(2).max(2) as usize;
                    let nverts = (data.len() / 7).min(25_000_000);
                    let rows = nverts / per_row;
                    if rows < 2 {
                        return None;
                    }
                    let total = rows * per_row;
                    let (x0, sx) = (decode[0], (decode[1] - decode[0]) / 65535.0);
                    let (y0, sy) = (decode[2], (decode[3] - decode[2]) / 65535.0);
                    let default_rgb = (decode[4] - 0.0).abs() < 1e-6
                        && (decode[5] - 1.0).abs() < 1e-6
                        && (decode[6] - 0.0).abs() < 1e-6
                        && (decode[7] - 1.0).abs() < 1e-6
                        && (decode[8] - 0.0).abs() < 1e-6
                        && (decode[9] - 1.0).abs() < 1e-6;
                    let (r0, sr) = (decode[4], (decode[5] - decode[4]) / 255.0);
                    let (g0, sg) = (decode[6], (decode[7] - decode[6]) / 255.0);
                    let (b0, sb) = (decode[8], (decode[9] - decode[8]) / 255.0);
                    let mut verts = vec![
                        LatticeVert {
                            x: 0.0,
                            y: 0.0,
                            c: [0; 4],
                        };
                        total
                    ];
                    let nthreads = std::thread::available_parallelism()
                        .map(|n| n.get())
                        .unwrap_or(4)
                        .min(rows.max(1));
                    let chunk_rows = rows.div_ceil(nthreads);
                    std::thread::scope(|sc| {
                        let mut rest = verts.as_mut_slice();
                        for ti in 0..nthreads {
                            let r_start = ti * chunk_rows;
                            if r_start >= rows {
                                break;
                            }
                            let r_cnt = chunk_rows.min(rows - r_start);
                            let (slice, next) = rest.split_at_mut(r_cnt * per_row);
                            rest = next;
                            let bytes = &data[r_start * per_row * 7..(r_start + r_cnt) * per_row * 7];
                            sc.spawn(move || {
                                if default_rgb {
                                    for (v, ch) in slice.iter_mut().zip(bytes.chunks_exact(7)) {
                                        let rx = u16::from_be_bytes([ch[0], ch[1]]) as f64;
                                        let ry = u16::from_be_bytes([ch[2], ch[3]]) as f64;
                                        v.x = (x0 + rx * sx) as f32;
                                        v.y = (y0 + ry * sy) as f32;
                                        v.c = [ch[4], ch[5], ch[6], 0];
                                    }
                                } else {
                                    for (v, ch) in slice.iter_mut().zip(bytes.chunks_exact(7)) {
                                        let rx = u16::from_be_bytes([ch[0], ch[1]]) as f64;
                                        let ry = u16::from_be_bytes([ch[2], ch[3]]) as f64;
                                        v.x = (x0 + rx * sx) as f32;
                                        v.y = (y0 + ry * sy) as f32;
                                        v.c = [
                                            ((r0 + ch[4] as f64 * sr).clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
                                            ((g0 + ch[5] as f64 * sg).clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
                                            ((b0 + ch[6] as f64 * sb).clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
                                            0,
                                        ];
                                    }
                                }
                            });
                        }
                    });
                    let cell_cols = per_row - 1;
                    let cell_rows = rows - 1;
                    let block_cols = cell_cols.div_ceil(LATTICE_BLOCK);
                    let block_rows = cell_rows.div_ceil(LATTICE_BLOCK);
                    let mut blocks = vec![BBox::EMPTY; block_rows * block_cols];
                    let verts_ref = verts.as_slice();
                    let br_chunk = block_rows.div_ceil(nthreads);
                    std::thread::scope(|sc| {
                        let mut rest = blocks.as_mut_slice();
                        for ti in 0..nthreads {
                            let br0 = ti * br_chunk;
                            if br0 >= block_rows {
                                break;
                            }
                            let br_cnt = br_chunk.min(block_rows - br0);
                            let (bslice, next) = rest.split_at_mut(br_cnt * block_cols);
                            rest = next;
                            sc.spawn(move || {
                                for dr in 0..br_cnt {
                                    let br = br0 + dr;
                                    let r0 = br * LATTICE_BLOCK;
                                    let r1 = (r0 + LATTICE_BLOCK).min(rows - 1);
                                    for bc in 0..block_cols {
                                        let c0 = bc * LATTICE_BLOCK;
                                        let c1 = (c0 + LATTICE_BLOCK).min(per_row - 1);
                                        let mut bb = BBox::EMPTY;
                                        for r in r0..=r1 {
                                            let ro = r * per_row;
                                            for c in c0..=c1 {
                                                let v = verts_ref[ro + c];
                                                bb.x0 = bb.x0.min(v.x);
                                                bb.y0 = bb.y0.min(v.y);
                                                bb.x1 = bb.x1.max(v.x);
                                                bb.y1 = bb.y1.max(v.y);
                                            }
                                        }
                                        bslice[dr * block_cols + bc] = bb;
                                    }
                                }
                            });
                        }
                    });
                    for b in &blocks {
                        if !b.is_empty() {
                            bounds.x0 = bounds.x0.min(b.x0);
                            bounds.y0 = bounds.y0.min(b.y0);
                            bounds.x1 = bounds.x1.max(b.x1);
                            bounds.y1 = bounds.y1.max(b.y1);
                        }
                    }
                    Kind::Lattice {
                        per_row,
                        rows,
                        verts,
                        blocks,
                        block_cols,
                        block_rows,
                    }
                } else if kind <= 5 {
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
                    (Kind::Lattice { verts, .. }, None) => {
                        let step = (verts.len() / 4096).max(1);
                        let (mut r, mut g, mut b, mut cnt) = (0u64, 0u64, 0u64, 0u64);
                        for v in verts.iter().step_by(step) {
                            r += v.c[0] as u64;
                            g += v.c[1] as u64;
                            b += v.c[2] as u64;
                            cnt += 1;
                        }
                        if cnt == 0 {
                            [128; 3]
                        } else {
                            [(r / cnt) as u8, (g / cnt) as u8, (b / cnt) as u8]
                        }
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
            cs,
            funcs,
        } => {
            use super::ps4::{VmScratch, LANES};
            let full = inv.then(finv);
            let (xmin, xmax) = (domain[0].min(domain[1]), domain[0].max(domain[1]));
            let (ymin, ymax) = (domain[2].min(domain[3]), domain[2].max(domain[3]));
            let mut scratch = VmScratch::new();
            let total_out: usize = funcs.iter().map(Function::out_count).sum();
            let mut outs = vec![[0.0f32; LANES]; total_out.max(1)];
            let mut ins = [[0.0f64; LANES]; 2];
            let mut comp_buf = vec![0.0f32; total_out.max(1)];
            let is_rgb = matches!(cs, ColorSpace::Rgb) && total_out >= 3;

            for y in ar.y0..ar.y1 {
                let py = y as f64 + 0.5;
                let row_off = (y * pix.width) as usize;
                let mut x = ar.x0;
                while x < ar.x1 {
                    let count = ((ar.x1 - x) as usize).min(LANES);
                    let mut active = 0u64;
                    for k in 0..count {
                        let px_x = x + k as u32;
                        if let Some(mask) = ar.mask {
                            if mask.data[row_off + px_x as usize] == 0 {
                                continue;
                            }
                        }
                        let (u, v) = full.apply(px_x as f64 + 0.5, py);
                        if u < xmin || u > xmax || v < ymin || v > ymax {
                            continue;
                        }
                        ins[0][k] = u;
                        ins[1][k] = v;
                        active |= 1u64 << k;
                    }
                    if active != 0 {
                        if funcs.len() == 1 {
                            funcs[0].eval_batch64(&ins, &mut outs, active, &mut scratch);
                        } else {
                            let mut off = 0usize;
                            for f in funcs {
                                let n = f.out_count();
                                f.eval_batch64(&ins, &mut outs[off..off + n], active, &mut scratch);
                                off += n;
                            }
                        }
                        let mut m = active;
                        while m != 0 {
                            let k = m.trailing_zeros() as usize;
                            m &= m - 1;
                            let c = if is_rgb {
                                [
                                    (outs[0][k].clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
                                    (outs[1][k].clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
                                    (outs[2][k].clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
                                ]
                            } else {
                                for o in 0..total_out {
                                    comp_buf[o] = outs[o][k];
                                }
                                cs.to_rgb8(&comp_buf[..total_out])
                            };
                            put(pix, &ar, x + k as u32, y, c, a);
                        }
                    }
                    x += count as u32;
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
        Kind::Lattice {
            per_row,
            rows,
            verts,
            blocks,
            block_cols,
            block_rows,
        } => {
            let ar_box = BBox {
                x0: ar.x0 as f32,
                y0: ar.y0 as f32,
                x1: ar.x1 as f32,
                y1: ar.y1 as f32,
            }
            .expand(2.0)
            .transform(&inv);
            let (ax0, ay0, ax1, ay1) = (ar.x0 as f32, ar.y0 as f32, ar.x1 as f32, ar.y1 as f32);
            let mut pts = [Pt::default(); (LATTICE_BLOCK + 1) * (LATTICE_BLOCK + 1)];
            let mut cols = [[0u8; 4]; (LATTICE_BLOCK + 1) * (LATTICE_BLOCK + 1)];
            for br in 0..*block_rows {
                let r0 = br * LATTICE_BLOCK;
                let r1 = (r0 + LATTICE_BLOCK).min(*rows - 1);
                let bh = r1 - r0;
                for bc in 0..*block_cols {
                    if !blocks[br * *block_cols + bc].intersects(&ar_box) {
                        continue;
                    }
                    let c0 = bc * LATTICE_BLOCK;
                    let c1 = (c0 + LATTICE_BLOCK).min(*per_row - 1);
                    let bw = c1 - c0;
                    let stride = bw + 1;
                    // Transform the <= 17x17 block vertices once into stack arrays.
                    for dr in 0..=bh {
                        let vrow = (r0 + dr) * *per_row + c0;
                        let brow = dr * stride;
                        for dc in 0..=bw {
                            let lv = verts[vrow + dc];
                            pts[brow + dc] = m.apply_f32(Pt::new(lv.x, lv.y));
                            cols[brow + dc] = lv.c;
                        }
                    }
                    for dr in 0..bh {
                        let r_a = dr * stride;
                        let r_b = (dr + 1) * stride;
                        for dc in 0..bw {
                            let pa = pts[r_a + dc];
                            let pb = pts[r_a + dc + 1];
                            let pc = pts[r_b + dc];
                            let pd = pts[r_b + dc + 1];
                            let qx0 = pa.x.min(pb.x).min(pc.x).min(pd.x);
                            let qx1 = pa.x.max(pb.x).max(pc.x).max(pd.x);
                            if qx1 <= ax0 || qx0 >= ax1 {
                                continue;
                            }
                            let qy0 = pa.y.min(pb.y).min(pc.y).min(pd.y);
                            let qy1 = pa.y.max(pb.y).max(pc.y).max(pd.y);
                            if qy1 <= ay0 || qy0 >= ay1 {
                                continue;
                            }
                            let ca = cols[r_a + dc];
                            let cb = cols[r_a + dc + 1];
                            let cc = cols[r_b + dc];
                            let cd = cols[r_b + dc + 1];
                            triangle_rgb8(pix, &ar, pa, pb, pc, ca, cb, cc, a);
                            triangle_rgb8(pix, &ar, pb, pd, pc, cb, cd, cc, a);
                        }
                    }
                }
            }
        }
        Kind::Patches { patches, lut } => {
            for p in patches {
                patch(pix, &ar, p, m, lut.as_deref(), a);
            }
        }
    }
}

/// Fast RGB8 Gouraud triangle rasterizer for compact lattice meshes.
#[inline]
#[allow(clippy::too_many_arguments)]
fn triangle_rgb8(
    pix: &mut Pixmap,
    ar: &Area,
    p0: Pt,
    p1: Pt,
    p2: Pt,
    c0: [u8; 4],
    c1: [u8; 4],
    c2: [u8; 4],
    a: u32,
) {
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
    let e0x = (p2.x - p1.x) * inv_area;
    let e0y = (p2.y - p1.y) * inv_area;
    let e1x = (p0.x - p2.x) * inv_area;
    let e1y = (p0.y - p2.y) * inv_area;
    const EPS: f32 = -1e-4;
    for y in miny..maxy {
        let py = y as f32 + 0.5;
        let x_start = minx as f32 + 0.5;
        let mut w0 = e0x * (py - p1.y) - e0y * (x_start - p1.x);
        let mut w1 = e1x * (py - p2.y) - e1y * (x_start - p2.x);
        for x in minx..maxx {
            let w2 = 1.0 - w0 - w1;
            if w0 >= EPS && w1 >= EPS && w2 >= EPS {
                let c = [
                    (w0 * c0[0] as f32 + w1 * c1[0] as f32 + w2 * c2[0] as f32 + 0.5)
                        .clamp(0.0, 255.0) as u8,
                    (w0 * c0[1] as f32 + w1 * c1[1] as f32 + w2 * c2[1] as f32 + 0.5)
                        .clamp(0.0, 255.0) as u8,
                    (w0 * c0[2] as f32 + w1 * c1[2] as f32 + w2 * c2[2] as f32 + 0.5)
                        .clamp(0.0, 255.0) as u8,
                ];
                put(pix, ar, x, y, c, a);
            }
            w0 -= e0y;
            w1 -= e1y;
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
    cache: Mutex<HashMap<(u32, u32), Arc<Cell>>>,
}

/// Celda rasterizada: premultiplied RGBA por píxel.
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
            cache: Mutex::new(HashMap::new()),
        }
    }

    fn cell(&self, rw: u32, rh: u32) -> Arc<Cell> {
        if let Some(c) = self.cache.lk().get(&(rw, rh)).cloned() {
            return c;
        }
        // For sub-pixel or tiny tile cells, render a minimum 8x8 base once and
        // box-average premultiplied RGBA so nested patterns average accurately
        // without aliasing or exponential recursion.
        let mul_x = if rw < 8 { (8 + rw - 1) / rw } else { 1 };
        let mul_y = if rh < 8 { (8 + rh - 1) / rh } else { 1 };
        if mul_x > 1 || mul_y > 1 {
            let base = self.cell(rw * mul_x, rh * mul_y);
            let count = mul_x * mul_y;
            let half = count / 2;
            let mut rgba = vec![0u8; (rw * rh) as usize * 4];
            for y in 0..rh {
                for x in 0..rw {
                    let mut sum = [0u32; 4];
                    let y0 = y * mul_y;
                    let x0 = x * mul_x;
                    for oy in 0..mul_y {
                        let row = (y0 + oy) as usize * base.w;
                        for ox in 0..mul_x {
                            let i = (row + (x0 + ox) as usize) * 4;
                            sum[0] += base.rgba[i] as u32;
                            sum[1] += base.rgba[i + 1] as u32;
                            sum[2] += base.rgba[i + 2] as u32;
                            sum[3] += base.rgba[i + 3] as u32;
                        }
                    }
                    let o = (y as usize * rw as usize + x as usize) * 4;
                    rgba[o] = ((sum[0] + half) / count) as u8;
                    rgba[o + 1] = ((sum[1] + half) / count) as u8;
                    rgba[o + 2] = ((sum[2] + half) / count) as u8;
                    rgba[o + 3] = ((sum[3] + half) / count) as u8;
                }
            }
            let c = Arc::new(Cell {
                w: rw as usize,
                h: rh as usize,
                rgba,
            });
            return self.cache.lk().entry((rw, rh)).or_insert(c).clone();
        }
        let (kx, ky) = (rw as f64 / self.xstep, rh as f64 / self.ystep);
        let mut pix = Pixmap::transparent(rw, rh);
        let range = |lo: f32, hi: f32, step: f64| {
            let a = ((-(hi as f64)) / step).floor().max(-4.0) as i64;
            let b = ((step - lo as f64) / step).ceil().min(4.0) as i64;
            a..=b
        };
        for i in range(self.bbox.x0, self.bbox.x1, self.xstep) {
            for j in range(self.bbox.y0, self.bbox.y1, self.ystep) {
                let mt = Matrix::translate(i as f64 * self.xstep, j as f64 * self.ystep)
                    .then(&Matrix::scale(kx, ky));
                paint(&self.list, &mt, &mut pix);
            }
        }
        let c = Arc::new(Cell {
            w: rw as usize,
            h: rh as usize,
            rgba: pix.data,
        });
        self.cache.lk().entry((rw, rh)).or_insert(c).clone()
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
    let sx = m.a.hypot(m.b);
    let sy = m.c.hypot(m.d);
    let cell_px_w = t.xstep * sx;
    let cell_px_h = t.ystep * sy;
    if !cell_px_w.is_finite() || !cell_px_h.is_finite() {
        return;
    }

    // Sub-pixel tile fast path: fill the area with the exact area-averaged 1x1 cell
    // without needing to invert a near-singular pattern matrix.
    if cell_px_w <= 1.0 && cell_px_h <= 1.0 {
        let cell = t.cell(1, 1);
        let sa = cell.rgba[3] as u32;
        if sa == 0 {
            return;
        }
        let col = if t.colored {
            [
                ((cell.rgba[0] as u32 * 255 + sa / 2) / sa).min(255) as u8,
                ((cell.rgba[1] as u32 * 255 + sa / 2) / sa).min(255) as u8,
                ((cell.rgba[2] as u32 * 255 + sa / 2) / sa).min(255) as u8,
            ]
        } else {
            color
        };
        let eff_a = (sa * a + 127) / 255;
        if eff_a == 0 {
            return;
        }
        const ONES: [u8; 256] = [255u8; 256];
        for y in area.y0..area.y1 {
            let mut x = area.x0;
            while x < area.x1 {
                let chunk = (area.x1 - x).min(ONES.len() as u32);
                pix.blend_span(y, x, &ONES[..chunk as usize], col, eff_a, area.mask);
                x += chunk;
            }
        }
        return;
    }

    let Some(inv) = m.invert() else { return };

    // Large-cell direct vector path: when a single tile cell exceeds the raster cache
    // resolution (e.g. deep zoom into a pattern), render only the few intersecting tile
    // instances directly into `area` at full vector precision.
    if cell_px_w > 512.0 || cell_px_h > 512.0 {
        let corners = [
            inv.apply(area.x0 as f64, area.y0 as f64),
            inv.apply(area.x1 as f64, area.y0 as f64),
            inv.apply(area.x1 as f64, area.y1 as f64),
            inv.apply(area.x0 as f64, area.y1 as f64),
        ];
        if corners.iter().all(|(u, v)| u.is_finite() && v.is_finite()) {
            let u_min = corners.iter().map(|c| c.0).fold(f64::INFINITY, f64::min);
            let u_max = corners.iter().map(|c| c.0).fold(f64::NEG_INFINITY, f64::max);
            let v_min = corners.iter().map(|c| c.1).fold(f64::INFINITY, f64::min);
            let v_max = corners.iter().map(|c| c.1).fold(f64::NEG_INFINITY, f64::max);
            let ix0_f = ((u_min - t.bbox.x1 as f64) / t.xstep - 1e-6).ceil();
            let ix1_f = ((u_max - t.bbox.x0 as f64) / t.xstep + 1e-6).floor();
            let iy0_f = ((v_min - t.bbox.y1 as f64) / t.ystep - 1e-6).ceil();
            let iy1_f = ((v_max - t.bbox.y0 as f64) / t.ystep + 1e-6).floor();
            if ix0_f > ix1_f || iy0_f > iy1_f {
                return;
            }
            let nx = ix1_f - ix0_f + 1.0;
            let ny = iy1_f - iy0_f + 1.0;
            if nx * ny <= 64.0 && ix0_f.abs() < 1e15 && iy0_f.abs() < 1e15 {
                let (ix0, ix1) = (ix0_f as i64, ix1_f as i64);
                let (iy0, iy1) = (iy0_f as i64, iy1_f as i64);
                if t.colored && a >= 255 && area.mask.is_none() {
                    let rect = [area.x0, area.y0, area.x1, area.y1];
                    for iy in iy0..=iy1 {
                        for ix in ix0..=ix1 {
                            let tile_m = Matrix::translate(
                                ix as f64 * t.xstep,
                                iy as f64 * t.ystep,
                            )
                            .then(m);
                            paint_in_rect(&t.list, &tile_m, pix, rect);
                        }
                    }
                    return;
                }
                let aw = area.x1 - area.x0;
                let ah = area.y1 - area.y0;
                let shift = Matrix::translate(-(area.x0 as f64), -(area.y0 as f64));
                let mut sub = Pixmap::transparent(aw, ah);
                for iy in iy0..=iy1 {
                    for ix in ix0..=ix1 {
                        let tile_m = Matrix::translate(
                            ix as f64 * t.xstep,
                            iy as f64 * t.ystep,
                        )
                        .then(m)
                        .then(&shift);
                        paint(&t.list, &tile_m, &mut sub);
                    }
                }
                for dy in 0..ah {
                    let y = area.y0 + dy;
                    let row = (dy * aw) as usize;
                    for dx in 0..aw {
                        let i = (row + dx as usize) * 4;
                        let sa = sub.data[i + 3] as u32;
                        if sa == 0 {
                            continue;
                        }
                        let col = if t.colored {
                            [
                                ((sub.data[i] as u32 * 255 + sa / 2) / sa).min(255) as u8,
                                ((sub.data[i + 1] as u32 * 255 + sa / 2) / sa).min(255) as u8,
                                ((sub.data[i + 2] as u32 * 255 + sa / 2) / sa).min(255) as u8,
                            ]
                        } else {
                            color
                        };
                        put(pix, area, area.x0 + dx, y, col, sa * a / 255);
                    }
                }
                return;
            }
        }
    }

    let rw = (cell_px_w.ceil() as u32).clamp(1, 512);
    let rh = (cell_px_h.ceil() as u32).clamp(1, 512);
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
                for k in 0..3 {
                    c[k] += w * cell.rgba[i + k] as f32;
                }
                sa += w * cell.rgba[i + 3] as f32;
            }
            if sa < 0.5 {
                continue;
            }
            let col = if t.colored {
                [
                    (c[0] * 255.0 / sa + 0.5).clamp(0.0, 255.0) as u8,
                    (c[1] * 255.0 / sa + 0.5).clamp(0.0, 255.0) as u8,
                    (c[2] * 255.0 / sa + 0.5).clamp(0.0, 255.0) as u8,
                ]
            } else {
                color
            };
            put(pix, area, x, y, col, (sa + 0.5) as u32 * a / 255);
        }
    }
}
