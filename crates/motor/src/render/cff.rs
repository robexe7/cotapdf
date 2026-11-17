//! Lector de fuentes CFF (Compact Font Format) con intérprete de charstrings
//! Type 2. Es el formato de Adobe: PDFs de InDesign/Illustrator/Acrobat, muchos
//! CAD, y el contenido de las fuentes OpenType ".otf". Soporta fuentes por nombre
//! y fuentes CID (chino, japonés, coreano).

use std::collections::HashMap;

use super::cff_tables::{STANDARD_ENCODING, STANDARD_STRINGS};
use super::geom::{Matrix, Path, Pt};

type Range = (usize, usize);

fn u8_at(d: &[u8], o: usize) -> usize {
    d.get(o).copied().unwrap_or(0) as usize
}

fn u16_at(d: &[u8], o: usize) -> usize {
    (u8_at(d, o) << 8) | u8_at(d, o + 1)
}

fn offset(d: &[u8], o: usize, size: usize) -> usize {
    (0..size).fold(0, |acc, i| (acc << 8) | u8_at(d, o + i))
}

/// Lee un INDEX: devuelve los rangos de sus elementos y dónde termina.
fn read_index(d: &[u8], pos: usize) -> Option<(Vec<Range>, usize)> {
    let count = u16_at(d, pos);
    if count == 0 {
        return Some((Vec::new(), pos + 2));
    }
    let off_size = u8_at(d, pos + 2);
    if !(1..=4).contains(&off_size) {
        return None;
    }
    let offs = pos + 3;
    let base = offs + (count + 1) * off_size - 1;
    let mut items = Vec::with_capacity(count);
    let mut prev = offset(d, offs, off_size);
    for i in 1..=count {
        let cur = offset(d, offs + i * off_size, off_size);
        let (s, e) = (base + prev, base + cur);
        if e < s || e > d.len() {
            return None;
        }
        items.push((s, e));
        prev = cur;
    }
    Some((items, base + prev))
}

/// Lee un DICT: operador → operandos. Los operadores con escape (12 x) son 1200 + x.
fn parse_dict(d: &[u8]) -> HashMap<u16, Vec<f64>> {
    let mut out = HashMap::new();
    let mut ops: Vec<f64> = Vec::new();
    let mut i = 0;
    while i < d.len() {
        let b = d[i];
        match b {
            0..=21 => {
                let op = if b == 12 {
                    i += 1;
                    1200 + u8_at(d, i) as u16
                } else {
                    b as u16
                };
                out.insert(op, std::mem::take(&mut ops));
                i += 1;
            }
            28 => {
                ops.push(i16::from_be_bytes([u8_at(d, i + 1) as u8, u8_at(d, i + 2) as u8]) as f64);
                i += 3;
            }
            29 => {
                let v = i32::from_be_bytes([
                    u8_at(d, i + 1) as u8,
                    u8_at(d, i + 2) as u8,
                    u8_at(d, i + 3) as u8,
                    u8_at(d, i + 4) as u8,
                ]);
                ops.push(v as f64);
                i += 5;
            }
            30 => {
                // Real en nibbles.
                let mut s = String::new();
                i += 1;
                'real: while i < d.len() {
                    for nib in [d[i] >> 4, d[i] & 15] {
                        match nib {
                            0..=9 => s.push((b'0' + nib) as char),
                            0xA => s.push('.'),
                            0xB => s.push('E'),
                            0xC => s.push_str("E-"),
                            0xE => s.push('-'),
                            0xF => {
                                i += 1;
                                break 'real;
                            }
                            _ => {}
                        }
                    }
                    i += 1;
                }
                ops.push(s.parse().unwrap_or(0.0));
            }
            32..=246 => {
                ops.push(b as f64 - 139.0);
                i += 1;
            }
            247..=250 => {
                ops.push(((b as f64 - 247.0) * 256.0) + u8_at(d, i + 1) as f64 + 108.0);
                i += 2;
            }
            251..=254 => {
                ops.push(-((b as f64 - 251.0) * 256.0) - u8_at(d, i + 1) as f64 - 108.0);
                i += 2;
            }
            _ => i += 1,
        }
    }
    out
}

