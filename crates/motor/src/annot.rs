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
