//! Documento PDF con carga perezosa.
//!
//! - El fichero se mapea en memoria (`mmap`): abrir no lee el fichero entero, así que
//!   un PDF de 2 GB abre igual de rápido que uno de 20 KB.
//! - Cada objeto se interpreta la primera vez que se pide y se guarda en una caché
//!   sin bloqueos (`OnceLock` por objeto). Varios hilos pueden leer a la vez.
//! - Ir a la página N baja por el árbol de páginas usando `/Count` y búsqueda
//!   binaria: no se recorren las páginas anteriores.

use crate::sync::LockExt;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::ops::Deref;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use memchr::memmem;
use memmap2::Mmap;

use crate::crypt::Crypt;
use crate::error::{Error, Result};
use crate::filter;
use crate::object::{Dict, ObjRef, Object, Stream};
use crate::objstm::ObjStm;
use crate::parser::Parser;
use crate::xref::{self, Xref, XrefEntry};

/// Profundidad máxima de resolución de referencias anidadas.
const MAX_RESOLVE_DEPTH: u32 = 32;

/// Coordenada máxima de un cuadro de página (200.000 pt, unos 70 m).
const MAX_PAGE_COORD: f64 = 200_000.0;

enum Source {
    Mmap(Mmap),
    Bytes(Vec<u8>),
}

impl Source {
    fn bytes(&self) -> &[u8] {
        match self {
            Source::Mmap(m) => m,
            Source::Bytes(b) => b,
        }
    }
}

/// Objeto que puede ser prestado (directo) o compartido (cargado de la caché).
pub enum Resolved<'a> {
    Borrowed(&'a Object),
    Shared(Arc<Object>),
}

impl Deref for Resolved<'_> {
    type Target = Object;
    fn deref(&self) -> &Object {
        match self {
            Resolved::Borrowed(o) => o,
            Resolved::Shared(a) => a,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Rect {
    pub fn new(a: f64, b: f64, c: f64, d: f64) -> Rect {
        Rect {
            x0: a.min(c),
            y0: b.min(d),
            x1: a.max(c),
            y1: b.max(d),
        }
    }
    pub fn width(&self) -> f64 {
        self.x1 - self.x0
    }
    pub fn height(&self) -> f64 {
        self.y1 - self.y0
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let r = Rect {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        };
        if r.x1 <= r.x0 || r.y1 <= r.y0 {
            *self
        } else {
            r
        }
    }
}

/// Página ya localizada, con los atributos heredados del árbol resueltos.
#[derive(Debug, Clone)]
pub struct Page {
    pub index: usize,
    pub id: ObjRef,
    pub dict: Dict,
    pub media_box: Rect,
    pub crop_box: Rect,
    /// 0, 90, 180 o 270.
    pub rotate: i32,
    /// `/Resources` (puede ser una referencia).
    pub resources: Option<Object>,
}

impl Page {
    /// Tamaño visible en puntos (1/72 de pulgada), ya con la rotación aplicada.
    pub fn size(&self) -> (f64, f64) {
        let (w, h) = (self.crop_box.width(), self.crop_box.height());
        if self.rotate % 180 == 0 {
            (w, h)
        } else {
            (h, w)
        }
    }
}

/// Atributos que las páginas heredan de sus nodos padre.
#[derive(Clone, Default)]
struct Inherited {
    resources: Option<Object>,
    media_box: Option<Object>,
    crop_box: Option<Object>,
    rotate: Option<Object>,
}

impl Inherited {
    fn absorb(&mut self, d: &Dict) {
        if let Some(v) = d.get(b"Resources") {
            self.resources = Some(v.clone());
        }
        if let Some(v) = d.get(b"MediaBox") {
            self.media_box = Some(v.clone());
        }
        if let Some(v) = d.get(b"CropBox") {
            self.crop_box = Some(v.clone());
        }
        if let Some(v) = d.get(b"Rotate") {
            self.rotate = Some(v.clone());
        }
    }

    fn merge(&mut self, other: &Inherited) {
        if let Some(v) = &other.resources {
            self.resources = Some(v.clone());
        }
        if let Some(v) = &other.media_box {
            self.media_box = Some(v.clone());
        }
        if let Some(v) = &other.crop_box {
            self.crop_box = Some(v.clone());
        }
        if let Some(v) = &other.rotate {
            self.rotate = Some(v.clone());
        }
    }
}

/// Hijo de un nodo del árbol de páginas, con el rango de páginas que contiene.
struct Kid {
    id: ObjRef,
    start: usize,
    count: usize,
    is_node: bool,
}

/// Object/page cache: flat lock-free `Vec<OnceLock>` for normal PDFs (<= 65,536
/// entries) and sparse `RwLock<HashMap>` for million-object PDFs so `Document::open`
/// avoids allocating tens of megabytes up front.
enum DenseOrSparse<T> {
    Dense(Vec<OnceLock<Arc<T>>>),
    Sparse(RwLock<HashMap<u32, Arc<T>>>),
}

impl<T> DenseOrSparse<T> {
    fn new(count: usize) -> Self {
        if count <= 65_536 {
            Self::Dense((0..count).map(|_| OnceLock::new()).collect())
        } else {
            Self::Sparse(RwLock::new(HashMap::new()))
        }
    }

    #[inline]
    fn get(&self, idx: usize) -> Option<Arc<T>> {
        match self {
            Self::Dense(v) => v.get(idx).and_then(|s| s.get().cloned()),
            Self::Sparse(m) => m.read().ok().and_then(|g| g.get(&(idx as u32)).cloned()),
        }
    }

    #[inline]
    fn insert(&self, idx: usize, val: Arc<T>) -> Arc<T> {
        match self {
            Self::Dense(v) => {
                if let Some(s) = v.get(idx) {
                    let _ = s.set(val.clone());
                    return s.get().cloned().unwrap_or(val);
                }
                val
            }
            Self::Sparse(m) => {
                if let Ok(mut g) = m.write() {
                    return g.entry(idx as u32).or_insert(val).clone();
                }
                val
            }
        }
    }
}

/// Compact lock-free `/Pages` chain table indexed by `/Count` (`packed = obj | (k1 << 32)`,
/// `0` = empty, `u64::MAX` = ambiguous or carries inheritable overrides). Built lazily in
/// parallel using reused L1-sized buffers only when walking deep degenerate page trees.
struct CountChainIndex {
    /// Entry at index `c` is `(obj_num as u64) | ((kid1_num as u64) << 32)` for the unique
    /// simple 2-kid `/Pages` node with `/Count c` and no inheritable attribute overrides.
    by_count: Vec<u64>,
    /// Rare 2-kid `/Pages` nodes that override `/MediaBox`, `/CropBox`, `/Rotate`, or `/Resources`:
    /// `count -> Some((obj_num, kid1_num, delta))` (or `None` if ambiguous).
    inh_by_count: HashMap<usize, Option<(u32, u32, Inherited)>>,
}

pub struct Document {
    src: Source,
    xref: Xref,
    version: String,
    cache: DenseOrSparse<Object>,
    objstms: Mutex<HashMap<u32, Arc<ObjStm>>>,
    count_chain: OnceLock<CountChainIndex>,
    /// Tabla reconstruida, solo si alguna entrada de la normal resulta ser incorrecta.
    recovered: OnceLock<Vec<Option<XrefEntry>>>,
    pages_root: ObjRef,
    page_count: usize,
    nodes: Mutex<HashMap<u32, Arc<Vec<Kid>>>>,
    /// Sparse checkpoints `(page_index, pages_node_ref, inherited)` recorded while
    /// walking deep right-leaning page trees so subsequent jumps resume in O(1).
    chain_jumps: Mutex<Vec<(usize, ObjRef, Inherited)>>,
    pages: DenseOrSparse<Page>,
    /// Lista completa de páginas, solo si el árbol tiene /Count incorrectos.
    flat_pages: OnceLock<Vec<(ObjRef, Inherited)>>,
    /// Lazily populated map from page object number to 0-based page index (for outlines & links).
    page_index_map: OnceLock<HashMap<u32, usize>>,
    /// Descifrado (si el PDF está cifrado).
    crypt: Option<Crypt>,
    /// Número del diccionario /Encrypt (nunca se descifra).
    encrypt_num: Option<u32>,
    /// Capas (contenido opcional), leídas la primera vez que se piden.
    layers: OnceLock<Vec<Layer>>,
    /// Visibilidad actual de cada capa (número de objeto → visible).
    layer_state: RwLock<HashMap<u32, bool>>,
    /// Cached parsed ICC profiles keyed by PDF stream object number.
    icc_profiles: Mutex<HashMap<u32, Option<Arc<crate::render::color::IccProfile>>>>,
    /// Document-level CMYK `/OutputIntents` ICC profile, lazily loaded once.
    output_intent_cmyk: OnceLock<Option<Arc<crate::render::color::IccProfile>>>,
}

/// Una capa del documento (grupo de contenido opcional, OCG).
#[derive(Debug, Clone)]
pub struct Layer {
    pub id: ObjRef,
    pub name: String,
    /// Visible por defecto según el propio PDF.
    pub default_visible: bool,
    /// Visible ahora (puede haberlo cambiado el usuario).
    pub visible: bool,
}

/// Convierte una cadena de texto PDF (UTF-16 con BOM, UTF-8 con BOM o
/// PDFDocEncoding) a texto.
pub fn text_string(b: &[u8]) -> String {
    if b.starts_with(&[0xFE, 0xFF]) {
        let u: Vec<u16> = b[2..]
            .chunks(2)
            .map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]))
            .collect();
        String::from_utf16_lossy(&u)
    } else if b.starts_with(&[0xFF, 0xFE]) {
        let u: Vec<u16> = b[2..]
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], *c.get(1).unwrap_or(&0)]))
            .collect();
        String::from_utf16_lossy(&u)
    } else if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(&b[3..]).into_owned()
    } else {
        // PDFDocEncoding coincide con Latin-1 en lo habitual.
        b.iter().map(|&c| c as char).collect()
    }
}

