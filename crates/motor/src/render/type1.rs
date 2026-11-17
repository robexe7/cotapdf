//! Lector de fuentes Type1 (PostScript clásico): LaTeX, PDFs antiguos, Symbol,
//! ZapfDingbats... Descifrado eexec, charstrings Type1 con subrutinas, flex
//! (othersubrs 0-2), reemplazo de hints y acentos compuestos (seac).

use std::collections::HashMap;

use super::cff_tables::STANDARD_ENCODING;
use super::geom::{Matrix, Path, Pt};

pub struct Type1 {
    charstrings: Vec<Vec<u8>>,
    names: HashMap<String, usize>,
    subrs: Vec<Vec<u8>>,
    /// Codificación propia: código → nombre de glifo.
    pub encoding: Vec<Option<String>>,
    matrix: Matrix,
}

fn decrypt(data: &[u8], key: u16, skip: usize) -> Vec<u8> {
    let mut r = key;
    let mut out = Vec::with_capacity(data.len());
    for &c in data {
        out.push(c ^ (r >> 8) as u8);
        r = (c as u16)
            .wrapping_add(r)
            .wrapping_mul(52845)
            .wrapping_add(22719);
    }
    if out.len() > skip {
        out.drain(..skip);
        out
    } else {
        Vec::new()
    }
}

fn is_hex(b: u8) -> bool {
    b.is_ascii_hexdigit()
}

fn hex_decode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 2);
    let mut hi: Option<u8> = None;
    for &c in data {
        let v = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => continue,
        };
        match hi.take() {
            Some(h) => out.push(h << 4 | v),
            None => hi = Some(v),
        }
    }
    out
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    memchr::memmem::find(hay, needle)
}

/// Lee un entero en texto PostScript a partir de `pos`; devuelve (valor, siguiente posición).
fn read_int(d: &[u8], mut pos: usize) -> Option<(i64, usize)> {
    while pos < d.len() && d[pos].is_ascii_whitespace() {
        pos += 1;
    }
    let start = pos;
    if pos < d.len() && d[pos] == b'-' {
        pos += 1;
    }
    while pos < d.len() && d[pos].is_ascii_digit() {
        pos += 1;
    }
    std::str::from_utf8(&d[start..pos])
        .ok()?
        .parse()
        .ok()
        .map(|v| (v, pos))
}

/// Tras "n RD " (o "-|"): devuelve los n bytes binarios y la posición siguiente.
fn read_binary(d: &[u8], pos: usize) -> Option<(Vec<u8>, usize)> {
    let (n, mut p) = read_int(d, pos)?;
    let n = usize::try_from(n).ok()?;
    while p < d.len() && d[p].is_ascii_whitespace() {
        p += 1;
    }
    // Operador RD / -| (cualquier palabra), seguido de exactamente un espacio.
    while p < d.len() && !d[p].is_ascii_whitespace() {
        p += 1;
    }
    p += 1;
    let bytes = d.get(p..p + n)?.to_vec();
    Some((bytes, p + n))
}

