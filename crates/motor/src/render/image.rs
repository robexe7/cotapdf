//! Decodificación de imágenes PDF (XObject /Image e imágenes en línea) a RGBA.

use std::sync::Arc;

use super::color::{ColorSpace, RenderIntent};
use crate::codec::{ccitt, jbig2};
use crate::document::Document;
use crate::error::{Error, Result};
use crate::filter;
use crate::object::{Dict, Object, Stream};

/// Límite de píxeles por imagen en memoria; por encima se submuestrea.
/// (Las imágenes gigantes de planos escaneados se tratarán por mosaicos.)
const MAX_PIXELS: usize = 40_000_000;

pub struct Image {
    pub width: u32,
    pub height: u32,
    /// RGBA sin premultiplicar.
    pub rgba: Vec<u8>,
    /// True si todos los píxeles tienen alfa 255 (permite rutas rápidas en
    /// mipmaps y muestreo sin divisiones por alfa).
    pub opaque: bool,
    /// Versiones reducidas a la mitad, a la cuarta parte... (mipmaps), para
    /// pintar suave una imagen que se ve más pequeña que su resolución (un
    /// escaneo a página completa). Se calculan la primera vez que hacen falta.
    mips: std::sync::OnceLock<Vec<Level>>,
}

/// Un nivel reducido de una imagen.
pub struct Level {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Image {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Image {
        let opaque = rgba.chunks_exact(4).all(|p| p[3] == 255);
        Image {
            width,
            height,
            rgba,
            opaque,
            mips: std::sync::OnceLock::new(),
        }
    }

    /// Nivel `n` (1 = mitad, 2 = cuarta parte...). El 0 es la propia imagen.
    pub fn level(&self, n: usize) -> Option<&Level> {
        if n == 0 {
            return None;
        }
        let mips = self.mips.get_or_init(|| self.build_mips());
        mips.get(n - 1).or(mips.last())
    }

    fn build_mips(&self) -> Vec<Level> {
        let mut out: Vec<Level> = Vec::new();
        let (mut w, mut h) = (self.width, self.height);
        let opaque = self.opaque;
        while w > 1 || h > 1 {
            let (src, sw, sh) = match out.last() {
                Some(l) => (&l.rgba[..], l.width, l.height),
                None => (&self.rgba[..], self.width, self.height),
            };
            w = sw.div_ceil(2);
            h = sh.div_ceil(2);
            let mut rgba = vec![0u8; (w * h * 4) as usize];
            if opaque {
                // Ruta rápida para escaneos y fotos opacas: media 2×2 sin divisiones.
                let swu = sw as usize;
                let wu = w as usize;
                let even_w = (sw / 2) as usize;
                let even_h = (sh / 2) as usize;
                for y in 0..even_h {
                    let r0 = (2 * y) * swu * 4;
                    let r1 = (2 * y + 1) * swu * 4;
                    let dst_row = y * wu * 4;
                    for x in 0..even_w {
                        let i00 = r0 + x * 8;
                        let i01 = i00 + 4;
                        let i10 = r1 + x * 8;
                        let i11 = i10 + 4;
                        let o = dst_row + x * 4;
                        rgba[o] = ((src[i00] as u32 + src[i01] as u32 + src[i10] as u32 + src[i11] as u32 + 2) >> 2) as u8;
                        rgba[o + 1] = ((src[i00 + 1] as u32 + src[i01 + 1] as u32 + src[i10 + 1] as u32 + src[i11 + 1] as u32 + 2) >> 2) as u8;
                        rgba[o + 2] = ((src[i00 + 2] as u32 + src[i01 + 2] as u32 + src[i10 + 2] as u32 + src[i11 + 2] as u32 + 2) >> 2) as u8;
                        rgba[o + 3] = 255;
                    }
                    if wu > even_w {
                        let x = even_w;
                        let i0 = r0 + (swu - 1) * 4;
                        let i1 = r1 + (swu - 1) * 4;
                        let o = dst_row + x * 4;
                        for k in 0..3 {
                            rgba[o + k] = ((src[i0 + k] as u32 + src[i1 + k] as u32 + 1) >> 1) as u8;
                        }
                        rgba[o + 3] = 255;
                    }
                }
                if (h as usize) > even_h {
                    let y = even_h;
                    let r0 = (sh as usize - 1) * swu * 4;
                    let dst_row = y * wu * 4;
                    for x in 0..wu {
                        let sx0 = (2 * x).min(swu - 1);
                        let sx1 = (2 * x + 1).min(swu - 1);
                        let i0 = r0 + sx0 * 4;
                        let i1 = r0 + sx1 * 4;
                        let o = dst_row + x * 4;
                        for k in 0..3 {
                            rgba[o + k] = ((src[i0 + k] as u32 + src[i1 + k] as u32 + 1) >> 1) as u8;
                        }
                        rgba[o + 3] = 255;
                    }
                }
            } else {
                for y in 0..h {
                    for x in 0..w {
                        // Media 2x2 ponderada por la opacidad (sin halos en bordes transparentes).
                        let (mut c, mut a, mut n) = ([0u32; 3], 0u32, 0u32);
                        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                            let (sx, sy) = ((2 * x + dx).min(sw - 1), (2 * y + dy).min(sh - 1));
                            let i = ((sy * sw + sx) * 4) as usize;
                            let pa = src[i + 3] as u32;
                            for k in 0..3 {
                                c[k] += src[i + k] as u32 * pa;
                            }
                            a += pa;
                            n += 1;
                        }
                        let o = ((y * w + x) * 4) as usize;
                        if a > 0 {
                            for k in 0..3 {
                                rgba[o + k] = ((c[k] + a / 2) / a) as u8;
                            }
                        }
                        rgba[o + 3] = ((a + n / 2) / n) as u8;
                    }
                }
            }
            out.push(Level {
                width: w,
                height: h,
                rgba,
            });
        }
        out
    }
}

