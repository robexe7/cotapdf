//! Tabla de referencias cruzadas: para cada número de objeto, dónde está en el fichero.
//!
//! Soporta tablas clásicas (`xref`), xref streams (PDF 1.5+), ficheros híbridos
//! (`/XRefStm`) y actualizaciones incrementales (`/Prev`). Si algo está roto,
//! [`reconstruct`] escanea el fichero entero y rehace la tabla.

use std::collections::HashSet;

use memchr::memmem;

use crate::error::{Error, Result};
use crate::filter;
use crate::lexer::{is_regular, is_whitespace, Lexer, Token};
use crate::object::{Dict, Object};
use crate::objstm::ObjStm;
use crate::parser::Parser;

/// Máximo número de objeto aceptado (protección contra ficheros maliciosos).
const MAX_OBJECTS: usize = 50_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XrefEntry {
    Free,
    /// Objeto en el fichero, en ese desplazamiento.
    Offset {
        offset: u64,
        generation: u16,
    },
    /// Objeto dentro de un object stream.
    Compressed {
        stream: u32,
        index: u32,
    },
}

/// Compact raw XRef stream kept in its decoded packed-row representation so
/// million-object PDFs open in milliseconds without allocating a giant `Vec<Option<XrefEntry>>`.
pub struct PackedXrefStream {
    pub data: Vec<u8>,
    pub w: [usize; 3],
    pub row: usize,
    /// `(start_obj, count, byte_offset_in_data)` for each `/Index` subsection.
    pub sections: Vec<(usize, usize, usize)>,
    pub max_obj: usize,
}

impl PackedXrefStream {
    #[inline]
    fn read_field(&self, p: usize, n: usize) -> u64 {
        let mut acc = 0u64;
        for &b in &self.data[p..p + n] {
            acc = (acc << 8) | b as u64;
        }
        acc
    }

    #[inline]
    pub fn get(&self, num: usize) -> Option<XrefEntry> {
        if num >= self.max_obj {
            return None;
        }
        for &(start, count, base) in &self.sections {
            if num >= start && num < start + count {
                let p = base + (num - start) * self.row;
                if p + self.row > self.data.len() {
                    return None;
                }
                let t = if self.w[0] == 0 {
                    1
                } else {
                    self.read_field(p, self.w[0])
                };
                let a = self.read_field(p + self.w[0], self.w[1]);
                let b = self.read_field(p + self.w[0] + self.w[1], self.w[2]);
                return match t {
                    0 => Some(XrefEntry::Free),
                    1 => Some(XrefEntry::Offset {
                        offset: a,
                        generation: b.min(u16::MAX as u64) as u16,
                    }),
                    2 => Some(XrefEntry::Compressed {
                        stream: a as u32,
                        index: b as u32,
                    }),
                    _ => None,
                };
            }
        }
        None
    }
}

pub struct Xref {
    pub entries: Vec<Option<XrefEntry>>,
    /// Large XRef streams (> 65,536 entries) kept packed for O(1) lazy lookup.
    pub packed: Vec<PackedXrefStream>,
    pub size: usize,
    pub trailer: Dict,
    /// true si hubo que reconstruir la tabla escaneando el fichero.
    pub reconstructed: bool,
    /// Posición de la última tabla (la de `startxref`), si era válida.
    pub startxref: Option<usize>,
}

impl Xref {
    #[inline]
    pub fn len(&self) -> usize {
        self.size
    }

    #[inline]
    pub fn get(&self, num: usize) -> Option<XrefEntry> {
        if let Some(Some(e)) = self.entries.get(num) {
            return Some(*e);
        }
        for p in &self.packed {
            if let Some(e) = p.get(num) {
                return Some(e);
            }
        }
        None
    }

    /// Materializes a flat `Vec<Option<XrefEntry>>` (only used when editing/saving).
    pub fn to_vec(&self) -> Vec<Option<XrefEntry>> {
        if self.packed.is_empty() {
            return self.entries.clone();
        }
        let mut out = self.entries.clone();
        if out.len() < self.size {
            out.resize(self.size, None);
        }
        for p in &self.packed {
            for &(start, count, base) in &p.sections {
                for i in 0..count {
                    let obj = start + i;
                    if obj >= out.len() || out[obj].is_some() {
                        continue;
                    }
                    let off = base + i * p.row;
                    if off + p.row > p.data.len() {
                        break;
                    }
                    let t = if p.w[0] == 0 {
                        1
                    } else {
                        p.read_field(off, p.w[0])
                    };
                    let a = p.read_field(off + p.w[0], p.w[1]);
                    let b = p.read_field(off + p.w[0] + p.w[1], p.w[2]);
                    let e = match t {
                        0 => XrefEntry::Free,
                        1 => XrefEntry::Offset {
                            offset: a,
                            generation: b.min(u16::MAX as u64) as u16,
                        },
                        2 => XrefEntry::Compressed {
                            stream: a as u32,
                            index: b as u32,
                        },
                        _ => continue,
                    };
                    out[obj] = Some(e);
                }
            }
        }
        out
    }

