//! Crear anotaciones (de momento, resaltados de texto).
//!
//! Cada anotación lleva su propia apariencia (/AP): así se ve igual en
//! cualquier visor, aunque no sepa dibujar resaltados por su cuenta.

use crate::document::Document;
use crate::error::{Error, Result};
use crate::object::{Dict, Object};
use crate::render::geom::Pt;
use crate::writer::{new_stream, write_real, Update};

fn real(v: f64) -> Object {
    // Redondeo a centésimas: suficiente y el fichero queda limpio.
    Object::Real((v * 100.0).round() / 100.0)
}

/// Añade un resaltado sobre los cuadriláteros `quads` (coordenadas de la
/// página, en el orden de `TextPage`: abajo-izq., abajo-der., arriba-der.,
/// arriba-izq.) con el color `rgb` (0..1). Devuelve el PDF completo nuevo.
pub fn add_highlight(doc: &Document, page: usize, quads: &[[Pt; 4]], rgb: [f32; 3]) -> Result<Vec<u8>> {
    if quads.is_empty() {
        return Err(Error::invalid("no hay nada que resaltar"));
    }
    if doc.is_encrypted() {
        return Err(Error::Unsupported("modificar PDFs cifrados (todavía)".into()));
    }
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
    // Apariencia: rectángulos del color en modo Multiplicar (el texto se sigue
    // leyendo), en coordenadas de la página.
    let mut c = Vec::new();
    c.extend_from_slice(b"/GS0 gs ");
    for v in rgb {
        write_real(v as f64, &mut c);
        c.push(b' ');
    }
    c.extend_from_slice(b"rg\n");
    for q in quads {
        for (i, p) in q.iter().enumerate() {
            write_real(p.x as f64, &mut c);
            c.push(b' ');
            write_real(p.y as f64, &mut c);
            c.extend_from_slice(if i == 0 { b" m\n" } else { b" l\n" });
        }
        c.extend_from_slice(b"h\n");
    }
    c.extend_from_slice(b"f\n");
    let mut gs = Dict::new();
    gs.insert(b"BM".to_vec(), Object::Name(b"Multiply".to_vec()));
    let mut gss = Dict::new();
    gss.insert(b"GS0".to_vec(), Object::Dict(gs));
    let mut res = Dict::new();
    res.insert(b"ExtGState".to_vec(), Object::Dict(gss));
    let mut fd = Dict::new();
    fd.insert(b"Type".to_vec(), Object::Name(b"XObject".to_vec()));
    fd.insert(b"Subtype".to_vec(), Object::Name(b"Form".to_vec()));
    fd.insert(
        b"BBox".to_vec(),
        Object::Array(vec![real(x0), real(y0), real(x1), real(y1)]),
    );
    fd.insert(b"Resources".to_vec(), Object::Dict(res));

    let mut up = Update::new(doc);
    let ap = up.add(new_stream(Some(&fd), &c));

    let mut a = Dict::new();
    a.insert(b"Type".to_vec(), Object::Name(b"Annot".to_vec()));
    a.insert(b"Subtype".to_vec(), Object::Name(b"Highlight".to_vec()));
    a.insert(
        b"Rect".to_vec(),
        Object::Array(vec![real(x0), real(y0), real(x1), real(y1)]),
    );
    // QuadPoints: arriba-izq., arriba-der., abajo-izq., abajo-der. (como Acrobat).
    let mut qp = Vec::with_capacity(quads.len() * 8);
    for q in quads {
        for p in [q[3], q[2], q[0], q[1]] {
            qp.push(real(p.x as f64));
            qp.push(real(p.y as f64));
        }
    }
    a.insert(b"QuadPoints".to_vec(), Object::Array(qp));
    a.insert(
        b"C".to_vec(),
        Object::Array(rgb.iter().map(|&v| real(v as f64)).collect()),
    );
    a.insert(b"F".to_vec(), Object::Int(4)); // se imprime
    a.insert(b"P".to_vec(), Object::Ref(pg.id));
    let mut apd = Dict::new();
    apd.insert(b"N".to_vec(), Object::Ref(ap));
    a.insert(b"AP".to_vec(), Object::Dict(apd));
    let annot = up.add(Object::Dict(a));

    // La lista /Annots de la página (puede ser un objeto aparte).
    let mut pd = pg.dict.clone();
    match pd.get(b"Annots").cloned() {
        Some(Object::Ref(r)) => {
            let mut list = doc.get(r)?.as_array().map(|a| a.to_vec()).unwrap_or_default();
            list.push(Object::Ref(annot));
            up.set(r, Object::Array(list));
        }
        Some(Object::Array(mut list)) => {
            list.push(Object::Ref(annot));
            pd.insert(b"Annots".to_vec(), Object::Array(list));
            up.set(pg.id, Object::Dict(pd));
        }
        _ => {
            pd.insert(b"Annots".to_vec(), Object::Array(vec![Object::Ref(annot)]));
            up.set(pg.id, Object::Dict(pd));
        }
    }
    up.apply(doc)
}

