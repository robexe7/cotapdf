//! Espacios de color PDF convertidos a RGB de pantalla.

use crate::document::Document;
use crate::object::{Dict, Object};

#[derive(Debug, Clone)]
pub enum ColorSpace {
    Gray,
    Rgb,
    Cmyk,
    Lab,
    Indexed {
        base: Box<ColorSpace>,
        hival: u32,
        lookup: Vec<u8>,
    },
    /// Separation / DeviceN: tintas planas convertidas con su función.
    Tint {
        n: usize,
        alt: Box<ColorSpace>,
        func: Option<Function>,
    },
    /// Patrón; con espacio base si es un patrón sin color propio.
    Pattern(Option<Box<ColorSpace>>),
}

impl ColorSpace {
    pub fn ncomps(&self) -> usize {
        match self {
            ColorSpace::Gray | ColorSpace::Indexed { .. } | ColorSpace::Pattern(_) => 1,
            ColorSpace::Rgb | ColorSpace::Lab => 3,
            ColorSpace::Cmyk => 4,
            ColorSpace::Tint { n, .. } => *n,
        }
    }

    /// Color inicial al seleccionar el espacio (`cs`/`CS`).
    pub fn initial(&self) -> Vec<f32> {
        match self {
            ColorSpace::Cmyk => vec![0.0, 0.0, 0.0, 1.0],
            ColorSpace::Tint { n, .. } => vec![1.0; *n],
            _ => vec![0.0; self.ncomps()],
        }
    }

    /// Rango de decodificación por defecto de una imagen con `bpc` bits.
    pub fn default_decode(&self, bpc: u32) -> Vec<(f32, f32)> {
        match self {
            ColorSpace::Indexed { .. } => vec![(0.0, ((1u32 << bpc.min(16)) - 1) as f32)],
            ColorSpace::Lab => vec![(0.0, 100.0), (-100.0, 100.0), (-100.0, 100.0)],
            _ => vec![(0.0, 1.0); self.ncomps()],
        }
    }

    pub fn to_rgb(&self, c: &[f32]) -> [f32; 3] {
        let g = |i: usize| c.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        match self {
            ColorSpace::Gray => [g(0); 3],
            ColorSpace::Rgb => [g(0), g(1), g(2)],
            ColorSpace::Cmyk => cmyk_to_rgb(g(0), g(1), g(2), g(3)),
            ColorSpace::Lab => lab_to_rgb(
                c.first().copied().unwrap_or(0.0),
                c.get(1).copied().unwrap_or(0.0),
                c.get(2).copied().unwrap_or(0.0),
            ),
            ColorSpace::Indexed {
                base,
                hival,
                lookup,
            } => {
                let idx = (c.first().copied().unwrap_or(0.0).round().max(0.0) as u32).min(*hival)
                    as usize;
                let n = base.ncomps();
                let fill = |comps: &mut [f32]| {
                    for (i, v) in comps.iter_mut().enumerate() {
                        *v = lookup.get(idx * n + i).copied().unwrap_or(0) as f32 / 255.0;
                    }
                    if matches!(**base, ColorSpace::Lab) && comps.len() >= 3 {
                        // Indexed Lab: scale from [0..1] to real Lab range.
                        comps[0] *= 100.0;
                        comps[1] = comps[1] * 255.0 - 128.0;
                        comps[2] = comps[2] * 255.0 - 128.0;
                    }
                };
                if n <= 4 {
                    let mut comps = [0.0f32; 4];
                    fill(&mut comps[..n]);
                    base.to_rgb(&comps[..n])
                } else {
                    let mut comps = vec![0.0f32; n];
                    fill(&mut comps);
                    base.to_rgb(&comps)
                }
            }
            ColorSpace::Tint { n, alt, func } => match func {
                Some(f) => {
                    let out = f.eval(&c[..(*n).min(c.len())]);
                    alt.to_rgb(&out)
                }
                None => {
                    // Sin función usable: la tinta se muestra como gris.
                    let t = (0..*n).map(g).fold(0.0f32, f32::max);
                    [1.0 - t; 3]
                }
            },
            ColorSpace::Pattern(base) => match base {
                Some(b) => b.to_rgb(c),
                None => [0.5; 3],
            },
        }
    }

