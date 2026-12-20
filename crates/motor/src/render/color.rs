//! Espacios de color PDF convertidos a RGB de pantalla.

use std::sync::{Arc, OnceLock};

use crate::document::Document;
use crate::object::{Dict, Object};

/// PDF rendering intent (ISO 32000-1 §8.6.5.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RenderIntent {
    Perceptual = 0,
    #[default]
    RelativeColorimetric = 1,
    Saturation = 2,
    AbsoluteColorimetric = 3,
}

impl RenderIntent {
    pub fn from_name(name: &[u8]) -> Option<RenderIntent> {
        match name {
            b"Perceptual" => Some(RenderIntent::Perceptual),
            b"RelativeColorimetric" => Some(RenderIntent::RelativeColorimetric),
            b"Saturation" => Some(RenderIntent::Saturation),
            b"AbsoluteColorimetric" => Some(RenderIntent::AbsoluteColorimetric),
            _ => None,
        }
    }

    fn to_moxcms(self) -> moxcms::RenderingIntent {
        match self {
            RenderIntent::Perceptual => moxcms::RenderingIntent::Perceptual,
            RenderIntent::RelativeColorimetric => moxcms::RenderingIntent::RelativeColorimetric,
            RenderIntent::Saturation => moxcms::RenderingIntent::Saturation,
            RenderIntent::AbsoluteColorimetric => moxcms::RenderingIntent::AbsoluteColorimetric,
        }
    }
}

/// A single-step (src -> sRGB) or two-step PDF/X soft-proofing (src -> OutputIntent -> sRGB) transform.
enum IccTransform {
    Direct(Arc<moxcms::Transform8BitExecutor>),
    ViaOutputIntent {
        to_oi: Arc<moxcms::Transform8BitExecutor>,
        oi_to_srgb: Arc<moxcms::Transform8BitExecutor>,
    },
}

impl IccTransform {
    fn transform(&self, src: &[u8], dst_rgb: &mut [u8], src_n: usize) -> bool {
        match self {
            IccTransform::Direct(x) => x.transform(src, dst_rgb).is_ok(),
            IccTransform::ViaOutputIntent { to_oi, oi_to_srgb } => {
                let pixels = src.len() / src_n;
                if pixels == 1 {
                    let mut cmyk = [0u8; 4];
                    to_oi.transform(src, &mut cmyk).is_ok()
                        && oi_to_srgb.transform(&cmyk, dst_rgb).is_ok()
                } else {
                    let mut cmyk = vec![0u8; pixels * 4];
                    to_oi.transform(src, &mut cmyk).is_ok()
                        && oi_to_srgb.transform(&cmyk, dst_rgb).is_ok()
                }
            }
        }
    }
}

/// Parsed ICC v2/v4 color profile with lazily cached sRGB transforms per rendering intent.
pub struct IccProfile {
    pub n: usize,
    profile: moxcms::ColorProfile,
    /// Optional document `/OutputIntents` CMYK profile for PDF/X soft-proofing.
    output_intent: Option<Arc<IccProfile>>,
    /// True when this profile IS the document's `/OutputIntents` profile (always displayed
    /// colorimetrically to sRGB regardless of the graphics state's `ri` source intent).
    is_output_intent: bool,
    xforms: [OnceLock<Option<IccTransform>>; 4],
}

impl std::fmt::Debug for IccProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IccProfile").field("n", &self.n).finish()
    }
}

impl IccProfile {
    pub fn from_bytes(
        bytes: &[u8],
        expected_n: Option<usize>,
        output_intent: Option<Arc<IccProfile>>,
        is_output_intent: bool,
    ) -> Option<Arc<IccProfile>> {
        let profile = moxcms::ColorProfile::new_from_slice(bytes).ok()?;
        let profile_n = match profile.color_space {
            moxcms::DataColorSpace::Gray => 1,
            moxcms::DataColorSpace::Rgb | moxcms::DataColorSpace::Lab => 3,
            moxcms::DataColorSpace::Cmyk => 4,
            _ => return None,
        };
        if let Some(en) = expected_n {
            if en != profile_n {
                return None;
            }
        }
        Some(Arc::new(IccProfile {
            n: profile_n,
            profile,
            output_intent,
            is_output_intent,
            xforms: [
                OnceLock::new(),
                OnceLock::new(),
                OnceLock::new(),
                OnceLock::new(),
            ],
        }))
    }

