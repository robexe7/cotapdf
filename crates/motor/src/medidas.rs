//! Medidas como datos: cada medida guarda dentro del PDF qué es (distancia,
//! polilínea, área, perímetro o conteo), sus puntos, su grupo ("Solados",
//! "Muros"...), su nombre y la escala con que se hizo. Con eso se pueden
//! listar, agrupar, sumar, exportar y recalcular si cambia la escala.
//!
//! Además siguen siendo anotaciones de medida estándar (/Measure, /IT): Acrobat
//! las reconoce. Y se leen también las medidas estándar de otros programas.

use crate::annot::{appearance, attach, base_annot, pt_op, real, rgb_op, set_ap, writable};
use crate::document::{text_string, Document};
use crate::error::{Error, Result};
use crate::measure::{
    centroid, fmt_num, grow, helv_resources, label_rgb, measure_dict, polygon_area, Scale, ScaleSource, Trust,
};
use crate::object::{Dict, ObjRef, Object};
use crate::render::geom::Pt;
use crate::writer::{write_real, Update};

/// Clave privada (de segunda clase, como permite la especificación) con los
/// datos de la medida.
const KEY: &[u8] = b"CotaPDF";

/// Tipos de medida.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Entre dos puntos.
    Distance,
    /// Recorrido de varios tramos (un muro que gira, una canalización...).
    Polyline,
    /// Superficie de un polígono.
    Area,
    /// Contorno cerrado de un polígono.
    Perimeter,
    /// Un elemento contado (puerta, enchufe, árbol...).
    Count,
}

impl Kind {
    fn name(self) -> &'static [u8] {
        match self {
            Kind::Distance => b"Distancia",
            Kind::Polyline => b"Polilinea",
            Kind::Area => b"Area",
            Kind::Perimeter => b"Perimetro",
            Kind::Count => b"Conteo",
        }
    }

    fn from_name(n: &[u8]) -> Option<Kind> {
        Some(match n {
            b"Distancia" => Kind::Distance,
            b"Polilinea" => Kind::Polyline,
            b"Area" => Kind::Area,
            b"Perimetro" => Kind::Perimeter,
            b"Conteo" => Kind::Count,
            _ => return None,
        })
    }

    /// Nombre para el usuario.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Distance => "Distancia",
            Kind::Polyline => "Longitud",
            Kind::Area => "Área",
            Kind::Perimeter => "Perímetro",
            Kind::Count => "Conteo",
        }
    }

    /// Puntos mínimos.
    pub fn min_points(self) -> usize {
        match self {
            Kind::Count => 1,
            Kind::Distance | Kind::Polyline => 2,
            Kind::Area | Kind::Perimeter => 3,
        }
    }
}

/// Una medida de la página.
#[derive(Clone, Debug, PartialEq)]
pub struct Measure {
    pub id: ObjRef,
    pub kind: Kind,
    pub points: Vec<Pt>,
    /// Valor en la unidad de la escala (m, m², ud...).
    pub value: f64,
    /// Unidad del valor ("m", "m²", "ud", "ft"...).
    pub unit: String,
    /// Texto que se ve en el plano ("3,45 m").
    pub label: String,
    pub group: String,
    pub name: String,
    pub color: [f32; 3],
    /// Escala con que se midió ("1:100"); vacía si no se sabe.
    pub ratio: String,
    /// Caja en la página.
    pub rect: [f64; 4],
    /// Hecha con este programa (se puede recalcular y reagrupar).
    pub ours: bool,
    /// Número de un conteo dentro de su grupo (1, 2, 3...); 0 en las demás.
    pub number: usize,
    /// Cuánto fiarse de la escala con que se midió (un conteo no depende
    /// de la escala: siempre «verificada»).
    pub trust: Trust,
}

/// Lo necesario para crear una medida.
pub struct NewMeasure<'a> {
    pub kind: Kind,
    pub points: &'a [Pt],
    pub scale: &'a Scale,
    /// Puntos de página por píxel de pantalla al crearla (grosor y letra).
    pub px: f64,
    pub group: &'a str,
    pub name: &'a str,
    pub color: [f32; 3],
    /// Número del elemento en los conteos (1, 2, 3...).
    pub number: usize,
}

fn seg_len(pts: &[Pt]) -> f64 {
    pts.windows(2).map(|w| ((w[1].x - w[0].x) as f64).hypot((w[1].y - w[0].y) as f64)).sum()
}

