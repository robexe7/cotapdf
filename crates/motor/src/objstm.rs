//! Object streams (PDF 1.5+): muchos objetos pequeños comprimidos juntos.

use crate::error::{Error, Result};
use crate::lexer::{Lexer, Token};
use crate::object::Dict;

pub struct ObjStm {
    /// Datos ya descomprimidos.
    pub data: Vec<u8>,
    /// Desplazamiento donde empieza el primer objeto.
    pub first: usize,
    /// (número de objeto, desplazamiento relativo a `first`).
    pub offsets: Vec<(u32, usize)>,
}

impl ObjStm {
    pub fn parse(data: Vec<u8>, dict: &Dict) -> Result<ObjStm> {
        let n = dict.get_int(b"N").unwrap_or(0).max(0) as usize;
        let first = dict.get_int(b"First").unwrap_or(0).max(0) as usize;
        if first > data.len() {
            return Err(Error::invalid("ObjStm con /First fuera de rango"));
        }
        let mut offsets = Vec::with_capacity(n.min(1 << 16));
        let mut lex = Lexer::new(&data[..first]);
        for _ in 0..n {
            let num = match lex.next() {
                Ok(Some(Token::Int(v))) if v >= 0 => v as u32,
                _ => break,
            };
            let off = match lex.next() {
                Ok(Some(Token::Int(v))) if v >= 0 => v as usize,
                _ => break,
            };
            offsets.push((num, off));
        }
        Ok(ObjStm {
            data,
            first,
            offsets,
        })
    }

    /// Desplazamiento absoluto (en `data`) del objeto `num`, usando `index` como pista.
    pub fn locate(&self, num: u32, index: usize) -> Option<usize> {
        let off = match self.offsets.get(index) {
            Some(&(n, o)) if n == num => o,
            _ => self.offsets.iter().find(|(n, _)| *n == num)?.1,
        };
        Some(self.first + off)
    }
}
