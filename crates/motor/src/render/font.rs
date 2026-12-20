//! Fuentes PDF: códigos → glifos, anchos y Unicode.
//!
//! - TrueType incrustada (simple o CID): se dibuja con su propio contorno.
//! - Resto (CFF, Type1, fuentes no incrustadas): de momento se sustituye por una
//!   fuente del sistema escogida por estilo, estirada al ancho que pide el PDF
//!   para que el texto ocupe exactamente su sitio.

use crate::sync::LockExt;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use super::cff::Cff;
use super::encodings::{GLYPH_NAMES, MAC_ROMAN, STANDARD, WIN_ANSI};
use super::geom::{Matrix, Path};
use super::truetype::TrueType;
use super::type1::Type1;
use crate::document::Document;
use crate::lexer::{Lexer, Token};
use crate::object::{Dict, Object};

enum Widths {
    Simple {
        first: u32,
        w: Vec<f32>,
        missing: f32,
    },
    Cid {
        default: f32,
        map: HashMap<u32, f32>,
    },
}

/// CMap de codificación (códigos de varios bytes → CID).
#[derive(Default)]
struct CodeMap {
    /// (bytes, mínimo, máximo)
    space: Vec<(usize, u32, u32)>,
    single: HashMap<u32, u32>,
    ranges: Vec<(u32, u32, u32)>,
}

impl CodeMap {
    fn cid(&self, code: u32) -> u32 {
        if let Some(c) = self.single.get(&code) {
            return *c;
        }
        for &(lo, hi, start) in &self.ranges {
            if code >= lo && code <= hi {
                return start + (code - lo);
            }
        }
        code
    }
}

enum Encoding {
    /// Un byte por código.
    Simple,
    /// Identity-H/V: dos bytes, CID = código.
    Identity,
    /// CMap incrustado.
    Map(CodeMap),
}

/// Type 3 font program: each glyph is a PDF content stream in `/CharProcs`.
pub struct Type3Font {
    pub matrix: Matrix,
    pub resources: Option<Dict>,
    pub char_procs: HashMap<u32, Arc<[u8]>>,
}

pub struct Font {
    encoding: Encoding,
    is_cid: bool,
    widths: Widths,
    program: Option<Arc<Program>>,
    /// Type 3 glyph content streams, if `/Subtype /Type3`.
    pub type3: Option<Arc<Type3Font>>,
    /// Fuente simple incrustada: código → glifo.
    simple_gids: Option<Vec<u32>>,
    cid_to_gid: Option<Vec<u16>>,
    /// Unicode de cada código (de /ToUnicode o de la codificación).
    unicode: HashMap<u32, String>,
    fallback: Option<Arc<TrueType>>,
    cache: Mutex<HashMap<u32, Option<Arc<Path>>>>,
    warnings: Vec<String>,
    /// Altura sobre y bajo la línea base, en fracciones de em (para la caja
    /// de cada letra al seleccionar texto).
    pub ascent: f32,
    pub descent: f32,
    /// Unicode → códigos (para escribir texto nuevo con esta fuente).
    reverse: OnceLock<HashMap<char, Vec<u32>>>,
    /// Nombre de la fuente (sin el prefijo de subconjunto) y /Flags.
    pub name: String,
    pub flags: i64,
}

/// Ascendente y descendente de /FontDescriptor (con valores razonables si faltan
/// o son absurdos).
fn vertical_metrics(fd: Option<&Dict>) -> (f32, f32) {
    let get = |k: &[u8]| fd.and_then(|d| d.get(k)).and_then(|v| v.as_f64()).map(|v| v as f32 / 1000.0);
    let a = get(b"Ascent").filter(|a| *a > 0.3 && *a < 1.5).unwrap_or(0.8);
    let d = get(b"Descent").filter(|d| *d < 0.0 && *d > -0.8).unwrap_or(-0.2);
    (a, d)
}

fn name_to_unicode(name: &[u8]) -> Option<u32> {
    let s = std::str::from_utf8(name).ok()?;
    let base = s.split('.').next().unwrap_or(s);
    if let Ok(i) = GLYPH_NAMES.binary_search_by(|(n, _)| (*n).cmp(base)) {
        return Some(GLYPH_NAMES[i].1 as u32);
    }
    if let Some(h) = base.strip_prefix("uni") {
        if h.len() >= 4 {
            return u32::from_str_radix(&h[..4], 16).ok();
        }
    }
    if let Some(h) = base.strip_prefix('u') {
        if (4..=6).contains(&h.len()) {
            return u32::from_str_radix(h, 16).ok();
        }
    }
    None
}

fn strip_subset(name: &[u8]) -> &[u8] {
    if name.len() > 7 && name[6] == b'+' && name[..6].iter().all(|c| c.is_ascii_uppercase()) {
        &name[7..]
    } else {
        name
    }
}

