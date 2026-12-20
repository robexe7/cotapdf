//! Intérprete de content streams: ejecuta los operadores de dibujo y produce
//! una [`DisplayList`].

use crate::sync::LockExt;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use memchr::memmem;

use super::color::{ColorSpace, RenderIntent};
use super::display::{CmykColor, CmykScene, DisplayList, FormDef, Item, PathRef, SpotPlate, StrokeStyle};
use super::font::Font;
use super::geom::{BBox, Matrix, Path, Pt, Seg};
use super::image;
use super::text::{GlyphSrc, RawGlyph, TextPage};
use crate::object::ObjRef;
use super::shading::{Shading, Tiling};
use super::transparency::{Blend, SoftMask};
use super::color::Function;
use super::stroke::{Cap, Join};
use crate::document::{Document, Page};
use crate::error::Result;
use crate::lexer::{is_whitespace, Lexer, Token};
use crate::object::{Dict, Object, Stream, StreamData};
use crate::parser::Parser;

const MAX_FORM_DEPTH: u32 = 64;
const MAX_STACK: usize = 512;

#[derive(Clone)]
struct TextState {
    font: Option<Arc<Font>>,
    font_name: Vec<u8>,
    size: f64,
    char_spacing: f64,
    word_spacing: f64,
    hscale: f64,
    leading: f64,
    rise: f64,
    mode: i64,
}

/// Pintura con patrón (en vez de un color plano).
#[derive(Clone)]
enum Paint {
    /// Degradado y matriz espacio del degradado → página.
    Shade(Arc<Shading>, Matrix),
    /// Mosaico, matriz espacio del patrón → página y color (si no trae color).
    Tile(Arc<Tiling>, Matrix, [u8; 3]),
}

/// Patrón ya leído (se guarda por número de objeto): su matriz es relativa
/// al espacio del contenido que lo usa.
#[derive(Clone)]
enum PatDef {
    Shade(Arc<Shading>, Matrix),
    Tile(Arc<Tiling>, Matrix),
}

/// Zona "infinita" para degradados sin límites.
const HUGE: BBox = BBox {
    x0: -1e7,
    y0: -1e7,
    x1: 1e7,
    y1: 1e7,
};

#[derive(Clone)]
struct GState {
    ctm: Matrix,
    fill_cs: ColorSpace,
    stroke_cs: ColorSpace,
    fill_comps: Vec<f32>,
    stroke_comps: Vec<f32>,
    fill: [u8; 3],
    stroke: [u8; 3],
    fill_paint: Option<Paint>,
    stroke_paint: Option<Paint>,
    fill_alpha: f32,
    stroke_alpha: f32,
    op_fill: bool,
    op_stroke: bool,
    opm: i64,
    blend: Blend,
    smask: Option<Arc<SoftMask>>,
    intent: RenderIntent,
    line_width: f64,
    cap: Cap,
    join: Join,
    miter_limit: f64,
    dash: Vec<f64>,
    dash_phase: f64,
    /// Número total de recortes activos (para deshacerlos en `Q`).
    clips: usize,
    /// True once a `PushClip` has already been emitted in the current `q` frame;
    /// further clips before the next `q`/`Q` can intersect in place via `IntersectClip`.
    frame_clipped: bool,
    text: TextState,
}

impl GState {
    fn new(ctm: Matrix) -> GState {
        GState {
            ctm,
            fill_cs: ColorSpace::Gray,
            stroke_cs: ColorSpace::Gray,
            fill_comps: vec![0.0],
            stroke_comps: vec![0.0],
            fill: [0, 0, 0],
            stroke: [0, 0, 0],
            fill_paint: None,
            stroke_paint: None,
            fill_alpha: 1.0,
            stroke_alpha: 1.0,
            op_fill: false,
            op_stroke: false,
            opm: 0,
            blend: Blend::Normal,
            smask: None,
            intent: RenderIntent::RelativeColorimetric,
            line_width: 1.0,
            cap: Cap::Butt,
            join: Join::Miter,
            miter_limit: 10.0,
            dash: Vec::new(),
            dash_phase: 0.0,
            clips: 0,
            frame_clipped: false,
            text: TextState {
                font: None,
                font_name: Vec::new(),
                size: 0.0,
                char_spacing: 0.0,
                word_spacing: 0.0,
                hscale: 1.0,
                leading: 0.0,
                rise: 0.0,
                mode: 0,
            },
        }
    }
}

/// Imagen pendiente de decodificar (se decodifican todas juntas en paralelo).
struct PendingImage {
    num: Option<u32>,
    stream: Stream,
    res: Dict,
    fill: [u8; 3],
    intent: RenderIntent,
    item: usize,
}

/// Inherited non-transform graphics state key for reusable Form XObject definitions.
#[derive(Clone, PartialEq, Eq, Hash)]
struct FormKey {
    fill: [u8; 3],
    stroke: [u8; 3],
    fill_alpha: u32,
    stroke_alpha: u32,
    line_width: u64,
    cap: u8,
    join: u8,
    miter_limit: u64,
    dash: Vec<u64>,
    dash_phase: u64,
    group_reset: bool,
}

/// Caches shared across a page interpreter and all its child interpreters
/// (Form XObjects, Tiling patterns, SoftMasks) so DAG-shaped resource graphs
/// are parsed once per unique definition instead of exponentially.
#[derive(Default)]
struct SharedCache {
    fonts: HashMap<usize, Arc<Font>>,
    patterns: HashMap<usize, Option<PatDef>>,
    shadings: HashMap<usize, Option<Arc<Shading>>>,
    forms: HashMap<(usize, FormKey), Option<Arc<FormDef>>>,
    smasks: HashMap<(usize, bool, [u8; 3], Option<Vec<u8>>), (Matrix, Arc<SoftMask>)>,
}

pub struct Interpreter<'d> {
    doc: &'d Document,
    list: DisplayList,
    warned: HashSet<String>,
    gs: GState,
    stack: Vec<GState>,
    path: Path,
    current: Option<Pt>,
    subpath_start: Pt,
    pending_clip: Option<bool>,
    tm: Matrix,
    tlm: Matrix,
    depth: u32,
    forms: Vec<u32>,
    cache: Rc<RefCell<SharedCache>>,
    /// Cached fallback Helvetica font used when /Resources or a /Font entry is missing/invalid.
    fallback_font: Option<Arc<Font>>,
    /// Accumulated glyph outlines for text clipping modes (Tr 4..=7) inside BT..ET.
    text_clip: Vec<Seg>,
    /// True if any glyph was shown under a clipping text rendering mode (Tr 4..=7) in current BT..ET.
    has_text_clip: bool,
    last_style: Option<Arc<StrokeStyle>>,
    pending: Vec<PendingImage>,
    /// Pila de contenido marcado: true si ese nivel está en una capa apagada.
    marked: Vec<bool>,
    /// Espacio por defecto del contenido actual (página o formulario): los
    /// patrones se colocan respecto a él, no respecto a la CTM.
    base_ctm: Matrix,
    /// Letras con su posición (solo al extraer texto).
    text: Option<Vec<RawGlyph>>,
    /// Extraer texto sin pintar nada (ni trazados, ni imágenes, ni degradados).
    text_only: bool,
    /// Trozos del contenido que se está ejecutando: (stream, inicio, largo).
    src: Vec<(Option<ObjRef>, usize, usize)>,
    /// Posición en bytes de los operandos y del operador actuales.
    spans: Vec<(usize, usize)>,
    cur_op: (usize, usize),
    /// Operación de texto en curso: (operando, operador, tipo, nº de cadena).
    show_ctx: Option<((usize, usize), (usize, usize), u8, usize)>,
    /// True when the page may use overprint or CMYK transparency blending and we record CmykColor per item.
    cmyk_track: bool,
    /// True once overprint or non-Normal CMYK blending was actually emitted on this page.
    cmyk_used: bool,
    /// True when the page or an active Form XObject has `/Group << /CS /DeviceCMYK >>`.
    in_cmyk_group: bool,
    cmyk_spots: Vec<SpotPlate>,
    cmyk_paints: HashMap<usize, CmykColor>,
}

/// Trozo de contenido: stream de origen, inicio y largo en los datos unidos.
type SrcSeg = (Option<ObjRef>, usize, usize);

/// Interpreta una página completa.
pub fn build_display_list(doc: &Document, page: &Page) -> Result<DisplayList> {
    build(doc, page, false).map(|(l, _)| l)
}

/// Interpreta una página y, en la misma pasada, saca su texto (igual que
/// `extract_text`). En un plano de decenas de MB leer el contenido es lo
/// caro: así se lee una vez en vez de dos.
pub fn build_display_list_and_text(doc: &Document, page: &Page) -> Result<(DisplayList, TextPage)> {
    build(doc, page, true).map(|(l, t)| (l, t.unwrap_or_default()))
}

/// Solo el dibujo de la página (sin sus anotaciones), con su texto. Junto con
/// `build_annotations` permite que al anotar no haya que volver a leer la hoja
/// (en un plano, segundos): se repinta solo la capa de anotaciones.
pub fn build_content_and_text(doc: &Document, page: &Page) -> Result<(DisplayList, TextPage)> {
    build_with(doc, page, true, false).map(|(l, t)| (l, t.unwrap_or_default()))
}

/// Solo las anotaciones de la página (resaltados, notas, medidas, campos...).
pub fn build_annotations(doc: &Document, page: &Page) -> Result<DisplayList> {
    let mut it = Interpreter::new(doc);
    let resources = match &page.resources {
        Some(r) => doc.resolve(r).ok().and_then(|r| r.as_dict().cloned()),
        None => None,
    }
    .unwrap_or_default();
    let page_cmyk_group = page
        .dict
        .get(b"Group")
        .and_then(|g| doc.resolve(g).ok())
        .and_then(|g| {
            let d = g.as_dict()?;
            let cs = doc.resolve(d.get(b"CS")?).ok()?;
            Some(cs.as_name() == Some(b"DeviceCMYK"))
        })
        .unwrap_or(false);
    let has_op_gstate = resources
        .get(b"ExtGState")
        .and_then(|g| doc.resolve(g).ok())
        .and_then(|g| {
            let d = g.as_dict()?;
            for (_, v) in d.iter() {
                let Ok(gs) = doc.resolve(v) else { continue };
                let Some(gd) = gs.as_dict() else { continue };
                let op = gd.get(b"op").and_then(|o| o.as_bool()).unwrap_or(false);
                let op_s = gd.get(b"OP").and_then(|o| o.as_bool()).unwrap_or(false);
                if op || op_s {
                    return Some(true);
                }
            }
            Some(false)
        })
        .unwrap_or(false);
    it.in_cmyk_group = page_cmyk_group;
    it.cmyk_track = page_cmyk_group || has_op_gstate;
    it.annotations(page, &resources);
    it.decode_images();
    let open = it.gs.clips;
    for _ in 0..open {
        it.list.items.push(Item::PopClip);
    }
    Ok(it.list)
}

fn build(doc: &Document, page: &Page, with_text: bool) -> Result<(DisplayList, Option<TextPage>)> {
    build_with(doc, page, with_text, true)
}

