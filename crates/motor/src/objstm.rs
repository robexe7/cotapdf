//! Object streams (PDF 1.5+): muchos objetos pequeños comprimidos juntos.

use crate::error::{Error, Result};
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
        let hdr = &data[..first];
        let mut p = 0usize;
        let len = hdr.len();
        let next_u64 = |p: &mut usize| -> Option<u64> {
            while *p < len {
                let b = hdr[*p];
                if b == b'%' {
                    while *p < len && hdr[*p] != b'\n' && hdr[*p] != b'\r' {
                        *p += 1;
                    }
                } else if b.is_ascii_whitespace() || b == 0 {
                    *p += 1;
                } else {
                    break;
                }
            }
            let start = *p;
            let mut v = 0u64;
            while *p < len && hdr[*p].is_ascii_digit() {
                v = v.checked_mul(10)?.checked_add((hdr[*p] - b'0') as u64)?;
                *p += 1;
            }
            (*p > start).then_some(v)
        };
        for _ in 0..n {
            let Some(num) = next_u64(&mut p) else { break };
            let Some(off) = next_u64(&mut p) else { break };
            offsets.push((num as u32, off as usize));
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
