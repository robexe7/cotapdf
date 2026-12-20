//! Crear, listar, mover y borrar anotaciones: marcas de texto (resaltar,
//! subrayar, tachar, ondulado), notas, texto libre, tinta y formas.
//!
//! Cada anotación lleva su propia apariencia (/AP): así se ve igual en
//! cualquier visor, aunque no sepa dibujarla por su cuenta.

use crate::document::{text_string, Document};
use crate::error::{Error, Result};
use crate::object::{Dict, ObjRef, Object};
use crate::render::geom::Pt;
use crate::writer::{new_stream, write_real, Update};

pub(crate) fn real(v: f64) -> Object {
    // Redondeo a centésimas: suficiente y el fichero queda limpio.
    Object::Real((v * 100.0).round() / 100.0)
}

pub(crate) fn writable(doc: &Document) -> Result<()> {
    if doc.is_encrypted() {
        return Err(Error::Unsupported("modificar PDFs cifrados (todavía)".into()));
    }
    Ok(())
}

/// Escribe "x y" seguido de `op` (m, l...).
pub(crate) fn pt_op(c: &mut Vec<u8>, x: f64, y: f64, op: &[u8]) {
    write_real(x, c);
    c.push(b' ');
    write_real(y, c);
    c.push(b' ');
    c.extend_from_slice(op);
    c.push(b'\n');
}

pub(crate) fn rgb_op(c: &mut Vec<u8>, rgb: [f32; 3], op: &[u8]) {
    for v in rgb {
        write_real(v as f64, c);
        c.push(b' ');
    }
    c.extend_from_slice(op);
    c.push(b'\n');
}

/// Tipos de marca sobre texto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Markup {
    Highlight,
    Underline,
    StrikeOut,
    Squiggly,
}

impl Markup {
    fn subtype(self) -> &'static [u8] {
        match self {
            Markup::Highlight => b"Highlight",
            Markup::Underline => b"Underline",
            Markup::StrikeOut => b"StrikeOut",
            Markup::Squiggly => b"Squiggly",
        }
    }
}

/// Añade un resaltado sobre los cuadriláteros `quads` (coordenadas de la
/// página, en el orden de `TextPage`: abajo-izq., abajo-der., arriba-der.,
/// arriba-izq.) con el color `rgb` (0..1). Devuelve el PDF completo nuevo.
pub fn add_highlight(doc: &Document, page: usize, quads: &[[Pt; 4]], rgb: [f32; 3]) -> Result<Vec<u8>> {
    add_markup(doc, page, quads, Markup::Highlight, rgb)
}

/// Adds a rectangular area highlight annotation (ISO 32000 `/Highlight` with Multiply blending)
/// between opposite page corners `a` and `b`, ideal for scanned / non-OCRed PDFs.
pub fn add_area_highlight(doc: &Document, page: usize, a: Pt, b: Pt, rgb: [f32; 3]) -> Result<Vec<u8>> {
    let (x0, x1) = (a.x.min(b.x), a.x.max(b.x));
    let (y0, y1) = (a.y.min(b.y), a.y.max(b.y));
    if (x1 - x0) < 1.0 || (y1 - y0) < 1.0 {
        return Err(Error::invalid("the highlight area is too small"));
    }
    let quad = [
        Pt::new(x0, y0),
        Pt::new(x1, y0),
        Pt::new(x1, y1),
        Pt::new(x0, y1),
    ];
    add_markup_styled(doc, page, &[quad], Markup::Highlight, rgb, 1.0)
}

/// Text markup (highlight, underline, strikeout, or squiggly) over `quads`.
pub fn add_markup(doc: &Document, page: usize, quads: &[[Pt; 4]], kind: Markup, rgb: [f32; 3]) -> Result<Vec<u8>> {
    add_markup_styled(doc, page, quads, kind, rgb, 1.0)
}

/// Text markup over `quads` with a customizable stroke thickness multiplier
/// (`width_scale`, e.g. `0.7` thin, `1.0` normal, `1.6` thick) for line markups.
pub fn add_markup_styled(
    doc: &Document,
    page: usize,
    quads: &[[Pt; 4]],
    kind: Markup,
    rgb: [f32; 3],
    width_scale: f64,
) -> Result<Vec<u8>> {
    if quads.is_empty() {
        return Err(Error::invalid("no hay nada que marcar"));
    }
    writable(doc)?;
    let pg = doc.page(page)?;
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for q in quads {
        for p in q {
            x0 = x0.min(p.x as f64);
            y0 = y0.min(p.y as f64);
            x1 = x1.max(p.x as f64);
            y1 = y1.max(p.y as f64);
        }
    }
    let scale = width_scale.clamp(0.4, 3.0);
    let mut c = Vec::new();
    let mut res = Dict::new();
    match kind {
        Markup::Highlight => {
            // Rectángulos del color en modo Multiplicar (el texto se sigue leyendo).
            c.extend_from_slice(b"/GS0 gs ");
            rgb_op(&mut c, rgb, b"rg");
            for q in quads {
                for (i, p) in q.iter().enumerate() {
                    pt_op(&mut c, p.x as f64, p.y as f64, if i == 0 { b"m" } else { b"l" });
                }
                c.extend_from_slice(b"h\n");
            }
            c.extend_from_slice(b"f\n");
            let mut gs = Dict::new();
            gs.insert(b"BM".to_vec(), Object::Name(b"Multiply".to_vec()));
            let mut gss = Dict::new();
            gss.insert(b"GS0".to_vec(), Object::Dict(gs));
            res.insert(b"ExtGState".to_vec(), Object::Dict(gss));
        }
        _ => {
            // Líneas a lo largo de cada cuadrilátero (sirve también para texto
            // girado): `t` es la altura relativa dentro del cuadrilátero.
            rgb_op(&mut c, rgb, b"rg");
            rgb_op(&mut c, rgb, b"RG");
            for q in quads {
                let (b0, b1, t0) = (q[0], q[1], q[3]);
                let ux = (t0.x - b0.x) as f64;
                let uy = (t0.y - b0.y) as f64;
                let h = (ux * ux + uy * uy).sqrt().max(0.1);
                let at = |p: Pt, t: f64| (p.x as f64 + ux * t, p.y as f64 + uy * t);
                // Line thickness proportional to glyph height, scaled by `width_scale`.
                let th = (h * 0.065 * scale).max(0.6 * scale) / h;
                match kind {
                    Markup::Underline | Markup::StrikeOut => {
                        // La línea base queda a ~20 % de la altura; la mitad de
                        // la x a ~45 %.
                        let mid = if kind == Markup::Underline { 0.12 } else { 0.45 };
                        let (lo, hi) = (mid - th / 2.0, mid + th / 2.0);
                        let p = [at(b0, lo), at(b1, lo), at(b1, hi), at(b0, hi)];
                        for (i, (x, y)) in p.iter().enumerate() {
                            pt_op(&mut c, *x, *y, if i == 0 { b"m" } else { b"l" });
                        }
                        c.extend_from_slice(b"h f\n");
                    }
                    _ => {
                        // Ondulado: zigzag bajo la línea base.
                        let dx = (b1.x - b0.x) as f64;
                        let dy = (b1.y - b0.y) as f64;
                        let len = (dx * dx + dy * dy).sqrt();
                        let step = (h * 0.14).max(1.0);
                        let n = ((len / step).ceil() as usize).max(2);
                        write_real(th * h, &mut c);
                        c.extend_from_slice(b" w 1 j\n");
                        for i in 0..=n {
                            let f = i as f64 / n as f64;
                            let t = if i % 2 == 0 { 0.04 } else { 0.13 };
                            let x = b0.x as f64 + dx * f + ux * t;
                            let y = b0.y as f64 + dy * f + uy * t;
                            pt_op(&mut c, x, y, if i == 0 { b"m" } else { b"l" });
                        }
                        c.extend_from_slice(b"S\n");
                    }
                }
            }
        }
    }
    let rect = [x0, y0, x1, y1];
    let mut up = Update::new(doc);
    let ap = up.add(appearance(rect, &c, res));
    let mut a = base_annot(kind.subtype(), rect, rgb, pg.id);
    // QuadPoints: arriba-izq., arriba-der., abajo-izq., abajo-der. (como Acrobat).
    let mut qp = Vec::with_capacity(quads.len() * 8);
    for q in quads {
        for p in [q[3], q[2], q[0], q[1]] {
            qp.push(real(p.x as f64));
            qp.push(real(p.y as f64));
        }
    }
    a.insert(b"QuadPoints".to_vec(), Object::Array(qp));
    set_ap(&mut a, ap);
    let annot = up.add(Object::Dict(a));
    attach(doc, &mut up, page, annot)?;
    up.apply(doc)
}