/// Longitud (en puntos), área (en puntos²) o número de una medida.
pub fn raw_value(kind: Kind, pts: &[Pt]) -> f64 {
    match kind {
        Kind::Distance | Kind::Polyline => seg_len(pts),
        Kind::Perimeter => {
            let mut closed = pts.to_vec();
            if let Some(&f) = pts.first() {
                closed.push(f);
            }
            seg_len(&closed)
        }
        Kind::Area => polygon_area(pts),
        Kind::Count => 1.0,
    }
}

/// Valor, unidad y texto de una medida con una escala.
pub fn evaluate(kind: Kind, pts: &[Pt], scale: &Scale) -> (f64, String, String) {
    let raw = raw_value(kind, pts);
    match kind {
        Kind::Area => (scale.area(raw), format!("{}²", scale.unit), scale.fmt_area(raw)),
        Kind::Count => (1.0, "ud".into(), String::new()),
        _ => (scale.distance(raw), scale.unit.clone(), scale.fmt_distance(raw)),
    }
}

/// Dibujo de la medida (contenido, caja y recursos).
fn draw(m: &NewMeasure, text: &str) -> (Vec<u8>, [f64; 4], Dict) {
    let (w, size) = (1.5 * m.px, 12.0 * m.px);
    let pts = m.points;
    let mut c = Vec::new();
    let mut rect = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in pts {
        grow(&mut rect, [p.x as f64, p.y as f64, p.x as f64, p.y as f64]);
    }
    let path = |c: &mut Vec<u8>, close: bool| {
        for (i, p) in pts.iter().enumerate() {
            pt_op(c, p.x as f64, p.y as f64, if i == 0 { b"m" } else { b"l" });
        }
        if close {
            c.extend_from_slice(b"h\n");
        }
    };
    let mut extra = None;
    match m.kind {
        Kind::Count => {
            // Círculo de color con el número en blanco.
            let p = pts[0];
            let r = 7.0 * m.px;
            let (cx, cy) = (p.x as f64, p.y as f64);
            rgb_op(&mut c, m.color, b"rg");
            let k = 0.552_284_75 * r;
            pt_op(&mut c, cx + r, cy, b"m");
            for (p1, p2, p3) in [
                ((cx + r, cy + k), (cx + k, cy + r), (cx, cy + r)),
                ((cx - k, cy + r), (cx - r, cy + k), (cx - r, cy)),
                ((cx - r, cy - k), (cx - k, cy - r), (cx, cy - r)),
                ((cx + k, cy - r), (cx + r, cy - k), (cx + r, cy)),
            ] {
                for (x, y) in [p1, p2, p3] {
                    write_real(x, &mut c);
                    c.push(b' ');
                    write_real(y, &mut c);
                    c.push(b' ');
                }
                c.extend_from_slice(b"c\n");
            }
            c.extend_from_slice(b"f\n");
            let num = m.number.max(1).to_string();
            let fs = size * if num.len() > 2 { 0.6 } else { 0.8 };
            let tw = crate::forms::text_width(&num, fs);
            c.extend_from_slice(b"BT /Helv ");
            write_real(fs, &mut c);
            c.extend_from_slice(b" Tf 1 1 1 rg 1 0 0 1 ");
            write_real(cx - tw / 2.0, &mut c);
            c.push(b' ');
            write_real(cy - fs * 0.35, &mut c);
            c.extend_from_slice(b" Tm ");
            crate::writer::write_string(&crate::forms::win_ansi(&num), &mut c);
            c.extend_from_slice(b" Tj ET\n");
            grow(&mut rect, [cx - r, cy - r, cx + r, cy + r]);
        }
        Kind::Area => {
            // Relleno translúcido, contorno y la medida en el centro.
            let mut gs = Dict::new();
            gs.insert(b"ca".to_vec(), Object::Real(0.15));
            let mut gss = Dict::new();
            gss.insert(b"GS0".to_vec(), Object::Dict(gs));
            extra = Some(gss);
            c.extend_from_slice(b"q /GS0 gs ");
            rgb_op(&mut c, m.color, b"rg");
            path(&mut c, true);
            c.extend_from_slice(b"f Q\n");
            rgb_op(&mut c, m.color, b"RG");
            write_real(w, &mut c);
            c.extend_from_slice(b" w 1 j\n");
            path(&mut c, true);
            c.extend_from_slice(b"S\n");
            let (cx, cy) = centroid(pts);
            grow(&mut rect, label_rgb(&mut c, text, cx, cy, size, m.color));
        }
        Kind::Perimeter => {
            rgb_op(&mut c, m.color, b"RG");
            write_real(w, &mut c);
            c.extend_from_slice(b" w 1 j [6 3] 0 d\n");
            path(&mut c, true);
            c.extend_from_slice(b"S\n");
            let (cx, cy) = centroid(pts);
            grow(&mut rect, label_rgb(&mut c, text, cx, cy, size, m.color));
        }
        Kind::Distance | Kind::Polyline => {
            rgb_op(&mut c, m.color, b"RG");
            write_real(w, &mut c);
            c.extend_from_slice(b" w 0 J 1 j\n");
            path(&mut c, false);
            // Topes en los extremos.
            let tick = 6.0 * m.px;
            let ends = [(pts[0], pts[1]), (pts[pts.len() - 1], pts[pts.len() - 2])];
            for (p, q) in ends {
                let (dx, dy) = ((q.x - p.x) as f64, (q.y - p.y) as f64);
                let l = dx.hypot(dy).max(1e-9);
                let (nx, ny) = (-dy / l * tick, dx / l * tick);
                pt_op(&mut c, p.x as f64 - nx, p.y as f64 - ny, b"m");
                pt_op(&mut c, p.x as f64 + nx, p.y as f64 + ny, b"l");
            }
            c.extend_from_slice(b"S\n");
            // Etiqueta sobre el tramo más largo, por encima de la línea.
            let (a, b) = pts
                .windows(2)
                .map(|w| (w[0], w[1]))
                .max_by(|x, y| {
                    let lx = ((x.1.x - x.0.x) as f64).hypot((x.1.y - x.0.y) as f64);
                    let ly = ((y.1.x - y.0.x) as f64).hypot((y.1.y - y.0.y) as f64);
                    lx.total_cmp(&ly)
                })
                .unwrap();
            let (dx, dy) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
            let l = dx.hypot(dy).max(1e-9);
            let (nx, ny) = (-dy / l, dx / l);
            let off = size * 0.9;
            let (mx, my) = (((a.x + b.x) / 2.0) as f64, ((a.y + b.y) / 2.0) as f64);
            let (lx, ly) = if ny >= 0.0 { (mx + nx * off, my + ny * off) } else { (mx - nx * off, my - ny * off) };
            grow(&mut rect, label_rgb(&mut c, text, lx, ly, size, m.color));
            rect = [rect[0] - tick, rect[1] - tick, rect[2] + tick, rect[3] + tick];
        }
    }
    let rect = [rect[0] - w, rect[1] - w, rect[2] + w, rect[3] + w];
    (c, rect, helv_resources(extra.map(|g| (&b"ExtGState"[..], g))))
}