    /// Collects all distinct ObjStm object numbers referenced by compressed entries
    /// (parallelized across CPU cores for large packed XRef streams).
    pub fn distinct_objstm_ids(&self) -> Vec<u32> {
        let mut seen = HashSet::new();
        for e in self.entries.iter().flatten() {
            if let XrefEntry::Compressed { stream, .. } = *e {
                seen.insert(stream);
            }
        }
        for p in &self.packed {
            if p.w[0] == 0 {
                continue;
            }
            let n_threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .clamp(1, 16);
            let row = p.row;
            let w0 = p.w[0];
            let w1 = p.w[1];
            let data = &p.data;
            let total_rows = data.len() / row;
            if total_rows >= 65_536 && n_threads > 1 {
                let per = total_rows.div_ceil(n_threads);
                let locals: Vec<HashSet<u32>> = std::thread::scope(|sc| {
                    let mut hs = Vec::with_capacity(n_threads);
                    for ti in 0..n_threads {
                        let r0 = ti * per;
                        let r1 = (r0 + per).min(total_rows);
                        if r0 >= r1 {
                            continue;
                        }
                        hs.push(sc.spawn(move || {
                            let mut set = HashSet::new();
                            let mut last = u32::MAX;
                            for r in r0..r1 {
                                let off = r * row;
                                // Type == 2 check (most common w0 == 1 fast path).
                                let is_t2 = if w0 == 1 {
                                    data[off] == 2
                                } else {
                                    let mut t = 0u64;
                                    for &b in &data[off..off + w0] {
                                        t = (t << 8) | b as u64;
                                    }
                                    t == 2
                                };
                                if is_t2 {
                                    let mut s = 0u64;
                                    for &b in &data[off + w0..off + w0 + w1] {
                                        s = (s << 8) | b as u64;
                                    }
                                    let sid = s as u32;
                                    if sid != last {
                                        set.insert(sid);
                                        last = sid;
                                    }
                                }
                            }
                            set
                        }));
                    }
                    hs.into_iter().filter_map(|h| h.join().ok()).collect()
                });
                for l in locals {
                    seen.extend(l);
                }
            } else {
                for r in 0..total_rows {
                    let off = r * row;
                    let mut t = 0u64;
                    for &b in &data[off..off + w0] {
                        t = (t << 8) | b as u64;
                    }
                    if t == 2 {
                        let mut s = 0u64;
                        for &b in &data[off + w0..off + w0 + w1] {
                            s = (s << 8) | b as u64;
                        }
                        seen.insert(s as u32);
                    }
                }
            }
        }
        let mut out: Vec<u32> = seen.into_iter().collect();
        out.sort_unstable();
        out
    }
}

/// Carga la tabla; si falla o le falta el catálogo, la reconstruye.
pub fn load(data: &[u8]) -> Result<Xref> {
    match load_normal(data) {
        Ok(x) if x.trailer.get(b"Root").is_some() => Ok(x),
        _ => reconstruct(data),
    }
}

/// Inserta solo si no hay ya una entrada: las secciones más nuevas se leen primero.
fn set_entry(entries: &mut Vec<Option<XrefEntry>>, num: usize, e: XrefEntry) {
    if num >= MAX_OBJECTS {
        return;
    }
    if num >= entries.len() {
        entries.resize(num + 1, None);
    }
    if entries[num].is_none() {
        entries[num] = Some(e);
    }
}

fn find_startxref(data: &[u8]) -> Result<usize> {
    let tail_start = data.len().saturating_sub(4096);
    let rel = memmem::rfind(&data[tail_start..], b"startxref")
        .ok_or_else(|| Error::syntax("no se encontró 'startxref'"))?;
    let mut lex = Lexer::at(data, tail_start + rel + 9);
    match lex.next()? {
        Some(Token::Int(n)) if n >= 0 => Ok(n as usize),
        _ => Err(Error::syntax("'startxref' sin desplazamiento válido")),
    }
}