pub(crate) fn set_ap(a: &mut Dict, ap: ObjRef) {
    let mut apd = Dict::new();
    apd.insert(b"N".to_vec(), Object::Ref(ap));
    a.insert(b"AP".to_vec(), Object::Dict(apd));
}

/// Cambia la lista /Annots de la página (puede ser un objeto aparte).
fn edit_annots(doc: &Document, up: &mut Update, page: usize, f: impl FnOnce(&mut Vec<Object>)) -> Result<()> {
    let pg = doc.page(page)?;
    let mut pd = pg.dict.clone();
    match pd.get(b"Annots").cloned() {
        Some(Object::Ref(r)) => {
            let mut list = doc.get(r)?.as_array().map(|a| a.to_vec()).unwrap_or_default();
            f(&mut list);
            up.set(r, Object::Array(list));
        }
        Some(Object::Array(mut list)) => {
            f(&mut list);
            pd.insert(b"Annots".to_vec(), Object::Array(list));
            up.set(pg.id, Object::Dict(pd));
        }
        _ => {
            let mut list = Vec::new();
            f(&mut list);
            pd.insert(b"Annots".to_vec(), Object::Array(list));
            up.set(pg.id, Object::Dict(pd));
        }
    }
    Ok(())
}

/// Añade la anotación a la lista /Annots de la página (dentro de `up`).
pub(crate) fn attach(doc: &Document, up: &mut Update, page: usize, annot: ObjRef) -> Result<()> {
    edit_annots(doc, up, page, |l| l.push(Object::Ref(annot)))
}

/// XObject de apariencia con caja `bbox` (coordenadas de la página).
pub(crate) fn appearance(bbox: [f64; 4], content: &[u8], resources: Dict) -> Object {
    let mut fd = Dict::new();
    fd.insert(b"Type".to_vec(), Object::Name(b"XObject".to_vec()));
    fd.insert(b"Subtype".to_vec(), Object::Name(b"Form".to_vec()));
    fd.insert(b"BBox".to_vec(), Object::Array(bbox.iter().map(|&v| real(v)).collect()));
    fd.insert(b"Resources".to_vec(), Object::Dict(resources));
    new_stream(Some(&fd), content)
}

pub(crate) fn base_annot(subtype: &[u8], rect: [f64; 4], rgb: [f32; 3], page_id: crate::object::ObjRef) -> Dict {
    let mut a = Dict::new();
    a.insert(b"Type".to_vec(), Object::Name(b"Annot".to_vec()));
    a.insert(b"Subtype".to_vec(), Object::Name(subtype.to_vec()));
    a.insert(b"Rect".to_vec(), Object::Array(rect.iter().map(|&v| real(v)).collect()));
    a.insert(b"C".to_vec(), Object::Array(rgb.iter().map(|&v| real(v as f64)).collect()));
    a.insert(b"F".to_vec(), Object::Int(4));
    a.insert(b"P".to_vec(), Object::Ref(page_id));
    a
}

/// Builds the bounding rect and appearance XObject stream for a FreeText annotation.
fn build_free_text_ap(
    x0: f64,
    y1: f64,
    max_w: f64,
    text: &str,
    size: f64,
    rgb: [f32; 3],
    bold: bool,
) -> ([f64; 4], Object) {
    let clean = text.replace('\r', "");
    let mut lines: Vec<String> = Vec::new();
    for para in clean.split('\n') {
        if para.is_empty() || crate::forms::text_width_b(para, size, bold) <= max_w {
            lines.push(para.to_string());
            continue;
        }
        let mut cur = String::new();
        for word in para.split_whitespace() {
            if cur.is_empty() {
                cur.push_str(word);
            } else {
                let candidate = format!("{cur} {word}");
                if crate::forms::text_width_b(&candidate, size, bold) <= max_w {
                    cur = candidate;
                } else {
                    lines.push(std::mem::take(&mut cur));
                    cur.push_str(word);
                }
            }
        }
        lines.push(cur);
    }
    let lead = size * 1.25;
    let w = lines
        .iter()
        .map(|l| crate::forms::text_width_b(l, size, bold))
        .fold(0.0f64, f64::max)
        + 4.0;
    let h = lead * lines.len().max(1) as f64 + 2.0;
    let rect = [x0, y1 - h, x0 + w, y1];
    let color = format!("{:.3} {:.3} {:.3}", rgb[0], rgb[1], rgb[2]);
    let mut c = Vec::new();
    c.extend_from_slice(format!("BT /Helv {size} Tf {color} rg\n").as_bytes());
    for (i, l) in lines.iter().enumerate() {
        let y = y1 - 1.0 - size * 0.9 - lead * i as f64;
        c.extend_from_slice(b"1 0 0 1 ");
        write_real(x0 + 2.0, &mut c);
        c.push(b' ');
        write_real(y, &mut c);
        c.extend_from_slice(b" Tm ");
        crate::writer::write_string(&crate::forms::win_ansi(l), &mut c);
        c.extend_from_slice(b" Tj\n");
    }
    c.extend_from_slice(b"ET\n");
    let mut helv = Dict::new();
    helv.insert(b"Type".to_vec(), Object::Name(b"Font".to_vec()));
    helv.insert(b"Subtype".to_vec(), Object::Name(b"Type1".to_vec()));
    let base: &[u8] = if bold { b"Helvetica-Bold" } else { b"Helvetica" };
    helv.insert(b"BaseFont".to_vec(), Object::Name(base.to_vec()));
    helv.insert(b"Encoding".to_vec(), Object::Name(b"WinAnsiEncoding".to_vec()));
    let mut fonts = Dict::new();
    fonts.insert(b"Helv".to_vec(), Object::Dict(helv));
    let mut res = Dict::new();
    res.insert(b"Font".to_vec(), Object::Dict(fonts));
    (rect, appearance(rect, &c, res))
}

/// El /DA pide Helvetica negrita (`/HeBo`, o un nombre con «Bold»).
pub fn da_is_bold(da: &str) -> bool {
    da.split_whitespace().any(|t| t == "/HeBo" || (t.starts_with('/') && t.contains("Bold")))
}

/// Parses font size and RGB color from a FreeText `/DA` string (e.g. `"/Helv 12 Tf 0.000 0.000 0.000 rg"`).
fn parse_free_text_da(da: &str) -> (f64, [f32; 3]) {
    let toks: Vec<&str> = da.split_whitespace().collect();
    let mut size = 12.0f64;
    let mut rgb = [0.0f32, 0.0, 0.0];
    for i in 0..toks.len() {
        if toks[i] == "Tf" && i >= 1 {
            if let Ok(v) = toks[i - 1].parse::<f64>() {
                if v.is_finite() && v > 1.0 && v < 200.0 {
                    size = v;
                }
            }
        } else if toks[i] == "rg" && i >= 3 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                toks[i - 3].parse::<f32>(),
                toks[i - 2].parse::<f32>(),
                toks[i - 1].parse::<f32>(),
            ) {
                rgb = [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)];
            }
        }
    }
    (size, rgb)
}

/// Writes free text onto a page (`at` is top-left corner, `size` in points).
pub fn add_free_text(doc: &Document, page: usize, at: Pt, text: &str, size: f64, rgb: [f32; 3]) -> Result<Vec<u8>> {
    add_free_text_styled(doc, page, at, text, size, rgb, false)
}

/// Como [`add_free_text`], en negrita si `bold` (queda como «/HeBo» en su /DA).
pub fn add_free_text_styled(doc: &Document, page: usize, at: Pt, text: &str, size: f64, rgb: [f32; 3], bold: bool) -> Result<Vec<u8>> {
    if text.trim().is_empty() {
        return Err(Error::invalid("no hay texto"));
    }
    if doc.is_encrypted() {
        return Err(Error::Unsupported("modificar PDFs cifrados (todavía)".into()));
    }
    let pg = doc.page(page)?;
    let max_w = (pg.crop_box.x1 - at.x as f64 - 12.0).max(120.0);
    let (rect, ap_obj) = build_free_text_ap(at.x as f64, at.y as f64, max_w, text, size, rgb, bold);
    let color = format!("{:.3} {:.3} {:.3}", rgb[0], rgb[1], rgb[2]);

    let mut up = Update::new(doc);
    let ap = up.add(ap_obj);
    let mut a = base_annot(b"FreeText", rect, rgb, pg.id);
    a.insert(b"Contents".to_vec(), Object::String(crate::forms::pdf_text(text)));
    let font = if bold { "HeBo" } else { "Helv" };
    a.insert(b"DA".to_vec(), Object::String(format!("/{font} {size} Tf {color} rg").into_bytes()));
    a.insert(b"IT".to_vec(), Object::Name(b"FreeTextTypeWriter".to_vec()));
    let mut bs = Dict::new();
    bs.insert(b"W".to_vec(), Object::Int(0));
    a.insert(b"BS".to_vec(), Object::Dict(bs));
    let mut apd = Dict::new();
    apd.insert(b"N".to_vec(), Object::Ref(ap));
    a.insert(b"AP".to_vec(), Object::Dict(apd));
    let annot = up.add(Object::Dict(a));
    attach(doc, &mut up, page, annot)?;
    up.apply(doc)
}

