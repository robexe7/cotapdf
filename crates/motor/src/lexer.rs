//! Tokenizador PDF. Trabaja directamente sobre los bytes del fichero mapeado:
//! las palabras clave (operadores de dibujo incluidos) se devuelven como slices
//! sin copiar, porque en un plano puede haber millones de ellas.

use crate::error::{Error, Result};

/// Tabla de clasificación de bytes PDF (0 = regular, 1 = espacio, 2 = delimitador).
const CHAR_CLASS: [u8; 256] = {
    let mut t = [0u8; 256];
    t[b' ' as usize] = 1;
    t[b'\n' as usize] = 1;
    t[b'\r' as usize] = 1;
    t[b'\t' as usize] = 1;
    t[b'\x0c' as usize] = 1;
    t[b'\0' as usize] = 1;
    t[b'(' as usize] = 2;
    t[b')' as usize] = 2;
    t[b'<' as usize] = 2;
    t[b'>' as usize] = 2;
    t[b'[' as usize] = 2;
    t[b']' as usize] = 2;
    t[b'{' as usize] = 2;
    t[b'}' as usize] = 2;
    t[b'/' as usize] = 2;
    t[b'%' as usize] = 2;
    t
};

#[inline]
pub fn is_whitespace(b: u8) -> bool {
    CHAR_CLASS[b as usize] == 1
}

#[inline]
pub fn is_delimiter(b: u8) -> bool {
    CHAR_CLASS[b as usize] == 2
}

#[inline]
pub fn is_regular(b: u8) -> bool {
    CHAR_CLASS[b as usize] == 0
}

#[inline]
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Token<'a> {
    Int(i64),
    Real(f64),
    Name(Vec<u8>),
    String(Vec<u8>),
    ArrayStart,
    ArrayEnd,
    DictStart,
    DictEnd,
    BraceOpen,
    BraceClose,
    /// Palabra clave u operador: `obj`, `R`, `true`, `re`, `Tj`...
    Keyword(&'a [u8]),
}

