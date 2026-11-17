//! Medir sobre la página: la escala (la que declara el propio PDF, una
//! calibrada por el usuario o, a falta de ambas, milímetros de papel) y las
//! anotaciones de medida (distancia y área) con su diccionario /Measure, que
//! Acrobat reconoce como medidas.

use crate::annot::{appearance, attach, base_annot, pt_op, real, rgb_op, set_ap, writable};
use crate::document::{text_string, Document};
use crate::error::{Error, Result};
use crate::object::{Dict, Object};
use crate::render::geom::Pt;
use crate::writer::{write_real, write_string, Update};

/// Puntos PDF por metro de papel.
const PT_PER_M: f64 = 72.0 / 0.0254;

/// De dónde sale la escala.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScaleSource {
    /// Declarada por el PDF (/VP con /Measure).
    Pdf,
    /// Calibrada por el usuario.
    Calibrated,
    /// Sin escala: se mide el papel.
    Paper,
}

/// Escala de medida.
#[derive(Clone, Debug, PartialEq)]
pub struct Scale {
    /// Unidades reales por punto PDF.
    pub per_pt: f64,
    /// Unidad ("m", "mm", "ft"...).
    pub unit: String,
    /// Texto de la escala ("1:50", "1 in = 10 ft"...).
    pub ratio: String,
    pub source: ScaleSource,
}

impl Scale {
    /// Sin escala: milímetros sobre el papel.
    pub fn paper() -> Scale {
        Scale { per_pt: 25.4 / 72.0, unit: "mm".into(), ratio: "papel".into(), source: ScaleSource::Paper }
    }

    /// Escala 1:n con el dibujo a su tamaño de papel; mide en metros.
    pub fn ratio(n: f64) -> Scale {
        Scale { per_pt: n / PT_PER_M, unit: "m".into(), ratio: format!("1:{}", fmt_num(n, 0)), source: ScaleSource::Calibrated }
    }

    /// Calibrada: `pts` puntos de la página miden `real_m` metros.
    pub fn calibrated(pts: f64, real_m: f64) -> Scale {
        let per_pt = real_m / pts.max(1e-9);
        let n = per_pt * PT_PER_M;
        // Escala equivalente, redondeada a algo legible (1:49,7 → 1:50).
        let round = if n >= 20.0 { n.round() } else { (n * 10.0).round() / 10.0 };
        Scale { per_pt, unit: "m".into(), ratio: format!("≈1:{}", fmt_num(round, if n >= 20.0 { 0 } else { 1 })), source: ScaleSource::Calibrated }
    }

    pub fn distance(&self, pts: f64) -> f64 {
        pts * self.per_pt
    }

    pub fn area(&self, pt2: f64) -> f64 {
        pt2 * self.per_pt * self.per_pt
    }

    fn decimals(&self, v: f64) -> usize {
        match self.unit.as_str() {
            "mm" => usize::from(v < 100.0),
            _ if v >= 1000.0 => 0,
            _ if v >= 100.0 => 1,
            _ => 2,
        }
    }

    /// "3,45 m".
    pub fn fmt_distance(&self, pts: f64) -> String {
        let v = self.distance(pts);
        format!("{} {}", fmt_num(v, self.decimals(v)), self.unit)
    }

    /// "12,30 m²".
    pub fn fmt_area(&self, pt2: f64) -> String {
        let v = self.area(pt2);
        format!("{} {}²", fmt_num(v, self.decimals(v)), self.unit)
    }
}

/// Número con coma decimal ("3,45").
pub fn fmt_num(v: f64, decimals: usize) -> String {
    format!("{v:.decimals$}").replace('.', ",")
}

/// Lo que se escribe al calibrar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Calibration {
    /// Una longitud real, en metros.
    Length(f64),
    /// Una escala 1:n.
    Ratio(f64),
}