/// Firma (o cualquier dibujo a mano): trazos en coordenadas de la página,
/// como anotación de tinta con su apariencia.
pub fn add_ink(doc: &Document, page: usize, strokes: &[Vec<Pt>], width: f64, rgb: [f32; 3]) -> Result<Vec<u8>> {
    ink(doc, page, strokes, width, rgb, false)
}

/// Subrayador a mano alzada: tinta ancha que se mezcla con la página en
/// modo Multiplicar, como un rotulador fluorescente (el texto de debajo se
/// sigue leyendo y donde el trazo se cruza consigo mismo no se oscurece).
pub fn add_highlighter(doc: &Document, page: usize, strokes: &[Vec<Pt>], width: f64, rgb: [f32; 3]) -> Result<Vec<u8>> {
    ink(doc, page, strokes, width, rgb, true)
}

fn ink(doc: &Document, page: usize, strokes: &[Vec<Pt>], width: f64, rgb: [f32; 3], highlighter: bool) -> Result<Vec<u8>> {
    let strokes: Vec<&Vec<Pt>> = strokes.iter().filter(|s| !s.is_empty()).collect();
    if strokes.is_empty() {
        return Err(Error::invalid("no hay nada dibujado"));
    }
    if doc.is_encrypted() {
        return Err(Error::Unsupported("modificar PDFs cifrados (todavía)".into()));
    }
    let pg = doc.page(page)?;
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for s in &strokes {
        for p in s.iter() {
            x0 = x0.min(p.x as f64);
            y0 = y0.min(p.y as f64);
            x1 = x1.max(p.x as f64);
            y1 = y1.max(p.y as f64);
        }
    }
    let m = width;
    let rect = [x0 - m, y0 - m, x1 + m, y1 + m];
    let mut c = Vec::new();
    let mut res = Dict::new();
    if highlighter {
        c.extend_from_slice(b"/GS0 gs ");
        let mut gs = Dict::new();
        gs.insert(b"BM".to_vec(), Object::Name(b"Multiply".to_vec()));
        let mut gss = Dict::new();
        gss.insert(b"GS0".to_vec(), Object::Dict(gs));
        res.insert(b"ExtGState".to_vec(), Object::Dict(gss));
    }
    c.extend_from_slice(format!("{:.3} {:.3} {:.3} RG ", rgb[0], rgb[1], rgb[2]).as_bytes());
    write_real(width, &mut c);
    c.extend_from_slice(b" w 1 J 1 j\n");
    for s in &strokes {
        for (i, p) in s.iter().enumerate() {
            write_real(p.x as f64, &mut c);
            c.push(b' ');
            write_real(p.y as f64, &mut c);
            c.extend_from_slice(if i == 0 { b" m\n" } else { b" l\n" });
        }
        if s.len() == 1 {
            // Un punto suelto: un trazo mínimo para que se vea.
            write_real(s[0].x as f64 + 0.01, &mut c);
            c.push(b' ');
            write_real(s[0].y as f64, &mut c);
            c.extend_from_slice(b" l\n");
        }
        c.extend_from_slice(b"S\n");
    }
    let mut up = Update::new(doc);
    let ap = up.add(appearance(rect, &c, res));
    let mut a = base_annot(b"Ink", rect, rgb, pg.id);
    if highlighter {
        a.insert(b"Subj".to_vec(), Object::String(b"Subrayador".to_vec()));
    }
    a.insert(
        b"InkList".to_vec(),
        Object::Array(
            strokes
                .iter()
                .map(|s| Object::Array(s.iter().flat_map(|p| [real(p.x as f64), real(p.y as f64)]).collect()))
                .collect(),
        ),
    );
    let mut bs = Dict::new();
    bs.insert(b"W".to_vec(), Object::Real(width));
    a.insert(b"BS".to_vec(), Object::Dict(bs));
    let mut apd = Dict::new();
    apd.insert(b"N".to_vec(), Object::Ref(ap));
    a.insert(b"AP".to_vec(), Object::Dict(apd));
    let annot = up.add(Object::Dict(a));
    attach(doc, &mut up, page, annot)?;
    up.apply(doc)
}

/// Nota adhesiva: un icono de bocadillo en `at` (esquina superior izquierda)
/// con el comentario `text`.
pub fn add_note(doc: &Document, page: usize, at: Pt, text: &str, rgb: [f32; 3]) -> Result<Vec<u8>> {
    writable(doc)?;
    let pg = doc.page(page)?;
    let (x, y) = (at.x as f64, at.y as f64);
    let s = NOTE_SIZE;
    let rect = [x, y - s, x + s, y];
    let k = s / 20.0;
    let mut c = Vec::new();
    rgb_op(&mut c, rgb, b"rg");
    c.extend_from_slice(b"0.25 0.25 0.25 RG ");
    write_real(0.8 * k, &mut c);
    c.extend_from_slice(b" w 1 j\n");
    // Bocadillo con colita.
    for (i, (px, py)) in [(1.0, 1.0), (19.0, 1.0), (19.0, 14.5), (9.5, 14.5), (5.0, 19.0), (5.5, 14.5), (1.0, 14.5)]
        .iter()
        .enumerate()
    {
        pt_op(&mut c, x + px * k, y - py * k, if i == 0 { b"m" } else { b"l" });
    }
    c.extend_from_slice(b"h B\n");
    // Tres líneas de "texto".
    c.extend_from_slice(b"0.2 0.2 0.2 RG ");
    write_real(1.1 * k, &mut c);
    c.extend_from_slice(b" w 1 J\n");
    for (ly, lx1) in [(4.6, 16.0), (7.8, 16.0), (11.0, 12.0)] {
        pt_op(&mut c, x + 4.0 * k, y - ly * k, b"m");
        pt_op(&mut c, x + lx1 * k, y - ly * k, b"l");
    }
    c.extend_from_slice(b"S\n");

    let mut up = Update::new(doc);
    let ap = up.add(appearance(rect, &c, Dict::new()));
    let mut a = base_annot(b"Text", rect, rgb, pg.id);
    a.insert(b"Contents".to_vec(), Object::String(crate::forms::pdf_text(text)));
    a.insert(b"Name".to_vec(), Object::Name(b"Comment".to_vec()));
    a.insert(b"Open".to_vec(), Object::Bool(false));
    set_ap(&mut a, ap);
    let annot = up.add(Object::Dict(a));
    attach(doc, &mut up, page, annot)?;
    up.apply(doc)
}

/// Lado del icono de las notas, en puntos.
pub const NOTE_SIZE: f64 = 20.0;

/// Formas que se pueden dibujar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Rect,
    Ellipse,
    Line,
    Arrow,
}

/// Puntas de flecha: los dos extremos de las "alas" que llegan a `b` desde `a`.
pub fn arrow_head(a: (f64, f64), b: (f64, f64), width: f64) -> [(f64, f64); 2] {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l = (dx * dx + dy * dy).sqrt().max(1e-6);
    let (ux, uy) = (dx / l, dy / l);
    let len = (width * 4.0).max(7.0).min(l * 0.6);
    let (s, c) = (0.45f64.sin(), 0.45f64.cos());
    let w1 = (ux * c - uy * s, ux * s + uy * c);
    let w2 = (ux * c + uy * s, -ux * s + uy * c);
    [(b.0 - w1.0 * len, b.1 - w1.1 * len), (b.0 - w2.0 * len, b.1 - w2.1 * len)]
}

