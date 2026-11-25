//! Decodificador CCITT de fax (ITU-T T.4 y T.6): Grupo 3 en 1D (MH),
//! Grupo 3 en 2D (MR) y Grupo 4 (MMR). Es el formato de casi todos los
//! escaneos en blanco y negro antiguos, y JBIG2 lo reutiliza (MMR).
//!
//! Salida: filas empaquetadas a 1 bit por píxel, de `ceil(columnas/8)` bytes.

/// Parámetros de `/DecodeParms` del filtro `/CCITTFaxDecode`.
#[derive(Debug, Clone)]
pub struct Params {
    /// < 0: Grupo 4; 0: Grupo 3 1D; > 0: Grupo 3 mixto 1D/2D.
    pub k: i64,
    pub columns: usize,
    /// 0 = desconocido (hasta el final de los datos).
    pub rows: usize,
    pub end_of_block: bool,
    pub byte_align: bool,
    /// true: los bits a 1 son negros. Por defecto (PDF) el negro es 0.
    pub black_is_1: bool,
}

impl Default for Params {
    fn default() -> Params {
        Params {
            k: 0,
            columns: 1728,
            rows: 0,
            end_of_block: true,
            byte_align: false,
            black_is_1: false,
        }
    }
}

// --- Tablas de códigos (longitud en bits, código, longitud de racha) ---

const WHITE_TERM: [(u8, u16); 64] = [
    (8, 0b00110101), (6, 0b000111), (4, 0b0111), (4, 0b1000), (4, 0b1011), (4, 0b1100),
    (4, 0b1110), (4, 0b1111), (5, 0b10011), (5, 0b10100), (5, 0b00111), (5, 0b01000),
    (6, 0b001000), (6, 0b000011), (6, 0b110100), (6, 0b110101), (6, 0b101010), (6, 0b101011),
    (7, 0b0100111), (7, 0b0001100), (7, 0b0001000), (7, 0b0010111), (7, 0b0000011),
    (7, 0b0000100), (7, 0b0101000), (7, 0b0101011), (7, 0b0010011), (7, 0b0100100),
    (7, 0b0011000), (8, 0b00000010), (8, 0b00000011), (8, 0b00011010), (8, 0b00011011),
    (8, 0b00010010), (8, 0b00010011), (8, 0b00010100), (8, 0b00010101), (8, 0b00010110),
    (8, 0b00010111), (8, 0b00101000), (8, 0b00101001), (8, 0b00101010), (8, 0b00101011),
    (8, 0b00101100), (8, 0b00101101), (8, 0b00000100), (8, 0b00000101), (8, 0b00001010),
    (8, 0b00001011), (8, 0b01010010), (8, 0b01010011), (8, 0b01010100), (8, 0b01010101),
    (8, 0b00100100), (8, 0b00100101), (8, 0b01011000), (8, 0b01011001), (8, 0b01011010),
    (8, 0b01011011), (8, 0b01001010), (8, 0b01001011), (8, 0b00110010), (8, 0b00110011),
    (8, 0b00110100),
];

/// Rachas de 64, 128, ..., 1728 en blanco.
const WHITE_MAKEUP: [(u8, u16); 27] = [
    (5, 0b11011), (5, 0b10010), (6, 0b010111), (7, 0b0110111), (8, 0b00110110),
    (8, 0b00110111), (8, 0b01100100), (8, 0b01100101), (8, 0b01101000), (8, 0b01100111),
    (9, 0b011001100), (9, 0b011001101), (9, 0b011010010), (9, 0b011010011), (9, 0b011010100),
    (9, 0b011010101), (9, 0b011010110), (9, 0b011010111), (9, 0b011011000), (9, 0b011011001),
    (9, 0b011011010), (9, 0b011011011), (9, 0b010011000), (9, 0b010011001), (9, 0b010011010),
    (6, 0b011000), (9, 0b010011011),
];