struct Private {
    subrs: Vec<Range>,
    default_width: f64,
    nominal_width: f64,
}

fn read_private(data: &[u8], size_off: Option<&Vec<f64>>) -> Private {
    let mut pr = Private {
        subrs: Vec::new(),
        default_width: 0.0,
        nominal_width: 0.0,
    };
    if let Some(v) = size_off {
        if v.len() >= 2 {
            let (size, off) = (v[0].max(0.0) as usize, v[1].max(0.0) as usize);
            if let Some(pd) = data.get(off..off.saturating_add(size)) {
                let p = parse_dict(pd);
                if let Some(s) = p.get(&19).and_then(|v| v.first()) {
                    if let Some((idx, _)) = read_index(data, off + *s as usize) {
                        pr.subrs = idx;
                    }
                }
                pr.default_width = p.get(&20).and_then(|v| v.first()).copied().unwrap_or(0.0);
                pr.nominal_width = p.get(&21).and_then(|v| v.first()).copied().unwrap_or(0.0);
            }
        }
    }
    pr
}

fn matrix_of(v: Option<&Vec<f64>>) -> Option<Matrix> {
    let v = v?;
    (v.len() >= 6).then(|| Matrix::new(v[0], v[1], v[2], v[3], v[4], v[5]))
}

pub struct Cff {
    data: Vec<u8>,
    charstrings: Vec<Range>,
    gsubrs: Vec<Range>,
    privates: Vec<Private>,
    /// glifo → índice de FD (fuentes CID).
    fd_select: Vec<u8>,
    matrices: Vec<Matrix>,
    pub is_cid: bool,
    /// Nombre de glifo → glifo (fuentes por nombre).
    names: HashMap<String, u16>,
    /// CID → glifo (fuentes CID).
    cids: HashMap<u16, u16>,
    /// Codificación propia de la fuente: código → glifo.
    pub encoding: [u16; 256],
}