/// Dibuja una forma entre `a` y `b` (esquinas opuestas, o extremos de la
/// línea) con trazo de grosor `width` y relleno opcional.
#[allow(clippy::too_many_arguments)]
pub fn add_shape(
    doc: &Document,
    page: usize,
    kind: Shape,
    a: Pt,
    b: Pt,
    width: f64,
    rgb: [f32; 3],
    fill: Option<[f32; 3]>,
) -> Result<Vec<u8>> {
    writable(doc)?;
    let pg = doc.page(page)?;
    let (ax, ay, bx, by) = (a.x as f64, a.y as f64, b.x as f64, b.y as f64);
    let w = width.max(0.1);
    let mut c = Vec::new();
    rgb_op(&mut c, rgb, b"RG");
    write_real(w, &mut c);
    c.extend_from_slice(b" w 1 J 1 j\n");
    let mut up = Update::new(doc);
    let mut bs = Dict::new();
    bs.insert(b"W".to_vec(), real(w));
    let annot = match kind {
        Shape::Rect | Shape::Ellipse => {
            let (x0, x1) = (ax.min(bx), ax.max(bx));
            let (y0, y1) = (ay.min(by), ay.max(by));
            if x1 - x0 < 1.0 || y1 - y0 < 1.0 {
                return Err(Error::invalid("la forma es demasiado pequeña"));
            }
            let c = box_shape(kind == Shape::Ellipse, [x0, y0, x1, y1], Some((rgb, w)), fill);
            let m = w / 2.0;
            let rect = [x0 - m, y0 - m, x1 + m, y1 + m];
            let ap = up.add(appearance(rect, &c, Dict::new()));
            let sub: &[u8] = if kind == Shape::Rect { b"Square" } else { b"Circle" };
            let mut d = base_annot(sub, rect, rgb, pg.id);
            if let Some(f) = fill {
                d.insert(b"IC".to_vec(), Object::Array(f.iter().map(|&v| real(v as f64)).collect()));
            }
            d.insert(b"BS".to_vec(), Object::Dict(bs));
            set_ap(&mut d, ap);
            up.add(Object::Dict(d))
        }
        Shape::Line | Shape::Arrow => {
            if (bx - ax).hypot(by - ay) < 1.0 {
                return Err(Error::invalid("la línea es demasiado corta"));
            }
            pt_op(&mut c, ax, ay, b"m");
            pt_op(&mut c, bx, by, b"l");
            let mut pts = vec![(ax, ay), (bx, by)];
            if kind == Shape::Arrow {
                let [w1, w2] = arrow_head((ax, ay), (bx, by), w);
                pt_op(&mut c, w1.0, w1.1, b"m");
                pt_op(&mut c, bx, by, b"l");
                pt_op(&mut c, w2.0, w2.1, b"l");
                pts.extend([w1, w2]);
            }
            c.extend_from_slice(b"S\n");
            let m = w;
            let rect = [
                pts.iter().map(|p| p.0).fold(f64::MAX, f64::min) - m,
                pts.iter().map(|p| p.1).fold(f64::MAX, f64::min) - m,
                pts.iter().map(|p| p.0).fold(f64::MIN, f64::max) + m,
                pts.iter().map(|p| p.1).fold(f64::MIN, f64::max) + m,
            ];
            let ap = up.add(appearance(rect, &c, Dict::new()));
            let mut d = base_annot(b"Line", rect, rgb, pg.id);
            d.insert(b"L".to_vec(), Object::Array(vec![real(ax), real(ay), real(bx), real(by)]));
            let end: &[u8] = if kind == Shape::Arrow { b"OpenArrow" } else { b"None" };
            d.insert(
                b"LE".to_vec(),
                Object::Array(vec![Object::Name(b"None".to_vec()), Object::Name(end.to_vec())]),
            );
            d.insert(b"BS".to_vec(), Object::Dict(bs));
            set_ap(&mut d, ap);
            up.add(Object::Dict(d))
        }
    };
    attach(doc, &mut up, page, annot)?;
    up.apply(doc)
}

/// Una anotación de la página, tal como la ve el usuario.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotInfo {
    pub id: ObjRef,
    /// "Highlight", "Text", "Ink", "Square"...
    pub subtype: String,
    /// Caja en coordenadas de la página (x0, y0, x1, y1), normalizada.
    pub rect: [f64; 4],
    /// Comentario (/Contents).
    pub contents: String,
    /// Autor (/T).
    pub author: String,
    /// Asunto (/Subj): "Tapar" en nuestros rectángulos para tapar.
    pub subject: String,
    pub color: Option<[f32; 3]>,
    pub hidden: bool,
}

impl AnnotInfo {
    /// Las que el usuario puede seleccionar, mover y borrar (no enlaces,
    /// campos de formulario ni ventanas emergentes).
    pub fn is_markup(&self) -> bool {
        !matches!(self.subtype.as_str(), "Link" | "Widget" | "Popup")
    }

    /// Whether the annotation can be resized by dragging its bounding handles
    /// (rectangles, ellipses, ink/signatures, and image stamps).
    pub fn resizable(&self) -> bool {
        matches!(self.subtype.as_str(), "Square" | "Circle" | "Ink" | "Stamp")
    }

    /// Rectángulo para tapar.
    pub fn is_cover(&self) -> bool {
        self.subtype == "Square" && self.subject == COVER_SUBJECT
    }
}

/// Anotaciones de la página (sin las ventanas emergentes).
pub fn list(doc: &Document, page: usize) -> Result<Vec<AnnotInfo>> {
    let pg = doc.page(page)?;
    let Some(annots) = pg.dict.get(b"Annots") else { return Ok(Vec::new()) };
    let annots = doc.resolve(annots)?;
    let Some(arr) = annots.as_array() else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for o in arr {
        let Some(id) = o.as_objref() else { continue };
        let Ok(obj) = doc.get(id) else { continue };
        let Some(d) = obj.as_dict() else { continue };
        let subtype = String::from_utf8_lossy(d.get_name(b"Subtype").unwrap_or(b"")).into_owned();
        if subtype == "Popup" {
            continue;
        }
        let nums = |key: &[u8]| -> Vec<f64> {
            d.get(key)
                .and_then(|o| doc.resolve(o).ok())
                .and_then(|r| r.as_array().map(|a| a.iter().filter_map(|v| v.as_f64()).collect()))
                .unwrap_or_default()
        };
        let r = nums(b"Rect");
        if r.len() < 4 {
            continue;
        }
        let rect = [r[0].min(r[2]), r[1].min(r[3]), r[0].max(r[2]), r[1].max(r[3])];
        let s = |key: &[u8]| d.get(key).and_then(|o| o.as_string()).map(text_string).unwrap_or_default();
        let col = nums(b"C");
        let color = match col.len() {
            3 => Some([col[0] as f32, col[1] as f32, col[2] as f32]),
            1 => Some([col[0] as f32; 3]),
            4 => {
                let k = 1.0 - col[3];
                Some([((1.0 - col[0]) * k) as f32, ((1.0 - col[1]) * k) as f32, ((1.0 - col[2]) * k) as f32])
            }
            _ => None,
        };
        out.push(AnnotInfo {
            id,
            subtype,
            rect,
            contents: s(b"Contents"),
            author: s(b"T"),
            subject: s(b"Subj"),
            color,
            hidden: d.get_int(b"F").unwrap_or(0) & 2 != 0,
        });
    }
    Ok(out)
}

/// Quita una anotación de la página (y su ventana emergente).
pub fn delete(doc: &Document, page: usize, id: ObjRef) -> Result<Vec<u8>> {
    writable(doc)?;
    let popup = doc.get(id)?.as_dict().and_then(|d| d.get(b"Popup")).and_then(|o| o.as_objref());
    let mut found = false;
    let mut up = Update::new(doc);
    edit_annots(doc, &mut up, page, |l| {
        let n = l.len();
        l.retain(|o| {
            let r = o.as_objref();
            r != Some(id) && (popup.is_none() || r != popup)
        });
        found = l.len() != n;
    })?;
    if !found {
        return Err(Error::invalid("esa anotación no está en la página"));
    }
    up.apply(doc)
}

/// Suma (dx, dy) a las coordenadas de un array de números (x, y, x, y...).
fn shift_array(o: &Object, dx: f64, dy: f64) -> Option<Object> {
    let a = o.as_array()?;
    let mut out = Vec::with_capacity(a.len());
    for (i, v) in a.iter().enumerate() {
        match v {
            Object::Array(_) => out.push(shift_array(v, dx, dy)?),
            _ => {
                let n = v.as_f64()?;
                out.push(real(n + if i % 2 == 0 { dx } else { dy }));
            }
        }
    }
    Some(Object::Array(out))
}

/// Mueve una anotación (dx, dy) puntos. La apariencia se coloca sola sobre
/// la nueva caja; las coordenadas propias (QuadPoints, InkList, L...) se
/// mueven también para que otros programas la vean igual.
pub fn translate(doc: &Document, id: ObjRef, dx: f64, dy: f64) -> Result<Vec<u8>> {
    writable(doc)?;
    let obj = doc.get(id)?;
    let mut d = obj.as_dict().cloned().ok_or_else(|| Error::invalid("no es una anotación"))?;
    for key in [&b"Rect"[..], b"QuadPoints", b"InkList", b"L", b"Vertices", b"CL"] {
        if let Some(o) = d.get(key).cloned() {
            let o = doc.resolve(&o).map(|r| (*r).clone()).unwrap_or(o);
            if let Some(n) = shift_array(&o, dx, dy) {
                d.insert(key.to_vec(), n);
            }
        }
    }
    let mut up = Update::new(doc);
    if let Some(p) = d.get(b"Popup").and_then(|o| o.as_objref()) {
        if let Some(mut pd) = doc.get(p).ok().and_then(|o| o.as_dict().cloned()) {
            if let Some(n) = pd.get(b"Rect").and_then(|o| shift_array(o, dx, dy)) {
                pd.insert(b"Rect".to_vec(), n);
                up.set(p, Object::Dict(pd));
            }
        }
    }
    up.set(id, Object::Dict(d));
    up.apply(doc)
}

