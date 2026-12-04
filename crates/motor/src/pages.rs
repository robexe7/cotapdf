//! Organizar páginas: girar, borrar, mover, insertar las de otro PDF y
//! extraer páginas a un PDF nuevo.
//!
//! - Girar, borrar, mover e insertar se guardan como actualización
//!   incremental: se reescribe el árbol de páginas como una lista plana (los
//!   atributos heredados se copian a cada página) y nada más.
//! - Extraer escribe un PDF nuevo desde cero con solo lo que necesitan esas
//!   páginas (no arrastra el resto del documento).

use std::collections::{HashMap, HashSet};

use crate::document::{Document, Page, Rect};
use crate::error::{Error, Result};
use crate::object::{Dict, ObjRef, Object, Stream, StreamData};
use crate::writer::Update;

/// Una página del resultado: de este documento, de otro o una hoja en blanco.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageSrc {
    Own(usize),
    Other(usize),
    /// Página en blanco con ancho y alto en puntos PDF (guardados como bits IEEE-754).
    Blank { w_bits: u64, h_bits: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageSpec {
    pub src: PageSrc,
    /// Grados a sumar al giro de la página (múltiplo de 90).
    pub rotate: i32,
}

impl PageSpec {
    pub fn own(i: usize) -> PageSpec {
        PageSpec {
            src: PageSrc::Own(i),
            rotate: 0,
        }
    }

    pub fn blank(width: f64, height: f64) -> PageSpec {
        PageSpec {
            src: PageSrc::Blank {
                w_bits: width.max(1.0).to_bits(),
                h_bits: height.max(1.0).to_bits(),
            },
            rotate: 0,
        }
    }
}

fn rect_obj(r: &Rect) -> Object {
    Object::Array(vec![
        Object::Real(r.x0),
        Object::Real(r.y0),
        Object::Real(r.x1),
        Object::Real(r.y1),
    ])
}

fn norm_rot(r: i32) -> i32 {
    ((r % 360) + 360) % 360 / 90 * 90
}

/// Destino de los objetos copiados.
trait Sink {
    fn reserve(&mut self) -> ObjRef;
    fn put(&mut self, r: ObjRef, o: Object);
}

impl Sink for Update {
    fn reserve(&mut self) -> ObjRef {
        self.add(Object::Null)
    }
    fn put(&mut self, r: ObjRef, o: Object) {
        self.set(r, o);
    }
}

/// Documento nuevo en memoria (para escribirlo desde cero).
#[derive(Default)]
struct Fresh {
    objs: Vec<Object>,
}

impl Sink for Fresh {
    fn reserve(&mut self) -> ObjRef {
        self.objs.push(Object::Null);
        ObjRef::new(self.objs.len() as u32, 0)
    }
    fn put(&mut self, r: ObjRef, o: Object) {
        self.objs[r.num as usize - 1] = o;
    }
}

/// Copia objetos de un documento a otro renumerándolos. Las páginas que no
/// se copian se cambian por `null` (así un enlace a otra página no arrastra
/// todo el documento) y el `/Parent` de páginas y nodos se omite.
struct Copier<'a> {
    src: &'a Document,
    map: HashMap<ObjRef, ObjRef>,
}

