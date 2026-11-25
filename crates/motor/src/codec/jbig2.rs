//! Decodificador JBIG2 (ITU-T T.88), el formato de los escaneos en blanco y
//! negro modernos: comprime el texto guardando cada letra distinta una sola
//! vez (diccionario de símbolos) y colocándola donde aparece.
//!
//! Soporta lo que se encuentra en PDFs reales: regiones genéricas (aritmética
//! y MMR, plantillas 0-3, predicción típica), regiones de refinamiento,
//! diccionarios de símbolos y regiones de texto (aritméticos y Huffman, con
//! refinamiento y agregación), diccionarios de patrones y regiones de
//! semitono, tablas Huffman estándar y propias, y páginas por franjas.
//!
//! Salida: la página empaquetada a 1 bit por píxel con 0 = negro, que es lo
//! que entrega el filtro `/JBIG2Decode` de PDF.

use std::collections::HashMap;
use std::sync::Arc;

use super::ccitt;

type R<T> = std::result::Result<T, String>;

fn err<T>(m: &str) -> R<T> {
    Err(format!("JBIG2: {m}"))
}

// ----------------------------------------------------------------------
// Mapas de bits (1 byte por píxel: 0 blanco, 1 negro)
// ----------------------------------------------------------------------

#[derive(Clone)]
pub struct Bitmap {
    pub w: usize,
    pub h: usize,
    pub d: Vec<u8>,
}

/// Píxeles máximos de un mapa de bits: lo que pida más es un fichero dañado.
const MAX_BITMAP: usize = 1 << 30;

/// Reserva inicial prudente para listas cuyo tamaño viene del fichero
/// (si el número es falso, la lista crece solo con lo que de verdad se lee).
fn cap(n: usize) -> usize {
    n.min(1 << 16)
}

impl Bitmap {
    fn new(w: usize, h: usize, v: u8) -> R<Bitmap> {
        if w.saturating_mul(h) > MAX_BITMAP {
            return err("mapa de bits demasiado grande");
        }
        Ok(Bitmap {
            w,
            h,
            d: vec![v; w * h],
        })
    }

    #[inline]
    fn get(&self, x: isize, y: isize) -> u8 {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h {
            0
        } else {
            self.d[y as usize * self.w + x as usize]
        }
    }

    /// Combina `src` en (x, y) con el operador: 0 OR, 1 AND, 2 XOR, 3 XNOR, 4 REPLACE.
    fn compose(&mut self, src: &Bitmap, x: i64, y: i64, op: u8) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + src.w as i64).min(self.w as i64);
        let y1 = (y + src.h as i64).min(self.h as i64);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for dy in y0..y1 {
            let sy = (dy - y) as usize;
            let srow = &src.d[sy * src.w..(sy + 1) * src.w];
            let drow = &mut self.d[dy as usize * self.w..(dy as usize + 1) * self.w];
            for dx in x0..x1 {
                let s = srow[(dx - x) as usize];
                let d = &mut drow[dx as usize];
                *d = match op {
                    0 => *d | s,
                    1 => *d & s,
                    2 => *d ^ s,
                    3 => 1 ^ (*d ^ s),
                    _ => s,
                };
            }
        }
    }

    fn crop(&self, x: usize, y: usize, w: usize, h: usize) -> Bitmap {
        if w.saturating_mul(h) > MAX_BITMAP {
            return Bitmap { w: 0, h: 0, d: Vec::new() };
        }
        let mut out = Bitmap {
            w,
            h,
            d: vec![0; w * h],
        };
        for row in 0..h {
            for col in 0..w {
                out.d[row * w + col] = self.get((x + col) as isize, (y + row) as isize);
            }
        }
        out
    }

    fn from_packed(packed: &[u8], w: usize, h: usize) -> Bitmap {
        if w.saturating_mul(h) > MAX_BITMAP {
            return Bitmap { w: 0, h: 0, d: Vec::new() };
        }
        let stride = w.div_ceil(8);
        let mut d = vec![0u8; w * h];
        for y in 0..h {
            for x in 0..w {
                let byte = packed.get(y * stride + x / 8).copied().unwrap_or(0);
                d[y * w + x] = (byte >> (7 - (x % 8))) & 1;
            }
        }
        Bitmap { w, h, d }
    }

    /// Empaquetado PDF: 0 = negro.
    fn to_pdf(&self) -> Vec<u8> {
        let stride = self.w.div_ceil(8);
        let mut out = vec![0xFFu8; stride * self.h];
        for y in 0..self.h {
            let row = &self.d[y * self.w..(y + 1) * self.w];
            let o = &mut out[y * stride..(y + 1) * stride];
            for (x, &v) in row.iter().enumerate() {
                if v != 0 {
                    o[x / 8] &= !(0x80 >> (x % 8));
                }
            }
        }
        out
    }
}

// ----------------------------------------------------------------------
// Decodificador aritmético MQ (anexo E)
// ----------------------------------------------------------------------

/// (Qe, NMPS, NLPS, SWITCH)
const QE: [(u32, u8, u8, u8); 47] = [
    (0x5601, 1, 1, 1), (0x3401, 2, 6, 0), (0x1801, 3, 9, 0), (0x0AC1, 4, 12, 0),
    (0x0521, 5, 29, 0), (0x0221, 38, 33, 0), (0x5601, 7, 6, 1), (0x5401, 8, 14, 0),
    (0x4801, 9, 14, 0), (0x3801, 10, 14, 0), (0x3001, 11, 17, 0), (0x2401, 12, 18, 0),
    (0x1C01, 13, 20, 0), (0x1601, 29, 21, 0), (0x5601, 15, 14, 1), (0x5401, 16, 14, 0),
    (0x5101, 17, 15, 0), (0x4801, 18, 16, 0), (0x3801, 19, 17, 0), (0x3401, 20, 18, 0),
    (0x3001, 21, 19, 0), (0x2801, 22, 19, 0), (0x2401, 23, 20, 0), (0x2201, 24, 21, 0),
    (0x1C01, 25, 22, 0), (0x1801, 26, 23, 0), (0x1601, 27, 24, 0), (0x1401, 28, 25, 0),
    (0x1201, 29, 26, 0), (0x1101, 30, 27, 0), (0x0AC1, 31, 28, 0), (0x09C1, 32, 29, 0),
    (0x08A1, 33, 30, 0), (0x0521, 34, 31, 0), (0x0441, 35, 32, 0), (0x02A1, 36, 33, 0),
    (0x0221, 37, 34, 0), (0x0141, 38, 35, 0), (0x0111, 39, 36, 0), (0x0085, 40, 37, 0),
    (0x0049, 41, 38, 0), (0x0025, 42, 39, 0), (0x0015, 43, 40, 0), (0x0009, 44, 41, 0),
    (0x0005, 45, 42, 0), (0x0001, 45, 43, 0), (0x5601, 46, 46, 0),
];

pub struct Mq<'a> {
    data: &'a [u8],
    bp: usize,
    chigh: u32,
    clow: u32,
    a: u32,
    ct: i32,
}