/// Diccionario de la anotación (sin /P, /AP) para una medida.
fn annot_dict(m: &NewMeasure, rect: [f64; 4], text: &str, page_id: ObjRef) -> Dict {
    let pts = m.points;
    let coords = |v: &[Pt]| Object::Array(v.iter().flat_map(|p| [real(p.x as f64), real(p.y as f64)]).collect());
    let (subtype, it): (&[u8], Option<&[u8]>) = match m.kind {
        Kind::Distance => (b"Line", Some(b"LineDimension")),
        Kind::Polyline => (b"PolyLine", Some(b"PolyLineDimension")),
        Kind::Area => (b"Polygon", Some(b"PolygonDimension")),
        Kind::Perimeter => (b"PolyLine", Some(b"PolyLineDimension")),
        Kind::Count => (b"Circle", None),
    };
    let mut d = base_annot(subtype, rect, m.color, page_id);
    match m.kind {
        Kind::Distance => {
            d.insert(b"L".to_vec(), coords(&pts[..2]));
            d.insert(b"LE".to_vec(), Object::Array(vec![Object::Name(b"Butt".to_vec()), Object::Name(b"Butt".to_vec())]));
            d.insert(b"Cap".to_vec(), Object::Bool(true));
        }
        Kind::Polyline | Kind::Area => {
            d.insert(b"Vertices".to_vec(), coords(pts));
        }
        Kind::Perimeter => {
            let mut closed = pts.to_vec();
            closed.push(pts[0]);
            d.insert(b"Vertices".to_vec(), coords(&closed));
        }
        Kind::Count => {}
    }
    if let Some(it) = it {
        d.insert(b"IT".to_vec(), Object::Name(it.to_vec()));
        d.insert(b"Measure".to_vec(), Object::Dict(measure_dict(m.scale)));
    }
    if m.kind == Kind::Area {
        d.insert(b"IC".to_vec(), Object::Array(m.color.iter().map(|&v| real(v as f64)).collect()));
    }
    let contents = match (m.name.is_empty(), text.is_empty()) {
        (true, _) => text.to_string(),
        (false, true) => m.name.to_string(),
        (false, false) => format!("{}: {text}", m.name),
    };
    d.insert(b"Contents".to_vec(), Object::String(crate::forms::pdf_text(&contents)));
    if !m.group.is_empty() {
        d.insert(b"Subj".to_vec(), Object::String(crate::forms::pdf_text(m.group)));
    }
    let mut bs = Dict::new();
    bs.insert(b"W".to_vec(), real(1.5 * m.px));
    d.insert(b"BS".to_vec(), Object::Dict(bs));
    // Nuestros datos.
    let mut our = Dict::new();
    our.insert(b"Tipo".to_vec(), Object::Name(m.kind.name().to_vec()));
    our.insert(b"Puntos".to_vec(), coords(pts));
    our.insert(b"Grupo".to_vec(), Object::String(crate::forms::pdf_text(m.group)));
    our.insert(b"Nombre".to_vec(), Object::String(crate::forms::pdf_text(m.name)));
    our.insert(b"Px".to_vec(), Object::Real(m.px));
    our.insert(b"Numero".to_vec(), Object::Int(m.number as i64));
    our.insert(b"PorPt".to_vec(), Object::Real(m.scale.per_pt));
    our.insert(b"Unidad".to_vec(), Object::String(crate::forms::pdf_text(&m.scale.unit)));
    our.insert(b"Escala".to_vec(), Object::String(crate::forms::pdf_text(&m.scale.ratio)));
    our.insert(b"Confianza".to_vec(), Object::Name(m.scale.trust().key().as_bytes().to_vec()));
    d.insert(KEY.to_vec(), Object::Dict(our));
    d
}