/// Entiende "3,5", "3.5 m", "350 cm", "3500mm", "12 ft", "1:50" o "1/50".
pub fn parse_calibration(s: &str) -> Option<Calibration> {
    let t = s.trim().to_lowercase().replace(',', ".").replace(' ', "");
    if let Some(r) = t.strip_prefix("1:").or_else(|| t.strip_prefix("1/")) {
        let n: f64 = r.parse().ok()?;
        return (n > 0.0).then_some(Calibration::Ratio(n));
    }
    let units: [(&str, f64); 7] =
        [("mm", 0.001), ("cm", 0.01), ("km", 1000.0), ("m", 1.0), ("ft", 0.3048), ("in", 0.0254), ("\"", 0.0254)];
    let (num, k) = units
        .iter()
        .find_map(|(u, k)| t.strip_suffix(u).map(|n| (n.to_string(), *k)))
        .unwrap_or((t.clone(), 1.0));
    let v: f64 = num.parse().ok()?;
    (v > 0.0).then_some(Calibration::Length(v * k))
}

/// Escala que el PDF declara para el punto `p` de la página (/VP con un
/// /Measure rectilíneo). Si hay varias zonas, gana la última que lo contenga.
pub fn scale_at(doc: &Document, page: usize, p: Pt) -> Option<Scale> {
    let pg = doc.page(page).ok()?;
    let vp = doc.resolve(pg.dict.get(b"VP")?).ok()?;
    let mut found = None;
    for v in vp.as_array()? {
        let Ok(v) = doc.resolve(v) else { continue };
        let Some(d) = v.as_dict() else { continue };
        let nums = |o: Option<&Object>| -> Vec<f64> {
            o.and_then(|o| doc.resolve(o).ok())
                .and_then(|r| r.as_array().map(|a| a.iter().filter_map(|x| x.as_f64()).collect()))
                .unwrap_or_default()
        };
        let b = nums(d.get(b"BBox"));
        if b.len() == 4 {
            let (x0, x1) = (b[0].min(b[2]), b[0].max(b[2]));
            let (y0, y1) = (b[1].min(b[3]), b[1].max(b[3]));
            let (x, y) = (p.x as f64, p.y as f64);
            if x < x0 || x > x1 || y < y0 || y > y1 {
                continue;
            }
        }
        let Some(m) = d.get(b"Measure").and_then(|o| doc.resolve(o).ok()) else { continue };
        let Some(m) = m.as_dict() else { continue };
        if m.get_name(b"Subtype").is_some_and(|s| s != b"RL") {
            continue;
        }
        let Some(x) = m.get(b"X").and_then(|o| doc.resolve(o).ok()) else { continue };
        let Some(fmt) = x.as_array().and_then(|a| a.first()).and_then(|o| doc.resolve(o).ok()) else { continue };
        let Some(fd) = fmt.as_dict() else { continue };
        let Some(c) = fd.get(b"C").and_then(|o| o.as_f64()).filter(|c| *c > 0.0) else { continue };
        let unit = fd.get(b"U").and_then(|o| o.as_string()).map(text_string).unwrap_or_default();
        let ratio = m.get(b"R").and_then(|o| o.as_string()).map(text_string).unwrap_or_default();
        let ratio = ratio.trim().to_string();
        found = Some(if unit.trim().is_empty() {
            unitless(c, ratio)
        } else {
            Scale { per_pt: c, unit: unit.trim().to_string(), ratio, source: ScaleSource::Pdf }
        });
    }
    found
}

/// Escalas de plano habituales.
const COMMON: [f64; 22] = [
    1.0, 2.0, 5.0, 10.0, 20.0, 25.0, 50.0, 75.0, 100.0, 125.0, 150.0, 200.0, 250.0, 300.0, 400.0, 500.0, 750.0,
    1000.0, 1500.0, 2000.0, 2500.0, 5000.0,
];

