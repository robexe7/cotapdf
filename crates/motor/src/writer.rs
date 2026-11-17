//! Escritura de PDF: serialización de objetos y guardado incremental.
//!
//! Guardado incremental (como Acrobat): los cambios se añaden al final del
//! fichero sin tocar ni un byte de lo que había. Es rápido (un PDF de 60 MB
//! se guarda en milisegundos), seguro (si algo falla, el original sigue ahí)
//! y deja deshacer: basta con cortar el fichero donde empezaba el cambio.
//!
//! La tabla de referencias que se escribe es completa (todos los objetos),
//! así funciona igual con PDFs clásicos, modernos (xref streams y object
//! streams) y con los que hubo que reparar al abrirlos.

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
        Object::Ref(r) => out.extend_from_slice(format!("{} {} R", r.num, r.gen).as_bytes()),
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
        let mut entries: Vec<Option<XrefEntry>> = doc.xref_entries();
        let size = (self.next as usize).max(entries.len());
        entries.resize(size, None);

        for (&num, o) in &self.objects {
            let gen = match entries.get(num as usize) {
                Some(Some(XrefEntry::Offset { gen, .. })) => *gen,
                _ => 0,
            };
            let off = base_len + out.len() as u64;
            out.extend_from_slice(format!("{num} {gen} obj\n").as_bytes());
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
            entries[num as usize] = Some(XrefEntry::Offset { offset: off, gen });
        }

        // Tabla de referencias completa. Si el documento usa object streams,
        // hace falta un xref stream (la tabla clásica no puede describirlos).
        let compressed = entries
            .iter()
            .any(|e| matches!(e, Some(XrefEntry::Compressed { .. })));
        let mut trailer = Dict::new();
        for k in [&b"Root"[..], b"Info", b"ID"] {
            if let Some(v) = doc.trailer().get(k) {
                trailer.insert(k.to_vec(), v.clone());
            }
        }
        if let Some(p) = doc.startxref() {
            trailer.insert(b"Prev".to_vec(), Object::Int(p as i64));
        }
        let xref_off = base_len + out.len() as u64;
        if compressed {
            // El propio xref stream ocupa un número más.
            let xnum = size as u32;
            entries.push(Some(XrefEntry::Offset {
                offset: xref_off,
                gen: 0,
            }));
            let mut rows = Vec::with_capacity(entries.len() * 7);
            for e in &entries {
                let (t, a, b): (u8, u64, u16) = match e {
                    Some(XrefEntry::Offset { offset, gen }) => (1, *offset, *gen),
                    Some(XrefEntry::Compressed { stream, index }) => (2, *stream as u64, *index as u16),
                    _ => (0, 0, 0),
                };
                rows.push(t);
                rows.extend_from_slice(&(a as u32).to_be_bytes());
                rows.extend_from_slice(&b.to_be_bytes());
            }
            let z = deflate(&rows);
            let mut d = trailer;
            d.insert(b"Type".to_vec(), Object::Name(b"XRef".to_vec()));
            d.insert(b"Size".to_vec(), Object::Int(entries.len() as i64));
            d.insert(
                b"W".to_vec(),
                Object::Array(vec![Object::Int(1), Object::Int(4), Object::Int(2)]),
            );
            d.insert(b"Filter".to_vec(), Object::Name(b"FlateDecode".to_vec()));
            d.insert(b"Length".to_vec(), Object::Int(z.len() as i64));
            out.extend_from_slice(format!("{xnum} 0 obj\n").as_bytes());
            write_dict(&d, &mut out);
            out.extend_from_slice(b"\nstream\n");
            out.extend_from_slice(&z);
            out.extend_from_slice(b"\nendstream\nendobj\n");
        } else {
            out.extend_from_slice(format!("xref\n0 {}\n", entries.len()).as_bytes());
            for (i, e) in entries.iter().enumerate() {
                let line = match e {
                    Some(XrefEntry::Offset { offset, gen }) => format!("{offset:010} {gen:05} n\r\n"),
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
}