const BLACK_TERM: [(u8, u16); 64] = [
    (10, 0b0000110111), (3, 0b010), (2, 0b11), (2, 0b10), (3, 0b011), (4, 0b0011), (4, 0b0010),
    (5, 0b00011), (6, 0b000101), (6, 0b000100), (7, 0b0000100), (7, 0b0000101), (7, 0b0000111),
    (8, 0b00000100), (8, 0b00000111), (9, 0b000011000), (10, 0b0000010111), (10, 0b0000011000),
    (10, 0b0000001000), (11, 0b00001100111), (11, 0b00001101000), (11, 0b00001101100),
    (11, 0b00000110111), (11, 0b00000101000), (11, 0b00000010111), (11, 0b00000011000),
    (12, 0b000011001010), (12, 0b000011001011), (12, 0b000011001100), (12, 0b000011001101),
    (12, 0b000001101000), (12, 0b000001101001), (12, 0b000001101010), (12, 0b000001101011),
    (12, 0b000011010010), (12, 0b000011010011), (12, 0b000011010100), (12, 0b000011010101),
    (12, 0b000011010110), (12, 0b000011010111), (12, 0b000001101100), (12, 0b000001101101),
    (12, 0b000011011010), (12, 0b000011011011), (12, 0b000001010100), (12, 0b000001010101),
    (12, 0b000001010110), (12, 0b000001010111), (12, 0b000001100100), (12, 0b000001100101),
    (12, 0b000001010010), (12, 0b000001010011), (12, 0b000000100100), (12, 0b000000110111),
    (12, 0b000000111000), (12, 0b000000100111), (12, 0b000000101000), (12, 0b000001011000),
    (12, 0b000001011001), (12, 0b000000101011), (12, 0b000000101100), (12, 0b000001011010),
    (12, 0b000001100110), (12, 0b000001100111),
];

const BLACK_MAKEUP: [(u8, u16); 27] = [
    (10, 0b0000001111), (12, 0b000011001000), (12, 0b000011001001), (12, 0b000001011011),
    (12, 0b000000110011), (12, 0b000000110100), (12, 0b000000110101), (13, 0b0000001101100),
    (13, 0b0000001101101), (13, 0b0000001001010), (13, 0b0000001001011), (13, 0b0000001001100),
    (13, 0b0000001001101), (13, 0b0000001110010), (13, 0b0000001110011), (13, 0b0000001110100),
    (13, 0b0000001110101), (13, 0b0000001110110), (13, 0b0000001110111), (13, 0b0000001010010),
    (13, 0b0000001010011), (13, 0b0000001010100), (13, 0b0000001010101), (13, 0b0000001011010),
    (13, 0b0000001011011), (13, 0b0000001100100), (13, 0b0000001100101),
];

/// Rachas de 1792, 1856, ..., 2560 (comunes a blanco y negro).
const EXT_MAKEUP: [(u8, u16); 13] = [
    (11, 0b00000001000), (11, 0b00000001100), (11, 0b00000001101), (12, 0b000000010010),
    (12, 0b000000010011), (12, 0b000000010100), (12, 0b000000010101), (12, 0b000000010110),
    (12, 0b000000010111), (12, 0b000000011100), (12, 0b000000011101), (12, 0b000000011110),
    (12, 0b000000011111),
];

const LOOKUP_BITS: u32 = 13;

/// Entrada de la tabla de búsqueda directa: (bits del código, racha); 0 bits = inválido.
#[derive(Clone, Copy, Default)]
struct Entry {
    len: u8,
    run: u16,
}

struct Tables {
    white: Vec<Entry>,
    black: Vec<Entry>,
}

fn fill(t: &mut [Entry], len: u8, code: u16, run: u16) {
    let shift = LOOKUP_BITS - len as u32;
    let start = (code as usize) << shift;
    for e in &mut t[start..start + (1usize << shift)] {
        *e = Entry { len, run };
    }
}