/// Escala sin unidad (AutoCAD la deja a veces en blanco: dibujo "sin
/// unidades"). Si el factor es justo milímetros a una escala habitual
/// (1 pt = 0,3528 mm × 1000 → 1:1000), casi seguro el dibujo está en
/// milímetros: se mide en metros y se indica que es una suposición. Si no,
/// se mide en "ud" (unidades del dibujo) hasta que el usuario calibre.
fn unitless(c: f64, ratio: String) -> Scale {
    let k = c / (25.4 / 72.0);
    if let Some(&n) = COMMON.iter().find(|&&n| (k - n).abs() <= n * 0.002) {
        let r = if ratio.is_empty() { format!("1:{}", fmt_num(n, 0)) } else { ratio };
        return Scale { per_pt: c / 1000.0, unit: "m".into(), ratio: format!("{r} (mm supuestos)"), source: ScaleSource::Pdf };
    }
    Scale { per_pt: c, unit: "ud".into(), ratio, source: ScaleSource::Pdf }
}

/// Área (en puntos²) de un polígono.
pub fn polygon_area(pts: &[Pt]) -> f64 {
    let n = pts.len();
    if n < 3 {
        return 0.0;
    }
    let mut s = 0.0;
    for i in 0..n {
        let (a, b) = (pts[i], pts[(i + 1) % n]);
        s += a.x as f64 * b.y as f64 - b.x as f64 * a.y as f64;
    }
    (s / 2.0).abs()
}

/// Centro de gravedad de un polígono (para poner la etiqueta dentro).
fn centroid(pts: &[Pt]) -> (f64, f64) {
    let n = pts.len();
    let (mut a, mut cx, mut cy) = (0.0, 0.0, 0.0);
    for i in 0..n {
        let (p, q) = (pts[i], pts[(i + 1) % n]);
        let c = p.x as f64 * q.y as f64 - q.x as f64 * p.y as f64;
        a += c;
        cx += (p.x as f64 + q.x as f64) * c;
        cy += (p.y as f64 + q.y as f64) * c;
    }
    if a.abs() < 1e-9 {
        let k = n.max(1) as f64;
        return (
            pts.iter().map(|p| p.x as f64).sum::<f64>() / k,
            pts.iter().map(|p| p.y as f64).sum::<f64>() / k,
        );
    }
    (cx / (3.0 * a), cy / (3.0 * a))
}

/// Color de las medidas.
const MEASURE_RGB: [f32; 3] = [0.0, 0.36, 0.85];

/// Diccionario /Measure de una escala.
fn measure_dict(s: &Scale) -> Dict {
    let fmt = |u: &str, c: f64| {
        let mut f = Dict::new();
        f.insert(b"Type".to_vec(), Object::Name(b"NumberFormat".to_vec()));
        f.insert(b"U".to_vec(), Object::String(crate::forms::pdf_text(u)));
        f.insert(b"C".to_vec(), Object::Real(c));
        f.insert(b"D".to_vec(), Object::Int(100));
        Object::Array(vec![Object::Dict(f)])
    };
    let mut m = Dict::new();
    m.insert(b"Type".to_vec(), Object::Name(b"Measure".to_vec()));
    m.insert(b"Subtype".to_vec(), Object::Name(b"RL".to_vec()));
    // Solo la escala ("1:1000"), sin las aclaraciones para la pantalla.
    let r = s.ratio.split(" (").next().unwrap_or("");
    m.insert(b"R".to_vec(), Object::String(crate::forms::pdf_text(r)));
    m.insert(b"X".to_vec(), fmt(&s.unit, s.per_pt));
    m.insert(b"D".to_vec(), fmt(&s.unit, 1.0));
    m.insert(b"A".to_vec(), fmt(&format!("{}²", s.unit), 1.0));
    m
}

/// Etiqueta con fondo blanco centrada en (cx, cy). Devuelve su caja.
fn label(c: &mut Vec<u8>, text: &str, cx: f64, cy: f64, size: f64) -> [f64; 4] {
    let w = crate::forms::text_width(text, size);
    let pad = size * 0.3;
    let (x0, y0) = (cx - w / 2.0 - pad, cy - size * 0.5 - pad);
    let (x1, y1) = (cx + w / 2.0 + pad, cy + size * 0.5 + pad);
    c.extend_from_slice(b"q 1 1 1 rg\n");
    for v in [x0, y0, x1 - x0, y1 - y0] {
        write_real(v, c);
        c.push(b' ');
    }
    c.extend_from_slice(b"re f Q\n");
    rgb_op(c, MEASURE_RGB, b"rg");
    c.extend_from_slice(b"BT /Helv ");
    write_real(size, c);
    c.extend_from_slice(b" Tf 1 0 0 1 ");
    write_real(cx - w / 2.0, c);
    c.push(b' ');
    write_real(cy - size * 0.35, c);
    c.extend_from_slice(b" Tm ");
    write_string(&crate::forms::win_ansi(text), c);
    c.extend_from_slice(b" Tj ET\n");
    [x0, y0, x1, y1]
}