impl Type1 {
    /// `data` es el programa de fuente tal como va en /FontFile (texto + parte cifrada).
    pub fn parse(data: &[u8]) -> Option<Type1> {
        // PFB con cabeceras de segmento: se quitan.
        let mut raw = Vec::new();
        let data = if data.first() == Some(&0x80) {
            let mut i = 0;
            while i + 6 <= data.len() && data[i] == 0x80 && data[i + 1] != 3 {
                let n = u32::from_le_bytes([data[i + 2], data[i + 3], data[i + 4], data[i + 5]])
                    as usize;
                raw.extend_from_slice(data.get(i + 6..i + 6 + n)?);
                i += 6 + n;
            }
            &raw[..]
        } else {
            data
        };

        let ee = find(data, b"eexec")?;
        let clear = &data[..ee];

        // FontMatrix.
        let mut matrix = Matrix::new(0.001, 0.0, 0.0, 0.001, 0.0, 0.0);
        if let Some(p) = find(clear, b"/FontMatrix") {
            let s = String::from_utf8_lossy(&clear[p..(p + 120).min(clear.len())]).into_owned();
            if let (Some(a), Some(b)) = (s.find('['), s.find(']')) {
                let v: Vec<f64> = s[a + 1..b]
                    .split_whitespace()
                    .filter_map(|x| x.parse().ok())
                    .collect();
                if v.len() == 6 {
                    matrix = Matrix::new(v[0], v[1], v[2], v[3], v[4], v[5]);
                }
            }
        }

        // Codificación propia.
        let mut encoding: Vec<Option<String>> = vec![None; 256];
        if let Some(p) = find(clear, b"/Encoding") {
            let rest = &clear[p..];
            if find(&rest[..rest.len().min(40)], b"StandardEncoding").is_some() {
                for (c, n) in STANDARD_ENCODING.iter().enumerate() {
                    if !n.is_empty() {
                        encoding[c] = Some(n.to_string());
                    }
                }
            } else {
                // "dup <código> /<nombre> put"
                let end = find(rest, b"readonly def")
                    .or_else(|| find(rest, b" def"))
                    .unwrap_or(rest.len());
                let s = String::from_utf8_lossy(&rest[..end]).into_owned();
                let toks: Vec<&str> = s.split_whitespace().collect();
                for w in toks.windows(4) {
                    if w[0] == "dup" && w[3] == "put" {
                        if let (Ok(c), Some(n)) = (w[1].parse::<usize>(), w[2].strip_prefix('/')) {
                            if c < 256 {
                                encoding[c] = Some(n.to_string());
                            }
                        }
                    }
                }
            }
        }

        // Parte cifrada (binaria o en hexadecimal).
        let mut p = ee + 5;
        while p < data.len() && data[p].is_ascii_whitespace() {
            p += 1;
        }
        let body = &data[p..];
        let enc = if body.len() >= 4 && body[..4].iter().all(|&b| is_hex(b)) {
            hex_decode(body)
        } else {
            body.to_vec()
        };
        let plain = decrypt(&enc, 55665, 4);

        let len_iv = find(&plain, b"/lenIV")
            .and_then(|p| read_int(&plain, p + 6))
            .map(|(v, _)| v)
            .unwrap_or(4);
        let cs_decrypt = |b: Vec<u8>| -> Vec<u8> {
            if len_iv < 0 {
                b
            } else {
                decrypt(&b, 4330, len_iv as usize)
            }
        };

        // Subrs: "dup i n RD <bytes> NP"
        let mut subrs: Vec<Vec<u8>> = Vec::new();
        if let Some(sp) = find(&plain, b"/Subrs") {
            let (count, mut q) = read_int(&plain, sp + 6).unwrap_or((0, sp + 6));
            subrs = vec![Vec::new(); count.clamp(0, 65535) as usize];
            for _ in 0..count.max(0) {
                let Some(dp) = find(&plain[q..], b"dup") else {
                    break;
                };
                let Some((idx, after)) = read_int(&plain, q + dp + 3) else {
                    break;
                };
                let Some((bytes, next)) = read_binary(&plain, after) else {
                    break;
                };
                if let Some(slot) = usize::try_from(idx).ok().and_then(|i| subrs.get_mut(i)) {
                    *slot = cs_decrypt(bytes);
                }
                q = next;
            }
        }

        // CharStrings: "/nombre n RD <bytes> ND"
        let cp = find(&plain, b"/CharStrings")?;
        let (_, mut q) = read_int(&plain, cp + 12).unwrap_or((0, cp + 12));
        let mut charstrings = Vec::new();
        let mut names = HashMap::new();
        loop {
            // Siguiente "/nombre" seguido de un número.
            let Some(sl) = plain[q..].iter().position(|&c| c == b'/') else {
                break;
            };
            let ns = q + sl + 1;
            let mut ne = ns;
            while ne < plain.len() && !plain[ne].is_ascii_whitespace() && plain[ne] != b'/' {
                ne += 1;
            }
            let name = String::from_utf8_lossy(&plain[ns..ne]).into_owned();
            match read_binary(&plain, ne) {
                Some((bytes, next)) => {
                    names.insert(name, charstrings.len());
                    charstrings.push(cs_decrypt(bytes));
                    q = next;
                }
                None => {
                    // "end" o fin del diccionario.
                    if find(&plain[q..(ne + 8).min(plain.len())], b"end").is_some()
                        || ne >= plain.len()
                    {
                        break;
                    }
                    q = ne;
                }
            }
            if q >= plain.len() {
                break;
            }
        }
        if charstrings.is_empty() {
            return None;
        }
        Some(Type1 {
            charstrings,
            names,
            subrs,
            encoding,
            matrix,
        })
    }

    pub fn glyph_index(&self, name: &str) -> Option<usize> {
        self.names.get(name).copied()
    }

    /// Contorno del glifo `idx` en espacio de glifo (1 = em).
    pub fn outline(&self, idx: usize) -> Path {
        self.outline_and_advance(idx).0
    }

    /// Avance horizontal del glifo en em.
    pub fn advance(&self, idx: usize) -> f64 {
        self.outline_and_advance(idx).1
    }