fn build(term: &[(u8, u16); 64], makeup: &[(u8, u16); 27]) -> Vec<Entry> {
    let mut t = vec![Entry::default(); 1 << LOOKUP_BITS];
    for (run, &(len, code)) in term.iter().enumerate() {
        fill(&mut t, len, code, run as u16);
    }
    for (i, &(len, code)) in makeup.iter().enumerate() {
        fill(&mut t, len, code, (i as u16 + 1) * 64);
    }
    for (i, &(len, code)) in EXT_MAKEUP.iter().enumerate() {
        fill(&mut t, len, code, 1792 + i as u16 * 64);
    }
    t
}

fn tables() -> &'static Tables {
    static T: std::sync::OnceLock<Tables> = std::sync::OnceLock::new();
    T.get_or_init(|| Tables {
        white: build(&WHITE_TERM, &WHITE_MAKEUP),
        black: build(&BLACK_TERM, &BLACK_MAKEUP),
    })
}

/// Lector de bits (el más significativo primero). Más allá del final lee ceros.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize, // en bits
}

impl<'a> Bits<'a> {
    #[inline]
    fn peek(&self, n: u32) -> u32 {
        // Hasta 24 bits.
        let byte = self.pos >> 3;
        let mut v = 0u32;
        for i in 0..4 {
            v = (v << 8) | self.data.get(byte + i).copied().unwrap_or(0) as u32;
        }
        (v << (self.pos & 7)) >> (32 - n)
    }

    #[inline]
    fn skip(&mut self, n: u32) {
        self.pos += n as usize;
    }

    fn at_end(&self) -> bool {
        self.pos >= self.data.len() * 8
    }

    fn align(&mut self) {
        self.pos = (self.pos + 7) & !7;
    }
}

/// Modos de la codificación 2D.
enum Mode {
    Pass,
    Horizontal,
    Vertical(i32),
    /// Código EOL (fin de línea) o EOFB.
    Eol,
}

fn read_mode(b: &mut Bits) -> Option<Mode> {
    let v = b.peek(7);
    let (len, m) = if v & 0x40 != 0 {
        (1, Mode::Vertical(0))
    } else if v & 0x20 != 0 {
        // 01x
        (3, if v & 0x10 != 0 { Mode::Vertical(1) } else { Mode::Vertical(-1) })
    } else if v & 0x10 != 0 {
        (3, Mode::Horizontal) // 001
    } else if v & 0x08 != 0 {
        (4, Mode::Pass) // 0001
    } else if v & 0x04 != 0 {
        // 00001x
        (6, if v & 0x02 != 0 { Mode::Vertical(2) } else { Mode::Vertical(-2) })
    } else if v & 0x02 != 0 {
        // 000001x
        (7, if v & 0x01 != 0 { Mode::Vertical(3) } else { Mode::Vertical(-3) })
    } else if b.peek(12) == 1 {
        (12, Mode::Eol)
    } else {
        return None; // extensiones (modo sin comprimir): no soportado
    };
    b.skip(len);
    Some(m)
}

/// Lee una racha completa (códigos de relleno + terminal) del color indicado.
fn read_run(b: &mut Bits, black: bool) -> Option<usize> {
    let t = tables();
    let table = if black { &t.black } else { &t.white };
    let mut total = 0usize;
    loop {
        let e = table[b.peek(LOOKUP_BITS) as usize];
        if e.len == 0 {
            return None;
        }
        b.skip(e.len as u32);
        total += e.run as usize;
        if e.run < 64 {
            return Some(total);
        }
    }
}

/// Si viene un EOL (con o sin bits de relleno delante), lo consume.
fn skip_eol(b: &mut Bits) -> bool {
    // 11 o más ceros seguidos de un 1.
    if b.peek(11) != 0 {
        return false;
    }
    let start = b.pos;
    while !b.at_end() && b.peek(1) == 0 {
        b.skip(1);
    }
    if b.at_end() {
        b.pos = start;
        return false;
    }
    b.skip(1);
    true
}