fn load_normal(data: &[u8]) -> Result<Xref> {
    let mut entries = Vec::new();
    let mut packed = Vec::new();
    let mut trailer: Option<Dict> = None;
    let mut visited = HashSet::new();
    let first = find_startxref(data)?;
    let mut next = Some(first);

    while let Some(off) = next.take() {
        if off >= data.len() || !visited.insert(off) {
            break;
        }
        let t = read_section(data, off, &mut entries, &mut packed)?;
        // Fichero híbrido: tabla clásica + xref stream complementario.
        if let Some(s) = t.get_int(b"XRefStm") {
            let s = s.max(0) as usize;
            if visited.insert(s) {
                let _ = read_xref_stream(data, s, &mut entries, &mut packed);
            }
        }
        next = t.get_int(b"Prev").filter(|&p| p >= 0).map(|p| p as usize);
        if trailer.is_none() {
            trailer = Some(t);
        }
    }

    let size = entries
        .len()
        .max(packed.iter().map(|p| p.max_obj).max().unwrap_or(0));

    Ok(Xref {
        entries,
        packed,
        size,
        trailer: trailer.unwrap_or_default(),
        reconstructed: false,
        startxref: Some(first),
    })
}

fn read_section(
    data: &[u8],
    off: usize,
    entries: &mut Vec<Option<XrefEntry>>,
    packed: &mut Vec<PackedXrefStream>,
) -> Result<Dict> {
    let mut lex = Lexer::at(data, off);
    lex.skip_ws();
    if data[lex.pos()..].starts_with(b"xref") {
        lex.set_pos(lex.pos() + 4);
        read_table(lex, entries)
    } else {
        read_xref_stream(data, lex.pos(), entries, packed)
    }
}

/// Entrada clásica de 20 bytes: "0000012345 00000 n". Camino rápido sin tokenizar.
#[inline]
fn fast_entry(data: &[u8], pos: usize) -> Option<(u64, u16, u8)> {
    let d = data.get(pos..pos + 18)?;
    let mut off = 0u64;
    for &c in &d[0..10] {
        if !c.is_ascii_digit() {
            return None;
        }
        off = off * 10 + (c - b'0') as u64;
    }
    if d[10] != b' ' {
        return None;
    }
    let mut generation = 0u32;
    for &c in &d[11..16] {
        if !c.is_ascii_digit() {
            return None;
        }
        generation = generation * 10 + (c - b'0') as u32;
    }
    if d[16] != b' ' || !(d[17] == b'n' || d[17] == b'f') {
        return None;
    }
    Some((off, generation.min(u16::MAX as u32) as u16, d[17]))
}

fn read_table(mut lex: Lexer<'_>, entries: &mut Vec<Option<XrefEntry>>) -> Result<Dict> {
    let data = lex.data();
    loop {
        match lex.next()? {
            Some(Token::Keyword(k)) if k == b"trailer" => break,
            Some(Token::Int(start)) => {
                let count = match lex.next()? {
                    Some(Token::Int(c)) if c >= 0 => c as usize,
                    _ => return Err(Error::syntax("subsección xref sin contador")),
                };
                let mut start = start.max(0) as usize;
                for i in 0..count {
                    lex.skip_ws();
                    let (off, generation, kind) = match fast_entry(data, lex.pos()) {
                        Some(e) => {
                            lex.set_pos(lex.pos() + 18);
                            e
                        }
                        None => {
                            // Entrada mal formateada: la leemos token a token.
                            let o = match lex.next()? {
                                Some(Token::Int(v)) => v.max(0) as u64,
                                _ => return Err(Error::syntax("entrada xref inválida")),
                            };
                            let g = match lex.next()? {
                                Some(Token::Int(v)) => v.clamp(0, u16::MAX as i64) as u16,
                                _ => return Err(Error::syntax("entrada xref inválida")),
                            };
                            let k = match lex.next()? {
                                Some(Token::Keyword(k)) if k == b"n" || k == b"f" => k[0],
                                _ => return Err(Error::syntax("entrada xref inválida")),
                            };
                            (o, g, k)
                        }
                    };
                    // Some producers write `1 N` instead of `0 N` for a subsection starting with
                    // the object-0 free-list head `0000000000 65535 f` (e.g. PDF-HUL-140).
                    if i == 0 && start == 1 && kind == b'f' && off == 0 && generation == 65535 {
                        start = 0;
                    }
                    let e = if kind == b'n' {
                        XrefEntry::Offset { offset: off, generation }
                    } else {
                        XrefEntry::Free
                    };
                    set_entry(entries, start + i, e);
                }
            }
            _ => return Err(Error::syntax("tabla xref mal formada")),
        }
    }
    let mut p = Parser { lex };
    match p.parse_object()? {
        Object::Dict(d) => Ok(d),
        _ => Err(Error::syntax("trailer sin diccionario")),
    }
}