fn last_filter(doc: &Document, d: &Dict) -> Option<Vec<u8>> {
    let f = doc.resolve(d.get(b"Filter")?).ok()?;
    match &*f {
        Object::Name(n) => Some(n.clone()),
        Object::Array(a) => a
            .last()
            .and_then(|o| doc.resolve(o).ok())
            .and_then(|o| o.as_name().map(|n| n.to_vec())),
        _ => None,
    }
}

/// Extra metadata returned by codec decoders that override dictionary dimensions/channels.
struct DecodedMeta {
    w: usize,
    h: usize,
    n: usize,
    /// Optional embedded alpha channel (e.g. JPXDecode with /SMaskInData).
    embedded_alpha: Option<Vec<u8>>,
}

/// Decoded image samples plus optional codec-derived dimensions/channels.
fn samples(doc: &Document, s: &Stream) -> Result<(Vec<u8>, Option<DecodedMeta>)> {
    match last_filter(doc, &s.dict) {
        Some(f) if f == b"DCTDecode" || f == b"DCT" => {
            let raw = doc.decode_stream(s)?;
            let (data, meta) = decode_jpeg(&raw)?;
            Ok((data, Some(meta)))
        }
        Some(f) if f == b"JPXDecode" => {
            let raw = doc.decode_stream(s)?;
            let (data, meta) = decode_jpx(&raw)?;
            Ok((data, Some(meta)))
        }
        Some(f) if f == b"CCITTFaxDecode" || f == b"CCF" => {
            let raw = doc.decode_stream(s)?;
            let p = last_parms(doc, &s.dict);
            let int = |k: &[u8]| p.as_ref().and_then(|d| d.get_int(k));
            let flag = |k: &[u8], def: bool| {
                p.as_ref()
                    .and_then(|d| d.get(k))
                    .and_then(|o| o.as_bool())
                    .unwrap_or(def)
            };
            let height = s.dict.get_int(b"Height").unwrap_or(0).max(0) as usize;
            let params = ccitt::Params {
                k: int(b"K").unwrap_or(0),
                columns: int(b"Columns").unwrap_or(1728).clamp(1, 1 << 16) as usize,
                rows: match int(b"Rows") {
                    Some(r) if r > 0 => r as usize,
                    _ => height,
                },
                end_of_block: flag(b"EndOfBlock", true),
                byte_align: flag(b"EncodedByteAlign", false),
                black_is_1: flag(b"BlackIs1", false),
            };
            let data = ccitt::decode(&raw, &params);
            let w = s.dict.get_int(b"Width").unwrap_or(0).max(0) as usize;
            Ok((repack(data, params.columns, w), None))
        }
        Some(f) if f == b"JBIG2Decode" => {
            let raw = doc.decode_stream(s)?;
            let globals = last_parms(doc, &s.dict)
                .and_then(|p| p.get(b"JBIG2Globals").cloned())
                .and_then(|g| doc.resolve(&g).ok().map(|o| (*o).clone()))
                .and_then(|g| g.as_stream().and_then(|gs| doc.decode_stream(gs).ok()));
            let (jw, _, data) =
                jbig2::decode(&raw, globals.as_deref()).map_err(Error::invalid)?;
            let w = s.dict.get_int(b"Width").unwrap_or(0).max(0) as usize;
            Ok((repack(data, jw, w), None))
        }
        Some(f) if filter::is_image_filter(&f) => Err(Error::Unsupported(format!(
            "imagen {}",
            String::from_utf8_lossy(&f)
        ))),
        _ => Ok((doc.decode_stream(s)?, None)),
    }
}