/// Crea la medida (anotación con apariencia) en `up`.
fn build(doc: &Document, up: &mut Update, page: usize, m: &NewMeasure) -> Result<ObjRef> {
    if m.points.len() < m.kind.min_points() {
        return Err(Error::invalid("faltan puntos para la medida"));
    }
    let (_, _, text) = evaluate(m.kind, m.points, m.scale);
    if m.kind != Kind::Count && raw_value(m.kind, m.points) < 1e-6 {
        return Err(Error::invalid("la medida es nula"));
    }
    let pg = doc.page(page)?;
    let (c, rect, res) = draw(m, &text);
    let ap = up.add(appearance(rect, &c, res));
    let mut d = annot_dict(m, rect, &text, pg.id);
    set_ap(&mut d, ap);
    Ok(up.add(Object::Dict(d)))
}

/// Añade una medida a la página. Devuelve el PDF completo nuevo.
pub fn add(doc: &Document, page: usize, m: &NewMeasure) -> Result<Vec<u8>> {
    writable(doc)?;
    let mut up = Update::new(doc);
    let id = build(doc, &mut up, page, m)?;
    attach(doc, &mut up, page, id)?;
    up.apply(doc)
}

fn nums(doc: &Document, o: Option<&Object>) -> Vec<f64> {
    o.and_then(|o| doc.resolve(o).ok())
        .and_then(|r| r.as_array().map(|a| a.iter().filter_map(|v| v.as_f64()).collect()))
        .unwrap_or_default()
}

fn to_pts(v: &[f64]) -> Vec<Pt> {
    v.chunks_exact(2).map(|c| Pt::new(c[0] as f32, c[1] as f32)).collect()
}