impl Font {
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Carga una fuente. Nunca falla: en el peor caso usa una de respaldo.
    pub fn load(doc: &Document, obj: &Object) -> Font {
        let empty = Dict::new();
        let d = obj.as_dict().unwrap_or(&empty);
        let subtype = d.get_name(b"Subtype").unwrap_or(b"Type1").to_vec();
        let mut warnings = Vec::new();
        let get = |dict: &Dict, k: &[u8]| -> Option<Arc<Object>> {
            let v = dict.get(k)?;
            match v {
                Object::Ref(r) => doc.get(*r).ok(),
                o => Some(Arc::new(o.clone())),
            }
        };

        let unicode = get(d, b"ToUnicode")
            .and_then(|o| o.as_stream().and_then(|s| doc.decode_stream(s).ok()))
            .map(|data| parse_to_unicode(&data))
            .unwrap_or_default();

        let base_font = d
            .get_name(b"BaseFont")
            .map(strip_subset)
            .unwrap_or(b"")
            .to_vec();

        if subtype == b"Type0" {
            let enc_obj = get(d, b"Encoding");
            let encoding = match enc_obj.as_deref() {
                Some(Object::Name(n)) if n == b"Identity-H" || n == b"Identity-V" => {
                    Encoding::Identity
                }
                Some(Object::Stream(s)) => match doc.decode_stream(s) {
                    Ok(data) => Encoding::Map(parse_code_map(&data)),
                    Err(_) => Encoding::Identity,
                },
                Some(Object::Name(n)) => {
                    warnings.push(format!("CMap predefinido {}", String::from_utf8_lossy(n)));
                    Encoding::Identity
                }
                _ => Encoding::Identity,
            };
            let desc_font = get(d, b"DescendantFonts")
                .and_then(|a| a.as_array().and_then(|a| a.first().cloned()))
                .and_then(|o| doc.resolve(&o).ok().map(|r| (*r).clone()))
                .and_then(|o| o.as_dict().cloned())
                .unwrap_or_default();

            let default = desc_font.get_int(b"DW").unwrap_or(1000) as f32;
            let mut map = HashMap::new();
            if let Some(w) = get(&desc_font, b"W") {
                parse_cid_widths(doc, w.as_array().unwrap_or(&[]), &mut map);
            }

            let fd = get(&desc_font, b"FontDescriptor").and_then(|o| o.as_dict().cloned());
            let (program, kind) = load_program(doc, fd.as_ref());
            if program.is_none() && kind != "ninguno" {
                warnings.push(format!("fuente {kind} (sustituida)"));
            }
            let cid_to_gid = match get(&desc_font, b"CIDToGIDMap").as_deref() {
                Some(Object::Stream(s)) => doc.decode_stream(s).ok().map(|b| {
                    b.as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_be_bytes([c[0], c[1]]))
                        .collect()
                }),
                _ => None,
            };
            let flags = fd.as_ref().and_then(|f| f.get_int(b"Flags")).unwrap_or(0);
            let fallback = if program.is_none() {
                system_font(&base_font, flags)
            } else {
                None
            };
            let (ascent, descent) = vertical_metrics(fd.as_ref());
            return Font {
                name: String::from_utf8_lossy(&base_font).into_owned(),
                flags,
                reverse: OnceLock::new(),
                ascent,
                descent,
                encoding,
                is_cid: true,
                widths: Widths::Cid { default, map },
                program,
                type3: None,
                simple_gids: None,
                cid_to_gid,
                unicode,
                fallback,
                cache: Mutex::new(HashMap::new()),
                warnings,
            };
        }

        // --- Fuente simple ---
        let is_type3 = subtype == b"Type3";
        let fd = get(d, b"FontDescriptor").and_then(|o| o.as_dict().cloned());
        let flags = fd.as_ref().and_then(|f| f.get_int(b"Flags")).unwrap_or(0);
        let symbolic = flags & 4 != 0;
        let first = d.get_int(b"FirstChar").unwrap_or(0).max(0) as u32;
        let mut missing = fd
            .as_ref()
            .and_then(|f| f.get(b"MissingWidth"))
            .and_then(|o| o.as_f64())
            .unwrap_or(0.0) as f32;
        let mut w: Vec<f32> = get(d, b"Widths")
            .and_then(|o| {
                o.as_array().map(|a| {
                    a.iter()
                        .map(|v| doc.resolve(v).ok().and_then(|v| v.as_f64()).unwrap_or(0.0) as f32)
                        .collect()
                })
            })
            .unwrap_or_default();

        // Codificación: base + /Differences.
        let enc = get(d, b"Encoding");
        let (base_name, diffs): (Option<Vec<u8>>, Vec<(u32, Vec<u8>)>) = match enc.as_deref() {
            Some(Object::Name(n)) => (Some(n.clone()), Vec::new()),
            Some(Object::Dict(ed)) => {
                let base = ed.get_name(b"BaseEncoding").map(|n| n.to_vec());
                let mut diffs = Vec::new();
                if let Some(arr) = ed.get(b"Differences").and_then(|o| doc.resolve(o).ok()) {
                    let mut code = 0u32;
                    for item in arr.as_array().unwrap_or(&[]) {
                        match item {
                            Object::Int(i) => code = (*i).clamp(0, 255) as u32,
                            Object::Name(n) => {
                                diffs.push((code, n.clone()));
                                code += 1;
                            }
                            _ => {}
                        }
                    }
                }
                (base, diffs)
            }
            _ => (None, Vec::new()),
        };
        let base_table: &[u16; 256] = match base_name.as_deref() {
            Some(b"WinAnsiEncoding") => &WIN_ANSI,
            Some(b"MacRomanEncoding") => &MAC_ROMAN,
            Some(b"StandardEncoding") => &STANDARD,
            _ if subtype == b"TrueType" && !symbolic => &WIN_ANSI,
            _ => &STANDARD,
        };
        let mut names: Vec<Option<Vec<u8>>> = vec![None; 256];
        for (c, n) in &diffs {
            names[*c as usize] = Some(n.clone());
        }
        let mut uni = unicode;
        for code in 0..256u32 {
            if uni.contains_key(&code) {
                continue;
            }
            let cp = names[code as usize]
                .as_deref()
                .and_then(name_to_unicode)
                .or_else(|| {
                    (base_table[code as usize] != 0).then_some(base_table[code as usize] as u32)
                });
            if let Some(ch) = cp.and_then(char::from_u32) {
                uni.insert(code, ch.to_string());
            }
        }