fn build_with(doc: &Document, page: &Page, with_text: bool, annots: bool) -> Result<(DisplayList, Option<TextPage>)> {
    let mut it = Interpreter::new(doc);
    if with_text {
        it.text = Some(Vec::new());
    }
    let resources = match &page.resources {
        Some(r) => doc.resolve(r).ok().and_then(|r| r.as_dict().cloned()),
        None => None,
    }
    .unwrap_or_default();
    let page_cmyk_group = page
        .dict
        .get(b"Group")
        .and_then(|g| doc.resolve(g).ok())
        .and_then(|g| {
            let d = g.as_dict()?;
            let cs = doc.resolve(d.get(b"CS")?).ok()?;
            Some(cs.as_name() == Some(b"DeviceCMYK"))
        })
        .unwrap_or(false);
    let has_op_gstate = resources
        .get(b"ExtGState")
        .and_then(|g| doc.resolve(g).ok())
        .and_then(|g| {
            let d = g.as_dict()?;
            for (_, v) in d.iter() {
                let Ok(gs) = doc.resolve(v) else { continue };
                let Some(gd) = gs.as_dict() else { continue };
                let op = gd.get(b"op").and_then(|o| o.as_bool()).unwrap_or(false);
                let op_s = gd.get(b"OP").and_then(|o| o.as_bool()).unwrap_or(false);
                if op || op_s {
                    return Some(true);
                }
            }
            Some(false)
        })
        .unwrap_or(false);
    it.in_cmyk_group = page_cmyk_group;
    it.cmyk_track = page_cmyk_group || has_op_gstate;
    let timing = std::env::var_os("MOTOR_TIMING").is_some();
    let t = std::time::Instant::now();
    let (data, segs) = page_contents(doc, page);
    let t_decode = t.elapsed();
    let t = std::time::Instant::now();
    if with_text {
        it.src = segs;
    }
    it.run(&data, &resources);
    // El texto es el del contenido de la página (no el de las anotaciones).
    let text = it.text.take().map(|g| text_page(page, g));
    // Anotaciones (resaltados, notas, sellos, campos de formulario...).
    if annots {
        it.annotations(page, &resources);
    }
    let t_run = t.elapsed();
    let t = std::time::Instant::now();
    it.decode_images();
    if timing {
        eprintln!(
            "[tiempos] contenido {:.1} MB: descomprimir {:.1} ms, interpretar {:.1} ms, imágenes {:.1} ms",
            data.len() as f64 / 1e6,
            t_decode.as_secs_f64() * 1e3,
            t_run.as_secs_f64() * 1e3,
            t.elapsed().as_secs_f64() * 1e3
        );
    }
    // Recortes que quedaron abiertos (contenido mal balanceado).
    let open = it.gs.clips;
    for _ in 0..open {
        it.list.items.push(Item::PopClip);
    }
    if it.cmyk_used {
        it.list.cmyk = Some(Box::new(CmykScene {
            spots: it.cmyk_spots,
            paints: it.cmyk_paints,
            output_intent: doc.output_intent_cmyk(),
        }));
    }
    Ok((it.list, text))
}

/// Letras recogidas → texto de la página (sin lo que cae fuera de ella:
/// notas del orador, restos de plantillas...).
fn text_page(page: &Page, mut glyphs: Vec<RawGlyph>) -> TextPage {
    let cb = page.crop_box;
    glyphs.retain(|g| {
        let cx = (g.quad[0].x + g.quad[2].x) as f64 / 2.0;
        let cy = (g.quad[0].y + g.quad[2].y) as f64 / 2.0;
        cx >= cb.x0.min(cb.x1) - 1.0
            && cx <= cb.x0.max(cb.x1) + 1.0
            && cy >= cb.y0.min(cb.y1) - 1.0
            && cy <= cb.y0.max(cb.y1) + 1.0
    });
    TextPage::build(&glyphs)
}

/// Extrae el texto de una página con la posición de cada letra.
pub fn extract_text(doc: &Document, page: &Page) -> Result<TextPage> {
    let mut it = Interpreter::new(doc);
    it.text = Some(Vec::new());
    it.text_only = true;
    let resources = match &page.resources {
        Some(r) => doc.resolve(r).ok().and_then(|r| r.as_dict().cloned()),
        None => None,
    }
    .unwrap_or_default();
    let page_cmyk_group = page
        .dict
        .get(b"Group")
        .and_then(|g| doc.resolve(g).ok())
        .and_then(|g| {
            let d = g.as_dict()?;
            let cs = doc.resolve(d.get(b"CS")?).ok()?;
            Some(cs.as_name() == Some(b"DeviceCMYK"))
        })
        .unwrap_or(false);
    let has_op_gstate = resources
        .get(b"ExtGState")
        .and_then(|g| doc.resolve(g).ok())
        .and_then(|g| {
            let d = g.as_dict()?;
            for (_, v) in d.iter() {
                let Ok(gs) = doc.resolve(v) else { continue };
                let Some(gd) = gs.as_dict() else { continue };
                let op = gd.get(b"op").and_then(|o| o.as_bool()).unwrap_or(false);
                let op_s = gd.get(b"OP").and_then(|o| o.as_bool()).unwrap_or(false);
                if op || op_s {
                    return Some(true);
                }
            }
            Some(false)
        })
        .unwrap_or(false);
    it.in_cmyk_group = page_cmyk_group;
    it.cmyk_track = page_cmyk_group || has_op_gstate;
    let (data, segs) = page_contents(doc, page);
    it.src = segs;
    it.run(&data, &resources);
    Ok(text_page(page, it.text.take().unwrap_or_default()))
}