/// Lee una medida de un diccionario de anotación (nuestra, o estándar de
/// otro programa).
fn read(doc: &Document, id: ObjRef, d: &Dict) -> Option<Measure> {
    let s = |o: Option<&Object>| o.and_then(|o| o.as_string()).map(text_string).unwrap_or_default();
    let rect = {
        let r = nums(doc, d.get(b"Rect"));
        if r.len() < 4 {
            return None;
        }
        [r[0].min(r[2]), r[1].min(r[3]), r[0].max(r[2]), r[1].max(r[3])]
    };
    let col = nums(doc, d.get(b"C"));
    let color = if col.len() >= 3 { [col[0] as f32, col[1] as f32, col[2] as f32] } else { crate::measure::MEASURE_RGB };
    if let Some(our) = d.get(KEY).and_then(|o| doc.resolve(o).ok()).and_then(|o| o.as_dict().cloned()) {
        let kind = Kind::from_name(our.get_name(b"Tipo")?)?;
        let points = to_pts(&nums(doc, our.get(b"Puntos")));
        let per_pt = our.get(b"PorPt").and_then(|o| o.as_f64()).unwrap_or(25.4 / 72.0);
        let scale = Scale {
            per_pt,
            unit: s(our.get(b"Unidad")),
            ratio: s(our.get(b"Escala")),
            source: ScaleSource::Pdf,
            guessed: false,
        };
        let (value, unit, label) = evaluate(kind, &points, &scale);
        let number = if kind == Kind::Count { our.get_int(b"Numero").unwrap_or(1).max(1) as usize } else { 0 };
        let trust = if kind == Kind::Count {
            Trust::Verified
        } else {
            // Las medidas de antes de guardar la fiabilidad: sin confirmar.
            our.get_name(b"Confianza").and_then(Trust::from_key).unwrap_or(Trust::Detected)
        };
        return Some(Measure {
            id,
            kind,
            points,
            value,
            unit,
            label,
            group: s(our.get(b"Grupo")),
            name: s(our.get(b"Nombre")),
            color,
            ratio: scale.ratio,
            rect,
            ours: true,
            number,
            trust,
        });
    }
    // Medida estándar de otro programa: /Measure con su factor X.
    let measure = d.get(b"Measure").and_then(|o| doc.resolve(o).ok())?;
    let md = measure.as_dict()?;
    let x = md.get(b"X").and_then(|o| doc.resolve(o).ok())?;
    let f = x.as_array()?.first().and_then(|o| doc.resolve(o).ok())?;
    let fd = f.as_dict()?;
    let per_pt = fd.get(b"C").and_then(|o| o.as_f64()).filter(|c| *c > 0.0)?;
    let unit = s(fd.get(b"U")).trim().to_string();
    let scale = Scale { per_pt, unit, ratio: s(md.get(b"R")), source: ScaleSource::Pdf, guessed: false };
    let (kind, points) = match d.get_name(b"Subtype")? {
        b"Line" => (Kind::Distance, to_pts(&nums(doc, d.get(b"L")))),
        b"PolyLine" => (Kind::Polyline, to_pts(&nums(doc, d.get(b"Vertices")))),
        b"Polygon" => (Kind::Area, to_pts(&nums(doc, d.get(b"Vertices")))),
        _ => return None,
    };
    if points.len() < kind.min_points() {
        return None;
    }
    let (value, unit, label) = evaluate(kind, &points, &scale);
    Some(Measure {
        id,
        kind,
        points,
        value,
        unit,
        label,
        group: s(d.get(b"Subj")),
        name: String::new(),
        color,
        ratio: scale.ratio,
        rect,
        ours: false,
        number: 0,
        trust: Trust::Pdf,
    })
}

/// Medidas de la página (en el orden en que están).
pub fn list(doc: &Document, page: usize) -> Vec<Measure> {
    let Ok(pg) = doc.page(page) else { return Vec::new() };
    let Some(annots) = pg.dict.get(b"Annots").and_then(|o| doc.resolve(o).ok()) else { return Vec::new() };
    let Some(arr) = annots.as_array() else { return Vec::new() };
    arr.iter()
        .filter_map(|o| {
            let id = o.as_objref()?;
            let obj = doc.get(id).ok()?;
            read(doc, id, obj.as_dict()?)
        })
        .collect()
}

/// Datos que se pueden cambiar al rehacer una medida.
struct Meta<'a> {
    group: &'a str,
    name: &'a str,
    color: [f32; 3],
    /// Número nuevo de un conteo (al pasar a otro grupo).
    number: Option<usize>,
}