impl<'a> Copier<'a> {
    fn new(src: &'a Document) -> Copier<'a> {
        Copier {
            src,
            map: HashMap::new(),
        }
    }

    fn copy_ref(&mut self, r: ObjRef, sink: &mut dyn Sink, depth: u32) -> Object {
        if let Some(n) = self.map.get(&r) {
            return Object::Ref(*n);
        }
        let Ok(o) = self.src.get(r) else {
            return Object::Null;
        };
        if let Some(d) = o.as_dict() {
            if matches!(d.get_name(b"Type"), Some(b"Page" | b"Pages")) {
                return Object::Null;
            }
        }
        let n = sink.reserve();
        self.map.insert(r, n);
        let c = self.copy(&o, sink, depth + 1);
        sink.put(n, c);
        Object::Ref(n)
    }

    fn copy(&mut self, o: &Object, sink: &mut dyn Sink, depth: u32) -> Object {
        if depth > 200 {
            return Object::Null;
        }
        match o {
            Object::Ref(r) => self.copy_ref(*r, sink, depth),
            Object::Array(a) => Object::Array(a.iter().map(|v| self.copy(v, sink, depth + 1)).collect()),
            Object::Dict(d) => Object::Dict(self.copy_dict(d, sink, depth)),
            Object::Stream(s) => {
                let raw = s.raw(self.src.data()).map(|b| b.to_vec()).unwrap_or_default();
                Object::Stream(Stream {
                    dict: self.copy_dict(&s.dict, sink, depth),
                    data: StreamData::Owned(raw.into()),
                    owner: None,
                })
            }
            other => other.clone(),
        }
    }

    fn copy_dict(&mut self, d: &Dict, sink: &mut dyn Sink, depth: u32) -> Dict {
        let is_node = matches!(d.get_name(b"Type"), Some(b"Page" | b"Pages"));
        let mut out = Dict::new();
        for (k, v) in d.iter() {
            if is_node && k == b"Parent" {
                continue;
            }
            out.insert(k.to_vec(), self.copy(v, sink, depth + 1));
        }
        out
    }
}

/// Diccionario de página con los atributos heredados escritos en ella.
fn flat_page(pg: &Page, extra_rot: i32) -> Dict {
    let mut d = pg.dict.clone();
    d.insert(b"Type".to_vec(), Object::Name(b"Page".to_vec()));
    d.insert(b"MediaBox".to_vec(), rect_obj(&pg.media_box));
    let cb = &pg.crop_box;
    let mb = &pg.media_box;
    if (cb.x0, cb.y0, cb.x1, cb.y1) != (mb.x0, mb.y0, mb.x1, mb.y1) {
        d.insert(b"CropBox".to_vec(), rect_obj(cb));
    }
    if let Some(r) = &pg.resources {
        d.insert(b"Resources".to_vec(), r.clone());
    }
    let rot = norm_rot(pg.rotate + extra_rot);
    if rot == 0 {
        d.remove(b"Rotate");
    } else {
        d.insert(b"Rotate".to_vec(), Object::Int(rot as i64));
    }
    d
}

/// Clona las anotaciones de una página duplicada como objetos independientes
/// para que pintar, mover o borrar en la copia no altere la página original.
fn clone_annots(doc: &Document, annots_obj: &Object, new_page: ObjRef, up: &mut Update) -> Object {
    let Ok(resolved) = doc.resolve(annots_obj) else {
        return Object::Array(Vec::new());
    };
    let Some(items) = resolved.as_array() else {
        return Object::Array(Vec::new());
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Ok(obj) = doc.resolve(item) else { continue };
        let cloned = match &*obj {
            Object::Dict(d) => {
                let mut d = d.clone();
                if d.get(b"P").is_some() {
                    d.insert(b"P".to_vec(), Object::Ref(new_page));
                }
                Object::Dict(d)
            }
            other => other.clone(),
        };
        let r = up.add(cloned);
        out.push(Object::Ref(r));
    }
    Object::Array(out)
}

/// Rehace la lista de páginas del documento según `specs` (en ese orden):
/// sirve para girar, borrar, mover, duplicar, insertar páginas en blanco e
/// insertar páginas de `other`. Devuelve el PDF completo nuevo (actualización
/// incremental).
pub fn rebuild(doc: &Document, other: Option<&Document>, specs: &[PageSpec]) -> Result<Vec<u8>> {
    if doc.is_encrypted() || other.is_some_and(|o| o.is_encrypted()) {
        return Err(Error::Unsupported("organizar páginas de PDFs cifrados (todavía)".into()));
    }
    if specs.is_empty() {
        return Err(Error::invalid("un PDF necesita al menos una página"));
    }
    let mut up = Update::new(doc);
    let root = doc.pages_root();
    let mut kids = Vec::with_capacity(specs.len());
    let mut used: HashSet<ObjRef> = HashSet::new();
    let mut copier = other.map(Copier::new);
    for spec in specs {
        match spec.src {
            PageSrc::Own(i) => {
                let pg = doc.page(i)?;
                let mut d = flat_page(&pg, spec.rotate);
                d.insert(b"Parent".to_vec(), Object::Ref(root));
                // Una página que aparece dos veces necesita otro objeto y
                // copias independientes de sus anotaciones.
                let r = if used.insert(pg.id) {
                    up.set(pg.id, Object::Dict(d));
                    pg.id
                } else {
                    let nr = up.reserve_ref();
                    if let Some(annots) = d.get(b"Annots").cloned() {
                        let cloned = clone_annots(doc, &annots, nr, &mut up);
                        d.insert(b"Annots".to_vec(), cloned);
                    }
                    up.set(nr, Object::Dict(d));
                    nr
                };
                kids.push(Object::Ref(r));
            }
            PageSrc::Blank { w_bits, h_bits } => {
                let w = f64::from_bits(w_bits).max(1.0);
                let h = f64::from_bits(h_bits).max(1.0);
                let mut d = Dict::new();
                d.insert(b"Type".to_vec(), Object::Name(b"Page".to_vec()));
                d.insert(b"Parent".to_vec(), Object::Ref(root));
                d.insert(b"MediaBox".to_vec(), rect_obj(&Rect { x0: 0.0, y0: 0.0, x1: w, y1: h }));
                d.insert(b"Resources".to_vec(), Object::Dict(Dict::new()));
                let rot = norm_rot(spec.rotate);
                if rot != 0 {
                    d.insert(b"Rotate".to_vec(), Object::Int(rot as i64));
                }
                let r = up.add(Object::Dict(d));
                kids.push(Object::Ref(r));
            }
            PageSrc::Other(i) => {
                let (Some(od), Some(c)) = (other, copier.as_mut()) else {
                    return Err(Error::invalid("falta el otro documento"));
                };
                let pg = od.page(i)?;
                let r = up.reserve_ref();
                c.map.insert(pg.id, r);
                let flat = flat_page(&pg, spec.rotate);
                let mut d = Dict::new();
                for (k, v) in flat.iter() {
                    if k == b"Parent" {
                        continue;
                    }
                    let v = c.copy(v, &mut up, 0);
                    d.insert(k.to_vec(), v);
                }
                d.insert(b"Parent".to_vec(), Object::Ref(root));
                up.set(r, Object::Dict(d));
                kids.push(Object::Ref(r));
            }
        }
    }
    let mut rd = Dict::new();
    rd.insert(b"Type".to_vec(), Object::Name(b"Pages".to_vec()));
    rd.insert(b"Count".to_vec(), Object::Int(kids.len() as i64));
    rd.insert(b"Kids".to_vec(), Object::Array(kids));
    up.set(root, Object::Dict(rd));
    up.apply(doc)
}

/// Lista de páginas actual (para construir `specs`).
pub fn all_pages(doc: &Document) -> Vec<PageSpec> {
    (0..doc.page_count()).map(PageSpec::own).collect()
}

/// Escribe un PDF nuevo con solo las páginas `pages` (en ese orden).
pub fn extract(doc: &Document, pages: &[usize]) -> Result<Vec<u8>> {
    if doc.is_encrypted() {
        return Err(Error::Unsupported("extraer páginas de PDFs cifrados (todavía)".into()));
    }
    if pages.is_empty() {
        return Err(Error::invalid("no hay páginas que extraer"));
    }
    let mut sink = Fresh::default();
    let catalog = sink.reserve();
    let root = sink.reserve();
    let mut c = Copier::new(doc);
    // Primero se reservan las páginas: así los enlaces entre ellas se conservan.
    let mut refs = Vec::with_capacity(pages.len());
    let mut loaded = Vec::with_capacity(pages.len());
    for &i in pages {
        let pg = doc.page(i)?;
        let r = match c.map.get(&pg.id) {
            Some(_) => sink.reserve(), // la misma página dos veces
            None => {
                let r = sink.reserve();
                c.map.insert(pg.id, r);
                r
            }
        };
        refs.push(r);
        loaded.push(pg);
    }
    for (pg, r) in loaded.iter().zip(&refs) {
        let flat = flat_page(pg, 0);
        let mut d = Dict::new();
        for (k, v) in flat.iter() {
            if k == b"Parent" {
                continue;
            }
            let v = c.copy(v, &mut sink, 0);
            d.insert(k.to_vec(), v);
        }
        d.insert(b"Parent".to_vec(), Object::Ref(root));
        sink.put(*r, Object::Dict(d));
    }
    let mut rd = Dict::new();
    rd.insert(b"Type".to_vec(), Object::Name(b"Pages".to_vec()));
    rd.insert(b"Count".to_vec(), Object::Int(refs.len() as i64));
    rd.insert(
        b"Kids".to_vec(),
        Object::Array(refs.iter().map(|r| Object::Ref(*r)).collect()),
    );
    sink.put(root, Object::Dict(rd));
    let mut cd = Dict::new();
    cd.insert(b"Type".to_vec(), Object::Name(b"Catalog".to_vec()));
    cd.insert(b"Pages".to_vec(), Object::Ref(root));
    sink.put(catalog, Object::Dict(cd));
    // Metadatos del original (título, autor...).
    let info = doc
        .trailer()
        .get(b"Info")
        .cloned()
        .map(|i| c.copy(&i, &mut sink, 0))
        .and_then(|o| o.as_objref());
    Ok(crate::writer::write_fresh(&sink.objs, catalog, info))
}