impl Cff {
    pub fn parse(data: Vec<u8>) -> Option<Cff> {
        let d = &data;
        let hdr = u8_at(d, 2);
        let (_names, p) = read_index(d, hdr)?;
        let (tops, p) = read_index(d, p)?;
        let (strings, p) = read_index(d, p)?;
        let (gsubrs, _) = read_index(d, p)?;
        let &(ts, te) = tops.first()?;
        let top = parse_dict(&d[ts..te]);

        let cs_off = *top.get(&17)?.first()? as usize;
        let (charstrings, _) = read_index(d, cs_off)?;
        let n = charstrings.len();
        let is_cid = top.contains_key(&1230);
        let top_matrix =
            matrix_of(top.get(&1207)).unwrap_or(Matrix::new(0.001, 0.0, 0.0, 0.001, 0.0, 0.0));

        // Charset: glifo → SID (o CID).
        let mut charset: Vec<u16> = (0..n as u16).collect();
        let cs = top.get(&15).and_then(|v| v.first()).copied().unwrap_or(0.0) as usize;
        if cs > 2 {
            let fmt = u8_at(d, cs);
            let mut p = cs + 1;
            let mut gid = 1usize;
            while gid < n && p < d.len() {
                match fmt {
                    0 => {
                        charset[gid] = u16_at(d, p) as u16;
                        p += 2;
                        gid += 1;
                    }
                    1 | 2 => {
                        let first = u16_at(d, p);
                        let left = if fmt == 1 {
                            u8_at(d, p + 2)
                        } else {
                            u16_at(d, p + 2)
                        };
                        p += if fmt == 1 { 3 } else { 4 };
                        for k in 0..=left {
                            if gid >= n {
                                break;
                            }
                            charset[gid] = (first + k) as u16;
                            gid += 1;
                        }
                    }
                    _ => break,
                }
            }
        }

        let sid_name = |sid: u16| -> Option<String> {
            let sid = sid as usize;
            if sid < STANDARD_STRINGS.len() {
                Some(STANDARD_STRINGS[sid].to_string())
            } else {
                let &(s, e) = strings.get(sid - STANDARD_STRINGS.len())?;
                Some(String::from_utf8_lossy(&d[s..e]).into_owned())
            }
        };

        let mut names = HashMap::new();
        let mut cids = HashMap::new();
        let mut privates = Vec::new();
        let mut fd_select = Vec::new();
        let mut matrices = Vec::new();
        if is_cid {
            for (gid, &cid) in charset.iter().enumerate() {
                cids.entry(cid).or_insert(gid as u16);
            }
            if let Some(fda) = top.get(&1236).and_then(|v| v.first()) {
                if let Some((fds, _)) = read_index(d, *fda as usize) {
                    for (s, e) in fds {
                        let fd = parse_dict(&d[s..e]);
                        privates.push(read_private(d, fd.get(&18)));
                        // La matriz de cada FD sustituye a la general si la trae.
                        matrices.push(
                            matrix_of(fd.get(&1207))
                                .map(|m| {
                                    if top.contains_key(&1207) {
                                        m.then(&top_matrix)
                                    } else {
                                        m
                                    }
                                })
                                .unwrap_or(top_matrix),
                        );
                    }
                }
            }
            if let Some(fs) = top.get(&1237).and_then(|v| v.first()) {
                let fs = *fs as usize;
                fd_select = vec![0u8; n];
                match u8_at(d, fs) {
                    0 => {
                        for (g, v) in fd_select.iter_mut().enumerate() {
                            *v = u8_at(d, fs + 1 + g) as u8;
                        }
                    }
                    3 => {
                        let nr = u16_at(d, fs + 1);
                        for r in 0..nr {
                            let o = fs + 3 + r * 3;
                            let first = u16_at(d, o);
                            let fd = u8_at(d, o + 2) as u8;
                            let end = u16_at(d, o + 3).min(n);
                            for g in first..end {
                                fd_select[g] = fd;
                            }
                        }
                    }
                    _ => {}
                }
            }
        } else {
            for (gid, &sid) in charset.iter().enumerate() {
                if let Some(name) = sid_name(sid) {
                    names.entry(name).or_insert(gid as u16);
                }
            }
            privates.push(read_private(d, top.get(&18)));
            matrices.push(top_matrix);
        }
        if privates.is_empty() {
            privates.push(read_private(d, None));
            matrices.push(top_matrix);
        }

        // Codificación propia (solo fuentes por nombre).
        let mut encoding = [0u16; 256];
        if !is_cid {
            let enc = top.get(&16).and_then(|v| v.first()).copied().unwrap_or(0.0) as usize;
            if enc <= 1 {
                for (code, name) in STANDARD_ENCODING.iter().enumerate() {
                    if let Some(&g) = names.get(*name) {
                        encoding[code] = g;
                    }
                }
            } else {
                let fmt = u8_at(d, enc);
                let mut p = enc + 1;
                match fmt & 0x7F {
                    0 => {
                        let nc = u8_at(d, p);
                        p += 1;
                        for g in 1..=nc {
                            encoding[u8_at(d, p)] = g as u16;
                            p += 1;
                        }
                    }
                    1 => {
                        let nr = u8_at(d, p);
                        p += 1;
                        let mut g = 1u16;
                        for _ in 0..nr {
                            let first = u8_at(d, p);
                            let left = u8_at(d, p + 1);
                            p += 2;
                            for k in 0..=left {
                                if first + k < 256 {
                                    encoding[first + k] = g;
                                }
                                g += 1;
                            }
                        }
                    }
                    _ => {}
                }
                if fmt & 0x80 != 0 {
                    let ns = u8_at(d, p);
                    p += 1;
                    for _ in 0..ns {
                        let code = u8_at(d, p);
                        let sid = u16_at(d, p + 1) as u16;
                        p += 3;
                        if let Some(&g) = sid_name(sid).and_then(|nm| names.get(&nm)) {
                            encoding[code] = g;
                        }
                    }
                }
            }
        }

        Some(Cff {
            data,
            charstrings,
            gsubrs,
            privates,
            fd_select,
            matrices,
            is_cid,
            names,
            cids,
            encoding,
        })
    }