/// Rehace una medida nuestra con otros datos (escala, grupo, nombre, color).
fn rebuild(doc: &Document, up: &mut Update, page: usize, old: &Measure, scale: &Scale, meta: Meta) -> Result<()> {
    let obj = doc.get(old.id)?;
    let od = obj.as_dict().ok_or_else(|| Error::invalid("no es una anotación"))?;
    let our = od.get(KEY).and_then(|o| doc.resolve(o).ok()).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
    let px = our.get(b"Px").and_then(|o| o.as_f64()).unwrap_or(1.0);
    let number = meta.number.unwrap_or_else(|| our.get_int(b"Numero").unwrap_or(1).max(1) as usize);
    let m = NewMeasure {
        kind: old.kind,
        points: &old.points,
        scale,
        px,
        group: meta.group,
        name: meta.name,
        color: meta.color,
        number,
    };
    let (_, _, text) = evaluate(m.kind, m.points, scale);
    let pg = doc.page(page)?;
    let (c, rect, res) = draw(&m, &text);
    let ap = up.add(appearance(rect, &c, res));
    let mut d = annot_dict(&m, rect, &text, pg.id);
    // Se conservan las marcas y opciones de la anotación original.
    for k in [&b"F"[..], b"NM", b"M", b"CreationDate", b"T", b"Popup"] {
        if let Some(v) = od.get(k) {
            d.insert(k.to_vec(), v.clone());
        }
    }
    set_ap(&mut d, ap);
    up.set(old.id, Object::Dict(d));
    Ok(())
}

/// La página cambió de escala: sus medidas (de este programa o estándar)
/// se recalculan con la nueva. Las de conteo no dependen de la escala.
pub fn rescale(doc: &Document, page: usize, scale: &Scale) -> Result<Vec<u8>> {
    rescale_where(doc, page, &|_| true, scale)
}

/// Como [`rescale`], solo para las medidas que cumplen `keep` (las de una
/// zona de la hoja).
pub fn rescale_where(doc: &Document, page: usize, keep: &dyn Fn(&Measure) -> bool, scale: &Scale) -> Result<Vec<u8>> {
    writable(doc)?;
    let ms: Vec<Measure> = list(doc, page).into_iter().filter(|m| m.kind != Kind::Count && keep(m)).collect();
    let mut up = Update::new(doc);
    for m in &ms {
        rebuild(doc, &mut up, page, m, scale, Meta { group: &m.group, name: &m.name, color: m.color, number: None })?;
    }
    up.apply(doc)
}

/// Cambia el grupo, el nombre y/o el color de una medida. Un conteo que
/// pasa a otro grupo toma el siguiente número de ese grupo.
pub fn set_meta(
    doc: &Document,
    page: usize,
    id: ObjRef,
    group: Option<&str>,
    name: Option<&str>,
    color: Option<[f32; 3]>,
) -> Result<Vec<u8>> {
    writable(doc)?;
    let m = list(doc, page).into_iter().find(|m| m.id == id).ok_or_else(|| Error::invalid("esa medida no está en la página"))?;
    let obj = doc.get(id)?;
    let our = obj.as_dict().and_then(|d| d.get(KEY)).and_then(|o| doc.resolve(o).ok()).and_then(|o| o.as_dict().cloned());
    let scale = match &our {
        Some(o) => Scale {
            per_pt: o.get(b"PorPt").and_then(|v| v.as_f64()).unwrap_or(25.4 / 72.0),
            unit: o.get(b"Unidad").and_then(|v| v.as_string()).map(text_string).unwrap_or_default(),
            ratio: m.ratio.clone(),
            // Se conserva la fiabilidad que tenía.
            source: m.trust.source(),
            guessed: false,
        },
        None => {
            // Medida estándar de otro programa: se deduce su escala de su
            // valor (al reagruparla pasa a ser nuestra, con la misma escala).
            let raw = raw_value(m.kind, &m.points).max(1e-12);
            let per_pt = match m.kind {
                Kind::Area => (m.value / raw).sqrt(),
                _ => m.value / raw,
            };
            Scale { per_pt, unit: m.unit.trim_end_matches('²').to_string(), ratio: m.ratio.clone(), source: ScaleSource::Pdf, guessed: false }
        }
    };
    let group = group.unwrap_or(&m.group);
    let number = (m.kind == Kind::Count && group != m.group).then(|| next_count(doc, page, group));
    let meta = Meta { group, name: name.unwrap_or(&m.name), color: color.unwrap_or(m.color), number };
    let mut up = Update::new(doc);
    rebuild(doc, &mut up, page, &m, &scale, meta)?;
    up.apply(doc)
}

/// Siguiente número de conteo del grupo en la página.
pub fn next_count(doc: &Document, page: usize, group: &str) -> usize {
    list(doc, page).iter().filter(|m| m.kind == Kind::Count && m.group == group).count() + 1
}