fn read_xref_stream(
    data: &[u8],
    off: usize,
    entries: &mut Vec<Option<XrefEntry>>,
    packed: &mut Vec<PackedXrefStream>,
) -> Result<Dict> {
    let (_, obj) = Parser::new(data, off).parse_indirect(|_| None)?;
    let Object::Stream(s) = obj else {
        return Err(Error::syntax("se esperaba un xref stream"));
    };
    if s.dict.get_name(b"Type") != Some(b"XRef") {
        return Err(Error::syntax("el stream no es /Type /XRef"));
    }
    let dec = filter::decode(s.raw(data)?, &s.dict)?;

    let w: Vec<usize> = s
        .dict
        .get(b"W")
        .and_then(|o| o.as_array())
        .map(|a| {
            a.iter()
                .map(|o| o.as_int().unwrap_or(0).clamp(0, 8) as usize)
                .collect()
        })
        .unwrap_or_default();
    if w.len() < 3 {
        return Err(Error::syntax("xref stream sin /W válido"));
    }
    let size = s.dict.get_int(b"Size").unwrap_or(0).max(0) as usize;
    let index: Vec<(usize, usize)> = match s.dict.get(b"Index").and_then(|o| o.as_array()) {
        Some(a) => a
            .chunks(2)
            .filter_map(|c| {
                let st = c.first()?.as_int()?.max(0) as usize;
                let n = c.get(1)?.as_int()?.max(0) as usize;
                Some((st, n))
            })
            .collect(),
        None => vec![(0, size)],
    };
    let row = w[0] + w[1] + w[2];
    if row == 0 {
        return Err(Error::syntax("xref stream con /W vacío"));
    }

    // Keep very large XRef streams (> 65,536 entries) in packed form for instant O(1) lazy lookup.
    let total_entries: usize = index.iter().map(|&(_, c)| c).sum();
    if total_entries > 65_536 {
        let mut sections = Vec::with_capacity(index.len());
        let mut pos = 0usize;
        let mut max_obj = 0usize;
        for (start, count) in index {
            if pos >= dec.len() {
                break;
            }
            let avail = (dec.len() - pos) / row;
            let cnt = count.min(avail).min(MAX_OBJECTS.saturating_sub(start));
            if cnt > 0 {
                sections.push((start, cnt, pos));
                max_obj = max_obj.max(start + cnt);
            }
            pos = pos.saturating_add(count.saturating_mul(row));
        }
        packed.push(PackedXrefStream {
            data: dec,
            w: [w[0], w[1], w[2]],
            row,
            sections,
            max_obj,
        });
        return Ok(s.dict);
    }

    let field = |p: usize, n: usize| -> u64 {
        dec[p..p + n]
            .iter()
            .fold(0u64, |acc, &b| (acc << 8) | b as u64)
    };

    let mut pos = 0usize;
    'outer: for (start, count) in index {
        for i in 0..count {
            if pos + row > dec.len() {
                break 'outer;
            }
            let t = if w[0] == 0 { 1 } else { field(pos, w[0]) };
            let a = field(pos + w[0], w[1]);
            let b = field(pos + w[0] + w[1], w[2]);
            pos += row;
            let e = match t {
                0 => XrefEntry::Free,
                1 => XrefEntry::Offset {
                    offset: a,
                    generation: b.min(u16::MAX as u64) as u16,
                },
                2 => XrefEntry::Compressed {
                    stream: a as u32,
                    index: b as u32,
                },
                _ => continue,
            };
            set_entry(entries, start + i, e);
        }
    }
    Ok(s.dict)
}

