use std::fmt;
use std::sync::Arc;

use crate::error::{Error, Result};

/// Referencia indirecta a un objeto: `num gen R`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjRef {
    pub num: u32,
    pub generation: u16,
}

impl ObjRef {
    pub fn new(num: u32, generation: u16) -> Self {
        ObjRef { num, generation }
    }
}

/// Un objeto PDF.
#[derive(Debug, Clone, PartialEq)]
pub enum Object {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Name(Vec<u8>),
    String(Vec<u8>),
    Array(Vec<Object>),
    Dict(Dict),
    Stream(Stream),
    Ref(ObjRef),
}

impl Object {
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Object::Int(i) => Some(*i),
            Object::Real(r) => Some(*r as i64),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Object::Int(i) => Some(*i as f64),
            Object::Real(r) => Some(*r),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Object::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_name(&self) -> Option<&[u8]> {
        match self {
            Object::Name(n) => Some(n),
            _ => None,
        }
    }
    pub fn as_string(&self) -> Option<&[u8]> {
        match self {
            Object::String(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_array(&self) -> Option<&[Object]> {
        match self {
            Object::Array(a) => Some(a),
            _ => None,
        }
    }
    /// Devuelve el diccionario del objeto (también el de un stream).
    pub fn as_dict(&self) -> Option<&Dict> {
        match self {
            Object::Dict(d) => Some(d),
            Object::Stream(s) => Some(&s.dict),
            _ => None,
        }
    }
    pub fn as_stream(&self) -> Option<&Stream> {
        match self {
            Object::Stream(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_objref(&self) -> Option<ObjRef> {
        match self {
            Object::Ref(r) => Some(*r),
            _ => None,
        }
    }
    pub fn is_null(&self) -> bool {
        matches!(self, Object::Null)
    }
    pub fn type_name(&self) -> &'static str {
        match self {
            Object::Null => "null",
            Object::Bool(_) => "bool",
            Object::Int(_) => "int",
            Object::Real(_) => "real",
            Object::Name(_) => "name",
            Object::String(_) => "string",
            Object::Array(_) => "array",
            Object::Dict(_) => "dict",
            Object::Stream(_) => "stream",
            Object::Ref(_) => "ref",
        }
    }
}

/// Diccionario PDF. Son casi siempre pequeños (< 20 claves), así que un vector
/// con búsqueda lineal es más rápido que un HashMap y ocupa menos memoria.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Dict {
    entries: Vec<(Vec<u8>, Object)>,
}

impl Dict {
    pub fn new() -> Self {
        Dict {
            entries: Vec::new(),
        }
    }
    pub fn get(&self, key: &[u8]) -> Option<&Object> {
        self.entries
            .iter()
            .find(|(k, _)| k.as_slice() == key)
            .map(|(_, v)| v)
    }
    pub fn get_name(&self, key: &[u8]) -> Option<&[u8]> {
        self.get(key).and_then(|o| o.as_name())
    }
    pub fn get_int(&self, key: &[u8]) -> Option<i64> {
        self.get(key).and_then(|o| o.as_int())
    }
    pub fn insert(&mut self, key: Vec<u8>, value: Object) {
        if let Some(e) = self.entries.iter_mut().find(|(k, _)| *k == key) {
            e.1 = value;
        } else {
            self.entries.push((key, value));
        }
    }
    pub fn remove(&mut self, key: &[u8]) -> Option<Object> {
        let i = self.entries.iter().position(|(k, _)| k.as_slice() == key)?;
        Some(self.entries.remove(i).1)
    }
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&[u8], &mut Object)> {
        self.entries.iter_mut().map(|(k, v)| (k.as_slice(), v))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &Object)> {
        self.entries.iter().map(|(k, v)| (k.as_slice(), v))
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Dónde están los bytes (todavía comprimidos) de un stream.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamData {
    /// Rango dentro del fichero original: no se copia nada hasta que se necesita.
    File { start: usize, len: usize },
    /// Datos en memoria (por ejemplo, creados al editar).
    Owned(Arc<[u8]>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    pub dict: Dict,
    pub data: StreamData,
    /// Objeto indirecto al que pertenece (para descifrarlo en PDFs cifrados).
    pub owner: Option<ObjRef>,
}

impl Stream {
    /// Bytes sin decodificar del stream. `file` son los bytes del fichero.
    pub fn raw<'a>(&'a self, file: &'a [u8]) -> Result<&'a [u8]> {
        match &self.data {
            StreamData::File { start, len } => start
                .checked_add(*len)
                .and_then(|end| file.get(*start..end))
                .ok_or_else(|| Error::invalid("stream fuera del fichero")),
            StreamData::Owned(b) => Ok(b),
        }
    }
}

fn write_bytes_as_text(f: &mut fmt::Formatter<'_>, b: &[u8]) -> fmt::Result {
    write!(f, "{}", String::from_utf8_lossy(b))
}

impl fmt::Display for Object {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Object::Null => write!(f, "null"),
            Object::Bool(b) => write!(f, "{b}"),
            Object::Int(i) => write!(f, "{i}"),
            Object::Real(r) => write!(f, "{r}"),
            Object::Name(n) => {
                write!(f, "/")?;
                write_bytes_as_text(f, n)
            }
            Object::String(s) => {
                if s.iter().all(|&c| (0x20..0x7f).contains(&c)) {
                    write!(f, "(")?;
                    write_bytes_as_text(f, s)?;
                    write!(f, ")")
                } else {
                    write!(f, "<")?;
                    for c in s {
                        write!(f, "{c:02X}")?;
                    }
                    write!(f, ">")
                }
            }
            Object::Array(a) => {
                write!(f, "[")?;
                for (i, o) in a.iter().enumerate() {
                    if i > 0 {
                        write!(f, " ")?;
                    }
                    write!(f, "{o}")?;
                }
                write!(f, "]")
            }
            Object::Dict(d) => write!(f, "{d}"),
            Object::Stream(s) => {
                let len = match &s.data {
                    StreamData::File { len, .. } => *len,
                    StreamData::Owned(b) => b.len(),
                };
                write!(f, "{} stream[{len} bytes]", s.dict)
            }
            Object::Ref(r) => write!(f, "{} {} R", r.num, r.generation),
        }
    }
}

impl fmt::Display for Dict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<<")?;
        for (k, v) in self.iter() {
            write!(f, " /")?;
            write_bytes_as_text(f, k)?;
            write!(f, " {v}")?;
        }
        write!(f, " >>")
    }
}