impl<'a> Mq<'a> {
    pub fn new(data: &'a [u8]) -> Mq<'a> {
        let mut m = Mq {
            data,
            bp: 0,
            chigh: data.first().copied().unwrap_or(0xFF) as u32,
            clow: 0,
            a: 0,
            ct: 0,
        };
        m.byte_in();
        m.chigh = ((m.chigh << 7) & 0xFFFF) | ((m.clow >> 9) & 0x7F);
        m.clow = (m.clow << 7) & 0xFFFF;
        m.ct -= 7;
        m.a = 0x8000;
        m
    }

    #[inline]
    fn byte(&self, i: usize) -> u32 {
        self.data.get(i).copied().unwrap_or(0xFF) as u32
    }

    fn byte_in(&mut self) {
        if self.byte(self.bp) == 0xFF {
            if self.byte(self.bp + 1) > 0x8F {
                self.clow += 0xFF00;
                self.ct = 8;
            } else {
                self.bp += 1;
                self.clow += self.byte(self.bp) << 9;
                self.ct = 7;
            }
        } else {
            self.bp += 1;
            self.clow += self.byte(self.bp) << 8;
            self.ct = 8;
        }
        if self.clow > 0xFFFF {
            self.chigh += self.clow >> 16;
            self.clow &= 0xFFFF;
        }
    }

    /// Decodifica un bit con el contexto `cx[i]` (estado << 1 | MPS).
    #[inline]
    pub fn bit(&mut self, cx: &mut [u8], i: usize) -> u8 {
        let mut idx = (cx[i] >> 1) as usize;
        let mut mps = cx[i] & 1;
        let (qe, nmps, nlps, switch) = QE[idx.min(46)];
        let mut a = self.a.wrapping_sub(qe);
        let d;
        if self.chigh < qe {
            if a < qe {
                a = qe;
                d = mps;
                idx = nmps as usize;
            } else {
                a = qe;
                d = 1 ^ mps;
                if switch == 1 {
                    mps = d;
                }
                idx = nlps as usize;
            }
        } else {
            self.chigh -= qe;
            if a & 0x8000 != 0 {
                self.a = a;
                return mps;
            }
            if a < qe {
                d = 1 ^ mps;
                if switch == 1 {
                    mps = d;
                }
                idx = nlps as usize;
            } else {
                d = mps;
                idx = nmps as usize;
            }
        }
        loop {
            if self.ct == 0 {
                self.byte_in();
            }
            a <<= 1;
            self.chigh = ((self.chigh << 1) & 0xFFFF) | ((self.clow >> 15) & 1);
            self.clow = (self.clow << 1) & 0xFFFF;
            self.ct -= 1;
            if a & 0x8000 != 0 {
                break;
            }
        }
        self.a = a;
        cx[i] = ((idx as u8) << 1) | mps;
        d
    }
}

/// Decodificación de enteros (anexo A.2). `None` = OOB.
fn decode_int(mq: &mut Mq, cx: &mut [u8]) -> Option<i64> {
    let mut prev = 1usize;
    let mut bits = |mq: &mut Mq, n: u32| -> i64 {
        let mut v = 0i64;
        for _ in 0..n {
            let b = mq.bit(cx, prev) as usize;
            prev = if prev < 256 {
                (prev << 1) | b
            } else {
                (((prev << 1) | b) & 511) | 256
            };
            v = (v << 1) | b as i64;
        }
        v
    };
    let sign = bits(mq, 1);
    let v = if bits(mq, 1) == 0 {
        bits(mq, 2)
    } else if bits(mq, 1) == 0 {
        bits(mq, 4) + 4
    } else if bits(mq, 1) == 0 {
        bits(mq, 6) + 20
    } else if bits(mq, 1) == 0 {
        bits(mq, 8) + 84
    } else if bits(mq, 1) == 0 {
        bits(mq, 12) + 340
    } else {
        bits(mq, 32) + 4436
    };
    if sign == 0 {
        Some(v)
    } else if v > 0 {
        Some(-v)
    } else {
        None
    }
}

fn decode_iaid(mq: &mut Mq, cx: &mut [u8], len: u32) -> u32 {
    let mut prev = 1usize;
    for _ in 0..len {
        let b = mq.bit(cx, prev) as usize;
        prev = (prev << 1) | b;
    }
    (prev & ((1usize << len) - 1)) as u32
}

/// Contextos de los decodificadores de enteros (512 cada uno).
#[derive(Default)]
struct IaCtx {
    map: HashMap<&'static str, Vec<u8>>,
}

impl IaCtx {
    fn get(&mut self, name: &'static str) -> &mut Vec<u8> {
        self.map.entry(name).or_insert_with(|| vec![0u8; 512])
    }
}

// ----------------------------------------------------------------------
// Huffman (anexo B)
// ----------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum LineKind {
    Normal,
    Lower,
    Upper,
    Oob,
}

#[derive(Clone)]
struct Line {
    preflen: u32,
    rangelen: u32,
    low: i64,
    kind: LineKind,
}

#[derive(Clone)]
pub struct Table {
    /// Árbol: nodos [hijo0, hijo1]; >= 0 nodo interno, < 0 hoja -(línea+1).
    nodes: Vec<[i32; 2]>,
    lines: Vec<Line>,
}

impl Table {
    fn build(lines: Vec<Line>) -> Table {
        // Asignación canónica de códigos (B.3).
        let maxlen = lines.iter().map(|l| l.preflen).max().unwrap_or(0) as usize;
        let mut count = vec![0u32; maxlen + 2];
        for l in &lines {
            count[l.preflen as usize] += 1;
        }
        count[0] = 0;
        let mut codes = vec![0u32; lines.len()];
        let mut first = 0u32;
        for len in 1..=maxlen {
            first = (first + count[len - 1]) << 1;
            let mut cur = first;
            for (i, l) in lines.iter().enumerate() {
                if l.preflen as usize == len {
                    codes[i] = cur;
                    cur += 1;
                }
            }
        }
        let mut nodes: Vec<[i32; 2]> = vec![[0, 0]];
        for (i, l) in lines.iter().enumerate() {
            if l.preflen == 0 {
                continue;
            }
            let mut n = 0usize;
            for b in (0..l.preflen).rev() {
                let bit = ((codes[i] >> b) & 1) as usize;
                if b == 0 {
                    nodes[n][bit] = -(i as i32 + 1);
                } else {
                    if nodes[n][bit] <= 0 {
                        nodes.push([0, 0]);
                        let k = nodes.len() as i32 - 1;
                        nodes[n][bit] = k;
                    }
                    n = nodes[n][bit] as usize;
                }
            }
        }
        Table { nodes, lines }
    }

    /// Tablas estándar B.1 a B.15: (RANGELOW, PREFLEN, RANGELEN, tipo).
    fn standard(n: usize) -> Table {
        use LineKind::*;
        let t: &[(i64, u32, u32, LineKind)] = match n {
            1 => &[(0, 1, 4, Normal), (16, 2, 8, Normal), (272, 3, 16, Normal), (65808, 3, 32, Upper)],
            2 => &[(0, 1, 0, Normal), (1, 2, 0, Normal), (2, 3, 0, Normal), (3, 4, 3, Normal),
                   (11, 5, 6, Normal), (75, 6, 32, Upper), (0, 6, 0, Oob)],
            3 => &[(-256, 8, 8, Normal), (0, 1, 0, Normal), (1, 2, 0, Normal), (2, 3, 0, Normal),
                   (3, 4, 3, Normal), (11, 5, 6, Normal), (-257, 8, 32, Lower), (75, 7, 32, Upper),
                   (0, 6, 0, Oob)],
            4 => &[(1, 1, 0, Normal), (2, 2, 0, Normal), (3, 3, 0, Normal), (4, 4, 3, Normal),
                   (12, 5, 6, Normal), (76, 5, 32, Upper)],
            5 => &[(-255, 7, 8, Normal), (1, 1, 0, Normal), (2, 2, 0, Normal), (3, 3, 0, Normal),
                   (4, 4, 3, Normal), (12, 5, 6, Normal), (-256, 7, 32, Lower), (76, 6, 32, Upper)],
            6 => &[(-2048, 5, 10, Normal), (-1024, 4, 9, Normal), (-512, 4, 8, Normal),
                   (-256, 4, 7, Normal), (-128, 5, 6, Normal), (-64, 5, 5, Normal), (-32, 4, 5, Normal),
                   (0, 2, 7, Normal), (128, 3, 7, Normal), (256, 3, 8, Normal), (512, 4, 9, Normal),
                   (1024, 4, 10, Normal), (-2049, 6, 32, Lower), (2048, 6, 32, Upper)],
            7 => &[(-1024, 4, 9, Normal), (-512, 3, 8, Normal), (-256, 4, 7, Normal),
                   (-128, 5, 6, Normal), (-64, 5, 5, Normal), (-32, 4, 5, Normal), (0, 4, 5, Normal),
                   (32, 5, 5, Normal), (64, 5, 6, Normal), (128, 4, 7, Normal), (256, 3, 8, Normal),
                   (512, 3, 9, Normal), (1024, 3, 10, Normal), (-1025, 5, 32, Lower),
                   (2048, 5, 32, Upper)],
            8 => &[(-15, 8, 3, Normal), (-7, 9, 1, Normal), (-5, 8, 1, Normal), (-3, 9, 0, Normal),
                   (-2, 7, 0, Normal), (-1, 4, 0, Normal), (0, 2, 1, Normal), (2, 5, 0, Normal),
                   (3, 6, 0, Normal), (4, 3, 4, Normal), (20, 6, 1, Normal), (22, 4, 4, Normal),
                   (38, 4, 5, Normal), (70, 5, 6, Normal), (134, 5, 7, Normal), (262, 6, 7, Normal),
                   (390, 7, 8, Normal), (646, 6, 10, Normal), (-16, 9, 32, Lower),
                   (1670, 9, 32, Upper), (0, 2, 0, Oob)],
            9 => &[(-31, 8, 4, Normal), (-15, 9, 2, Normal), (-11, 8, 2, Normal), (-7, 9, 1, Normal),
                   (-5, 7, 1, Normal), (-3, 4, 1, Normal), (-1, 3, 1, Normal), (1, 3, 1, Normal),
                   (3, 5, 1, Normal), (5, 6, 1, Normal), (7, 3, 5, Normal), (39, 6, 2, Normal),
                   (43, 4, 5, Normal), (75, 4, 6, Normal), (139, 5, 7, Normal), (267, 5, 8, Normal),
                   (523, 6, 8, Normal), (779, 7, 9, Normal), (1291, 6, 11, Normal),
                   (-32, 9, 32, Lower), (3339, 9, 32, Upper), (0, 2, 0, Oob)],
            10 => &[(-21, 7, 4, Normal), (-5, 8, 0, Normal), (-4, 7, 0, Normal), (-3, 5, 0, Normal),
                    (-2, 2, 2, Normal), (2, 5, 0, Normal), (3, 6, 0, Normal), (4, 7, 0, Normal),
                    (5, 8, 0, Normal), (6, 2, 6, Normal), (70, 5, 5, Normal), (102, 6, 5, Normal),
                    (134, 6, 6, Normal), (198, 6, 7, Normal), (326, 6, 8, Normal), (582, 6, 9, Normal),
                    (1094, 6, 10, Normal), (2118, 7, 11, Normal), (-22, 8, 32, Lower),
                    (4166, 8, 32, Upper), (0, 2, 0, Oob)],
            11 => &[(1, 1, 0, Normal), (2, 2, 1, Normal), (4, 4, 0, Normal), (5, 4, 1, Normal),
                    (7, 5, 1, Normal), (9, 5, 2, Normal), (13, 6, 2, Normal), (17, 7, 2, Normal),
                    (21, 7, 3, Normal), (29, 7, 4, Normal), (45, 7, 5, Normal), (77, 7, 6, Normal),
                    (141, 7, 32, Upper)],
            12 => &[(1, 1, 0, Normal), (2, 2, 0, Normal), (3, 3, 1, Normal), (5, 5, 0, Normal),
                    (6, 5, 1, Normal), (8, 6, 1, Normal), (10, 7, 0, Normal), (11, 7, 1, Normal),
                    (13, 7, 2, Normal), (17, 7, 3, Normal), (25, 7, 4, Normal), (41, 8, 5, Normal),
                    (73, 8, 32, Upper)],
            13 => &[(1, 1, 0, Normal), (2, 3, 0, Normal), (3, 4, 0, Normal), (4, 5, 0, Normal),
                    (5, 4, 1, Normal), (7, 3, 3, Normal), (15, 6, 1, Normal), (17, 6, 2, Normal),
                    (21, 6, 3, Normal), (29, 6, 4, Normal), (45, 6, 5, Normal), (77, 7, 6, Normal),
                    (141, 7, 32, Upper)],
            14 => &[(-2, 3, 0, Normal), (-1, 3, 0, Normal), (0, 1, 0, Normal), (1, 3, 0, Normal),
                    (2, 3, 0, Normal)],
            _ => &[(-24, 7, 4, Normal), (-8, 6, 2, Normal), (-4, 5, 1, Normal), (-2, 4, 0, Normal),
                   (-1, 3, 0, Normal), (0, 1, 0, Normal), (1, 3, 0, Normal), (2, 4, 0, Normal),
                   (3, 5, 1, Normal), (5, 6, 2, Normal), (9, 7, 4, Normal), (-25, 7, 32, Lower),
                   (25, 7, 32, Upper)],
        };
        Table::build(
            t.iter()
                .map(|&(low, preflen, rangelen, kind)| Line {
                    preflen,
                    rangelen,
                    low,
                    kind,
                })
                .collect(),
        )
    }