/// Tamaño de letra y negrita de una caja de texto (`FreeText`), leídos de su /DA.
pub fn free_text_style(doc: &Document, id: ObjRef) -> Option<(f64, bool)> {
    let obj = doc.get(id).ok()?;
    let d = obj.as_dict()?;
    let da = d
        .get(b"DA")
        .and_then(|o| doc.resolve(o).ok())
        .and_then(|o| o.as_string().map(|b| String::from_utf8_lossy(b).into_owned()))
        .unwrap_or_default();
    Some((parse_free_text_da(&da).0, da_is_bold(&da)))
}

/// Updates an annotation's `/Contents` (and regenerates `/AP` + `/Rect` for `FreeText` boxes).
pub fn set_contents(doc: &Document, id: ObjRef, text: &str) -> Result<Vec<u8>> {
    set_contents_styled(doc, id, text, None)
}

/// Como [`set_contents`]; en una caja de texto, `style` = (tamaño, negrita)
/// nuevos (`None`: los que ya tenía).
pub fn set_contents_styled(doc: &Document, id: ObjRef, text: &str, style: Option<(f64, bool)>) -> Result<Vec<u8>> {
    writable(doc)?;
    let obj = doc.get(id)?;
    let mut d = obj.as_dict().cloned().ok_or_else(|| Error::invalid("no es una anotación"))?;
    let mut up = Update::new(doc);
    d.insert(b"Contents".to_vec(), Object::String(crate::forms::pdf_text(text)));
    if d.get_name(b"Subtype") == Some(b"FreeText") {
        let old_rect = d.get(b"Rect").and_then(|o| doc.resolve(o).ok()).and_then(|o| {
            let a = o.as_array()?;
            if a.len() == 4 {
                Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?, a[3].as_f64()?])
            } else {
                None
            }
        });
        if let Some(old_rect) = old_rect {
            let da_str = d
                .get(b"DA")
                .and_then(|o| doc.resolve(o).ok())
                .and_then(|o| o.as_string().map(|b| String::from_utf8_lossy(b).into_owned()))
                .unwrap_or_default();
            let (mut size, rgb) = parse_free_text_da(&da_str);
            let mut bold = da_is_bold(&da_str);
            if let Some((s, b)) = style {
                size = s;
                bold = b;
                let font = if bold { "HeBo" } else { "Helv" };
                let da = format!("/{font} {size} Tf {:.3} {:.3} {:.3} rg", rgb[0], rgb[1], rgb[2]);
                d.insert(b"DA".to_vec(), Object::String(da.into_bytes()));
            }
            let x0 = old_rect[0].min(old_rect[2]);
            let y1 = old_rect[1].max(old_rect[3]);
            let max_w = (old_rect[2] - old_rect[0]).abs().max(420.0);
            let (new_rect, ap_obj) = build_free_text_ap(x0, y1, max_w, text, size, rgb, bold);
            let ap = up.add(ap_obj);
            d.insert(b"Rect".to_vec(), Object::Array(new_rect.iter().map(|&v| real(v)).collect()));
            set_ap(&mut d, ap);
        }
    }
    up.set(id, Object::Dict(d));
    up.apply(doc)
}

/// Contenido de un rectángulo o una elipse dentro de la caja `b`
/// (x0, y0, x1, y1): trazo opcional (color y grosor, centrado en el borde) y
/// relleno opcional.
fn box_shape(ellipse: bool, b: [f64; 4], stroke: Option<([f32; 3], f64)>, fill: Option<[f32; 3]>) -> Vec<u8> {
    let [x0, y0, x1, y1] = b;
    let mut c = Vec::new();
    if let Some((rgb, w)) = stroke {
        rgb_op(&mut c, rgb, b"RG");
        write_real(w, &mut c);
        c.extend_from_slice(b" w 1 J 1 j\n");
    }
    if let Some(f) = fill {
        rgb_op(&mut c, f, b"rg");
    }
    if !ellipse {
        write_real(x0, &mut c);
        c.push(b' ');
        write_real(y0, &mut c);
        c.push(b' ');
        write_real(x1 - x0, &mut c);
        c.push(b' ');
        write_real(y1 - y0, &mut c);
        c.extend_from_slice(b" re\n");
    } else {
        // Elipse con cuatro curvas de Bézier.
        let (cx, cy, rx, ry) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, (x1 - x0) / 2.0, (y1 - y0) / 2.0);
        let k = 0.552_284_75;
        pt_op(&mut c, cx + rx, cy, b"m");
        for (p1, p2, p3) in [
            ((cx + rx, cy + ry * k), (cx + rx * k, cy + ry), (cx, cy + ry)),
            ((cx - rx * k, cy + ry), (cx - rx, cy + ry * k), (cx - rx, cy)),
            ((cx - rx, cy - ry * k), (cx - rx * k, cy - ry), (cx, cy - ry)),
            ((cx + rx * k, cy - ry), (cx + rx, cy - ry * k), (cx + rx, cy)),
        ] {
            for (x, y) in [p1, p2, p3] {
                write_real(x, &mut c);
                c.push(b' ');
                write_real(y, &mut c);
                c.push(b' ');
            }
            c.extend_from_slice(b"c\n");
        }
        c.extend_from_slice(b"h\n");
    }
    c.extend_from_slice(match (stroke.is_some(), fill.is_some()) {
        (true, true) => b"B\n",
        (true, false) => b"S\n",
        (false, true) => b"f\n",
        (false, false) => b"n\n",
    });
    c
}

/// Decoded raster image (PNG or JPEG) ready for preview and embedding into a PDF.
#[derive(Clone, Debug)]
pub struct ImageData {
    pub width: u32,
    pub height: u32,
    /// Tight row-major RGBA pixels (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
    /// Original JPEG bytes when the input is an RGB JPEG (embedded directly with
    /// `/DCTDecode` without re-encoding).
    pub raw_jpeg: Option<Vec<u8>>,
}

/// Decodes a PNG or JPEG image from raw file bytes into `ImageData`.
pub fn decode_image(bytes: &[u8]) -> Result<ImageData> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        decode_png(bytes)
    } else if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        decode_jpeg(bytes)
    } else {
        Err(Error::Unsupported("only PNG and JPEG images are supported".into()))
    }
}

