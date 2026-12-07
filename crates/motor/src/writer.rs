//! Escritura de PDF: serialización de objetos y guardado incremental.
//!
//! Guardado incremental (como Acrobat): los cambios se añaden al final del
//! fichero sin tocar ni un byte de lo que había. Es rápido (un PDF de 60 MB
//! se guarda en milisegundos), seguro (si algo falla, el original sigue ahí)
//! y deja deshacer: basta con cortar el fichero donde empezaba el cambio.
//!
//! Cuando el documento original tiene una tabla `xref` íntegra, se escriben
//! únicamente las subsecciones con los objetos nuevos o modificados (encadenando
//! `/Prev`), evitando reescribir decenas de miles de entradas en cada trazo. Si
//! el fichero hubo que repararlo al abrirlo, se escribe la tabla completa para
//! dejarlo saneado en disco.

use std::collections::BTreeMap;
use std::io::Write;

use flate2::write::ZlibEncoder;
use flate2::Compression;

use crate::document::Document;
use crate::error::{Error, Result};
use crate::object::{Dict, ObjRef, Object, Stream, StreamData};
use crate::xref::XrefEntry;

/// Escribe un objeto en sintaxis PDF.
pub fn write_object(o: &Object, out: &mut Vec<u8>) {
    match o {
        Object::Null => out.extend_from_slice(b"null"),
        Object::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Object::Int(i) => out.extend_from_slice(i.to_string().as_bytes()),
        Object::Real(r) => write_real(*r, out),
        Object::Name(n) => write_name(n, out),
        Object::String(s) => write_string(s, out),
        Object::Array(a) => {
            out.push(b'[');
            for (i, v) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b' ');
                }
                write_object(v, out);
            }
            out.push(b']');
        }
        Object::Dict(d) => write_dict(d, out),
        Object::Stream(s) => {
            // Solo el diccionario: los datos los escribe quien sabe de dónde salen.
            write_dict(&s.dict, out);
        }
        Object::Ref(r) => out.extend_from_slice(format!("{} {} R", r.num, r.generation).as_bytes()),
    }
}

pub fn write_real(r: f64, out: &mut Vec<u8>) {
    if !r.is_finite() {
        out.push(b'0');
        return;
    }
    if r == r.trunc() && r.abs() < 1e15 {
        out.extend_from_slice((r as i64).to_string().as_bytes());
        return;
    }
    let mut s = format!("{r:.6}");
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    if s == "-0" {
        s = "0".into();
    }
    out.extend_from_slice(s.as_bytes());
}

fn write_name(n: &[u8], out: &mut Vec<u8>) {
    out.push(b'/');
    for &c in n {
        let regular = c > b' '
            && c < 0x7F
            && !matches!(c, b'#' | b'/' | b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'%');
        if regular {
            out.push(c);
        } else {
            out.extend_from_slice(format!("#{c:02X}").as_bytes());
        }
    }
}

/// Las cadenas se escriben en hexadecimal: sin problemas de escapes.
pub fn write_string(s: &[u8], out: &mut Vec<u8>) {
    out.push(b'<');
    for &c in s {
        out.extend_from_slice(format!("{c:02X}").as_bytes());
    }
    out.push(b'>');
}

fn write_dict(d: &Dict, out: &mut Vec<u8>) {
    out.extend_from_slice(b"<<");
    for (k, v) in d.iter() {
        write_name(k, out);
        out.push(b' ');
        write_object(v, out);
    }
    out.extend_from_slice(b">>");
}

/// Comprime con Flate.
pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    let _ = enc.write_all(data);
    enc.finish().unwrap_or_default()
}

/// Crea un stream nuevo con estos datos (sin comprimir) comprimidos con Flate.
/// Conserva las claves de `base` que no tienen que ver con la codificación.
pub fn new_stream(base: Option<&Dict>, data: &[u8]) -> Object {
    let mut dict = Dict::new();
    if let Some(b) = base {
        for (k, v) in b.iter() {
            if !matches!(k, b"Length" | b"Filter" | b"DecodeParms" | b"DL" | b"F" | b"FFilter" | b"FDecodeParms") {
                dict.insert(k.to_vec(), v.clone());
            }
        }
    }
    let z = deflate(data);
    dict.insert(b"Filter".to_vec(), Object::Name(b"FlateDecode".to_vec()));
    dict.insert(b"Length".to_vec(), Object::Int(z.len() as i64));
    Object::Stream(Stream {
        dict,
        data: StreamData::Owned(z.into()),
        owner: None,
    })
}