    fn layout(&self) -> Option<moxcms::Layout> {
        match self.n {
            1 => Some(moxcms::Layout::Gray),
            3 => Some(moxcms::Layout::Rgb),
            4 => Some(moxcms::Layout::Rgba), // moxcms uses 4-channel Rgba layout for CMYK
            _ => None,
        }
    }

    fn direct_srgb(&self, intent: RenderIntent) -> Option<Arc<moxcms::Transform8BitExecutor>> {
        let src_layout = self.layout()?;
        let srgb = moxcms::ColorProfile::new_srgb();
        let opts = moxcms::TransformOptions {
            rendering_intent: intent.to_moxcms(),
            ..Default::default()
        };
        self.profile
            .create_transform_8bit(src_layout, &srgb, moxcms::Layout::Rgb, opts)
            .ok()
    }

    fn transform_for(&self, intent: RenderIntent) -> Option<&IccTransform> {
        let effective = if self.is_output_intent {
            RenderIntent::RelativeColorimetric
        } else {
            intent
        };
        self.xforms[effective as usize]
            .get_or_init(|| {
                if let Some(oi) = &self.output_intent {
                    if let (Some(src_layout), Some(oi_srgb)) = (
                        self.layout(),
                        oi.direct_srgb(RenderIntent::RelativeColorimetric),
                    ) {
                        let opts = moxcms::TransformOptions {
                            rendering_intent: effective.to_moxcms(),
                            ..Default::default()
                        };
                        if let Ok(to_oi) = self.profile.create_transform_8bit(
                            src_layout,
                            &oi.profile,
                            moxcms::Layout::Rgba,
                            opts,
                        ) {
                            return Some(IccTransform::ViaOutputIntent {
                                to_oi,
                                oi_to_srgb: oi_srgb,
                            });
                        }
                    }
                }
                self.direct_srgb(effective).map(IccTransform::Direct)
            })
            .as_ref()
    }

    pub fn to_rgb(&self, c: &[f32], intent: RenderIntent) -> Option<[f32; 3]> {
        let xform = self.transform_for(intent)?;
        let mut src = [0u8; 4];
        for i in 0..self.n {
            let v = c.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
            src[i] = (v * 255.0 + 0.5) as u8;
        }
        let mut dst = [0u8; 3];
        if !xform.transform(&src[..self.n], &mut dst, self.n) {
            return None;
        }
        Some([
            dst[0] as f32 / 255.0,
            dst[1] as f32 / 255.0,
            dst[2] as f32 / 255.0,
        ])
    }

    /// Batch-converts interleaved 8-bit samples (`pixels * n` bytes) into sRGB (`pixels * 3` bytes).
    pub fn transform_u8(&self, src: &[u8], dst_rgb: &mut [u8], intent: RenderIntent) -> bool {
        let Some(xform) = self.transform_for(intent) else {
            return false;
        };
        xform.transform(src, dst_rgb, self.n)
    }
}

#[derive(Debug, Clone)]
pub enum ColorSpace {
    Gray,
    Rgb,
    Cmyk,
    Lab,
    Icc {
        icc: Arc<IccProfile>,
        fallback: Box<ColorSpace>,
    },
    Indexed {
        base: Box<ColorSpace>,
        hival: u32,
        lookup: Vec<u8>,
    },
    /// Separation / DeviceN: tintas planas convertidas con su función.
    Tint {
        n: usize,
        names: Vec<Vec<u8>>,
        alt: Box<ColorSpace>,
        func: Option<Function>,
    },
    /// Patrón; con espacio base si es un patrón sin color propio.
    Pattern(Option<Box<ColorSpace>>),
}

impl ColorSpace {
    /// DeviceCMYK resolved against the document's `/OutputIntents` CMYK ICC profile if present.
    pub fn device_cmyk(doc: &Document) -> ColorSpace {
        match doc.output_intent_cmyk() {
            Some(icc) => ColorSpace::Icc {
                icc,
                fallback: Box::new(ColorSpace::Cmyk),
            },
            None => ColorSpace::Cmyk,
        }
    }