/// Concatena el contenido de la página (puede ser un stream o un array de streams).
fn page_contents(doc: &Document, page: &Page) -> (Vec<u8>, Vec<SrcSeg>) {
    let Some(c) = page.dict.get(b"Contents") else {
        return (Vec::new(), Vec::new());
    };
    let Ok(c) = doc.resolve(c) else {
        return (Vec::new(), Vec::new());
    };
    let streams: Vec<Arc<Object>> = match &*c {
        Object::Stream(s) => vec![Arc::new(Object::Stream(s.clone()))],
        Object::Array(a) => a
            .iter()
            .filter_map(|o| match o {
                Object::Ref(r) => doc.get(*r).ok(),
                o => Some(Arc::new(o.clone())),
            })
            .filter(|o| o.as_stream().is_some())
            .collect(),
        _ => Vec::new(),
    };
    // Los planos traen decenas de MB comprimidos repartidos en varios streams:
    // se descomprimen a la vez, uno por hilo.
    let decoded: Vec<Vec<u8>> = if streams.len() > 1 {
        std::thread::scope(|sc| {
            let handles: Vec<_> = streams
                .iter()
                .map(|o| {
                    sc.spawn(move || {
                        doc.decode_stream(o.as_stream().unwrap())
                            .unwrap_or_default()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_default())
                .collect()
        })
    } else {
        streams
            .iter()
            .map(|o| {
                doc.decode_stream(o.as_stream().unwrap())
                    .unwrap_or_default()
            })
            .collect()
    };
    let mut out = Vec::with_capacity(decoded.iter().map(|d| d.len() + 1).sum());
    let mut segs = Vec::with_capacity(decoded.len());
    for (d, o) in decoded.iter().zip(&streams) {
        let owner = o.as_stream().and_then(|s| s.owner);
        segs.push((owner, out.len(), d.len()));
        out.extend_from_slice(d);
        out.push(b'\n');
    }
    (out, segs)
}

fn num(o: &Object) -> f64 {
    o.as_f64().unwrap_or(0.0)
}

impl<'d> Interpreter<'d> {
    pub fn new(doc: &'d Document) -> Self {
        Self::with_cache(doc, Rc::new(RefCell::new(SharedCache::default())))
    }

    fn child(&self) -> Self {
        Self::with_cache(self.doc, Rc::clone(&self.cache))
    }

    fn with_cache(doc: &'d Document, cache: Rc<RefCell<SharedCache>>) -> Self {
        Interpreter {
            doc,
            list: DisplayList::default(),
            warned: HashSet::new(),
            gs: GState::new(Matrix::IDENTITY),
            stack: Vec::new(),
            path: Path::new(),
            current: None,
            subpath_start: Pt::default(),
            pending_clip: None,
            tm: Matrix::IDENTITY,
            tlm: Matrix::IDENTITY,
            depth: 0,
            forms: Vec::new(),
            cache,
            fallback_font: None,
            text_clip: Vec::new(),
            has_text_clip: false,
            last_style: None,
            pending: Vec::new(),
            marked: Vec::new(),
            base_ctm: Matrix::IDENTITY,
            text: None,
            text_only: false,
            src: Vec::new(),
            spans: Vec::new(),
            cur_op: (0, 0),
            show_ctx: None,
            cmyk_track: false,
            cmyk_used: false,
            in_cmyk_group: false,
            cmyk_spots: Vec::new(),
            cmyk_paints: HashMap::new(),
        }
    }

    fn warn(&mut self, w: &str) {
        if self.warned.insert(w.to_string()) {
            self.list.warnings.push(w.to_string());
        }
    }

    /// Ejecuta un content stream con sus recursos.
    pub fn run(&mut self, data: &[u8], res: &Dict) {
        let mut lex = Lexer::new(data);
        let mut ops: Vec<Object> = Vec::with_capacity(16);
        // Solo al extraer texto: dónde está cada operando (para poder editarlo).
        let track = self.text.is_some();
        let mut spans: Vec<(usize, usize)> = Vec::new();
        loop {
            let start = if track {
                lex.skip_ws();
                lex.pos()
            } else {
                0
            };
            let tok = match lex.next() {
                Ok(Some(t)) => t,
                Ok(None) => break,
                Err(_) => continue,
            };
            match tok {
                Token::Int(i) => ops.push(Object::Int(i)),
                Token::Real(r) => ops.push(Object::Real(r)),
                Token::Name(n) => ops.push(Object::Name(n)),
                Token::String(s) => ops.push(Object::String(s)),
                t @ (Token::ArrayStart | Token::DictStart) => {
                    let mut p = Parser::new(data, lex.pos());
                    match p.from_token(t, 0) {
                        Ok(o) => ops.push(o),
                        Err(_) => ops.clear(),
                    }
                    lex.set_pos(p.lex.pos());
                }
                Token::Keyword(k) => match k {
                    b"true" => ops.push(Object::Bool(true)),
                    b"false" => ops.push(Object::Bool(false)),
                    b"null" => ops.push(Object::Null),
                    b"BI" => {
                        self.inline_image(&mut lex, res);
                        ops.clear();
                        spans.clear();
                    }
                    _ => {
                        if track {
                            self.cur_op = (start, lex.pos());
                            std::mem::swap(&mut self.spans, &mut spans);
                            self.op(k, &ops, res);
                            std::mem::swap(&mut self.spans, &mut spans);
                            spans.clear();
                        } else {
                            self.op(k, &ops, res);
                        }
                        ops.clear();
                    }
                },
                _ => {
                    ops.clear();
                    spans.clear();
                }
            }
            if track && spans.len() < ops.len() {
                spans.push((start, lex.pos()));
            }
        }
    }

    fn op(&mut self, op: &[u8], a: &[Object], res: &Dict) {
        let n = |i: usize| a.get(i).map(num).unwrap_or(0.0);
        // Camino rápido: en un plano CAD casi todo son l/c/m/h/S/f. Se despachan
        // por un solo byte antes de la comparación general de operadores.
        // Extrayendo solo el texto: los trazados no importan (ni su recorte),
        // y en un plano son millones; se saltan sin construirlos.
        if self.text_only && is_path_op(op) {
            return;
        }
        if op.len() == 1 {
            match op[0] {
                b'l' if a.len() >= 2 => {
                    let p = self.user(n(0), n(1));
                    self.ensure_current(p);
                    self.path.line_to(p);
                    self.current = Some(p);
                    return;
                }
                b'c' if a.len() >= 6 => {
                    let (c1, c2, p) = (
                        self.user(n(0), n(1)),
                        self.user(n(2), n(3)),
                        self.user(n(4), n(5)),
                    );
                    self.ensure_current(c1);
                    self.path.cubic_to(c1, c2, p);
                    self.current = Some(p);
                    return;
                }
                b'm' if a.len() >= 2 => {
                    let p = self.user(n(0), n(1));
                    self.path.move_to(p);
                    self.current = Some(p);
                    self.subpath_start = p;
                    return;
                }
                b'h' => {
                    if self.current.is_some() {
                        self.path.close();
                        self.current = Some(self.subpath_start);
                    }
                    return;
                }
                b'S' => return self.paint(false, true, false),
                b'f' => return self.paint(true, false, false),
                b'n' => return self.paint(false, false, false),
                _ => {}
            }
        }
        match op {
            // --- Estado gráfico ---
            b"q" => {
                if self.stack.len() < MAX_STACK {
                    self.stack.push(self.gs.clone());
                    self.gs.frame_clipped = false;
                }
            }
            b"Q" => self.restore(),
            b"cm" if a.len() >= 6 => {
                let m = Matrix::new(n(0), n(1), n(2), n(3), n(4), n(5));
                self.gs.ctm = m.then(&self.gs.ctm);
            }
            b"w" => self.gs.line_width = n(0).abs(),
            b"J" => {
                self.gs.cap = match n(0) as i64 {
                    1 => Cap::Round,
                    2 => Cap::Square,
                    _ => Cap::Butt,
                }
            }
            b"j" => {
                self.gs.join = match n(0) as i64 {
                    1 => Join::Round,
                    2 => Join::Bevel,
                    _ => Join::Miter,
                }
            }
            b"M" => self.gs.miter_limit = n(0).max(1.0),
            b"d" => {
                if let Some(arr) = a.first().and_then(|o| o.as_array()) {
                    self.gs.dash = arr.iter().map(num).collect();
                    self.gs.dash_phase = n(1);
                }
            }
            b"gs" => {
                if let Some(name) = a.first().and_then(|o| o.as_name()) {
                    self.ext_gstate(name, res);
                }
            }
            b"ri" => {
                if let Some(intent) = a
                    .first()
                    .and_then(|o| o.as_name())
                    .and_then(RenderIntent::from_name)
                {
                    self.gs.intent = intent;
                }
            }
            b"i" => {}

            // --- Construcción de trazados ---
            b"m" if a.len() >= 2 => {
                let p = self.user(n(0), n(1));
                self.path.move_to(p);
                self.current = Some(p);
                self.subpath_start = p;
            }
            b"l" if a.len() >= 2 => {
                let p = self.user(n(0), n(1));
                self.ensure_current(p);
                self.path.line_to(p);
                self.current = Some(p);
            }
            b"c" if a.len() >= 6 => {
                let (c1, c2, p) = (
                    self.user(n(0), n(1)),
                    self.user(n(2), n(3)),
                    self.user(n(4), n(5)),
                );
                self.ensure_current(c1);
                self.path.cubic_to(c1, c2, p);
                self.current = Some(p);
            }
            b"v" if a.len() >= 4 => {
                let (c2, p) = (self.user(n(0), n(1)), self.user(n(2), n(3)));
                let c1 = self.current.unwrap_or(c2);
                self.ensure_current(c1);
                self.path.cubic_to(c1, c2, p);
                self.current = Some(p);
            }
            b"y" if a.len() >= 4 => {
                let (c1, p) = (self.user(n(0), n(1)), self.user(n(2), n(3)));
                self.ensure_current(c1);
                self.path.cubic_to(c1, p, p);
                self.current = Some(p);
            }
            b"h" => {
                if self.current.is_some() {
                    self.path.close();
                    self.current = Some(self.subpath_start);
                }
            }
            b"re" if a.len() >= 4 => {
                let (x, y, w, h) = (n(0), n(1), n(2), n(3));
                let p0 = self.user(x, y);
                self.path.move_to(p0);
                self.path.line_to(self.user(x + w, y));
                self.path.line_to(self.user(x + w, y + h));
                self.path.line_to(self.user(x, y + h));
                self.path.close();
                self.current = Some(p0);
                self.subpath_start = p0;
            }

            // --- Pintado ---
            b"S" => self.paint(false, true, false),
            b"s" => {
                self.path.close();
                self.paint(false, true, false)
            }
            b"f" | b"F" => self.paint(true, false, false),
            b"f*" => self.paint(true, false, true),
            b"B" => self.paint(true, true, false),
            b"B*" => self.paint(true, true, true),
            b"b" => {
                self.path.close();
                self.paint(true, true, false)
            }
            b"b*" => {
                self.path.close();
                self.paint(true, true, true)
            }
            b"n" => self.paint(false, false, false),
            b"W" => self.pending_clip = Some(false),
            b"W*" => self.pending_clip = Some(true),

            // --- Color ---
            b"g" => {
                self.gs.fill_paint = None;
                self.gs.fill_cs = ColorSpace::Gray;
                let v = n(0) as f32;
                self.gs.fill_comps = vec![v];
                self.gs.fill = ColorSpace::Gray.to_rgb8(&[v]);
            }
            b"G" => {
                self.gs.stroke_paint = None;
                self.gs.stroke_cs = ColorSpace::Gray;
                let v = n(0) as f32;
                self.gs.stroke_comps = vec![v];
                self.gs.stroke = ColorSpace::Gray.to_rgb8(&[v]);
            }
            b"rg" => {
                self.gs.fill_paint = None;
                self.gs.fill_cs = ColorSpace::Rgb;
                let c = [n(0) as f32, n(1) as f32, n(2) as f32];
                self.gs.fill_comps = c.to_vec();
                self.gs.fill = ColorSpace::Rgb.to_rgb8(&c);
            }
            b"RG" => {
                self.gs.stroke_paint = None;
                self.gs.stroke_cs = ColorSpace::Rgb;
                let c = [n(0) as f32, n(1) as f32, n(2) as f32];
                self.gs.stroke_comps = c.to_vec();
                self.gs.stroke = ColorSpace::Rgb.to_rgb8(&c);
            }
            b"k" => {
                self.gs.fill_paint = None;
                self.gs.fill_cs = ColorSpace::device_cmyk(self.doc);
                let c = [n(0) as f32, n(1) as f32, n(2) as f32, n(3) as f32];
                self.gs.fill_comps = c.to_vec();
                self.gs.fill = self.gs.fill_cs.to_rgb8_intent(&c, self.gs.intent);
            }
            b"K" => {
                self.gs.stroke_paint = None;
                self.gs.stroke_cs = ColorSpace::device_cmyk(self.doc);
                let c = [n(0) as f32, n(1) as f32, n(2) as f32, n(3) as f32];
                self.gs.stroke_comps = c.to_vec();
                self.gs.stroke = self.gs.stroke_cs.to_rgb8_intent(&c, self.gs.intent);
            }
            b"cs" | b"CS" => {
                if let Some(o) = a.first() {
                    let cs = ColorSpace::parse(self.doc, o, Some(res)).unwrap_or(ColorSpace::Gray);
                    let init = cs.initial();
                    let rgb = cs.to_rgb8_intent(&init, self.gs.intent);
                    if op == b"cs" {
                        self.gs.fill_cs = cs;
                        self.gs.fill_comps = init;
                        self.gs.fill = rgb;
                        self.gs.fill_paint = None;
                    } else {
                        self.gs.stroke_cs = cs;
                        self.gs.stroke_comps = init;
                        self.gs.stroke = rgb;
                        self.gs.stroke_paint = None;
                    }
                }
            }
            b"sc" | b"scn" | b"SC" | b"SCN" => {
                let fill = op[0] == b's';
                let cs = if fill {
                    self.gs.fill_cs.clone()
                } else {
                    self.gs.stroke_cs.clone()
                };
                let comps: Vec<f32> = a
                    .iter()
                    .filter_map(|o| o.as_f64())
                    .map(|v| v as f32)
                    .collect();
                let (rgb, paint) = match (&cs, a.last().and_then(|o| o.as_name())) {
                    (ColorSpace::Pattern(base), Some(name)) => {
                        let base_rgb = base
                            .as_ref()
                            .map(|b| b.to_rgb8_intent(&comps, self.gs.intent))
                            .unwrap_or([0, 0, 0]);
                        match self.load_pattern(name, res) {
                            Some(PatDef::Shade(sh, pm)) => {
                                let avg = sh.average;
                                (avg, Some(Paint::Shade(sh, pm.then(&self.base_ctm))))
                            }
                            Some(PatDef::Tile(t, pm)) => {
                                let c = if t.colored { [128, 128, 128] } else { base_rgb };
                                (c, Some(Paint::Tile(t, pm.then(&self.base_ctm), base_rgb)))
                            }
                            None => {
                                self.warn("patrón no soportado");
                                ([160, 160, 160], None)
                            }
                        }
                    }
                    (ColorSpace::Pattern(_), None) => ([160, 160, 160], None),
                    _ => (cs.to_rgb8_intent(&comps, self.gs.intent), None),
                };
                if fill {
                    self.gs.fill = rgb;
                    self.gs.fill_comps = comps;
                    self.gs.fill_paint = paint;
                } else {
                    self.gs.stroke = rgb;
                    self.gs.stroke_comps = comps;
                    self.gs.stroke_paint = paint;
                }
            }
            b"sh" => {
                if let Some(name) = a.first().and_then(|o| o.as_name()) {
                    self.shade_op(name, res);
                }
            }

            // --- XObjects ---
            b"Do" => {
                if let Some(name) = a.first().and_then(|o| o.as_name()) {
                    self.xobject(name, res);
                }
            }

            // --- Texto ---
            b"BT" => {
                self.tm = Matrix::IDENTITY;
                self.tlm = Matrix::IDENTITY;
                self.text_clip.clear();
                self.has_text_clip = false;
            }
            b"ET" => {
                if self.has_text_clip {
                    let segs = std::mem::take(&mut self.text_clip);
                    self.has_text_clip = false;
                    let path = self.list.push_path(&segs);
                    let bbox = if segs.is_empty() {
                        BBox::EMPTY
                    } else {
                        self.list.path(path).bbox()
                    };
                    self.list.items.push(Item::PushClip {
                        path,
                        even_odd: false,
                        bbox,
                    });
                    self.gs.clips += 1;
                }
            }
            b"Tc" => self.gs.text.char_spacing = n(0),
            b"Tw" => self.gs.text.word_spacing = n(0),
            b"Tz" => self.gs.text.hscale = n(0) / 100.0,
            b"TL" => self.gs.text.leading = n(0),
            b"Ts" => self.gs.text.rise = n(0),
            b"Tr" => self.gs.text.mode = n(0) as i64,
            b"Tf" if a.len() >= 2 => {
                self.gs.text.size = n(1);
                if let Some(name) = a[0].as_name() {
                    self.gs.text.font = self.load_font(name, res);
                    self.gs.text.font_name = name.to_vec();
                } else {
                    self.gs.text.font = Some(self.fallback_font());
                    self.gs.text.font_name.clear();
                }
            }
            b"Td" => self.td(n(0), n(1)),
            b"TD" => {
                self.gs.text.leading = -n(1);
                self.td(n(0), n(1));
            }
            b"Tm" if a.len() >= 6 => {
                self.tlm = Matrix::new(n(0), n(1), n(2), n(3), n(4), n(5));
                self.tm = self.tlm;
            }
            b"T*" => self.td(0.0, -self.gs.text.leading),
            b"Tj" => {
                if let Some(s) = a.first().and_then(|o| o.as_string()) {
                    self.set_show_ctx(0, b'j', 0);
                    self.show(s, res);
                }
            }
            b"'" => {
                self.td(0.0, -self.gs.text.leading);
                if let Some(s) = a.first().and_then(|o| o.as_string()) {
                    self.set_show_ctx(0, b'\'', 0);
                    self.show(s, res);
                }
            }
            b"\"" if a.len() >= 3 => {
                self.gs.text.word_spacing = n(0);
                self.gs.text.char_spacing = n(1);
                self.td(0.0, -self.gs.text.leading);
                if let Some(s) = a[2].as_string() {
                    self.set_show_ctx(2, b'"', 0);
                    self.show(s, res);
                }
            }
            b"TJ" => {
                if let Some(arr) = a.first().and_then(|o| o.as_array()) {
                    let mut elem = 0usize;
                    for item in arr {
                        match item {
                            Object::String(s) => {
                                self.set_show_ctx(0, b'J', elem);
                                elem += 1;
                                self.show(s, res)
                            }
                            o => {
                                let adj = num(o);
                                let ts = &self.gs.text;
                                let tx = -adj / 1000.0 * ts.size * ts.hscale;
                                self.tm = Matrix::translate(tx, 0.0).then(&self.tm);
                            }
                        }
                    }
                }
            }
            b"d0" | b"d1" => {}

            // Contenido marcado, compatibilidad: sin efecto visual (de momento).
            b"BMC" | b"BDC" => self.begin_marked(a, res),
            b"EMC" => {
                self.marked.pop();
            }
            b"MP" | b"DP" | b"BX" | b"EX" => {}
            // Solo para las pruebas de robustez: con MOTOR_PRUEBA_FALLOS en
            // el entorno, este operador inventado hace fallar la página a
            // propósito. Sin esa variable se ignora, como cualquier operador
            // desconocido.
            b"MotorFalloDePrueba" if fallos_de_prueba() => panic!("fallo de prueba provocado"),
            _ => {}
        }
    }

    #[inline]
    fn user(&self, x: f64, y: f64) -> Pt {
        let (x, y) = self.gs.ctm.apply(x, y);
        Pt::new(x as f32, y as f32)
    }

    fn ensure_current(&mut self, p: Pt) {
        if self.current.is_none() {
            self.path.move_to(p);
            self.subpath_start = p;
        }
    }

    fn restore(&mut self) {
        if let Some(saved) = self.stack.pop() {
            let extra = self.gs.clips.saturating_sub(saved.clips);
            for _ in 0..extra {
                self.list.items.push(Item::PopClip);
            }
            self.gs = saved;
        }
    }

    fn paint(&mut self, fill: bool, stroke: bool, even_odd: bool) {
        self.current = None;
        if self.text_only {
            self.pending_clip = None;
            self.path.segs.clear();
            return;
        }
        let clip = self.pending_clip.take();
        if self.path.is_empty() {
            return;
        }
        let bbox = self.path.bbox();
        // Una sola copia a la arena, compartida por relleno, trazo y recorte.
        let path = if fill || stroke || clip.is_some() {
            self.list.push_path(&self.path.segs)
        } else {
            PathRef {
                verb: 0,
                nverbs: 0,
                pt: 0,
                npts: 0,
            }
        };
        // Se vacía conservando la memoria reservada para el siguiente trazado.
        self.path.segs.clear();
        if fill {
            self.emit_fill(path, even_odd, bbox);
        }
        if stroke {
            self.emit_stroke(path, bbox);
        }
        if let Some(eo) = clip {
            if self.gs.frame_clipped {
                self.list.items.push(Item::IntersectClip {
                    path,
                    even_odd: eo,
                    bbox,
                });
            } else {
                self.list.items.push(Item::PushClip {
                    path,
                    even_odd: eo,
                    bbox,
                });
                self.gs.clips += 1;
                self.gs.frame_clipped = true;
            }
        }
    }

    /// Con modo de fusión o máscara suave, cada objeto se pinta como un grupo
    /// propio para componerlo después. Devuelve si se abrió el grupo.
    fn group_begin(&mut self, bbox: BBox) -> bool {
        if self.gs.blend == Blend::Normal && self.gs.smask.is_none() {
            return false;
        }
        self.list.items.push(Item::PushGroup {
            bbox,
            alpha: 1.0,
            blend: self.gs.blend,
            smask: self.gs.smask.clone(),
        });
        true
    }

    fn group_end(&mut self, open: bool) {
        if open {
            self.list.items.push(Item::PopGroup);
        }
    }

    fn emit_fill(&mut self, path: PathRef, even_odd: bool, bbox: BBox) {
        if self.hidden() {
            return;
        }
        let g = self.group_begin(bbox);
        self.emit_fill_inner(path, even_odd, bbox);
        self.group_end(g);
    }

    fn emit_fill_inner(&mut self, path: PathRef, even_odd: bool, bbox: BBox) {
        if let Some(p) = self.gs.fill_paint.clone() {
            // Relleno con patrón: el trazado recorta y dentro se pinta el patrón.
            self.list.items.push(Item::PushClip {
                path,
                even_odd,
                bbox,
            });
            let alpha = self.gs.fill_alpha;
            self.list.items.push(match p {
                Paint::Shade(shade, matrix) => Item::Shade {
                    shade,
                    matrix,
                    alpha,
                    bbox,
                },
                Paint::Tile(tile, matrix, color) => Item::Tiling {
                    tile,
                    matrix,
                    color,
                    alpha,
                    bbox,
                },
            });
            self.list.items.push(Item::PopClip);
            return;
        }
        let item_idx = self.list.items.len();
        self.list.items.push(Item::Fill {
            path,
            even_odd,
            color: self.gs.fill,
            alpha: self.gs.fill_alpha,
            bbox,
        });
        if self.cmyk_track {
            self.record_cmyk(item_idx, true);
        }
    }

    fn emit_stroke(&mut self, path: PathRef, bbox: BBox) {
        if self.hidden() {
            return;
        }
        let grow = (self.gs.line_width * self.gs.ctm.expansion()) as f32
            * self.gs.miter_limit.min(4.0) as f32
            + 2.0;
        let g = self.group_begin(bbox.expand(grow));
        self.emit_stroke_inner(path, bbox);
        self.group_end(g);
    }

    fn emit_stroke_inner(&mut self, path: PathRef, bbox: BBox) {
        let ex = self.gs.ctm.expansion();
        let width = (self.gs.line_width * ex) as f32;
        let style = StrokeStyle {
            width,
            cap: self.gs.cap,
            join: self.gs.join,
            miter_limit: self.gs.miter_limit as f32,
            dash: self.gs.dash.iter().map(|d| (d * ex) as f32).collect(),
            dash_phase: (self.gs.dash_phase * ex) as f32,
        };
        let grow = width
            * 0.5
            * if self.gs.join == Join::Miter {
                style.miter_limit.min(4.0)
            } else {
                1.0
            };
        // Miles de líneas seguidas comparten estilo: se reutiliza el mismo.
        let style = match &self.last_style {
            Some(s) if **s == style => s.clone(),
            _ => {
                let s = Arc::new(style);
                self.last_style = Some(s.clone());
                s
            }
        };
        let item_idx = self.list.items.len();
        self.list.items.push(Item::Stroke {
            path,
            style,
            color: self.gs.stroke,
            alpha: self.gs.stroke_alpha,
            bbox: bbox.expand(grow),
        });
        if self.cmyk_track {
            self.record_cmyk(item_idx, false);
        }
    }

    /// Computes plate-aware CMYK + spot paint for `item_idx` (ISO 32000-1 §8.6.7).
    fn record_cmyk(&mut self, item_idx: usize, fill: bool) {
        let (cs, comps, op, opm, rgb) = if fill {
            (
                self.gs.fill_cs.clone(),
                self.gs.fill_comps.clone(),
                self.gs.op_fill,
                self.gs.opm,
                self.gs.fill,
            )
        } else {
            (
                self.gs.stroke_cs.clone(),
                self.gs.stroke_comps.clone(),
                self.gs.op_stroke,
                self.gs.opm,
                self.gs.stroke,
            )
        };
        if op || (self.in_cmyk_group && self.gs.blend != Blend::Normal) {
            self.cmyk_used = true;
        }
        let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let g = |i: usize| comps.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        let paint = match &cs {
            ColorSpace::Cmyk => {
                let cmyk = [to_u8(g(0)), to_u8(g(1)), to_u8(g(2)), to_u8(g(3))];
                let mask = if !op {
                    0xFF
                } else if opm == 0 {
                    0x0F
                } else {
                    ((cmyk[0] > 0) as u8)
                        | (((cmyk[1] > 0) as u8) << 1)
                        | (((cmyk[2] > 0) as u8) << 2)
                        | (((cmyk[3] > 0) as u8) << 3)
                };
                CmykColor {
                    cmyk,
                    spots: [0; 4],
                    mask,
                }
            }
            ColorSpace::Icc { icc, .. } if icc.n == 4 => {
                let cmyk = [to_u8(g(0)), to_u8(g(1)), to_u8(g(2)), to_u8(g(3))];
                let mask = if !op {
                    0xFF
                } else if opm == 0 {
                    0x0F
                } else {
                    ((cmyk[0] > 0) as u8)
                        | (((cmyk[1] > 0) as u8) << 1)
                        | (((cmyk[2] > 0) as u8) << 2)
                        | (((cmyk[3] > 0) as u8) << 3)
                };
                CmykColor {
                    cmyk,
                    spots: [0; 4],
                    mask,
                }
            }
            ColorSpace::Gray => {
                let k = to_u8(1.0 - g(0));
                // Per ISO 32000-1 §8.6.7, DeviceGray knocks out C/M/Y even when OPM=1,
                // while preserving spot colorant plates when op=true.
                CmykColor {
                    cmyk: [0, 0, 0, k],
                    spots: [0; 4],
                    mask: if op { 0x0F } else { 0xFF },
                }
            }
            ColorSpace::Tint {
                n,
                names,
                alt,
                func,
            } => {
                if names.len() == 1 && names[0] == b"None" {
                    CmykColor {
                        cmyk: [0; 4],
                        spots: [0; 4],
                        mask: 0,
                    }
                } else if names.len() == 1 && names[0] == b"All" {
                    let t = to_u8(g(0));
                    CmykColor {
                        cmyk: [t, t, t, t],
                        spots: [t; 4],
                        mask: 0xFF,
                    }
                } else {
                    let mut cmyk = [0u8; 4];
                    let mut spots = [0u8; 4];
                    let mut written: u8 = 0;
                    for (i, name) in names.iter().enumerate() {
                        let t = g(i);
                        match name.as_slice() {
                            b"Cyan" => {
                                cmyk[0] = to_u8(t);
                                written |= 1 << 0;
                            }
                            b"Magenta" => {
                                cmyk[1] = to_u8(t);
                                written |= 1 << 1;
                            }
                            b"Yellow" => {
                                cmyk[2] = to_u8(t);
                                written |= 1 << 2;
                            }
                            b"Black" => {
                                cmyk[3] = to_u8(t);
                                written |= 1 << 3;
                            }
                            other => {
                                let sidx = if let Some(pos) =
                                    self.cmyk_spots.iter().position(|s| s.name == other)
                                {
                                    Some(pos)
                                } else if self.cmyk_spots.len() < 4 {
                                    let mut probe = vec![0.0f32; *n];
                                    if i < probe.len() {
                                        probe[i] = 1.0;
                                    }
                                    let alt_cmyk = match func {
                                        Some(f) => {
                                            let out = f.eval(&probe);
                                            if out.len() >= 4 {
                                                [
                                                    out[0].clamp(0.0, 1.0),
                                                    out[1].clamp(0.0, 1.0),
                                                    out[2].clamp(0.0, 1.0),
                                                    out[3].clamp(0.0, 1.0),
                                                ]
                                            } else {
                                                let [r, gr, b] = alt.to_rgb(&out);
                                                [1.0 - r, 1.0 - gr, 1.0 - b, 0.0]
                                            }
                                        }
                                        None => [0.0, 0.0, 0.0, 1.0],
                                    };
                                    let idx = self.cmyk_spots.len();
                                    self.cmyk_spots.push(SpotPlate {
                                        name: other.to_vec(),
                                        alt_cmyk,
                                    });
                                    Some(idx)
                                } else {
                                    None
                                };
                                if let Some(idx) = sidx {
                                    spots[idx] = to_u8(t);
                                    written |= 1 << (4 + idx);
                                }
                            }
                        }
                    }
                    CmykColor {
                        cmyk,
                        spots,
                        mask: if op { written } else { 0xFF },
                    }
                }
            }
            _ => {
                // Fallback for RGB / Lab inside a CMYK page: convert to CMY knockout.
                CmykColor {
                    cmyk: [255 - rgb[0], 255 - rgb[1], 255 - rgb[2], 0],
                    spots: [0; 4],
                    mask: 0xFF,
                }
            }
        };
        self.cmyk_paints.insert(item_idx, paint);
    }

    /// Busca `name` en la categoría `cat` de los recursos.
    fn lookup(&self, res: &Dict, cat: &[u8], name: &[u8]) -> Option<(Option<usize>, Arc<Object>)> {
        let c = self.doc.resolve(res.get(cat)?).ok()?;
        let v = c.as_dict()?.get(name)?;
        match v {
            Object::Ref(r) => Some((Some(r.num as usize), self.doc.get(*r).ok()?)),
            other => Some((None, Arc::new(other.clone()))),
        }
    }

    fn ext_gstate(&mut self, name: &[u8], res: &Dict) {
        let Some((_, gso)) = self.lookup(res, b"ExtGState", name) else {
            return;
        };
        let Some(d) = gso.as_dict() else { return };
        let has_explicit_op_fill = d.get(b"op").is_some();
        for (k, v) in d.iter() {
            let v = match self.doc.resolve(v) {
                Ok(v) => v,
                Err(_) => continue,
            };
            match k {
                b"OP" => {
                    if let Some(b) = v.as_bool() {
                        self.gs.op_stroke = b;
                        if !has_explicit_op_fill {
                            self.gs.op_fill = b;
                        }
                    }
                }
                b"op" => {
                    if let Some(b) = v.as_bool() {
                        self.gs.op_fill = b;
                    }
                }
                b"OPM" => {
                    if let Some(m) = v.as_int() {
                        self.gs.opm = m;
                    }
                }
                b"LW" => self.gs.line_width = v.as_f64().unwrap_or(1.0).abs(),
                b"LC" => {
                    self.gs.cap = match v.as_int() {
                        Some(1) => Cap::Round,
                        Some(2) => Cap::Square,
                        _ => Cap::Butt,
                    }
                }
                b"LJ" => {
                    self.gs.join = match v.as_int() {
                        Some(1) => Join::Round,
                        Some(2) => Join::Bevel,
                        _ => Join::Miter,
                    }
                }
                b"ML" => self.gs.miter_limit = v.as_f64().unwrap_or(10.0).max(1.0),
                b"D" => {
                    if let Some(arr) = v.as_array() {
                        if let Some(d) = arr.first().and_then(|o| o.as_array()) {
                            self.gs.dash = d.iter().map(num).collect();
                        }
                        self.gs.dash_phase = arr.get(1).map(num).unwrap_or(0.0);
                    }
                }
                b"CA" => self.gs.stroke_alpha = v.as_f64().unwrap_or(1.0).clamp(0.0, 1.0) as f32,
                b"ca" => self.gs.fill_alpha = v.as_f64().unwrap_or(1.0).clamp(0.0, 1.0) as f32,
                b"SMask" => {
                    self.gs.smask = match &*v {
                        Object::Dict(sd) => {
                            let sm = self.load_smask(sd);
                            if sm.is_none() {
                                self.warn("máscara suave no válida");
                            }
                            sm
                        }
                        _ => None,
                    };
                }
                b"BM" => {
                    // Puede ser una lista: vale el primer modo que conozcamos.
                    let names: Vec<&[u8]> = match &*v {
                        Object::Name(n) => vec![n.as_slice()],
                        Object::Array(a) => a.iter().filter_map(|o| o.as_name()).collect(),
                        _ => Vec::new(),
                    };
                    self.gs.blend = names
                        .iter()
                        .find_map(|n| Blend::from_name(n))
                        .unwrap_or(Blend::Normal);
                }
                b"RI" => {
                    if let Some(intent) = v.as_name().and_then(RenderIntent::from_name) {
                        self.gs.intent = intent;
                    }
                }
                _ => {}
            }
        }
    }

    fn xobject(&mut self, name: &[u8], res: &Dict) {
        let Some((num, obj)) = self.lookup(res, b"XObject", name) else {
            return;
        };
        let Some(s) = obj.as_stream() else { return };
        // XObject asignado a una capa apagada: no se dibuja.
        if self.hidden() || s.dict.get(b"OC").is_some_and(|oc| !self.doc.oc_visible(oc)) {
            return;
        }
        match s.dict.get_name(b"Subtype") {
            Some(b"Form") => self.form(num, s, res),
            Some(b"Image") => self.image(num, s, res),
            _ => {}
        }
    }

    /// ¿Estamos dentro de contenido de una capa apagada?
    #[inline]
    fn hidden(&self) -> bool {
        self.marked.last().copied().unwrap_or(false)
    }

    /// BMC / BDC: abre contenido marcado; si es /OC de una capa apagada, se oculta.
    fn begin_marked(&mut self, a: &[Object], res: &Dict) {
        let parent = self.hidden();
        let mut hide = parent;
        if !parent && a.first().and_then(|o| o.as_name()) == Some(b"OC") {
            let visible = match a.get(1) {
                Some(Object::Name(n)) => match self.lookup(res, b"Properties", n) {
                    Some((Some(num), _)) => self
                        .doc
                        .oc_visible(&Object::Ref(crate::object::ObjRef::new(num as u32, 0))),
                    Some((None, o)) => self.doc.oc_visible(&o),
                    None => true,
                },
                Some(o @ Object::Dict(_)) => self.doc.oc_visible(o),
                _ => true,
            };
            hide = !visible;
        }
        if self.marked.len() < 4096 {
            self.marked.push(hide);
        }
    }

    /// Dibuja las anotaciones de la página con su apariencia (/AP /N),
    /// colocada en su /Rect como dice la norma (12.5.5).
    fn annotations(&mut self, page: &Page, page_res: &Dict) {
        let Some(list) = page
            .dict
            .get(b"Annots")
            .and_then(|a| self.doc.resolve(a).ok())
            .and_then(|a| a.as_array().map(|a| a.to_vec()))
        else {
            return;
        };
        for a in list {
            let obj = match &a {
                Object::Ref(r) => match self.doc.get(*r) {
                    Ok(o) => o,
                    Err(_) => continue,
                },
                o => Arc::new(o.clone()),
            };
            let Some(d) = obj.as_dict() else { continue };
            // Ocultas o que no se ven en pantalla; las ventanas emergentes no.
            let flags = d.get_int(b"F").unwrap_or(0);
            if flags & (2 | 32) != 0 || d.get_name(b"Subtype") == Some(b"Popup") {
                continue;
            }
            if d.get(b"OC").is_some_and(|oc| !self.doc.oc_visible(oc)) {
                continue;
            }
            let Some(ap) = d.get(b"AP").and_then(|o| self.doc.resolve(o).ok()) else {
                continue;
            };
            let Some(n) = ap.as_dict().and_then(|ap| ap.get(b"N")).cloned() else {
                continue;
            };
            // /N puede ser la apariencia o un diccionario de estados (/AS elige).
            let n_obj = match self.doc.resolve(&n) {
                Ok(o) => o,
                Err(_) => continue,
            };
            let (num, stream) = match &*n_obj {
                Object::Stream(s) => (n.as_objref().map(|r| r.num as usize), s.clone()),
                Object::Dict(states) => {
                    let Some(state) = d.get_name(b"AS").and_then(|s| states.get(s)) else {
                        continue;
                    };
                    match self.doc.resolve(state) {
                        Ok(o) => match o.as_stream() {
                            Some(s) => (state.as_objref().map(|r| r.num as usize), s.clone()),
                            None => continue,
                        },
                        Err(_) => continue,
                    }
                }
                _ => continue,
            };
            let rect: Vec<f64> = d
                .get(b"Rect")
                .map(|r| self.doc.resolve_deep(r, 0))
                .and_then(|r| r.as_array().map(|a| a.iter().map(num_of).collect()))
                .unwrap_or_default();
            if rect.len() < 4 {
                continue;
            }
            let (rx0, ry0, rx1, ry1) = (
                rect[0].min(rect[2]),
                rect[1].min(rect[3]),
                rect[0].max(rect[2]),
                rect[1].max(rect[3]),
            );
            let bb: Vec<f64> = stream
                .dict
                .get(b"BBox")
                .map(|r| self.doc.resolve_deep(r, 0))
                .and_then(|r| r.as_array().map(|a| a.iter().map(num_of).collect()))
                .unwrap_or_default();
            if bb.len() < 4 {
                continue;
            }
            let fm = stream
                .dict
                .get(b"Matrix")
                .and_then(|o| o.as_array())
                .map(|a| a.iter().map(num_of).collect::<Vec<f64>>())
                .and_then(|v: Vec<f64>| Matrix::from_slice(&v))
                .unwrap_or(Matrix::IDENTITY);
            let tb = BBox {
                x0: bb[0].min(bb[2]) as f32,
                y0: bb[1].min(bb[3]) as f32,
                x1: bb[0].max(bb[2]) as f32,
                y1: bb[1].max(bb[3]) as f32,
            }
            .transform(&fm);
            let (tw, th) = ((tb.x1 - tb.x0) as f64, (tb.y1 - tb.y0) as f64);
            if tw <= 0.0 || th <= 0.0 {
                continue;
            }
            // La caja transformada se ajusta al rectángulo de la anotación.
            let a = Matrix::translate(-tb.x0 as f64, -tb.y0 as f64)
                .then(&Matrix::scale((rx1 - rx0) / tw, (ry1 - ry0) / th))
                .then(&Matrix::translate(rx0, ry0));
            let saved = std::mem::replace(&mut self.gs, GState::new(a));
            let saved_base = std::mem::replace(&mut self.base_ctm, a);
            self.form(num, &stream, page_res);
            self.gs = saved;
            self.base_ctm = saved_base;
        }
    }

    fn form_key(&self, group_reset: bool) -> FormKey {
        let cap = match self.gs.cap {
            Cap::Butt => 0,
            Cap::Round => 1,
            Cap::Square => 2,
        };
        let join = match self.gs.join {
            Join::Miter => 0,
            Join::Round => 1,
            Join::Bevel => 2,
        };
        let (fa, sa) = if group_reset {
            (1.0f32.to_bits(), 1.0f32.to_bits())
        } else {
            (self.gs.fill_alpha.to_bits(), self.gs.stroke_alpha.to_bits())
        };
        FormKey {
            fill: self.gs.fill,
            stroke: self.gs.stroke,
            fill_alpha: fa,
            stroke_alpha: sa,
            line_width: self.gs.line_width.to_bits(),
            cap,
            join,
            miter_limit: self.gs.miter_limit.to_bits(),
            dash: self.gs.dash.iter().map(|v| v.to_bits()).collect(),
            dash_phase: self.gs.dash_phase.to_bits(),
            group_reset,
        }
    }

    fn form(&mut self, num: Option<usize>, s: &Stream, parent_res: &Dict) {
        if self.depth >= MAX_FORM_DEPTH {
            return;
        }
        if let Some(n) = num {
            if self.forms.contains(&(n as u32)) {
                return; // ciclo
            }
        }
        let d = &s.dict;
        let m = d
            .get(b"Matrix")
            .and_then(|o| o.as_array())
            .map(|a| a.iter().map(num_of).collect::<Vec<f64>>())
            .and_then(|v| Matrix::from_slice(&v))
            .unwrap_or(Matrix::IDENTITY);
        let (is_group, isolated) = d
            .get(b"Group")
            .map(|o| self.doc.resolve_deep(o, 0))
            .and_then(|g| {
                let gd = g.as_dict()?;
                if gd.get_name(b"S") == Some(b"Transparency") {
                    let iso = gd.get(b"I").and_then(|v| v.as_bool()).unwrap_or(false);
                    Some((true, iso))
                } else {
                    None
                }
            })
            .unwrap_or((false, false));
        let open_group = is_group
            && !self.hidden()
            && (isolated
                || self.gs.fill_alpha < 1.0
                || self.gs.blend != Blend::Normal
                || self.gs.smask.is_some());
        let own_res = d
            .get(b"Resources")
            .and_then(|r| self.doc.resolve(r).ok())
            .and_then(|r| r.as_dict().cloned());
        let local_bbox = d
            .get(b"BBox")
            .and_then(|o| o.as_array())
            .map(|a| a.iter().map(num_of).collect::<Vec<f64>>())
            .filter(|v| v.len() >= 4)
            .map(|v| BBox {
                x0: v[0].min(v[2]) as f32,
                y0: v[1].min(v[3]) as f32,
                x1: v[0].max(v[2]) as f32,
                y1: v[1].max(v[3]) as f32,
            })
            .filter(|b| b.x1 > b.x0 && b.y1 > b.y0);

        // Reuse indirect self-contained Form XObjects via `FormDef` + `Item::Form`
        // so repeated or nested Form DAGs parse once instead of expanding exponentially.
        let can_instance = num.is_some()
            && own_res.is_some()
            && local_bbox.is_some()
            && !self.text_only
            && !self.hidden()
            && !self.cmyk_track
            && self.gs.fill_paint.is_none()
            && self.gs.stroke_paint.is_none()
            && (open_group || (self.gs.blend == Blend::Normal && self.gs.smask.is_none()));

        if can_instance {
            let n = num.unwrap();
            let bb = local_bbox.unwrap();
            let key = (n, self.form_key(open_group));
            let cached = self.cache.borrow().forms.get(&key).cloned();
            let def = match cached {
                Some(opt) => opt,
                None => {
                    let built = self.doc.decode_stream(s).ok().map(|data| {
                        let mut sub = self.child();
                        sub.depth = self.depth + 1;
                        sub.forms = self.forms.clone();
                        sub.forms.push(n as u32);
                        sub.gs.fill = self.gs.fill;
                        sub.gs.stroke = self.gs.stroke;
                        sub.gs.fill_cs = self.gs.fill_cs.clone();
                        sub.gs.stroke_cs = self.gs.stroke_cs.clone();
                        sub.gs.fill_comps = self.gs.fill_comps.clone();
                        sub.gs.stroke_comps = self.gs.stroke_comps.clone();
                        sub.gs.line_width = self.gs.line_width;
                        sub.gs.cap = self.gs.cap;
                        sub.gs.join = self.gs.join;
                        sub.gs.miter_limit = self.gs.miter_limit;
                        sub.gs.dash = self.gs.dash.clone();
                        sub.gs.dash_phase = self.gs.dash_phase;
                        sub.gs.intent = self.gs.intent;
                        if !open_group {
                            sub.gs.fill_alpha = self.gs.fill_alpha;
                            sub.gs.stroke_alpha = self.gs.stroke_alpha;
                        }
                        if self.text.is_some() {
                            sub.text = Some(Vec::new());
                        }
                        let rect = Path::rect(bb.x0, bb.y0, bb.x1 - bb.x0, bb.y1 - bb.y0);
                        let path = sub.list.push_path(&rect.segs);
                        sub.list.items.push(Item::PushClip {
                            path,
                            even_odd: false,
                            bbox: bb,
                        });
                        sub.gs.clips += 1;
                        sub.src = vec![(s.owner, 0, data.len())];
                        sub.run(&data, own_res.as_ref().unwrap());
                        sub.decode_images();
                        while !sub.stack.is_empty() {
                            sub.restore();
                        }
                        for _ in 0..sub.gs.clips {
                            sub.list.items.push(Item::PopClip);
                        }
                        for w in std::mem::take(&mut sub.list.warnings) {
                            self.warn(&w);
                        }
                        let has_text = sub.text.as_ref().is_some_and(|t| !t.is_empty());
                        Arc::new(FormDef::new(sub.list, bb, isolated, has_text))
                    });
                    self.cache.borrow_mut().forms.insert(key, built.clone());
                    built
                }
            };
            if let Some(form) = def {
                if self.text.is_none() || !form.has_text {
                    let fm = m.then(&self.gs.ctm);
                    let bbox = form.bbox.transform(&fm);
                    self.list.items.push(Item::Form {
                        form,
                        matrix: fm,
                        bbox,
                        is_group: open_group,
                        alpha: if open_group { self.gs.fill_alpha } else { 1.0 },
                        blend: if open_group { self.gs.blend } else { Blend::Normal },
                        smask: if open_group { self.gs.smask.clone() } else { None },
                    });
                    return;
                }
            } else {
                return;
            }
        }

        if let Some(n) = num {
            self.forms.push(n as u32);
        }
        let Ok(data) = self.doc.decode_stream(s) else {
            if num.is_some() {
                self.forms.pop();
            }
            return;
        };

        let base = self.stack.len();
        self.stack.push(self.gs.clone());
        let saved_path = std::mem::take(&mut self.path);
        let saved_cur = self.current.take();
        self.gs.ctm = m.then(&self.gs.ctm);
        let saved_base = std::mem::replace(&mut self.base_ctm, self.gs.ctm);

        // Grupo de transparencia: el contenido se compone como un todo con la
        // opacidad, el modo de fusión y la máscara actuales (que dentro se
        // reinician). Si no cambia nada, no hace falta capa aparte.
        if open_group {
            if self.in_cmyk_group && self.gs.blend != Blend::Normal {
                self.cmyk_used = true;
            }
            let bbox = d
                .get(b"BBox")
                .and_then(|o| o.as_array())
                .map(|a| a.iter().map(num_of).collect::<Vec<f64>>())
                .filter(|v| v.len() >= 4)
                .map(|v| {
                    let mut p = Path::new();
                    p.move_to(self.user(v[0], v[1]));
                    p.line_to(self.user(v[2], v[1]));
                    p.line_to(self.user(v[2], v[3]));
                    p.line_to(self.user(v[0], v[3]));
                    p.bbox()
                })
                .unwrap_or(HUGE);
            self.list.items.push(Item::PushGroup {
                bbox,
                alpha: self.gs.fill_alpha,
                blend: self.gs.blend,
                smask: self.gs.smask.clone(),
            });
            self.gs.fill_alpha = 1.0;
            self.gs.stroke_alpha = 1.0;
            self.gs.blend = Blend::Normal;
            self.gs.smask = None;
        }

        if let Some(bb) = d.get(b"BBox").and_then(|o| o.as_array()) {
            let v: Vec<f64> = bb.iter().map(num_of).collect();
            if v.len() >= 4 {
                let mut p = Path::new();
                p.move_to(self.user(v[0], v[1]));
                p.line_to(self.user(v[2], v[1]));
                p.line_to(self.user(v[2], v[3]));
                p.line_to(self.user(v[0], v[3]));
                p.close();
                let bbox = p.bbox();
                let path = self.list.push_path(&p.segs);
                self.list.items.push(Item::PushClip {
                    path,
                    even_odd: false,
                    bbox,
                });
                self.gs.clips += 1;
            }
        }
        // Los grupos de transparencia (/Group) se pintan sin aislar: aproximación
        // correcta para la mayoría de PDFs; el aislamiento real llegará después.

        self.depth += 1;
        let marked = self.marked.len();
        let saved_src = std::mem::replace(&mut self.src, vec![(s.owner, 0, data.len())]);
        match own_res {
            Some(r) => self.run(&data, &r),
            None => self.run(&data, parent_res),
        }
        self.src = saved_src;
        // El contenido marcado no puede cruzar streams: se equilibra.
        self.marked.truncate(marked);
        self.depth -= 1;

        // Equilibra los q/Q internos que quedaran abiertos.
        while self.stack.len() > base {
            self.restore();
        }
        if open_group {
            self.list.items.push(Item::PopGroup);
        }
        self.path = saved_path;
        self.current = saved_cur;
        self.base_ctm = saved_base;
        if num.is_some() {
            self.forms.pop();
        }
    }

    /// `sh`: pinta un degradado en todo el recorte actual.
    fn shade_op(&mut self, name: &[u8], res: &Dict) {
        if self.hidden() || self.text_only {
            return;
        }
        let Some((num, obj)) = self.lookup(res, b"Shading", name) else {
            return;
        };
        let cached = num.and_then(|n| self.cache.borrow().shadings.get(&n).cloned());
        let sh = match cached {
            Some(sh) => sh,
            None => {
                let sh = Shading::parse(self.doc, &obj, Some(res)).map(Arc::new);
                if let Some(n) = num {
                    self.cache.borrow_mut().shadings.insert(n, sh.clone());
                }
                sh
            }
        };
        let Some(shade) = sh else {
            self.warn("degradado no soportado");
            return;
        };
        let bbox = shade
            .bounds
            .map(|b| b.transform(&self.gs.ctm))
            .unwrap_or(HUGE);
        let g = self.group_begin(bbox);
        self.list.items.push(Item::Shade {
            shade,
            matrix: self.gs.ctm,
            alpha: self.gs.fill_alpha,
            bbox,
        });
        self.group_end(g);
    }

    /// Lee una máscara suave: interpreta su grupo (/G) con la CTM actual.
    fn load_smask(&mut self, d: &Dict) -> Option<Arc<SoftMask>> {
        if self.text_only {
            return None;
        }
        let luminosity = d.get_name(b"S") != Some(b"Alpha");
        let (num, g) = match d.get(b"G")? {
            Object::Ref(r) => (Some(r.num as usize), self.doc.get(*r).ok()?),
            o => (None, Arc::new(o.clone())),
        };
        let gs = g.as_stream()?;
        if self.depth >= MAX_FORM_DEPTH {
            return None;
        }
        // Fondo de la máscara de luminosidad, en el espacio de color del grupo.
        let backdrop = match d.get(b"BC").map(|o| self.doc.resolve_deep(o, 0)) {
            Some(Object::Array(a)) => {
                let comps: Vec<f32> = a.iter().filter_map(|v| v.as_f64()).map(|v| v as f32).collect();
                let cs = gs
                    .dict
                    .get(b"Group")
                    .map(|o| self.doc.resolve_deep(o, 0))
                    .and_then(|o| o.as_dict().and_then(|g| g.get(b"CS").cloned()))
                    .and_then(|c| ColorSpace::parse(self.doc, &c, None))
                    .unwrap_or(match comps.len() {
                        3 => ColorSpace::Rgb,
                        4 => ColorSpace::Cmyk,
                        _ => ColorSpace::Gray,
                    });
                cs.to_rgb8(&comps)
            }
            _ => [0, 0, 0],
        };
        let transfer = match d.get(b"TR") {
            Some(o) if self.doc.resolve(o).ok().and_then(|v| v.as_name().map(|n| n == b"Identity")) != Some(true) => {
                Function::parse(self.doc, o).map(|f| {
                    (0..256)
                        .map(|i| {
                            let v = f.eval(&[i as f32 / 255.0]);
                            (v.first().copied().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0 + 0.5) as u8
                        })
                        .collect::<Vec<u8>>()
                })
            }
            _ => None,
        };
        let cache_key = num.map(|n| (n, luminosity, backdrop, transfer.clone()));
        if let Some(ref k) = cache_key {
            let hit = self.cache.borrow().smasks.get(k).cloned();
            if let Some((m, sm)) = hit {
                if m == self.gs.ctm {
                    return Some(sm);
                }
            }
        }
        let mut sub = self.child();
        sub.gs.ctm = self.gs.ctm;
        sub.base_ctm = self.gs.ctm;
        sub.depth = self.depth + 1;
        sub.forms = self.forms.clone();
        sub.form(num, gs, &Dict::new());
        sub.decode_images();
        while !sub.stack.is_empty() {
            sub.restore();
        }
        for _ in 0..sub.gs.clips {
            sub.list.items.push(Item::PopClip);
        }
        for w in std::mem::take(&mut sub.list.warnings) {
            self.warn(&w);
        }
        let sm = Arc::new(SoftMask {
            luminosity,
            list: sub.list,
            backdrop,
            transfer,
        });
        if let Some(k) = cache_key {
            self.cache.borrow_mut().smasks.insert(k, (self.gs.ctm, sm.clone()));
        }
        Some(sm)
    }

    fn load_pattern(&mut self, name: &[u8], res: &Dict) -> Option<PatDef> {
        if self.text_only {
            return None;
        }
        let (num, obj) = self.lookup(res, b"Pattern", name)?;
        if let Some(n) = num {
            if let Some(p) = self.cache.borrow().patterns.get(&n).cloned() {
                return p;
            }
        }
        let def = self.parse_pattern(&obj, num, res);
        if let Some(n) = num {
            self.cache.borrow_mut().patterns.insert(n, def.clone());
        }
        def
    }

    fn parse_pattern(&mut self, obj: &Object, num: Option<usize>, res: &Dict) -> Option<PatDef> {
        let d = match obj {
            Object::Dict(d) => d.clone(),
            Object::Stream(s) => s.dict.clone(),
            _ => return None,
        };
        let pm = d
            .get(b"Matrix")
            .map(|o| self.doc.resolve_deep(o, 0))
            .and_then(|o| o.as_array().map(|a| a.iter().map(num_of).collect::<Vec<f64>>()))
            .and_then(|v| Matrix::from_slice(&v))
            .unwrap_or(Matrix::IDENTITY);
        match d.get_int(b"PatternType") {
            Some(2) => {
                let sh = Shading::parse(self.doc, d.get(b"Shading")?, Some(res))?;
                Some(PatDef::Shade(Arc::new(sh), pm))
            }
            Some(1) => {
                let t = self.load_tiling(obj.as_stream()?, num)?;
                Some(PatDef::Tile(t, pm))
            }
            _ => None,
        }
    }

    /// Interpreta la celda de un patrón de mosaico en su propia display list.
    fn load_tiling(&mut self, s: &Stream, num: Option<usize>) -> Option<Arc<Tiling>> {
        if self.depth >= MAX_FORM_DEPTH {
            return None;
        }
        if let Some(n) = num {
            if self.forms.contains(&(n as u32)) {
                return None;
            }
        }
        let data = self.doc.decode_stream(s).ok()?;
        let d = &s.dict;
        let f = |k: &[u8]| d.get(k).map(|o| self.doc.resolve_deep(o, 0));
        let bb: Vec<f64> = f(b"BBox")?.as_array()?.iter().map(num_of).collect();
        if bb.len() < 4 {
            return None;
        }
        let bbox = BBox {
            x0: bb[0].min(bb[2]) as f32,
            y0: bb[1].min(bb[3]) as f32,
            x1: bb[0].max(bb[2]) as f32,
            y1: bb[1].max(bb[3]) as f32,
        };
        let xstep = f(b"XStep").and_then(|o| o.as_f64()).unwrap_or(bbox.x1 as f64 - bbox.x0 as f64);
        let ystep = f(b"YStep").and_then(|o| o.as_f64()).unwrap_or(bbox.y1 as f64 - bbox.y0 as f64);
        let colored = d.get_int(b"PaintType").unwrap_or(1) != 2;
        let res = d
            .get(b"Resources")
            .and_then(|r| self.doc.resolve(r).ok())
            .and_then(|r| r.as_dict().cloned())
            .unwrap_or_default();
        let mut sub = self.child();
        sub.depth = self.depth + 1;
        sub.forms = self.forms.clone();
        if let Some(n) = num {
            sub.forms.push(n as u32);
        }
        let rect = Path::rect(bbox.x0, bbox.y0, bbox.x1 - bbox.x0, bbox.y1 - bbox.y0);
        let path = sub.list.push_path(&rect.segs);
        sub.list.items.push(Item::PushClip {
            path,
            even_odd: false,
            bbox,
        });
        sub.gs.clips += 1;
        sub.run(&data, &res);
        sub.decode_images();
        while !sub.stack.is_empty() {
            sub.restore();
        }
        for _ in 0..sub.gs.clips {
            sub.list.items.push(Item::PopClip);
        }
        for w in std::mem::take(&mut sub.list.warnings) {
            self.warn(&w);
        }
        Some(Arc::new(Tiling::new(sub.list, bbox, xstep, ystep, colored)))
    }

    /// Apunta la imagen; se decodifica después, en paralelo con las demás.
    fn image(&mut self, num: Option<usize>, s: &Stream, res: &Dict) {
        if self.hidden() || self.text_only {
            return;
        }
        let m = self.gs.ctm;
        let bbox = BBox {
            x0: 0.0,
            y0: 0.0,
            x1: 1.0,
            y1: 1.0,
        }
        .transform(&m);
        // Solo hace falta /ColorSpace de los recursos para decodificar.
        let mut cs_res = Dict::new();
        if let Some(cs) = res.get(b"ColorSpace") {
            cs_res.insert(b"ColorSpace".to_vec(), cs.clone());
        }
        let g = self.group_begin(bbox);
        self.pending.push(PendingImage {
            num: num.map(|n| n as u32),
            stream: s.clone(),
            res: cs_res,
            fill: self.gs.fill,
            intent: self.gs.intent,
            item: self.list.items.len(),
        });
        self.list.items.push(Item::Image {
            image: Arc::new(image::Image::new(0, 0, Vec::new())),
            matrix: m,
            alpha: self.gs.fill_alpha,
            bbox,
        });
        self.group_end(g);
    }

    /// Decodifica todas las imágenes apuntadas repartiéndolas entre hilos.
    /// Una imagen usada varias veces se decodifica una sola vez.
    fn decode_images(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        if pending.is_empty() {
            return;
        }
        // Agrupa usos de la misma imagen (las máscaras dependen además del color).
        let mut jobs: Vec<(usize, Vec<usize>)> = Vec::new();
        let mut seen: HashMap<(u32, [u8; 3], RenderIntent), usize> = HashMap::new();
        for (i, p) in pending.iter().enumerate() {
            match p.num.map(|n| (n, p.fill, p.intent)) {
                Some(k) => match seen.get(&k) {
                    Some(&j) => jobs[j].1.push(i),
                    None => {
                        seen.insert(k, jobs.len());
                        jobs.push((i, vec![i]));
                    }
                },
                None => jobs.push((i, vec![i])),
            }
        }
        let doc = self.doc;
        let next = std::sync::atomic::AtomicUsize::new(0);
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(jobs.len());
        let results: Vec<std::sync::Mutex<Option<Result<Arc<image::Image>>>>> =
            jobs.iter().map(|_| std::sync::Mutex::new(None)).collect();
        std::thread::scope(|sc| {
            for _ in 0..threads {
                sc.spawn(|| loop {
                    let j = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((first, _)) = jobs.get(j) else { break };
                    let p = &pending[*first];
                    let r = image::decode_with_intent(doc, &p.stream, Some(&p.res), p.fill, p.intent);
                    *results[j].lk() = Some(r);
                });
            }
        });
        for ((_, uses), r) in jobs.iter().zip(results) {
            let r = r
                .into_inner()
                .unwrap()
                .unwrap_or_else(|| Err(crate::error::Error::invalid("imagen")));
            match r {
                Ok(img) => {
                    for &u in uses {
                        if let Item::Image { image, .. } = &mut self.list.items[pending[u].item] {
                            *image = img.clone();
                        }
                    }
                }
                Err(e) => {
                    self.warn(&e.to_string());
                    for &u in uses {
                        // Marcador gris donde iría la imagen.
                        let idx = pending[u].item;
                        let (m, alpha, bbox) = match &self.list.items[idx] {
                            Item::Image {
                                matrix,
                                alpha,
                                bbox,
                                ..
                            } => (*matrix, *alpha, *bbox),
                            _ => continue,
                        };
                        let path = self
                            .list
                            .push_path_transformed(&Path::rect(0.0, 0.0, 1.0, 1.0).segs, &m);
                        self.list.items[idx] = Item::Fill {
                            path,
                            even_odd: false,
                            color: [225, 225, 225],
                            alpha,
                            bbox,
                        };
                    }
                }
            }
        }
    }

    /// `BI <dict> ID <datos> EI`.
    fn inline_image(&mut self, lex: &mut Lexer<'_>, res: &Dict) {
        let data = lex.data();
        let mut dict = Dict::new();
        loop {
            match lex.next() {
                Ok(Some(Token::Keyword(k))) if k == b"ID" => break,
                Ok(Some(Token::Name(key))) => {
                    let mut p = Parser::new(data, lex.pos());
                    match p.parse_object() {
                        Ok(v) => dict.insert(key, v),
                        Err(_) => return,
                    }
                    lex.set_pos(p.lex.pos());
                }
                Ok(None) => return,
                _ => {}
            }
        }
        let start = lex.pos() + 1; // un espacio tras ID
                                   // Fin: "EI" rodeado de espacios.
        let mut end = None;
        let mut from = start.min(data.len());
        while let Some(rel) = memmem::find(&data[from..], b"EI") {
            let p = from + rel;
            let before = p == 0 || is_whitespace(data[p - 1]);
            let after = data.get(p + 2).is_none_or(|&c| is_whitespace(c));
            if before && after {
                end = Some(p);
                break;
            }
            from = p + 2;
        }
        let Some(end) = end else {
            lex.set_pos(data.len());
            return;
        };
        lex.set_pos(end + 2);
        let mut raw_end = end;
        while raw_end > start && is_whitespace(data[raw_end - 1]) {
            raw_end -= 1;
        }
        let bytes: Arc<[u8]> = Arc::from(&data[start.min(raw_end)..raw_end]);
        let stream = Stream {
            dict: image::expand_inline_dict(&dict),
            data: StreamData::Owned(bytes),
            owner: None,
        };
        self.image(None, &stream, res);
    }

    // ------------------------------------------------------------------
    // Texto
    // ------------------------------------------------------------------

    fn td(&mut self, tx: f64, ty: f64) {
        self.tlm = Matrix::translate(tx, ty).then(&self.tlm);
        self.tm = self.tlm;
    }

    fn fallback_font(&mut self) -> Arc<Font> {
        if let Some(f) = &self.fallback_font {
            return f.clone();
        }
        let mut d = Dict::new();
        d.insert(b"Type".to_vec(), Object::Name(b"Font".to_vec()));
        d.insert(b"Subtype".to_vec(), Object::Name(b"Type1".to_vec()));
        d.insert(b"BaseFont".to_vec(), Object::Name(b"Helvetica".to_vec()));
        d.insert(b"Encoding".to_vec(), Object::Name(b"WinAnsiEncoding".to_vec()));
        let f = Arc::new(Font::load(self.doc, &Object::Dict(d)));
        self.fallback_font = Some(f.clone());
        f
    }

    fn load_font(&mut self, name: &[u8], res: &Dict) -> Option<Arc<Font>> {
        let Some((num, obj)) = self.lookup(res, b"Font", name) else {
            return Some(self.fallback_font());
        };
        if let Some(n) = num {
            if let Some(f) = self.cache.borrow().fonts.get(&n).cloned() {
                return Some(f);
            }
        }
        let f = Arc::new(Font::load(self.doc, &obj));
        for w in f.warnings() {
            self.warn(w);
        }
        if let Some(n) = num {
            self.cache.borrow_mut().fonts.insert(n, f.clone());
        }
        Some(f)
    }

    /// Recuerda qué operando y operador están mostrando texto (solo al extraer).
    fn set_show_ctx(&mut self, operand: usize, kind: u8, elem: usize) {
        if self.text.is_none() {
            return;
        }
        self.show_ctx = self
            .spans
            .get(operand)
            .map(|&tok| (tok, self.cur_op, kind, elem));
    }

    /// Origen de una letra: stream y posiciones locales en él.
    fn glyph_src(&self, font: &Arc<Font>, code: u32, at: (usize, usize), trm: &Matrix) -> Option<GlyphSrc> {
        let (tok, op, kind, elem) = self.show_ctx?;
        let seg = self
            .src
            .iter()
            .find(|(_, s, l)| tok.0 >= *s && tok.0 < s + l)?;
        let base = seg.1;
        Some(GlyphSrc {
            stream: seg.0,
            token: (tok.0 - base, tok.1 - base),
            op: (op.0.saturating_sub(base), op.1.saturating_sub(base)),
            kind,
            elem,
            code: at,
            code_value: code,
            font: font.clone(),
            font_res: self.gs.text.font_name.clone(),
            fill: self.gs.fill,
            trm: *trm,
        })
    }

    /// Apunta una letra para la extracción de texto.
    fn record_glyph(&mut self, font: &Font, code: u32, w0: f64, trm: &Matrix, src: Option<GlyphSrc>) {
        if self.hidden() {
            return;
        }
        let Some(u) = font.unicode(code) else { return };
        let text: String = u.chars().filter(|c| !c.is_control()).collect();
        if text.is_empty() {
            return;
        }
        let w = if w0 > 0.0 { w0 } else { 0.5 };
        let (a, d) = (font.ascent as f64, font.descent as f64);
        let p = |x: f64, y: f64| {
            let (x, y) = trm.apply(x, y);
            Pt::new(x as f32, y as f32)
        };
        let origin = p(0.0, 0.0);
        let ex = p(1.0, 0.0);
        let ey = p(0.0, 1.0);
        let (dx, dy) = (ex.x - origin.x, ex.y - origin.y);
        let len = (dx * dx + dy * dy).sqrt();
        let dir = if len > 1e-6 { (dx / len, dy / len) } else { (1.0, 0.0) };
        let size = ((ey.x - origin.x).powi(2) + (ey.y - origin.y).powi(2)).sqrt();
        if let Some(t) = self.text.as_mut() {
            t.push(RawGlyph {
                text,
                quad: [p(0.0, d), p(w, d), p(w, a), p(0.0, a)],
                origin,
                dir,
                size,
                src,
            });
        }
    }

    fn show(&mut self, s: &[u8], res: &Dict) {
        let font = match self.gs.text.font.clone() {
            Some(f) => f,
            None => {
                let f = self.fallback_font();
                self.gs.text.font = Some(f.clone());
                if self.gs.text.size == 0.0 {
                    self.gs.text.size = 12.0;
                }
                f
            }
        };
        let size = self.gs.text.size;
        let char_spacing = self.gs.text.char_spacing;
        let word_spacing = self.gs.text.word_spacing;
        let hscale = self.gs.text.hscale;
        let rise = self.gs.text.rise;
        let mode = self.gs.text.mode;
        let base_m = Matrix::new(size * hscale, 0.0, 0.0, size, 0.0, rise);
        let ctm = self.gs.ctm;
        let visible = mode != 3 && mode != 7 && !self.text_only;
        let do_clip = matches!(mode, 4 | 5 | 6 | 7) && !self.text_only;
        let do_fill = matches!(mode, 0 | 2 | 4 | 6);
        let do_stroke = matches!(mode, 1 | 2 | 5 | 6);
        let mut pos = 0;
        while pos < s.len() {
            let (code, len) = font.next_code(s, pos);
            pos += len;
            let w0 = font.width(code) as f64 / 1000.0;
            let trm = base_m.then(&self.tm).then(&ctm);
            if self.text.is_some() {
                // También el texto invisible (modo 3): es la capa de OCR de los escaneos.
                let src = self.glyph_src(&font, code, (pos - len, pos), &trm);
                self.record_glyph(&font, code, w0, &trm, src);
            }
            if do_clip {
                self.has_text_clip = true;
            }
            if let Some(t3) = &font.type3 {
                if visible && !self.hidden() && self.depth < MAX_FORM_DEPTH {
                    if let Some(proc_bytes) = t3.char_procs.get(&code) {
                        let base = self.stack.len();
                        self.stack.push(self.gs.clone());
                        let saved_path = std::mem::take(&mut self.path);
                        let saved_cur = self.current.take();
                        let saved_sub = self.subpath_start;
                        let saved_clip = self.pending_clip.take();
                        let saved_tm = self.tm;
                        let saved_tlm = self.tlm;
                        self.gs.ctm = t3.matrix.then(&trm);
                        let saved_base = std::mem::replace(&mut self.base_ctm, self.gs.ctm);
                        self.gs.clips = 0;
                        self.gs.frame_clipped = false;
                        self.depth += 1;
                        let gres = t3.resources.as_ref().unwrap_or(res);
                        self.run(proc_bytes, gres);
                        self.depth -= 1;
                        while self.stack.len() > base + 1 {
                            self.restore();
                        }
                        for _ in 0..self.gs.clips {
                            self.list.items.push(Item::PopClip);
                        }
                        if let Some(prev) = self.stack.pop() {
                            self.gs = prev;
                        }
                        self.base_ctm = saved_base;
                        self.path = saved_path;
                        self.current = saved_cur;
                        self.subpath_start = saved_sub;
                        self.pending_clip = saved_clip;
                        self.tm = saved_tm;
                        self.tlm = saved_tlm;
                    }
                }
            } else if visible || do_clip {
                if let Some(glyph) = font.glyph(code) {
                    if !glyph.is_empty() {
                        if do_clip {
                            for seg in &glyph.segs {
                                let transformed = match *seg {
                                    Seg::Move(p) => Seg::Move(trm.apply_f32(p)),
                                    Seg::Line(p) => Seg::Line(trm.apply_f32(p)),
                                    Seg::Cubic(a, b, c) => {
                                        Seg::Cubic(trm.apply_f32(a), trm.apply_f32(b), trm.apply_f32(c))
                                    }
                                    Seg::Close => Seg::Close,
                                };
                                self.text_clip.push(transformed);
                            }
                        }
                        if visible {
                            let path = self.list.push_path_transformed(&glyph.segs, &trm);
                            let bbox = self.list.path(path).bbox();
                            if do_fill {
                                self.emit_fill(path, false, bbox);
                            }
                            if do_stroke {
                                // Per ISO 32000-1 §9.3.6, text stroke width is in user space (CTM),
                                // not scaled by the text matrix Tm.
                                self.emit_stroke(path, bbox);
                            }
                        }
                    }
                }
            }
            let space = if len == 1 && code == 32 {
                word_spacing
            } else {
                0.0
            };
            let tx = (w0 * size + char_spacing + space) * hscale;
            self.tm = Matrix::translate(tx, 0.0).then(&self.tm);
        }
    }
}

fn num_of(o: &Object) -> f64 {
    num(o)
}

/// Operadores que solo construyen, pintan o recortan trazados.
fn is_path_op(op: &[u8]) -> bool {
    matches!(
        op,
        b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" | b"W" | b"W*"
    )
}

/// Pruebas de robustez activadas (variable de entorno MOTOR_PRUEBA_FALLOS).
fn fallos_de_prueba() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("MOTOR_PRUEBA_FALLOS").is_some())
}