/// Cambios pendientes sobre un documento.
#[derive(Default)]
pub struct Update {
    /// Objetos nuevos o modificados, por número.
    pub objects: BTreeMap<u32, Object>,
    /// Siguiente número de objeto libre.
    next: u32,
}

impl Update {
    pub fn new(doc: &Document) -> Update {
        Update {
            objects: BTreeMap::new(),
            next: doc.object_count().max(1) as u32,
        }
    }

    /// Reserva un número para un objeto nuevo.
    pub fn add(&mut self, o: Object) -> ObjRef {
        let num = self.next;
        self.next += 1;
        self.objects.insert(num, o);
        ObjRef::new(num, 0)
    }

    /// Reserva un número para un objeto que se escribirá después con `set`.
    pub fn reserve_ref(&mut self) -> ObjRef {
        self.add(Object::Null)
    }

    /// Sustituye un objeto existente (conserva su número).
    pub fn set(&mut self, r: ObjRef, o: Object) {
        self.objects.insert(r.num, o);
    }

    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    /// Bytes que hay que añadir al final del fichero original.
    pub fn serialize(&self, doc: &Document) -> Result<Vec<u8>> {
        if doc.is_encrypted() {
            return Err(Error::Unsupported(
                "guardar cambios en PDFs cifrados (todavía)".into(),
            ));
        }
        let base = doc.data();
        let base_len = base.len() as u64;
        let mut out: Vec<u8> = Vec::new();
        // Fin de línea si el original no termina en uno.
        if !base.ends_with(b"\n") && !base.ends_with(b"\r") {
            out.push(b'\n');
        }

        // BTreeMap garantiza que `written` quede estrictamente ordenado por número de objeto.
        let mut written: Vec<(u32, u64, u16)> = Vec::with_capacity(self.objects.len() + 1);
        for (&num, o) in &self.objects {
            let generation = match doc.xref_entry(num) {
                Some(XrefEntry::Offset { generation, .. }) => generation,
                _ => 0,
            };
            let off = base_len + out.len() as u64;
            out.extend_from_slice(format!("{num} {generation} obj\n").as_bytes());
            match o {
                Object::Stream(s) => {
                    let raw = s.raw(base)?;
                    let mut d = s.dict.clone();
                    d.insert(b"Length".to_vec(), Object::Int(raw.len() as i64));
                    write_dict(&d, &mut out);
                    out.extend_from_slice(b"\nstream\n");
                    out.extend_from_slice(raw);
                    out.extend_from_slice(b"\nendstream");
                }
                other => write_object(other, &mut out),
            }
            out.extend_from_slice(b"\nendobj\n");
            written.push((num, off, generation));
        }

        let max_written = written
            .last()
            .map(|&(n, _, _)| n as usize + 1)
            .unwrap_or(0);
        let size = (self.next as usize)
            .max(doc.object_count())
            .max(max_written);

        let mut trailer = Dict::new();
        for k in [&b"Root"[..], b"Info", b"ID"] {
            if let Some(v) = doc.trailer().get(k) {
                trailer.insert(k.to_vec(), v.clone());
            }
        }

        let xref_off = base_len + out.len() as u64;
        if let Some(prev) = doc.startxref().filter(|_| !doc.was_repaired()) {
            // Actualización incremental real: solo se escriben las subsecciones de
            // los objetos tocados, encadenadas con `/Prev` a la tabla anterior.
            trailer.insert(b"Prev".to_vec(), Object::Int(prev as i64));
            let prev_was_xref_stream = doc.trailer().get_name(b"Type") == Some(b"XRef");
            if prev_was_xref_stream {
                let xnum = size as u32;
                written.push((xnum, xref_off, 0));
                let index = contiguous_runs(&written);
                let rows: Vec<(u8, u64, u16)> = written
                    .iter()
                    .map(|&(_, off, generation)| (1, off, generation))
                    .collect();
                write_xref_stream(
                    &mut out,
                    xnum,
                    xnum as usize + 1,
                    Some(&index),
                    &rows,
                    trailer,
                );
            } else {
                out.extend_from_slice(b"xref\n");
                if written.is_empty() {
                    out.extend_from_slice(b"0 1\n0000000000 65535 f\r\n");
                } else {
                    let mut pos = 0;
                    for (first, count) in contiguous_runs(&written) {
                        out.extend_from_slice(format!("{first} {count}\n").as_bytes());
                        for &(_, off, generation) in &written[pos..pos + count] {
                            out.extend_from_slice(format!("{off:010} {generation:05} n\r\n").as_bytes());
                        }
                        pos += count;
                    }
                }
                trailer.insert(b"Size".to_vec(), Object::Int(size as i64));
                out.extend_from_slice(b"trailer\n");
                write_dict(&trailer, &mut out);
                out.push(b'\n');
            }
        } else {
            // Respaldo para ficheros reparados o sin `startxref`: tabla completa
            // autosuficiente para dejar el PDF saneado.
            let mut entries: Vec<Option<XrefEntry>> = doc.xref_entries();
            entries.resize(size, None);
            for &(num, off, generation) in &written {
                entries[num as usize] = Some(XrefEntry::Offset { offset: off, generation });
            }
            let compressed = entries
                .iter()
                .any(|e| matches!(e, Some(XrefEntry::Compressed { .. })));
            if compressed {
                let xnum = size as u32;
                entries.push(Some(XrefEntry::Offset {
                    offset: xref_off,
                    generation: 0,
                }));
                let rows: Vec<(u8, u64, u16)> = entries
                    .iter()
                    .map(|e| match e {
                        Some(XrefEntry::Offset { offset, generation }) => (1, *offset, *generation),
                        Some(XrefEntry::Compressed { stream, index }) => {
                            (2, *stream as u64, *index as u16)
                        }
                        _ => (0, 0, 0),
                    })
                    .collect();
                write_xref_stream(&mut out, xnum, entries.len(), None, &rows, trailer);
            } else {
                out.extend_from_slice(format!("xref\n0 {}\n", entries.len()).as_bytes());
                for (i, e) in entries.iter().enumerate() {
                    let line = match e {
                        Some(XrefEntry::Offset { offset, generation }) => {
                            format!("{offset:010} {generation:05} n\r\n")
                        }
                        _ if i == 0 => "0000000000 65535 f\r\n".to_string(),
                        _ => "0000000000 00000 f\r\n".to_string(),
                    };
                    out.extend_from_slice(line.as_bytes());
                }
                trailer.insert(b"Size".to_vec(), Object::Int(entries.len() as i64));
                out.extend_from_slice(b"trailer\n");
                write_dict(&trailer, &mut out);
                out.push(b'\n');
            }
        }
        out.extend_from_slice(format!("startxref\n{xref_off}\n%%EOF\n").as_bytes());
        Ok(out)
    }

