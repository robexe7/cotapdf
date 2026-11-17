//! Lector de fuentes TrueType (tablas glyf/loca/cmap/hmtx), escrito desde cero.
//! Sirve tanto para las fuentes incrustadas en el PDF como para las de respaldo.

use super::cff::Cff;
use super::geom::{Matrix, Path, Pt};

pub struct TrueType {
    data: Vec<u8>,
    glyf: (usize, usize),
    loca: (usize, usize),
    hmtx: (usize, usize),
    cmap: Option<(usize, usize)>,
    pub units_per_em: u16,
    loca_long: bool,
    pub num_glyphs: u16,
    num_hmetrics: u16,
    /// Subtablas cmap: (plataforma, codificación, desplazamiento absoluto).
    subtables: Vec<(u16, u16, usize)>,
    cff: Option<Cff>,
}

#[inline]
fn u16_at(d: &[u8], o: usize) -> u16 {
    match d.get(o..o + 2) {
        Some(b) => u16::from_be_bytes([b[0], b[1]]),
        None => 0,
    }
}

#[inline]
fn i16_at(d: &[u8], o: usize) -> i16 {
    u16_at(d, o) as i16
}

#[inline]
fn u32_at(d: &[u8], o: usize) -> u32 {
    match d.get(o..o + 4) {
        Some(b) => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
        None => 0,
    }
}

impl TrueType {
    /// `index` elige la fuente dentro de una colección .ttc.
    pub fn parse(data: Vec<u8>, index: usize) -> Option<TrueType> {
        let mut base = 0usize;
        if data.get(0..4) == Some(b"ttcf") {
            let n = u32_at(&data, 8) as usize;
            if index >= n {
                return None;
            }
            base = u32_at(&data, 12 + index * 4) as usize;
        }
        let is_otto = data.get(base..base + 4)? == b"OTTO";
        let num_tables = u16_at(&data, base + 4) as usize;
        let find = |name: &[u8]| -> Option<(usize, usize)> {
            for i in 0..num_tables {
                let r = base + 12 + i * 16;
                if data.get(r..r + 4)? == name {
                    let off = u32_at(&data, r + 8) as usize;
                    let len = u32_at(&data, r + 12) as usize;
                    if off.checked_add(len)? <= data.len() {
                        return Some((off, len));
                    }
                    // Tabla truncada: usamos lo que haya.
                    return Some((off.min(data.len()), data.len().saturating_sub(off)));
                }
            }
            None
        };
        let head = find(b"head")?;
        // OpenType ".otf": contornos en la tabla CFF en vez de glyf/loca.
        let cff = if is_otto {
            let (o, l) = find(b"CFF ")?;
            Some(Cff::parse(data[o..o + l].to_vec())?)
        } else {
            None
        };
        let (glyf, loca) = match (find(b"glyf"), find(b"loca")) {
            (Some(g), Some(l)) => (g, l),
            _ if cff.is_some() => ((0, 0), (0, 0)),
            _ => return None,
        };
        let maxp = find(b"maxp");
        let hhea = find(b"hhea");
        let hmtx = find(b"hmtx").unwrap_or((0, 0));
        let cmap = find(b"cmap");

        let units_per_em = match u16_at(&data, head.0 + 18) {
            16..=16384 => u16_at(&data, head.0 + 18),
            _ => 1000,
        };
        let loca_long = i16_at(&data, head.0 + 50) != 0;
        let num_glyphs = match maxp {
            Some(m) => u16_at(&data, m.0 + 4),
            None => (loca.1 / if loca_long { 4 } else { 2 }).saturating_sub(1) as u16,
        };
        let num_hmetrics = hhea.map(|h| u16_at(&data, h.0 + 34)).unwrap_or(0);

        let mut subtables = Vec::new();
        if let Some((co, _)) = cmap {
            let n = u16_at(&data, co + 2) as usize;
            for i in 0..n {
                let r = co + 4 + i * 8;
                let off = co + u32_at(&data, r + 4) as usize;
                if off < data.len() {
                    subtables.push((u16_at(&data, r), u16_at(&data, r + 2), off));
                }
            }
        }

        Some(TrueType {
            data,
            glyf,
            loca,
            hmtx,
            cmap,
            units_per_em,
            loca_long,
            num_glyphs,
            num_hmetrics,
            subtables,
            cff,
        })
    }

    /// Contornos CFF (fuentes OpenType ".otf").
    pub fn cff(&self) -> Option<&Cff> {
        self.cff.as_ref()
    }

    pub fn has_cmap(&self) -> bool {
        self.cmap.is_some() && !self.subtables.is_empty()
    }

    pub fn has_subtable(&self, platform: u16, encoding: u16) -> bool {
        self.subtables
            .iter()
            .any(|&(p, e, _)| p == platform && e == encoding)
    }

    /// Busca `code` en la subtabla (plataforma, codificación).
    pub fn lookup(&self, platform: u16, encoding: u16, code: u32) -> Option<u16> {
        let &(_, _, off) = self
            .subtables
            .iter()
            .find(|&&(p, e, _)| p == platform && e == encoding)?;
        let g = self.lookup_at(off, code)?;
        (g != 0 && g < self.num_glyphs.max(1)).then_some(g)
    }