/// `/DecodeParms` del último filtro (el de imagen), ya resuelto.
fn last_parms(doc: &Document, d: &Dict) -> Option<Dict> {
    let p = doc.resolve(d.get(b"DecodeParms").or_else(|| d.get(b"DP"))?).ok()?;
    let last = match &*p {
        Object::Array(a) => a.last()?.clone(),
        o => o.clone(),
    };
    doc.resolve(&last).ok()?.as_dict().cloned()
}

/// Reempaqueta filas de 1 bit de `from` columnas a `to` columnas (si el
/// diccionario y los datos no coinciden).
fn repack(data: Vec<u8>, from: usize, to: usize) -> Vec<u8> {
    if from == to || to == 0 || from == 0 {
        return data;
    }
    let (fs, ts) = (from.div_ceil(8), to.div_ceil(8));
    let rows = data.len() / fs;
    // El ancho del diccionario puede ser absurdo (fichero dañado): entonces
    // se deja la imagen como venía.
    if rows.saturating_mul(ts) > MAX_PIXELS {
        return data;
    }
    let mut out = vec![0xFFu8; rows * ts];
    for r in 0..rows {
        let src = &data[r * fs..(r + 1) * fs];
        let dst = &mut out[r * ts..(r + 1) * ts];
        let n = fs.min(ts);
        dst[..n].copy_from_slice(&src[..n]);
    }
    out
}

fn bit_sample(row: &[u8], idx: usize, bpc: u32) -> u32 {
    match bpc {
        8 => row.get(idx).copied().unwrap_or(0) as u32,
        16 => row.get(idx * 2).copied().unwrap_or(0) as u32,
        1 | 2 | 4 => {
            let bit = idx * bpc as usize;
            let byte = row.get(bit / 8).copied().unwrap_or(0);
            let shift = 8 - bpc as usize - (bit % 8);
            ((byte >> shift) & ((1 << bpc) - 1)) as u32
        }
        _ => 0,
    }
}