fn decode_jpeg(bytes: &[u8]) -> Result<ImageData> {
    let mut dec = zune_jpeg::JpegDecoder::new(bytes);
    dec.decode_headers()
        .map_err(|e| Error::invalid(format!("invalid JPEG: {e:?}")))?;
    let (w, h) = dec
        .dimensions()
        .ok_or_else(|| Error::invalid("JPEG missing dimensions"))?;
    let cs = dec.get_output_colorspace();
    let pixels = dec
        .decode()
        .map_err(|e| Error::invalid(format!("JPEG decode error: {e:?}")))?;
    let count = w * h;
    let mut rgba = Vec::with_capacity(count * 4);
    let mut can_embed_raw = false;
    match cs {
        Some(zune_jpeg::zune_core::colorspace::ColorSpace::RGB) if pixels.len() >= count * 3 => {
            can_embed_raw = true;
            for c in pixels[..count * 3].chunks_exact(3) {
                rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
        Some(zune_jpeg::zune_core::colorspace::ColorSpace::Luma) if pixels.len() >= count => {
            for &g in &pixels[..count] {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        Some(zune_jpeg::zune_core::colorspace::ColorSpace::RGBA) if pixels.len() >= count * 4 => {
            rgba.extend_from_slice(&pixels[..count * 4]);
        }
        _ if pixels.len() >= count * 4 => {
            // CMYK fallback conversion to RGB.
            for c in pixels[..count * 4].chunks_exact(4) {
                let k = c[3] as u32;
                let r = ((255 - c[0] as u32) * (255 - k) / 255) as u8;
                let g = ((255 - c[1] as u32) * (255 - k) / 255) as u8;
                let b = ((255 - c[2] as u32) * (255 - k) / 255) as u8;
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        _ => return Err(Error::invalid("unsupported JPEG pixel format")),
    }
    Ok(ImageData {
        width: w as u32,
        height: h as u32,
        rgba,
        raw_jpeg: can_embed_raw.then(|| bytes.to_vec()),
    })
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (a, b, c) = (a as i32, b as i32, c as i32);
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

fn decode_png(bytes: &[u8]) -> Result<ImageData> {
    use std::io::Read;
    let mut pos = 8usize;
    let (mut w, mut h) = (0u32, 0u32);
    let (mut bit_depth, mut color_type, mut interlace) = (0u8, 0u8, 0u8);
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat: Vec<u8> = Vec::new();
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start.saturating_add(len);
        if data_end + 4 > bytes.len() {
            break;
        }
        let chunk = &bytes[data_start..data_end];
        match kind {
            b"IHDR" if chunk.len() >= 13 => {
                w = u32::from_be_bytes(chunk[0..4].try_into().unwrap());
                h = u32::from_be_bytes(chunk[4..8].try_into().unwrap());
                bit_depth = chunk[8];
                color_type = chunk[9];
                interlace = chunk[12];
            }
            b"PLTE" => {
                for rgb in chunk.chunks_exact(3) {
                    palette.push([rgb[0], rgb[1], rgb[2]]);
                }
            }
            b"tRNS" => trns.extend_from_slice(chunk),
            b"IDAT" => idat.extend_from_slice(chunk),
            b"IEND" => break,
            _ => {}
        }
        pos = data_end + 4;
    }
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        return Err(Error::invalid("invalid PNG dimensions"));
    }
    if interlace != 0 {
        return Err(Error::Unsupported("interlaced PNG images are not supported yet".into()));
    }
    if !matches!(bit_depth, 8 | 16) || (color_type == 3 && bit_depth != 8) {
        return Err(Error::Unsupported(format!(
            "unsupported PNG bit depth {bit_depth} / color type {color_type}"
        )));
    }
    let samples_per_px: usize = match color_type {
        0 => 1, // Gray
        2 => 3, // RGB
        3 => 1, // Indexed
        4 => 2, // Gray + Alpha
        6 => 4, // RGBA
        _ => return Err(Error::Unsupported(format!("unsupported PNG color type {color_type}"))),
    };
    let bpp = samples_per_px * (bit_depth as usize / 8);
    let stride = w as usize * bpp;
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(idat.as_slice())
        .read_to_end(&mut raw)
        .map_err(|e| Error::invalid(format!("PNG inflate error: {e}")))?;
    if raw.len() < h as usize * (stride + 1) {
        return Err(Error::invalid("truncated PNG image data"));
    }
    let mut prev = vec![0u8; stride];
    let mut cur = vec![0u8; stride];
    let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
    let trns_gray = (color_type == 0 && trns.len() >= 2).then(|| {
        if bit_depth == 16 { trns[0] } else { trns[1] }
    });
    let trns_rgb = (color_type == 2 && trns.len() >= 6).then(|| {
        if bit_depth == 16 { [trns[0], trns[2], trns[4]] } else { [trns[1], trns[3], trns[5]] }
    });

    for y in 0..h as usize {
        let row_in = &raw[y * (stride + 1)..(y + 1) * (stride + 1)];
        let filter = row_in[0];
        let src = &row_in[1..];
        for i in 0..stride {
            let a = if i >= bpp { cur[i - bpp] } else { 0 };
            let b = prev[i];
            let c = if i >= bpp { prev[i - bpp] } else { 0 };
            cur[i] = match filter {
                0 => src[i],
                1 => src[i].wrapping_add(a),
                2 => src[i].wrapping_add(b),
                3 => src[i].wrapping_add(((a as u16 + b as u16) >> 1) as u8),
                4 => src[i].wrapping_add(paeth(a, b, c)),
                _ => return Err(Error::invalid(format!("invalid PNG filter {filter}"))),
            };
        }
        let step = bit_depth as usize / 8;
        for x in 0..w as usize {
            let o = x * bpp;
            match color_type {
                0 => {
                    let g = cur[o];
                    let a = if trns_gray == Some(g) { 0 } else { 255 };
                    rgba.extend_from_slice(&[g, g, g, a]);
                }
                2 => {
                    let rgb = [cur[o], cur[o + step], cur[o + 2 * step]];
                    let a = if trns_rgb == Some(rgb) { 0 } else { 255 };
                    rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], a]);
                }
                3 => {
                    let idx = cur[o] as usize;
                    let rgb = palette.get(idx).copied().unwrap_or([0, 0, 0]);
                    let a = trns.get(idx).copied().unwrap_or(255);
                    rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], a]);
                }
                4 => {
                    let g = cur[o];
                    let a = cur[o + step];
                    rgba.extend_from_slice(&[g, g, g, a]);
                }
                6 => {
                    rgba.extend_from_slice(&[cur[o], cur[o + step], cur[o + 2 * step], cur[o + 3 * step]]);
                }
                _ => {}
            }
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    Ok(ImageData {
        width: w,
        height: h,
        rgba,
        raw_jpeg: None,
    })
}

/// Inserts a PNG or JPEG image as a movable, resizable `/Stamp` annotation on
/// `page` inside `rect` (PDF page coordinates `[x0, y0, x1, y1]`). Preserves
/// alpha transparency via a `/SMask` stream for PNG images.
pub fn add_image(doc: &Document, page: usize, rect: [f64; 4], img: &ImageData) -> Result<Vec<u8>> {
    writable(doc)?;
    if img.width == 0 || img.height == 0 {
        return Err(Error::invalid("empty image"));
    }
    let pg = doc.page(page)?;
    let rect = [rect[0].min(rect[2]), rect[1].min(rect[3]), rect[0].max(rect[2]), rect[1].max(rect[3])];
    if rect[2] - rect[0] < 4.0 || rect[3] - rect[1] < 4.0 {
        return Err(Error::invalid("image rectangle too small"));
    }
    let mut up = Update::new(doc);

    let img_ref = if let Some(jpg) = &img.raw_jpeg {
        let mut d = Dict::new();
        d.insert(b"Type".to_vec(), Object::Name(b"XObject".to_vec()));
        d.insert(b"Subtype".to_vec(), Object::Name(b"Image".to_vec()));
        d.insert(b"Width".to_vec(), Object::Int(img.width as i64));
        d.insert(b"Height".to_vec(), Object::Int(img.height as i64));
        d.insert(b"ColorSpace".to_vec(), Object::Name(b"DeviceRGB".to_vec()));
        d.insert(b"BitsPerComponent".to_vec(), Object::Int(8));
        d.insert(b"Filter".to_vec(), Object::Name(b"DCTDecode".to_vec()));
        d.insert(b"Length".to_vec(), Object::Int(jpg.len() as i64));
        up.add(Object::Stream(crate::object::Stream {
            dict: d,
            data: crate::object::StreamData::Owned(jpg.clone().into()),
            owner: None,
        }))
    } else {
        let px_count = (img.width as usize) * (img.height as usize);
        if img.rgba.len() < px_count * 4 {
            return Err(Error::invalid("truncated RGBA buffer"));
        }
        let mut rgb = Vec::with_capacity(px_count * 3);
        let mut alpha = Vec::with_capacity(px_count);
        let mut has_alpha = false;
        for px in img.rgba[..px_count * 4].chunks_exact(4) {
            rgb.extend_from_slice(&px[..3]);
            alpha.push(px[3]);
            if px[3] < 255 {
                has_alpha = true;
            }
        }
        let smask_ref = if has_alpha {
            let mut sd = Dict::new();
            sd.insert(b"Type".to_vec(), Object::Name(b"XObject".to_vec()));
            sd.insert(b"Subtype".to_vec(), Object::Name(b"Image".to_vec()));
            sd.insert(b"Width".to_vec(), Object::Int(img.width as i64));
            sd.insert(b"Height".to_vec(), Object::Int(img.height as i64));
            sd.insert(b"ColorSpace".to_vec(), Object::Name(b"DeviceGray".to_vec()));
            sd.insert(b"BitsPerComponent".to_vec(), Object::Int(8));
            Some(up.add(new_stream(Some(&sd), &alpha)))
        } else {
            None
        };
        let mut d = Dict::new();
        d.insert(b"Type".to_vec(), Object::Name(b"XObject".to_vec()));
        d.insert(b"Subtype".to_vec(), Object::Name(b"Image".to_vec()));
        d.insert(b"Width".to_vec(), Object::Int(img.width as i64));
        d.insert(b"Height".to_vec(), Object::Int(img.height as i64));
        d.insert(b"ColorSpace".to_vec(), Object::Name(b"DeviceRGB".to_vec()));
        d.insert(b"BitsPerComponent".to_vec(), Object::Int(8));
        if let Some(sm) = smask_ref {
            d.insert(b"SMask".to_vec(), Object::Ref(sm));
        }
        up.add(new_stream(Some(&d), &rgb))
    };

    // Unit-square Form XObject (/BBox [0 0 1 1]) so PDF viewers automatically map
    // the image to any moved or resized /Rect without re-encoding.
    let mut xobjs = Dict::new();
    xobjs.insert(b"Im0".to_vec(), Object::Ref(img_ref));
    let mut res = Dict::new();
    res.insert(b"XObject".to_vec(), Object::Dict(xobjs));
    let ap = up.add(appearance([0.0, 0.0, 1.0, 1.0], b"q 1 0 0 1 0 0 cm /Im0 Do Q\n", res));

    let mut a = base_annot(b"Stamp", rect, [1.0, 1.0, 1.0], pg.id);
    a.insert(b"Name".to_vec(), Object::Name(b"Draft".to_vec()));
    a.insert(b"Subj".to_vec(), Object::String(b"Image".to_vec()));
    set_ap(&mut a, ap);
    let annot = up.add(Object::Dict(a));
    attach(doc, &mut up, page, annot)?;
    up.apply(doc)
}

/// Asunto (/Subj) de los rectángulos para tapar.
pub const COVER_SUBJECT: &str = "Tapar";

/// Rectángulo opaco sin borde para tapar algo de la página (del color
/// `rgb`, normalmente blanco). Ojo: tapa a la vista, pero lo de debajo
/// sigue en el PDF (se puede seleccionar, buscar o destapar).
pub fn add_cover(doc: &Document, page: usize, a: Pt, b: Pt, rgb: [f32; 3]) -> Result<Vec<u8>> {
    writable(doc)?;
    let pg = doc.page(page)?;
    let (x0, x1) = ((a.x.min(b.x)) as f64, (a.x.max(b.x)) as f64);
    let (y0, y1) = ((a.y.min(b.y)) as f64, (a.y.max(b.y)) as f64);
    if x1 - x0 < 1.0 || y1 - y0 < 1.0 {
        return Err(Error::invalid("el rectángulo es demasiado pequeño"));
    }
    let rect = [x0, y0, x1, y1];
    let c = box_shape(false, rect, None, Some(rgb));
    let mut up = Update::new(doc);
    let ap = up.add(appearance(rect, &c, Dict::new()));
    let mut d = base_annot(b"Square", rect, rgb, pg.id);
    d.insert(b"IC".to_vec(), Object::Array(rgb.iter().map(|&v| real(v as f64)).collect()));
    d.insert(b"Subj".to_vec(), Object::String(COVER_SUBJECT.as_bytes().to_vec()));
    let mut bs = Dict::new();
    bs.insert(b"W".to_vec(), Object::Int(0));
    d.insert(b"BS".to_vec(), Object::Dict(bs));
    set_ap(&mut d, ap);
    let annot = up.add(Object::Dict(d));
    attach(doc, &mut up, page, annot)?;
    up.apply(doc)
}

/// Resizes a rectangle, ellipse, or ink/signature annotation to `rect` (outer
/// bounding box in page coordinates) and rebuilds its `/AP` appearance stream.
pub fn set_rect(doc: &Document, id: ObjRef, rect: [f64; 4]) -> Result<Vec<u8>> {
    writable(doc)?;
    let obj = doc.get(id)?;
    let mut d = obj.as_dict().cloned().ok_or_else(|| Error::invalid("no es una anotación"))?;
    let rect = [rect[0].min(rect[2]), rect[1].min(rect[3]), rect[0].max(rect[2]), rect[1].max(rect[3])];
    let color = |key: &[u8]| -> Option<[f32; 3]> {
        let a = d.get(key).and_then(|o| doc.resolve(o).ok()).and_then(|r| r.as_array().map(|a| a.to_vec()))?;
        let v: Vec<f32> = a.iter().filter_map(|x| x.as_f64()).map(|x| x as f32).collect();
        match v.len() {
            3 => Some([v[0], v[1], v[2]]),
            1 => Some([v[0]; 3]),
            _ => None,
        }
    };
    let w = d
        .get(b"BS")
        .and_then(|o| doc.resolve(o).ok())
        .and_then(|b| b.as_dict().and_then(|b| b.get(b"W")).and_then(|w| w.as_f64()))
        .unwrap_or(1.0);

    if d.get_name(b"Subtype") == Some(b"Ink") {
        let ink_obj = d
            .get(b"InkList")
            .ok_or_else(|| Error::invalid("ink annotation missing InkList"))?;
        let ink_res = doc.resolve(ink_obj)?;
        let raw_strokes = ink_res
            .as_array()
            .ok_or_else(|| Error::invalid("invalid InkList"))?;
        let mut strokes: Vec<Vec<(f64, f64)>> = Vec::with_capacity(raw_strokes.len());
        let (mut sx0, mut sy0, mut sx1, mut sy1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for s in raw_strokes {
            let s_res = doc.resolve(s)?;
            let Some(nums) = s_res.as_array() else { continue };
            let mut pts = Vec::new();
            for pair in nums.chunks_exact(2) {
                if let (Some(px), Some(py)) = (pair[0].as_f64(), pair[1].as_f64()) {
                    sx0 = sx0.min(px);
                    sy0 = sy0.min(py);
                    sx1 = sx1.max(px);
                    sy1 = sy1.max(py);
                    pts.push((px, py));
                }
            }
            if !pts.is_empty() {
                strokes.push(pts);
            }
        }
        if strokes.is_empty() {
            return Err(Error::invalid("empty InkList"));
        }
        let target_w = (rect[2] - rect[0]).max(4.0);
        let target_h = (rect[3] - rect[1]).max(4.0);
        let old_w = (sx1 - sx0).max(1e-3);
        let old_h = (sy1 - sy0).max(1e-3);
        let scale_hint = ((target_w / old_w).min(target_h / old_h)).sqrt();
        let new_w = (w * scale_hint).clamp(0.5, 24.0);
        let pad = (new_w * 0.6).min(target_w * 0.25).min(target_h * 0.25);
        let (tx0, ty0, tx1, ty1) = (rect[0] + pad, rect[1] + pad, rect[2] - pad, rect[3] - pad);
        let inner_w = (tx1 - tx0).max(1.0);
        let inner_h = (ty1 - ty0).max(1.0);

        let scaled: Vec<Vec<(f64, f64)>> = strokes
            .iter()
            .map(|st| {
                st.iter()
                    .map(|&(px, py)| {
                        let nx = if (sx1 - sx0).abs() > 1e-3 {
                            tx0 + (px - sx0) / (sx1 - sx0) * inner_w
                        } else {
                            (tx0 + tx1) * 0.5
                        };
                        let ny = if (sy1 - sy0).abs() > 1e-3 {
                            ty0 + (py - sy0) / (sy1 - sy0) * inner_h
                        } else {
                            (ty0 + ty1) * 0.5
                        };
                        (nx, ny)
                    })
                    .collect()
            })
            .collect();

        let rgb = color(b"C").unwrap_or([0.06, 0.12, 0.35]);
        let highlighter = d
            .get(b"Subj")
            .and_then(|o| o.as_string())
            .map(text_string)
            .is_some_and(|s| s == "Subrayador");
        let mut c = Vec::new();
        let mut res = Dict::new();
        if highlighter {
            c.extend_from_slice(b"/GS0 gs ");
            let mut gs = Dict::new();
            gs.insert(b"BM".to_vec(), Object::Name(b"Multiply".to_vec()));
            let mut gss = Dict::new();
            gss.insert(b"GS0".to_vec(), Object::Dict(gs));
            res.insert(b"ExtGState".to_vec(), Object::Dict(gss));
        }
        rgb_op(&mut c, rgb, b"RG");
        write_real(new_w, &mut c);
        c.extend_from_slice(b" w 1 J 1 j\n");
        for s in &scaled {
            for (i, &(px, py)) in s.iter().enumerate() {
                write_real(px, &mut c);
                c.push(b' ');
                write_real(py, &mut c);
                c.extend_from_slice(if i == 0 { b" m\n" } else { b" l\n" });
            }
            if s.len() == 1 {
                write_real(s[0].0 + 0.01, &mut c);
                c.push(b' ');
                write_real(s[0].1, &mut c);
                c.extend_from_slice(b" l\n");
            }
            c.extend_from_slice(b"S\n");
        }
        let mut up = Update::new(doc);
        let ap = up.add(appearance(rect, &c, res));
        d.insert(b"Rect".to_vec(), Object::Array(rect.iter().map(|&v| real(v)).collect()));
        d.insert(
            b"InkList".to_vec(),
            Object::Array(
                scaled
                    .iter()
                    .map(|s| Object::Array(s.iter().flat_map(|&(px, py)| [real(px), real(py)]).collect()))
                    .collect(),
            ),
        );
        let mut bs = Dict::new();
        bs.insert(b"W".to_vec(), real(new_w));
        d.insert(b"BS".to_vec(), Object::Dict(bs));
        set_ap(&mut d, ap);
        up.set(id, Object::Dict(d));
        return up.apply(doc);
    }

    if d.get_name(b"Subtype") == Some(b"Stamp") {
        if rect[2] - rect[0] < 4.0 || rect[3] - rect[1] < 4.0 {
            return Err(Error::invalid("image is too small"));
        }
        let mut up = Update::new(doc);
        d.insert(b"Rect".to_vec(), Object::Array(rect.iter().map(|&v| real(v)).collect()));
        up.set(id, Object::Dict(d));
        return up.apply(doc);
    }

    let ellipse = match d.get_name(b"Subtype") {
        Some(b"Square") => false,
        Some(b"Circle") => true,
        _ => return Err(Error::invalid("solo se pueden redimensionar rectángulos, elipses y firmas")),
    };
    let (stroke_rgb, fill) = (color(b"C"), color(b"IC"));
    let m = w / 2.0;
    let inner = [rect[0] + m, rect[1] + m, rect[2] - m, rect[3] - m];
    if inner[2] - inner[0] < 1.0 || inner[3] - inner[1] < 1.0 {
        return Err(Error::invalid("la forma es demasiado pequeña"));
    }
    let stroke = if w > 0.0 { stroke_rgb.map(|c| (c, w)) } else { None };
    let c = box_shape(ellipse, inner, stroke, fill);
    let mut up = Update::new(doc);
    let ap = up.add(appearance(rect, &c, Dict::new()));
    d.insert(b"Rect".to_vec(), Object::Array(rect.iter().map(|&v| real(v)).collect()));
    set_ap(&mut d, ap);
    up.set(id, Object::Dict(d));
    up.apply(doc)
}

/// Copia autosuficiente de una anotación (su diccionario y su stream `/AP /N`
/// resuelto) para pegarla en otra posición o en otra página sin depender de
/// los objetos originales.
#[derive(Clone, Debug)]
pub struct AnnotClip {
    dict: Dict,
    ap_n: Option<Object>,
    pub rect: [f64; 4],
}

/// Puntos de los trazos (`/InkList`) de una anotación de tinta, si los tiene.
pub fn ink_points(doc: &Document, id: ObjRef) -> Vec<Pt> {
    let Ok(obj) = doc.get(id) else { return Vec::new() };
    let Some(d) = obj.as_dict() else { return Vec::new() };
    let Some(list_obj) = d.get(b"InkList") else { return Vec::new() };
    let Ok(list_res) = doc.resolve(list_obj) else { return Vec::new() };
    let Some(strokes) = list_res.as_array() else { return Vec::new() };
    let mut out = Vec::new();
    for s in strokes {
        let Ok(s_res) = doc.resolve(s) else { continue };
        let Some(nums) = s_res.as_array() else { continue };
        for pair in nums.chunks_exact(2) {
            if let (Some(x), Some(y)) = (pair[0].as_f64(), pair[1].as_f64()) {
                out.push(Pt::new(x as f32, y as f32));
            }
        }
    }
    out
}

/// Captura un conjunto de anotaciones como copias independientes listas para
/// pegar en la misma página o en cualquier otra.
pub fn snapshot(doc: &Document, ids: &[ObjRef]) -> Result<Vec<AnnotClip>> {
    let mut out = Vec::with_capacity(ids.len());
    for &id in ids {
        let obj = doc.get(id)?;
        let Some(orig) = obj.as_dict() else { continue };
        let mut dict = orig.clone();
        // Resolvemos arrays de coordenadas por si venían como referencias indirectas.
        for key in [&b"Rect"[..], b"QuadPoints", b"InkList", b"L", b"Vertices", b"CL"] {
            if let Some(o) = dict.get(key).cloned() {
                if let Ok(r) = doc.resolve(&o) {
                    dict.insert(key.to_vec(), (*r).clone());
                }
            }
        }
        let rect = dict
            .get(b"Rect")
            .and_then(|o| o.as_array())
            .filter(|a| a.len() == 4)
            .and_then(|a| Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?, a[3].as_f64()?]))
            .map(|r| [r[0].min(r[2]), r[1].min(r[3]), r[0].max(r[2]), r[1].max(r[3])])
            .unwrap_or([0.0; 4]);
        let ap_n = dict
            .get(b"AP")
            .and_then(|o| doc.resolve(o).ok())
            .and_then(|ap| ap.as_dict().and_then(|d| d.get(b"N")).cloned())
            .and_then(|n| doc.resolve(&n).ok().map(|r| (*r).clone()));
        dict.remove(b"Popup");
        dict.remove(b"P");
        out.push(AnnotClip { dict, ap_n, rect });
    }
    Ok(out)
}