    /// El documento completo con los cambios: original + actualización.
    pub fn apply(&self, doc: &Document) -> Result<Vec<u8>> {
        let tail = self.serialize(doc)?;
        let mut all = Vec::with_capacity(doc.data().len() + tail.len());
        all.extend_from_slice(doc.data());
        all.extend_from_slice(&tail);
        Ok(all)
    }
}

/// Agrupa una lista ordenada de `(num, offset, gen)` en subsecciones contiguas `(inicio, cuenta)`.
fn contiguous_runs(written: &[(u32, u64, u16)]) -> Vec<(u32, usize)> {
    let mut runs: Vec<(u32, usize)> = Vec::new();
    for &(num, _, _) in written {
        if let Some(last) = runs.last_mut() {
            if last.0 as usize + last.1 == num as usize {
                last.1 += 1;
                continue;
            }
        }
        runs.push((num, 1));
    }
    runs
}

fn write_xref_stream(
    out: &mut Vec<u8>,
    xnum: u32,
    size: usize,
    index: Option<&[(u32, usize)]>,
    entries: &[(u8, u64, u16)],
    mut trailer: Dict,
) {
    let max_a = entries.iter().map(|&(_, a, _)| a).max().unwrap_or(0);
    let w1: usize = if max_a <= u32::MAX as u64 { 4 } else { 8 };
    let mut rows = Vec::with_capacity(entries.len() * (1 + w1 + 2));
    for &(t, a, b) in entries {
        rows.push(t);
        if w1 == 4 {
            rows.extend_from_slice(&(a as u32).to_be_bytes());
        } else {
            rows.extend_from_slice(&a.to_be_bytes());
        }
        rows.extend_from_slice(&b.to_be_bytes());
    }
    let z = deflate(&rows);
    trailer.insert(b"Type".to_vec(), Object::Name(b"XRef".to_vec()));
    trailer.insert(b"Size".to_vec(), Object::Int(size as i64));
    if let Some(runs) = index {
        let mut arr = Vec::with_capacity(runs.len() * 2);
        for &(first, count) in runs {
            arr.push(Object::Int(first as i64));
            arr.push(Object::Int(count as i64));
        }
        trailer.insert(b"Index".to_vec(), Object::Array(arr));
    }
    trailer.insert(
        b"W".to_vec(),
        Object::Array(vec![Object::Int(1), Object::Int(w1 as i64), Object::Int(2)]),
    );
    trailer.insert(b"Filter".to_vec(), Object::Name(b"FlateDecode".to_vec()));
    trailer.insert(b"Length".to_vec(), Object::Int(z.len() as i64));
    out.extend_from_slice(format!("{xnum} 0 obj\n").as_bytes());
    write_dict(&trailer, out);
    out.extend_from_slice(b"\nstream\n");
    out.extend_from_slice(&z);
    out.extend_from_slice(b"\nendstream\nendobj\n");
}