        if is_type3 {
            let fm_vals: Vec<f64> = get(d, b"FontMatrix")
                .and_then(|o| {
                    o.as_array().map(|a| {
                        a.iter()
                            .map(|v| doc.resolve(v).ok().and_then(|v| v.as_f64()).unwrap_or(0.0))
                            .collect()
                    })
                })
                .unwrap_or_default();
            let matrix = Matrix::from_slice(&fm_vals)
                .unwrap_or(Matrix::new(0.001, 0.0, 0.0, 0.001, 0.0, 0.0));
            // Type 3 widths are in glyph space; scale into standard 1000-unit em space
            // so `width(code) / 1000.0` yields the exact advance in text space.
            let scale = matrix.a.hypot(matrix.b) as f32 * 1000.0;
            if scale > 0.0 {
                for v in &mut w {
                    *v *= scale;
                }
                missing *= scale;
            }
            let resources = get(d, b"Resources").and_then(|o| o.as_dict().cloned());
            let mut char_procs: HashMap<u32, Arc<[u8]>> = HashMap::new();
            if let Some(cp_dict) = get(d, b"CharProcs").and_then(|o| o.as_dict().cloned()) {
                for code in 0..256u32 {
                    let gname: Option<Vec<u8>> = names[code as usize].clone().or_else(|| {
                        let cp = base_table[code as usize] as u32;
                        (cp != 0)
                            .then(|| unicode_to_name(cp).map(|s| s.as_bytes().to_vec()))
                            .flatten()
                    });
                    let Some(gname) = gname else { continue };
                    let Some(proc_obj) = cp_dict.get(&gname) else {
                        continue;
                    };
                    let Ok(resolved) = doc.resolve(proc_obj) else {
                        continue;
                    };
                    let Some(stream) = resolved.as_stream() else {
                        continue;
                    };
                    if let Ok(bytes) = doc.decode_stream(stream) {
                        char_procs.insert(code, Arc::from(bytes));
                    }
                }
            }
            let (ascent, descent) = vertical_metrics(fd.as_ref());
            return Font {
                name: String::from_utf8_lossy(&base_font).into_owned(),
                flags,
                reverse: OnceLock::new(),
                ascent,
                descent,
                encoding: Encoding::Simple,
                is_cid: false,
                widths: Widths::Simple { first, w, missing },
                program: None,
                type3: Some(Arc::new(Type3Font {
                    matrix,
                    resources,
                    char_procs,
                })),
                simple_gids: None,
                cid_to_gid: None,
                unicode: uni,
                fallback: None,
                cache: Mutex::new(HashMap::new()),
                warnings,
            };
        }

        let (program, kind) = load_program(doc, fd.as_ref());
        if program.is_none() && kind != "ninguno" {
            warnings.push(format!("fuente {kind} (sustituida)"));
        }
        let explicit_encoding = base_name.is_some() || !diffs.is_empty();
        let simple_gids = program.as_ref().map(|prog| {
            if prog.by_name() {
                // CFF / Type1: código → nombre de glifo → glifo.
                return (0..256u32)
                    .map(|code| {
                        let named = names[code as usize]
                            .as_deref()
                            .and_then(|n| std::str::from_utf8(n).ok())
                            .and_then(|n| prog.gid_for_name(n));
                        let by_unicode = || {
                            let cp = uni.get(&code)?.chars().next()? as u32;
                            prog.gid_for_name(unicode_to_name(cp)?)
                                .or_else(|| prog.gid_for_name(&format!("uni{cp:04X}")))
                        };
                        let g = if names[code as usize].is_some() {
                            named.or_else(|| prog.builtin_gid(code))
                        } else if explicit_encoding && !symbolic {
                            by_unicode().or_else(|| prog.builtin_gid(code))
                        } else {
                            prog.builtin_gid(code).or_else(by_unicode)
                        };
                        g.unwrap_or(0)
                    })
                    .collect();
            }
            let Program::Sfnt(tt) = &**prog else {
                return vec![0; 256];
            };
            (0..256u32)
                .map(|code| {
                    let by_unicode = || {
                        let cp = uni.get(&code)?.chars().next()? as u32;
                        tt.lookup(3, 1, cp)
                    };
                    let by_symbol = || {
                        [code, 0xF000 + code, 0xF100 + code, 0xF200 + code]
                            .into_iter()
                            .find_map(|c| tt.lookup(3, 0, c))
                    };
                    let by_mac = || tt.lookup(1, 0, code);
                    let g = if !symbolic || !diffs.is_empty() {
                        by_unicode().or_else(by_symbol).or_else(by_mac)
                    } else {
                        by_symbol().or_else(by_mac).or_else(by_unicode)
                    };
                    g.map(|g| g as u32)
                        .unwrap_or(if tt.has_cmap() { 0 } else { code })
                })
                .collect()
        });
        let fallback = if program.is_none() {
            system_font(&base_font, flags)
        } else {
            None
        };