/// Pega un grupo de anotaciones capturadas en `page`, desplazadas `(dx, dy)`
/// puntos de página, en una sola actualización incremental (un solo Deshacer).
/// Devuelve `(bytes_pdf, nuevos_ids)`.
pub fn paste_many(doc: &Document, page: usize, clips: &[AnnotClip], dx: f64, dy: f64) -> Result<(Vec<u8>, Vec<ObjRef>)> {
    writable(doc)?;
    if clips.is_empty() {
        return Err(Error::invalid("no hay anotaciones que pegar"));
    }
    let pg = doc.page(page)?;
    let mut up = Update::new(doc);
    let mut new_ids = Vec::with_capacity(clips.len());
    for clip in clips {
        let mut d = clip.dict.clone();
        for key in [&b"Rect"[..], b"QuadPoints", b"InkList", b"L", b"Vertices", b"CL"] {
            if let Some(o) = d.get(key).cloned() {
                if let Some(n) = shift_array(&o, dx, dy) {
                    d.insert(key.to_vec(), n);
                }
            }
        }
        d.insert(b"P".to_vec(), Object::Ref(pg.id));
        if let Some(ap_obj) = &clip.ap_n {
            let ap_ref = up.add(ap_obj.clone());
            set_ap(&mut d, ap_ref);
        }
        let r = up.add(Object::Dict(d));
        new_ids.push(r);
    }
    edit_annots(doc, &mut up, page, |l| {
        for &r in &new_ids {
            l.push(Object::Ref(r));
        }
    })?;
    Ok((up.apply(doc)?, new_ids))
}