    pub fn ncomps(&self) -> usize {
        match self {
            ColorSpace::Gray | ColorSpace::Indexed { .. } | ColorSpace::Pattern(_) => 1,
            ColorSpace::Rgb | ColorSpace::Lab => 3,
            ColorSpace::Cmyk => 4,
            ColorSpace::Icc { icc, .. } => icc.n,
            ColorSpace::Tint { n, .. } => *n,
        }
    }

    /// Color inicial al seleccionar el espacio (`cs`/`CS`).
    pub fn initial(&self) -> Vec<f32> {
        match self {
            ColorSpace::Cmyk => vec![0.0, 0.0, 0.0, 1.0],
            ColorSpace::Icc { icc, .. } if icc.n == 4 => vec![0.0, 0.0, 0.0, 1.0],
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
        self.to_rgb_intent(c, RenderIntent::RelativeColorimetric)
    }

    pub fn to_rgb_intent(&self, c: &[f32], intent: RenderIntent) -> [f32; 3] {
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
            ColorSpace::Icc { icc, fallback } => icc
                .to_rgb(c, intent)
                .unwrap_or_else(|| fallback.to_rgb_intent(c, intent)),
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
                    base.to_rgb_intent(&comps[..n], intent)
                } else {
                    let mut comps = vec![0.0f32; n];
                    fill(&mut comps);
                    base.to_rgb_intent(&comps, intent)
                }
            }
            ColorSpace::Tint { n, alt, func, .. } => match func {
                Some(f) => {
                    let out = f.eval(&c[..(*n).min(c.len())]);
                    alt.to_rgb_intent(&out, intent)
                }
                None => {
                    // Sin función usable: la tinta se muestra como gris.
                    let t = (0..*n).map(g).fold(0.0f32, f32::max);
                    [1.0 - t; 3]
                }
            },
            ColorSpace::Pattern(base) => match base {
                Some(b) => b.to_rgb_intent(c, intent),
                None => [0.5; 3],
            },
        }
    }

    pub fn to_rgb8(&self, c: &[f32]) -> [u8; 3] {
        self.to_rgb8_intent(c, RenderIntent::RelativeColorimetric)
    }

    pub fn to_rgb8_intent(&self, c: &[f32], intent: RenderIntent) -> [u8; 3] {
        let [r, g, b] = self.to_rgb_intent(c, intent);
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
                b"DeviceCMYK" | b"CMYK" => Some(ColorSpace::device_cmyk(doc)),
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
                    b"DeviceCMYK" | b"CMYK" => Some(ColorSpace::device_cmyk(doc)),
                    b"Lab" => Some(ColorSpace::Lab),
                    b"ICCBased" => {
                        let stream_obj = a.get(1)?;
                        let s = doc.resolve(stream_obj).ok()?;
                        let d = s.as_dict()?;
                        let fallback = d
                            .get(b"Alternate")
                            .and_then(|alt| Self::parse_depth(doc, alt, resources, depth + 1))
                            .unwrap_or_else(|| match d.get_int(b"N") {
                                Some(1) => ColorSpace::Gray,
                                Some(4) => ColorSpace::device_cmyk(doc),
                                _ => ColorSpace::Rgb,
                            });
                        if let Some(icc) = doc.icc_profile(stream_obj) {
                            return Some(ColorSpace::Icc {
                                icc,
                                fallback: Box::new(fallback),
                            });
                        }
                        Some(fallback)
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
                        let names: Vec<Vec<u8>> = if kind == b"Separation" {
                            vec![a
                                .get(1)
                                .and_then(|o| o.as_name())
                                .unwrap_or(b"")
                                .to_vec()]
                        } else {
                            doc.resolve(a.get(1)?)
                                .ok()?
                                .as_array()?
                                .iter()
                                .map(|o| o.as_name().unwrap_or(b"").to_vec())
                                .collect()
                        };
                        let n = names.len().max(1);
                        if kind == b"Separation"
                            && names.first().map(|v| v.as_slice()) == Some(b"None")
                        {
                            return Some(ColorSpace::Tint {
                                n,
                                names,
                                alt: Box::new(ColorSpace::Gray),
                                func: None,
                            });
                        }
                        let alt = Self::parse_depth(doc, a.get(2)?, resources, depth + 1)
                            .unwrap_or(ColorSpace::Gray);
                        let func = a.get(3).and_then(|f| Function::parse(doc, f));
                        Some(ColorSpace::Tint {
                            n,
                            names,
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

/// Realistic SWOP/FOGRA-like CMYK to sRGB conversion used when no ICC profile
/// or `/OutputIntents` profile is embedded (same polynomial approximation used by Poppler).
pub fn cmyk_to_rgb(c: f32, m: f32, y: f32, k: f32) -> [f32; 3] {
    let c1 = 1.0 - c;
    let m1 = 1.0 - m;
    let y1 = 1.0 - y;
    let k1 = 1.0 - k;

    let mut r = 0.0f32;
    let mut g = 0.0f32;
    let mut b = 0.0f32;

    // 16-corner trilinear interpolation in CMYK -> sRGB (Poppler GfxDeviceCMYKColorSpace).
    let x = c1 * m1 * y1 * k1; // 0 0 0 0 (white)
    r += x;
    g += x;
    b += x;
    let x = c1 * m1 * y1 * k; // 0 0 0 1 (black)
    r += 0.1373 * x;
    g += 0.1216 * x;
    b += 0.1255 * x;
    let x = c1 * m1 * y * k1; // 0 0 1 0 (yellow)
    r += x;
    g += 0.9490 * x;
    let x = c1 * m1 * y * k; // 0 0 1 1
    r += 0.1098 * x;
    g += 0.1020 * x;
    let x = c1 * m * y1 * k1; // 0 1 0 0 (magenta)
    r += 0.9255 * x;
    b += 0.5490 * x;
    let x = c1 * m * y1 * k; // 0 1 0 1
    r += 0.1412 * x;
    let x = c1 * m * y * k1; // 0 1 1 0 (red)
    r += 0.9294 * x;
    g += 0.1098 * x;
    b += 0.1412 * x;
    let x = c1 * m * y * k; // 0 1 1 1
    r += 0.1333 * x;
    let x = c * m1 * y1 * k1; // 1 0 0 0 (cyan)
    g += 0.6784 * x;
    b += 0.9373 * x;
    let x = c * m1 * y1 * k; // 1 0 0 1
    g += 0.0588 * x;
    b += 0.1412 * x;
    let x = c * m1 * y * k1; // 1 0 1 0 (green)
    g += 0.6510 * x;
    b += 0.3137 * x;
    let x = c * m1 * y * k; // 1 0 1 1
    g += 0.0745 * x;
    let x = c * m * y1 * k1; // 1 1 0 0 (blue)
    r += 0.1804 * x;
    g += 0.1922 * x;
    b += 0.5725 * x;
    let x = c * m * y1 * k; // 1 1 0 1
    b += 0.0078 * x;
    let x = c * m * y * k1; // 1 1 1 0 (CMY dark)
    r += 0.2118 * x;
    g += 0.2119 * x;
    b += 0.2235 * x;

    [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]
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
        prog: Vec<super::ps4::PsOp>,
        compiled: Option<Arc<super::ps4::CompiledPs4>>,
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
                let domain = pairs(get(b"Domain").as_ref())?;
                let range = pairs(get(b"Range").as_ref())?;
                let prog = super::ps4::parse(&code)?;
                let compiled = super::ps4::compile(&prog, &domain, &range);
                Some(Function::PostScript {
                    domain,
                    range,
                    prog,
                    compiled,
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
                compiled,
            } => {
                if let Some(c) = compiled {
                    return c.eval_scalar(input);
                }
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

    pub fn out_count(&self) -> usize {
        match self {
            Function::Exponential { c0, .. } => c0.len(),
            Function::Stitching { funcs, .. } => funcs.first().map_or(1, Function::out_count),
            Function::Sampled { decode, .. } => decode.len(),
            Function::PostScript { range, .. } => range.len(),
        }
    }

    /// Evaluates up to `ps4::LANES` (64) inputs in parallel, writing outputs for lanes
    /// whose bit is set in `active`.
    pub fn eval_batch64(
        &self,
        inputs: &[[f64; super::ps4::LANES]],
        outputs: &mut [[f32; super::ps4::LANES]],
        active: u64,
        scratch: &mut super::ps4::VmScratch,
    ) {
        if active == 0 {
            return;
        }
        if let Function::PostScript {
            compiled: Some(c), ..
        } = self
        {
            c.eval_batch(inputs, outputs, active, scratch);
            return;
        }
        let mut in_buf = [0.0f32; 8];
        let nin = inputs.len().min(in_buf.len());
        let mut m = active;
        while m != 0 {
            let k = m.trailing_zeros() as usize;
            m &= m - 1;
            for j in 0..nin {
                in_buf[j] = inputs[j][k] as f32;
            }
            let r = self.eval(&in_buf[..nin]);
            for (o, &v) in r.iter().enumerate() {
                if o < outputs.len() {
                    outputs[o][k] = v;
                }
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
// Calculadora PostScript (respaldo escalar para programas no compilables)
// ----------------------------------------------------------------------

use super::ps4::{OpCode, PsOp};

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
            PsOp::Op(code) => ps_op(*code, st),
        }
    }
}

fn pop(st: &mut Vec<Val>) -> Val {
    st.pop().unwrap_or(Val::N(0.0))
}

fn popn(st: &mut Vec<Val>) -> f64 {
    pop(st).num()
}

fn ps_op(code: OpCode, st: &mut Vec<Val>) {
    match code {
        OpCode::Dup => {
            let v = *st.last().unwrap_or(&Val::N(0.0));
            st.push(v);
        }
        OpCode::Pop => {
            st.pop();
        }
        OpCode::Exch => {
            let b = pop(st);
            let a = pop(st);
            st.push(b);
            st.push(a);
        }
        OpCode::Copy => {
            let n = popn(st).max(0.0) as usize;
            let l = st.len();
            if n <= l {
                for i in l - n..l {
                    st.push(st[i]);
                }
            }
        }
        OpCode::Index => {
            let n = popn(st).max(0.0) as usize;
            let v = st
                .len()
                .checked_sub(n + 1)
                .map(|i| st[i])
                .unwrap_or(Val::N(0.0));
            st.push(v);
        }
        OpCode::Roll => {
            let j = popn(st) as i64;
            let n = popn(st).max(0.0) as usize;
            let l = st.len();
            if n > 0 && n <= l {
                let k = j.rem_euclid(n as i64) as usize;
                st[l - n..].rotate_right(k);
            }
        }
        OpCode::Not => {
            let v = pop(st);
            st.push(match v {
                Val::B(b) => Val::B(!b),
                Val::N(n) => Val::N(!(n as i64) as f64),
            });
        }
        OpCode::And | OpCode::Or | OpCode::Xor => {
            let b = pop(st);
            let a = pop(st);
            st.push(match (a, b) {
                (Val::B(x), Val::B(y)) => Val::B(match code {
                    OpCode::And => x && y,
                    OpCode::Or => x || y,
                    _ => x ^ y,
                }),
                (x, y) => {
                    let (x, y) = (x.num() as i64, y.num() as i64);
                    Val::N(match code {
                        OpCode::And => x & y,
                        OpCode::Or => x | y,
                        _ => x ^ y,
                    } as f64)
                }
            });
        }
        OpCode::Eq | OpCode::Ne | OpCode::Gt | OpCode::Ge | OpCode::Lt | OpCode::Le => {
            let b = popn(st);
            let a = popn(st);
            st.push(Val::B(match code {
                OpCode::Eq => a == b,
                OpCode::Ne => a != b,
                OpCode::Gt => a > b,
                OpCode::Ge => a >= b,
                OpCode::Lt => a < b,
                _ => a <= b,
            }));
        }
        OpCode::Abs
        | OpCode::Neg
        | OpCode::Ceiling
        | OpCode::Floor
        | OpCode::Round
        | OpCode::Truncate
        | OpCode::Cvi
        | OpCode::Cvr
        | OpCode::Sqrt
        | OpCode::Sin
        | OpCode::Cos
        | OpCode::Ln
        | OpCode::Log => {
            let a = popn(st);
            let r = match code {
                OpCode::Abs => a.abs(),
                OpCode::Neg => -a,
                OpCode::Ceiling => a.ceil(),
                OpCode::Floor => a.floor(),
                OpCode::Round => (a + 0.5).floor(),
                OpCode::Truncate | OpCode::Cvi => a.trunc(),
                OpCode::Sqrt => a.max(0.0).sqrt(),
                OpCode::Sin => a.to_radians().sin(),
                OpCode::Cos => a.to_radians().cos(),
                OpCode::Ln => a.ln(),
                OpCode::Log => a.log10(),
                _ => a,
            };
            st.push(Val::N(r));
        }
        _ => {
            let b = popn(st);
            let a = popn(st);
            let (ia, ib) = (a as i64, b as i64);
            let r = match code {
                OpCode::Add => a + b,
                OpCode::Sub => a - b,
                OpCode::Mul => a * b,
                OpCode::Div if b != 0.0 => a / b,
                OpCode::Idiv if ib != 0 => (ia / ib) as f64,
                OpCode::Mod if ib != 0 => (ia % ib) as f64,
                OpCode::Exp => a.powf(b),
                OpCode::Atan => {
                    let d = a.atan2(b).to_degrees();
                    if d < 0.0 {
                        d + 360.0
                    } else {
                        d
                    }
                }
                OpCode::Bitshift => (if ib >= 0 {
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
    use crate::render::ps4;

    #[test]
    fn calculadora_postscript() {
        let domain = vec![(0.0, 1.0)];
        let range = vec![(0.0, 1.0), (0.0, 1.0)];
        let prog = ps4::parse(b"{ dup 0.5 gt { 1 exch sub } { 2 mul } ifelse dup mul 0.25 }")
            .unwrap();
        let compiled = ps4::compile(&prog, &domain, &range);
        assert!(compiled.is_some());
        let f = Function::PostScript {
            domain,
            range,
            prog,
            compiled,
        };
        let v = f.eval(&[0.25]);
        assert!((v[0] - 0.25).abs() < 1e-6 && (v[1] - 0.25).abs() < 1e-6);
        let v = f.eval(&[0.75]);
        assert!((v[0] - 0.0625).abs() < 1e-6);
        let rdom = vec![(0.0, 1.0); 3];
        let rrng = vec![(0.0, 10.0); 3];
        let rprog = ps4::parse(b"{ 3 1 roll }").unwrap();
        let rcomp = ps4::compile(&rprog, &rdom, &rrng);
        let r = Function::PostScript {
            domain: rdom,
            range: rrng,
            prog: rprog,
            compiled: rcomp,
        };
        assert_eq!(r.eval(&[0.1, 0.2, 0.3]), vec![0.3, 0.1, 0.2]);
    }

    #[test]
    fn ps4_compiled_matches_interpreter_on_mandelbrot_step() {
        let code = b"{ 0 0 0 2 copy dup mul exch dup mul add 4 lt { 2 copy mul 2 mul 3 1 roll dup mul exch dup mul exch sub 4 index add exch 3 index add 3 -1 roll 1 exch add 3 -2 roll } if 2 copy dup mul exch dup mul add 4 lt { 2 copy mul 2 mul 3 1 roll dup mul exch dup mul exch sub 4 index add exch 3 index add 3 -1 roll 1 add 3 -2 roll } if }";
        let domain = vec![(-2.0, 1.0), (-1.5, 1.5)];
        let range = vec![(-100.0, 100.0); 5];
        let prog = ps4::parse(code).unwrap();
        let compiled = ps4::compile(&prog, &domain, &range).unwrap();
        let f_interp = Function::PostScript {
            domain: domain.clone(),
            range: range.clone(),
            prog: prog.clone(),
            compiled: None,
        };
        let f_comp = Function::PostScript {
            domain,
            range,
            prog,
            compiled: Some(compiled),
        };
        for &(x, y) in &[(-0.5f32, 0.5), (0.3, -0.4), (-1.2, 0.2)] {
            let a = f_interp.eval(&[x, y]);
            let b = f_comp.eval(&[x, y]);
            for i in 0..5 {
                assert!(
                    (a[i] - b[i]).abs() < 1e-5,
                    "mismatch at ({x},{y}) slot {i}: interp={a:?} compiled={b:?}"
                );
            }
        }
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