    /// Tabla propia (segmento de tipo 53).
    fn parse(d: &[u8]) -> R<Table> {
        if d.len() < 9 {
            return err("tabla corta");
        }
        let flags = d[0];
        let oob = flags & 1 != 0;
        let ps = ((flags >> 1) & 7) as u32 + 1;
        let rs = ((flags >> 4) & 7) as u32 + 1;
        let low = i32::from_be_bytes([d[1], d[2], d[3], d[4]]) as i64;
        let high = i32::from_be_bytes([d[5], d[6], d[7], d[8]]) as i64;
        let mut r = BitReader::new(&d[9..]);
        let mut lines = Vec::new();
        let mut cur = low;
        while cur < high {
            let preflen = r.bits(ps)?;
            let rangelen = r.bits(rs)?;
            lines.push(Line {
                preflen,
                rangelen,
                low: cur,
                kind: LineKind::Normal,
            });
            cur += 1i64 << rangelen.min(32);
            if lines.len() > 1 << 16 {
                return err("tabla enorme");
            }
        }
        let pl = r.bits(ps)?;
        lines.push(Line {
            preflen: pl,
            rangelen: 32,
            low: low - 1,
            kind: LineKind::Lower,
        });
        let pu = r.bits(ps)?;
        lines.push(Line {
            preflen: pu,
            rangelen: 32,
            low: high,
            kind: LineKind::Upper,
        });
        if oob {
            let po = r.bits(ps)?;
            lines.push(Line {
                preflen: po,
                rangelen: 0,
                low: 0,
                kind: LineKind::Oob,
            });
        }
        Ok(Table::build(lines))
    }

    /// Decodifica un valor; `None` = OOB.
    fn decode(&self, r: &mut BitReader) -> R<Option<i64>> {
        let mut n = 0usize;
        loop {
            let b = r.bit()? as usize;
            let next = self.nodes[n][b];
            if next < 0 {
                let l = &self.lines[(-next - 1) as usize];
                return Ok(match l.kind {
                    LineKind::Oob => None,
                    LineKind::Lower => Some(l.low - r.bits(l.rangelen)? as i64),
                    _ => Some(l.low + r.bits(l.rangelen)? as i64),
                });
            }
            if next == 0 {
                return err("código Huffman inválido");
            }
            n = next as usize;
        }
    }
}

fn std_table(n: usize) -> &'static Table {
    static T: std::sync::OnceLock<Vec<Table>> = std::sync::OnceLock::new();
    &T.get_or_init(|| (1..=15).map(Table::standard).collect())[n - 1]
}

struct BitReader<'a> {
    d: &'a [u8],
    pos: usize, // bits
}

impl<'a> BitReader<'a> {
    fn new(d: &'a [u8]) -> BitReader<'a> {
        BitReader { d, pos: 0 }
    }

    fn bit(&mut self) -> R<u32> {
        let byte = self.pos / 8;
        if byte >= self.d.len() {
            return err("datos Huffman agotados");
        }
        let b = (self.d[byte] >> (7 - (self.pos % 8))) & 1;
        self.pos += 1;
        Ok(b as u32)
    }

    fn bits(&mut self, n: u32) -> R<u32> {
        let mut v = 0u64;
        for _ in 0..n {
            v = (v << 1) | self.bit()? as u64;
        }
        Ok(v as u32)
    }

    fn align(&mut self) {
        self.pos = (self.pos + 7) & !7;
    }

    fn byte_pos(&self) -> usize {
        self.pos.div_ceil(8)
    }
}

// ----------------------------------------------------------------------
// Región genérica (6.2)
// ----------------------------------------------------------------------

type At = (i8, i8);

const DEFAULT_AT: [[At; 4]; 4] = [
    [(3, -1), (-3, -1), (2, -2), (-2, -2)],
    [(3, -1), (0, 0), (0, 0), (0, 0)],
    [(2, -1), (0, 0), (0, 0), (0, 0)],
    [(2, -1), (0, 0), (0, 0), (0, 0)],
];

/// Píxeles de cada plantilla, del bit más significativo al menos: (dx, dy)
/// o un píxel adaptativo (`AT`, índice).
#[derive(Clone, Copy)]
enum Px {
    F(i8, i8),
    A(usize),
}

const T0: [Px; 16] = [
    Px::A(3), Px::F(-1, -2), Px::F(0, -2), Px::F(1, -2), Px::A(2), Px::A(1), Px::F(-2, -1),
    Px::F(-1, -1), Px::F(0, -1), Px::F(1, -1), Px::F(2, -1), Px::A(0), Px::F(-4, 0),
    Px::F(-3, 0), Px::F(-2, 0), Px::F(-1, 0),
];
const T1: [Px; 13] = [
    Px::F(-1, -2), Px::F(0, -2), Px::F(1, -2), Px::F(2, -2), Px::F(-2, -1), Px::F(-1, -1),
    Px::F(0, -1), Px::F(1, -1), Px::F(2, -1), Px::A(0), Px::F(-3, 0), Px::F(-2, 0),
    Px::F(-1, 0),
];
const T2: [Px; 10] = [
    Px::F(-1, -2), Px::F(0, -2), Px::F(1, -2), Px::F(-2, -1), Px::F(-1, -1), Px::F(0, -1),
    Px::F(1, -1), Px::A(0), Px::F(-2, 0), Px::F(-1, 0),
];
const T3: [Px; 10] = [
    Px::F(-3, -1), Px::F(-2, -1), Px::F(-1, -1), Px::F(0, -1), Px::F(1, -1), Px::A(0),
    Px::F(-4, 0), Px::F(-3, 0), Px::F(-2, 0), Px::F(-1, 0),
];

/// Ventanas de cada fila con los AT por defecto: (dy, desde, hasta, desplazamiento).
const WINDOWS: [&[(isize, isize, isize, u32)]; 4] = [
    &[(-2, -2, 2, 11), (-1, -3, 3, 4)],
    &[(-2, -1, 2, 9), (-1, -2, 3, 3)],
    &[(-2, -1, 1, 7), (-1, -2, 2, 2)],
    &[(-1, -3, 2, 4)],
];
/// Píxeles a la izquierda en la fila actual.
const LEFT: [usize; 4] = [4, 3, 2, 4];
const SLTP: [usize; 4] = [0x9B25, 0x0795, 0x00E5, 0x0195];

struct Generic<'b> {
    w: usize,
    h: usize,
    template: usize,
    tpgdon: bool,
    at: [At; 4],
    skip: Option<&'b Bitmap>,
}