    /// Glifo para un punto de código Unicode.
    pub fn unicode_gid(&self, cp: u32) -> Option<u16> {
        self.lookup(3, 10, cp)
            .or_else(|| self.lookup(3, 1, cp))
            .or_else(|| self.lookup(0, 4, cp))
            .or_else(|| self.lookup(0, 3, cp))
            .or_else(|| self.lookup(0, 1, cp))
    }

    fn lookup_at(&self, off: usize, code: u32) -> Option<u16> {
        let d = &self.data;
        match u16_at(d, off) {
            0 => {
                if code < 256 {
                    Some(*d.get(off + 6 + code as usize)? as u16)
                } else {
                    None
                }
            }
            4 => {
                if code > 0xFFFF {
                    return None;
                }
                let seg_x2 = u16_at(d, off + 6) as usize;
                let ends = off + 14;
                let starts = ends + seg_x2 + 2;
                let deltas = starts + seg_x2;
                let ranges = deltas + seg_x2;
                // Búsqueda binaria del primer segmento con fin >= code.
                let (mut lo, mut hi) = (0usize, seg_x2 / 2);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    if (u16_at(d, ends + mid * 2) as u32) < code {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                let i = lo;
                if i >= seg_x2 / 2 {
                    return None;
                }
                let start = u16_at(d, starts + i * 2) as u32;
                if code < start {
                    return None;
                }
                let delta = u16_at(d, deltas + i * 2);
                let ro = u16_at(d, ranges + i * 2) as usize;
                if ro == 0 {
                    Some((code as u16).wrapping_add(delta))
                } else {
                    let addr = ranges + i * 2 + ro + (code - start) as usize * 2;
                    let g = u16_at(d, addr);
                    if g == 0 {
                        None
                    } else {
                        Some(g.wrapping_add(delta))
                    }
                }
            }
            6 => {
                let first = u16_at(d, off + 6) as u32;
                let count = u16_at(d, off + 8) as u32;
                if code >= first && code < first + count {
                    Some(u16_at(d, off + 10 + (code - first) as usize * 2))
                } else {
                    None
                }
            }
            12 => {
                let n = u32_at(d, off + 12) as usize;
                let (mut lo, mut hi) = (0usize, n);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    let g = off + 16 + mid * 12;
                    let (s, e) = (u32_at(d, g), u32_at(d, g + 4));
                    if code < s {
                        hi = mid;
                    } else if code > e {
                        lo = mid + 1;
                    } else {
                        return Some((u32_at(d, g + 8) + (code - s)) as u16);
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// Avance horizontal en unidades de la fuente.
    pub fn advance(&self, gid: u16) -> u16 {
        if self.num_hmetrics == 0 || self.hmtx.1 == 0 {
            return self.units_per_em / 2;
        }
        let i = gid.min(self.num_hmetrics - 1) as usize;
        u16_at(&self.data, self.hmtx.0 + i * 4)
    }

    fn glyph_range(&self, gid: u16) -> Option<(usize, usize)> {
        if gid >= self.num_glyphs.max(1) {
            return None;
        }
        let i = gid as usize;
        let (a, b) = if self.loca_long {
            (
                u32_at(&self.data, self.loca.0 + i * 4) as usize,
                u32_at(&self.data, self.loca.0 + i * 4 + 4) as usize,
            )
        } else {
            (
                u16_at(&self.data, self.loca.0 + i * 2) as usize * 2,
                u16_at(&self.data, self.loca.0 + i * 2 + 2) as usize * 2,
            )
        };
        if b <= a || a >= self.glyf.1 {
            return None;
        }
        Some((self.glyf.0 + a, (b - a).min(self.glyf.1 - a)))
    }

    /// Contorno del glifo en espacio de glifo (1 = em, eje Y hacia arriba).
    pub fn outline(&self, gid: u16) -> Path {
        if let Some(c) = &self.cff {
            return c.outline(gid);
        }
        let mut path = Path::new();
        let s = 1.0 / self.units_per_em as f64;
        self.outline_rec(gid, &Matrix::scale(s, s), 0, &mut path);
        path
    }

    fn outline_rec(&self, gid: u16, m: &Matrix, depth: u32, path: &mut Path) {
        if depth > 8 {
            return;
        }
        let Some((off, len)) = self.glyph_range(gid) else {
            return;
        };
        let g = &self.data[off..off + len];
        let nc = i16_at(g, 0);
        if nc >= 0 {
            self.simple(g, nc as usize, m, path);
            return;
        }
        // Glifo compuesto.
        let mut p = 10usize;
        loop {
            let flags = u16_at(g, p);
            let child = u16_at(g, p + 2);
            p += 4;
            let (dx, dy) = if flags & 1 != 0 {
                let r = (i16_at(g, p) as f64, i16_at(g, p + 2) as f64);
                p += 4;
                r
            } else {
                let r = (
                    *g.get(p).unwrap_or(&0) as i8 as f64,
                    *g.get(p + 1).unwrap_or(&0) as i8 as f64,
                );
                p += 2;
                r
            };
            // Sin ARGS_ARE_XY_VALUES son índices de puntos (raro): sin desplazamiento.
            let (dx, dy) = if flags & 2 != 0 { (dx, dy) } else { (0.0, 0.0) };
            let f2 = |o: usize| i16_at(g, o) as f64 / 16384.0;
            let (mut a, mut b, mut c, mut d) = (1.0, 0.0, 0.0, 1.0);
            if flags & 8 != 0 {
                a = f2(p);
                d = a;
                p += 2;
            } else if flags & 0x40 != 0 {
                a = f2(p);
                d = f2(p + 2);
                p += 4;
            } else if flags & 0x80 != 0 {
                a = f2(p);
                b = f2(p + 2);
                c = f2(p + 4);
                d = f2(p + 6);
                p += 8;
            }
            let cm = Matrix::new(a, b, c, d, dx, dy).then(m);
            self.outline_rec(child, &cm, depth + 1, path);
            if flags & 0x20 == 0 || p >= g.len() {
                break;
            }
        }
    }

    fn simple(&self, g: &[u8], nc: usize, m: &Matrix, path: &mut Path) {
        if nc == 0 {
            return;
        }
        let ends: Vec<usize> = (0..nc).map(|i| u16_at(g, 10 + i * 2) as usize).collect();
        let npts = ends[nc - 1] + 1;
        if npts > 65535 {
            return;
        }
        let ilen = u16_at(g, 10 + nc * 2) as usize;
        let mut p = 12 + nc * 2 + ilen;
        let mut flags = Vec::with_capacity(npts);
        while flags.len() < npts {
            let Some(&f) = g.get(p) else { return };
            p += 1;
            flags.push(f);
            if f & 8 != 0 {
                let Some(&rep) = g.get(p) else { return };
                p += 1;
                for _ in 0..rep {
                    if flags.len() < npts {
                        flags.push(f);
                    }
                }
            }
        }
        let mut xs = Vec::with_capacity(npts);
        let mut v = 0i32;
        for &f in &flags {
            if f & 2 != 0 {
                let d = *g.get(p).unwrap_or(&0) as i32;
                p += 1;
                v += if f & 16 != 0 { d } else { -d };
            } else if f & 16 == 0 {
                v += i16_at(g, p) as i32;
                p += 2;
            }
            xs.push(v);
        }
        let mut ys = Vec::with_capacity(npts);
        v = 0;
        for &f in &flags {
            if f & 4 != 0 {
                let d = *g.get(p).unwrap_or(&0) as i32;
                p += 1;
                v += if f & 32 != 0 { d } else { -d };
            } else if f & 32 == 0 {
                v += i16_at(g, p) as i32;
                p += 2;
            }
            ys.push(v);
        }
        let mut start = 0usize;
        for &end in &ends {
            if end < start || end >= npts {
                break;
            }
            let pts: Vec<(Pt, bool)> = (start..=end)
                .map(|i| {
                    let (x, y) = m.apply(xs[i] as f64, ys[i] as f64);
                    (Pt::new(x as f32, y as f32), flags[i] & 1 != 0)
                })
                .collect();
            contour(&pts, path);
            start = end + 1;
        }
    }
}

fn mid(a: Pt, b: Pt) -> Pt {
    Pt::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5)
}

/// Contorno cuadrático TrueType → curvas cúbicas.
fn contour(pts: &[(Pt, bool)], path: &mut Path) {
    let n = pts.len();
    if n == 0 {
        return;
    }
    let first_on = pts.iter().position(|p| p.1);
    let (start, order): (Pt, Vec<usize>) = match first_on {
        Some(s) => (pts[s].0, (1..n).map(|k| (s + k) % n).collect()),
        None => (mid(pts[n - 1].0, pts[0].0), (0..n).collect()),
    };
    path.move_to(start);
    let mut cur = start;
    let mut ctrl: Option<Pt> = None;
    let quad = |c: Pt, p: Pt, cur: &mut Pt, path: &mut Path| {
        let c1 = Pt::new(
            cur.x + (c.x - cur.x) * 2.0 / 3.0,
            cur.y + (c.y - cur.y) * 2.0 / 3.0,
        );
        let c2 = Pt::new(p.x + (c.x - p.x) * 2.0 / 3.0, p.y + (c.y - p.y) * 2.0 / 3.0);
        path.cubic_to(c1, c2, p);
        *cur = p;
    };
    for i in order {
        let (p, on) = pts[i];
        if on {
            match ctrl.take() {
                Some(c) => quad(c, p, &mut cur, path),
                None => {
                    path.line_to(p);
                    cur = p;
                }
            }
        } else {
            if let Some(c) = ctrl {
                quad(c, mid(c, p), &mut cur, path);
            }
            ctrl = Some(p);
        }
    }
    if let Some(c) = ctrl {
        quad(c, start, &mut cur, path);
    }
    path.close();
}