        let (ascent, descent) = vertical_metrics(fd.as_ref());
        Font {
            name: String::from_utf8_lossy(&base_font).into_owned(),
            flags,
            reverse: OnceLock::new(),
            ascent,
            descent,
            encoding: Encoding::Simple,
            is_cid: false,
            widths: Widths::Simple { first, w, missing },
            program,
            type3: None,
            simple_gids,
            cid_to_gid: None,
            unicode: uni,
            fallback,
            cache: Mutex::new(HashMap::new()),
            warnings,
        }
    }

    /// Lee el siguiente código de carácter de una cadena: (código, bytes usados).
    pub fn next_code(&self, s: &[u8], pos: usize) -> (u32, usize) {
        match &self.encoding {
            Encoding::Simple => (s[pos] as u32, 1),
            Encoding::Identity => {
                if pos + 1 < s.len() {
                    ((s[pos] as u32) << 8 | s[pos + 1] as u32, 2)
                } else {
                    (s[pos] as u32, 1)
                }
            }
            Encoding::Map(m) => {
                let mut v = 0u32;
                for len in 1..=4usize {
                    if pos + len > s.len() {
                        break;
                    }
                    v = (v << 8) | s[pos + len - 1] as u32;
                    if m.space
                        .iter()
                        .any(|&(l, lo, hi)| l == len && v >= lo && v <= hi)
                    {
                        return (v, len);
                    }
                }
                (s[pos] as u32, 1)
            }
        }
    }

    fn cid(&self, code: u32) -> u32 {
        match &self.encoding {
            Encoding::Map(m) => m.cid(code),
            _ => code,
        }
    }

    /// Ancho en milésimas de em.
    pub fn width(&self, code: u32) -> f32 {
        match &self.widths {
            Widths::Simple { first, w, missing } => {
                if code >= *first {
                    if let Some(v) = w.get((code - first) as usize) {
                        return *v;
                    }
                }
                if w.is_empty() {
                    // Sin /Widths (típico de Symbol/ZapfDingbats): anchos de la propia fuente…
                    if let (Some(p), Some(&g)) = (
                        &self.program,
                        self.simple_gids.as_ref().and_then(|v| v.get(code as usize)),
                    ) {
                        if g != 0 {
                            return (p.advance(g) * 1000.0) as f32;
                        }
                    }
                    // …o de la sustituta (p. ej. Helvetica no incrustada).
                    if let Some(fb) = &self.fallback {
                        if let Some(g) = self.fallback_gid(fb, code) {
                            return fb.advance(g) as f32 * 1000.0 / fb.units_per_em as f32;
                        }
                    }
                }
                *missing
            }
            Widths::Cid { default, map } => *map.get(&self.cid(code)).unwrap_or(default),
        }
    }

    /// Código y bytes para escribir `ch` con esta fuente, si la fuente tiene
    /// esa letra (en los PDF las fuentes suelen llevar solo las letras usadas).
    pub fn encode(&self, ch: char) -> Option<(u32, Vec<u8>)> {
        let rev = self.reverse.get_or_init(|| {
            let mut m: HashMap<char, Vec<u32>> = HashMap::new();
            for (code, s) in &self.unicode {
                let mut it = s.chars();
                if let (Some(c), None) = (it.next(), it.next()) {
                    m.entry(c).or_default().push(*code);
                }
            }
            for v in m.values_mut() {
                v.sort_unstable();
            }
            m
        });
        let code = rev
            .get(&ch)?
            .iter()
            .copied()
            .find(|&c| ch == ' ' || self.glyph(c).is_some_and(|g| !g.is_empty()))?;
        let bytes = match &self.encoding {
            Encoding::Simple => vec![code as u8],
            Encoding::Identity => vec![(code >> 8) as u8, code as u8],
            Encoding::Map(m) => {
                let len = m
                    .space
                    .iter()
                    .find(|&&(l, lo, hi)| code >= lo && code <= hi && (l >= 4 || code < 1u32 << (8 * l)))
                    .map(|x| x.0)
                    .unwrap_or(1);
                (0..len).rev().map(|i| (code >> (8 * i)) as u8).collect()
            }
        };
        Some((code, bytes))
    }

    pub fn unicode(&self, code: u32) -> Option<&str> {
        self.unicode.get(&code).map(|s| s.as_str())
    }

    fn fallback_gid(&self, fb: &TrueType, code: u32) -> Option<u16> {
        let cp = self.unicode.get(&code)?.chars().next()? as u32;
        fb.unicode_gid(cp)
    }

    /// Contorno del glifo en espacio de texto (1 = tamaño de la fuente).
    pub fn glyph(&self, code: u32) -> Option<Arc<Path>> {
        if let Some(g) = self.cache.lk().get(&code) {
            return g.clone();
        }
        let g = self.make_glyph(code).map(Arc::new);
        self.cache.lk().insert(code, g.clone());
        g
    }

    fn make_glyph(&self, code: u32) -> Option<Path> {
        if let Some(prog) = &self.program {
            let gid = if self.is_cid {
                let cid = self.cid(code);
                if let Some(map) = &self.cid_to_gid {
                    // Explicit /CIDToGIDMap stream takes precedence, including for
                    // OpenType-CFF fonts embedded in CIDFontType2 / FontFile2.
                    *map.get(cid as usize)? as u32
                } else {
                    match prog.cff() {
                        // CID-keyed CFF: the font's charset maps CID to GID.
                        Some(c) => c.gid_for_cid(cid)? as u32,
                        None => cid,
                    }
                }
            } else {
                *self.simple_gids.as_ref()?.get(code as usize)?
            };
            if gid == 0 {
                return None;
            }
            return Some(prog.outline(gid));
        }
        // ZapfDingbats sin incrustar (típico en casillas de formularios): los
        // símbolos más usados, dibujados aquí.
        if self.program.is_none() && self.name.to_ascii_lowercase().contains("dingbats") {
            return dingbat(code);
        }
        let fb = self.fallback.as_ref()?;
        let gid = self.fallback_gid(fb, code)?;
        let path = fb.outline(gid);
        // Estira la sustituta al ancho del PDF para que el texto encaje.
        let pdf_w = self.width(code);
        let fb_w = fb.advance(gid) as f32 * 1000.0 / fb.units_per_em as f32;
        if pdf_w > 0.0 && fb_w > 0.0 {
            let sx = (pdf_w / fb_w).clamp(0.6, 1.6) as f64;
            if (sx - 1.0).abs() > 0.02 {
                return Some(path.transform(&Matrix::scale(sx, 1.0)));
            }
        }
        Some(path)
    }
}

