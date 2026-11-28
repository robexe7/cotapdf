//! Formularios PDF (AcroForm): leer los campos y rellenarlos.
//!
//! Al rellenar se escribe el valor (/V) y también la apariencia de cada
//! widget (/AP), generada aquí: así lo rellenado se ve igual en cualquier
//! visor, aunque no regenere apariencias por su cuenta.

use std::collections::HashMap;

use crate::document::{text_string, Document};
use crate::error::{Error, Result};
use crate::object::{Dict, ObjRef, Object};
use crate::writer::{new_stream, write_real, write_string, Update};

#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    Text {
        multiline: bool,
        comb: bool,
        password: bool,
        max_len: Option<usize>,
    },
    Check,
    Radio,
    /// Desplegable (editable o no) o lista: opciones (valor, texto visible).
    Choice {
        combo: bool,
        options: Vec<(String, String)>,
    },
    Button,
    Signature,
    Other,
}

/// Un widget: la parte visible de un campo en una página.
#[derive(Clone, Debug)]
pub struct Widget {
    pub id: ObjRef,
    pub page: Option<usize>,
    /// x0, y0, x1, y1 en coordenadas de la página.
    pub rect: [f64; 4],
    /// Casillas y opciones: nombre del estado "marcado" de este widget.
    pub on_state: Option<Vec<u8>>,
    /// Estado actual (/AS).
    pub state: Option<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct Field {
    /// Objeto del campo (el terminal, el que lleva /V).
    pub id: ObjRef,
    /// Nombre completo ("cliente.nombre").
    pub name: String,
    pub kind: FieldKind,
    /// Texto o elección actual; en casillas y opciones, el estado (/V).
    pub value: String,
    pub read_only: bool,
    /// Apariencia por defecto ("/Helv 0 Tf 0 g").
    pub da: String,
    /// Alineación: 0 izquierda, 1 centro, 2 derecha.
    pub align: i64,
    pub widgets: Vec<Widget>,
}

impl Field {
    /// ¿Está marcada la casilla (o alguna opción del grupo)?
    pub fn checked(&self) -> bool {
        !self.value.is_empty() && self.value != "Off"
    }
}

fn nums(o: Option<Object>) -> Vec<f64> {
    o.and_then(|o| o.as_array().map(|a| a.iter().filter_map(|v| v.as_f64()).collect()))
        .unwrap_or_default()
}

/// Atributos heredables por los campos hijos.
#[derive(Clone, Default)]
struct Inherit {
    ft: Option<Vec<u8>>,
    ff: i64,
    v: Option<Object>,
    da: Option<String>,
    q: i64,
    opt: Option<Object>,
    max_len: Option<i64>,
}

/// Todos los campos del documento, en orden.
pub fn fields(doc: &Document) -> Vec<Field> {
    let Ok(cat) = doc.catalog() else { return Vec::new() };
    // Solo un nivel: la lista de campos tiene que seguir siendo de referencias.
    let Some(af) = cat
        .as_dict()
        .and_then(|d| d.get(b"AcroForm"))
        .and_then(|o| doc.resolve(o).ok())
        .map(|o| (*o).clone())
    else {
        return Vec::new();
    };
    let Some(list) = af
        .as_dict()
        .and_then(|d| d.get(b"Fields"))
        .and_then(|o| doc.resolve(o).ok())
        .and_then(|o| o.as_array().map(|a| a.to_vec()))
    else {
        return Vec::new();
    };
    let base = Inherit {
        da: af
            .as_dict()
            .and_then(|d| d.get(b"DA"))
            .and_then(|o| o.as_string())
            .map(|s| String::from_utf8_lossy(s).into_owned()),
        ..Default::default()
    };
    // Página de cada widget: por /P o buscándolo en las /Annots.
    let mut page_of: HashMap<u32, usize> = HashMap::new();
    for i in 0..doc.page_count() {
        let Ok(p) = doc.page(i) else { continue };
        if let Some(a) = p.dict.get(b"Annots").and_then(|a| doc.resolve(a).ok()) {
            for r in a.as_array().unwrap_or(&[]) {
                if let Some(r) = r.as_objref() {
                    page_of.insert(r.num, i);
                }
            }
        }
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for f in &list {
        if let Some(r) = f.as_objref() {
            walk(doc, r, "", &base, &page_of, &mut out, &mut seen, 0);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn walk(
    doc: &Document,
    r: ObjRef,
    parent: &str,
    inh: &Inherit,
    page_of: &HashMap<u32, usize>,
    out: &mut Vec<Field>,
    seen: &mut std::collections::HashSet<u32>,
    depth: u32,
) {
    if depth > 32 || !seen.insert(r.num) {
        return;
    }
    let Ok(o) = doc.get(r) else { return };
    let Some(d) = o.as_dict() else { return };
    let get = |k: &[u8]| d.get(k).map(|v| doc.resolve_deep(v, 0));
    let mut me = inh.clone();
    if let Some(Object::Name(n)) = get(b"FT") {
        me.ft = Some(n);
    }
    if let Some(v) = get(b"Ff").and_then(|v| v.as_int()) {
        me.ff = v;
    }
    if let Some(v) = get(b"V") {
        me.v = Some(v);
    }
    if let Some(Object::String(s)) = get(b"DA") {
        me.da = Some(String::from_utf8_lossy(&s).into_owned());
    }
    if let Some(v) = get(b"Q").and_then(|v| v.as_int()) {
        me.q = v;
    }
    if let Some(v) = get(b"Opt") {
        me.opt = Some(v);
    }
    if let Some(v) = get(b"MaxLen").and_then(|v| v.as_int()) {
        me.max_len = Some(v);
    }
    let name = match get(b"T") {
        Some(Object::String(t)) => {
            let t = text_string(&t);
            if parent.is_empty() {
                t
            } else {
                format!("{parent}.{t}")
            }
        }
        _ => parent.to_string(),
    };
    // Hijos: los que tienen /T son campos; los demás, widgets de este campo.
    let kids: Vec<ObjRef> = d
        .get(b"Kids")
        .and_then(|k| doc.resolve(k).ok())
        .and_then(|k| k.as_array().map(|a| a.iter().filter_map(|o| o.as_objref()).collect()))
        .unwrap_or_default();
    let mut widgets = Vec::new();
    let mut child_fields = Vec::new();
    for k in kids {
        let is_field = doc
            .get(k)
            .ok()
            .and_then(|o| o.as_dict().map(|kd| kd.get(b"T").is_some()))
            .unwrap_or(false);
        if is_field {
            child_fields.push(k);
        } else {
            widgets.push(k);
        }
    }
    for k in child_fields {
        walk(doc, k, &name, &me, page_of, out, seen, depth + 1);
    }
    // El propio campo puede ser también su widget (diccionarios fusionados).
    if d.get_name(b"Subtype") == Some(b"Widget") || (widgets.is_empty() && d.get(b"Rect").is_some()) {
        widgets.insert(0, r);
    }
    if widgets.is_empty() {
        return;
    }
    let ws: Vec<Widget> = widgets
        .iter()
        .filter_map(|&w| {
            let o = doc.get(w).ok()?;
            let wd = o.as_dict()?;
            let rect = nums(wd.get(b"Rect").map(|v| doc.resolve_deep(v, 0)));
            if rect.len() < 4 {
                return None;
            }
            let on_state = wd
                .get(b"AP")
                .map(|ap| doc.resolve_deep(ap, 0))
                .and_then(|ap| ap.as_dict().and_then(|a| a.get(b"N")).cloned())
                .map(|n| doc.resolve_deep(&n, 0))
                .and_then(|n| {
                    n.as_dict().and_then(|states| {
                        states
                            .iter()
                            .map(|(k, _)| k.to_vec())
                            .find(|k| k.as_slice() != b"Off")
                    })
                });
            let page = wd
                .get(b"P")
                .and_then(|p| p.as_objref())
                .and_then(|p| (0..doc.page_count()).find(|&i| doc.page(i).map(|pg| pg.id == p).unwrap_or(false)))
                .or_else(|| page_of.get(&w.num).copied());
            Some(Widget {
                id: w,
                page,
                rect: [
                    rect[0].min(rect[2]),
                    rect[1].min(rect[3]),
                    rect[0].max(rect[2]),
                    rect[1].max(rect[3]),
                ],
                on_state,
                state: wd.get_name(b"AS").map(|s| s.to_vec()),
            })
        })
        .collect();
    let ff = me.ff;
    let kind = match me.ft.as_deref() {
        Some(b"Tx") => FieldKind::Text {
            multiline: ff & (1 << 12) != 0,
            password: ff & (1 << 13) != 0,
            comb: ff & (1 << 24) != 0,
            max_len: me.max_len.map(|m| m.max(0) as usize),
        },
        Some(b"Btn") if ff & (1 << 16) != 0 => FieldKind::Button,
        Some(b"Btn") if ff & (1 << 15) != 0 => FieldKind::Radio,
        Some(b"Btn") => FieldKind::Check,
        Some(b"Ch") => FieldKind::Choice {
            combo: ff & (1 << 17) != 0,
            options: me
                .opt
                .as_ref()
                .and_then(|o| o.as_array())
                .map(|a| {
                    a.iter()
                        .map(|e| match e {
                            Object::Array(pair) if pair.len() >= 2 => (
                                pair[0].as_string().map(text_string).unwrap_or_default(),
                                pair[1].as_string().map(text_string).unwrap_or_default(),
                            ),
                            other => {
                                let s = other.as_string().map(text_string).unwrap_or_default();
                                (s.clone(), s)
                            }
                        })
                        .collect()
                })
                .unwrap_or_default(),
        },
        Some(b"Sig") => FieldKind::Signature,
        _ => FieldKind::Other,
    };
    let value = match &me.v {
        Some(Object::String(s)) => text_string(s),
        Some(Object::Name(n)) => String::from_utf8_lossy(n).into_owned(),
        Some(Object::Array(a)) => a
            .first()
            .and_then(|v| v.as_string())
            .map(text_string)
            .unwrap_or_default(),
        _ => String::new(),
    };
    out.push(Field {
        id: r,
        name,
        kind,
        value,
        read_only: ff & 1 != 0,
        da: me.da.unwrap_or_else(|| "/Helv 0 Tf 0 g".into()),
        align: me.q,
        widgets: ws,
    });
}

/// Valor nuevo de un campo.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    Check(bool),
    /// Opción elegida de un grupo: el estado "marcado" de su widget.
    Radio(Vec<u8>),
    Choice(String),
}

/// Cadena de texto PDF: Latin-1 si se puede, si no UTF-16 con BOM.
pub fn pdf_text(s: &str) -> Vec<u8> {
    if s.chars().all(|c| (c as u32) < 0x80 || (0xA0..=0xFF).contains(&(c as u32))) {
        s.chars().map(|c| c as u8).collect()
    } else {
        let mut v = vec![0xFE, 0xFF];
        for u in s.encode_utf16() {
            v.extend_from_slice(&u.to_be_bytes());
        }
        v
    }
}

/// Codificación WinAnsi (para escribir con Helvetica estándar). Lo que no
/// cabe se sustituye por "?".
pub(crate) fn win_ansi(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| match c as u32 {
            0x20..=0x7E | 0xA0..=0xFF => c as u8,
            0x20AC => 0x80,
            0x2018 => 0x91,
            0x2019 => 0x92,
            0x201C => 0x93,
            0x201D => 0x94,
            0x2022 => 0x95,
            0x2013 => 0x96,
            0x2014 => 0x97,
            _ => b'?',
        })
        .collect()
}

/// Lee "/Helv 12 Tf 0 0 1 rg" → (tamaño, operador de color).
fn parse_da(da: &str) -> (f64, String) {
    let toks: Vec<&str> = da.split_whitespace().collect();
    let mut size = 0.0;
    let mut color = "0 g".to_string();
    for (i, t) in toks.iter().enumerate() {
        match *t {
            "Tf" if i >= 1 => size = toks[i - 1].parse().unwrap_or(0.0),
            "g" if i >= 1 => color = format!("{} g", toks[i - 1]),
            "rg" if i >= 3 => color = format!("{} {} {} rg", toks[i - 3], toks[i - 2], toks[i - 1]),
            "k" if i >= 4 => color = format!("{} {} {} {} k", toks[i - 4], toks[i - 3], toks[i - 2], toks[i - 1]),
            _ => {}
        }
    }
    (size, color)
}

/// Ancho de un texto en Helvetica (medido con su equivalente del sistema).
pub(crate) fn text_width(s: &str, size: f64) -> f64 {
    match crate::render::font::helvetica_metrics(false) {
        Some(f) => {
            let upm = f.units_per_em.max(1) as f64;
            s.chars()
                .map(|c| f.unicode_gid(c as u32).map(|g| f.advance(g) as f64).unwrap_or(upm * 0.5) / upm * size)
                .sum()
        }
        None => s.chars().count() as f64 * size * 0.52,
    }
}

/// Parte un texto en líneas que quepan en `width`.
fn wrap(s: &str, size: f64, width: f64) -> Vec<String> {
    let mut lines = Vec::new();
    for para in s.split('\n') {
        let mut line = String::new();
        for word in para.split(' ') {
            let cand = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            if text_width(&cand, size) <= width || line.is_empty() {
                line = cand;
            } else {
                lines.push(std::mem::take(&mut line));
                line = word.to_string();
            }
        }
        lines.push(line);
    }
    lines
}

/// Fondo y borde del widget según /MK (si los tiene).
fn background(wd: &Dict, doc: &Document, w: f64, h: f64, out: &mut Vec<u8>) {
    let mk = wd.get(b"MK").map(|m| doc.resolve_deep(m, 0));
    let color = |k: &[u8]| -> Option<Vec<f64>> {
        let v = nums(mk.as_ref().and_then(|m| m.as_dict()).and_then(|m| m.get(k)).cloned());
        (!v.is_empty()).then_some(v)
    };
    let op = |c: &[f64], fill: bool| -> String {
        let s: Vec<String> = c.iter().map(|v| format!("{v}")).collect();
        let o = match (c.len(), fill) {
            (1, true) => "g",
            (1, false) => "G",
            (4, true) => "k",
            (4, false) => "K",
            (_, true) => "rg",
            (_, false) => "RG",
        };
        format!("{} {o}", s.join(" "))
    };
    if let Some(bg) = color(b"BG") {
        out.extend_from_slice(format!("q {} 0 0 {w:.2} {h:.2} re f Q\n", op(&bg, true)).as_bytes());
    }
    if let Some(bc) = color(b"BC") {
        let bw = wd
            .get(b"BS")
            .map(|b| doc.resolve_deep(b, 0))
            .and_then(|b| b.as_dict().and_then(|b| b.get(b"W")).and_then(|v| v.as_f64()))
            .unwrap_or(1.0);
        if bw > 0.0 {
            out.extend_from_slice(
                format!(
                    "q {} {bw} w {:.2} {:.2} {:.2} {:.2} re S Q\n",
                    op(&bc, false),
                    bw / 2.0,
                    bw / 2.0,
                    w - bw,
                    h - bw
                )
                .as_bytes(),
            );
        }
    }
}

/// Apariencia de un campo de texto o desplegable con `text`.
fn text_appearance(doc: &Document, field: &Field, wd: &Dict, rect: [f64; 4], text: &str) -> Object {
    let (w, h) = (rect[2] - rect[0], rect[3] - rect[1]);
    let (da_size, color) = parse_da(&field.da);
    let (multiline, comb, password, max_len) = match &field.kind {
        FieldKind::Text {
            multiline,
            comb,
            password,
            max_len,
        } => (*multiline, *comb, *password, *max_len),
        _ => (false, false, false, None),
    };
    let shown: String = if password {
        "*".repeat(text.chars().count())
    } else {
        text.to_string()
    };
    let pad = 2.0;
    // Tamaño automático (0): que quepa en alto (y en ancho si es una línea).
    let size = if da_size > 0.0 {
        da_size
    } else if multiline {
        12.0f64.min(h - 2.0 * pad).max(4.0)
    } else {
        let by_h = ((h - 2.0 * pad) * 0.78).clamp(4.0, 14.0);
        let tw = text_width(&shown, by_h);
        if tw > w - 2.0 * pad && tw > 0.0 {
            (by_h * (w - 2.0 * pad) / tw).max(4.0)
        } else {
            by_h
        }
    };
    let mut c = Vec::new();
    background(wd, doc, w, h, &mut c);
    c.extend_from_slice(b"/Tx BMC\nq\n");
    c.extend_from_slice(format!("{pad} {pad} {:.2} {:.2} re W n\n", w - 2.0 * pad, h - 2.0 * pad).as_bytes());
    c.extend_from_slice(b"BT\n/MotorHelv ");
    write_real(size, &mut c);
    c.extend_from_slice(format!(" Tf {color}\n").as_bytes());
    let put = |line: &str, x: f64, y: f64, c: &mut Vec<u8>| {
        c.extend_from_slice(b"1 0 0 1 ");
        write_real(x, c);
        c.push(b' ');
        write_real(y, c);
        c.extend_from_slice(b" Tm ");
        write_string(&win_ansi(line), c);
        c.extend_from_slice(b" Tj\n");
    };
    let align_x = |line: &str| match field.align {
        1 => (w - text_width(line, size)) / 2.0,
        2 => w - pad - 1.0 - text_width(line, size),
        _ => pad + 1.0,
    };
    if comb && max_len.is_some_and(|m| m > 0) {
        // Una letra por casilla.
        let cells = max_len.unwrap_or(1) as f64;
        let cw = w / cells;
        let y = (h - size) / 2.0 + size * 0.22;
        for (i, ch) in shown.chars().take(cells as usize).enumerate() {
            let s = ch.to_string();
            let x = cw * i as f64 + (cw - text_width(&s, size)) / 2.0;
            put(&s, x, y, &mut c);
        }
    } else if multiline {
        let lead = size * 1.15;
        let mut y = h - pad - size * 0.95;
        for line in wrap(&shown, size, w - 2.0 * pad - 2.0) {
            if y < -size {
                break;
            }
            put(&line, align_x(&line), y, &mut c);
            y -= lead;
        }
    } else {
        let y = (h - size) / 2.0 + size * 0.22;
        put(&shown, align_x(&shown), y, &mut c);
    }
    c.extend_from_slice(b"ET\nQ\nEMC\n");
    form_xobject(w, h, &c)
}

/// XObject de formulario con nuestra Helvetica en los recursos.
fn form_xobject(w: f64, h: f64, content: &[u8]) -> Object {
    let mut helv = Dict::new();
    helv.insert(b"Type".to_vec(), Object::Name(b"Font".to_vec()));
    helv.insert(b"Subtype".to_vec(), Object::Name(b"Type1".to_vec()));
    helv.insert(b"BaseFont".to_vec(), Object::Name(b"Helvetica".to_vec()));
    helv.insert(b"Encoding".to_vec(), Object::Name(b"WinAnsiEncoding".to_vec()));
    let mut fonts = Dict::new();
    fonts.insert(b"MotorHelv".to_vec(), Object::Dict(helv));
    let mut res = Dict::new();
    res.insert(b"Font".to_vec(), Object::Dict(fonts));
    let mut d = Dict::new();
    d.insert(b"Type".to_vec(), Object::Name(b"XObject".to_vec()));
    d.insert(b"Subtype".to_vec(), Object::Name(b"Form".to_vec()));
    d.insert(
        b"BBox".to_vec(),
        Object::Array(vec![Object::Int(0), Object::Int(0), Object::Real(w), Object::Real(h)]),
    );
    d.insert(b"Resources".to_vec(), Object::Dict(res));
    new_stream(Some(&d), content)
}

/// Apariencia de una casilla marcada (si el PDF no trae la suya).
fn check_appearance(w: f64, h: f64) -> Object {
    let s = w.min(h);
    let (ox, oy) = ((w - s) / 2.0, (h - s) / 2.0);
    let p = |x: f64, y: f64| format!("{:.2} {:.2}", ox + x * s, oy + y * s);
    let c = format!(
        "q 0 g {} m {} l {} l {} l {} l {} l h f Q\n",
        p(0.18, 0.52),
        p(0.40, 0.30),
        p(0.82, 0.78),
        p(0.88, 0.70),
        p(0.40, 0.16),
        p(0.12, 0.45)
    );
    form_xobject(w, h, c.as_bytes())
}

/// Rellena campos. `changes`: (objeto del campo, valor). Devuelve el PDF
/// completo nuevo (actualización incremental).
pub fn fill(doc: &Document, changes: &[(ObjRef, Value)]) -> Result<Vec<u8>> {
    if doc.is_encrypted() {
        return Err(Error::Unsupported("rellenar PDFs cifrados (todavía)".into()));
    }
    let all = fields(doc);
    let mut up = Update::new(doc);
    // Diccionarios modificados (un widget puede ser también el campo).
    let mut dicts: HashMap<ObjRef, Dict> = HashMap::new();
    let get = |r: ObjRef, dicts: &mut HashMap<ObjRef, Dict>| -> Result<()> {
        if !dicts.contains_key(&r) {
            let o = doc.get(r)?;
            let d = o.as_dict().cloned().ok_or_else(|| Error::invalid("campo sin diccionario"))?;
            dicts.insert(r, d);
        }
        Ok(())
    };
    for (fid, value) in changes {
        let f = all
            .iter()
            .find(|f| f.id == *fid)
            .ok_or_else(|| Error::invalid("campo inexistente"))?;
        if f.read_only {
            return Err(Error::invalid(format!("el campo \"{}\" es de solo lectura", f.name)));
        }
        get(f.id, &mut dicts)?;
        match value {
            Value::Text(t) | Value::Choice(t) => {
                dicts.get_mut(&f.id).unwrap().insert(b"V".to_vec(), Object::String(pdf_text(t)));
                // Lo que se ve en un desplegable es el texto de la opción.
                let shown = match &f.kind {
                    FieldKind::Choice { options, .. } => options
                        .iter()
                        .find(|(v, _)| v == t)
                        .map(|(_, d)| d.clone())
                        .unwrap_or_else(|| t.clone()),
                    _ => t.clone(),
                };
                for w in &f.widgets {
                    get(w.id, &mut dicts)?;
                    let wd = dicts[&w.id].clone();
                    let ap = up.add(text_appearance(doc, f, &wd, w.rect, &shown));
                    let mut apd = Dict::new();
                    apd.insert(b"N".to_vec(), Object::Ref(ap));
                    dicts.get_mut(&w.id).unwrap().insert(b"AP".to_vec(), Object::Dict(apd));
                }
            }
            Value::Check(on) => {
                for w in &f.widgets {
                    get(w.id, &mut dicts)?;
                    let name = w.on_state.clone().unwrap_or_else(|| b"Yes".to_vec());
                    let state = if *on { name.clone() } else { b"Off".to_vec() };
                    let wd = dicts.get_mut(&w.id).unwrap();
                    wd.insert(b"AS".to_vec(), Object::Name(state));
                    // Sin apariencia propia: se crea una.
                    if w.on_state.is_none() {
                        let (ww, hh) = (w.rect[2] - w.rect[0], w.rect[3] - w.rect[1]);
                        let yes = up.add(check_appearance(ww, hh));
                        let off = up.add(form_xobject(ww, hh, b""));
                        let mut states = Dict::new();
                        states.insert(name, Object::Ref(yes));
                        states.insert(b"Off".to_vec(), Object::Ref(off));
                        let mut apd = Dict::new();
                        apd.insert(b"N".to_vec(), Object::Dict(states));
                        dicts.get_mut(&w.id).unwrap().insert(b"AP".to_vec(), Object::Dict(apd));
                    }
                }
                let v = if *on {
                    f.widgets
                        .first()
                        .and_then(|w| w.on_state.clone())
                        .unwrap_or_else(|| b"Yes".to_vec())
                } else {
                    b"Off".to_vec()
                };
                dicts.get_mut(&f.id).unwrap().insert(b"V".to_vec(), Object::Name(v));
            }
            Value::Radio(on) => {
                for w in &f.widgets {
                    get(w.id, &mut dicts)?;
                    let st = if w.on_state.as_ref() == Some(on) {
                        on.clone()
                    } else {
                        b"Off".to_vec()
                    };
                    dicts.get_mut(&w.id).unwrap().insert(b"AS".to_vec(), Object::Name(st));
                }
                dicts.get_mut(&f.id).unwrap().insert(b"V".to_vec(), Object::Name(on.clone()));
            }
        }
    }
    for (r, d) in dicts {
        up.set(r, Object::Dict(d));
    }
    up.apply(doc)
}

/// El documento lleva una firma digital (un campo de firma ya firmado, o una
/// certificación /Perms). Editarlo puede invalidar la firma: hay que avisar.
pub fn is_signed(doc: &Document) -> bool {
    let Ok(cat) = doc.catalog() else { return false };
    let Some(cat) = cat.as_dict() else { return false };
    if cat.get(b"Perms").and_then(|o| doc.resolve(o).ok()).is_some_and(|p| p.as_dict().is_some_and(|d| !d.is_empty())) {
        return true;
    }
    let Some(fields) = cat
        .get(b"AcroForm")
        .and_then(|o| doc.resolve(o).ok())
        .and_then(|af| af.as_dict().and_then(|d| d.get(b"Fields")).cloned())
        .and_then(|f| doc.resolve(&f).ok().and_then(|a| a.as_array().map(|a| a.to_vec())))
    else {
        return false;
    };
    // Recorrido del árbol de campos (con su tipo heredado), sin bucles.
    let mut stack: Vec<(Object, bool, u32)> = fields.into_iter().map(|o| (o, false, 0)).collect();
    let mut seen = std::collections::HashSet::new();
    while let Some((o, parent_sig, depth)) = stack.pop() {
        if depth > 32 {
            continue;
        }
        if let Object::Ref(r) = &o {
            if !seen.insert(r.num) {
                continue;
            }
        }
        let Ok(d) = doc.resolve(&o) else { continue };
        let Some(d) = d.as_dict() else { continue };
        let is_sig = match d.get_name(b"FT") {
            Some(ft) => ft == b"Sig",
            None => parent_sig,
        };
        if is_sig && d.get(b"V").and_then(|v| doc.resolve(v).ok()).is_some_and(|v| v.as_dict().is_some()) {
            return true;
        }
        if let Some(kids) = d.get(b"Kids").and_then(|k| doc.resolve(k).ok()).and_then(|k| k.as_array().map(|a| a.to_vec())) {
            stack.extend(kids.into_iter().map(|k| (k, is_sig, depth + 1)));
        }
    }
    false
}