fn helv_resources(extra: Option<(&[u8], Dict)>) -> Dict {
    let mut helv = Dict::new();
    helv.insert(b"Type".to_vec(), Object::Name(b"Font".to_vec()));
    helv.insert(b"Subtype".to_vec(), Object::Name(b"Type1".to_vec()));
    helv.insert(b"BaseFont".to_vec(), Object::Name(b"Helvetica".to_vec()));
    helv.insert(b"Encoding".to_vec(), Object::Name(b"WinAnsiEncoding".to_vec()));
    let mut fonts = Dict::new();
    fonts.insert(b"Helv".to_vec(), Object::Dict(helv));
    let mut res = Dict::new();
    res.insert(b"Font".to_vec(), Object::Dict(fonts));
    if let Some((k, d)) = extra {
        res.insert(k.to_vec(), Object::Dict(d));
    }
    res
}

fn grow(r: &mut [f64; 4], b: [f64; 4]) {
    r[0] = r[0].min(b[0]);
    r[1] = r[1].min(b[1]);
    r[2] = r[2].max(b[2]);
    r[3] = r[3].max(b[3]);
}

/// Cota entre `a` y `b` con su medida escrita. `px` = puntos de la página
/// por píxel de pantalla al crearla (para que trazo y letra se vean bien a
/// ese zoom). Devuelve el PDF completo nuevo.
pub fn add_distance(doc: &Document, page: usize, a: Pt, b: Pt, scale: &Scale, px: f64) -> Result<Vec<u8>> {
    writable(doc)?;
    let pg = doc.page(page)?;
    let (ax, ay, bx, by) = (a.x as f64, a.y as f64, b.x as f64, b.y as f64);
    let len = (bx - ax).hypot(by - ay);
    if len < 1e-3 {
        return Err(Error::invalid("la medida es demasiado corta"));
    }
    let text = scale.fmt_distance(len);
    let (w, tick, size) = (1.5 * px, 6.0 * px, 12.0 * px);
    // Perpendicular unitaria.
    let (nx, ny) = (-(by - ay) / len, (bx - ax) / len);
    let mut c = Vec::new();
    rgb_op(&mut c, MEASURE_RGB, b"RG");
    write_real(w, &mut c);
    c.extend_from_slice(b" w 0 J\n");
    pt_op(&mut c, ax, ay, b"m");
    pt_op(&mut c, bx, by, b"l");
    for (x, y) in [(ax, ay), (bx, by)] {
        pt_op(&mut c, x - nx * tick, y - ny * tick, b"m");
        pt_op(&mut c, x + nx * tick, y + ny * tick, b"l");
    }
    c.extend_from_slice(b"S\n");
    // Etiqueta encima del centro de la cota.
    let off = size * 0.9;
    let (lx, ly) = ((ax + bx) / 2.0, (ay + by) / 2.0);
    let (lx, ly) = if ny >= 0.0 { (lx + nx * off, ly + ny * off) } else { (lx - nx * off, ly - ny * off) };
    let lb = label(&mut c, &text, lx, ly, size);
    let m = tick + w;
    let mut rect = [ax.min(bx) - m, ay.min(by) - m, ax.max(bx) + m, ay.max(by) + m];
    grow(&mut rect, lb);

    let mut up = Update::new(doc);
    let ap = up.add(appearance(rect, &c, helv_resources(None)));
    let mut d = base_annot(b"Line", rect, MEASURE_RGB, pg.id);
    d.insert(b"L".to_vec(), Object::Array(vec![real(ax), real(ay), real(bx), real(by)]));
    d.insert(b"LE".to_vec(), Object::Array(vec![Object::Name(b"Butt".to_vec()), Object::Name(b"Butt".to_vec())]));
    d.insert(b"IT".to_vec(), Object::Name(b"LineDimension".to_vec()));
    d.insert(b"Cap".to_vec(), Object::Bool(true));
    d.insert(b"Contents".to_vec(), Object::String(crate::forms::pdf_text(&text)));
    d.insert(b"Measure".to_vec(), Object::Dict(measure_dict(scale)));
    let mut bs = Dict::new();
    bs.insert(b"W".to_vec(), real(w));
    d.insert(b"BS".to_vec(), Object::Dict(bs));
    set_ap(&mut d, ap);
    let annot = up.add(Object::Dict(d));
    attach(doc, &mut up, page, annot)?;
    up.apply(doc)
}

