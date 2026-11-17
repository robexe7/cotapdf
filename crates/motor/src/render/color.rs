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
    Pattern,
}

impl ColorSpace {
    pub fn ncomps(&self) -> usize {
        match self {
            ColorSpace::Gray | ColorSpace::Indexed { .. } | ColorSpace::Pattern => 1,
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
                let mut comps = [0.0f32; 4];
                for (i, v) in comps.iter_mut().take(n).enumerate() {
                    *v = lookup.get(idx * n + i).copied().unwrap_or(0) as f32 / 255.0;
                }
                if matches!(**base, ColorSpace::Lab) {
                    // Lab indexado: escalar al rango real.
                    comps[0] *= 100.0;
                    comps[1] = comps[1] * 255.0 - 128.0;
                    comps[2] = comps[2] * 255.0 - 128.0;
                }
                base.to_rgb(&comps[..n])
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
            ColorSpace::Pattern => [0.5; 3],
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
                b"Pattern" => Some(ColorSpace::Pattern),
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
                    b"Pattern" => Some(ColorSpace::Pattern),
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

/// Funciones PDF (tipo 2 exponencial, tipo 3 por tramos, tipo 0 muestreada).
#[derive(Debug, Clone)]
pub enum Function {
    Exponential {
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

impl Function {
    pub fn parse(doc: &Document, o: &Object) -> Option<Function> {
        let r = doc.resolve(o).ok()?;
        let d = r.as_dict()?;
        match d.get_int(b"FunctionType")? {
            2 => Some(Function::Exponential {
                c0: floats(d.get(b"C0")).unwrap_or_else(|| vec![0.0]),
                c1: floats(d.get(b"C1")).unwrap_or_else(|| vec![1.0]),
                n: d.get(b"N").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32,
            }),
            3 => {
                let fa = doc.resolve(d.get(b"Functions")?).ok()?;
                let funcs: Vec<Function> = fa
                    .as_array()?
                    .iter()
                    .filter_map(|f| Function::parse(doc, f))
                    .collect();
                let domain = pairs(d.get(b"Domain"))?.first().copied()?;
                Some(Function::Stitching {
                    domain,
                    funcs,
                    bounds: floats(d.get(b"Bounds")).unwrap_or_default(),
                    encode: pairs(d.get(b"Encode")).unwrap_or_default(),
                })
            }
            0 => {
                let s = r.as_stream()?;
                let size: Vec<usize> = s
                    .dict
                    .get(b"Size")?
                    .as_array()?
                    .iter()
                    .filter_map(|v| v.as_int().map(|i| i.max(1) as usize))
                    .collect();
                let domain = pairs(d.get(b"Domain"))?;
                let range = pairs(d.get(b"Range"))?;
                let encode = pairs(d.get(b"Encode"))
                    .unwrap_or_else(|| size.iter().map(|&n| (0.0, (n - 1) as f32)).collect());
                let decode = pairs(d.get(b"Decode")).unwrap_or_else(|| range.clone());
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
            // Tipo 4 (calculadora PostScript): pendiente.
            _ => None,
        }
    }

    pub fn eval(&self, input: &[f32]) -> Vec<f32> {
        match self {
            Function::Exponential { c0, c1, n } => {
                let x = input.first().copied().unwrap_or(0.0).clamp(0.0, 1.0);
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
                    .clamp(domain.0, domain.1);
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
                let t = if hi > lo {
                    e0 + (x - lo) / (hi - lo) * (e1 - e0)
                } else {
                    e0
                };
                funcs[i].eval(&[t])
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
                // Solo 1 entrada (el caso de las tintas), sin interpolar entre muestras.
                let x = input.first().copied().unwrap_or(0.0);
                let (d0, d1) = domain.first().copied().unwrap_or((0.0, 1.0));
                let (e0, e1) = encode.first().copied().unwrap_or((0.0, 1.0));
                let x = x.clamp(d0.min(d1), d0.max(d1));
                let e = if d1 != d0 {
                    e0 + (x - d0) / (d1 - d0) * (e1 - e0)
                } else {
                    e0
                };
                let idx = (e.round().max(0.0) as usize).min(size.first().copied().unwrap_or(1) - 1);
                let max = ((1u64 << *bps) - 1) as f32;
                (0..*outputs)
                    .map(|o| {
                        let bit = (idx * outputs + o) as u64 * *bps as u64;
                        let v = read_bits(samples, bit, *bps) as f32 / max;
                        let (a, b) = decode.get(o).copied().unwrap_or((0.0, 1.0));
                        a + v * (b - a)
                    })
                    .collect()
            }
        }
    }
}

fn read_bits(data: &[u8], bit: u64, n: u32) -> u32 {
    let mut v = 0u32;
    for i in 0..n as u64 {
        let b = bit + i;
        let byte = data.get((b / 8) as usize).copied().unwrap_or(0);
        v = (v << 1) | ((byte >> (7 - (b % 8))) & 1) as u32;
    }
    v
}
