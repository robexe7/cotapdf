//! Filtros de decodificación de streams.
//!
//! Los filtros de imagen (DCT/JPEG, JPX, JBIG2, CCITT) no se aplican aquí:
//! la decodificación se detiene antes de ellos y el módulo de imágenes se
//! encargará de esos datos.

use std::borrow::Cow;
use std::io::Read;

use flate2::read::{DeflateDecoder, ZlibDecoder};

use crate::error::{Error, Result};
use crate::lexer::is_whitespace;
use crate::object::{Dict, Object};

pub fn is_image_filter(name: &[u8]) -> bool {
    matches!(
        name,
        b"DCTDecode" | b"DCT" | b"JPXDecode" | b"JBIG2Decode" | b"CCITTFaxDecode" | b"CCF"
    )
}

/// Máximo que puede ocupar un stream descomprimido. El plano más pesado
/// probado ronda los 54 MB; un PDF pequeño que pide gigas al descomprimirse
/// es una "bomba" (por error o a propósito) y se rechaza en vez de agotar la
/// memoria.
pub const MAX_DECODED: usize = 512 << 20;

fn too_big() -> Error {
    Error::invalid(format!(
        "el contenido descomprimido supera {} MB (posible bomba de descompresión)",
        MAX_DECODED >> 20
    ))
}

/// Decodifica `raw` según `/Filter` y `/DecodeParms` de `dict`.
/// Los valores de esas claves deben estar ya resueltos (sin referencias).
pub fn decode(raw: &[u8], dict: &Dict) -> Result<Vec<u8>> {
    let filters: Vec<&[u8]> = match dict.get(b"Filter").or_else(|| dict.get(b"F")) {
        Some(Object::Name(n)) => vec![n.as_slice()],
        Some(Object::Array(a)) => a.iter().filter_map(|o| o.as_name()).collect(),
        _ => Vec::new(),
    };
    let parms: Vec<Option<&Dict>> = match dict.get(b"DecodeParms").or_else(|| dict.get(b"DP")) {
        Some(Object::Dict(d)) => vec![Some(d)],
        Some(Object::Array(a)) => a.iter().map(|o| o.as_dict()).collect(),
        _ => Vec::new(),
    };

    let mut data: Cow<[u8]> = Cow::Borrowed(raw);
    for (i, &f) in filters.iter().enumerate() {
        if is_image_filter(f) {
            break;
        }
        let p = parms.get(i).copied().flatten();
        let out = match f {
            b"FlateDecode" | b"Fl" => predictor(flate(&data)?, p),
            b"LZWDecode" | b"LZW" => {
                let early = p.and_then(|d| d.get_int(b"EarlyChange")).unwrap_or(1) != 0;
                predictor(lzw(&data, early)?, p)
            }
            b"ASCIIHexDecode" | b"AHx" => ascii_hex(&data),
            b"ASCII85Decode" | b"A85" => ascii85(&data),
            b"RunLengthDecode" | b"RL" => run_length(&data)?,
            b"Crypt" => continue,
            other => {
                return Err(Error::Unsupported(format!(
                    "filtro {}",
                    String::from_utf8_lossy(other)
                )))
            }
        };
        data = Cow::Owned(out);
    }
    Ok(data.into_owned())
}

/// Flate (zlib). Es tolerante: si los datos están truncados o corruptos devuelve
/// lo que se pudo descomprimir, que es lo que hacen los visores de referencia.
pub fn flate(input: &[u8]) -> Result<Vec<u8>> {
    if input.len() >= (4 << 20) {
        match crate::pdeflate::decompress_parallel_zlib(input, MAX_DECODED) {
            crate::pdeflate::ParallelResult::Ok(out) => return Ok(out),
            crate::pdeflate::ParallelResult::TooBig => return Err(too_big()),
            crate::pdeflate::ParallelResult::Fallback => {}
        }
    }
    let mut out = Vec::with_capacity(input.len().saturating_mul(4).min(64 << 20));
    let limit = MAX_DECODED as u64 + 1;
    match ZlibDecoder::new(input).take(limit).read_to_end(&mut out) {
        Ok(_) if out.len() > MAX_DECODED => Err(too_big()),
        Ok(_) => Ok(out),
        Err(e) => {
            if out.len() > MAX_DECODED {
                return Err(too_big());
            }
            if !out.is_empty() {
                return Ok(out);
            }
            // Algunos generadores omiten la cabecera zlib: probamos deflate crudo.
            let mut raw = Vec::new();
            let _ = DeflateDecoder::new(input).take(limit).read_to_end(&mut raw);
            if raw.len() > MAX_DECODED {
                return Err(too_big());
            }
            if raw.is_empty() {
                Err(Error::invalid(format!("datos Flate corruptos: {e}")))
            } else {
                Ok(raw)
            }
        }
    }
}