impl Document {
    /// Abre un PDF desde disco (mapeado en memoria, sin leerlo entero).
    pub fn open(path: impl AsRef<Path>) -> Result<Document> {
        Self::open_with_password(path, b"")
    }

    /// Opens a password-protected (or plain) PDF from disk.
    /// Files up to 32 MB are read into memory so external tools (such as LaTeX
    /// or Typst compilers) can overwrite the PDF on disk without Windows file
    /// locks or POSIX mmap SIGBUS, while very large PDFs remain memory-mapped.
    pub fn open_with_password(path: impl AsRef<Path>, password: &[u8]) -> Result<Document> {
        const IN_MEMORY_LIMIT: u64 = 32 * 1024 * 1024;
        let path = path.as_ref();
        let meta = std::fs::metadata(path)?;
        if meta.len() <= IN_MEMORY_LIMIT {
            let bytes = std::fs::read(path)?;
            return Self::from_source(Source::Bytes(bytes), password);
        }
        let file = File::open(path)?;
        // SAFETY: the file is treated as read-only for very large PDFs (> 32 MB).
        let map = unsafe { Mmap::map(&file)? };
        Self::from_source(Source::Mmap(map), password)
    }

    /// Abre un PDF que ya está en memoria.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Document> {
        Self::from_bytes_with_password(bytes, b"")
    }

    pub fn from_bytes_with_password(bytes: Vec<u8>, password: &[u8]) -> Result<Document> {
        Self::from_source(Source::Bytes(bytes), password)
    }

    fn from_source(src: Source, password: &[u8]) -> Result<Document> {
        let data = src.bytes();
        if data.is_empty() {
            return Err(Error::invalid("fichero vacío"));
        }
        let version = parse_version(data);
        let xref = xref::load(data)?;
        let cache = DenseOrSparse::new(xref.len());

        let mut doc = Document {
            src,
            xref,
            version,
            cache,
            objstms: Mutex::new(HashMap::new()),
            count_chain: OnceLock::new(),
            recovered: OnceLock::new(),
            pages_root: ObjRef::new(0, 0),
            page_count: 0,
            nodes: Mutex::new(HashMap::new()),
            chain_jumps: Mutex::new(Vec::new()),
            pages: DenseOrSparse::new(0),
            flat_pages: OnceLock::new(),
            page_index_map: OnceLock::new(),
            crypt: None,
            encrypt_num: None,
            layers: OnceLock::new(),
            layer_state: RwLock::new(HashMap::new()),
            icc_profiles: Mutex::new(HashMap::new()),
            output_intent_cmyk: OnceLock::new(),
        };

        // Cifrado: se prepara antes de leer nada más, para que todo lo que se
        // cargue después llegue ya descifrado.
        if let Some(e) = doc.xref.trailer.get(b"Encrypt").cloned() {
            doc.encrypt_num = e.as_objref().map(|r| r.num);
            let enc = match doc.resolve_deep(&e, 0) {
                Object::Dict(d) => d,
                _ => return Err(Error::invalid("/Encrypt no es un diccionario")),
            };
            let id0 = doc
                .xref
                .trailer
                .get(b"ID")
                .map(|o| doc.resolve_deep(o, 0))
                .and_then(|o| {
                    o.as_array()
                        .and_then(|a| a.first())
                        .and_then(|s| s.as_string())
                        .map(|s| s.to_vec())
                })
                .unwrap_or_default();
            doc.crypt = Some(Crypt::new(&enc, &id0, password)?);
        }

        let catalog = doc.catalog()?;
        let pages_root = catalog
            .as_dict()
            .and_then(|d| d.get(b"Pages"))
            .and_then(|o| o.as_objref())
            .ok_or_else(|| Error::invalid("el catálogo no tiene /Pages"))?;
        doc.pages_root = pages_root;

        let declared = {
            let root = doc.get(pages_root)?;
            match root.as_dict().and_then(|d| d.get(b"Count")) {
                Some(c) => doc.resolve(c)?.as_int().unwrap_or(0),
                None => 0,
            }
        };
        // Un /Count absurdo no puede obligarnos a reservar memoria sin límite:
        // cada página necesita al menos un objeto.
        let max_plausible = doc.xref.len().max(1) as i64;
        let count = if declared <= 0 || declared > max_plausible {
            doc.flat_pages().len()
        } else {
            declared as usize
        };
        doc.page_count = count;
        doc.pages = DenseOrSparse::new(count);
        Ok(doc)
    }

    #[inline]
    pub fn data(&self) -> &[u8] {
        self.src.bytes()
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn page_count(&self) -> usize {
        self.page_count
    }

    pub fn object_count(&self) -> usize {
        self.xref.len()
    }

    pub fn trailer(&self) -> &Dict {
        &self.xref.trailer
    }

    pub fn is_encrypted(&self) -> bool {
        self.xref.trailer.get(b"Encrypt").is_some()
    }

    /// Información del cifrado, si lo hay.
    pub fn crypt(&self) -> Option<&Crypt> {
        self.crypt.as_ref()
    }

    /// true si la tabla xref estaba rota y se reconstruyó.
    /// Raíz del árbol de páginas.
    pub fn pages_root(&self) -> ObjRef {
        self.pages_root
    }

    /// Posición de la última tabla de referencias (para encadenar una
    /// actualización incremental con /Prev).
    pub fn startxref(&self) -> Option<usize> {
        self.xref.startxref
    }

    /// Entrada de la tabla xref para un objeto concreto, sin clonar la tabla entera.
    pub fn xref_entry(&self, num: u32) -> Option<XrefEntry> {
        let idx = num as usize;
        if let Some(e) = self.xref.get(idx) {
            return Some(e);
        }
        self.recovered
            .get()
            .and_then(|rec| rec.get(idx).copied().flatten())
    }

    /// Dónde está cada objeto (con lo reparado al abrir, si hizo falta).
    pub fn xref_entries(&self) -> Vec<Option<XrefEntry>> {
        let mut e = self.xref.to_vec();
        if let Some(rec) = self.recovered.get() {
            if e.len() < rec.len() {
                e.resize(rec.len(), None);
            }
            for (i, r) in rec.iter().enumerate() {
                if e[i].is_none() || matches!(e[i], Some(XrefEntry::Free)) {
                    if let Some(r) = r {
                        e[i] = Some(*r);
                    }
                }
            }
        }
        e
    }

    pub fn was_repaired(&self) -> bool {
        self.xref.reconstructed || self.recovered.get().is_some()
    }

    // ------------------------------------------------------------------
    // Capas (contenido opcional)
    // ------------------------------------------------------------------

    /// Capas del documento, en el orden del PDF, con su visibilidad actual.
    pub fn layers(&self) -> Vec<Layer> {
        let base = self.layers.get_or_init(|| self.read_layers());
        let state = self.layer_state.read().unwrap();
        base.iter()
            .map(|l| Layer {
                visible: *state.get(&l.id.num).unwrap_or(&l.default_visible),
                ..l.clone()
            })
            .collect()
    }

    /// ¿Usa la página `index` alguna capa? (contenido marcado con /Properties
    /// o XObjects con /OC, buscando dentro de los formularios). Solo mira
    /// diccionarios, no el contenido: es instantáneo aunque la página pese MB.
    pub fn page_uses_layers(&self, index: usize) -> bool {
        let Ok(page) = self.page(index) else {
            return false;
        };
        let Some(res) = &page.resources else {
            return false;
        };
        let mut seen = std::collections::HashSet::new();
        self.resources_use_layers(res, 0, &mut seen)
    }

    fn resources_use_layers(
        &self,
        res: &Object,
        depth: u32,
        seen: &mut std::collections::HashSet<u32>,
    ) -> bool {
        if depth > 6 {
            return false;
        }
        let Ok(res) = self.resolve(res) else {
            return false;
        };
        let Some(d) = res.as_dict() else { return false };
        if let Some(p) = d.get(b"Properties").and_then(|p| self.resolve(p).ok()) {
            if p.as_dict().is_some_and(|p| !p.is_empty()) {
                return true;
            }
        }
        let Some(xo) = d.get(b"XObject").and_then(|x| self.resolve(x).ok()) else {
            return false;
        };
        let Some(xo) = xo.as_dict() else { return false };
        for (_, v) in xo.iter() {
            if let Object::Ref(r) = v {
                if !seen.insert(r.num) {
                    continue;
                }
            }
            let Ok(x) = self.resolve(v) else { continue };
            let Some(s) = x.as_stream() else { continue };
            if s.dict.get(b"OC").is_some() {
                return true;
            }
            if let Some(r) = s.dict.get(b"Resources") {
                if self.resources_use_layers(r, depth + 1, seen) {
                    return true;
                }
            }
        }
        false
    }

    /// Enciende o apaga una capa. Las páginas ya interpretadas hay que volver a
    /// interpretarlas para que el cambio se vea.
    pub fn set_layer_visible(&self, id: ObjRef, visible: bool) {
        self.layer_state.write().unwrap().insert(id.num, visible);
    }

    /// ¿Es visible el grupo de contenido opcional con este número de objeto?
    pub fn ocg_visible(&self, num: u32) -> bool {
        if let Some(v) = self.layer_state.read().unwrap().get(&num) {
            return *v;
        }
        let base = self.layers.get_or_init(|| self.read_layers());
        base.iter()
            .find(|l| l.id.num == num)
            .map(|l| l.default_visible)
            .unwrap_or(true)
    }

    /// Visibilidad de un objeto /OC (un OCG o un OCMD con su política).
    pub fn oc_visible(&self, o: &Object) -> bool {
        let id = o.as_objref();
        let Ok(r) = self.resolve(o) else { return true };
        let Some(d) = r.as_dict() else { return true };
        match d.get_name(b"Type") {
            Some(b"OCMD") => {
                // ISO 32000-1 §8.11.2.2.2: /VE (visibility expression) overrides /OCGs and /P.
                if let Some(ve) = d.get(b"VE") {
                    return self.eval_ve(ve, 0);
                }
                let groups: Vec<u32> = match d.get(b"OCGs") {
                    Some(Object::Ref(g)) => vec![g.num],
                    Some(Object::Array(a)) => a
                        .iter()
                        .filter_map(|g| g.as_objref())
                        .map(|g| g.num)
                        .collect(),
                    Some(other) => match self.resolve(other).ok().as_deref() {
                        Some(Object::Array(a)) => a
                            .iter()
                            .filter_map(|g| g.as_objref())
                            .map(|g| g.num)
                            .collect(),
                        _ => Vec::new(),
                    },
                    None => Vec::new(),
                };
                if groups.is_empty() {
                    return true;
                }
                let vis = groups.iter().map(|&g| self.ocg_visible(g));
                match d.get_name(b"P").unwrap_or(b"AnyOn") {
                    b"AllOn" => vis.clone().all(|v| v),
                    b"AnyOff" => vis.clone().any(|v| !v),
                    b"AllOff" => vis.clone().all(|v| !v),
                    _ => vis.clone().any(|v| v),
                }
            }
            _ => id.map(|r| self.ocg_visible(r.num)).unwrap_or(true),
        }
    }

    fn eval_ve(&self, expr: &Object, depth: u32) -> bool {
        if depth > 32 {
            return true;
        }
        let Ok(r) = self.resolve(expr) else { return true };
        let Some(arr) = r.as_array() else { return true };
        let Some(op) = arr.first().and_then(|o| o.as_name()) else {
            return true;
        };
        let eval_arg = |arg: &Object| -> bool {
            match arg {
                Object::Ref(id) => {
                    if let Ok(resolved) = self.get(*id) {
                        if resolved.as_array().is_some() {
                            return self.eval_ve(&resolved, depth + 1);
                        }
                    }
                    self.ocg_visible(id.num)
                }
                Object::Array(_) => self.eval_ve(arg, depth + 1),
                _ => true,
            }
        };
        match op {
            b"Not" => arr.get(1).map(|a| !eval_arg(a)).unwrap_or(true),
            b"And" => arr[1..].iter().all(eval_arg),
            b"Or" => arr[1..].iter().any(eval_arg),
            _ => true,
        }
    }

    fn read_layers(&self) -> Vec<Layer> {
        let Ok(cat) = self.catalog() else {
            return Vec::new();
        };
        let Some(ocp) = cat.as_dict().and_then(|c| c.get(b"OCProperties")).cloned() else {
            return Vec::new();
        };
        let raw = self.resolve(&ocp).ok().map(|r| (*r).clone());
        let raw = raw.as_ref().and_then(|o| o.as_dict());
        let refs = |d: Option<&Dict>, key: &[u8]| -> Vec<ObjRef> {
            let Some(v) = d.and_then(|d| d.get(key)) else {
                return Vec::new();
            };
            match self.resolve(v).ok().as_deref() {
                Some(Object::Array(a)) => a.iter().filter_map(|x| x.as_objref()).collect(),
                _ => Vec::new(),
            }
        };
        let all = refs(raw, b"OCGs");
        let d_raw = raw
            .and_then(|r| r.get(b"D"))
            .and_then(|d| self.resolve(d).ok().map(|x| (*x).clone()));
        let d_raw = d_raw.as_ref().and_then(|d| d.as_dict());
        let off: HashSet<u32> = refs(d_raw, b"OFF").into_iter().map(|r| r.num).collect();
        let on: HashSet<u32> = refs(d_raw, b"ON").into_iter().map(|r| r.num).collect();
        let base_off = d_raw.and_then(|d| d.get_name(b"BaseState")) == Some(b"OFF");
        all.into_iter()
            .map(|id| {
                let name = self
                    .get(id)
                    .ok()
                    .and_then(|o| {
                        o.as_dict()
                            .and_then(|d| d.get(b"Name"))
                            .and_then(|n| n.as_string())
                            .map(text_string)
                    })
                    .unwrap_or_else(|| format!("Capa {}", id.num));
                let visible = if off.contains(&id.num) {
                    false
                } else if on.contains(&id.num) {
                    true
                } else {
                    !base_off
                };
                Layer {
                    id,
                    name,
                    default_visible: visible,
                    visible,
                }
            })
            .collect()
    }

    pub fn catalog(&self) -> Result<Arc<Object>> {
        let r = self
            .xref
            .trailer
            .get(b"Root")
            .and_then(|o| o.as_objref())
            .ok_or_else(|| Error::invalid("el trailer no tiene /Root"))?;
        self.get(r)
    }

    /// Loads and caches an ICC profile stream object (from `/ICCBased`), attaching the
    /// document's CMYK `/OutputIntents` profile for PDF/X soft-proofing when present.
    pub fn icc_profile(&self, obj: &Object) -> Option<Arc<crate::render::color::IccProfile>> {
        let oi = self.output_intent_cmyk();
        self.load_icc_inner(obj, oi, false)
    }

    fn load_icc_inner(
        &self,
        obj: &Object,
        output_intent: Option<Arc<crate::render::color::IccProfile>>,
        is_output_intent: bool,
    ) -> Option<Arc<crate::render::color::IccProfile>> {
        let key = obj.as_objref().map(|r| r.num);
        if let Some(k) = key {
            if let Some(cached) = self.icc_profiles.lk().get(&k) {
                return cached.clone();
            }
        }
        let parsed = self.resolve(obj).ok().and_then(|o| {
            let s = o.as_stream()?;
            let expected_n = s.dict.get_int(b"N").map(|n| n as usize);
            let bytes = self.decode_stream(s).ok()?;
            crate::render::color::IccProfile::from_bytes(
                &bytes,
                expected_n,
                output_intent,
                is_output_intent,
            )
        });
        if let Some(k) = key {
            self.icc_profiles.lk().insert(k, parsed.clone());
        }
        parsed
    }

    /// Returns the document's 4-channel CMYK `/OutputIntents` `/DestOutputProfile` ICC profile,
    /// if present (used by PDF/X-3 and PDF/X-4 files to interpret `DeviceCMYK`).
    pub fn output_intent_cmyk(&self) -> Option<Arc<crate::render::color::IccProfile>> {
        self.output_intent_cmyk
            .get_or_init(|| {
                let cat = self.catalog().ok()?;
                let oi = cat.as_dict()?.get(b"OutputIntents")?;
                let oi_resolved = self.resolve(oi).ok()?;
                let arr = oi_resolved.as_array()?;
                for item in arr {
                    let Ok(entry) = self.resolve(item) else {
                        continue;
                    };
                    let Some(d) = entry.as_dict() else { continue };
                    let Some(dest) = d.get(b"DestOutputProfile") else {
                        continue;
                    };
                    // OutputIntent itself converts directly to sRGB (no recursive soft-proofing).
                    if let Some(prof) = self.load_icc_inner(dest, None, true) {
                        if prof.n == 4 {
                            return Some(prof);
                        }
                    }
                }
                None
            })
            .clone()
    }

    // ------------------------------------------------------------------
    // Objetos
    // ------------------------------------------------------------------

    /// Obtiene un objeto indirecto (cargándolo la primera vez).
    pub fn get(&self, r: ObjRef) -> Result<Arc<Object>> {
        self.get_depth(r, 0)
    }

    fn get_depth(&self, r: ObjRef, depth: u32) -> Result<Arc<Object>> {
        let n = r.num as usize;
        if let Some(o) = self.cache.get(n) {
            return Ok(o);
        }
        if depth > MAX_RESOLVE_DEPTH {
            return Err(Error::invalid("referencias anidadas demasiado profundas"));
        }
        let obj = Arc::new(self.load_object(r, depth)?);
        Ok(self.cache.insert(n, obj))
    }

    fn load_object(&self, r: ObjRef, depth: u32) -> Result<Object> {
        let n = r.num as usize;
        let entry = self.xref.get(n);
        match self.load_entry(r, entry, depth) {
            Ok(o) => Ok(o),
            Err(e) => {
                // La tabla mentía: probamos con una reconstruida escaneando el fichero.
                let rec = self
                    .recovered
                    .get_or_init(|| xref::reconstruct_entries(self.data()));
                match rec.get(n).copied().flatten() {
                    Some(re) if Some(re) != entry => self.load_entry(r, Some(re), depth),
                    _ => Err(e),
                }
            }
        }
    }

    fn load_entry(&self, r: ObjRef, entry: Option<XrefEntry>, depth: u32) -> Result<Object> {
        match entry {
            // Según la especificación, una referencia a un objeto inexistente es null.
            None | Some(XrefEntry::Free) => Ok(Object::Null),
            Some(XrefEntry::Offset { offset, .. }) => {
                let data = self.data();
                let off = offset as usize;
                if off >= data.len() {
                    return Err(Error::MissingObject(r));
                }
                let mut p = Parser::new(data, off);
                let (id, mut obj) = p.parse_indirect(|lr| {
                    self.get_depth(lr, depth + 1).ok().and_then(|o| o.as_int())
                })?;
                if id.num != r.num {
                    return Err(Error::MissingObject(r));
                }
                if let Object::Stream(s) = &mut obj {
                    s.owner = Some(id);
                }
                if let Some(c) = &self.crypt {
                    if self.encrypt_num != Some(id.num) {
                        c.decrypt_strings(id, &mut obj);
                    }
                }
                Ok(obj)
            }
            Some(XrefEntry::Compressed { stream, index }) => {
                let os = self.objstm(stream, depth)?;
                let pos = os
                    .locate(r.num, index as usize)
                    .ok_or(Error::MissingObject(r))?;
                Parser::new(&os.data, pos).parse_object()
            }
        }
    }

    fn objstm(&self, num: u32, depth: u32) -> Result<Arc<ObjStm>> {
        if let Some(o) = self.objstms.lk().get(&num) {
            return Ok(o.clone());
        }
        let obj = self.get_depth(ObjRef::new(num, 0), depth + 1)?;
        let s = obj
            .as_stream()
            .ok_or_else(|| Error::invalid("object stream no es un stream"))?;
        let data = self.decode_stream(s)?;
        let os = Arc::new(ObjStm::parse(data, &s.dict)?);
        self.objstms.lk().insert(num, os.clone());
        Ok(os)
    }

    /// Scans all `ObjStm`s in parallel using reused scratch buffers (zero retained `ObjStm`
    /// memory!) to index simple 2-kid `/Pages` nodes by `/Count`. Subsequent page-tree jumps
    /// verify exact node-to-kid1 induction sequentially in L1/L2 cache with zero pointer chasing.
    fn build_count_chain(&self) -> &CountChainIndex {
        self.count_chain.get_or_init(|| {
            use std::sync::atomic::{AtomicU64, Ordering};
            let max_c = self.page_count.min(2_000_000);
            if max_c < 512 || self.crypt.is_some() {
                return CountChainIndex {
                    by_count: Vec::new(),
                    inh_by_count: HashMap::new(),
                };
            }
            let ids = self.xref.distinct_objstm_ids();
            if ids.is_empty() {
                return CountChainIndex {
                    by_count: Vec::new(),
                    inh_by_count: HashMap::new(),
                };
            }
            let table: Vec<AtomicU64> = (0..=max_c).map(|_| AtomicU64::new(0)).collect();
            let table_ref = &table;
            let inh_map: Mutex<HashMap<usize, Option<(u32, u32, Inherited)>>> =
                Mutex::new(HashMap::new());
            let inh_ref = &inh_map;
            let data = self.data();
            let n_threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .clamp(1, 16);
            let per = ids.len().div_ceil(n_threads).max(1);

            std::thread::scope(|sc| {
                for chunk in ids.chunks(per) {
                    sc.spawn(move || {
                        use flate2::{Decompress, FlushDecompress, Status};
                        let mut dec_buf: Vec<u8> = Vec::with_capacity(256 << 10);
                        let mut dec = Decompress::new(true);
                        let mut local_inh: Vec<(usize, u32, u32, Inherited)> = Vec::new();
                        let pages_finder = memmem::Finder::new(b"/Pages");
                        for &sid in chunk {
                            let Some(XrefEntry::Offset { offset, .. }) =
                                self.xref.get(sid as usize)
                            else {
                                continue;
                            };
                            let off = offset as usize;
                            if off >= data.len() {
                                continue;
                            }
                            let Ok((id, Object::Stream(s))) =
                                Parser::new(data, off).parse_indirect(|lr| {
                                    self.get_depth(lr, 1).ok().and_then(|o| o.as_int())
                                })
                            else {
                                continue;
                            };
                            if id.num != sid {
                                continue;
                            }
                            let n_objs = s.dict.get_int(b"N").unwrap_or(0).max(0) as usize;
                            let first = s.dict.get_int(b"First").unwrap_or(0).max(0) as usize;
                            if n_objs == 0 {
                                continue;
                            }
                            let Ok(raw) = s.raw(data) else { continue };
                            // Fast direct inflate into the thread-local reused buffer.
                            dec_buf.clear();
                            let ok = match s.dict.get(b"Filter").or_else(|| s.dict.get(b"F")) {
                                Some(Object::Name(nm))
                                    if (nm == b"FlateDecode" || nm == b"Fl")
                                        && s.dict.get(b"DecodeParms").is_none()
                                        && s.dict.get(b"DP").is_none() =>
                                {
                                    dec.reset(true);
                                    let mut inp = raw;
                                    let mut done = false;
                                    loop {
                                        if dec_buf.capacity() - dec_buf.len() < (32 << 10) {
                                            dec_buf.reserve(64 << 10);
                                        }
                                        let before_in = dec.total_in();
                                        let before_out = dec_buf.len();
                                        match dec.decompress_vec(
                                            inp,
                                            &mut dec_buf,
                                            FlushDecompress::None,
                                        ) {
                                            Ok(Status::StreamEnd) => {
                                                done = true;
                                                break;
                                            }
                                            Ok(Status::Ok) => {
                                                let ci = (dec.total_in() - before_in) as usize;
                                                inp = &inp[ci..];
                                                if ci == 0 && dec_buf.len() == before_out {
                                                    done = !dec_buf.is_empty();
                                                    break;
                                                }
                                            }
                                            _ => {
                                                done = !dec_buf.is_empty();
                                                break;
                                            }
                                        }
                                        if dec_buf.len() > (16 << 20) {
                                            break;
                                        }
                                    }
                                    done
                                }
                                None => {
                                    dec_buf.extend_from_slice(raw);
                                    true
                                }
                                _ => {
                                    if let Ok(v) = self.decode_stream(&s) {
                                        dec_buf = v;
                                        true
                                    } else {
                                        false
                                    }
                                }
                            };
                            if !ok || first > dec_buf.len() {
                                continue;
                            }
                            // Stream through the ObjStm header pairs in L1 cache without allocating `offsets`.
                            let hdr = &dec_buf[..first];
                            let mut p = 0usize;
                            let hlen = hdr.len();
                            let next_u64 = |p: &mut usize| -> Option<u64> {
                                while *p < hlen {
                                    let b = hdr[*p];
                                    if b == b'%' {
                                        while *p < hlen && hdr[*p] != b'\n' && hdr[*p] != b'\r' {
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
                                while *p < hlen && hdr[*p].is_ascii_digit() {
                                    v = v.checked_mul(10)?.checked_add((hdr[*p] - b'0') as u64)?;
                                    *p += 1;
                                }
                                (*p > start).then_some(v)
                            };
                            for _ in 0..n_objs {
                                let Some(obj_num) = next_u64(&mut p) else { break };
                                let Some(rel_off) = next_u64(&mut p) else { break };
                                let pos = first + rel_off as usize;
                                if pos >= dec_buf.len() {
                                    continue;
                                }
                                if let Some((_k0, k1, cnt)) =
                                    scan_simple_pages_2kid(&dec_buf[pos..])
                                {
                                    if cnt >= 2 && cnt <= max_c {
                                        let packed =
                                            (obj_num as u32 as u64) | ((k1.num as u64) << 32);
                                        if packed != 0 && packed != u64::MAX {
                                            let slot = &table_ref[cnt];
                                            if let Err(prev) = slot.compare_exchange(
                                                0,
                                                packed,
                                                Ordering::Relaxed,
                                                Ordering::Relaxed,
                                            ) {
                                                if prev != packed {
                                                    slot.store(u64::MAX, Ordering::Relaxed);
                                                }
                                            }
                                        }
                                    }
                                } else {
                                    // Rare `/Pages` node with inheritable attributes (`/MediaBox`, `/Rotate`, etc.):
                                    // parse and record its delta so induction jumps never stall on attribute changes.
                                    let peek = &dec_buf[pos..(pos + 256).min(dec_buf.len())];
                                    if pages_finder.find(peek).is_some() {
                                        if let Ok(Object::Dict(d)) =
                                            Parser::new(&dec_buf, pos).parse_object()
                                        {
                                            if d.get_name(b"Type") == Some(b"Pages") {
                                                if let (Some(cnt), Some(Object::Array(arr))) = (
                                                    d.get_int(b"Count")
                                                        .filter(|&c| c >= 2)
                                                        .map(|c| c as usize),
                                                    d.get(b"Kids"),
                                                ) {
                                                    if cnt <= max_c && arr.len() == 2 {
                                                        if let Some(k1) = arr[1].as_objref() {
                                                            let mut delta = Inherited::default();
                                                            delta.absorb(&d);
                                                            table_ref[cnt]
                                                                .store(u64::MAX, Ordering::Relaxed);
                                                            local_inh.push((
                                                                cnt,
                                                                obj_num as u32,
                                                                k1.num,
                                                                delta,
                                                            ));
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        if !local_inh.is_empty() {
                            let mut g = inh_ref.lk();
                            for (cnt, obj_num, k1_num, delta) in local_inh {
                                g.entry(cnt)
                                    .and_modify(|e| *e = None)
                                    .or_insert(Some((obj_num, k1_num, delta)));
                            }
                        }
                    });
                }
            });

            let by_count: Vec<u64> = table.into_iter().map(|a| a.into_inner()).collect();
            let inh_by_count = inh_map.into_inner().unwrap_or_default();
            CountChainIndex {
                by_count,
                inh_by_count,
            }
        })
    }

    /// Si `o` es una referencia, la resuelve; si no, lo devuelve tal cual.
    pub fn resolve<'a>(&self, o: &'a Object) -> Result<Resolved<'a>> {
        match o {
            Object::Ref(r) => {
                let mut cur = self.get(*r)?;
                // Cadenas de referencias (raras pero válidas).
                for _ in 0..8 {
                    let Object::Ref(next) = &*cur else { break };
                    let next = *next;
                    cur = self.get(next)?;
                }
                Ok(Resolved::Shared(cur))
            }
            _ => Ok(Resolved::Borrowed(o)),
        }
    }

    /// Copia de `o` con todas las referencias internas resueltas (hasta cierta profundidad).
    pub fn resolve_deep(&self, o: &Object, depth: u32) -> Object {
        if depth > 6 {
            return o.clone();
        }
        let r = match self.resolve(o) {
            Ok(r) => r,
            Err(_) => return Object::Null,
        };
        match &*r {
            Object::Array(a) => {
                Object::Array(a.iter().map(|x| self.resolve_deep(x, depth + 1)).collect())
            }
            Object::Dict(d) => {
                let mut out = Dict::new();
                for (k, v) in d.iter() {
                    out.insert(k.to_vec(), self.resolve_deep(v, depth + 1));
                }
                Object::Dict(out)
            }
            other => other.clone(),
        }
    }

    /// Returns raw (decrypted if needed) stream bytes along with resolved filter metadata
    /// so streaming decoders (e.g. huge images) can decompress row-by-row without buffering
    /// the entire uncompressed stream in memory.
    pub(crate) fn stream_raw<'a>(&'a self, s: &'a Stream) -> Result<(std::borrow::Cow<'a, [u8]>, Dict)> {
        let raw = s.raw(self.data())?;
        let raw = match (&self.crypt, s.owner) {
            (Some(c), Some(id)) if self.stream_is_encrypted(c, s) => {
                std::borrow::Cow::Owned(c.decrypt_stream(id, raw))
            }
            _ => std::borrow::Cow::Borrowed(raw),
        };
        let mut params = Dict::new();
        for key in [&b"Filter"[..], b"DecodeParms", b"DP"] {
            if let Some(v) = s.dict.get(key) {
                params.insert(key.to_vec(), self.resolve_deep(v, 0));
            }
        }
        Ok((raw, params))
    }

    /// Bytes decodificados de un stream (se detiene antes de filtros de imagen).
    pub fn decode_stream(&self, s: &Stream) -> Result<Vec<u8>> {
        let raw = s.raw(self.data())?;
        let decrypted;
        let raw = match (&self.crypt, s.owner) {
            (Some(c), Some(id)) if self.stream_is_encrypted(c, s) => {
                decrypted = c.decrypt_stream(id, raw);
                &decrypted[..]
            }
            _ => raw,
        };
        let mut params = Dict::new();
        for key in [&b"Filter"[..], b"DecodeParms", b"DP"] {
            if let Some(v) = s.dict.get(key) {
                params.insert(key.to_vec(), self.resolve_deep(v, 0));
            }
        }
        filter::decode(raw, &params)
    }

    /// ¿Hay que descifrar este stream? (los xref streams, los metadatos con
    /// /EncryptMetadata false y el filtro /Crypt /Identity van en claro).
    fn stream_is_encrypted(&self, c: &Crypt, s: &Stream) -> bool {
        match s.dict.get_name(b"Type") {
            Some(b"XRef") => return false,
            Some(b"Metadata") if !c.encrypt_metadata => return false,
            _ => {}
        }
        // Filtro /Crypt explícito: manda su /Name (por defecto Identity = en claro).
        let named = |p: Option<&Object>| {
            p.and_then(|p| p.as_dict())
                .and_then(|d| d.get_name(b"Name"))
                .is_some_and(|n| n != b"Identity")
        };
        match s.dict.get(b"Filter") {
            Some(Object::Name(n)) if n == b"Crypt" => named(s.dict.get(b"DecodeParms")),
            Some(Object::Array(fs)) => {
                match fs.iter().position(|f| f.as_name() == Some(b"Crypt")) {
                    Some(i) => named(
                        s.dict
                            .get(b"DecodeParms")
                            .and_then(|p| p.as_array())
                            .and_then(|a| a.get(i)),
                    ),
                    None => true,
                }
            }
            _ => true,
        }
    }

    // ------------------------------------------------------------------
    // Páginas
    // ------------------------------------------------------------------

    /// Resolves a page object reference to its 0-based page index (lazily cached).
    pub fn page_index_of(&self, id: ObjRef) -> Option<usize> {
        let map = self.page_index_map.get_or_init(|| {
            self.flat_pages()
                .iter()
                .enumerate()
                .map(|(idx, (r, _))| (r.num, idx))
                .collect()
        });
        map.get(&id.num).copied()
    }

    /// Página `index` (empezando en 0). Coste ~O(profundidad del árbol) la
    /// primera vez y O(1) después.
    pub fn page(&self, index: usize) -> Result<Arc<Page>> {
        if index >= self.page_count {
            return Err(Error::PageOutOfRange {
                index,
                count: self.page_count,
            });
        }
        if let Some(p) = self.pages.get(index) {
            return Ok(p);
        }
        let page = match self.locate_page(index) {
            Ok(p) => p,
            // Árbol con /Count incorrectos: recorrido completo como respaldo.
            Err(_) => {
                let flat = self.flat_pages();
                let (id, inh) = flat.get(index).ok_or(Error::PageOutOfRange {
                    index,
                    count: flat.len(),
                })?;
                let obj = self.get(*id)?;
                let d = obj
                    .as_dict()
                    .ok_or_else(|| Error::invalid("la página no es un diccionario"))?;
                let mut inh = inh.clone();
                inh.absorb(d);
                self.build_page(index, *id, d.clone(), &inh)
            }
        };
        let page = Arc::new(page);
        Ok(self.pages.insert(index, page))
    }

    /// Fast zero-allocation scanner for a plain compressed `/Pages` node dictionary
    /// inside an ObjStm (`<< ... /Kids [k0 0 R k1 0 R] /Count C ... >>`) that carries
    /// no inheritable attributes (`/Resources`, `/MediaBox`, `/CropBox`, `/Rotate`).
    /// Returns `(kid0, kid1, count)` if it matches, else `None` (caller falls back to full `get`).
    fn fast_pages_2kid(
        &self,
        r: ObjRef,
        cur_stm_id: &mut u32,
        cur_stm: &mut Option<Arc<ObjStm>>,
    ) -> Option<(ObjRef, ObjRef, usize)> {
        if self.crypt.is_some() {
            return None;
        }
        let XrefEntry::Compressed { stream, index } = self.xref.get(r.num as usize)? else {
            return None;
        };
        if *cur_stm_id != stream || cur_stm.is_none() {
            *cur_stm = self.objstm(stream, 0).ok();
            *cur_stm_id = stream;
        }
        let os = cur_stm.as_ref()?;
        let pos = os.locate(r.num, index as usize)?;
        scan_simple_pages_2kid(&os.data[pos..])
    }

    fn locate_page(&self, index: usize) -> Result<Page> {
        let mut node = self.pages_root;
        let mut cur_idx = 0usize;
        let mut inh = Inherited::default();
        // Resume from the nearest recorded checkpoint <= `index` (dramatically accelerates
        // random/sequential jumps across deep degenerate page trees).
        {
            let cps = self.chain_jumps.lk();
            if !cps.is_empty() {
                let p = cps.partition_point(|c| c.0 <= index);
                if p > 0 {
                    let (ci, cn, ref c_inh) = cps[p - 1];
                    cur_idx = ci;
                    node = cn;
                    inh = c_inh.clone();
                }
            }
        }
        let mut rel = index - cur_idx;
        let mut visited: HashSet<u32> = HashSet::new();
        let mut cur_stm_id = u32::MAX;
        let mut cur_stm: Option<Arc<ObjStm>> = None;
        let mut cached_cur: Option<(ObjRef, ObjRef, usize)> = None;
        let mut new_cps: Vec<(usize, ObjRef, Inherited)> = Vec::new();
        let mut next_cp = (cur_idx / 512 + 1) * 512;
        let max_steps = self.page_count.saturating_add(1024).min(2_000_000);
        let mut steps = 0usize;

        let commit_cps = |new_cps: Vec<(usize, ObjRef, Inherited)>| {
            if !new_cps.is_empty() {
                let mut cps = self.chain_jumps.lk();
                cps.extend(new_cps);
                cps.sort_unstable_by_key(|c| c.0);
                cps.dedup_by_key(|c| c.0);
            }
        };

        loop {
            steps += 1;
            if steps > max_steps {
                commit_cps(new_cps);
                return Err(Error::invalid("ciclo en el árbol de páginas"));
            }
            // Fast path for deep 2-kid chains without inheritable overrides.
            if rel > 0 {
                let cur_info = cached_cur
                    .take()
                    .or_else(|| self.fast_pages_2kid(node, &mut cur_stm_id, &mut cur_stm));
                if let Some((_k0, k1, c_parent)) = cur_info {
                    // If walking a deep degenerate page chain (depth >= 8, >= 64 pages remaining),
                    // build/reuse the compact count-indexed chain table and verify exact step-by-step
                    // induction sequentially in cache (handling inheritable overrides too!).
                    if steps >= 8 && rel >= 64 && c_parent > rel && self.crypt.is_none() {
                        let chain = self.build_count_chain();
                        if c_parent < chain.by_count.len() {
                            let lookup = |c: usize| -> Option<(u32, u32, Option<&Inherited>)> {
                                let v = chain.by_count[c];
                                if v != 0 && v != u64::MAX {
                                    Some((v as u32, (v >> 32) as u32, None))
                                } else if v == u64::MAX {
                                    chain
                                        .inh_by_count
                                        .get(&c)
                                        .and_then(|o| o.as_ref())
                                        .map(|(o, k1, d)| (*o, *k1, Some(d)))
                                } else {
                                    None
                                }
                            };
                            let target_c = c_parent - rel;
                            let mut cur_c = c_parent;
                            let mut cur_obj = node.num;
                            let mut jumped = 0usize;
                            while cur_c > target_c {
                                let Some((o, next_obj, delta)) = lookup(cur_c) else {
                                    break;
                                };
                                if o != cur_obj {
                                    break;
                                }
                                // Verify that `next_obj` is indeed a `/Pages` node of count `cur_c - 1`,
                                // proving `kid0` has count `cur_c - (cur_c - 1) == 1`.
                                let Some((no, _, _)) = lookup(cur_c - 1) else {
                                    break;
                                };
                                if no != next_obj {
                                    break;
                                }
                                if let Some(d) = delta {
                                    inh.merge(d);
                                }
                                cur_obj = next_obj;
                                cur_c -= 1;
                                jumped += 1;
                                if cur_idx + jumped >= next_cp {
                                    new_cps.push((
                                        cur_idx + jumped,
                                        ObjRef::new(cur_obj, 0),
                                        inh.clone(),
                                    ));
                                    next_cp = ((cur_idx + jumped) / 512 + 1) * 512;
                                }
                            }
                            if jumped > 0 {
                                rel -= jumped;
                                cur_idx += jumped;
                                node = ObjRef::new(cur_obj, 0);
                                continue;
                            }
                        }
                    }

                    let k1_fast = self.fast_pages_2kid(k1, &mut cur_stm_id, &mut cur_stm);
                    let c1_opt = k1_fast.map(|(_, _, c)| c).or_else(|| {
                        self.get(k1).ok().and_then(|o| {
                            let d = o.as_dict()?;
                            if d.get(b"Kids").is_some() || d.get_name(b"Type") == Some(b"Pages") {
                                d.get(b"Count")
                                    .and_then(|c| self.resolve(c).ok())
                                    .and_then(|c| c.as_int())
                                    .map(|v| v.max(0) as usize)
                            } else {
                                None
                            }
                        })
                    });
                    if let Some(c1) = c1_opt {
                        let c0 = c_parent.saturating_sub(c1);
                        if c0 > 0 && c1 > 0 && rel >= c0 && k1 != node {
                            rel -= c0;
                            cur_idx += c0;
                            node = k1;
                            cached_cur = k1_fast;
                            if cur_idx >= next_cp {
                                new_cps.push((cur_idx, node, inh.clone()));
                                next_cp = (cur_idx / 512 + 1) * 512;
                            }
                            continue;
                        }
                    }
                }
            }
            cached_cur = None;
            if !visited.insert(node.num) {
                commit_cps(new_cps);
                return Err(Error::invalid("ciclo en el árbol de páginas"));
            }
            let obj = self.get(node)?;
            let dict = obj
                .as_dict()
                .ok_or_else(|| Error::invalid("nodo de páginas inválido"))?;
            inh.absorb(dict);
            // Fast 2-kid bypass even when this node itself defines /MediaBox or /Rotate:
            // check kid1's /Count directly without loading skipped kid0.
            if rel > 0 {
                if let (Some(c_parent), Some(kids_obj)) = (
                    dict.get(b"Count")
                        .and_then(|c| self.resolve(c).ok())
                        .and_then(|c| c.as_int())
                        .filter(|&v| v > 1)
                        .map(|v| v as usize),
                    dict.get(b"Kids"),
                ) {
                    if let Ok(kids_arr) = self.resolve(kids_obj) {
                        if let Some(arr) = kids_arr.as_array() {
                            if arr.len() == 2 {
                                if let Some(k1) = arr[1].as_objref() {
                                    let k1_fast =
                                        self.fast_pages_2kid(k1, &mut cur_stm_id, &mut cur_stm);
                                    let c1_opt = k1_fast.map(|(_, _, c)| c).or_else(|| {
                                        self.get(k1).ok().and_then(|o| {
                                            let d = o.as_dict()?;
                                            if d.get(b"Kids").is_some()
                                                || d.get_name(b"Type") == Some(b"Pages")
                                            {
                                                d.get(b"Count")
                                                    .and_then(|c| self.resolve(c).ok())
                                                    .and_then(|c| c.as_int())
                                                    .map(|v| v.max(0) as usize)
                                            } else {
                                                None
                                            }
                                        })
                                    });
                                    if let Some(c1) = c1_opt {
                                        let c0 = c_parent.saturating_sub(c1);
                                        if c0 > 0 && c1 > 0 && rel >= c0 && k1 != node {
                                            rel -= c0;
                                            cur_idx += c0;
                                            node = k1;
                                            cached_cur = k1_fast;
                                            if cur_idx >= next_cp {
                                                new_cps.push((cur_idx, node, inh.clone()));
                                                next_cp = (cur_idx / 512 + 1) * 512;
                                            }
                                            continue;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let kids = self.node_kids(node, dict)?;
            let i = kids.partition_point(|k| k.start + k.count <= rel);
            let kid = kids
                .get(i)
                .filter(|k| k.start <= rel)
                .ok_or_else(|| Error::invalid("/Count incoherente"))?;
            if kid.is_node {
                rel -= kid.start;
                cur_idx += kid.start;
                node = kid.id;
                if cur_idx >= next_cp {
                    new_cps.push((cur_idx, node, inh.clone()));
                    next_cp = (cur_idx / 512 + 1) * 512;
                }
                continue;
            }
            commit_cps(new_cps);
            let pobj = self.get(kid.id)?;
            let pd = pobj
                .as_dict()
                .ok_or_else(|| Error::invalid("la página no es un diccionario"))?;
            inh.absorb(pd);
            return Ok(self.build_page(index, kid.id, pd.clone(), &inh));
        }
    }

    /// Hijos de un nodo con sus rangos de páginas acumulados (cacheado por nodo).
    fn node_kids(&self, node: ObjRef, dict: &Dict) -> Result<Arc<Vec<Kid>>> {
        if let Some(k) = self.nodes.lk().get(&node.num) {
            return Ok(k.clone());
        }
        let kids_obj = dict
            .get(b"Kids")
            .ok_or_else(|| Error::invalid("nodo de páginas sin /Kids"))?;
        let kids_arr = self.resolve(kids_obj)?;
        let arr = kids_arr
            .as_array()
            .ok_or_else(|| Error::invalid("/Kids no es un array"))?;
        let mut out = Vec::with_capacity(arr.len());
        let mut start = 0usize;
        for k in arr {
            let Some(id) = k.as_objref() else { continue };
            let Ok(kobj) = self.get(id) else { continue };
            let Some(kd) = kobj.as_dict() else { continue };
            let is_node = kd.get(b"Kids").is_some() || kd.get_name(b"Type") == Some(b"Pages");
            let count = if is_node {
                match kd.get(b"Count") {
                    Some(c) => self.resolve(c)?.as_int().unwrap_or(0).max(0) as usize,
                    None => 0,
                }
            } else {
                1
            };
            out.push(Kid {
                id,
                start,
                count,
                is_node,
            });
            start += count;
        }
        let out = Arc::new(out);
        self.nodes.lk().insert(node.num, out.clone());
        Ok(out)
    }

    /// Recorrido completo del árbol (solo como respaldo para árboles rotos).
    fn flat_pages(&self) -> &Vec<(ObjRef, Inherited)> {
        self.flat_pages.get_or_init(|| {
            let mut out = Vec::new();
            let mut visited = HashSet::new();
            let mut stack = vec![(self.pages_root, Inherited::default())];
            while let Some((id, mut inh)) = stack.pop() {
                if !visited.insert(id.num) {
                    continue;
                }
                let Ok(obj) = self.get(id) else { continue };
                let Some(d) = obj.as_dict() else { continue };
                let kids = match d.get(b"Kids") {
                    Some(k) => self.resolve(k).ok(),
                    None => None,
                };
                match kids.as_ref().and_then(|k| k.as_array()) {
                    Some(arr) => {
                        inh.absorb(d);
                        for k in arr.iter().rev() {
                            if let Some(r) = k.as_objref() {
                                stack.push((r, inh.clone()));
                            }
                        }
                    }
                    None => {
                        if d.get_name(b"Type") != Some(b"Pages") {
                            out.push((id, inh));
                        }
                    }
                }
            }
            // Fallback for malformed PDFs whose /Pages root has no /Kids: scan xref objects for /Type /Page.
            if out.is_empty() {
                let mut root_inh = Inherited::default();
                if let Ok(root_obj) = self.get(self.pages_root) {
                    if let Some(rd) = root_obj.as_dict() {
                        root_inh.absorb(rd);
                    }
                }
                for (num, entry) in self.xref_entries().iter().enumerate() {
                    if num == 0 {
                        continue;
                    }
                    let generation = match entry {
                        Some(XrefEntry::Offset { generation, .. }) => *generation,
                        Some(XrefEntry::Compressed { .. }) => 0,
                        _ => continue,
                    };
                    let id = ObjRef::new(num as u32, generation);
                    let Ok(obj) = self.get(id) else { continue };
                    let Some(d) = obj.as_dict() else { continue };
                    if d.get_name(b"Type") == Some(b"Page") {
                        out.push((id, root_inh.clone()));
                    }
                }
            }
            out
        })
    }

    fn rect_of(&self, o: Option<&Object>) -> Option<Rect> {
        let o = self.resolve(o?).ok()?;
        let a = o.as_array()?;
        if a.len() < 4 {
            return None;
        }
        let mut v = [0.0f64; 4];
        for (i, x) in a.iter().take(4).enumerate() {
            v[i] = self.resolve(x).ok()?.as_f64()?;
        }
        // Tamaños absurdos (de un fichero dañado) no valen: como hacen los
        // demás visores, se usa el tamaño por defecto. El máximo deja margen
        // de sobra sobre el de la especificación (14.400 pt, unos 5 m).
        if v.iter().any(|x| !x.is_finite() || x.abs() > MAX_PAGE_COORD) {
            return None;
        }
        let r = Rect::new(v[0], v[1], v[2], v[3]);
        (r.width() > 0.0 && r.height() > 0.0).then_some(r)
    }

    fn build_page(&self, index: usize, id: ObjRef, dict: Dict, inh: &Inherited) -> Page {
        // Por defecto, tamaño carta (lo que hacen Acrobat y el resto).
        let media_box = self
            .rect_of(inh.media_box.as_ref())
            .unwrap_or(Rect::new(0.0, 0.0, 612.0, 792.0));
        let crop_box = self
            .rect_of(inh.crop_box.as_ref())
            .map(|c| c.intersect(&media_box))
            .filter(|c| c.width() > 0.0 && c.height() > 0.0)
            .unwrap_or(media_box);
        let rotate = inh
            .rotate
            .as_ref()
            .and_then(|o| self.resolve(o).ok().and_then(|r| r.as_int()))
            .unwrap_or(0);
        let rotate = (((rotate / 90) % 4 + 4) % 4 * 90) as i32;
        Page {
            index,
            id,
            dict,
            media_box,
            crop_box,
            rotate,
            resources: inh.resources.clone(),
        }
    }
}

fn parse_version(data: &[u8]) -> String {
    let head = &data[..data.len().min(1024)];
    match memmem::find(head, b"%PDF-") {
        Some(p) => {
            let v: Vec<u8> = head[p + 5..]
                .iter()
                .take_while(|c| c.is_ascii_digit() || **c == b'.')
                .copied()
                .collect();
            String::from_utf8_lossy(&v).into_owned()
        }
        None => "?".into(),
    }
}

/// Scans a plain flat PDF `/Pages` dictionary starting at `s` (`<< ... >>`) for
/// `/Kids [k0 g0 R k1 g1 R]` and `/Count C`, returning `None` if any inheritable
/// attribute (`/Resources`, `/MediaBox`, `/CropBox`, `/Rotate`) or nested dict appears.
fn scan_simple_pages_2kid(s: &[u8]) -> Option<(ObjRef, ObjRef, usize)> {
    let mut i = 0usize;
    let n = s.len().min(512);
    while i < n && s[i].is_ascii_whitespace() {
        i += 1;
    }
    if i + 2 > n || s[i] != b'<' || s[i + 1] != b'<' {
        return None;
    }
    i += 2;
    let mut k0 = None;
    let mut k1 = None;
    let mut count = None;

    let parse_u64 = |b: &[u8], p: &mut usize| -> Option<u64> {
        while *p < n && b[*p].is_ascii_whitespace() {
            *p += 1;
        }
        let start = *p;
        let mut v = 0u64;
        while *p < n && b[*p].is_ascii_digit() {
            v = v.checked_mul(10)?.checked_add((b[*p] - b'0') as u64)?;
            *p += 1;
        }
        (*p > start).then_some(v)
    };

    while i < n {
        while i < n && s[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 1 < n && s[i] == b'>' && s[i + 1] == b'>' {
            break;
        }
        if i >= n || s[i] != b'/' {
            return None;
        }
        i += 1;
        let ks = i;
        while i < n
            && !s[i].is_ascii_whitespace()
            && !matches!(s[i], b'/' | b'[' | b']' | b'<' | b'>' | b'(' | b')')
        {
            i += 1;
        }
        let key = &s[ks..i];
        match key {
            b"Resources" | b"MediaBox" | b"CropBox" | b"Rotate" => return None,
            b"Count" => {
                let c = parse_u64(s, &mut i)? as usize;
                count = Some(c);
            }
            b"Kids" => {
                while i < n && s[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i >= n || s[i] != b'[' {
                    return None;
                }
                i += 1;
                let n0 = parse_u64(s, &mut i)? as u32;
                let g0 = parse_u64(s, &mut i)? as u16;
                while i < n && s[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i >= n || s[i] != b'R' {
                    return None;
                }
                i += 1;
                let n1 = parse_u64(s, &mut i)? as u32;
                let g1 = parse_u64(s, &mut i)? as u16;
                while i < n && s[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i >= n || s[i] != b'R' {
                    return None;
                }
                i += 1;
                while i < n && s[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i >= n || s[i] != b']' {
                    return None;
                }
                i += 1;
                k0 = Some(ObjRef::new(n0, g0));
                k1 = Some(ObjRef::new(n1, g1));
            }
            b"Type" => {
                while i < n && s[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i >= n || s[i] != b'/' {
                    return None;
                }
                i += 1;
                let vs = i;
                while i < n
                    && !s[i].is_ascii_whitespace()
                    && !matches!(s[i], b'/' | b'[' | b']' | b'<' | b'>')
                {
                    i += 1;
                }
                if &s[vs..i] != b"Pages" {
                    return None;
                }
            }
            b"Parent" => {
                let _ = parse_u64(s, &mut i)?;
                let _ = parse_u64(s, &mut i)?;
                while i < n && s[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i >= n || s[i] != b'R' {
                    return None;
                }
                i += 1;
            }
            _ => return None,
        }
    }
    Some((k0?, k1?, count?))
}