fn gen_contexts(template: usize) -> Vec<u8> {
    vec![0u8; 1 << [16, 13, 10, 10][template]]
}

fn decode_generic(g: &Generic, mq: &mut Mq, cx: &mut [u8]) -> R<Bitmap> {
    let (w, h, t) = (g.w, g.h, g.template & 3);
    let mut bm = Bitmap::new(w, h, 0)?;
    let nat = if t == 0 { 4 } else { 1 };
    let default = g.at[..nat] == DEFAULT_AT[t][..nat] && g.skip.is_none();
    let pxs: &[Px] = match t {
        0 => &T0,
        1 => &T1,
        2 => &T2,
        _ => &T3,
    };
    let mut ltp = 0u8;
    for y in 0..h {
        if g.tpgdon {
            ltp ^= mq.bit(cx, SLTP[t]);
            if ltp == 1 {
                if y > 0 {
                    let (a, b) = bm.d.split_at_mut(y * w);
                    b[..w].copy_from_slice(&a[(y - 1) * w..]);
                }
                continue;
            }
        }
        if default {
            // Ventanas deslizantes: cada píxel nuevo solo lee 2 o 3 vecinos.
            let wins = WINDOWS[t];
            let mut win = [0usize; 2];
            for (k, &(dy, lo, hi, _)) in wins.iter().enumerate() {
                let yy = y as isize + dy;
                let mut v = 0usize;
                for dx in lo..=hi {
                    v = (v << 1) | bm.get(dx, yy) as usize;
                }
                win[k] = v;
            }
            let left_mask = (1usize << LEFT[t]) - 1;
            let mut cur = 0usize;
            let row = y * w;
            for x in 0..w {
                let mut ctx = cur;
                for (k, &(_, _, _, sh)) in wins.iter().enumerate() {
                    ctx |= win[k] << sh;
                }
                let bit = mq.bit(cx, ctx);
                bm.d[row + x] = bit;
                cur = ((cur << 1) | bit as usize) & left_mask;
                for (k, &(dy, lo, hi, _)) in wins.iter().enumerate() {
                    let n = (hi - lo + 1) as u32;
                    let yy = y as isize + dy;
                    let p = bm.get(x as isize + hi + 1, yy) as usize;
                    win[k] = ((win[k] << 1) | p) & ((1 << n) - 1);
                }
            }
        } else {
            for x in 0..w {
                if let Some(s) = g.skip {
                    if s.get(x as isize, y as isize) != 0 {
                        continue;
                    }
                }
                let mut ctx = 0usize;
                for p in pxs {
                    let (dx, dy) = match *p {
                        Px::F(dx, dy) => (dx, dy),
                        Px::A(i) => g.at[i],
                    };
                    ctx = (ctx << 1)
                        | bm.get(x as isize + dx as isize, y as isize + dy as isize) as usize;
                }
                bm.d[y * w + x] = mq.bit(cx, ctx);
            }
        }
    }
    Ok(bm)
}

fn decode_mmr(data: &[u8], w: usize, h: usize) -> (Bitmap, usize) {
    let (packed, used) = ccitt::decode_mmr(data, w, h);
    (Bitmap::from_packed(&packed, w, h), used)
}

// ----------------------------------------------------------------------
// Región de refinamiento (6.3)
// ----------------------------------------------------------------------

struct Refine<'b> {
    w: usize,
    h: usize,
    template: usize,
    reference: &'b Bitmap,
    dx: isize,
    dy: isize,
    tpgron: bool,
    at: [At; 2],
}

fn decode_refine(r: &Refine, mq: &mut Mq, cx: &mut [u8]) -> R<Bitmap> {
    let mut bm = Bitmap::new(r.w, r.h, 0)?;
    let rf = r.reference;
    let t1 = r.template != 0;
    let ctx_at = |bm: &Bitmap, x: isize, y: isize| -> usize {
        let rx = x - r.dx;
        let ry = y - r.dy;
        if !t1 {
            (bm.get(x - 1, y) as usize)
                | (bm.get(x + 1, y - 1) as usize) << 1
                | (bm.get(x, y - 1) as usize) << 2
                | (bm.get(x + r.at[0].0 as isize, y + r.at[0].1 as isize) as usize) << 3
                | (rf.get(rx + 1, ry + 1) as usize) << 4
                | (rf.get(rx, ry + 1) as usize) << 5
                | (rf.get(rx - 1, ry + 1) as usize) << 6
                | (rf.get(rx + 1, ry) as usize) << 7
                | (rf.get(rx, ry) as usize) << 8
                | (rf.get(rx - 1, ry) as usize) << 9
                | (rf.get(rx + 1, ry - 1) as usize) << 10
                | (rf.get(rx, ry - 1) as usize) << 11
                | (rf.get(rx + r.at[1].0 as isize, ry + r.at[1].1 as isize) as usize) << 12
        } else {
            (bm.get(x - 1, y) as usize)
                | (bm.get(x + 1, y - 1) as usize) << 1
                | (bm.get(x, y - 1) as usize) << 2
                | (bm.get(x - 1, y - 1) as usize) << 3
                | (rf.get(rx + 1, ry + 1) as usize) << 4
                | (rf.get(rx, ry + 1) as usize) << 5
                | (rf.get(rx + 1, ry) as usize) << 6
                | (rf.get(rx, ry) as usize) << 7
                | (rf.get(rx - 1, ry) as usize) << 8
                | (rf.get(rx, ry - 1) as usize) << 9
        }
    };
    let sltp = if t1 { 0x040 } else { 0x100 };
    let mut ltp = 0u8;
    for y in 0..r.h as isize {
        if r.tpgron {
            ltp ^= mq.bit(cx, sltp);
        }
        for x in 0..r.w as isize {
            if ltp == 1 {
                // Predicción típica: si los 3x3 de la referencia son iguales, se copia.
                let (rx, ry) = (x - r.dx, y - r.dy);
                let c = rf.get(rx, ry);
                let same = (-1..=1).all(|j| (-1..=1).all(|i| rf.get(rx + i, ry + j) == c));
                if same {
                    bm.d[y as usize * r.w + x as usize] = c;
                    continue;
                }
            }
            let ctx = ctx_at(&bm, x, y);
            bm.d[y as usize * r.w + x as usize] = mq.bit(cx, ctx);
        }
    }
    Ok(bm)
}

// ----------------------------------------------------------------------
// Región de texto (6.4)
// ----------------------------------------------------------------------

struct TextHuff<'t> {
    fs: &'t Table,
    ds: &'t Table,
    dt: &'t Table,
    rdw: &'t Table,
    rdh: &'t Table,
    rdx: &'t Table,
    rdy: &'t Table,
    rsize: &'t Table,
    /// Códigos de los símbolos (si None: longitud fija de `code_len` bits).
    ids: Option<Table>,
}

struct Text<'t> {
    w: usize,
    h: usize,
    instances: usize,
    log_strips: u32,
    syms: &'t [Arc<Bitmap>],
    code_len: u32,
    refine: bool,
    transposed: bool,
    ds_offset: i64,
    refcorner: u8,
    combop: u8,
    defpixel: u8,
    rtemplate: usize,
    rat: [At; 2],
}