/// Predictores PNG (>= 10) y TIFF (2) usados con Flate y LZW.
fn predictor(data: Vec<u8>, parms: Option<&Dict>) -> Vec<u8> {
    let Some(p) = parms else { return data };
    let predictor = p.get_int(b"Predictor").unwrap_or(1);
    if predictor < 2 {
        return data;
    }
    let colors = p.get_int(b"Colors").unwrap_or(1).clamp(1, 32) as usize;
    let bpc = p.get_int(b"BitsPerComponent").unwrap_or(8).clamp(1, 16) as usize;
    let columns = p.get_int(b"Columns").unwrap_or(1).clamp(1, 1 << 24) as usize;
    let bpp = (colors * bpc).div_ceil(8).max(1);
    let row_len = (colors * bpc * columns).div_ceil(8);

    if predictor == 2 {
        let mut data = data;
        if bpc == 8 {
            for row in data.chunks_mut(row_len) {
                for i in bpp..row.len() {
                    row[i] = row[i].wrapping_add(row[i - bpp]);
                }
            }
        }
        return data;
    }

    let mut out = Vec::with_capacity(data.len());
    let mut prev = vec![0u8; row_len];
    let mut row = vec![0u8; row_len];
    for chunk in data.chunks(row_len + 1) {
        if chunk.len() < 2 {
            break;
        }
        let ft = chunk[0];
        let src = &chunk[1..];
        row[..src.len()].copy_from_slice(src);
        row[src.len()..].fill(0);
        match ft {
            1 => {
                for i in bpp..row_len {
                    row[i] = row[i].wrapping_add(row[i - bpp]);
                }
            }
            2 => {
                for i in 0..row_len {
                    row[i] = row[i].wrapping_add(prev[i]);
                }
            }
            3 => {
                for i in 0..row_len {
                    let left = if i >= bpp { row[i - bpp] } else { 0 };
                    row[i] = row[i].wrapping_add(((left as u16 + prev[i] as u16) / 2) as u8);
                }
            }
            4 => {
                for i in 0..row_len {
                    let a = if i >= bpp { row[i - bpp] as i16 } else { 0 };
                    let b = prev[i] as i16;
                    let c = if i >= bpp { prev[i - bpp] as i16 } else { 0 };
                    let pa = (b - c).abs();
                    let pb = (a - c).abs();
                    let pc = (a + b - 2 * c).abs();
                    let pred = if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    };
                    row[i] = row[i].wrapping_add(pred as u8);
                }
            }
            _ => {}
        }
        out.extend_from_slice(&row);
        std::mem::swap(&mut prev, &mut row);
    }
    out
}

fn lzw(input: &[u8], early_change: bool) -> Result<Vec<u8>> {
    // Tabla como (prefijo, último byte, longitud) para no copiar cadenas.
    let mut prefix: Vec<u32> = Vec::with_capacity(4096);
    let mut suffix: Vec<u8> = Vec::with_capacity(4096);
    let mut lens: Vec<u32> = Vec::with_capacity(4096);
    let reset = |prefix: &mut Vec<u32>, suffix: &mut Vec<u8>, lens: &mut Vec<u32>| {
        prefix.clear();
        suffix.clear();
        lens.clear();
        for i in 0..256u32 {
            prefix.push(u32::MAX);
            suffix.push(i as u8);
            lens.push(1);
        }
        // 256 = clear, 257 = fin
        for _ in 0..2 {
            prefix.push(u32::MAX);
            suffix.push(0);
            lens.push(0);
        }
    };
    reset(&mut prefix, &mut suffix, &mut lens);

    let mut out = Vec::with_capacity(input.len() * 3);
    let mut bitbuf: u32 = 0;
    let mut bits = 0u32;
    let mut code_len = 9u32;
    let mut pos = 0usize;
    let mut prev: Option<u32> = None;
    let ec = early_change as usize;

    let emit = |code: u32, out: &mut Vec<u8>, prefix: &[u32], suffix: &[u8], lens: &[u32]| -> u8 {
        let len = lens[code as usize] as usize;
        let start = out.len();
        out.resize(start + len, 0);
        let mut c = code;
        let mut i = len;
        while i > 0 {
            i -= 1;
            out[start + i] = suffix[c as usize];
            c = prefix[c as usize];
        }
        out[start]
    };

    loop {
        while bits < code_len {
            if pos >= input.len() {
                return Ok(out);
            }
            bitbuf = (bitbuf << 8) | input[pos] as u32;
            pos += 1;
            bits += 8;
        }
        let code = (bitbuf >> (bits - code_len)) & ((1 << code_len) - 1);
        bits -= code_len;

        if code == 256 {
            reset(&mut prefix, &mut suffix, &mut lens);
            code_len = 9;
            prev = None;
            continue;
        }
        if code == 257 {
            break;
        }
        let next = prefix.len() as u32;
        match prev {
            None => {
                if code >= 256 {
                    break;
                }
                out.push(code as u8);
            }
            Some(p) => {
                let first = if code < next {
                    emit(code, &mut out, &prefix, &suffix, &lens)
                } else if code == next {
                    // Caso especial KwKwK.
                    let f = emit(p, &mut out, &prefix, &suffix, &lens);
                    out.push(f);
                    f
                } else {
                    break;
                };
                if prefix.len() < 4096 {
                    prefix.push(p);
                    suffix.push(first);
                    lens.push(lens[p as usize] + 1);
                }
            }
        }
        prev = Some(code);
        if prefix.len() + ec >= (1 << code_len) && code_len < 12 {
            code_len += 1;
        }
        if out.len() > MAX_DECODED {
            return Err(too_big());
        }
    }
    Ok(out)
}