/// Escribe un PDF nuevo desde cero: `objects[i]` es el objeto número i+1.
pub fn write_fresh(objects: &[Object], root: ObjRef, info: Option<ObjRef>) -> Vec<u8> {
    let mut out: Vec<u8> = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offs = Vec::with_capacity(objects.len());
    for (i, o) in objects.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        match o {
            Object::Stream(s) => {
                let raw: &[u8] = match &s.data {
                    StreamData::Owned(b) => b,
                    StreamData::File { .. } => &[],
                };
                let mut d = s.dict.clone();
                d.insert(b"Length".to_vec(), Object::Int(raw.len() as i64));
                write_dict(&d, &mut out);
                out.extend_from_slice(b"\nstream\n");
                out.extend_from_slice(raw);
                out.extend_from_slice(b"\nendstream");
            }
            other => write_object(other, &mut out),
        }
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f\r\n", objects.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n\r\n").as_bytes());
    }
    let mut t = Dict::new();
    t.insert(b"Size".to_vec(), Object::Int(objects.len() as i64 + 1));
    t.insert(b"Root".to_vec(), Object::Ref(root));
    if let Some(i) = info {
        t.insert(b"Info".to_vec(), Object::Ref(i));
    }
    out.extend_from_slice(b"trailer\n");
    write_dict(&t, &mut out);
    out.extend_from_slice(format!("\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pdf_con_muchos_objetos(extra: usize) -> Vec<u8> {
        let mut catalog = Dict::new();
        catalog.insert(b"Type".to_vec(), Object::Name(b"Catalog".to_vec()));
        catalog.insert(b"Pages".to_vec(), Object::Ref(ObjRef::new(2, 0)));

        let mut pages = Dict::new();
        pages.insert(b"Type".to_vec(), Object::Name(b"Pages".to_vec()));
        pages.insert(
            b"Kids".to_vec(),
            Object::Array(vec![Object::Ref(ObjRef::new(3, 0))]),
        );
        pages.insert(b"Count".to_vec(), Object::Int(1));

        let mut page = Dict::new();
        page.insert(b"Type".to_vec(), Object::Name(b"Page".to_vec()));
        page.insert(b"Parent".to_vec(), Object::Ref(ObjRef::new(2, 0)));
        page.insert(
            b"MediaBox".to_vec(),
            Object::Array(vec![
                Object::Int(0),
                Object::Int(0),
                Object::Int(200),
                Object::Int(200),
            ]),
        );

        let mut objs = vec![Object::Dict(catalog), Object::Dict(pages), Object::Dict(page)];
        for i in 0..extra {
            objs.push(Object::Int(i as i64));
        }
        write_fresh(&objs, ObjRef::new(1, 0), None)
    }

    fn pdf_con_xref_stream(extra: usize) -> Vec<u8> {
        let mut out: Vec<u8> = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
        let mut catalog = Dict::new();
        catalog.insert(b"Type".to_vec(), Object::Name(b"Catalog".to_vec()));
        catalog.insert(b"Pages".to_vec(), Object::Ref(ObjRef::new(2, 0)));

        let mut pages = Dict::new();
        pages.insert(b"Type".to_vec(), Object::Name(b"Pages".to_vec()));
        pages.insert(
            b"Kids".to_vec(),
            Object::Array(vec![Object::Ref(ObjRef::new(3, 0))]),
        );
        pages.insert(b"Count".to_vec(), Object::Int(1));

        let mut page = Dict::new();
        page.insert(b"Type".to_vec(), Object::Name(b"Page".to_vec()));
        page.insert(b"Parent".to_vec(), Object::Ref(ObjRef::new(2, 0)));
        page.insert(
            b"MediaBox".to_vec(),
            Object::Array(vec![
                Object::Int(0),
                Object::Int(0),
                Object::Int(200),
                Object::Int(200),
            ]),
        );

        let mut objs = vec![Object::Dict(catalog), Object::Dict(pages), Object::Dict(page)];
        for i in 0..extra {
            objs.push(Object::Int(i as i64));
        }
        let mut rows = vec![(0u8, 0u64, 65535u16)];
        for (i, o) in objs.iter().enumerate() {
            let off = out.len() as u64;
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            write_object(o, &mut out);
            out.extend_from_slice(b"\nendobj\n");
            rows.push((1, off, 0));
        }
        let xnum = (objs.len() + 1) as u32;
        let xref_off = out.len() as u64;
        rows.push((1, xref_off, 0));
        let mut trailer = Dict::new();
        trailer.insert(b"Root".to_vec(), Object::Ref(ObjRef::new(1, 0)));
        write_xref_stream(&mut out, xnum, rows.len(), None, &rows, trailer);
        out.extend_from_slice(format!("startxref\n{xref_off}\n%%EOF\n").as_bytes());
        out
    }

    #[test]
    fn nombres_y_numeros() {
        let mut o = Vec::new();
        write_name(b"A B#(x)", &mut o);
        assert_eq!(o, b"/A#20B#23#28x#29");
        let mut o = Vec::new();
        write_real(1.5, &mut o);
        o.push(b' ');
        write_real(-0.0000001, &mut o);
        o.push(b' ');
        write_real(12.0, &mut o);
        assert_eq!(o, b"1.5 0 12");
    }

    #[test]
    fn xref_incremental_solo_escribe_subsecciones_tocadas() {
        // 400 objetos -> tabla completa serían ~8 KB; actualización de 2 objetos debe ser < 500 B.
        let base = pdf_con_muchos_objetos(400);
        let doc = Document::from_bytes(base.clone()).unwrap();
        assert!(!doc.was_repaired());

        let mut up = Update::new(&doc);
        up.set(ObjRef::new(50, 0), Object::Int(9999));
        let nuevo = up.add(Object::String(b"hola".to_vec()));
        let tail = up.serialize(&doc).unwrap();
        assert!(
            tail.len() < 500,
            "la cola incremental no debería reescribir toda la xref ({} bytes)",
            tail.len()
        );
        let tail_str = String::from_utf8_lossy(&tail);
        assert!(tail_str.contains("xref\n50 1\n"), "falta subsección 50 1:\n{tail_str}");
        assert!(
            tail_str.contains(&format!("{} 1\n", nuevo.num)),
            "falta subsección del objeto nuevo:\n{tail_str}"
        );
        assert!(tail_str.contains("/Prev "), "falta /Prev:\n{tail_str}");

        // Reabrir y encadenar una segunda actualización incremental.
        let mut v1 = base.clone();
        v1.extend_from_slice(&tail);
        let doc1 = Document::from_bytes(v1.clone()).unwrap();
        assert!(!doc1.was_repaired());
        assert_eq!(doc1.get(ObjRef::new(50, 0)).unwrap().as_int(), Some(9999));
        assert_eq!(doc1.get(ObjRef::new(51, 0)).unwrap().as_int(), Some(47));
        assert_eq!(doc1.get(nuevo).unwrap().as_string(), Some(&b"hola"[..]));

        let mut up2 = Update::new(&doc1);
        up2.set(ObjRef::new(50, 0), Object::Int(12345));
        let v2 = up2.apply(&doc1).unwrap();
        let doc2 = Document::from_bytes(v2.clone()).unwrap();
        assert_eq!(doc2.get(ObjRef::new(50, 0)).unwrap().as_int(), Some(12345));
        assert_eq!(doc2.get(nuevo).unwrap().as_string(), Some(&b"hola"[..]));
        assert_eq!(doc2.get(ObjRef::new(100, 0)).unwrap().as_int(), Some(96));

        // Deshacer cortando al tamaño de v1 restaura el estado previo exacto.
        let doc_undo = Document::from_bytes(v2[..v1.len()].to_vec()).unwrap();
        assert_eq!(doc_undo.get(ObjRef::new(50, 0)).unwrap().as_int(), Some(9999));
    }

    #[test]
    fn xref_stream_incremental_usa_index_y_prev() {
        let base = pdf_con_xref_stream(400);
        let doc = Document::from_bytes(base).unwrap();
        assert!(!doc.was_repaired());
        assert_eq!(doc.trailer().get_name(b"Type"), Some(&b"XRef"[..]));

        let mut up = Update::new(&doc);
        up.set(ObjRef::new(40, 0), Object::Int(777));
        let n1 = up.add(Object::Int(888));
        let tail = up.serialize(&doc).unwrap();
        assert!(
            tail.len() < 500,
            "xref stream incremental demasiado grande ({} bytes)",
            tail.len()
        );
        let tail_str = String::from_utf8_lossy(&tail);
        assert!(tail_str.contains("/Type /XRef"));
        assert!(tail_str.contains("/Index ["));
        assert!(tail_str.contains("/Prev "));

        let v1 = up.apply(&doc).unwrap();
        let doc1 = Document::from_bytes(v1).unwrap();
        assert!(!doc1.was_repaired());
        assert_eq!(doc1.get(ObjRef::new(40, 0)).unwrap().as_int(), Some(777));
        assert_eq!(doc1.get(ObjRef::new(41, 0)).unwrap().as_int(), Some(37));
        assert_eq!(doc1.get(n1).unwrap().as_int(), Some(888));

        // Segunda actualización encadenada sobre xref stream.
        let mut up2 = Update::new(&doc1);
        up2.set(ObjRef::new(41, 0), Object::Int(555));
        let v2 = up2.apply(&doc1).unwrap();
        let doc2 = Document::from_bytes(v2).unwrap();
        assert_eq!(doc2.get(ObjRef::new(40, 0)).unwrap().as_int(), Some(777));
        assert_eq!(doc2.get(ObjRef::new(41, 0)).unwrap().as_int(), Some(555));
        assert_eq!(doc2.get(n1).unwrap().as_int(), Some(888));
    }

    #[test]
    fn pdf_reparado_escribe_xref_completa() {
        let mut broken = pdf_con_muchos_objetos(20);
        // Rompemos la sección xref final para forzar reconstrucción al abrir.
        let pos = broken.windows(4).rposition(|w| w == b"xref").unwrap();
        broken.truncate(pos);
        let doc = Document::from_bytes(broken).unwrap();
        assert!(doc.was_repaired());

        let mut up = Update::new(&doc);
        up.set(ObjRef::new(10, 0), Object::Int(4242));
        let fixed = up.apply(&doc).unwrap();
        let doc2 = Document::from_bytes(fixed).unwrap();
        assert!(!doc2.was_repaired());
        assert_eq!(doc2.get(ObjRef::new(10, 0)).unwrap().as_int(), Some(4242));
        assert_eq!(doc2.get(ObjRef::new(11, 0)).unwrap().as_int(), Some(7));
    }
}
