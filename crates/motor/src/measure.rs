//! Medir sobre la página: la escala (la que declara el propio PDF, una
//! calibrada por el usuario o, a falta de ambas, milímetros de papel) y las
//! anotaciones de medida (distancia y área) con su diccionario /Measure, que
//! Acrobat reconoce como medidas.

use crate::annot::{real, rgb_op, writable};
use crate::document::{text_string, Document};
use crate::error::Result;
use crate::object::{Dict, Object};
use crate::render::geom::Pt;
use crate::writer::{write_real, write_string, Update};

/// Puntos PDF por metro de papel.
pub const PT_PER_M: f64 = 72.0 / 0.0254;

/// Nombre de la zona de escala que escribimos al calibrar una hoja.
const CALIBRATED: &str = "Calibrada";
/// En una zona calibrada de un plano con dibujos a distinta escala: dónde
/// está la escala del dibujo a la que se refiere (la zona exacta es la de
/// esa escala; el recuadro /BBox es aproximado, para otros programas).
const ZONE: &[u8] = b"CotaPDFZona";

/// De dónde sale la escala.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScaleSource {
    /// Declarada por el PDF (/VP con /Measure).
    Pdf,
    /// Calibrada por el usuario.
    Calibrated,
    /// Escala gráfica dibujada en el plano (barra con 0, 10, 50... m).
    Bar,
    /// Rótulo de escala del plano ("ESCALA 1:100").
    Text,
    /// Sin escala: se mide el papel.
    Paper,
}

/// Cuánto fiarse de una escala (de peor a mejor).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Trust {
    /// Sin escala: se mide el papel.
    None,
    /// Encontrada en el dibujo (barra o rótulo) o con la unidad supuesta:
    /// probablemente bien, pero nadie la ha confirmado.
    Detected,
    /// Declarada por el propio PDF, con su unidad.
    Pdf,
    /// Calibrada o confirmada por el usuario.
    Verified,
}

impl Trust {
    /// Para el usuario.
    pub fn label(self) -> &'static str {
        match self {
            Trust::Verified => "Verificada",
            Trust::Pdf => "Del PDF",
            Trust::Detected => "Sin confirmar",
            Trust::None => "Sin escala",
        }
    }

    /// Como se guarda en el PDF.
    pub fn key(self) -> &'static str {
        match self {
            Trust::Verified => "Verificada",
            Trust::Pdf => "PDF",
            Trust::Detected => "Detectada",
            Trust::None => "SinEscala",
        }
    }

    pub fn from_key(k: &[u8]) -> Option<Trust> {
        [Trust::Verified, Trust::Pdf, Trust::Detected, Trust::None].into_iter().find(|t| t.key().as_bytes() == k)
    }

    /// Origen de escala equivalente (para rehacer una medida con la misma
    /// fiabilidad que tenía).
    pub fn source(self) -> ScaleSource {
        match self {
            Trust::Verified => ScaleSource::Calibrated,
            Trust::Pdf => ScaleSource::Pdf,
            Trust::Detected => ScaleSource::Bar,
            Trust::None => ScaleSource::Paper,
        }
    }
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
    /// La unidad es una suposición (el PDF no la decía).
    pub guessed: bool,
}

impl Scale {
    /// Sin escala: milímetros sobre el papel.
    pub fn paper() -> Scale {
        Scale { per_pt: 25.4 / 72.0, unit: "mm".into(), ratio: "papel".into(), source: ScaleSource::Paper, guessed: false }
    }

    /// Cuánto fiarse de ella.
    pub fn trust(&self) -> Trust {
        match self.source {
            ScaleSource::Calibrated => Trust::Verified,
            ScaleSource::Pdf if !self.guessed => Trust::Pdf,
            ScaleSource::Pdf | ScaleSource::Bar | ScaleSource::Text => Trust::Detected,
            ScaleSource::Paper => Trust::None,
        }
    }

    /// Aviso si hay algo que no encaja (el rótulo contradice a la barra, la
    /// unidad es supuesta...).
    pub fn warning(&self) -> Option<String> {
        if self.source == ScaleSource::Calibrated {
            return None;
        }
        if let Some(i) = self.ratio.find("(el rótulo dice") {
            return Some(format!("la barra y el rótulo no coinciden {}", &self.ratio[i..]));
        }
        if self.guessed {
            return Some(if self.unit == "ud" {
                "el PDF no dice la unidad: calibra para medir en metros".into()
            } else {
                "el PDF no dice la unidad: se suponen milímetros".into()
            });
        }
        None
    }