/// Programa de fuente incrustado.
pub enum Program {
    /// TrueType u OpenType (con contornos glyf o CFF).
    Sfnt(TrueType),
    /// CFF desnudo (Type1C o CIDFontType0C).
    Cff(Cff),
    Type1(Type1),
}

impl Program {
    fn cff(&self) -> Option<&Cff> {
        match self {
            Program::Sfnt(tt) => tt.cff(),
            Program::Cff(c) => Some(c),
            Program::Type1(_) => None,
        }
    }

    fn outline(&self, gid: u32) -> Path {
        match self {
            Program::Sfnt(tt) => tt.outline(gid as u16),
            Program::Cff(c) => c.outline(gid as u16),
            Program::Type1(t) => t.outline(gid as usize),
        }
    }

    fn gid_for_name(&self, name: &str) -> Option<u32> {
        match self {
            Program::Type1(t) => t.glyph_index(name).map(|g| g as u32),
            p => p.cff()?.gid_for_name(name).map(|g| g as u32),
        }
    }

    /// Glifo según la codificación propia de la fuente.
    fn builtin_gid(&self, code: u32) -> Option<u32> {
        match self {
            Program::Type1(t) => {
                let name = t.encoding.get(code as usize)?.as_deref()?;
                t.glyph_index(name).map(|g| g as u32)
            }
            p => {
                let g = *p.cff()?.encoding.get(code as usize)?;
                (g != 0).then_some(g as u32)
            }
        }
    }

    /// Avance horizontal del glifo en em (el que trae la propia fuente).
    fn advance(&self, gid: u32) -> f64 {
        match self {
            Program::Sfnt(tt) => match tt.cff() {
                Some(c) => c.advance(gid as u16),
                None => tt.advance(gid as u16) as f64 / tt.units_per_em as f64,
            },
            Program::Cff(c) => c.advance(gid as u16),
            Program::Type1(t) => t.advance(gid as usize),
        }
    }

    /// ¿Se buscan sus glifos por nombre? (CFF y Type1; TrueType va por cmap).
    fn by_name(&self) -> bool {
        match self {
            Program::Sfnt(tt) => tt.cff().is_some() && !tt.has_cmap(),
            _ => true,
        }
    }
}

/// Unicode → nombre de glifo (para buscar en fuentes CFF/Type1).
fn unicode_to_name(cp: u32) -> Option<&'static str> {
    static REV: OnceLock<HashMap<u32, &'static str>> = OnceLock::new();
    let rev = REV.get_or_init(|| {
        let mut m = HashMap::new();
        for &(n, c) in GLYPH_NAMES {
            m.entry(c as u32).or_insert(n);
        }
        m
    });
    rev.get(&cp).copied()
}

/// Carga el programa de fuente incrustado.
fn load_program(doc: &Document, fd: Option<&Dict>) -> (Option<Arc<Program>>, &'static str) {
    let Some(fd) = fd else {
        return (None, "ninguno");
    };
    let stream_data = |k: &[u8]| -> Option<(Vec<u8>, Option<Vec<u8>>)> {
        let o = doc.resolve(fd.get(k)?).ok()?;
        let s = o.as_stream()?;
        let sub = s.dict.get_name(b"Subtype").map(|n| n.to_vec());
        Some((doc.decode_stream(s).ok()?, sub))
    };
    if fd.get(b"FontFile2").is_some() {
        return match stream_data(b"FontFile2").and_then(|(d, _)| TrueType::parse(d, 0)) {
            Some(tt) => (Some(Arc::new(Program::Sfnt(tt))), "TrueType"),
            None => (None, "TrueType dañada"),
        };
    }
    if fd.get(b"FontFile3").is_some() {
        let Some((data, sub)) = stream_data(b"FontFile3") else {
            return (None, "CFF dañada");
        };
        if sub.as_deref() == Some(b"OpenType") {
            return match TrueType::parse(data, 0) {
                Some(tt) => (Some(Arc::new(Program::Sfnt(tt))), "OpenType"),
                None => (None, "OpenType dañada"),
            };
        }
        // Algunos generadores ponen un OpenType completo con Subtype Type1C.
        if data.starts_with(b"OTTO") {
            if let Some(tt) = TrueType::parse(data.clone(), 0) {
                return (Some(Arc::new(Program::Sfnt(tt))), "OpenType");
            }
        }
        return match Cff::parse(data) {
            Some(c) => (Some(Arc::new(Program::Cff(c))), "CFF"),
            None => (None, "CFF dañada"),
        };
    }
    if fd.get(b"FontFile").is_some() {
        return match stream_data(b"FontFile").and_then(|(d, _)| Type1::parse(&d)) {
            Some(t) => (Some(Arc::new(Program::Type1(t))), "Type1"),
            None => (None, "Type1 dañada"),
        };
    }
    (None, "ninguno")
}