/// Área del polígono `pts` (sombreada) con su medida escrita en el centro.
pub fn add_area(doc: &Document, page: usize, pts: &[Pt], scale: &Scale, px: f64) -> Result<Vec<u8>> {
    writable(doc)?;
    if pts.len() < 3 {
        return Err(Error::invalid("hacen falta al menos tres puntos"));
    }
    let pg = doc.page(page)?;
    let area = polygon_area(pts);
    if area < 1e-6 {
        return Err(Error::invalid("el área es nula"));
    }
    let text = scale.fmt_area(area);
    let (w, size) = (1.5 * px, 12.0 * px);
    let mut c = Vec::new();
    // Relleno translúcido y contorno.
    c.extend_from_slice(b"q /GS0 gs ");
    rgb_op(&mut c, MEASURE_RGB, b"rg");
    for (i, p) in pts.iter().enumerate() {
        pt_op(&mut c, p.x as f64, p.y as f64, if i == 0 { b"m" } else { b"l" });
    }
    c.extend_from_slice(b"h f Q\n");
    rgb_op(&mut c, MEASURE_RGB, b"RG");
    write_real(w, &mut c);
    c.extend_from_slice(b" w 1 j\n");
    for (i, p) in pts.iter().enumerate() {
        pt_op(&mut c, p.x as f64, p.y as f64, if i == 0 { b"m" } else { b"l" });
    }
    c.extend_from_slice(b"h S\n");
    let (cx, cy) = centroid(pts);
    let lb = label(&mut c, &text, cx, cy, size);
    let mut rect = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in pts {
        grow(&mut rect, [p.x as f64, p.y as f64, p.x as f64, p.y as f64]);
    }
    rect = [rect[0] - w, rect[1] - w, rect[2] + w, rect[3] + w];
    grow(&mut rect, lb);

    let mut gs = Dict::new();
    gs.insert(b"ca".to_vec(), Object::Real(0.15));
    let mut gss = Dict::new();
    gss.insert(b"GS0".to_vec(), Object::Dict(gs));
    let mut up = Update::new(doc);
    let ap = up.add(appearance(rect, &c, helv_resources(Some((b"ExtGState", gss)))));
    let mut d = base_annot(b"Polygon", rect, MEASURE_RGB, pg.id);
    d.insert(
        b"Vertices".to_vec(),
        Object::Array(pts.iter().flat_map(|p| [real(p.x as f64), real(p.y as f64)]).collect()),
    );
    d.insert(b"IT".to_vec(), Object::Name(b"PolygonDimension".to_vec()));
    d.insert(b"Contents".to_vec(), Object::String(crate::forms::pdf_text(&text)));
    d.insert(b"Measure".to_vec(), Object::Dict(measure_dict(scale)));
    d.insert(b"IC".to_vec(), Object::Array(MEASURE_RGB.iter().map(|&v| real(v as f64)).collect()));
    let mut bs = Dict::new();
    bs.insert(b"W".to_vec(), real(w));
    d.insert(b"BS".to_vec(), Object::Dict(bs));
    set_ap(&mut d, ap);
    let annot = up.add(Object::Dict(d));
    attach(doc, &mut up, page, annot)?;
    up.apply(doc)
}