    pub fn num_glyphs(&self) -> usize {
        self.charstrings.len()
    }

    pub fn gid_for_name(&self, name: &str) -> Option<u16> {
        self.names.get(name).copied()
    }

    pub fn gid_for_cid(&self, cid: u32) -> Option<u16> {
        if self.is_cid {
            self.cids.get(&(cid as u16)).copied()
        } else {
            ((cid as usize) < self.charstrings.len()).then_some(cid as u16)
        }
    }

    /// Contorno del glifo en espacio de glifo (con la FontMatrix aplicada: 1 = em).
    pub fn outline(&self, gid: u16) -> Path {
        self.outline_and_advance(gid).0
    }

    /// Avance horizontal del glifo en em.
    pub fn advance(&self, gid: u16) -> f64 {
        self.outline_and_advance(gid).1
    }

    fn outline_and_advance(&self, gid: u16) -> (Path, f64) {
        let mut path = Path::new();
        let g = gid as usize;
        let Some(&(s, e)) = self.charstrings.get(g) else {
            return (path, 0.0);
        };
        let fd = self.fd_select.get(g).copied().unwrap_or(0) as usize;
        let fd = fd.min(self.privates.len() - 1);
        let m = self.matrices[fd];
        let pr = &self.privates[fd];
        let mut cx = T2 {
            cff: self,
            subrs: &pr.subrs,
            stack: Vec::with_capacity(48),
            x: 0.0,
            y: 0.0,
            stems: 0,
            width_done: false,
            width: None,
            open: false,
            path: &mut path,
            m,
            transient: [0.0; 32],
        };
        cx.run(&self.data[s..e], 0);
        if cx.open {
            cx.path.close();
        }
        let w = match cx.width {
            Some(w) => pr.nominal_width + w,
            None => pr.default_width,
        };
        (path, w * m.a)
    }
}

fn bias(n: usize) -> i64 {
    if n < 1240 {
        107
    } else if n < 33900 {
        1131
    } else {
        32768
    }
}

/// Intérprete de charstrings Type 2.
struct T2<'a> {
    cff: &'a Cff,
    subrs: &'a [Range],
    stack: Vec<f64>,
    x: f64,
    y: f64,
    stems: usize,
    width_done: bool,
    /// Ancho explícito del glifo (si el charstring lo lleva).
    width: Option<f64>,
    open: bool,
    path: &'a mut Path,
    m: Matrix,
    transient: [f64; 32],
}