fn parse_cid_widths(doc: &Document, a: &[Object], map: &mut HashMap<u32, f32>) {
    let mut i = 0;
    let f = |o: &Object| doc.resolve(o).ok().and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
    while i < a.len() {
        let Some(c1) = a[i].as_int() else { break };
        match a.get(i + 1) {
            Some(Object::Array(ws)) => {
                for (k, w) in ws.iter().enumerate() {
                    map.insert(c1 as u32 + k as u32, f(w));
                }
                i += 2;
            }
            Some(o) => {
                let c2 = o.as_int().unwrap_or(c1);
                let w = a.get(i + 2).map(f).unwrap_or(0.0);
                if c2 >= c1 && c2 - c1 < 65536 {
                    for c in c1..=c2 {
                        map.insert(c as u32, w);
                    }
                }
                i += 3;
            }
            None => break,
        }
    }
}

fn hex_to_u32(b: &[u8]) -> u32 {
    b.iter().take(4).fold(0u32, |acc, &x| (acc << 8) | x as u32)
}

fn utf16be(b: &[u8]) -> String {
    let units: Vec<u16> = b
        .chunks(2)
        .map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]))
        .collect();
    String::from_utf16_lossy(&units)
}

/// Lee un CMap /ToUnicode: código → texto.
pub fn parse_to_unicode(data: &[u8]) -> HashMap<u32, String> {
    let mut out = HashMap::new();
    let mut lex = Lexer::new(data);
    let mut mode = 0u8; // 1 = bfchar, 2 = bfrange
    let mut ops: Vec<Object> = Vec::new();
    loop {
        let tok = match lex.next() {
            Ok(Some(t)) => t,
            Ok(None) => break,
            Err(_) => continue,
        };
        match tok {
            Token::Keyword(k) => match k {
                b"beginbfchar" => mode = 1,
                b"beginbfrange" => mode = 2,
                b"endbfchar" | b"endbfrange" => {
                    mode = 0;
                    ops.clear()
                }
                _ => ops.clear(),
            },
            Token::String(s) if mode != 0 => ops.push(Object::String(s)),
            Token::Int(i) if mode != 0 => ops.push(Object::Int(i)),
            Token::ArrayStart if mode == 2 => {
                let mut arr = Vec::new();
                while let Ok(Some(t)) = lex.next() {
                    match t {
                        Token::String(s) => arr.push(Object::String(s)),
                        Token::ArrayEnd => break,
                        _ => {}
                    }
                }
                ops.push(Object::Array(arr));
            }
            Token::Name(_) => ops.clear(),
            _ => {}
        }
        if mode == 1 && ops.len() == 2 {
            if let (Some(src), Some(dst)) = (ops[0].as_string(), ops[1].as_string()) {
                out.insert(hex_to_u32(src), utf16be(dst));
            }
            ops.clear();
        } else if mode == 2 && ops.len() == 3 {
            if let (Some(lo), Some(hi)) = (ops[0].as_string(), ops[1].as_string()) {
                let (lo, hi) = (hex_to_u32(lo), hex_to_u32(hi));
                if hi >= lo && hi - lo < 65536 {
                    match &ops[2] {
                        Object::String(dst) if !dst.is_empty() => {
                            let mut base = dst.clone();
                            for c in lo..=hi {
                                out.insert(c, utf16be(&base));
                                // Incrementa el último carácter del destino.
                                if let Some(last) = base.last_mut() {
                                    let (v, carry) = last.overflowing_add(1);
                                    *last = v;
                                    if carry && base.len() >= 2 {
                                        let l = base.len();
                                        base[l - 2] = base[l - 2].wrapping_add(1);
                                    }
                                }
                            }
                        }
                        Object::Array(a) => {
                            for (k, d) in a.iter().enumerate() {
                                if let Some(d) = d.as_string() {
                                    out.insert(lo + k as u32, utf16be(d));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            ops.clear();
        }
    }
    out
}

/// Lee un CMap de codificación incrustado (codespacerange, cidchar, cidrange).
fn parse_code_map(data: &[u8]) -> CodeMap {
    let mut m = CodeMap::default();
    let mut lex = Lexer::new(data);
    let mut mode = 0u8; // 1 codespace, 2 cidchar, 3 cidrange
    let mut ops: Vec<Token> = Vec::new();
    loop {
        let tok = match lex.next() {
            Ok(Some(t)) => t,
            Ok(None) => break,
            Err(_) => continue,
        };
        if let Token::Keyword(k) = tok {
            mode = match k {
                b"begincodespacerange" => 1,
                b"begincidchar" => 2,
                b"begincidrange" => 3,
                _ => 0,
            };
            ops.clear();
            continue;
        }
        if mode == 0 {
            continue;
        }
        ops.push(tok);
        match (mode, ops.as_slice()) {
            (1, [Token::String(lo), Token::String(hi)]) => {
                m.space
                    .push((lo.len().clamp(1, 4), hex_to_u32(lo), hex_to_u32(hi)));
                ops.clear();
            }
            (2, [Token::String(c), Token::Int(cid)]) => {
                m.single.insert(hex_to_u32(c), *cid as u32);
                ops.clear();
            }
            (3, [Token::String(lo), Token::String(hi), Token::Int(cid)]) => {
                m.ranges.push((hex_to_u32(lo), hex_to_u32(hi), *cid as u32));
                ops.clear();
            }
            (_, ops_now) if ops_now.len() > 3 => ops.clear(),
            _ => {}
        }
    }
    if m.space.is_empty() {
        m.space.push((2, 0, 0xFFFF));
    }
    m
}

// ----------------------------------------------------------------------
// Fuentes de respaldo del sistema
// ----------------------------------------------------------------------

fn font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    // Carpeta propia (para empaquetar fuentes en iPad/Android).
    if let Ok(d) = std::env::var("MOTOR_FONT_DIR") {
        dirs.push(PathBuf::from(d));
    }
    if let Ok(w) = std::env::var("WINDIR") {
        dirs.push(PathBuf::from(w).join("Fonts"));
    }
    for d in [
        "/System/Library/Fonts/Supplemental",
        "/System/Library/Fonts",
        "/Library/Fonts",
        "/system/fonts",
        "/usr/share/fonts/truetype/liberation",
        "/usr/share/fonts/truetype/liberation2",
        "/usr/share/fonts/truetype/dejavu",
        "/usr/share/fonts/truetype/noto",
        "/usr/share/fonts/liberation-sans",
        "/usr/share/fonts/liberation-serif",
        "/usr/share/fonts/liberation-mono",
        "/usr/share/fonts/dejavu-sans-fonts",
        "/usr/share/fonts/google-noto",
        "/usr/share/fonts/noto",
        "/usr/share/fonts/TTF",
        "/usr/share/fonts/truetype",
    ] {
        dirs.push(PathBuf::from(d));
    }
    dirs
}

fn candidates(family: &str, bold: bool, italic: bool) -> Vec<&'static str> {
    let style = (bold as u8) << 1 | italic as u8;
    match (family, style) {
        ("serif", 0) => vec![
            "times.ttf",
            "Times New Roman.ttf",
            "LiberationSerif-Regular.ttf",
            "NotoSerif-Regular.ttf",
            "DejaVuSerif.ttf",
        ],
        ("serif", 1) => vec![
            "timesi.ttf",
            "Times New Roman Italic.ttf",
            "LiberationSerif-Italic.ttf",
            "NotoSerif-Italic.ttf",
        ],
        ("serif", 2) => vec![
            "timesbd.ttf",
            "Times New Roman Bold.ttf",
            "LiberationSerif-Bold.ttf",
            "NotoSerif-Bold.ttf",
        ],
        ("serif", _) => vec![
            "timesbi.ttf",
            "Times New Roman Bold Italic.ttf",
            "LiberationSerif-BoldItalic.ttf",
            "NotoSerif-BoldItalic.ttf",
        ],
        ("mono", 0) => vec![
            "cour.ttf",
            "Courier New.ttf",
            "LiberationMono-Regular.ttf",
            "DroidSansMono.ttf",
            "DejaVuSansMono.ttf",
        ],
        ("mono", 1) => vec![
            "couri.ttf",
            "Courier New Italic.ttf",
            "LiberationMono-Italic.ttf",
        ],
        ("mono", 2) => vec![
            "courbd.ttf",
            "Courier New Bold.ttf",
            "LiberationMono-Bold.ttf",
        ],
        ("mono", _) => vec![
            "courbi.ttf",
            "Courier New Bold Italic.ttf",
            "LiberationMono-BoldItalic.ttf",
        ],
        (_, 0) => vec![
            "arial.ttf",
            "Arial.ttf",
            "LiberationSans-Regular.ttf",
            "Roboto-Regular.ttf",
            "DejaVuSans.ttf",
        ],
        (_, 1) => vec![
            "ariali.ttf",
            "Arial Italic.ttf",
            "LiberationSans-Italic.ttf",
            "Roboto-Italic.ttf",
        ],
        (_, 2) => vec![
            "arialbd.ttf",
            "Arial Bold.ttf",
            "LiberationSans-Bold.ttf",
            "Roboto-Bold.ttf",
            "DejaVuSans-Bold.ttf",
        ],
        (_, _) => vec![
            "arialbi.ttf",
            "Arial Bold Italic.ttf",
            "LiberationSans-BoldItalic.ttf",
            "Roboto-BoldItalic.ttf",
        ],
    }
}

type FontCache = Mutex<HashMap<String, Option<Arc<TrueType>>>>;

/// Escoge una fuente del sistema parecida a la pedida (cacheada para todo el proceso).
fn system_font(base: &[u8], flags: i64) -> Option<Arc<TrueType>> {
    static CACHE: OnceLock<FontCache> = OnceLock::new();
    let name = String::from_utf8_lossy(base).to_ascii_lowercase();
    if name.contains("symbol") || name.contains("dingbats") {
        return None;
    }
    let mono = flags & 1 != 0 || name.contains("courier") || name.contains("mono");
    let serif = !mono
        && (flags & 2 != 0
            || name.contains("times")
            || name.contains("serif") && !name.contains("sans")
            || name.contains("georgia")
            || name.contains("garamond")
            || name.contains("roman"));
    let bold = flags & (1 << 18) != 0
        || name.contains("bold")
        || name.contains("black")
        || name.contains("heavy");
    let italic = flags & 64 != 0 || name.contains("italic") || name.contains("oblique");
    let family = if mono {
        "mono"
    } else if serif {
        "serif"
    } else {
        "sans"
    };
    let key = format!("{family}-{bold}-{italic}");

    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(f) = cache.lk().get(&key) {
        return f.clone();
    }
    let mut found = None;
    'outer: for file in candidates(family, bold, italic)
        .into_iter()
        .chain(candidates(family, false, false))
        .chain(candidates("sans", false, false))
    {
        for dir in font_dirs() {
            let p = dir.join(file);
            if let Ok(data) = std::fs::read(&p) {
                if let Some(tt) = TrueType::parse(data, 0) {
                    found = Some(Arc::new(tt));
                    break 'outer;
                }
            }
        }
    }
    cache.lk().insert(key, found.clone());
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nombres_de_glifo() {
        assert_eq!(name_to_unicode(b"eacute"), Some(0xE9));
        assert_eq!(name_to_unicode(b"ntilde"), Some(0xF1));
        assert_eq!(name_to_unicode(b"uni20AC"), Some(0x20AC));
        assert_eq!(name_to_unicode(b"a.sc"), Some(b'a' as u32));
    }

    #[test]
    fn to_unicode_cmap() {
        let cmap = b"2 beginbfchar <0003> <0020> <0011> <00E9> endbfchar \
                     1 beginbfrange <0041> <0043> <0061> endbfrange \
                     1 beginbfrange <0050> <0051> [<0078> <D83DDE00>] endbfrange";
        let m = parse_to_unicode(cmap);
        assert_eq!(m.get(&3).map(String::as_str), Some(" "));
        assert_eq!(m.get(&0x11).map(String::as_str), Some("é"));
        assert_eq!(m.get(&0x42).map(String::as_str), Some("b"));
        assert_eq!(m.get(&0x51).map(String::as_str), Some("😀"));
    }

    #[test]
    fn quita_prefijo_de_subconjunto() {
        assert_eq!(strip_subset(b"ABCDEF+Arial-Bold"), b"Arial-Bold");
        assert_eq!(strip_subset(b"Arial"), b"Arial");
    }
}

/// Fuente sans del sistema para la interfaz del visor (Segoe UI en Windows,
/// San Francisco o Helvetica en Mac, Roboto en Android...).
pub fn ui_font(bold: bool) -> Option<Arc<TrueType>> {
    let names: &[&str] = if bold {
        &[
            "segoeuib.ttf",
            "SFNS.ttf",
            "Roboto-Bold.ttf",
            "NotoSans-Bold.ttf",
            "LiberationSans-Bold.ttf",
            "DejaVuSans-Bold.ttf",
        ]
    } else {
        &[
            "segoeui.ttf",
            "SFNS.ttf",
            "Roboto-Regular.ttf",
            "NotoSans-Regular.ttf",
            "LiberationSans-Regular.ttf",
            "DejaVuSans.ttf",
        ]
    };
    for name in names {
        for dir in font_dirs() {
            if let Ok(data) = std::fs::read(dir.join(name)) {
                if let Some(tt) = TrueType::parse(data, 0) {
                    return Some(Arc::new(tt));
                }
            }
        }
    }
    system_font(if bold { b"Helvetica-Bold" } else { b"Helvetica" }, 0)
}

/// Fuente del sistema con las medidas de Helvetica (Arial en Windows,
/// Liberation Sans en Linux, Helvetica en Mac): para medir texto que se
/// escribirá con la Helvetica estándar de PDF.
pub fn helvetica_metrics(bold: bool) -> Option<Arc<TrueType>> {
    system_font(if bold { b"Helvetica-Bold" } else { b"Helvetica" }, 0)
}

/// Símbolos de ZapfDingbats más usados en formularios, en unidades de em
/// (línea base en 0): ✓ ✔ ✖ ● ■ ◆ ★.
fn dingbat(code: u32) -> Option<Path> {
    use super::geom::Pt;
    let mut p = Path::new();
    let poly = |p: &mut Path, pts: &[(f32, f32)]| {
        p.move_to(Pt::new(pts[0].0, pts[0].1));
        for &(x, y) in &pts[1..] {
            p.line_to(Pt::new(x, y));
        }
        p.close();
    };
    match code {
        // ✓ y ✔ (marca de verificación).
        0x33 | 0x34 => poly(
            &mut p,
            &[(0.06, 0.38), (0.30, 0.10), (0.78, 0.70), (0.68, 0.78), (0.30, 0.28), (0.15, 0.47)],
        ),
        // ✖ (aspa).
        0x37 | 0x38 => {
            let t = 0.09;
            poly(&mut p, &[(0.10 - t, 0.08 + t), (0.10 + t, 0.08 - t), (0.70 + t, 0.68 - t), (0.70 - t, 0.68 + t)]);
            poly(&mut p, &[(0.70 - t, 0.08 - t), (0.70 + t, 0.08 + t), (0.10 + t, 0.68 + t), (0.10 - t, 0.68 - t)]);
        }
        // ● (círculo).
        0x6C => {
            let (cx, cy, r) = (0.40f32, 0.36f32, 0.33f32);
            let k = 0.5523 * r;
            p.move_to(Pt::new(cx + r, cy));
            p.cubic_to(Pt::new(cx + r, cy + k), Pt::new(cx + k, cy + r), Pt::new(cx, cy + r));
            p.cubic_to(Pt::new(cx - k, cy + r), Pt::new(cx - r, cy + k), Pt::new(cx - r, cy));
            p.cubic_to(Pt::new(cx - r, cy - k), Pt::new(cx - k, cy - r), Pt::new(cx, cy - r));
            p.cubic_to(Pt::new(cx + k, cy - r), Pt::new(cx + r, cy - k), Pt::new(cx + r, cy));
            p.close();
        }
        // ■ (cuadrado).
        0x6E => poly(&mut p, &[(0.06, 0.04), (0.70, 0.04), (0.70, 0.68), (0.06, 0.68)]),
        // ◆ (rombo).
        0x75 => poly(&mut p, &[(0.38, 0.0), (0.74, 0.36), (0.38, 0.72), (0.02, 0.36)]),
        // ★ (estrella).
        0x48 => {
            let (cx, cy) = (0.40f32, 0.34f32);
            let pts: Vec<(f32, f32)> = (0..10)
                .map(|i| {
                    let r = if i % 2 == 0 { 0.38 } else { 0.15 };
                    let a = std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                    (cx + r * a.cos(), cy + r * a.sin())
                })
                .collect();
            poly(&mut p, &pts);
        }
        _ => return None,
    }
    Some(p)
}