/// Decodes a JPEG stream into interleaved 8-bit samples plus color-space metadata.
fn decode_jpeg(raw: &[u8]) -> Result<(Vec<u8>, DecodedMeta)> {
    use zune_jpeg::zune_core::colorspace::ColorSpace as ZCs;
    use zune_jpeg::zune_core::options::DecoderOptions;
    use zune_jpeg::JpegDecoder;

    let err = |e: zune_jpeg::errors::DecodeErrors| Error::invalid(format!("JPEG: {e:?}"));
    let mut probe = JpegDecoder::new(raw);
    probe.decode_headers().map_err(err)?;
    let input = probe.get_input_colorspace().unwrap_or(ZCs::YCbCr);
    let is_ycck = matches!(input, ZCs::YCCK);
    let (out, n) = match input {
        ZCs::Luma => (ZCs::Luma, 1),
        ZCs::CMYK => (ZCs::CMYK, 4),
        ZCs::YCCK => (ZCs::YCCK, 4),
        _ => (ZCs::RGB, 3),
    };
    let opts = DecoderOptions::default()
        .jpeg_set_out_colorspace(out)
        .set_max_width(1 << 16)
        .set_max_height(1 << 16)
        .set_strict_mode(false);
    let mut dec = JpegDecoder::new_with_options(raw, opts);
    let mut data = dec.decode().map_err(err)?;
    let info = dec
        .info()
        .ok_or_else(|| Error::invalid("JPEG sin cabecera"))?;
    if is_ycck {
        // ISO 32000-1 §7.4.8 (DCTDecode): YCCK encodes (255 - C, 255 - M, 255 - Y) in YCbCr
        // and passes K through directly. Any Adobe/Photoshop inversion is expressed by the
        // PDF /Decode array [1 0 1 0 1 0 1 0].
        for px in data.chunks_exact_mut(4) {
            let y = px[0] as f32;
            let cb = px[1] as f32 - 128.0;
            let cr = px[2] as f32 - 128.0;
            px[0] = 255 - (y + 1.402 * cr).round().clamp(0.0, 255.0) as u8;
            px[1] = 255
                - (y - 0.344136 * cb - 0.714136 * cr)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            px[2] = 255 - (y + 1.772 * cb).round().clamp(0.0, 255.0) as u8;
        }
    }
    Ok((
        data,
        DecodedMeta {
            w: info.width as usize,
            h: info.height as usize,
            n,
            embedded_alpha: None,
        },
    ))
}

/// JPEG 2000 (JPXDecode): interleaved 8-bit color samples plus optional embedded alpha channel.
fn decode_jpx(raw: &[u8]) -> Result<(Vec<u8>, DecodedMeta)> {
    use hayro_jpeg2000::{DecodeSettings, DecoderContext, Image as Jpx};
    let img = Jpx::new(raw, &DecodeSettings::default())
        .map_err(|e| Error::invalid(format!("JPEG 2000: {e:?}")))?;
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w == 0 || h == 0 || w > 1 << 16 || h > 1 << 16 || w * h > MAX_PIXELS * 4 {
        return Err(Error::invalid("JPEG 2000 con tamaño inválido"));
    }
    let has_alpha = img.has_alpha();
    let mut ctx = DecoderContext::default();
    let decoded = img.decode(&mut ctx).map_err(|e| Error::invalid(format!("JPEG 2000: {e:?}")))?;
    let data = decoded.data_u8();
    let total = (data.len() / (w * h)).max(1);
    let n = if has_alpha && total > 1 { total - 1 } else { total };
    let (color_data, embedded_alpha) = if n == total {
        (data, None)
    } else {
        let mut color = Vec::with_capacity(w * h * n);
        let mut alpha = Vec::with_capacity(w * h);
        for px in data.chunks_exact(total) {
            color.extend_from_slice(&px[..n]);
            alpha.push(px[n]);
        }
        (color, Some(alpha))
    };
    Ok((
        color_data,
        DecodedMeta {
            w,
            h,
            n,
            embedded_alpha,
        },
    ))
}

/// Decodifica una imagen. `fill` es el color actual (para máscaras /ImageMask).
pub fn decode(
    doc: &Document,
    s: &Stream,
    resources: Option<&Dict>,
    fill: [u8; 3],
) -> Result<Arc<Image>> {
    decode_with_intent(doc, s, resources, fill, RenderIntent::RelativeColorimetric)
}