impl T2<'_> {
    fn pt(&self, x: f64, y: f64) -> Pt {
        let (a, b) = self.m.apply(x, y);
        Pt::new(a as f32, b as f32)
    }

    fn move_to(&mut self, dx: f64, dy: f64) {
        if self.open {
            self.path.close();
        }
        self.x += dx;
        self.y += dy;
        let p = self.pt(self.x, self.y);
        self.path.move_to(p);
        self.open = true;
    }

    fn line_to(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
        let p = self.pt(self.x, self.y);
        self.path.line_to(p);
    }

    #[allow(clippy::too_many_arguments)]
    fn curve_to(&mut self, dx1: f64, dy1: f64, dx2: f64, dy2: f64, dx3: f64, dy3: f64) {
        let (x1, y1) = (self.x + dx1, self.y + dy1);
        let (x2, y2) = (x1 + dx2, y1 + dy2);
        self.x = x2 + dx3;
        self.y = y2 + dy3;
        let (a, b, c) = (self.pt(x1, y1), self.pt(x2, y2), self.pt(self.x, self.y));
        self.path.cubic_to(a, b, c);
    }

    /// El primer operador que limpia la pila puede llevar delante el ancho.
    fn take_width(&mut self, expected_even: bool, expected: usize) {
        if self.width_done {
            return;
        }
        self.width_done = true;
        let n = self.stack.len();
        let has = if expected_even {
            n % 2 == 1
        } else {
            n > expected
        };
        if has && n > 0 {
            self.width = Some(self.stack.remove(0));
        }
    }

    fn run(&mut self, cs: &[u8], depth: u32) -> bool {
        if depth > 10 {
            return true;
        }
        let mut i = 0;
        while i < cs.len() {
            let b = cs[i];
            i += 1;
            match b {
                32..=246 => self.stack.push(b as f64 - 139.0),
                247..=250 => {
                    let v = (b as f64 - 247.0) * 256.0 + u8_at(cs, i) as f64 + 108.0;
                    i += 1;
                    self.stack.push(v);
                }
                251..=254 => {
                    let v = -(b as f64 - 251.0) * 256.0 - u8_at(cs, i) as f64 - 108.0;
                    i += 1;
                    self.stack.push(v);
                }
                28 => {
                    let v = i16::from_be_bytes([u8_at(cs, i) as u8, u8_at(cs, i + 1) as u8]);
                    i += 2;
                    self.stack.push(v as f64);
                }
                255 => {
                    let v = i32::from_be_bytes([
                        u8_at(cs, i) as u8,
                        u8_at(cs, i + 1) as u8,
                        u8_at(cs, i + 2) as u8,
                        u8_at(cs, i + 3) as u8,
                    ]);
                    i += 4;
                    self.stack.push(v as f64 / 65536.0);
                }
                1 | 3 | 18 | 23 => {
                    self.take_width(true, 0);
                    self.stems += self.stack.len() / 2;
                    self.stack.clear();
                }
                19 | 20 => {
                    self.take_width(true, 0);
                    self.stems += self.stack.len() / 2;
                    self.stack.clear();
                    i += self.stems.div_ceil(8);
                }
                21 => {
                    self.take_width(false, 2);
                    let (dx, dy) = (self.arg(0), self.arg(1));
                    self.move_to(dx, dy);
                    self.stack.clear();
                }
                22 => {
                    self.take_width(false, 1);
                    let dx = self.arg(0);
                    self.move_to(dx, 0.0);
                    self.stack.clear();
                }
                4 => {
                    self.take_width(false, 1);
                    let dy = self.arg(0);
                    self.move_to(0.0, dy);
                    self.stack.clear();
                }
                5 => {
                    let s = std::mem::take(&mut self.stack);
                    for c in s.chunks_exact(2) {
                        self.line_to(c[0], c[1]);
                    }
                }
                6 | 7 => {
                    let s = std::mem::take(&mut self.stack);
                    let mut horiz = b == 6;
                    for &v in &s {
                        if horiz {
                            self.line_to(v, 0.0);
                        } else {
                            self.line_to(0.0, v);
                        }
                        horiz = !horiz;
                    }
                }
                8 => {
                    let s = std::mem::take(&mut self.stack);
                    for c in s.chunks_exact(6) {
                        self.curve_to(c[0], c[1], c[2], c[3], c[4], c[5]);
                    }
                }
                24 => {
                    // rcurveline
                    let s = std::mem::take(&mut self.stack);
                    let n = s.len();
                    if n >= 8 {
                        let curves = (n - 2) / 6;
                        for c in s[..curves * 6].chunks_exact(6) {
                            self.curve_to(c[0], c[1], c[2], c[3], c[4], c[5]);
                        }
                        self.line_to(s[n - 2], s[n - 1]);
                    }
                }
                25 => {
                    // rlinecurve
                    let s = std::mem::take(&mut self.stack);
                    let n = s.len();
                    if n >= 8 {
                        let lines = (n - 6) / 2;
                        for c in s[..lines * 2].chunks_exact(2) {
                            self.line_to(c[0], c[1]);
                        }
                        let c = &s[n - 6..];
                        self.curve_to(c[0], c[1], c[2], c[3], c[4], c[5]);
                    }
                }
                26 => {
                    // vvcurveto
                    let mut s = std::mem::take(&mut self.stack);
                    let mut dx1 = 0.0;
                    if s.len() % 2 == 1 {
                        dx1 = s.remove(0);
                    }
                    for c in s.chunks_exact(4) {
                        self.curve_to(dx1, c[0], c[1], c[2], 0.0, c[3]);
                        dx1 = 0.0;
                    }
                }
                27 => {
                    // hhcurveto
                    let mut s = std::mem::take(&mut self.stack);
                    let mut dy1 = 0.0;
                    if s.len() % 2 == 1 {
                        dy1 = s.remove(0);
                    }
                    for c in s.chunks_exact(4) {
                        self.curve_to(c[0], dy1, c[1], c[2], c[3], 0.0);
                        dy1 = 0.0;
                    }
                }
                30 | 31 => {
                    // vhcurveto / hvcurveto
                    let s = std::mem::take(&mut self.stack);
                    let mut horiz = b == 31;
                    let mut k = 0;
                    while k + 4 <= s.len() {
                        let last = k + 4 == s.len() - 1;
                        let extra = if last { s[k + 4] } else { 0.0 };
                        if horiz {
                            self.curve_to(s[k], 0.0, s[k + 1], s[k + 2], extra, s[k + 3]);
                        } else {
                            self.curve_to(0.0, s[k], s[k + 1], s[k + 2], s[k + 3], extra);
                        }
                        horiz = !horiz;
                        k += 4;
                    }
                }
                10 | 29 => {
                    let Some(idx) = self.stack.pop() else {
                        continue;
                    };
                    let (subrs, gl) = if b == 10 {
                        (self.subrs, false)
                    } else {
                        (&self.cff.gsubrs[..], true)
                    };
                    let k = idx as i64 + bias(subrs.len());
                    let _ = gl;
                    if let Some(&(s, e)) = usize::try_from(k).ok().and_then(|k| subrs.get(k)) {
                        let data: &[u8] = &self.cff.data;
                        // SAFETY de préstamo: los charstrings viven en `cff.data`.
                        let sub = &data[s..e];
                        if !self.run(sub, depth + 1) {
                            return false;
                        }
                    }
                }
                11 => return true,
                14 => {
                    // endchar (con 4 argumentos: acento compuesto estilo seac).
                    self.take_width(false, 0);
                    if self.stack.len() >= 4 {
                        let n = self.stack.len();
                        let (adx, ady) = (self.stack[n - 4], self.stack[n - 3]);
                        let (bchar, achar) =
                            (self.stack[n - 2] as usize, self.stack[n - 1] as usize);
                        self.seac(adx, ady, bchar, achar);
                    }
                    self.stack.clear();
                    return false;
                }
                12 => {
                    let op = u8_at(cs, i);
                    i += 1;
                    self.escape(op as u8);
                }
                _ => self.stack.clear(),
            }
            if self.stack.len() > 96 {
                self.stack.clear();
            }
        }
        true
    }

    fn arg(&self, k: usize) -> f64 {
        self.stack.get(k).copied().unwrap_or(0.0)
    }

    fn seac(&mut self, adx: f64, ady: f64, bchar: usize, achar: usize) {
        let gid = |c: usize| {
            STANDARD_ENCODING
                .get(c)
                .and_then(|n| self.cff.gid_for_name(n))
        };
        let (Some(bg), Some(ag)) = (gid(bchar), gid(achar)) else {
            return;
        };
        let m = self.m;
        for (g, off) in [(bg, (0.0, 0.0)), (ag, (adx, ady))] {
            let sub = self.cff.outline(g);
            let mut inv = m.invert().unwrap_or(Matrix::IDENTITY);
            inv = inv.then(&Matrix::translate(off.0, off.1)).then(&m);
            let moved = sub.transform(&inv);
            self.path.segs.extend(moved.segs);
        }
        self.open = false;
    }

    fn escape(&mut self, op: u8) {
        let s = &mut self.stack;
        let pop = |s: &mut Vec<f64>| s.pop().unwrap_or(0.0);
        match op {
            35 => {
                // flex
                let a = std::mem::take(s);
                if a.len() >= 12 {
                    self.curve_to(a[0], a[1], a[2], a[3], a[4], a[5]);
                    self.curve_to(a[6], a[7], a[8], a[9], a[10], a[11]);
                }
            }
            34 => {
                // hflex
                let a = std::mem::take(s);
                if a.len() >= 7 {
                    self.curve_to(a[0], 0.0, a[1], a[2], a[3], 0.0);
                    self.curve_to(a[4], 0.0, a[5], -a[2], a[6], 0.0);
                }
            }
            36 => {
                // hflex1
                let a = std::mem::take(s);
                if a.len() >= 9 {
                    let y0 = self.y;
                    self.curve_to(a[0], a[1], a[2], a[3], a[4], 0.0);
                    let dy = y0 - (self.y + a[7]);
                    self.curve_to(a[5], 0.0, a[6], a[7], a[8], dy);
                }
            }
            37 => {
                // flex1
                let a = std::mem::take(s);
                if a.len() >= 11 {
                    let (x0, y0) = (self.x, self.y);
                    let dx: f64 = a[0] + a[2] + a[4] + a[6] + a[8];
                    let dy: f64 = a[1] + a[3] + a[5] + a[7] + a[9];
                    let (l, last) = if dx.abs() > dy.abs() {
                        (true, a[10])
                    } else {
                        (false, a[10])
                    };
                    self.curve_to(a[0], a[1], a[2], a[3], a[4], a[5]);
                    let (ex, ey) = if l {
                        (
                            x0 + dx + last - self.x - a[6] - a[8],
                            y0 - self.y - a[7] - a[9],
                        )
                    } else {
                        (
                            x0 - self.x - a[6] - a[8],
                            y0 + dy + last - self.y - a[7] - a[9],
                        )
                    };
                    self.curve_to(a[6], a[7], a[8], a[9], ex, ey);
                }
            }
            // Aritmética (poco usada, pero hay fuentes que la emplean).
            3 => {
                let (b, a) = (pop(s), pop(s));
                s.push((a != 0.0 && b != 0.0) as u8 as f64);
            }
            4 => {
                let (b, a) = (pop(s), pop(s));
                s.push((a != 0.0 || b != 0.0) as u8 as f64);
            }
            5 => {
                let a = pop(s);
                s.push((a == 0.0) as u8 as f64);
            }
            9 => {
                let a = pop(s);
                s.push(a.abs());
            }
            10 => {
                let (b, a) = (pop(s), pop(s));
                s.push(a + b);
            }
            11 => {
                let (b, a) = (pop(s), pop(s));
                s.push(a - b);
            }
            12 => {
                let (b, a) = (pop(s), pop(s));
                s.push(if b != 0.0 { a / b } else { 0.0 });
            }
            14 => {
                let a = pop(s);
                s.push(-a);
            }
            15 => {
                let (b, a) = (pop(s), pop(s));
                s.push((a == b) as u8 as f64);
            }
            18 => {
                pop(s);
            }
            20 => {
                let (i, v) = (pop(s) as usize, pop(s));
                if i < 32 {
                    self.transient[i] = v;
                }
            }
            21 => {
                let i = pop(s) as usize;
                s.push(self.transient.get(i).copied().unwrap_or(0.0));
            }
            22 => {
                let (v2, v1, s2, s1) = (pop(s), pop(s), pop(s), pop(s));
                s.push(if s1 <= s2 { v1 } else { v2 });
            }
            23 => s.push(0.5),
            24 => {
                let (b, a) = (pop(s), pop(s));
                s.push(a * b);
            }
            26 => {
                let a = pop(s);
                s.push(a.max(0.0).sqrt());
            }
            27 => {
                let a = pop(s);
                s.push(a);
                s.push(a);
            }
            28 => {
                let (b, a) = (pop(s), pop(s));
                s.push(b);
                s.push(a);
            }
            29 => {
                let i = pop(s);
                let n = s.len();
                let i = if i < 0.0 { 0 } else { i as usize };
                let v = if i < n { s[n - 1 - i] } else { 0.0 };
                s.push(v);
            }
            30 => {
                let (j, n) = (pop(s) as i64, pop(s) as usize);
                let len = s.len();
                if n > 0 && n <= len {
                    let part = &mut s[len - n..];
                    let j = j.rem_euclid(n as i64) as usize;
                    part.rotate_right(j);
                }
            }
            _ => s.clear(),
        }
    }
}