pub struct Lexer<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Lexer { data, pos: 0 }
    }

    pub fn at(data: &'a [u8], pos: usize) -> Self {
        Lexer { data, pos }
    }

    #[inline]
    pub fn pos(&self) -> usize {
        self.pos
    }

    #[inline]
    pub fn set_pos(&mut self, pos: usize) {
        self.pos = pos;
    }

    #[inline]
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Salta espacios y comentarios.
    #[inline]
    pub fn skip_ws(&mut self) {
        let d = self.data;
        loop {
            while self.pos < d.len() && is_whitespace(d[self.pos]) {
                self.pos += 1;
            }
            if self.pos < d.len() && d[self.pos] == b'%' {
                while self.pos < d.len() && d[self.pos] != b'\n' && d[self.pos] != b'\r' {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    /// Siguiente token, o `None` al final de los datos.
    #[allow(clippy::should_implement_trait)] // devuelve Result, no encaja con Iterator
    pub fn next(&mut self) -> Result<Option<Token<'a>>> {
        self.skip_ws();
        let d = self.data;
        if self.pos >= d.len() {
            return Ok(None);
        }
        let b = d[self.pos];
        let tok = match b {
            b'[' => {
                self.pos += 1;
                Token::ArrayStart
            }
            b']' => {
                self.pos += 1;
                Token::ArrayEnd
            }
            b'{' => {
                self.pos += 1;
                Token::BraceOpen
            }
            b'}' => {
                self.pos += 1;
                Token::BraceClose
            }
            b'<' => {
                if d.get(self.pos + 1) == Some(&b'<') {
                    self.pos += 2;
                    Token::DictStart
                } else {
                    self.hex_string()
                }
            }
            b'>' => {
                if d.get(self.pos + 1) == Some(&b'>') {
                    self.pos += 2;
                    Token::DictEnd
                } else {
                    self.pos += 1;
                    return Err(Error::syntax(format!("'>' suelto en {}", self.pos - 1)));
                }
            }
            b'(' => self.literal_string(),
            b')' => {
                self.pos += 1;
                return Err(Error::syntax(format!("')' suelto en {}", self.pos - 1)));
            }
            b'/' => self.name(),
            b'0'..=b'9' | b'+' | b'-' | b'.' => self.number(),
            _ => self.keyword(),
        };
        Ok(Some(tok))
    }

    fn keyword(&mut self) -> Token<'a> {
        let d = self.data;
        let start = self.pos;
        while self.pos < d.len() && is_regular(d[self.pos]) {
            self.pos += 1;
        }
        if self.pos == start {
            self.pos += 1;
        }
        Token::Keyword(&d[start..self.pos])
    }

    fn number(&mut self) -> Token<'a> {
        const POW10_INV: [f64; 16] = [
            1.0, 1e-1, 1e-2, 1e-3, 1e-4, 1e-5, 1e-6, 1e-7, 1e-8, 1e-9, 1e-10, 1e-11, 1e-12, 1e-13,
            1e-14, 1e-15,
        ];
        let d = self.data;
        let len = d.len();
        let start = self.pos;
        let mut i = self.pos;
        let mut neg = false;
        // Tolera basura habitual como "--5" o "+-5".
        while i < len && (d[i] == b'-' || d[i] == b'+') {
            if d[i] == b'-' {
                neg = !neg;
            }
            i += 1;
        }
        let mut int: i64 = 0;
        let mut int_f: f64 = 0.0;
        let mut idigits = 0usize;
        while i < len {
            let b = d[i].wrapping_sub(b'0');
            if b > 9 {
                break;
            }
            if idigits < 18 {
                int = int * 10 + b as i64;
            } else {
                if idigits == 18 {
                    int_f = int as f64;
                }
                int_f = int_f * 10.0 + b as f64;
            }
            idigits += 1;
            i += 1;
        }
        let mut is_real = false;
        let mut frac: u64 = 0;
        let mut fdigits = 0usize;
        let mut fdigits_total = 0usize;
        if i < len && d[i] == b'.' {
            is_real = true;
            i += 1;
            while i < len {
                let b = d[i].wrapping_sub(b'0');
                if b > 9 {
                    break;
                }
                if fdigits < 15 {
                    frac = frac * 10 + b as u64;
                    fdigits += 1;
                }
                fdigits_total += 1;
                i += 1;
            }
        }
        if idigits + fdigits_total == 0 {
            // No era un número ("-" o "." sueltos): lo tratamos como palabra clave.
            self.pos = start;
            return self.keyword();
        }
        self.pos = i;
        if is_real || idigits > 18 {
            let base = if idigits > 18 { int_f } else { int as f64 };
            let v = base + frac as f64 * POW10_INV[fdigits];
            Token::Real(if neg { -v } else { v })
        } else {
            Token::Int(if neg { -int } else { int })
        }
    }

    fn name(&mut self) -> Token<'a> {
        let d = self.data;
        self.pos += 1; // '/'
        let mut out = Vec::with_capacity(16);
        while self.pos < d.len() && is_regular(d[self.pos]) {
            let c = d[self.pos];
            if c == b'#' {
                if let (Some(h), Some(l)) = (
                    d.get(self.pos + 1).and_then(|&x| hex_val(x)),
                    d.get(self.pos + 2).and_then(|&x| hex_val(x)),
                ) {
                    out.push(h << 4 | l);
                    self.pos += 3;
                    continue;
                }
            }
            out.push(c);
            self.pos += 1;
        }
        Token::Name(out)
    }

    fn literal_string(&mut self) -> Token<'a> {
        let d = self.data;
        self.pos += 1; // '('
        let mut out = Vec::new();
        let mut depth = 1usize;
        while self.pos < d.len() {
            let c = d[self.pos];
            self.pos += 1;
            match c {
                b'(' => {
                    depth += 1;
                    out.push(c);
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    out.push(c);
                }
                b'\\' => {
                    let Some(&e) = d.get(self.pos) else { break };
                    self.pos += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'\r' => {
                            if d.get(self.pos) == Some(&b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut v = (e - b'0') as u32;
                            for _ in 0..2 {
                                match d.get(self.pos) {
                                    Some(&o @ b'0'..=b'7') => {
                                        v = v * 8 + (o - b'0') as u32;
                                        self.pos += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push((v & 0xff) as u8);
                        }
                        other => out.push(other),
                    }
                }
                b'\r' => {
                    // Fin de línea dentro de una cadena: se normaliza a \n.
                    out.push(b'\n');
                    if d.get(self.pos) == Some(&b'\n') {
                        self.pos += 1;
                    }
                }
                _ => out.push(c),
            }
        }
        Token::String(out)
    }

    fn hex_string(&mut self) -> Token<'a> {
        let d = self.data;
        self.pos += 1; // '<'
        let mut out = Vec::new();
        let mut hi: Option<u8> = None;
        while self.pos < d.len() {
            let c = d[self.pos];
            self.pos += 1;
            if c == b'>' {
                break;
            }
            if let Some(v) = hex_val(c) {
                match hi.take() {
                    Some(h) => out.push(h << 4 | v),
                    None => hi = Some(v),
                }
            }
        }
        if let Some(h) = hi {
            out.push(h << 4);
        }
        Token::String(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(src: &[u8]) -> Vec<Token<'_>> {
        let mut l = Lexer::new(src);
        let mut v = vec![];
        while let Some(t) = l.next().unwrap() {
            v.push(t);
        }
        v
    }

    #[test]
    fn numeros() {
        assert_eq!(
            all(b"12 -3 +4 .5 -.25 6. --7"),
            vec![
                Token::Int(12),
                Token::Int(-3),
                Token::Int(4),
                Token::Real(0.5),
                Token::Real(-0.25),
                Token::Real(6.0),
                Token::Int(7),
            ]
        );
    }

    #[test]
    fn nombres_y_cadenas() {
        assert_eq!(
            all(b"/Type /A#20B (hola (anidado) \\(x\\) \\101) <48 6F6c61> <ABC>"),
            vec![
                Token::Name(b"Type".to_vec()),
                Token::Name(b"A B".to_vec()),
                Token::String(b"hola (anidado) (x) A".to_vec()),
                Token::String(b"Hola".to_vec()),
                Token::String(vec![0xAB, 0xC0]),
            ]
        );
    }

    #[test]
    fn estructura_y_comentarios() {
        assert_eq!(
            all(b"<< /K [1 2] >> % comentario\n obj R"),
            vec![
                Token::DictStart,
                Token::Name(b"K".to_vec()),
                Token::ArrayStart,
                Token::Int(1),
                Token::Int(2),
                Token::ArrayEnd,
                Token::DictEnd,
                Token::Keyword(b"obj"),
                Token::Keyword(b"R"),
            ]
        );
    }
}