    pub fn to_rgb8(&self, c: &[f32]) -> [u8; 3] {
        let [r, g, b] = self.to_rgb(c);
        [
            (r * 255.0 + 0.5) as u8,
            (g * 255.0 + 0.5) as u8,
            (b * 255.0 + 0.5) as u8,
        ]
    }

    /// Interpreta un espacio de color. `resources` sirve para buscar nombres
    /// definidos en `/ColorSpace`.
    pub fn parse(doc: &Document, o: &Object, resources: Option<&Dict>) -> Option<ColorSpace> {
        Self::parse_depth(doc, o, resources, 0)
    }

    fn parse_depth(
        doc: &Document,
        o: &Object,
        resources: Option<&Dict>,
        depth: u32,
    ) -> Option<ColorSpace> {
        if depth > 8 {
            return None;
        }
        let o = doc.resolve(o).ok()?;
        match &*o {
            Object::Name(n) => match n.as_slice() {
                b"DeviceGray" | b"G" | b"CalGray" => Some(ColorSpace::Gray),
                b"DeviceRGB" | b"RGB" | b"CalRGB" => Some(ColorSpace::Rgb),
                b"DeviceCMYK" | b"CMYK" => Some(ColorSpace::Cmyk),
                b"Pattern" => Some(ColorSpace::Pattern(None)),
                other => {
                    let res = resources?;
                    let csd = doc.resolve(res.get(b"ColorSpace")?).ok()?;
                    let def = csd.as_dict()?.get(other)?.clone();
                    Self::parse_depth(doc, &def, None, depth + 1)
                }
            },
            Object::Array(a) => {
                let kind = a.first()?.as_name()?;
                match kind {
                    b"DeviceGray" | b"CalGray" | b"G" => Some(ColorSpace::Gray),
                    b"DeviceRGB" | b"CalRGB" | b"RGB" => Some(ColorSpace::Rgb),
                    b"DeviceCMYK" | b"CMYK" => Some(ColorSpace::Cmyk),
                    b"Lab" => Some(ColorSpace::Lab),
                    b"ICCBased" => {
                        let s = doc.resolve(a.get(1)?).ok()?;
                        let d = s.as_dict()?;
                        if let Some(alt) = d.get(b"Alternate") {
                            if let Some(cs) = Self::parse_depth(doc, alt, resources, depth + 1) {
                                return Some(cs);
                            }
                        }
                        match d.get_int(b"N") {
                            Some(1) => Some(ColorSpace::Gray),
                            Some(4) => Some(ColorSpace::Cmyk),
                            _ => Some(ColorSpace::Rgb),
                        }
                    }
                    b"Indexed" | b"I" => {
                        let base = Self::parse_depth(doc, a.get(1)?, resources, depth + 1)?;
                        let hival = doc.resolve(a.get(2)?).ok()?.as_int()?.clamp(0, 255) as u32;
                        let lk = doc.resolve(a.get(3)?).ok()?;
                        let lookup = match &*lk {
                            Object::String(s) => s.clone(),
                            Object::Stream(s) => doc.decode_stream(s).ok()?,
                            _ => return None,
                        };
                        Some(ColorSpace::Indexed {
                            base: Box::new(base),
                            hival,
                            lookup,
                        })
                    }
                    b"Separation" | b"DeviceN" => {
                        let n = if kind == b"Separation" {
                            1
                        } else {
                            doc.resolve(a.get(1)?).ok()?.as_array()?.len().max(1)
                        };
                        // Separation /All = registro (todas las tintas): negro.
                        if kind == b"Separation"
                            && a.get(1).and_then(|o| o.as_name()) == Some(b"None")
                        {
                            return Some(ColorSpace::Tint {
                                n,
                                alt: Box::new(ColorSpace::Gray),
                                func: None,
                            });
                        }
                        let alt = Self::parse_depth(doc, a.get(2)?, resources, depth + 1)
                            .unwrap_or(ColorSpace::Gray);
                        let func = a.get(3).and_then(|f| Function::parse(doc, f));
                        Some(ColorSpace::Tint {
                            n,
                            alt: Box::new(alt),
                            func,
                        })
                    }
                    b"Pattern" => Some(ColorSpace::Pattern(
                        a.get(1)
                            .and_then(|b| Self::parse_depth(doc, b, resources, depth + 1))
                            .map(Box::new),
                    )),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

pub fn cmyk_to_rgb(c: f32, m: f32, y: f32, k: f32) -> [f32; 3] {
    // Conversión simple; un perfil de color real llegará con la gestión ICC.
    [
        (1.0 - c) * (1.0 - k),
        (1.0 - m) * (1.0 - k),
        (1.0 - y) * (1.0 - k),
    ]
}

fn lab_to_rgb(l: f32, a: f32, b: f32) -> [f32; 3] {
    let fy = (l + 16.0) / 116.0;
    let fx = fy + a / 500.0;
    let fz = fy - b / 200.0;
    let f = |t: f32| {
        if t > 6.0 / 29.0 {
            t * t * t
        } else {
            3.0 * (6.0f32 / 29.0).powi(2) * (t - 4.0 / 29.0)
        }
    };
    // Blanco D65.
    let (x, y, z) = (0.9505 * f(fx), f(fy), 1.089 * f(fz));
    let r = 3.2406 * x - 1.5372 * y - 0.4986 * z;
    let g = -0.9689 * x + 1.8758 * y + 0.0415 * z;
    let bb = 0.0557 * x - 0.2040 * y + 1.0570 * z;
    let gamma = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.0031308 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    [gamma(r), gamma(g), gamma(bb)]
}

/// Funciones PDF: tipo 0 (muestreada, N entradas con interpolación
/// multilineal), 2 (exponencial), 3 (por tramos) y 4 (calculadora PostScript).
#[derive(Debug, Clone)]
pub enum Function {
    Exponential {
        domain: (f32, f32),
        c0: Vec<f32>,
        c1: Vec<f32>,
        n: f32,
    },
    Stitching {
        domain: (f32, f32),
        funcs: Vec<Function>,
        bounds: Vec<f32>,
        encode: Vec<(f32, f32)>,
    },
    Sampled {
        size: Vec<usize>,
        bps: u32,
        domain: Vec<(f32, f32)>,
        encode: Vec<(f32, f32)>,
        decode: Vec<(f32, f32)>,
        outputs: usize,
        samples: Vec<u8>,
    },
    PostScript {
        domain: Vec<(f32, f32)>,
        range: Vec<(f32, f32)>,
        prog: Vec<PsOp>,
    },
}

fn pairs(o: Option<&Object>) -> Option<Vec<(f32, f32)>> {
    let a = o?.as_array()?;
    Some(
        a.chunks(2)
            .filter_map(|c| Some((c.first()?.as_f64()? as f32, c.get(1)?.as_f64()? as f32)))
            .collect(),
    )
}

fn floats(o: Option<&Object>) -> Option<Vec<f32>> {
    Some(
        o?.as_array()?
            .iter()
            .filter_map(|v| v.as_f64().map(|f| f as f32))
            .collect(),
    )
}

#[inline]
fn interp(x: f32, x0: f32, x1: f32, y0: f32, y1: f32) -> f32 {
    if x1 == x0 {
        y0
    } else {
        y0 + (x - x0) * (y1 - y0) / (x1 - x0)
    }
}

impl Function {
    pub fn parse(doc: &Document, o: &Object) -> Option<Function> {
        Self::parse_depth(doc, o, 0)
    }

    fn parse_depth(doc: &Document, o: &Object, depth: u32) -> Option<Function> {
        if depth > 8 {
            return None;
        }
        let r = doc.resolve(o).ok()?;
        let d = match &*r {
            Object::Stream(s) => &s.dict,
            Object::Dict(d) => d,
            _ => return None,
        };
        let get = |k: &[u8]| d.get(k).map(|v| doc.resolve_deep(v, 0));
        match d.get_int(b"FunctionType")? {
            2 => Some(Function::Exponential {
                domain: pairs(get(b"Domain").as_ref())
                    .and_then(|v| v.first().copied())
                    .unwrap_or((0.0, 1.0)),
                c0: floats(get(b"C0").as_ref()).unwrap_or_else(|| vec![0.0]),
                c1: floats(get(b"C1").as_ref()).unwrap_or_else(|| vec![1.0]),
                n: get(b"N").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32,
            }),
            3 => {
                let fa = doc.resolve(d.get(b"Functions")?).ok()?;
                let funcs: Vec<Function> = fa
                    .as_array()?
                    .iter()
                    .filter_map(|f| Function::parse_depth(doc, f, depth + 1))
                    .collect();
                let domain = pairs(get(b"Domain").as_ref())?.first().copied()?;
                Some(Function::Stitching {
                    domain,
                    funcs,
                    bounds: floats(get(b"Bounds").as_ref()).unwrap_or_default(),
                    encode: pairs(get(b"Encode").as_ref()).unwrap_or_default(),
                })
            }
            0 => {
                let s = r.as_stream()?;
                let size: Vec<usize> = get(b"Size")?
                    .as_array()?
                    .iter()
                    .filter_map(|v| v.as_int().map(|i| i.max(1) as usize))
                    .collect();
                let domain = pairs(get(b"Domain").as_ref())?;
                let range = pairs(get(b"Range").as_ref())?;
                let encode = pairs(get(b"Encode").as_ref())
                    .unwrap_or_else(|| size.iter().map(|&n| (0.0, (n - 1) as f32)).collect());
                let decode = pairs(get(b"Decode").as_ref()).unwrap_or_else(|| range.clone());
                if size.is_empty() || size.len() > 8 {
                    return None;
                }
                Some(Function::Sampled {
                    bps: d.get_int(b"BitsPerSample").unwrap_or(8).clamp(1, 32) as u32,
                    size,
                    domain,
                    encode,
                    decode,
                    outputs: range.len(),
                    samples: doc.decode_stream(s).ok()?,
                })
            }
            4 => {
                let s = r.as_stream()?;
                let code = doc.decode_stream(s).ok()?;
                Some(Function::PostScript {
                    domain: pairs(get(b"Domain").as_ref())?,
                    range: pairs(get(b"Range").as_ref())?,
                    prog: ps_parse(&code)?,
                })
            }
            _ => None,
        }
    }

    pub fn eval(&self, input: &[f32]) -> Vec<f32> {
        match self {
            Function::Exponential { domain, c0, c1, n } => {
                let x = input
                    .first()
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(domain.0.min(domain.1), domain.0.max(domain.1));
                let xn = x.powf(*n);
                c0.iter()
                    .zip(c1.iter())
                    .map(|(a, b)| a + xn * (b - a))
                    .collect()
            }
            Function::Stitching {
                domain,
                funcs,
                bounds,
                encode,
            } => {
                if funcs.is_empty() {
                    return vec![0.0];
                }
                let x = input
                    .first()
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(domain.0.min(domain.1), domain.0.max(domain.1));
                let i = bounds
                    .iter()
                    .take_while(|b| x >= **b)
                    .count()
                    .min(funcs.len() - 1);
                let lo = if i == 0 { domain.0 } else { bounds[i - 1] };
                let hi = if i < bounds.len() {
                    bounds[i]
                } else {
                    domain.1
                };
                let (e0, e1) = encode.get(i).copied().unwrap_or((0.0, 1.0));
                funcs[i].eval(&[interp(x, lo, hi, e0, e1)])
            }
            Function::Sampled {
                size,
                bps,
                domain,
                encode,
                decode,
                outputs,
                samples,
            } => {
                let m = size.len();
                let mut base = [0usize; 8];
                let mut frac = [0f32; 8];
                for i in 0..m {
                    let (d0, d1) = domain.get(i).copied().unwrap_or((0.0, 1.0));
                    let (e0, e1) = encode
                        .get(i)
                        .copied()
                        .unwrap_or((0.0, (size[i] - 1) as f32));
                    let x = input
                        .get(i)
                        .copied()
                        .unwrap_or(0.0)
                        .clamp(d0.min(d1), d0.max(d1));
                    let e = interp(x, d0, d1, e0, e1).clamp(0.0, (size[i] - 1) as f32);
                    let b = (e.floor() as usize).min(size[i] - 1);
                    base[i] = b;
                    frac[i] = if b + 1 < size[i] { e - b as f32 } else { 0.0 };
                }
                let max = ((1u64 << *bps) - 1) as f32;
                let sample = |idx: usize, o: usize| -> f32 {
                    let bit = (idx * outputs + o) as u64 * *bps as u64;
                    read_bits(samples, bit, *bps) as f32 / max
                };
                (0..*outputs)
                    .map(|o| {
                        // Interpolación multilineal entre las 2^m muestras vecinas.
                        let mut v = 0.0f32;
                        for corner in 0..(1usize << m) {
                            let mut w = 1.0f32;
                            let mut idx = 0usize;
                            let mut stride = 1usize;
                            for i in 0..m {
                                let up = (corner >> i) & 1 == 1;
                                w *= if up { frac[i] } else { 1.0 - frac[i] };
                                idx += (base[i] + up as usize).min(size[i] - 1) * stride;
                                stride *= size[i];
                            }
                            if w > 0.0 {
                                v += w * sample(idx, o);
                            }
                        }
                        let (a, b) = decode.get(o).copied().unwrap_or((0.0, 1.0));
                        a + v * (b - a)
                    })
                    .collect()
            }
            Function::PostScript {
                domain,
                range,
                prog,
            } => {
                let mut st: Vec<Val> = domain
                    .iter()
                    .enumerate()
                    .map(|(i, &(a, b))| {
                        Val::N(
                            input
                                .get(i)
                                .copied()
                                .unwrap_or(0.0)
                                .clamp(a.min(b), a.max(b)) as f64,
                        )
                    })
                    .collect();
                ps_run(prog, &mut st, 0);
                let n = range.len();
                let start = st.len().saturating_sub(n);
                (0..n)
                    .map(|i| {
                        let v = st.get(start + i).map(|v| v.num()).unwrap_or(0.0) as f32;
                        let (a, b) = range[i];
                        v.clamp(a.min(b), a.max(b))
                    })
                    .collect()
            }
        }
    }
}

fn read_bits(data: &[u8], bit: u64, n: u32) -> u32 {
    if n == 8 && bit % 8 == 0 {
        return data.get((bit / 8) as usize).copied().unwrap_or(0) as u32;
    }
    let mut v = 0u32;
    for i in 0..n as u64 {
        let b = bit + i;
        let byte = data.get((b / 8) as usize).copied().unwrap_or(0);
        v = (v << 1) | ((byte >> (7 - (b % 8))) & 1) as u32;
    }
    v
}

// ----------------------------------------------------------------------
// Calculadora PostScript (funciones de tipo 4)
// ----------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum PsOp {
    Num(f64),
    Bool(bool),
    Op(&'static str),
    If(Vec<PsOp>),
    IfElse(Vec<PsOp>, Vec<PsOp>),
}

#[derive(Debug, Clone, Copy)]
enum Val {
    N(f64),
    B(bool),
}

impl Val {
    fn num(self) -> f64 {
        match self {
            Val::N(v) => v,
            Val::B(b) => b as i32 as f64,
        }
    }
}

const PS_OPS: [&str; 38] = [
    "abs", "add", "atan", "ceiling", "cos", "cvi", "cvr", "div", "exp", "floor", "idiv", "ln",
    "log", "mod", "mul", "neg", "round", "sin", "sqrt", "sub", "truncate", "and", "bitshift",
    "eq", "ge", "gt", "le", "lt", "ne", "not", "or", "xor", "copy", "dup", "exch", "index", "pop",
    "roll",
];

fn ps_parse(code: &[u8]) -> Option<Vec<PsOp>> {
    let text = String::from_utf8_lossy(code);
    let mut toks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch == '{' || ch == '}' {
            if !cur.is_empty() {
                toks.push(std::mem::take(&mut cur));
            }
            toks.push(ch.to_string());
        } else if ch.is_whitespace() {
            if !cur.is_empty() {
                toks.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        toks.push(cur);
    }
    if toks.first().map(String::as_str) != Some("{") {
        return None;
    }
    let mut pos = 1;
    ps_block(&toks, &mut pos, 0)
}

fn ps_block(toks: &[String], pos: &mut usize, depth: u32) -> Option<Vec<PsOp>> {
    if depth > 32 {
        return None;
    }
    let mut out = Vec::new();
    let mut pending: Vec<Vec<PsOp>> = Vec::new();
    while *pos < toks.len() {
        let t = &toks[*pos];
        *pos += 1;
        match t.as_str() {
            "}" => return Some(out),
            "{" => pending.push(ps_block(toks, pos, depth + 1)?),
            "if" => {
                let b = pending.pop()?;
                out.push(PsOp::If(b));
            }
            "ifelse" => {
                let e = pending.pop()?;
                let b = pending.pop()?;
                out.push(PsOp::IfElse(b, e));
            }
            "true" => out.push(PsOp::Bool(true)),
            "false" => out.push(PsOp::Bool(false)),
            s => {
                if let Ok(v) = s.parse::<f64>() {
                    out.push(PsOp::Num(v));
                } else if let Some(op) = PS_OPS.iter().find(|o| **o == s) {
                    out.push(PsOp::Op(op));
                } else {
                    return None;
                }
            }
        }
    }
    Some(out)
}

fn ps_run(prog: &[PsOp], st: &mut Vec<Val>, depth: u32) {
    if depth > 32 {
        return;
    }
    for op in prog {
        if st.len() > 1000 {
            return;
        }
        match op {
            PsOp::Num(v) => st.push(Val::N(*v)),
            PsOp::Bool(b) => st.push(Val::B(*b)),
            PsOp::If(b) => {
                if let Some(Val::B(true)) = st.pop() {
                    ps_run(b, st, depth + 1);
                }
            }
            PsOp::IfElse(b, e) => match st.pop() {
                Some(Val::B(true)) => ps_run(b, st, depth + 1),
                _ => ps_run(e, st, depth + 1),
            },
            PsOp::Op(name) => ps_op(name, st),
        }
    }
}

fn pop(st: &mut Vec<Val>) -> Val {
    st.pop().unwrap_or(Val::N(0.0))
}

fn popn(st: &mut Vec<Val>) -> f64 {
    pop(st).num()
}

fn ps_op(name: &str, st: &mut Vec<Val>) {
    match name {
        "dup" => {
            let v = *st.last().unwrap_or(&Val::N(0.0));
            st.push(v);
        }
        "pop" => {
            st.pop();
        }
        "exch" => {
            let b = pop(st);
            let a = pop(st);
            st.push(b);
            st.push(a);
        }
        "copy" => {
            let n = popn(st).max(0.0) as usize;
            let l = st.len();
            if n <= l {
                for i in l - n..l {
                    st.push(st[i]);
                }
            }
        }
        "index" => {
            let n = popn(st).max(0.0) as usize;
            let v = st
                .len()
                .checked_sub(n + 1)
                .map(|i| st[i])
                .unwrap_or(Val::N(0.0));
            st.push(v);
        }
        "roll" => {
            let j = popn(st) as i64;
            let n = popn(st).max(0.0) as usize;
            let l = st.len();
            if n > 0 && n <= l {
                let k = j.rem_euclid(n as i64) as usize;
                st[l - n..].rotate_right(k);
            }
        }
        "not" => {
            let v = pop(st);
            st.push(match v {
                Val::B(b) => Val::B(!b),
                Val::N(n) => Val::N(!(n as i64) as f64),
            });
        }
        "and" | "or" | "xor" => {
            let b = pop(st);
            let a = pop(st);
            st.push(match (a, b) {
                (Val::B(x), Val::B(y)) => Val::B(match name {
                    "and" => x && y,
                    "or" => x || y,
                    _ => x ^ y,
                }),
                (x, y) => {
                    let (x, y) = (x.num() as i64, y.num() as i64);
                    Val::N(match name {
                        "and" => x & y,
                        "or" => x | y,
                        _ => x ^ y,
                    } as f64)
                }
            });
        }
        "eq" | "ne" | "gt" | "ge" | "lt" | "le" => {
            let b = popn(st);
            let a = popn(st);
            st.push(Val::B(match name {
                "eq" => a == b,
                "ne" => a != b,
                "gt" => a > b,
                "ge" => a >= b,
                "lt" => a < b,
                _ => a <= b,
            }));
        }
        "abs" | "neg" | "ceiling" | "floor" | "round" | "truncate" | "cvi" | "cvr" | "sqrt"
        | "sin" | "cos" | "ln" | "log" => {
            let a = popn(st);
            let r = match name {
                "abs" => a.abs(),
                "neg" => -a,
                "ceiling" => a.ceil(),
                "floor" => a.floor(),
                "round" => (a + 0.5).floor(),
                "truncate" | "cvi" => a.trunc(),
                "sqrt" => a.max(0.0).sqrt(),
                "sin" => a.to_radians().sin(),
                "cos" => a.to_radians().cos(),
                "ln" => a.ln(),
                "log" => a.log10(),
                _ => a,
            };
            st.push(Val::N(r));
        }
        _ => {
            let b = popn(st);
            let a = popn(st);
            let (ia, ib) = (a as i64, b as i64);
            let r = match name {
                "add" => a + b,
                "sub" => a - b,
                "mul" => a * b,
                "div" if b != 0.0 => a / b,
                "idiv" if ib != 0 => (ia / ib) as f64,
                "mod" if ib != 0 => (ia % ib) as f64,
                "exp" => a.powf(b),
                "atan" => {
                    let d = a.atan2(b).to_degrees();
                    if d < 0.0 {
                        d + 360.0
                    } else {
                        d
                    }
                }
                "bitshift" => (if ib >= 0 {
                    ia << ib.min(63)
                } else {
                    ia >> (-ib).min(63)
                }) as f64,
                _ => 0.0,
            };
            st.push(Val::N(r));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculadora_postscript() {
        let f = Function::PostScript {
            domain: vec![(0.0, 1.0)],
            range: vec![(0.0, 1.0), (0.0, 1.0)],
            prog: ps_parse(b"{ dup 0.5 gt { 1 exch sub } { 2 mul } ifelse dup mul 0.25 }")
                .unwrap(),
        };
        let v = f.eval(&[0.25]);
        assert!((v[0] - 0.25).abs() < 1e-6 && (v[1] - 0.25).abs() < 1e-6);
        let v = f.eval(&[0.75]);
        assert!((v[0] - 0.0625).abs() < 1e-6);
        let r = Function::PostScript {
            domain: vec![(0.0, 1.0); 3],
            range: vec![(0.0, 10.0); 3],
            prog: ps_parse(b"{ 3 1 roll }").unwrap(),
        };
        assert_eq!(r.eval(&[0.1, 0.2, 0.3]), vec![0.3, 0.1, 0.2]);
    }

    #[test]
    fn muestreada_bilineal() {
        // 2x2 muestras de 8 bits, 1 salida: 0, 255 / 255, 0
        let f = Function::Sampled {
            size: vec![2, 2],
            bps: 8,
            domain: vec![(0.0, 1.0), (0.0, 1.0)],
            encode: vec![(0.0, 1.0), (0.0, 1.0)],
            decode: vec![(0.0, 1.0)],
            outputs: 1,
            samples: vec![0, 255, 255, 0],
        };
        assert!((f.eval(&[0.5, 0.5])[0] - 0.5).abs() < 1e-6);
        assert!((f.eval(&[1.0, 0.0])[0] - 1.0).abs() < 1e-6);
        assert!((f.eval(&[0.25, 0.0])[0] - 0.25).abs() < 1e-6);
    }
}