/// Decodes an image with an explicit graphics-state rendering intent (overridden by `/Intent` if set).
pub fn decode_with_intent(
    doc: &Document,
    s: &Stream,
    resources: Option<&Dict>,
    fill: [u8; 3],
    intent: RenderIntent,
) -> Result<Arc<Image>> {
    let d = &s.dict;
    let intent = d
        .get_name(b"Intent")
        .and_then(RenderIntent::from_name)
        .unwrap_or(intent);
    let int = |k: &[u8]| {
        d.get(k)
            .and_then(|o| doc.resolve(o).ok())
            .and_then(|o| o.as_int())
    };
    let mut w = int(b"Width").unwrap_or(0).max(0) as usize;
    let mut h = int(b"Height").unwrap_or(0).max(0) as usize;
    let is_mask = d
        .get(b"ImageMask")
        .and_then(|o| o.as_bool())
        .unwrap_or(false);
    let mut bpc = if is_mask {
        1
    } else {
        int(b"BitsPerComponent").unwrap_or(8).clamp(1, 16) as u32
    };
    let (data, meta) = samples(doc, s)?;
    if let Some(m) = &meta {
        w = m.w;
        h = m.h;
        bpc = 8;
    }
    if w == 0 || h == 0 || w > 1 << 16 || h > 1 << 16 {
        return Err(Error::invalid("imagen con tamaño inválido"));
    }

    // Submuestreo si es enorme.
    let step = {
        let mut st = 1usize;
        while (w / st) * (h / st) > MAX_PIXELS {
            st += 1;
        }
        st
    };
    let (ow, oh) = (w.div_ceil(step), h.div_ceil(step));
    let mut rgba = vec![0u8; ow * oh * 4];

    let decode_arr: Option<Vec<f32>> = d.get(b"Decode").and_then(|o| {
        doc.resolve(o).ok()?.as_array().map(|a| {
            a.iter()
                .filter_map(|v| v.as_f64().map(|f| f as f32))
                .collect()
        })
    });

    if is_mask {
        // Bit 0 pinta (salvo /Decode [1 0]).
        let invert = decode_arr.as_ref().is_some_and(|v| v.first() == Some(&1.0));
        let stride = w.div_ceil(8);
        for oy in 0..oh {
            let row = data.get(oy * step * stride..).unwrap_or(&[]);
            for ox in 0..ow {
                let v = bit_sample(row, ox * step, 1);
                let paint = (v == 0) != invert;
                let o = (oy * ow + ox) * 4;
                rgba[o..o + 3].copy_from_slice(&fill);
                rgba[o + 3] = if paint { 255 } else { 0 };
            }
        }
        return Ok(Arc::new(Image::new(ow as u32, oh as u32, rgba)));
    }

    let mut cs = match d.get(b"ColorSpace").or_else(|| d.get(b"CS")) {
        Some(o) => ColorSpace::parse(doc, o, resources).unwrap_or(ColorSpace::Gray),
        None => ColorSpace::Gray,
    };
    // Codec channel count wins if it differs (e.g. JPXDecode omitting /ColorSpace).
    if let Some(m) = &meta {
        if cs.ncomps() != m.n {
            cs = match m.n {
                1 => ColorSpace::Gray,
                4 => ColorSpace::device_cmyk(doc),
                _ => ColorSpace::Rgb,
            };
        }
    }
    let n = cs.ncomps();
    let ranges: Vec<(f32, f32)> = match &decode_arr {
        Some(v) if v.len() >= 2 * n => v.chunks(2).take(n).map(|c| (c[0], c[1])).collect(),
        _ => cs.default_decode(bpc),
    };
    let max = ((1u32 << bpc) - 1) as f32;
    let stride = (w * n * bpc as usize).div_ceil(8);
    let mut comps = vec![0.0f32; n];

    // Fast SIMD batch path for 8-bit ICC images (including PDF/X-4 CMYK OutputIntent images).
    let default_01 = ranges.iter().all(|&(a, b)| a == 0.0 && b == 1.0);
    let mut done_batch = false;
    if bpc == 8 && step == 1 && default_01 && data.len() >= ow * oh * n {
        if let ColorSpace::Icc { icc, .. } = &cs {
            let mut rgb_buf = vec![0u8; ow * oh * 3];
            if icc.transform_u8(&data[..ow * oh * n], &mut rgb_buf, intent) {
                for (px, dst) in rgb_buf.chunks_exact(3).zip(rgba.chunks_exact_mut(4)) {
                    dst[0] = px[0];
                    dst[1] = px[1];
                    dst[2] = px[2];
                    dst[3] = 255;
                }
                done_batch = true;
            }
        }
    }

    // Caché para 8 bits en un solo canal (lo más común en planos escaneados).
    let lut: Option<Vec<[u8; 3]>> = (!done_batch && n == 1 && bpc <= 8).then(|| {
        (0..=max as u32)
            .map(|v| {
                let (a, b) = ranges[0];
                cs.to_rgb8_intent(&[a + v as f32 / max * (b - a)], intent)
            })
            .collect()
    });
    let indexed = matches!(cs, ColorSpace::Indexed { .. });

    if !done_batch {
        for oy in 0..oh {
            let row = data.get(oy * step * stride..).unwrap_or(&[]);
            for ox in 0..ow {
                let x = ox * step;
                let o = (oy * ow + ox) * 4;
                let rgb = if let Some(lut) = &lut {
                    lut[bit_sample(row, x, bpc).min(max as u32) as usize]
                } else {
                    for (i, c) in comps.iter_mut().enumerate() {
                        let v = bit_sample(row, x * n + i, bpc) as f32;
                        let (a, b) = ranges.get(i).copied().unwrap_or((0.0, 1.0));
                        *c = a + v / max * (b - a);
                    }
                    cs.to_rgb8_intent(&comps, intent)
                };
                rgba[o..o + 3].copy_from_slice(&rgb);
                rgba[o + 3] = 255;
            }
        }
    }

    // Transparencia: /SMask (máscara suave) o /Mask (máscara de bits o rango de colores).
    // Si la máscara tiene más resolución que la imagen (escaneos por capas:
    // color a baja resolución + máscara nítida de las letras), la imagen se
    // amplía a la resolución de la máscara para no perder nitidez.
    let (mut ow, mut oh) = (ow, oh);
    if let Some(sm) = d.get(b"SMask").and_then(|o| doc.resolve(o).ok()) {
        if let Some(ss) = sm.as_stream() {
            if let Ok(alpha) = decode_gray(doc, ss) {
                // ISO 32000-1 §11.6.5.3: un-premultiply /Matte color if specified on the /SMask stream.
                let matte_rgb: Option<[u8; 3]> = ss
                    .dict
                    .get(b"Matte")
                    .and_then(|o| doc.resolve(o).ok())
                    .and_then(|o| {
                        let a = o.as_array()?;
                        let vals: Vec<f32> = a
                            .iter()
                            .filter_map(|v| doc.resolve(v).ok().and_then(|x| x.as_f64()))
                            .map(|f| f as f32)
                            .collect();
                        if vals.is_empty() {
                            None
                        } else {
                            let m_cs = if vals.len() == cs.ncomps() {
                                &cs
                            } else {
                                match vals.len() {
                                    1 => &ColorSpace::Gray,
                                    4 => &ColorSpace::Cmyk,
                                    _ => &ColorSpace::Rgb,
                                }
                            };
                            Some(m_cs.to_rgb8_intent(&vals, intent))
                        }
                    });
                (rgba, ow, oh) = match_mask(rgba, ow, oh, &alpha);
                if let Some(mrgb) = matte_rgb {
                    unmatte_with_alpha(&mut rgba, ow, oh, &alpha, mrgb);
                }
                apply_alpha(&mut rgba, ow, oh, &alpha);
            }
        }
    } else if int(b"SMaskInData").unwrap_or(0) > 0 {
        if let Some(m) = meta {
            if let Some(ea) = m.embedded_alpha {
                let alpha = (m.w, m.h, ea);
                apply_alpha(&mut rgba, ow, oh, &alpha);
            }
        }
    } else if let Some(m) = d.get(b"Mask").and_then(|o| doc.resolve(o).ok()) {
        match &*m {
            Object::Stream(ms) => {
                if let Ok(mut alpha) = decode_gray(doc, ms) {
                    // En /Mask el bit 1 significa "no pintar": invertimos.
                    for v in alpha.2.iter_mut() {
                        *v = 255 - *v;
                    }
                    (rgba, ow, oh) = match_mask(rgba, ow, oh, &alpha);
                    apply_alpha(&mut rgba, ow, oh, &alpha);
                }
            }
            Object::Array(ranges) if !indexed || n == 1 => {
                let r: Vec<i64> = ranges.iter().filter_map(|v| v.as_int()).collect();
                if r.len() >= 2 * n {
                    for oy in 0..oh {
                        let row = data.get(oy * step * stride..).unwrap_or(&[]);
                        for ox in 0..ow {
                            let x = ox * step;
                            let hit = (0..n).all(|i| {
                                let v = bit_sample(row, x * n + i, bpc) as i64;
                                v >= r[2 * i] && v <= r[2 * i + 1]
                            });
                            if hit {
                                rgba[(oy * ow + ox) * 4 + 3] = 0;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    Ok(Arc::new(Image::new(ow as u32, oh as u32, rgba)))
}

/// Decodifica una imagen de un canal (máscaras) como (ancho, alto, valores 0..255).
fn decode_gray(doc: &Document, s: &Stream) -> Result<(usize, usize, Vec<u8>)> {
    let d = &s.dict;
    let int = |k: &[u8]| {
        d.get(k)
            .and_then(|o| doc.resolve(o).ok())
            .and_then(|o| o.as_int())
    };
    let mut w = int(b"Width").unwrap_or(0).max(0) as usize;
    let mut h = int(b"Height").unwrap_or(0).max(0) as usize;
    let is_mask = d
        .get(b"ImageMask")
        .and_then(|o| doc.resolve(o).ok())
        .and_then(|o| o.as_bool())
        .unwrap_or(false);
    let mut bpc = if is_mask {
        1
    } else {
        int(b"BitsPerComponent").unwrap_or(8).clamp(1, 16) as u32
    };
    let (mut data, meta) = samples(doc, s)?;
    if let Some(m) = meta {
        (w, h, bpc) = (m.w, m.h, 8);
        if m.n > 1 {
            // Máscara JPEG en color (raro): nos quedamos con el primer canal.
            data = data.chunks(m.n).map(|c| c[0]).collect();
        }
    }
    if w == 0 || h == 0 || w * h > MAX_PIXELS * 4 {
        return Err(Error::invalid("máscara con tamaño inválido"));
    }
    let invert = d
        .get(b"Decode")
        .and_then(|o| doc.resolve(o).ok())
        .and_then(|o| o.as_array().and_then(|a| a.first()).and_then(|v| v.as_f64()))
        == Some(1.0);
    let max = (1u32 << bpc) - 1;
    let stride = (w * bpc as usize).div_ceil(8);
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        let row = data.get(y * stride..).unwrap_or(&[]);
        for x in 0..w {
            let v = bit_sample(row, x, bpc) * 255 / max.max(1);
            out[y * w + x] = if invert { 255 - v as u8 } else { v as u8 };
        }
    }
    Ok((w, h, out))
}

/// Amplía (bilineal) la imagen al tamaño de su máscara si la máscara es
/// más grande, dentro del límite de píxeles.
fn match_mask(rgba: Vec<u8>, w: usize, h: usize, alpha: &(usize, usize, Vec<u8>)) -> (Vec<u8>, usize, usize) {
    let (aw, ah) = (alpha.0, alpha.1);
    if aw <= w && ah <= h || aw * ah > MAX_PIXELS || w == 0 || h == 0 {
        return (rgba, w, h);
    }
    let (nw, nh) = (aw.max(w), ah.max(h));
    let mut out = vec![0u8; nw * nh * 4];
    let sx = w as f32 / nw as f32;
    let sy = h as f32 / nh as f32;
    for y in 0..nh {
        let fy = ((y as f32 + 0.5) * sy - 0.5).clamp(0.0, (h - 1) as f32);
        let (y0, ty) = (fy as usize, fy.fract());
        let y1 = (y0 + 1).min(h - 1);
        for x in 0..nw {
            let fx = ((x as f32 + 0.5) * sx - 0.5).clamp(0.0, (w - 1) as f32);
            let (x0, tx) = (fx as usize, fx.fract());
            let x1 = (x0 + 1).min(w - 1);
            let o = (y * nw + x) * 4;
            for c in 0..4 {
                let p = |xx: usize, yy: usize| rgba[(yy * w + xx) * 4 + c] as f32;
                let top = p(x0, y0) * (1.0 - tx) + p(x1, y0) * tx;
                let bot = p(x0, y1) * (1.0 - tx) + p(x1, y1) * tx;
                out[o + c] = (top * (1.0 - ty) + bot * ty + 0.5) as u8;
            }
        }
    }
    (out, nw, nh)
}

fn unmatte_with_alpha(
    rgba: &mut [u8],
    w: usize,
    h: usize,
    alpha: &(usize, usize, Vec<u8>),
    matte: [u8; 3],
) {
    let (aw, ah, a) = alpha;
    for y in 0..h {
        let sy = y * ah / h;
        for x in 0..w {
            let sx = x * aw / w;
            let av = a[sy * aw + sx];
            if av == 0 || av == 255 {
                continue;
            }
            let af = av as f32 / 255.0;
            let o = (y * w + x) * 4;
            for c in 0..3 {
                let m = matte[c] as f32;
                let cp = rgba[o + c] as f32;
                let orig = (m + (cp - m) / af).clamp(0.0, 255.0);
                rgba[o + c] = (orig + 0.5) as u8;
            }
        }
    }
}

fn apply_alpha(rgba: &mut [u8], w: usize, h: usize, alpha: &(usize, usize, Vec<u8>)) {
    let (aw, ah, a) = alpha;
    for y in 0..h {
        let sy = y * ah / h;
        for x in 0..w {
            let sx = x * aw / w;
            rgba[(y * w + x) * 4 + 3] = a[sy * aw + sx];
        }
    }
}

/// Expande las abreviaturas de una imagen en línea (BI ... ID) a nombres completos.
pub fn expand_inline_dict(d: &Dict) -> Dict {
    let mut out = Dict::new();
    for (k, v) in d.iter() {
        let key: &[u8] = match k {
            b"W" => b"Width",
            b"H" => b"Height",
            b"BPC" => b"BitsPerComponent",
            b"CS" => b"ColorSpace",
            b"F" => b"Filter",
            b"DP" => b"DecodeParms",
            b"IM" => b"ImageMask",
            b"D" => b"Decode",
            b"I" => b"Interpolate",
            other => other,
        };
        let val = match (key, v) {
            (b"Filter", Object::Name(n)) => Object::Name(expand_filter(n)),
            (b"Filter", Object::Array(a)) => Object::Array(
                a.iter()
                    .map(|f| match f {
                        Object::Name(n) => Object::Name(expand_filter(n)),
                        o => o.clone(),
                    })
                    .collect(),
            ),
            (b"ColorSpace", Object::Name(n)) => Object::Name(match n.as_slice() {
                b"G" => b"DeviceGray".to_vec(),
                b"RGB" => b"DeviceRGB".to_vec(),
                b"CMYK" => b"DeviceCMYK".to_vec(),
                b"I" => b"Indexed".to_vec(),
                other => other.to_vec(),
            }),
            _ => v.clone(),
        };
        out.insert(key.to_vec(), val);
    }
    out
}

fn expand_filter(n: &[u8]) -> Vec<u8> {
    match n {
        b"AHx" => b"ASCIIHexDecode".to_vec(),
        b"A85" => b"ASCII85Decode".to_vec(),
        b"LZW" => b"LZWDecode".to_vec(),
        b"Fl" => b"FlateDecode".to_vec(),
        b"RL" => b"RunLengthDecode".to_vec(),
        b"CCF" => b"CCITTFaxDecode".to_vec(),
        b"DCT" => b"DCTDecode".to_vec(),
        other => other.to_vec(),
    }
}