/// Fuente de los valores de una región de texto: aritmética o Huffman.
enum Coder<'a, 't> {
    Arith(&'a mut Mq<'t>, &'a mut IaCtx),
    Huff(&'a mut BitReader<'t>, &'a TextHuff<'a>),
}

fn decode_text(t: &Text, coder: &mut Coder, gr: &mut [u8]) -> R<Bitmap> {
    let mut bm = Bitmap::new(t.w, t.h, t.defpixel)?;
    let strips = 1i64 << t.log_strips;
    macro_rules! int {
        ($ia:literal, $tab:ident) => {
            match coder {
                Coder::Arith(mq, ia) => decode_int(mq, ia.get($ia)),
                Coder::Huff(r, h) => h.$tab.decode(r)?,
            }
        };
    }
    let mut strip_t = -int!("IADT", dt).ok_or("JBIG2: OOB en DT")? * strips;
    let mut first_s = 0i64;
    let mut n = 0usize;
    while n < t.instances {
        strip_t += int!("IADT", dt).ok_or("JBIG2: OOB en DT")? * strips;
        first_s += int!("IAFS", fs).ok_or("JBIG2: OOB en FS")?;
        let mut cur_s = first_s;
        let mut first = true;
        loop {
            // Cada franja termina con un OOB, también la última: hay que
            // leerlo para que el decodificador quede bien posicionado.
            if !first {
                match int!("IADS", ds) {
                    Some(ds) => cur_s += ds + t.ds_offset,
                    None => break,
                }
            }
            first = false;
            if n > t.instances.saturating_mul(2) + 1024 {
                return err("región de texto sin fin");
            }
            let cur_t = if strips == 1 {
                0
            } else {
                match coder {
                    Coder::Arith(mq, ia) => decode_int(mq, ia.get("IAIT")).unwrap_or(0),
                    Coder::Huff(r, _) => r.bits(t.log_strips)? as i64,
                }
            };
            let tt = strip_t + cur_t;
            let id = match coder {
                Coder::Arith(mq, ia) => {
                    let len = t.code_len;
                    let cx = ia
                        .map
                        .entry("IAID")
                        .or_insert_with(|| vec![0u8; 1usize << (len.min(30) + 1)]);
                    decode_iaid(mq, cx, len) as usize
                }
                Coder::Huff(r, h) => match &h.ids {
                    Some(tab) => tab.decode(r)?.unwrap_or(0) as usize,
                    None => r.bits(t.code_len)? as usize,
                },
            };
            let Some(sym) = t.syms.get(id) else {
                return err("símbolo inexistente");
            };
            let ri = if t.refine {
                match coder {
                    Coder::Arith(mq, ia) => decode_int(mq, ia.get("IARI")).unwrap_or(0),
                    Coder::Huff(r, _) => r.bit()? as i64,
                }
            } else {
                0
            };
            let refined;
            let ib: &Bitmap = if ri == 0 {
                sym
            } else {
                let (rdw, rdh, rdx, rdy) = (
                    int!("IARDW", rdw).unwrap_or(0),
                    int!("IARDH", rdh).unwrap_or(0),
                    int!("IARDX", rdx).unwrap_or(0),
                    int!("IARDY", rdy).unwrap_or(0),
                );
                let gw = (sym.w as i64 + rdw).max(0) as usize;
                let gh = (sym.h as i64 + rdh).max(0) as usize;
                let rp = Refine {
                    w: gw,
                    h: gh,
                    template: t.rtemplate,
                    reference: sym,
                    dx: (rdw.div_euclid(2) + rdx) as isize,
                    dy: (rdh.div_euclid(2) + rdy) as isize,
                    tpgron: false,
                    at: t.rat,
                };
                refined = match coder {
                    Coder::Arith(mq, _) => decode_refine(&rp, mq, gr)?,
                    Coder::Huff(r, h) => {
                        let size = h.rsize.decode(r)?.unwrap_or(0).max(0) as usize;
                        r.align();
                        let start = r.byte_pos();
                        let end = (start + size).min(r.d.len());
                        let mut mq = Mq::new(&r.d[start..end]);
                        let b = decode_refine(&rp, &mut mq, gr)?;
                        r.pos = end * 8;
                        b
                    }
                };
                &refined
            };
            let (wi, hi) = (ib.w as i64, ib.h as i64);
            if !t.transposed && t.refcorner >= 2 {
                cur_s += wi - 1;
            } else if t.transposed && t.refcorner & 1 == 0 {
                cur_s += hi - 1;
            }
            let s = cur_s;
            let (x, y) = if !t.transposed {
                match t.refcorner {
                    1 => (s, tt),
                    3 => (s - wi + 1, tt),
                    0 => (s, tt - hi + 1),
                    _ => (s - wi + 1, tt - hi + 1),
                }
            } else {
                match t.refcorner {
                    1 => (tt, s),
                    3 => (tt - wi + 1, s),
                    0 => (tt, s - hi + 1),
                    _ => (tt - wi + 1, s - hi + 1),
                }
            };
            bm.compose(ib, x, y, t.combop);
            if !t.transposed && t.refcorner < 2 {
                cur_s += wi - 1;
            } else if t.transposed && t.refcorner & 1 == 1 {
                cur_s += hi - 1;
            }
            n += 1;
        }
    }
    Ok(bm)
}

// ----------------------------------------------------------------------
// Segmentos
// ----------------------------------------------------------------------

struct Segment<'a> {
    num: u32,
    kind: u8,
    refs: Vec<u32>,
    data: &'a [u8],
}

fn be32(d: &[u8], i: usize) -> R<u32> {
    d.get(i..i + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| "JBIG2: datos cortados".to_string())
}

fn be16(d: &[u8], i: usize) -> R<u16> {
    d.get(i..i + 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .ok_or_else(|| "JBIG2: datos cortados".to_string())
}

fn parse_segments(d: &[u8]) -> R<Vec<Segment<'_>>> {
    let mut out = Vec::new();
    let mut p = 0usize;
    // Un fichero JBIG2 completo (no incrustado) empieza con su firma.
    if d.starts_with(&[0x97, 0x4A, 0x42, 0x32, 0x0D, 0x0A, 0x1A, 0x0A]) {
        let flags = d.get(8).copied().unwrap_or(0);
        p = 9 + if flags & 2 == 0 { 4 } else { 0 };
    }
    while p + 11 <= d.len() {
        let num = be32(d, p)?;
        let flags = d[p + 4];
        let kind = flags & 0x3F;
        let page4 = flags & 0x40 != 0;
        p += 5;
        let rc = d[p];
        let mut count = (rc >> 5) as usize;
        if count == 7 {
            count = (be32(d, p)? & 0x1FFF_FFFF) as usize;
            p += 4 + (count + 8) / 8;
        } else {
            p += 1;
        }
        if count > 1 << 16 {
            return err("demasiadas referencias");
        }
        let rsize = if num <= 256 {
            1
        } else if num <= 65536 {
            2
        } else {
            4
        };
        let mut refs = Vec::with_capacity(cap(count));
        for _ in 0..count {
            let r = match rsize {
                1 => *d.get(p).ok_or("JBIG2: cortado")? as u32,
                2 => be16(d, p)? as u32,
                _ => be32(d, p)?,
            };
            refs.push(r);
            p += rsize;
        }
        p += if page4 { 4 } else { 1 };
        let mut len = be32(d, p)? as usize;
        p += 4;
        if len == 0xFFFF_FFFF {
            // Región genérica inmediata de tamaño desconocido: termina en un
            // marcador (0xFFAC aritmética, 0x0000 MMR) seguido del número de filas.
            let mmr = d.get(p + 17).is_some_and(|f| f & 1 != 0);
            let marker: [u8; 2] = if mmr { [0, 0] } else { [0xFF, 0xAC] };
            let from = p + 18;
            let pos = d
                .get(from..)
                .and_then(|s| s.windows(2).position(|w| w == marker))
                .ok_or("JBIG2: fin de región no encontrado")?;
            len = from + pos + 2 + 4 - p;
        }
        let end = (p + len).min(d.len());
        out.push(Segment {
            num,
            kind,
            refs,
            data: &d[p..end],
        });
        p = end;
        if kind == 51 {
            break; // fin de fichero
        }
    }
    Ok(out)
}

struct RegionInfo {
    w: usize,
    h: usize,
    x: i64,
    y: i64,
    op: u8,
}

fn region_info(d: &[u8]) -> R<RegionInfo> {
    Ok(RegionInfo {
        w: be32(d, 0)? as usize,
        h: be32(d, 4)? as usize,
        x: be32(d, 8)? as i32 as i64,
        y: be32(d, 12)? as i32 as i64,
        op: *d.get(16).ok_or("JBIG2: cortado")? & 7,
    })
}

fn read_at(d: &[u8], p: &mut usize, n: usize) -> R<Vec<At>> {
    let mut v = Vec::with_capacity(cap(n));
    for _ in 0..n {
        let x = *d.get(*p).ok_or("JBIG2: cortado")? as i8;
        let y = *d.get(*p + 1).ok_or("JBIG2: cortado")? as i8;
        v.push((x, y));
        *p += 2;
    }
    Ok(v)
}

fn at4(v: &[At]) -> [At; 4] {
    let mut a = [(0i8, 0i8); 4];
    for (i, x) in v.iter().take(4).enumerate() {
        a[i] = *x;
    }
    a
}

enum Stored {
    Symbols(Vec<Arc<Bitmap>>),
    Patterns(Vec<Arc<Bitmap>>),
    Table(Table),
    Region(Bitmap),
}

struct Page {
    bm: Bitmap,
    /// Altura desconocida: crece con las franjas.
    striped: bool,
    defpix: u8,
}

struct Decoder {
    stored: HashMap<u32, Stored>,
    page: Option<Page>,
}

impl Decoder {
    fn symbols_of(&self, refs: &[u32]) -> Vec<Arc<Bitmap>> {
        let mut v = Vec::new();
        for r in refs {
            if let Some(Stored::Symbols(s)) = self.stored.get(r) {
                v.extend(s.iter().cloned());
            }
        }
        v
    }