/// Decodifica un stream CCITT completo.
pub fn decode(data: &[u8], p: &Params) -> Vec<u8> {
    decode_inner(data, p).0
}

/// Decodifica un mapa de bits MMR (Grupo 4) de JBIG2: 1 = negro. Devuelve
/// también los bytes consumidos (incluido el EOFB si lo hay).
pub fn decode_mmr(data: &[u8], width: usize, height: usize) -> (Vec<u8>, usize) {
    let p = Params {
        k: -1,
        columns: width,
        rows: height,
        end_of_block: true,
        byte_align: false,
        black_is_1: true,
    };
    let (out, bits) = decode_inner(data, &p);
    let mut b = Bits { data, pos: bits };
    if b.peek(24) == 0x001001 {
        b.skip(24);
    }
    (out, b.pos.div_ceil(8).min(data.len()))
}

fn decode_inner(data: &[u8], p: &Params) -> (Vec<u8>, usize) {
    let cols = p.columns.clamp(1, 1 << 20);
    let stride = cols.div_ceil(8);
    // Las filas vienen del fichero: no se reserva a ciegas.
    let mut out: Vec<u8> = Vec::with_capacity(stride.saturating_mul(p.rows.max(1)).min(64 << 20));
    let mut b = Bits { data, pos: 0 };
    // Cambios de color de la línea de referencia y de la actual: posiciones
    // donde empieza cada tramo, alternando negro, blanco, negro... Se terminan
    // con dos centinelas en `cols`.
    let mut refl: Vec<usize> = vec![cols, cols];
    let mut cur: Vec<usize> = Vec::with_capacity(cols + 2);
    let mut row = 0usize;
    let max_rows = if p.rows > 0 { p.rows } else { usize::MAX };

    while row < max_rows {
        if p.byte_align && p.k < 0 {
            b.align();
        }
        // ¿Fin de los datos? (con filas desconocidas)
        if b.at_end() {
            break;
        }
        let mut two_d = p.k < 0;
        if p.k >= 0 {
            if p.byte_align {
                // Con alineación, el EOL acaba en frontera de byte: los ceros
                // de relleno los salta skip_eol.
                let save = b.pos;
                if !skip_eol(&mut b) {
                    b.pos = save;
                    b.align();
                }
            }
            let mut eols = 0;
            while skip_eol(&mut b) {
                eols += 1;
            }
            if eols >= 2 && p.end_of_block {
                break; // RTC: fin de la página
            }
            if p.k > 0 {
                two_d = b.peek(1) == 0;
                b.skip(1);
            }
        } else if b.peek(24) == 0x001001 && p.end_of_block {
            break; // EOFB del Grupo 4
        }

        cur.clear();
        let ok = if two_d {
            decode_2d(&mut b, &refl, &mut cur, cols)
        } else {
            decode_1d(&mut b, &mut cur, cols)
        };
        if !ok && cur.is_empty() && b.at_end() {
            break;
        }
        // Pinta la fila.
        let start = out.len();
        out.resize(start + stride, 0);
        let line = &mut out[start..];
        let mut i = 0;
        while i < cur.len() {
            let a = cur[i].min(cols);
            let e = cur.get(i + 1).copied().unwrap_or(cols).min(cols);
            set_bits(line, a, e);
            i += 2;
        }
        if !p.black_is_1 {
            for v in line.iter_mut() {
                *v = !*v;
            }
            // Bits sobrantes del último byte a 1 (blanco), por limpieza.
        }
        row += 1;
        refl.clear();
        refl.extend_from_slice(&cur);
        refl.push(cols);
        refl.push(cols);
        if !ok {
            // Datos dañados: lo que queda se pinta en blanco.
            break;
        }
    }
    if p.rows > 0 && row < p.rows && stride.saturating_mul(p.rows) <= 1 << 30 {
        let white = if p.black_is_1 { 0 } else { 0xFF };
        out.resize(stride * p.rows, white);
    }
    (out, b.pos)
}