    fn outline_and_advance(&self, idx: usize) -> (Path, f64) {
        let mut path = Path::new();
        let mut wx = 0.0;
        if let Some(cs) = self.charstrings.get(idx) {
            let mut t = T1 {
                font: self,
                stack: Vec::new(),
                ps: Vec::new(),
                x: 0.0,
                y: 0.0,
                sbx: 0.0,
                wx: 0.0,
                open: false,
                flex: None,
                path: &mut path,
                m: self.matrix,
                offset: (0.0, 0.0),
            };
            t.run(cs, 0);
            if t.open {
                t.path.close();
            }
            wx = t.wx;
        }
        (path, wx * self.matrix.a)
    }
}

struct T1<'a> {
    font: &'a Type1,
    stack: Vec<f64>,
    /// Pila de resultados de othersubrs (para `pop`).
    ps: Vec<f64>,
    x: f64,
    y: f64,
    sbx: f64,
    /// Avance horizontal (de hsbw / sbw).
    wx: f64,
    open: bool,
    /// Puntos acumulados durante un flex.
    flex: Option<Vec<(f64, f64)>>,
    path: &'a mut Path,
    m: Matrix,
    /// Desplazamiento del acento en un seac.
    offset: (f64, f64),
}

impl T1<'_> {
    fn pt(&self, x: f64, y: f64) -> Pt {
        let (a, b) = self.m.apply(x + self.offset.0, y + self.offset.1);
        Pt::new(a as f32, b as f32)
    }

    fn move_to(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
        if self.flex.is_some() {
            return; // los puntos del flex los registra othersubr 2
        }
        if self.open {
            self.path.close();
        }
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

    fn curve_to(&mut self, d: [f64; 6]) {
        let (x1, y1) = (self.x + d[0], self.y + d[1]);
        let (x2, y2) = (x1 + d[2], y1 + d[3]);
        self.x = x2 + d[4];
        self.y = y2 + d[5];
        let (a, b, c) = (self.pt(x1, y1), self.pt(x2, y2), self.pt(self.x, self.y));
        self.path.cubic_to(a, b, c);
    }

    fn run(&mut self, cs: &[u8], depth: u32) -> bool {
        if depth > 10 {
            return true;
        }
        let font = self.font;
        let mut i = 0;
        while i < cs.len() {
            let b = cs[i];
            i += 1;
            match b {
                32..=246 => self.stack.push(b as f64 - 139.0),
                247..=250 => {
                    self.stack
                        .push((b as f64 - 247.0) * 256.0 + *cs.get(i).unwrap_or(&0) as f64 + 108.0);
                    i += 1;
                }
                251..=254 => {
                    self.stack.push(
                        -(b as f64 - 251.0) * 256.0 - *cs.get(i).unwrap_or(&0) as f64 - 108.0,
                    );
                    i += 1;
                }
                255 => {
                    let v = cs
                        .get(i..i + 4)
                        .map(|s| i32::from_be_bytes([s[0], s[1], s[2], s[3]]))
                        .unwrap_or(0);
                    self.stack.push(v as f64);
                    i += 4;
                }
                13 => {
                    // hsbw: sbx wx
                    self.sbx = self.arg(0);
                    self.wx = self.arg(1);
                    self.x = self.sbx;
                    self.y = 0.0;
                    self.stack.clear();
                }
                9 => {
                    if self.open {
                        self.path.close();
                        self.open = false;
                    }
                    self.stack.clear();
                }
                21 => {
                    let (dx, dy) = (self.arg(0), self.arg(1));
                    self.move_to(dx, dy);
                    self.stack.clear();
                }
                22 => {
                    let dx = self.arg(0);
                    self.move_to(dx, 0.0);
                    self.stack.clear();
                }
                4 => {
                    let dy = self.arg(0);
                    self.move_to(0.0, dy);
                    self.stack.clear();
                }
                5 => {
                    let (dx, dy) = (self.arg(0), self.arg(1));
                    self.line_to(dx, dy);
                    self.stack.clear();
                }
                6 => {
                    let dx = self.arg(0);
                    self.line_to(dx, 0.0);
                    self.stack.clear();
                }
                7 => {
                    let dy = self.arg(0);
                    self.line_to(0.0, dy);
                    self.stack.clear();
                }
                8 => {
                    let d = [
                        self.arg(0),
                        self.arg(1),
                        self.arg(2),
                        self.arg(3),
                        self.arg(4),
                        self.arg(5),
                    ];
                    self.curve_to(d);
                    self.stack.clear();
                }
                30 => {
                    let d = [0.0, self.arg(0), self.arg(1), self.arg(2), self.arg(3), 0.0];
                    self.curve_to(d);
                    self.stack.clear();
                }
                31 => {
                    let d = [self.arg(0), 0.0, self.arg(1), self.arg(2), 0.0, self.arg(3)];
                    self.curve_to(d);
                    self.stack.clear();
                }
                1 | 3 => self.stack.clear(),
                10 => {
                    let idx = self.stack.pop().unwrap_or(-1.0);
                    if let Some(sub) = usize::try_from(idx as i64)
                        .ok()
                        .and_then(|k| font.subrs.get(k))
                    {
                        if !self.run(sub, depth + 1) {
                            return false;
                        }
                    }
                }
                11 => return true,
                14 => return false,
                12 => {
                    let op = *cs.get(i).unwrap_or(&0);
                    i += 1;
                    match op {
                        0 | 1 | 2 => self.stack.clear(),
                        6 => {
                            // seac: asb adx ady bchar achar
                            let (asb, adx, ady) = (self.arg(0), self.arg(1), self.arg(2));
                            let (bc, ac) = (self.arg(3) as usize, self.arg(4) as usize);
                            self.stack.clear();
                            self.seac(asb, adx, ady, bc, ac);
                            return false;
                        }
                        7 => {
                            // sbw: sbx sby wx wy
                            self.sbx = self.arg(0);
                            self.wx = self.arg(2);
                            self.x = self.sbx;
                            self.y = self.arg(1);
                            self.stack.clear();
                        }
                        12 => {
                            let b = self.stack.pop().unwrap_or(1.0);
                            let a = self.stack.pop().unwrap_or(0.0);
                            self.stack.push(if b != 0.0 { a / b } else { 0.0 });
                        }
                        16 => self.othersubr(),
                        17 => {
                            let v = self.ps.pop().unwrap_or(0.0);
                            self.stack.push(v);
                        }
                        33 => {
                            // setcurrentpoint
                            self.x = self.arg(0);
                            self.y = self.arg(1);
                            self.stack.clear();
                        }
                        _ => self.stack.clear(),
                    }
                }
                _ => self.stack.clear(),
            }
        }
        true
    }

    fn arg(&self, k: usize) -> f64 {
        self.stack.get(k).copied().unwrap_or(0.0)
    }

    fn othersubr(&mut self) {
        let num = self.stack.pop().unwrap_or(0.0) as i64;
        let n = (self.stack.pop().unwrap_or(0.0) as usize).min(self.stack.len());
        let args: Vec<f64> = self.stack.split_off(self.stack.len() - n);
        match num {
            1 => self.flex = Some(Vec::new()),
            2 => {
                let (x, y) = (self.x, self.y);
                if let Some(f) = &mut self.flex {
                    f.push((x, y));
                }
            }
            0 => {
                // Fin del flex: 7 puntos (el primero es el de referencia).
                if let Some(f) = self.flex.take() {
                    if f.len() >= 7 {
                        if self.open {
                            // seguimos en el mismo subtrazado
                        }
                        let p: Vec<Pt> = f.iter().map(|&(x, y)| self.pt(x, y)).collect();
                        self.path.cubic_to(p[1], p[2], p[3]);
                        self.path.cubic_to(p[4], p[5], p[6]);
                        self.x = f[6].0;
                        self.y = f[6].1;
                    }
                }
                // Devuelve x, y para los "pop pop setcurrentpoint" que siguen.
                if args.len() >= 3 {
                    self.ps.push(args[2]);
                    self.ps.push(args[1]);
                }
            }
            3 => self.ps.push(3.0),
            _ => {
                for v in args.into_iter().rev() {
                    self.ps.push(v);
                }
            }
        }
    }

    fn seac(&mut self, asb: f64, adx: f64, ady: f64, bc: usize, ac: usize) {
        let font = self.font;
        let idx = |c: usize| STANDARD_ENCODING.get(c).and_then(|n| font.glyph_index(n));
        if self.open {
            self.path.close();
            self.open = false;
        }
        for (g, off) in [(idx(bc), (0.0, 0.0)), (idx(ac), (adx - asb, ady))] {
            let Some(g) = g else { continue };
            let mut t = T1 {
                font,
                stack: Vec::new(),
                ps: Vec::new(),
                x: 0.0,
                y: 0.0,
                sbx: 0.0,
                wx: 0.0,
                open: false,
                flex: None,
                path: &mut *self.path,
                m: self.m,
                offset: (self.offset.0 + off.0, self.offset.1 + off.1),
            };
            t.run(&font.charstrings[g], 1);
            if t.open {
                t.path.close();
            }
        }
    }
}