fn ascii_hex(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() / 2);
    let mut hi: Option<u8> = None;
    for &c in input {
        if c == b'>' {
            break;
        }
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
    if let Some(h) = hi {
        out.push(h << 4);
    }
    out
}

fn ascii85(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() * 4 / 5);
    let mut group = [0u8; 5];
    let mut n = 0usize;
    let mut i = 0usize;
    if input.starts_with(b"<~") {
        i = 2;
    }
    while i < input.len() {
        let c = input[i];
        i += 1;
        if is_whitespace(c) {
            continue;
        }
        if c == b'~' {
            break;
        }
        if c == b'z' && n == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if !(b'!'..=b'u').contains(&c) {
            continue;
        }
        group[n] = c - b'!';
        n += 1;
        if n == 5 {
            let v = group.iter().fold(0u64, |acc, &d| acc * 85 + d as u64) as u32;
            out.extend_from_slice(&v.to_be_bytes());
            n = 0;
        }
    }
    if n > 1 {
        for g in group.iter_mut().skip(n) {
            *g = 84;
        }
        let v = group.iter().fold(0u64, |acc, &d| acc * 85 + d as u64) as u32;
        out.extend_from_slice(&v.to_be_bytes()[..n - 1]);
    }
    out
}

fn run_length(input: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 2);
    let mut i = 0usize;
    while i < input.len() {
        let len = input[i] as usize;
        i += 1;
        if len == 128 {
            break;
        } else if len < 128 {
            let end = (i + len + 1).min(input.len());
            out.extend_from_slice(&input[i..end]);
            i = end;
        } else if i < input.len() {
            let b = input[i];
            i += 1;
            out.extend(std::iter::repeat_n(b, 257 - len));
        }
        if out.len() > MAX_DECODED {
            return Err(too_big());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn ascii85_basico() {
        assert_eq!(ascii85(b"<~87cURD]i,\"Ebo7~>"), b"Hello World");
        assert_eq!(ascii85(b"87cURD]j7BEbo7~>"), b"Hello world");
        assert_eq!(ascii85(b"z~>"), vec![0, 0, 0, 0]);
    }

    #[test]
    fn ascii_hex_basico() {
        assert_eq!(ascii_hex(b"48 6f6C 61>"), b"Hola");
        assert_eq!(ascii_hex(b"ABC>"), vec![0xAB, 0xC0]);
    }

    #[test]
    fn run_length_basico() {
        assert_eq!(
            run_length(&[2, b'a', b'b', b'c', 254, b'x', 128]).unwrap(),
            b"abcxxx"
        );
    }

    #[test]
    fn flate_con_predictor_png_up() {
        // 2 filas de 3 bytes con filtro "Up" (2).
        let rows = [2u8, 1, 2, 3, 2, 1, 1, 1];
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&rows).unwrap();
        let comp = enc.finish().unwrap();
        let mut parms = Dict::new();
        parms.insert(b"Predictor".to_vec(), Object::Int(12));
        parms.insert(b"Columns".to_vec(), Object::Int(3));
        let mut d = Dict::new();
        d.insert(b"Filter".to_vec(), Object::Name(b"FlateDecode".to_vec()));
        d.insert(b"DecodeParms".to_vec(), Object::Dict(parms));
        assert_eq!(decode(&comp, &d).unwrap(), vec![1, 2, 3, 2, 3, 4]);
    }

    #[test]
    fn lzw_ejemplo_de_la_especificacion() {
        // Ejemplo de la especificación PDF (7.4.4.2): "-----A---B"
        let enc = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        assert_eq!(lzw(&enc, true).unwrap(), b"-----A---B");
    }
}