    fn tables_of(&self, refs: &[u32]) -> Vec<Table> {
        refs.iter()
            .filter_map(|r| match self.stored.get(r) {
                Some(Stored::Table(t)) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    fn place(&mut self, region: &Bitmap, info: &RegionInfo) -> R<()> {
        if self.page.is_none() {
            // Sin información de página: una página del tamaño de la región.
            self.page = Some(Page {
                bm: Bitmap::new(
                    (info.x.max(0) as usize) + info.w,
                    (info.y.max(0) as usize) + info.h,
                    0,
                )?,
                striped: true,
                defpix: 0,
            });
        }
        let page = self.page.as_mut().unwrap();
        let need = (info.y + info.h as i64).max(0) as usize;
        if page.striped && need > page.bm.h {
            if page.bm.w.saturating_mul(need) > MAX_BITMAP {
                return err("JBIG2: página demasiado grande");
            }
            page.bm.d.resize(page.bm.w * need, page.defpix);
            page.bm.h = need;
        }
        // Como jbig2dec y pdf.js: manda el operador de la región.
        page.bm.compose(region, info.x, info.y, info.op);
        Ok(())
    }

    fn segment(&mut self, s: &Segment) -> R<()> {
        let d = s.data;
        match s.kind {
            0 => {
                let syms = self.symbol_dict(s)?;
                self.stored.insert(s.num, Stored::Symbols(syms));
            }
            4 | 6 | 7 => {
                let info = region_info(d)?;
                let bm = self.text_region(s, &info)?;
                if s.kind == 4 {
                    self.stored.insert(s.num, Stored::Region(bm));
                } else {
                    self.place(&bm, &info)?;
                }
            }
            16 => {
                let pats = self.pattern_dict(d)?;
                self.stored.insert(s.num, Stored::Patterns(pats));
            }
            20 | 22 | 23 => {
                let info = region_info(d)?;
                let bm = self.halftone_region(s, &info)?;
                if s.kind == 20 {
                    self.stored.insert(s.num, Stored::Region(bm));
                } else {
                    self.place(&bm, &info)?;
                }
            }
            36 | 38 | 39 => {
                let info = region_info(d)?;
                let bm = generic_region(d, &info)?;
                if s.kind == 36 {
                    self.stored.insert(s.num, Stored::Region(bm));
                } else {
                    self.place(&bm, &info)?;
                }
            }
            40 | 42 | 43 => {
                let info = region_info(d)?;
                let flags = *d.get(17).ok_or("JBIG2: cortado")?;
                let template = (flags & 1) as usize;
                let tpgron = flags & 2 != 0;
                let mut p = 18;
                let at = if template == 0 {
                    read_at(d, &mut p, 2)?
                } else {
                    vec![(0, 0), (0, 0)]
                };
                // Referencia: la región intermedia indicada o lo que ya hay en la página.
                let reference = match s.refs.first().and_then(|r| self.stored.get(r)) {
                    Some(Stored::Region(b)) => b.clone(),
                    _ => match &self.page {
                        Some(pg) => pg.bm.crop(
                            info.x.max(0) as usize,
                            info.y.max(0) as usize,
                            info.w,
                            info.h,
                        ),
                        None => return err("refinamiento sin referencia"),
                    },
                };
                let mut mq = Mq::new(&d[p.min(d.len())..]);
                let mut cx = vec![0u8; 1 << 13];
                let bm = decode_refine(
                    &Refine {
                        w: info.w,
                        h: info.h,
                        template,
                        reference: &reference,
                        dx: 0,
                        dy: 0,
                        tpgron,
                        at: [at[0], at[1]],
                    },
                    &mut mq,
                    &mut cx,
                )?;
                if s.kind == 40 {
                    self.stored.insert(s.num, Stored::Region(bm));
                } else {
                    self.place(&bm, &info)?;
                }
            }
            48 => {
                let w = be32(d, 0)? as usize;
                let h = be32(d, 4)?;
                let flags = *d.get(16).ok_or("JBIG2: cortado")?;
                let defpix = (flags >> 2) & 1;
                let striped = h == 0xFFFF_FFFF;
                let h = if striped { 0 } else { h as usize };
                self.page = Some(Page {
                    bm: Bitmap::new(w, h, defpix)?,
                    striped,
                    defpix,
                });
            }
            50 => {
                // Fin de franja: fija la altura de una página de altura desconocida.
                let y = be32(d, 0)? as usize;
                if let Some(pg) = self.page.as_mut() {
                    if pg.striped && y + 1 > pg.bm.h {
                        if pg.bm.w.saturating_mul(y.saturating_add(1)) > MAX_BITMAP {
                            return err("JBIG2: página demasiado grande");
                        }
                        pg.bm.d.resize(pg.bm.w * (y + 1), pg.defpix);
                        pg.bm.h = y + 1;
                    }
                }
            }
            53 => {
                let t = Table::parse(d)?;
                self.stored.insert(s.num, Stored::Table(t));
            }
            _ => {} // fin de página, perfiles, extensiones...
        }
        Ok(())
    }

    fn symbol_dict(&mut self, s: &Segment) -> R<Vec<Arc<Bitmap>>> {
        let d = s.data;
        let flags = be16(d, 0)?;
        let huff = flags & 1 != 0;
        let refagg = flags & 2 != 0;
        let template = ((flags >> 10) & 3) as usize;
        let rtemplate = ((flags >> 12) & 1) as usize;
        let mut p = 2;
        let at = if !huff {
            read_at(d, &mut p, if template == 0 { 4 } else { 1 })?
        } else {
            Vec::new()
        };
        let rat = if refagg && rtemplate == 0 {
            read_at(d, &mut p, 2)?
        } else {
            vec![(0, 0), (0, 0)]
        };
        let num_ex = be32(d, p)? as usize;
        let num_new = be32(d, p + 4)? as usize;
        p += 8;
        if num_new > 1 << 20 || num_ex > 1 << 21 {
            return err("diccionario enorme");
        }
        let input = self.symbols_of(&s.refs);
        let mut custom = self.tables_of(&s.refs).into_iter();
        let mut pick = |sel: u16, a: usize, b: usize| -> R<Table> {
            Ok(match sel {
                0 => std_table(a).clone(),
                1 if b > 0 => std_table(b).clone(),
                _ => custom.next().ok_or("JBIG2: falta tabla propia")?,
            })
        };
        let (t_dh, t_dw, t_bm, t_agg) = if huff {
            (
                Some(pick((flags >> 2) & 3, 4, 5)?),
                Some(pick((flags >> 4) & 3, 2, 3)?),
                Some(pick(((flags >> 6) & 1) * 3, 1, 0)?),
                Some(pick(((flags >> 7) & 1) * 3, 1, 0)?),
            )
        } else {
            (None, None, None, None)
        };
        let total = input.len() + num_new;
        let mut code_len = 0u32;
        while (1usize << code_len) < total {
            code_len += 1;
        }

        let body = &d[p.min(d.len())..];
        let mut mq = Mq::new(body);
        let mut rd = BitReader::new(body);
        let mut ia = IaCtx::default();
        let mut gb = gen_contexts(template);
        let mut gr = vec![0u8; 1 << 13];
        let mut new: Vec<Arc<Bitmap>> = Vec::with_capacity(cap(num_new));
        let mut hc_height = 0i64;
        let at = at4(&at);
        let rat = [rat[0], rat[1]];

        while new.len() < num_new {
            let dh = if huff {
                t_dh.as_ref().unwrap().decode(&mut rd)?
            } else {
                decode_int(&mut mq, ia.get("IADH"))
            }
            .ok_or("JBIG2: OOB en altura")?;
            hc_height += dh;
            if !(0..=1 << 16).contains(&hc_height) {
                return err("altura de símbolo inválida");
            }
            let mut sym_w = 0i64;
            let mut tot_w = 0i64;
            let first = new.len();
            let mut widths: Vec<usize> = Vec::new();
            loop {
                let dw = if huff {
                    t_dw.as_ref().unwrap().decode(&mut rd)?
                } else {
                    decode_int(&mut mq, ia.get("IADW"))
                };
                let Some(dw) = dw else { break };
                if new.len() >= num_new {
                    return err("demasiados símbolos");
                }
                sym_w += dw;
                tot_w += sym_w;
                if !(0..=1 << 16).contains(&sym_w) {
                    return err("anchura de símbolo inválida");
                }
                let (w, h) = (sym_w as usize, hc_height as usize);
                if huff && !refagg {
                    widths.push(w);
                    // Se rellenan después con el mapa colectivo.
                    new.push(Arc::new(Bitmap {
                        w: 0,
                        h: 0,
                        d: Vec::new(),
                    }));
                    continue;
                }
                let bm = if !refagg {
                    decode_generic(
                        &Generic {
                            w,
                            h,
                            template,
                            tpgdon: false,
                            at,
                            skip: None,
                        },
                        &mut mq,
                        &mut gb,
                    )?
                } else {
                    let ninst = if huff {
                        t_agg.as_ref().unwrap().decode(&mut rd)?
                    } else {
                        decode_int(&mut mq, ia.get("IAAI"))
                    }
                    .unwrap_or(0);
                    let mut syms = input.clone();
                    syms.extend(new.iter().cloned());
                    if ninst == 1 {
                        let (id, rdx, rdy) = if huff {
                            let id = rd.bits(code_len)? as usize;
                            let rdx = std_table(15).decode(&mut rd)?.unwrap_or(0);
                            let rdy = std_table(15).decode(&mut rd)?.unwrap_or(0);
                            (id, rdx, rdy)
                        } else {
                            let cx = ia
                                .map
                                .entry("IAID")
                                .or_insert_with(|| vec![0u8; 1usize << (code_len.min(30) + 1)]);
                            let id = decode_iaid(&mut mq, cx, code_len) as usize;
                            let rdx = decode_int(&mut mq, ia.get("IARDX")).unwrap_or(0);
                            let rdy = decode_int(&mut mq, ia.get("IARDY")).unwrap_or(0);
                            (id, rdx, rdy)
                        };
                        let reference = syms.get(id).ok_or("JBIG2: símbolo inexistente")?;
                        let rp = Refine {
                            w,
                            h,
                            template: rtemplate,
                            reference,
                            dx: rdx as isize,
                            dy: rdy as isize,
                            tpgron: false,
                            at: rat,
                        };
                        if huff {
                            let size = std_table(1).decode(&mut rd)?.unwrap_or(0).max(0) as usize;
                            rd.align();
                            let start = rd.byte_pos();
                            let end = (start + size).min(body.len());
                            let mut sub = Mq::new(&body[start..end]);
                            let b = decode_refine(&rp, &mut sub, &mut gr)?;
                            rd.pos = end * 8;
                            b
                        } else {
                            decode_refine(&rp, &mut mq, &mut gr)?
                        }
                    } else {
                        let tp = Text {
                            w,
                            h,
                            instances: ninst.max(0) as usize,
                            log_strips: 0,
                            syms: &syms,
                            code_len,
                            refine: true,
                            transposed: false,
                            ds_offset: 0,
                            refcorner: 1,
                            combop: 0,
                            defpixel: 0,
                            rtemplate,
                            rat,
                        };
                        if huff {
                            let th = TextHuff {
                                fs: std_table(6),
                                ds: std_table(8),
                                dt: std_table(11),
                                rdw: std_table(15),
                                rdh: std_table(15),
                                rdx: std_table(15),
                                rdy: std_table(15),
                                rsize: std_table(1),
                                ids: None,
                            };
                            decode_text(&tp, &mut Coder::Huff(&mut rd, &th), &mut gr)?
                        } else {
                            decode_text(&tp, &mut Coder::Arith(&mut mq, &mut ia), &mut gr)?
                        }
                    }
                };
                new.push(Arc::new(bm));
            }
            if huff && !refagg {
                // Mapa colectivo de toda la clase de altura.
                let size = t_bm.as_ref().unwrap().decode(&mut rd)?.unwrap_or(0).max(0) as usize;
                rd.align();
                let start = rd.byte_pos();
                let (tw, h) = (tot_w.max(0) as usize, hc_height as usize);
                let coll = if size == 0 {
                    let stride = tw.div_ceil(8);
                    let end = (start + stride * h).min(body.len());
                    rd.pos = end * 8;
                    Bitmap::from_packed(&body[start..end], tw, h)
                } else {
                    let end = (start + size).min(body.len());
                    rd.pos = end * 8;
                    decode_mmr(&body[start..end], tw, h).0
                };
                let mut x = 0usize;
                for (k, &w) in widths.iter().enumerate() {
                    new[first + k] = Arc::new(coll.crop(x, 0, w, h));
                    x += w;
                }
            }
        }

        // Símbolos exportados: rachas alternas de "no exportar" / "exportar".
        let mut flags_ex = Vec::with_capacity(cap(total));
        let mut cur = false;
        while flags_ex.len() < total {
            let run = if huff {
                std_table(1).decode(&mut rd)?
            } else {
                decode_int(&mut mq, ia.get("IAEX"))
            }
            .ok_or("JBIG2: OOB en exportación")?;
            if run < 0 || flags_ex.len() + run as usize > total {
                return err("exportación inválida");
            }
            flags_ex.extend(std::iter::repeat_n(cur, run as usize));
            cur = !cur;
        }
        let out: Vec<Arc<Bitmap>> = input
            .iter()
            .chain(new.iter())
            .zip(flags_ex)
            .filter(|(_, f)| *f)
            .map(|(b, _)| b.clone())
            .collect();
        Ok(out)
    }

    fn text_region(&mut self, s: &Segment, info: &RegionInfo) -> R<Bitmap> {
        let d = s.data;
        let flags = be16(d, 17)?;
        let huff = flags & 1 != 0;
        let refine = flags & 2 != 0;
        let log_strips = ((flags >> 2) & 3) as u32;
        let refcorner = ((flags >> 4) & 3) as u8;
        let transposed = flags & 0x40 != 0;
        let combop = ((flags >> 7) & 3) as u8;
        let defpixel = ((flags >> 9) & 1) as u8;
        let mut ds_offset = ((flags >> 10) & 0x1F) as i64;
        if ds_offset > 15 {
            ds_offset -= 32;
        }
        let rtemplate = ((flags >> 15) & 1) as usize;
        let mut p = 19;
        let hflags = if huff {
            let v = be16(d, p)?;
            p += 2;
            v
        } else {
            0
        };
        let rat = if refine && rtemplate == 0 {
            read_at(d, &mut p, 2)?
        } else {
            vec![(0, 0), (0, 0)]
        };
        let instances = be32(d, p)? as usize;
        p += 4;
        let syms = self.symbols_of(&s.refs);
        let mut code_len = 0u32;
        while (1usize << code_len) < syms.len() {
            code_len += 1;
        }
        if code_len > 24 {
            return err("demasiados símbolos");
        }
        let tp = Text {
            w: info.w,
            h: info.h,
            instances,
            log_strips,
            syms: &syms,
            code_len,
            refine,
            transposed,
            ds_offset,
            refcorner,
            combop,
            defpixel,
            rtemplate,
            rat: [rat[0], rat[1]],
        };
        let body = &d[p.min(d.len())..];
        let mut gr = vec![0u8; 1 << 13];
        if !huff {
            let mut mq = Mq::new(body);
            let mut ia = IaCtx::default();
            return decode_text(&tp, &mut Coder::Arith(&mut mq, &mut ia), &mut gr);
        }
        let mut custom = self.tables_of(&s.refs).into_iter();
        let mut pick = |sel: u16, a: usize, b: usize, c: usize| -> R<Table> {
            Ok(match sel {
                0 => std_table(a).clone(),
                1 if b > 0 => std_table(b).clone(),
                2 if c > 0 => std_table(c).clone(),
                _ => custom.next().ok_or("JBIG2: falta tabla propia")?,
            })
        };
        let fs = pick(hflags & 3, 6, 7, 0)?;
        let ds = pick((hflags >> 2) & 3, 8, 9, 10)?;
        let dt = pick((hflags >> 4) & 3, 11, 12, 13)?;
        let rdw = pick((hflags >> 6) & 3, 14, 15, 0)?;
        let rdh = pick((hflags >> 8) & 3, 14, 15, 0)?;
        let rdx = pick((hflags >> 10) & 3, 14, 15, 0)?;
        let rdy = pick((hflags >> 12) & 3, 14, 15, 0)?;
        let rsize = pick(((hflags >> 14) & 1) * 3, 1, 0, 0)?;
        // Códigos Huffman de los identificadores de símbolo (7.4.3.1.7).
        let mut rd = BitReader::new(body);
        let mut run_lines = Vec::with_capacity(35);
        for i in 0..35 {
            run_lines.push(Line {
                preflen: rd.bits(4)?,
                rangelen: 0,
                low: i,
                kind: LineKind::Normal,
            });
        }
        let runs = Table::build(run_lines);
        let mut lens: Vec<u32> = Vec::with_capacity(syms.len());
        while lens.len() < syms.len() {
            let c = runs.decode(&mut rd)?.unwrap_or(0);
            let (val, n) = match c {
                0..=31 => (c as u32, 1),
                32 => (
                    *lens.last().ok_or("JBIG2: repetición sin anterior")?,
                    rd.bits(2)? as usize + 3,
                ),
                33 => (0, rd.bits(3)? as usize + 3),
                _ => (0, rd.bits(7)? as usize + 11),
            };
            for _ in 0..n {
                if lens.len() < syms.len() {
                    lens.push(val);
                }
            }
        }
        rd.align();
        let ids = Table::build(
            lens.iter()
                .enumerate()
                .map(|(i, &l)| Line {
                    preflen: l,
                    rangelen: 0,
                    low: i as i64,
                    kind: LineKind::Normal,
                })
                .collect(),
        );
        let th = TextHuff {
            fs: &fs,
            ds: &ds,
            dt: &dt,
            rdw: &rdw,
            rdh: &rdh,
            rdx: &rdx,
            rdy: &rdy,
            rsize: &rsize,
            ids: Some(ids),
        };
        decode_text(&tp, &mut Coder::Huff(&mut rd, &th), &mut gr)
    }

    fn pattern_dict(&mut self, d: &[u8]) -> R<Vec<Arc<Bitmap>>> {
        let flags = *d.first().ok_or("JBIG2: cortado")?;
        let mmr = flags & 1 != 0;
        let template = ((flags >> 1) & 3) as usize;
        let pw = *d.get(1).ok_or("JBIG2: cortado")? as usize;
        let ph = *d.get(2).ok_or("JBIG2: cortado")? as usize;
        let graymax = be32(d, 3)? as usize;
        if graymax > 1 << 16 || pw == 0 || ph == 0 {
            return err("diccionario de patrones inválido");
        }
        let body = &d[7.min(d.len())..];
        let w = (graymax + 1) * pw;
        let coll = if mmr {
            decode_mmr(body, w, ph).0
        } else {
            let mut at = DEFAULT_AT[template];
            at[0] = (-(pw as i32) as i8, 0);
            let mut mq = Mq::new(body);
            let mut cx = gen_contexts(template);
            decode_generic(
                &Generic {
                    w,
                    h: ph,
                    template,
                    tpgdon: false,
                    at,
                    skip: None,
                },
                &mut mq,
                &mut cx,
            )?
        };
        Ok((0..=graymax)
            .map(|i| Arc::new(coll.crop(i * pw, 0, pw, ph)))
            .collect())
    }

    fn halftone_region(&mut self, s: &Segment, info: &RegionInfo) -> R<Bitmap> {
        let d = s.data;
        let flags = *d.get(17).ok_or("JBIG2: cortado")?;
        let mmr = flags & 1 != 0;
        let template = ((flags >> 1) & 3) as usize;
        let enable_skip = flags & 8 != 0;
        let combop = (flags >> 4) & 7;
        let defpixel = (flags >> 7) & 1;
        let gw = be32(d, 18)? as usize;
        let gh = be32(d, 22)? as usize;
        let gx = be32(d, 26)? as i32 as i64;
        let gy = be32(d, 30)? as i32 as i64;
        let rx = be16(d, 34)? as i64;
        let ry = be16(d, 36)? as i64;
        let pats: Vec<Arc<Bitmap>> = s
            .refs
            .iter()
            .find_map(|r| match self.stored.get(r) {
                Some(Stored::Patterns(p)) => Some(p.clone()),
                _ => None,
            })
            .ok_or("JBIG2: semitono sin patrones")?;
        if pats.is_empty() || gw.saturating_mul(gh) > 1 << 26 {
            return err("semitono inválido");
        }
        let (pw, ph) = (pats[0].w as i64, pats[0].h as i64);
        let mut bpp = 0u32;
        while (1usize << bpp) < pats.len() {
            bpp += 1;
        }
        let mut bm = Bitmap::new(info.w, info.h, defpixel)?;
        // Máscara de salto: celdas cuyo patrón cae fuera de la región.
        let skip = if enable_skip {
            let mut sk = Bitmap::new(gw, gh, 0)?;
            for m in 0..gh as i64 {
                for n in 0..gw as i64 {
                    let x = (gx + m * ry + n * rx) >> 8;
                    let y = (gy + m * rx - n * ry) >> 8;
                    if x + pw <= 0 || x >= info.w as i64 || y + ph <= 0 || y >= info.h as i64 {
                        sk.d[(m * gw as i64 + n) as usize] = 1;
                    }
                }
            }
            Some(sk)
        } else {
            None
        };
        // Imagen en escala de grises por planos de bits en código Gray (C.5).
        let body = &d[38.min(d.len())..];
        let mut planes: Vec<Bitmap> = Vec::with_capacity(cap(bpp as usize));
        let mut at = DEFAULT_AT[template];
        if template <= 1 {
            at[0] = (3, -1);
        } else {
            at[0] = (2, -1);
        }
        let mut mq = Mq::new(body);
        let mut cx = gen_contexts(template);
        let mut off = 0usize;
        for _ in 0..bpp {
            let plane = if mmr {
                let (b, used) = decode_mmr(&body[off.min(body.len())..], gw, gh);
                off += used;
                b
            } else {
                decode_generic(
                    &Generic {
                        w: gw,
                        h: gh,
                        template,
                        tpgdon: false,
                        at,
                        skip: skip.as_ref(),
                    },
                    &mut mq,
                    &mut cx,
                )?
            };
            planes.push(plane);
        }
        // planes[0] es el más significativo; se deshace el código Gray.
        for j in 1..planes.len() {
            let (a, b) = planes.split_at_mut(j);
            let prev = &a[j - 1];
            for (v, p) in b[0].d.iter_mut().zip(&prev.d) {
                *v ^= *p;
            }
        }
        for m in 0..gh {
            for n in 0..gw {
                let mut g = 0usize;
                for pl in &planes {
                    g = (g << 1) | pl.d[m * gw + n] as usize;
                }
                let pat = &pats[g.min(pats.len() - 1)];
                let x = (gx + m as i64 * ry + n as i64 * rx) >> 8;
                let y = (gy + m as i64 * rx - n as i64 * ry) >> 8;
                bm.compose(pat, x, y, combop);
            }
        }
        Ok(bm)
    }
}

fn generic_region(d: &[u8], info: &RegionInfo) -> R<Bitmap> {
    let flags = *d.get(17).ok_or("JBIG2: cortado")?;
    let mmr = flags & 1 != 0;
    let template = ((flags >> 1) & 3) as usize;
    let tpgdon = flags & 8 != 0;
    let mut p = 18;
    let mut h = info.h;
    if h == 0xFFFF_FFFF && d.len() >= 4 {
        // Altura desconocida: viene al final, tras el marcador.
        h = be32(d, d.len() - 4)? as usize;
    }
    if mmr {
        return Ok(decode_mmr(&d[p.min(d.len())..], info.w, h).0);
    }
    let at = read_at(d, &mut p, if template == 0 { 4 } else { 1 })?;
    let mut mq = Mq::new(&d[p.min(d.len())..]);
    let mut cx = gen_contexts(template);
    decode_generic(
        &Generic {
            w: info.w,
            h,
            template,
            tpgdon,
            at: at4(&at),
            skip: None,
        },
        &mut mq,
        &mut cx,
    )
}

/// Decodifica un stream `/JBIG2Decode` (con sus `/JBIG2Globals`).
/// Devuelve (ancho, alto, filas empaquetadas con 0 = negro).
pub fn decode(data: &[u8], globals: Option<&[u8]>) -> R<(usize, usize, Vec<u8>)> {
    let mut dec = Decoder {
        stored: HashMap::new(),
        page: None,
    };
    if let Some(g) = globals {
        for s in parse_segments(g)? {
            dec.segment(&s)?;
        }
    }
    for s in parse_segments(data)? {
        if s.kind == 49 {
            break; // fin de página: en PDF solo hay una
        }
        dec.segment(&s)?;
    }
    let page = dec.page.ok_or("JBIG2: sin página")?;
    Ok((page.bm.w, page.bm.h, page.bm.to_pdf()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Secuencia de prueba del codificador aritmético (T.88, anexo H.2).
    #[test]
    fn mq_secuencia_de_la_norma() {
        let encoded: [u8; 30] = [
            0x84, 0xC7, 0x3B, 0xFC, 0xE1, 0xA1, 0x43, 0x04, 0x02, 0x20, 0x00, 0x00, 0x41, 0x0D,
            0xBB, 0x86, 0xF4, 0x31, 0x7F, 0xFF, 0x88, 0xFF, 0x37, 0x47, 0x1A, 0xDB, 0x6A, 0xDF,
            0xFF, 0xAC,
        ];
        let expected: [u8; 32] = [
            0x00, 0x02, 0x00, 0x51, 0x00, 0x00, 0x00, 0xC0, 0x03, 0x52, 0x87, 0x2A, 0xAA, 0xAA,
            0xAA, 0xAA, 0x82, 0xC0, 0x20, 0x00, 0xFC, 0xD7, 0x9E, 0xF6, 0xBF, 0x7F, 0xED, 0x90,
            0x4F, 0x46, 0xA3, 0xBF,
        ];
        let mut mq = Mq::new(&encoded);
        let mut cx = [0u8; 1];
        for (i, &byte) in expected.iter().enumerate() {
            let mut v = 0u8;
            for _ in 0..8 {
                v = (v << 1) | mq.bit(&mut cx, 0);
            }
            assert_eq!(v, byte, "byte {i}");
        }
    }

    /// Las tablas estándar con códigos canónicos dan los códigos de la norma.
    #[test]
    fn tablas_huffman_estandar() {
        // B.1: 0 → "0" + 4 bits; 16 → "10" + 8 bits.
        let t = std_table(1);
        let data = [0b0_0101_10_0u8, 0b0000011_0];
        let mut r = BitReader::new(&data);
        assert_eq!(t.decode(&mut r).unwrap(), Some(5));
        assert_eq!(t.decode(&mut r).unwrap(), Some(16 + 3));
        // B.2: OOB es 111111.
        let t = std_table(2);
        let data = [0b111111_00u8];
        let mut r = BitReader::new(&data);
        assert_eq!(t.decode(&mut r).unwrap(), None);
        // B.3: -256..-1 con prefijo 11111110 + 8 bits.
        let t = std_table(3);
        let data = [0b11111110u8, 0x05];
        let mut r = BitReader::new(&data);
        assert_eq!(t.decode(&mut r).unwrap(), Some(-251));
    }
}