/// Rehace la tabla escaneando el fichero en busca de "N G obj".
pub fn reconstruct(data: &[u8]) -> Result<Xref> {
    let entries = reconstruct_entries(data);

    // Trailer: fusionamos todos los "trailer" encontrados (el último gana).
    let mut trailer = Dict::new();
    for pos in memmem::find_iter(data, b"trailer") {
        if let Ok(Object::Dict(d)) = Parser::new(data, pos + 7).parse_object() {
            for (k, v) in d.iter() {
                trailer.insert(k.to_vec(), v.clone());
            }
        }
    }

    // Sin trailer clásico (PDF con xref streams): buscamos /Root en los xref streams
    // o, en último caso, el objeto /Type /Catalog.
    if trailer.get(b"Root").is_none() {
        for e in entries.iter() {
            let Some(XrefEntry::Offset { offset, .. }) = e else {
                continue;
            };
            let Ok((id, obj)) = Parser::new(data, *offset as usize).parse_indirect(|_| None) else {
                continue;
            };
            let Some(d) = obj.as_dict() else { continue };
            if d.get_name(b"Type") == Some(b"XRef") {
                if let Some(r) = d.get(b"Root") {
                    trailer.insert(b"Root".to_vec(), r.clone());
                }
                if let Some(i) = d.get(b"Info") {
                    trailer.insert(b"Info".to_vec(), i.clone());
                }
            } else if d.get_name(b"Type") == Some(b"Catalog") && trailer.get(b"Root").is_none() {
                trailer.insert(b"Root".to_vec(), Object::Ref(id));
            }
        }
    }

    if trailer.get(b"Root").is_none() {
        return Err(Error::invalid("no se encontró el catálogo del documento"));
    }
    let size = entries.len();
    Ok(Xref {
        entries,
        packed: Vec::new(),
        size,
        trailer,
        reconstructed: true,
        startxref: None,
    })
}

/// Escaneo puro del fichero: no depende de nada más, se puede llamar en cualquier momento.
pub fn reconstruct_entries(data: &[u8]) -> Vec<Option<XrefEntry>> {
    let mut entries: Vec<Option<XrefEntry>> = Vec::new();
    let mut objstms: Vec<(u32, usize)> = Vec::new();

    for p in memmem::find_iter(data, b"obj") {
        // "obj" debe ser una palabra completa (no "endobj" ni "objstm").
        if p > 0 && is_regular(data[p - 1]) {
            continue;
        }
        if data.get(p + 3).is_some_and(|&c| is_regular(c)) {
            continue;
        }
        let Some((num, generation, start)) = parse_back_num_gen(data, p) else {
            continue;
        };
        let num = num as usize;
        if num >= MAX_OBJECTS {
            continue;
        }
        if num >= entries.len() {
            entries.resize(num + 1, None);
        }
        // Las apariciones posteriores (actualizaciones incrementales) ganan.
        entries[num] = Some(XrefEntry::Offset {
            offset: start as u64,
            generation,
        });
        let head = &data[p..(p + 512).min(data.len())];
        if memmem::find(head, b"/ObjStm").is_some() {
            objstms.push((num as u32, start));
        }
    }

    // Objetos que viven dentro de object streams.
    for (stm_num, off) in objstms {
        let Ok((_, Object::Stream(s))) = Parser::new(data, off).parse_indirect(|_| None) else {
            continue;
        };
        let Ok(raw) = s.raw(data) else { continue };
        let Ok(dec) = filter::decode(raw, &s.dict) else {
            continue;
        };
        let Ok(os) = ObjStm::parse(dec, &s.dict) else {
            continue;
        };
        for (i, &(n, _)) in os.offsets.iter().enumerate() {
            let n = n as usize;
            if n >= MAX_OBJECTS {
                continue;
            }
            if n >= entries.len() {
                entries.resize(n + 1, None);
            }
            if entries[n].is_none() {
                entries[n] = Some(XrefEntry::Compressed {
                    stream: stm_num,
                    index: i as u32,
                });
            }
        }
    }
    entries
}

/// Dado `p` apuntando a "obj", lee hacia atrás "num gen ".
fn parse_back_num_gen(data: &[u8], p: usize) -> Option<(u32, u16, usize)> {
    let mut i = p;
    let skip_ws_back = |i: &mut usize| {
        let mut n = 0;
        while *i > 0 && is_whitespace(data[*i - 1]) {
            *i -= 1;
            n += 1;
        }
        n
    };
    let digits_back = |i: &mut usize| -> Option<u64> {
        let end = *i;
        while *i > 0 && data[*i - 1].is_ascii_digit() && end - *i < 10 {
            *i -= 1;
        }
        if *i == end {
            return None;
        }
        let mut v = 0u64;
        for &c in &data[*i..end] {
            v = v * 10 + (c - b'0') as u64;
        }
        Some(v)
    };
    if skip_ws_back(&mut i) == 0 {
        return None;
    }
    let generation = digits_back(&mut i)?;
    if skip_ws_back(&mut i) == 0 {
        return None;
    }
    let num = digits_back(&mut i)?;
    if i > 0 && is_regular(data[i - 1]) {
        return None;
    }
    if num > u32::MAX as u64 || generation > u16::MAX as u64 {
        return None;
    }
    Some((num as u32, generation as u16, i))
}