/// Mueve varias anotaciones `(dx, dy)` puntos de página en una sola
/// actualización incremental (un único paso de Deshacer).
pub fn translate_many(doc: &Document, ids: &[ObjRef], dx: f64, dy: f64) -> Result<Vec<u8>> {
    writable(doc)?;
    if ids.is_empty() {
        return Err(Error::invalid("no hay anotaciones seleccionadas"));
    }
    let mut up = Update::new(doc);
    for &id in ids {
        let obj = doc.get(id)?;
        let Some(mut d) = obj.as_dict().cloned() else { continue };
        for key in [&b"Rect"[..], b"QuadPoints", b"InkList", b"L", b"Vertices", b"CL"] {
            if let Some(o) = d.get(key).cloned() {
                let o = doc.resolve(&o).map(|r| (*r).clone()).unwrap_or(o);
                if let Some(n) = shift_array(&o, dx, dy) {
                    d.insert(key.to_vec(), n);
                }
            }
        }
        if let Some(p) = d.get(b"Popup").and_then(|o| o.as_objref()) {
            if let Some(mut pd) = doc.get(p).ok().and_then(|o| o.as_dict().cloned()) {
                if let Some(n) = pd.get(b"Rect").and_then(|o| shift_array(o, dx, dy)) {
                    pd.insert(b"Rect".to_vec(), n);
                    up.set(p, Object::Dict(pd));
                }
            }
        }
        up.set(id, Object::Dict(d));
    }
    up.apply(doc)
}

/// Borra varias anotaciones de una página en una sola actualización incremental.
pub fn delete_many(doc: &Document, page: usize, ids: &[ObjRef]) -> Result<Vec<u8>> {
    writable(doc)?;
    if ids.is_empty() {
        return Err(Error::invalid("no hay anotaciones seleccionadas"));
    }
    let mut remove: Vec<ObjRef> = Vec::with_capacity(ids.len() * 2);
    for &id in ids {
        remove.push(id);
        if let Ok(obj) = doc.get(id) {
            if let Some(p) = obj.as_dict().and_then(|d| d.get(b"Popup")).and_then(|o| o.as_objref()) {
                remove.push(p);
            }
        }
    }
    let mut found = false;
    let mut up = Update::new(doc);
    edit_annots(doc, &mut up, page, |l| {
        let n = l.len();
        l.retain(|o| o.as_objref().is_none_or(|r| !remove.contains(&r)));
        found = l.len() != n;
    })?;
    if !found {
        return Err(Error::invalid("ninguna de esas anotaciones está en la página"));
    }
    up.apply(doc)
}