// ----------------------------------------------------------------------
// Totales y exportación
// ----------------------------------------------------------------------

/// Total de un grupo para un tipo de magnitud (todas las longitudes juntas,
/// todas las superficies, todos los conteos), con su unidad.
#[derive(Clone, Debug, PartialEq)]
pub struct Total {
    pub group: String,
    pub unit: String,
    pub value: f64,
    pub count: usize,
}

/// Totales por grupo y unidad (las longitudes y las superficies no se mezclan).
pub fn totals<'a>(ms: impl IntoIterator<Item = &'a Measure>) -> Vec<Total> {
    let mut out: Vec<Total> = Vec::new();
    for m in ms {
        match out.iter_mut().find(|t| t.group == m.group && t.unit == m.unit) {
            Some(t) => {
                t.value += m.value;
                t.count += 1;
            }
            None => out.push(Total { group: m.group.clone(), unit: m.unit.clone(), value: m.value, count: 1 }),
        }
    }
    out
}

/// Textos y formato de la exportación CSV (para traducirla desde la interfaz).
pub struct CsvText {
    /// Cabecera: hoja, grupo, nombre, tipo, valor, unidad, escala, fiabilidad.
    pub header: [&'static str; 8],
    /// Título de la tabla de totales.
    pub totals: &'static str,
    /// Cabecera de totales: grupo, cantidad, total, unidad.
    pub totals_header: [&'static str; 4],
    /// Separador de columnas (';' donde la coma es decimal).
    pub sep: char,
    /// Coma decimal (Excel en español, alemán, francés...) o punto (inglés).
    pub decimal_comma: bool,
    pub kind: fn(Kind) -> &'static str,
    pub trust: fn(Trust) -> &'static str,
    /// Nombre de la unidad ("ud" se guarda en español).
    pub unit: fn(&str) -> &str,
}

impl CsvText {
    /// En español, como siempre.
    pub const ES: CsvText = CsvText {
        header: ["Hoja", "Grupo", "Nombre", "Tipo", "Valor", "Unidad", "Escala", "Fiabilidad"],
        totals: "Totales",
        totals_header: ["Grupo", "Cantidad", "Total", "Unidad"],
        sep: ';',
        decimal_comma: true,
        kind: Kind::label,
        trust: Trust::label,
        unit: same_unit,
    };
}

fn same_unit(u: &str) -> &str {
    u
}

/// CSV que abre tal cual el Excel en español: separado por punto y coma,
/// coma decimal y con BOM UTF-8 (para los acentos). `ms` = (hoja, medida).
pub fn csv(ms: &[(usize, Measure)]) -> String {
    csv_with(ms, &CsvText::ES)
}

/// CSV con los textos y el formato de `t` (BOM UTF-8 siempre, por los acentos).
pub fn csv_with(ms: &[(usize, Measure)], t: &CsvText) -> String {
    let sep = t.sep.to_string();
    let num = |v: f64, dec: usize| {
        let s = fmt_num(v, dec);
        if t.decimal_comma { s } else { s.replace(',', ".") }
    };
    let field = |s: &str| {
        if s.contains(t.sep) || s.contains(['"', '\n', '\r']) {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_string()
        }
    };
    let mut s = String::from("\u{FEFF}");
    s.push_str(&t.header.join(&sep));
    s.push_str("\r\n");
    for (page, m) in ms {
        let trust = if m.kind == Kind::Count { "" } else { (t.trust)(m.trust) };
        let row = [
            (page + 1).to_string(),
            field(&m.group),
            field(&m.name),
            (t.kind)(m.kind).to_string(),
            num(m.value, if m.kind == Kind::Count { 0 } else { 3 }),
            field((t.unit)(&m.unit)),
            field(&m.ratio),
            trust.to_string(),
        ];
        s.push_str(&row.join(&sep));
        s.push_str("\r\n");
    }
    s.push_str("\r\n");
    s.push_str(t.totals);
    s.push_str("\r\n");
    s.push_str(&t.totals_header.join(&sep));
    s.push_str("\r\n");
    for tot in totals(ms.iter().map(|(_, m)| m)) {
        let dec = if tot.unit == "ud" { 0 } else { 3 };
        let row = [field(&tot.group), tot.count.to_string(), num(tot.value, dec), field((t.unit)(&tot.unit))];
        s.push_str(&row.join(&sep));
        s.push_str("\r\n");
    }
    s
}