/// Pone a 1 los bits [a, e) de una fila.
fn set_bits(line: &mut [u8], a: usize, e: usize) {
    if a >= e {
        return;
    }
    let (mut x, e) = (a, e);
    while x < e && x % 8 != 0 {
        line[x / 8] |= 0x80 >> (x % 8);
        x += 1;
    }
    while x + 8 <= e {
        line[x / 8] = 0xFF;
        x += 8;
    }
    while x < e {
        line[x / 8] |= 0x80 >> (x % 8);
        x += 1;
    }
}

/// Fila codificada en 1D (rachas alternas blanco/negro). Devuelve false si
/// los datos estaban dañados.
fn decode_1d(b: &mut Bits, cur: &mut Vec<usize>, cols: usize) -> bool {
    let mut x = 0usize;
    let mut black = false;
    while x < cols {
        let Some(run) = read_run(b, black) else {
            return false;
        };
        x = (x + run).min(cols);
        cur.push(x);
        black = !black;
    }
    while cur.last() == Some(&cols) {
        cur.pop();
    }
    true
}

/// Fila codificada en 2D respecto de la de referencia.
fn decode_2d(b: &mut Bits, refl: &[usize], cur: &mut Vec<usize>, cols: usize) -> bool {
    // a0 empieza en -1 (antes del primer píxel).
    let mut a0: isize = -1;
    let mut black = false;
    let mut ri = 0usize;
    while a0 < cols as isize {
        // b1: primer cambio de la referencia a la derecha de a0 y de color
        // opuesto al actual (en refl, los índices pares empiezan negro).
        while ri > 0 && refl[ri - 1] as isize > a0 {
            ri -= 1;
        }
        while ri < refl.len() && refl[ri] as isize <= a0 {
            ri += 1;
        }
        if ri < refl.len() && (ri % 2 == 1) != black {
            ri += 1;
        }
        let b1 = refl.get(ri).copied().unwrap_or(cols);
        let b2 = refl.get(ri + 1).copied().unwrap_or(cols);
        let Some(mode) = read_mode(b) else {
            return false;
        };
        match mode {
            Mode::Pass => a0 = b2 as isize,
            Mode::Horizontal => {
                let start = a0.max(0) as usize;
                let Some(r1) = read_run(b, black) else {
                    return false;
                };
                let Some(r2) = read_run(b, !black) else {
                    return false;
                };
                let a1 = (start + r1).min(cols);
                let a2 = (a1 + r2).min(cols);
                cur.push(a1);
                cur.push(a2);
                a0 = a2 as isize;
            }
            Mode::Vertical(d) => {
                let floor = cur.last().copied().unwrap_or(0) as isize;
                let a1 = (b1 as isize + d as isize).clamp(floor, cols as isize);
                cur.push(a1 as usize);
                a0 = a1;
                black = !black;
            }
            Mode::Eol => return false,
        }
    }
    while cur.last() == Some(&cols) {
        cur.pop();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefix_free(codes: &[(u8, u16)]) {
        for (i, &(la, ca)) in codes.iter().enumerate() {
            for (j, &(lb, cb)) in codes.iter().enumerate() {
                if i == j {
                    continue;
                }
                if la <= lb && (cb >> (lb - la)) == ca {
                    panic!("código {i} ({la},{ca:b}) es prefijo de {j} ({lb},{cb:b})");
                }
            }
        }
    }

    #[test]
    fn tablas_sin_prefijos() {
        let mut w: Vec<(u8, u16)> = WHITE_TERM.to_vec();
        w.extend_from_slice(&WHITE_MAKEUP);
        w.extend_from_slice(&EXT_MAKEUP);
        prefix_free(&w);
        let mut k: Vec<(u8, u16)> = BLACK_TERM.to_vec();
        k.extend_from_slice(&BLACK_MAKEUP);
        k.extend_from_slice(&EXT_MAKEUP);
        prefix_free(&k);
    }
}