/// Añade la anotación a la lista /Annots de la página (dentro de `up`).
fn attach(doc: &Document, up: &mut Update, page: usize, annot: crate::object::ObjRef) -> Result<()> {
    let pg = doc.page(page)?;
    let mut pd = pg.dict.clone();
    match pd.get(b"Annots").cloned() {
        Some(Object::Ref(r)) => {
            let mut list = doc.get(r)?.as_array().map(|a| a.to_vec()).unwrap_or_default();
            list.push(Object::Ref(annot));
            up.set(r, Object::Array(list));
        }
        Some(Object::Array(mut list)) => {
            list.push(Object::Ref(annot));
            pd.insert(b"Annots".to_vec(), Object::Array(list));
            up.set(pg.id, Object::Dict(pd));
        }
        _ => {
            pd.insert(b"Annots".to_vec(), Object::Array(vec![Object::Ref(annot)]));
            up.set(pg.id, Object::Dict(pd));
        }
    }
    Ok(())
}

/// XObject de apariencia con caja `bbox` (coordenadas de la página).
fn appearance(bbox: [f64; 4], content: &[u8], resources: Dict) -> Object {
    let mut fd = Dict::new();
    fd.insert(b"Type".to_vec(), Object::Name(b"XObject".to_vec()));
    fd.insert(b"Subtype".to_vec(), Object::Name(b"Form".to_vec()));
    fd.insert(b"BBox".to_vec(), Object::Array(bbox.iter().map(|&v| real(v)).collect()));
    fd.insert(b"Resources".to_vec(), Object::Dict(resources));
    new_stream(Some(&fd), content)
}

fn base_annot(subtype: &[u8], rect: [f64; 4], rgb: [f32; 3], page_id: crate::object::ObjRef) -> Dict {
    let mut a = Dict::new();
    a.insert(b"Type".to_vec(), Object::Name(b"Annot".to_vec()));
    a.insert(b"Subtype".to_vec(), Object::Name(subtype.to_vec()));
    a.insert(b"Rect".to_vec(), Object::Array(rect.iter().map(|&v| real(v)).collect()));
    a.insert(b"C".to_vec(), Object::Array(rgb.iter().map(|&v| real(v as f64)).collect()));
    a.insert(b"F".to_vec(), Object::Int(4));
    a.insert(b"P".to_vec(), Object::Ref(page_id));
    a
}

/// Escribe texto en la página (anotación de texto libre, como una máquina de
/// escribir): `at` es la esquina superior izquierda, `size` en puntos.
pub fn add_free_text(doc: &Document, page: usize, at: Pt, text: &str, size: f64, rgb: [f32; 3]) -> Result<Vec<u8>> {
    if text.trim().is_empty() {
        return Err(Error::invalid("no hay texto"));
    }
    if doc.is_encrypted() {
        return Err(Error::Unsupported("modificar PDFs cifrados (todavía)".into()));
    }
    let pg = doc.page(page)?;
    let lines: Vec<&str> = text.split('\n').collect();
    let lead = size * 1.2;
    let w = lines
        .iter()
        .map(|l| crate::forms::text_width(l, size))
        .fold(0.0f64, f64::max)
        + 4.0;
    let h = lead * lines.len() as f64 + 2.0;
    let (x0, y1) = (at.x as f64, at.y as f64);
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
    helv.insert(b"BaseFont".to_vec(), Object::Name(b"Helvetica".to_vec()));
    helv.insert(b"Encoding".to_vec(), Object::Name(b"WinAnsiEncoding".to_vec()));
    let mut fonts = Dict::new();
    fonts.insert(b"Helv".to_vec(), Object::Dict(helv));
    let mut res = Dict::new();
    res.insert(b"Font".to_vec(), Object::Dict(fonts));

    let mut up = Update::new(doc);
    let ap = up.add(appearance(rect, &c, res));
    let mut a = base_annot(b"FreeText", rect, rgb, pg.id);
    a.insert(b"Contents".to_vec(), Object::String(crate::forms::pdf_text(text)));
    a.insert(b"DA".to_vec(), Object::String(format!("/Helv {size} Tf {color} rg").into_bytes()));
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
    let ap = up.add(appearance(rect, &c, Dict::new()));
    let mut a = base_annot(b"Ink", rect, rgb, pg.id);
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