    /// La misma escala, confirmada por el usuario ("es correcta").
    pub fn confirmed(&self) -> Scale {
        let ratio = match self.ratio.find(" (") {
            Some(i) => self.ratio[..i].to_string(),
            None => self.ratio.clone(),
        };
        Scale { per_pt: self.per_pt, unit: self.unit.clone(), ratio, source: ScaleSource::Calibrated, guessed: false }
    }

    /// Escala 1:n con el dibujo a su tamaño de papel; mide en metros.
    pub fn ratio(n: f64) -> Scale {
        Scale { per_pt: n / PT_PER_M, unit: "m".into(), ratio: format!("1:{}", fmt_num(n, 0)), source: ScaleSource::Calibrated, guessed: false }
    }

    /// Calibrada: `pts` puntos de la página miden `real_m` metros.
    pub fn calibrated(pts: f64, real_m: f64) -> Scale {
        let per_pt = real_m / pts.max(1e-9);
        let n = per_pt * PT_PER_M;
        // Escala equivalente, redondeada a algo legible (1:49,7 → 1:50).
        let round = if n >= 20.0 { n.round() } else { (n * 10.0).round() / 10.0 };
        Scale { per_pt, unit: "m".into(), ratio: format!("≈1:{}", fmt_num(round, if n >= 20.0 { 0 } else { 1 })), source: ScaleSource::Calibrated, guessed: false }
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
    viewport_at(doc, page, p).map(|v| v.0)
}

/// Como [`scale_at`], con el recuadro de la zona (si lo tiene).
pub fn viewport_at(doc: &Document, page: usize, p: Pt) -> Option<(Scale, Option<[f64; 4]>)> {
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
        if d.get(ZONE).is_some() {
            // Zona de un dibujo concreto: se busca por su escala (zone_scales).
            continue;
        }
        let b = nums(d.get(b"BBox"));
        let mut bbox = None;
        if b.len() == 4 {
            let (x0, x1) = (b[0].min(b[2]), b[0].max(b[2]));
            let (y0, y1) = (b[1].min(b[3]), b[1].max(b[3]));
            let (x, y) = (p.x as f64, p.y as f64);
            if x < x0 || x > x1 || y < y0 || y > y1 {
                continue;
            }
            bbox = Some([x0, y0, x1, y1]);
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
        let ours = d.get(b"Name").and_then(|o| o.as_string()) == Some(CALIBRATED.as_bytes());
        let s = if ours {
            Scale { per_pt: c, unit: unit.trim().to_string(), ratio, source: ScaleSource::Calibrated, guessed: false }
        } else if unit.trim().is_empty() {
            unitless(c, ratio)
        } else {
            Scale { per_pt: c, unit: unit.trim().to_string(), ratio, source: ScaleSource::Pdf, guessed: false }
        };
        found = Some((s, bbox));
    }
    found
}

/// Zonas calibradas o confirmadas de dibujos concretos de la hoja: (dónde
/// está la escala del dibujo, escala). La última de cada sitio manda.
pub fn zone_scales(doc: &Document, page: usize) -> Vec<(Pt, Scale)> {
    let Ok(pg) = doc.page(page) else { return Vec::new() };
    let Some(vp) = pg.dict.get(b"VP").and_then(|o| doc.resolve(o).ok()) else { return Vec::new() };
    let Some(arr) = vp.as_array() else { return Vec::new() };
    let mut out = Vec::new();
    for v in arr {
        let Ok(v) = doc.resolve(v) else { continue };
        let Some(d) = v.as_dict() else { continue };
        let Some(z) = d.get(ZONE).and_then(|o| doc.resolve(o).ok()) else { continue };
        let a: Vec<f64> = z.as_array().map(|a| a.iter().filter_map(|x| x.as_f64()).collect()).unwrap_or_default();
        if a.len() != 2 {
            continue;
        }
        let Some(m) = d.get(b"Measure").and_then(|o| doc.resolve(o).ok()) else { continue };
        let Some(m) = m.as_dict() else { continue };
        let Some(x) = m.get(b"X").and_then(|o| doc.resolve(o).ok()) else { continue };
        let Some(fd) = x.as_array().and_then(|a| a.first()).and_then(|o| doc.resolve(o).ok()) else { continue };
        let Some(fd) = fd.as_dict() else { continue };
        let Some(c) = fd.get(b"C").and_then(|o| o.as_f64()).filter(|c| *c > 0.0) else { continue };
        let unit = fd.get(b"U").and_then(|o| o.as_string()).map(text_string).unwrap_or_default();
        let ratio = m.get(b"R").and_then(|o| o.as_string()).map(text_string).unwrap_or_default();
        out.push((
            Pt::new(a[0] as f32, a[1] as f32),
            Scale { per_pt: c, unit: unit.trim().to_string(), ratio: ratio.trim().to_string(), source: ScaleSource::Calibrated, guessed: false },
        ));
    }
    out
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
        return Scale { per_pt: c / 1000.0, unit: "m".into(), ratio: format!("{r} (mm supuestos)"), source: ScaleSource::Pdf, guessed: true };
    }
    Scale { per_pt: c, unit: "ud".into(), ratio, source: ScaleSource::Pdf, guessed: true }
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
pub(crate) fn centroid(pts: &[Pt]) -> (f64, f64) {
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
pub const MEASURE_RGB: [f32; 3] = [0.0, 0.36, 0.85];

/// Diccionario /Measure de una escala.
pub(crate) fn measure_dict(s: &Scale) -> Dict {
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

/// Etiqueta con fondo blanco centrada en (cx, cy), del color `rgb`.
/// Devuelve su caja.
pub(crate) fn label_rgb(c: &mut Vec<u8>, text: &str, cx: f64, cy: f64, size: f64, rgb: [f32; 3]) -> [f64; 4] {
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
    rgb_op(c, rgb, b"rg");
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

pub(crate) fn helv_resources(extra: Option<(&[u8], Dict)>) -> Dict {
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

pub(crate) fn grow(r: &mut [f64; 4], b: [f64; 4]) {
    r[0] = r[0].min(b[0]);
    r[1] = r[1].min(b[1]);
    r[2] = r[2].max(b[2]);
    r[3] = r[3].max(b[3]);
}

/// Cota entre `a` y `b` con su medida escrita. `px` = puntos de la página
/// por píxel de pantalla al crearla (para que trazo y letra se vean bien a
/// ese zoom). Devuelve el PDF completo nuevo.
pub fn add_distance(doc: &Document, page: usize, a: Pt, b: Pt, scale: &Scale, px: f64) -> Result<Vec<u8>> {
    let pts = [a, b];
    let m = crate::medidas::NewMeasure {
        kind: crate::medidas::Kind::Distance,
        points: &pts,
        scale,
        px,
        group: "",
        name: "",
        color: MEASURE_RGB,
        number: 1,
    };
    crate::medidas::add(doc, page, &m)
}

/// Área del polígono `pts` (sombreada) con su medida escrita en el centro.
pub fn add_area(doc: &Document, page: usize, pts: &[Pt], scale: &Scale, px: f64) -> Result<Vec<u8>> {
    let m = crate::medidas::NewMeasure {
        kind: crate::medidas::Kind::Area,
        points: pts,
        scale,
        px,
        group: "",
        name: "",
        color: MEASURE_RGB,
        number: 1,
    };
    crate::medidas::add(doc, page, &m)
}

// ----------------------------------------------------------------------
// Detección automática de la escala de cada zona de la hoja
// ----------------------------------------------------------------------

/// Escala encontrada en el propio dibujo.
#[derive(Clone, Debug, PartialEq)]
pub struct Detected {
    pub scale: Scale,
    /// Dónde está (centro de la barra o del rótulo), para saber a qué zona
    /// de la hoja se refiere.
    pub at: Pt,
}

/// Palabra de la página con su posición.
#[derive(Clone, Debug)]
struct Word {
    text: String,
    /// Centro.
    c: (f64, f64),
    /// Dirección de lectura (unitaria).
    dir: (f64, f64),
    /// Alto de la letra.
    h: f64,
    /// Medio largo a lo largo de la lectura.
    half: f64,
}

/// Junta las letras en palabras (con su orientación, que en planos girados
/// no es horizontal).
fn words(t: &crate::render::text::TextPage) -> Vec<Word> {
    let mut out = Vec::new();
    let mut cur: Vec<&crate::render::text::TextChar> = Vec::new();
    let flush = |cur: &mut Vec<&crate::render::text::TextChar>, out: &mut Vec<Word>| {
        if cur.is_empty() {
            return;
        }
        let a = cur[0].quad;
        let b = cur[cur.len() - 1].quad;
        let (bx, by) = ((a[0].x + a[3].x) as f64 / 2.0, (a[0].y + a[3].y) as f64 / 2.0);
        let (ex, ey) = ((b[1].x + b[2].x) as f64 / 2.0, (b[1].y + b[2].y) as f64 / 2.0);
        let len = (ex - bx).hypot(ey - by);
        let h = ((a[3].x - a[0].x) as f64).hypot((a[3].y - a[0].y) as f64);
        let dir = if len > 1e-6 {
            ((ex - bx) / len, (ey - by) / len)
        } else {
            let (dx, dy) = ((a[1].x - a[0].x) as f64, (a[1].y - a[0].y) as f64);
            let l = dx.hypot(dy).max(1e-9);
            (dx / l, dy / l)
        };
        out.push(Word {
            text: cur.iter().map(|c| c.c).collect(),
            c: ((bx + ex) / 2.0, (by + ey) / 2.0),
            dir,
            h: h.max(0.1),
            half: len / 2.0,
        });
        cur.clear();
    };
    for ch in &t.chars {
        if ch.c.is_whitespace() || cur.last().is_some_and(|l| l.line != ch.line) {
            flush(&mut cur, &mut out);
        }
        if !ch.c.is_whitespace() {
            cur.push(ch);
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// Unidades de las escalas gráficas y su nombre normalizado.
const UNITS: [(&str, &str); 13] = [
    ("metres", "m"),
    ("meters", "m"),
    ("metros", "m"),
    ("mts", "m"),
    ("mm", "mm"),
    ("cm", "cm"),
    ("km", "km"),
    ("ft", "ft"),
    ("feet", "ft"),
    ("\u{27}", "ft"),
    ("mt", "m"),
    ("m.", "m"),
    ("m", "m"),
];

/// Número de una etiqueta de escala ("50", "100m", "2,5").
fn label_value(s: &str) -> Option<(f64, Option<&'static str>)> {
    let lower = s.to_lowercase();
    let (num, unit) = UNITS
        .iter()
        .find_map(|(u, canon)| lower.strip_suffix(u).filter(|n| !n.is_empty()).map(|n| (n.to_string(), Some(*canon))))
        .unwrap_or((lower.clone(), None));
    let num = num.replace(',', ".");
    if num.is_empty() || !num.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    Some((num.parse().ok()?, unit))
}

fn unit_word(s: &str) -> Option<&'static str> {
    let l = s.to_lowercase();
    UNITS.iter().find(|(u, _)| *u == l).map(|(_, c)| *c)
}

/// "1:100", "1/500" → 100, 500.
fn ratio_value(s: &str) -> Option<f64> {
    let t = s.trim_end_matches([',', '.', ';', ')']);
    let r = t.strip_prefix("1:").or_else(|| t.strip_prefix("1/"))?;
    let n: f64 = r.replace(',', ".").parse().ok()?;
    (1.0..=100_000.0).contains(&n).then_some(n)
}

/// Texto "1:N" para una escala en metros por punto.
fn ratio_label(per_pt_m: f64) -> String {
    let n = per_pt_m * PT_PER_M;
    match COMMON.iter().find(|&&c| (n - c).abs() <= c * 0.015) {
        Some(c) => format!("1:{}", fmt_num(*c, 0)),
        None => format!("≈1:{}", fmt_num(n.round(), 0)),
    }
}

/// Lado largo, en mm, de los tamaños de papel que se citan en los cajetines
/// ("1:500 @ A1").
fn paper_long_mm(s: &str) -> Option<f64> {
    match s.trim_start_matches('@').to_uppercase().as_str() {
        "A0" => Some(1189.0),
        "A1" => Some(841.0),
        "A2" => Some(594.0),
        "A3" => Some(420.0),
        "A4" => Some(297.0),
        _ => None,
    }
}

/// Busca escalas en la hoja: barras de escala gráfica (marcas del dibujo con
/// sus números 0, 10, 50... al lado) y rótulos "ESCALA 1:100" (ignorando las
/// pendientes "1:20" sueltas). `page_long` = lado largo de la página en pt.
pub fn detect_scales<S: crate::snap::Segments + ?Sized>(text: &crate::render::text::TextPage, geom: &S, page_long: f64) -> Vec<Detected> {
    let ws = words(text);
    let mut out: Vec<Detected> = Vec::new();

    // --- 1. Barras de escala gráfica ---
    // Números agrupados por renglón (misma dirección, altura y línea).
    let nums: Vec<(usize, f64)> =
        ws.iter().enumerate().filter_map(|(i, w)| label_value(&w.text).map(|(v, _)| (i, v))).collect();
    let mut used = vec![false; nums.len()];
    for a in 0..nums.len() {
        if used[a] {
            continue;
        }
        let wa = &ws[nums[a].0];
        let (u, v) = (wa.dir, (-wa.dir.1, wa.dir.0));
        let along = |p: (f64, f64)| p.0 * u.0 + p.1 * u.1;
        let across = |p: (f64, f64)| p.0 * v.0 + p.1 * v.1;
        let mut group: Vec<usize> = Vec::new();
        for b in a..nums.len() {
            let wb = &ws[nums[b].0];
            let same_dir = wb.dir.0 * u.0 + wb.dir.1 * u.1 > 0.985;
            let same_size = (wb.h / wa.h - 1.0).abs() < 0.35;
            if !used[b] && same_dir && same_size && (across(wb.c) - across(wa.c)).abs() < wa.h * 0.6 {
                group.push(b);
            }
        }
        for &g in &group {
            used[g] = true;
        }
        // En un renglón puede haber varias barras o textos: se trocea donde
        // hay huecos muy grandes.
        group.sort_by(|&x, &y| along(ws[nums[x].0].c).total_cmp(&along(ws[nums[y].0].c)));
        let mut runs: Vec<Vec<usize>> = Vec::new();
        for &g in &group {
            let w = &ws[nums[g].0];
            match runs.last_mut() {
                Some(r) if along(w.c) - along(ws[nums[*r.last().unwrap()].0].c) < w.h * 60.0 => r.push(g),
                _ => runs.push(vec![g]),
            }
        }
        for run in runs {
            if run.len() < 2 || !run.iter().any(|&g| nums[g].1 == 0.0) {
                continue;
            }
            let vals: Vec<f64> = run.iter().map(|&g| nums[g].1).collect();
            let inc = vals.windows(2).all(|p| p[1] > p[0]);
            let dec = vals.windows(2).all(|p| p[1] < p[0]);
            if !inc && !dec {
                continue;
            }
            if let Some(d) = fit_bar(&ws, &nums, &run, geom, u, v) {
                out.push(d);
            }
        }
    }

    // --- 2. Rótulos de escala ---
    for (i, w) in ws.iter().enumerate() {
        let Some(n) = ratio_value(&w.text) else { continue };
        let prev = ws[i.saturating_sub(3)..i].iter().any(|p| {
            let l = p.text.to_lowercase();
            let l = l.trim_end_matches([':', '.']);
            matches!(l, "scale" | "escala" | "esc" | "e" | "echelle" | "échelle" | "maßstab" | "massstab" | "scala")
        });
        let paper = ws.get(i + 1).and_then(|nx| {
            if nx.text == "@" {
                ws.get(i + 2).and_then(|p| paper_long_mm(&p.text))
            } else if nx.text.starts_with('@') {
                paper_long_mm(&nx.text)
            } else {
                None
            }
        });
        let dist = |d: &Detected| (d.at.x as f64 - w.c.0).hypot(d.at.y as f64 - w.c.1);
        let near_bar = out.iter().any(|d| d.scale.source == ScaleSource::Bar && dist(d) < w.h * 40.0);
        if !(prev || paper.is_some() || near_bar) {
            continue; // probablemente una pendiente ("1:20")
        }
        // Si el cajetín dice "@ A1" y la hoja es de otro tamaño, el dibujo se
        // ha impreso ampliado o reducido: se corrige.
        let k = paper.map(|mm| mm / (page_long / 72.0 * 25.4)).filter(|k| (k - 1.0).abs() > 0.02).unwrap_or(1.0);
        let per_pt = n / PT_PER_M * k;
        // Junto a una barra: la barra manda (y si dicen lo mismo, se usa el
        // rótulo exacto como nombre).
        if let Some(b) = out
            .iter_mut()
            .find(|d| d.scale.source == ScaleSource::Bar && d.scale.unit == "m" && dist(d) < w.h * 40.0)
        {
            if (b.scale.per_pt / per_pt - 1.0).abs() < 0.02 {
                b.scale.ratio = format!("1:{}", fmt_num(n, 0));
            } else if !b.scale.ratio.contains("rótulo") {
                // No coinciden: la barra está dibujada con el plano y se
                // escala con él; el rótulo suele ser de un detalle pegado a
                // otra escala. Se fía de la barra, pero se avisa.
                b.scale.ratio = format!("{} (el rótulo dice 1:{})", b.scale.ratio, fmt_num(n, 0));
            }
            continue;
        }
        let ratio = if k != 1.0 {
            format!("{} (impreso a otro tamaño)", ratio_label(per_pt))
        } else {
            format!("1:{}", fmt_num(n, 0))
        };
        out.push(Detected {
            scale: Scale { per_pt, unit: "m".into(), ratio, source: ScaleSource::Text, guessed: false },
            at: Pt::new(w.c.0 as f32, w.c.1 as f32),
        });
    }
    out
}

/// Ajusta una barra de escala: busca las marcas del dibujo junto a los
/// números y la relación "valor → posición" que mejor las explica.
fn fit_bar<S: crate::snap::Segments + ?Sized>(
    ws: &[Word],
    nums: &[(usize, f64)],
    run: &[usize],
    geom: &S,
    u: (f64, f64),
    v: (f64, f64),
) -> Option<Detected> {
    let along = |p: (f64, f64)| p.0 * u.0 + p.1 * u.1;
    let across = |p: (f64, f64)| p.0 * v.0 + p.1 * v.1;
    let h = run.iter().map(|&g| ws[nums[g].0].h).fold(0.0, f64::max);
    let labels: Vec<(f64, f64, f64)> = run
        .iter()
        .map(|&g| {
            let w = &ws[nums[g].0];
            (nums[g].1, along(w.c), w.half)
        })
        .collect();
    let line = across(ws[nums[run[0]].0].c);
    let lo = labels.iter().map(|l| l.1).fold(f64::MAX, f64::min);
    let hi = labels.iter().map(|l| l.1).fold(f64::MIN, f64::max);
    // Zona donde buscar la barra (pasada a coordenadas de la página).
    let corners = [(lo - 6.0 * h, line - 8.0 * h), (hi + 10.0 * h, line - 8.0 * h), (lo - 6.0 * h, line + 8.0 * h), (hi + 10.0 * h, line + 8.0 * h)];
    let pts: Vec<(f64, f64)> = corners.iter().map(|&(a, c)| (a * u.0 + c * v.0, a * u.1 + c * v.1)).collect();
    let x0 = pts.iter().map(|p| p.0).fold(f64::MAX, f64::min);
    let x1 = pts.iter().map(|p| p.0).fold(f64::MIN, f64::max);
    let y0 = pts.iter().map(|p| p.1).fold(f64::MAX, f64::min);
    let y1 = pts.iter().map(|p| p.1).fold(f64::MIN, f64::max);
    // Segmentos de la zona en coordenadas (a lo largo, a lo ancho).
    let segs: Vec<(f64, f64, f64, f64)> = geom
        .in_rect(x0 as f32, y0 as f32, x1 as f32, y1 as f32)
        .iter()
        .map(|s| {
            let (a, b) = ((s[0] as f64, s[1] as f64), (s[2] as f64, s[3] as f64));
            (along(a), across(a), along(b), across(b))
        })
        .filter(|&(_, va, _, vb)| (va - line).abs() <= 8.0 * h && (vb - line).abs() <= 8.0 * h)
        .collect();
    // La barra: líneas largas paralelas a los números (al menos media escala).
    // Así no se confunden con las marcas los trazos de las propias letras,
    // que en los planos de CAD también son líneas.
    // Tiene que pasar pegada a los números (a menos de tres alturas de letra)
    // y por debajo de todos ellos, del primero al último.
    let span = (hi - lo).max(h);
    let first = labels.iter().min_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
    let last = labels.iter().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
    let rails: Vec<(f64, f64, f64)> = segs
        .iter()
        .filter(|s| (s.3 - s.1).abs() < 0.02 * (s.2 - s.0).abs() && (s.2 - s.0).abs() >= 0.5 * span)
        .map(|s| ((s.1 + s.3) / 2.0, s.0.min(s.2), s.0.max(s.2)))
        .filter(|r| {
            (r.0 - line).abs() <= 3.0 * h
                && r.1 <= first.1 + first.2 + h
                && r.2 >= last.1 - last.2 - h
        })
        .collect();
    if rails.is_empty() {
        return None;
    }
    let eps = 0.6;
    let on_rail = |u: f64, v: f64| rails.iter().any(|r| (v - r.0).abs() <= eps && u >= r.1 - eps && u <= r.2 + eps);
    let crosses_rail = |u: f64, va: f64, vb: f64| {
        rails.iter().any(|r| r.0 >= va.min(vb) - eps && r.0 <= va.max(vb) + eps && u >= r.1 - eps && u <= r.2 + eps)
    };
    let mut ticks: Vec<f64> = Vec::new();
    for &(ua, va, ub, vb) in &segs {
        let (du, dv) = ((ub - ua).abs(), (vb - va).abs());
        if du < 0.05 * dv.max(1e-9) && dv < 10.0 * h {
            // Marca perpendicular que toca la barra.
            let u = (ua + ub) / 2.0;
            if crosses_rail(u, va, vb) {
                ticks.push(u);
            }
        } else if dv < 0.02 * du {
            // Tramos blancos y negros de la barra: sus extremos son marcas.
            for (u, v) in [(ua, va), (ub, vb)] {
                if on_rail(u, v) {
                    ticks.push(u);
                }
            }
        }
    }
    ticks.sort_by(f64::total_cmp);
    ticks.dedup_by(|a, b| (*a - *b).abs() < 0.15);
    let close = |t: f64, l: &(f64, f64, f64)| (t - l.1).abs() <= l.2 + 1.5 * h;
    let nearest = |t: f64| ticks.iter().copied().min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs()));
    let tol = 0.6;
    // Valor → marca para una recta dada (solo las que encajan).
    let matches = |k: f64, b: f64| -> Vec<(f64, f64)> {
        labels
            .iter()
            .filter_map(|l| {
                let t = b + k * l.0;
                nearest(t).filter(|&x| (x - t).abs() <= tol && close(t, l)).map(|x| (l.0, x))
            })
            .collect()
    };
    let mut best: Option<(usize, f64, f64, f64)> = None; // (aciertos, error, k, b)
    for i in 0..labels.len() {
        for j in i + 1..labels.len() {
            let (li, lj) = (&labels[i], &labels[j]);
            for &ti in ticks.iter().filter(|&&t| close(t, li)) {
                for &tj in ticks.iter().filter(|&&t| close(t, lj)) {
                    let k = (tj - ti) / (lj.0 - li.0);
                    if k.abs() < 1e-6 {
                        continue;
                    }
                    let b = ti - k * li.0;
                    let m = matches(k, b);
                    let err: f64 = m.iter().map(|&(v, t)| (b + k * v - t).abs()).sum();
                    if best.is_none_or(|bb| m.len() > bb.0 || (m.len() == bb.0 && err < bb.1)) {
                        best = Some((m.len(), err, k, b));
                    }
                }
            }
        }
    }
    let (hits, _, k0, b0) = best?;
    // Ajuste fino por mínimos cuadrados con todas las marcas que encajan.
    let m = matches(k0, b0);
    // El cero de la escala tiene que caer en una marca.
    if !m.iter().any(|p| p.0 == 0.0) {
        return None;
    }
    let n = m.len() as f64;
    let (sv, st) = (m.iter().map(|p| p.0).sum::<f64>(), m.iter().map(|p| p.1).sum::<f64>());
    let svv: f64 = m.iter().map(|p| p.0 * p.0).sum();
    let svt: f64 = m.iter().map(|p| p.0 * p.1).sum();
    let den = n * svv - sv * sv;
    let (k, b) = if m.len() >= 2 && den.abs() > 1e-9 {
        let k = (n * svt - sv * st) / den;
        (k, (st - k * sv) / n)
    } else {
        (k0, b0)
    };
    // Unidad: pegada al número ("100m") o palabra suelta cerca ("m", "METERS").
    let mut unit = run.iter().find_map(|&g| label_value(&ws[nums[g].0].text).and_then(|x| x.1));
    if unit.is_none() {
        unit = ws.iter().find_map(|w| {
            let near = (across(w.c) - line).abs() < h * 1.5 && along(w.c) > lo - 3.0 * h && along(w.c) < hi + 12.0 * h;
            if near {
                unit_word(&w.text)
            } else {
                None
            }
        });
    }
    if hits < 3 {
        return None;
    }
    let unit = unit.unwrap_or("m");
    // Unidades del dibujo por punto, pasadas a metros (o pies).
    let per_pt = 1.0 / k.abs();
    let (per_pt, unit) = match unit {
        "mm" => (per_pt / 1000.0, "m"),
        "cm" => (per_pt / 100.0, "m"),
        "km" => (per_pt * 1000.0, "m"),
        u => (per_pt, u),
    };
    if unit == "m" && !(0.5..=100_000.0).contains(&(per_pt * PT_PER_M)) {
        return None;
    }
    // Muy cerca (1 %) de una escala normalizada: es esa; la diferencia es
    // imprecisión del dibujo de la barra, no una escala rara.
    let per_pt = if unit == "m" {
        let n = per_pt * PT_PER_M;
        COMMON.iter().find(|&&c| (n - c).abs() <= c * 0.01).map(|&c| c / PT_PER_M).unwrap_or(per_pt)
    } else {
        per_pt
    };
    let ratio = if unit == "m" { ratio_label(per_pt) } else { String::new() };
    let mid = b + k * (labels.iter().map(|l| l.0).fold(0.0, f64::max) / 2.0);
    let at = (mid * u.0 + line * v.0, mid * u.1 + line * v.1);
    Some(Detected {
        scale: Scale { per_pt, unit: unit.into(), ratio, source: ScaleSource::Bar, guessed: false },
        at: Pt::new(at.0 as f32, at.1 as f32),
    })
}

/// Escala detectada que corresponde al punto `p`: si todas dicen lo mismo,
/// esa; si la hoja tiene varias zonas a distinta escala, la más cercana.
pub fn pick(found: &[Detected], p: Pt) -> Option<&Detected> {
    let first = found.first()?;
    if found.iter().all(|d| d.scale.unit == first.scale.unit && (d.scale.per_pt / first.scale.per_pt - 1.0).abs() < 0.01) {
        return found.iter().find(|d| d.scale.source == ScaleSource::Bar).or(Some(first));
    }
    found.iter().min_by(|a, b| {
        let da = ((a.at.x - p.x) as f64).hypot((a.at.y - p.y) as f64);
        let db = ((b.at.x - p.x) as f64).hypot((b.at.y - p.y) as f64);
        da.total_cmp(&db)
    })
}

/// Guarda en la hoja la escala calibrada (como zona /VP que cubre toda la
/// página), para que al volver a abrir el PDF, aquí o en Acrobat, ya mida bien.
pub fn set_page_scale(doc: &Document, page: usize, scale: &Scale) -> Result<Vec<u8>> {
    set_zone_scale(doc, page, None, scale)
}

/// Zona de una hoja: su recuadro y, si es la de un dibujo concreto de un
/// plano con varias escalas, dónde está la escala de ese dibujo.
pub type Zone = ([f64; 4], Option<Pt>);

/// Como [`set_page_scale`], pero solo para una zona de la hoja (`bbox`, en
/// puntos de la página): en un plano con dibujos a distinta escala, cada
/// zona guarda la suya. Las calibraciones nuestras que caen dentro de la
/// zona se sustituyen; las de otras zonas se conservan.
pub fn set_zone_scale(doc: &Document, page: usize, zone: Option<Zone>, scale: &Scale) -> Result<Vec<u8>> {
    writable(doc)?;
    let pg = doc.page(page)?;
    let mb = pg.media_box;
    let b = zone.map(|z| z.0).unwrap_or([mb.x0, mb.y0, mb.x1, mb.y1]);
    let anchor = zone.and_then(|z| z.1);
    let b = [b[0].min(b[2]), b[1].min(b[3]), b[0].max(b[2]), b[1].max(b[3])];
    let mut vp = Dict::new();
    vp.insert(b"Type".to_vec(), Object::Name(b"Viewport".to_vec()));
    vp.insert(b"BBox".to_vec(), Object::Array(vec![real(b[0]), real(b[1]), real(b[2]), real(b[3])]));
    vp.insert(b"Name".to_vec(), Object::String(CALIBRATED.as_bytes().to_vec()));
    vp.insert(b"Measure".to_vec(), Object::Dict(measure_dict(scale)));
    if let Some(a) = anchor {
        vp.insert(ZONE.to_vec(), Object::Array(vec![real(a.x as f64), real(a.y as f64)]));
    }
    // Se quitan calibraciones nuestras anteriores y se pone la nueva al
    // final (manda la última zona que contiene el punto).
    let mut list: Vec<Object> = match pg.dict.get(b"VP") {
        Some(o) => doc.resolve(o)?.as_array().map(|a| a.to_vec()).unwrap_or_default(),
        None => Vec::new(),
    };
    list.retain(|o| {
        let Ok(r) = doc.resolve(o) else { return true };
        let Some(d) = r.as_dict() else { return true };
        if d.get(b"Name").and_then(|n| n.as_string()) != Some(CALIBRATED.as_bytes()) {
            return true;
        }
        // La misma zona de dibujo, calibrada antes: se sustituye.
        let old_anchor: Vec<f64> = d
            .get(ZONE)
            .and_then(|o| doc.resolve(o).ok())
            .and_then(|r| r.as_array().map(|a| a.iter().filter_map(|x| x.as_f64()).collect()))
            .unwrap_or_default();
        if let (Some(a), [x, y]) = (anchor, old_anchor.as_slice()) {
            if (a.x as f64 - x).hypot(a.y as f64 - y) < 1.0 {
                return false;
            }
        }
        // Una calibración nuestra anterior: se quita si cae dentro de la nueva.
        let ob: Vec<f64> = d
            .get(b"BBox")
            .and_then(|o| doc.resolve(o).ok())
            .and_then(|r| r.as_array().map(|a| a.iter().filter_map(|x| x.as_f64()).collect()))
            .unwrap_or_default();
        if ob.len() != 4 {
            return false;
        }
        let tol = 1.0;
        let inside = ob[0].min(ob[2]) >= b[0] - tol
            && ob[1].min(ob[3]) >= b[1] - tol
            && ob[0].max(ob[2]) <= b[2] + tol
            && ob[1].max(ob[3]) <= b[3] + tol;
        !inside
    });
    list.push(Object::Dict(vp));
    let mut pd = pg.dict.clone();
    pd.insert(b"VP".to_vec(), Object::Array(list));
    let mut up = Update::new(doc);
    up.set(pg.id, Object::Dict(pd));
    up.apply(doc)
}
