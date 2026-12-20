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
    // Stream-decode and box-downsample very large 8-bit Flate/raw images directly
    // from the compressed stream so gigapixel images use ~16 MB RAM instead of gigabytes.
    const STREAM_THRESHOLD: usize = 16_000_000;
    const STREAM_MAX_SIDE: usize = 2048;
    if !is_mask
        && bpc == 8
        && w > 0
        && h > 0
        && w <= 1 << 16
        && h <= 1 << 16
        && w.saturating_mul(h) > STREAM_THRESHOLD
        && d.get(b"SMask").is_none()
        && d.get(b"Mask").is_none()
    {
        if let Some(img) =
            try_decode_streaming(doc, s, resources, intent, w, h, STREAM_MAX_SIDE)?
        {
            return Ok(img);
        }
    }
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

#[derive(Clone, Copy)]
enum StreamPredictor {
    None,
    Tiff,
    Png,
}

enum RowReader<'a> {
    Raw(&'a [u8]),
    Zlib(std::io::BufReader<flate2::read::ZlibDecoder<&'a [u8]>>),
    Deflate(std::io::BufReader<flate2::read::DeflateDecoder<&'a [u8]>>),
}

impl<'a> RowReader<'a> {
    fn read_bytes(&mut self, mut buf: &mut [u8]) -> std::io::Result<usize> {
        use std::io::Read;
        let mut total = 0usize;
        while !buf.is_empty() {
            let n = match self {
                RowReader::Raw(s) => s.read(buf)?,
                RowReader::Zlib(r) => r.read(buf)?,
                RowReader::Deflate(r) => r.read(buf)?,
            };
            if n == 0 {
                break;
            }
            total += n;
            buf = &mut buf[n..];
        }
        Ok(total)
    }
}

fn unfilter_png_row(filter_byte: u8, row: &mut [u8], prev: &[u8], bpp: usize) {
    let len = row.len();
    match filter_byte {
        1 => {
            for i in bpp..len {
                row[i] = row[i].wrapping_add(row[i - bpp]);
            }
        }
        2 => {
            for i in 0..len {
                row[i] = row[i].wrapping_add(prev[i]);
            }
        }
        3 => {
            for i in 0..len {
                let left = if i >= bpp { row[i - bpp] as u16 } else { 0 };
                let up = prev[i] as u16;
                row[i] = row[i].wrapping_add(((left + up) >> 1) as u8);
            }
        }
        4 => {
            for i in 0..len {
                let a = if i >= bpp { row[i - bpp] as i32 } else { 0 };
                let b = prev[i] as i32;
                let c = if i >= bpp { prev[i - bpp] as i32 } else { 0 };
                let p = a + b - c;
                let pa = (p - a).abs();
                let pb = (p - b).abs();
                let pc = (p - c).abs();
                let pr = if pa <= pb && pa <= pc {
                    a
                } else if pb <= pc {
                    b
                } else {
                    c
                };
                row[i] = row[i].wrapping_add(pr as u8);
            }
        }
        _ => {}
    }
}

fn try_decode_streaming(
    doc: &Document,
    s: &Stream,
    resources: Option<&Dict>,
    intent: RenderIntent,
    w: usize,
    h: usize,
    max_side: usize,
) -> Result<Option<Arc<Image>>> {
    let d = &s.dict;
    let cs = match d.get(b"ColorSpace").or_else(|| d.get(b"CS")) {
        Some(o) => ColorSpace::parse(doc, o, resources).unwrap_or(ColorSpace::Gray),
        None => ColorSpace::Gray,
    };
    if matches!(cs, ColorSpace::Indexed { .. }) {
        return Ok(None);
    }
    let n = cs.ncomps();
    if n == 0 || n > 4 {
        return Ok(None);
    }
    let (raw_cow, params) = doc.stream_raw(s)?;
    let filters: Vec<&[u8]> = match params.get(b"Filter").or_else(|| params.get(b"F")) {
        Some(Object::Name(name)) => vec![name.as_slice()],
        Some(Object::Array(a)) => a.iter().filter_map(|o| o.as_name()).collect(),
        _ => Vec::new(),
    };
    let (is_flate, pred) = match filters.as_slice() {
        [] => (false, StreamPredictor::None),
        [f] if *f == b"FlateDecode" || *f == b"Fl" => {
            let dp = match params.get(b"DecodeParms").or_else(|| params.get(b"DP")) {
                Some(Object::Dict(dp)) => Some(dp),
                Some(Object::Array(a)) => a.first().and_then(|o| o.as_dict()),
                _ => None,
            };
            let pval = dp.and_then(|dp| dp.get_int(b"Predictor")).unwrap_or(1);
            let pred = if pval <= 1 {
                StreamPredictor::None
            } else if pval == 2 {
                StreamPredictor::Tiff
            } else if pval >= 10 {
                StreamPredictor::Png
            } else {
                return Ok(None);
            };
            (true, pred)
        }
        _ => return Ok(None),
    };

    let decode_arr: Option<Vec<f32>> = d.get(b"Decode").and_then(|o| {
        doc.resolve(o).ok()?.as_array().map(|a| {
            a.iter()
                .filter_map(|v| v.as_f64().map(|f| f as f32))
                .collect()
        })
    });
    let ranges: Vec<(f32, f32)> = match &decode_arr {
        Some(v) if v.len() >= 2 * n => v.chunks(2).take(n).map(|c| (c[0], c[1])).collect(),
        _ => cs.default_decode(8),
    };
    let default_01 = ranges.iter().all(|&(a, b)| a == 0.0 && b == 1.0);

    let scale = (max_side as f64 / w.max(h) as f64).min(1.0);
    let ow = ((w as f64 * scale).round() as usize).clamp(1, w);
    let oh = ((h as f64 * scale).round() as usize).clamp(1, h);

    let mut bin_end = Vec::with_capacity(ow);
    let mut bin_w = Vec::with_capacity(ow);
    let mut prev_x = 0usize;
    for ox in 0..ow {
        let xe = ((ox + 1) * w) / ow;
        bin_end.push(xe);
        bin_w.push((xe - prev_x).max(1) as u32);
        prev_x = xe;
    }

    let raw: &[u8] = &raw_cow;
    let stride = w * n;

    // Fast parallel speculative DEFLATE + parallel marker-resolve & box-averaging
    // for very large unpredicted 8-bit Flate RGB/Gray images (e.g. gigapixel scans):
    // bounded RAM and scales across all CPU cores with exact sequential fallback.
    if is_flate
        && matches!(pred, StreamPredictor::None)
        && default_01
        && (matches!(cs, ColorSpace::Rgb) || matches!(cs, ColorSpace::Gray))
        && raw.len() >= (16 << 20)
    {
        use crate::pdeflate::StreamSlab;
        enum AvgJob {
            SingleRow(usize, Vec<u8>),
            SlabRows(usize, usize, usize, StreamSlab),
        }

        let is_rgb = matches!(cs, ColorSpace::Rgb);
        let row_accums: Vec<std::sync::Mutex<(u32, Vec<[u32; 3]>)>> = (0..oh)
            .map(|_| std::sync::Mutex::new((0u32, Vec::new())))
            .collect();
        let row_accums_ref = &row_accums;
        let bin_end_ref = &bin_end;
        let (tx_rows, rx_rows) = std::sync::mpsc::sync_channel::<AvgJob>(12);
        let rx_rows = std::sync::Mutex::new(rx_rows);
        let rx_rows_ref = &rx_rows;
        let avg_workers = std::thread::available_parallelism()
            .map(|p| (p.get() / 2).clamp(2, 6))
            .unwrap_or(2);

        let parallel_ok = std::thread::scope(|sc| {
            for _ in 0..avg_workers {
                sc.spawn(move || {
                    let mut local = vec![[0u32; 3]; ow];
                    let mut row_tmp = vec![0u8; stride];
                    let flush = |oy: usize, cnt: u32, local: &mut [[u32; 3]]| {
                        if cnt == 0 || oy >= oh {
                            return;
                        }
                        if let Ok(mut g) = row_accums_ref[oy].lock() {
                            if g.1.is_empty() {
                                g.1 = vec![[0u32; 3]; ow];
                            }
                            g.0 += cnt;
                            for (dst, src) in g.1.iter_mut().zip(local.iter()) {
                                dst[0] += src[0];
                                dst[1] += src[1];
                                dst[2] += src[2];
                            }
                        }
                        local.fill([0; 3]);
                    };
                    let accum_row = |row: &[u8], local: &mut [[u32; 3]]| {
                        if is_rgb {
                            let mut x = 0usize;
                            for (acc, &xe) in local.iter_mut().zip(bin_end_ref) {
                                let (mut cr, mut cg, mut cb) = (0u32, 0u32, 0u32);
                                let sl = &row[x * 3..xe * 3];
                                let mut chunks = sl.chunks_exact(12);
                                for ch in &mut chunks {
                                    cr += ch[0] as u32 + ch[3] as u32 + ch[6] as u32 + ch[9] as u32;
                                    cg += ch[1] as u32 + ch[4] as u32 + ch[7] as u32 + ch[10] as u32;
                                    cb += ch[2] as u32 + ch[5] as u32 + ch[8] as u32 + ch[11] as u32;
                                }
                                for px in chunks.remainder().chunks_exact(3) {
                                    cr += px[0] as u32;
                                    cg += px[1] as u32;
                                    cb += px[2] as u32;
                                }
                                acc[0] += cr;
                                acc[1] += cg;
                                acc[2] += cb;
                                x = xe;
                            }
                        } else {
                            let mut x = 0usize;
                            for (acc, &xe) in local.iter_mut().zip(bin_end_ref) {
                                let mut g = 0u32;
                                for &px in &row[x..xe] {
                                    g += px as u32;
                                }
                                acc[0] += g;
                                x = xe;
                            }
                        }
                    };
                    loop {
                        let job = {
                            let Ok(g) = rx_rows_ref.lock() else { break };
                            g.recv().ok()
                        };
                        let Some(job) = job else { break };
                        match job {
                            AvgJob::SingleRow(sy, row) => {
                                if sy < h {
                                    let mut oy = (sy * oh) / h;
                                    while oy + 1 < oh && ((oy + 1) * h) / oh <= sy {
                                        oy += 1;
                                    }
                                    accum_row(&row, &mut local);
                                    flush(oy, 1, &mut local);
                                }
                            }
                            AvgJob::SlabRows(start_sy, n_rows, byte_off, slab) => {
                                let mut cur_oy = usize::MAX;
                                let mut cur_cnt = 0u32;
                                let p_len = slab.prefix_u16.len();
                                for r in 0..n_rows {
                                    let sy = start_sy + r;
                                    if sy >= h {
                                        break;
                                    }
                                    let mut oy = (sy * oh) / h;
                                    while oy + 1 < oh && ((oy + 1) * h) / oh <= sy {
                                        oy += 1;
                                    }
                                    if oy != cur_oy {
                                        if cur_cnt > 0 {
                                            flush(cur_oy, cur_cnt, &mut local);
                                            cur_cnt = 0;
                                        }
                                        cur_oy = oy;
                                    }
                                    let off = byte_off + r * stride;
                                    let row: &[u8] = if off >= p_len {
                                        let t0 = off - p_len;
                                        &slab.tail_u8[t0..t0 + stride]
                                    } else {
                                        slab.resolve_range(off, &mut row_tmp);
                                        &row_tmp
                                    };
                                    accum_row(row, &mut local);
                                    cur_cnt += 1;
                                }
                                if cur_cnt > 0 {
                                    flush(cur_oy, cur_cnt, &mut local);
                                }
                            }
                        }
                    }
                });
            }

            let mut carry: Vec<u8> = Vec::with_capacity(stride);
            let mut cur_sy = 0usize;
            let res = crate::pdeflate::stream_parallel_zlib_raw(raw, 2 << 20, |slab| {
                if cur_sy >= h {
                    return false;
                }
                let slen = slab.len();
                let mut pos = 0usize;
                if !carry.is_empty() {
                    let need = stride - carry.len();
                    if slen < need {
                        let old = carry.len();
                        carry.resize(old + slen, 0);
                        slab.resolve_range(0, &mut carry[old..]);
                        return true;
                    }
                    let old = carry.len();
                    carry.resize(stride, 0);
                    slab.resolve_range(0, &mut carry[old..]);
                    pos = need;
                    let full_row = std::mem::replace(&mut carry, Vec::with_capacity(stride));
                    if tx_rows.send(AvgJob::SingleRow(cur_sy, full_row)).is_err() {
                        return false;
                    }
                    cur_sy += 1;
                    if cur_sy >= h {
                        return false;
                    }
                }
                let rem = slen - pos;
                let full_rows = (rem / stride).min(h - cur_sy);
                let tail_start = pos + full_rows * stride;
                if tail_start < slen && cur_sy + full_rows < h {
                    let tlen = slen - tail_start;
                    carry.resize(tlen, 0);
                    slab.resolve_range(tail_start, &mut carry);
                }
                if full_rows > 0 {
                    if tx_rows
                        .send(AvgJob::SlabRows(cur_sy, full_rows, pos, slab))
                        .is_err()
                    {
                        return false;
                    }
                    cur_sy += full_rows;
                }
                cur_sy < h
            });
            if res.is_some() && !carry.is_empty() && cur_sy < h {
                carry.resize(stride, 0);
                let _ = tx_rows.send(AvgJob::SingleRow(cur_sy, carry));
            }
            drop(tx_rows);
            res.is_some()
        });

        if parallel_ok {
            let mut rgba = vec![0u8; ow * oh * 4];
            for (oy, m) in row_accums.into_iter().enumerate() {
                let (rows_read, acc) = m.into_inner().unwrap_or((0, Vec::new()));
                let row_out = &mut rgba[oy * ow * 4..(oy + 1) * ow * 4];
                if rows_read == 0 || acc.is_empty() {
                    for px in row_out.chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                } else if is_rgb {
                    for ((dst, a), &bw) in row_out
                        .chunks_exact_mut(4)
                        .zip(&acc)
                        .zip(&bin_w)
                    {
                        let cnt = bw * rows_read;
                        let half = cnt / 2;
                        dst[0] = ((a[0] + half) / cnt) as u8;
                        dst[1] = ((a[1] + half) / cnt) as u8;
                        dst[2] = ((a[2] + half) / cnt) as u8;
                        dst[3] = 255;
                    }
                } else {
                    for ((dst, a), &bw) in row_out
                        .chunks_exact_mut(4)
                        .zip(&acc)
                        .zip(&bin_w)
                    {
                        let cnt = bw * rows_read;
                        let g = ((a[0] + cnt / 2) / cnt) as u8;
                        dst[0] = g;
                        dst[1] = g;
                        dst[2] = g;
                        dst[3] = 255;
                    }
                }
            }
            return Ok(Some(Arc::new(Image::new(ow as u32, oh as u32, rgba))));
        }
    }

    // Fast pipelined zero-copy path for unpredicted 8-bit Flate RGB/Gray images:
    // Producer decompresses full output-row bands directly via `flate2::Decompress`
    // while worker threads box-average bands in parallel using a tiny recycled pool.
    if is_flate
        && matches!(pred, StreamPredictor::None)
        && default_01
        && (matches!(cs, ColorSpace::Rgb) || matches!(cs, ColorSpace::Gray))
    {
        let is_rgb = matches!(cs, ColorSpace::Rgb);
        let max_band_rows = (h.div_ceil(oh)) + 1;
        let band_cap = max_band_rows * stride;
        if band_cap <= (16 << 20) {
            let mut rgba = vec![0u8; ow * oh * 4];
            let (tx_work, rx_work) = std::sync::mpsc::sync_channel::<(usize, u32, Vec<u8>)>(4);
            let (tx_free, rx_free) = std::sync::mpsc::sync_channel::<Vec<u8>>(4);
            for _ in 0..4 {
                let _ = tx_free.send(vec![0u8; band_cap]);
            }
            let bin_end_ref = &bin_end;
            let bin_w_ref = &bin_w;
            let rgba_mut = &mut rgba;

            std::thread::scope(|sc| {
                // Producer: uninterrupted direct zlib-rs inflate into recycled band buffers.
                let tx_free_prod = tx_free.clone();
                sc.spawn(move || {
                    use flate2::{Decompress, FlushDecompress, Status};
                    let mut dec = Decompress::new(true);
                    let mut in_pos = 0usize;
                    let mut fallback_raw = false;
                    let mut eof = false;

                    for oy in 0..oh {
                        if eof {
                            break;
                        }
                        let sy0 = (oy * h) / oh;
                        let sy1 = ((oy + 1) * h) / oh;
                        let need_rows = sy1 - sy0;
                        let need_bytes = need_rows * stride;
                        let Ok(mut buf) = rx_free.recv() else { break };
                        if buf.len() < need_bytes {
                            buf.resize(need_bytes, 0);
                        }
                        let mut out_pos = 0usize;
                        while out_pos < need_bytes {
                            let before_in = dec.total_in();
                            let before_out = dec.total_out();
                            match dec.decompress(
                                &raw[in_pos..],
                                &mut buf[out_pos..need_bytes],
                                FlushDecompress::None,
                            ) {
                                Ok(Status::Ok) => {
                                    let ci = (dec.total_in() - before_in) as usize;
                                    let co = (dec.total_out() - before_out) as usize;
                                    in_pos += ci;
                                    out_pos += co;
                                    if ci == 0 && co == 0 {
                                        eof = true;
                                        break;
                                    }
                                }
                                Ok(Status::StreamEnd) => {
                                    let ci = (dec.total_in() - before_in) as usize;
                                    let co = (dec.total_out() - before_out) as usize;
                                    in_pos += ci;
                                    out_pos += co;
                                    eof = true;
                                    break;
                                }
                                Ok(Status::BufError) => {
                                    eof = true;
                                    break;
                                }
                                Err(_) => {
                                    if oy == 0 && out_pos == 0 && !fallback_raw {
                                        fallback_raw = true;
                                        dec = Decompress::new(false);
                                        in_pos = 0;
                                        continue;
                                    }
                                    eof = true;
                                    break;
                                }
                            }
                        }
                        let rows_read = if out_pos == 0 {
                            0
                        } else {
                            if out_pos < need_bytes {
                                let full_r = out_pos.div_ceil(stride);
                                buf[out_pos..full_r * stride].fill(0);
                                full_r as u32
                            } else {
                                need_rows as u32
                            }
                        };
                        if rows_read > 0 {
                            if tx_work.send((oy, rows_read, buf)).is_err() {
                                break;
                            }
                        } else {
                            let _ = tx_free_prod.send(buf);
                        }
                    }
                    drop(tx_work);
                });

                // Consumer: box-averages bands directly into `rgba` in parallel with inflate.
                let mut accum = vec![[0u32; 3]; ow];
                let mut filled_rows = vec![false; oh];
                while let Ok((oy, rows_read, buf)) = rx_work.recv() {
                    accum.fill([0; 3]);
                    if is_rgb {
                        for ry in 0..rows_read as usize {
                            let row = &buf[ry * stride..(ry + 1) * stride];
                            let mut x = 0usize;
                            for (acc, &xe) in accum.iter_mut().zip(bin_end_ref) {
                                let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                                let sl = &row[x * 3..xe * 3];
                                let mut chunks = sl.chunks_exact(12);
                                for ch in &mut chunks {
                                    r += ch[0] as u32 + ch[3] as u32 + ch[6] as u32 + ch[9] as u32;
                                    g += ch[1] as u32 + ch[4] as u32 + ch[7] as u32 + ch[10] as u32;
                                    b += ch[2] as u32 + ch[5] as u32 + ch[8] as u32 + ch[11] as u32;
                                }
                                for px in chunks.remainder().chunks_exact(3) {
                                    r += px[0] as u32;
                                    g += px[1] as u32;
                                    b += px[2] as u32;
                                }
                                acc[0] += r;
                                acc[1] += g;
                                acc[2] += b;
                                x = xe;
                            }
                        }
                        let row_out = &mut rgba_mut[oy * ow * 4..(oy + 1) * ow * 4];
                        for ((dst, acc), &bw) in row_out
                            .chunks_exact_mut(4)
                            .zip(&accum)
                            .zip(bin_w_ref)
                        {
                            let cnt = bw * rows_read;
                            let half = cnt / 2;
                            dst[0] = ((acc[0] + half) / cnt) as u8;
                            dst[1] = ((acc[1] + half) / cnt) as u8;
                            dst[2] = ((acc[2] + half) / cnt) as u8;
                            dst[3] = 255;
                        }
                    } else {
                        for ry in 0..rows_read as usize {
                            let row = &buf[ry * stride..(ry + 1) * stride];
                            let mut x = 0usize;
                            for (acc, &xe) in accum.iter_mut().zip(bin_end_ref) {
                                let mut g = 0u32;
                                for &px in &row[x..xe] {
                                    g += px as u32;
                                }
                                acc[0] += g;
                                x = xe;
                            }
                        }
                        let row_out = &mut rgba_mut[oy * ow * 4..(oy + 1) * ow * 4];
                        for ((dst, acc), &bw) in row_out
                            .chunks_exact_mut(4)
                            .zip(&accum)
                            .zip(bin_w_ref)
                        {
                            let cnt = bw * rows_read;
                            let g = ((acc[0] + cnt / 2) / cnt) as u8;
                            dst[0] = g;
                            dst[1] = g;
                            dst[2] = g;
                            dst[3] = 255;
                        }
                    }
                    filled_rows[oy] = true;
                    let _ = tx_free.send(buf);
                }
                for (oy, &ok) in filled_rows.iter().enumerate() {
                    if !ok {
                        for px in rgba_mut[oy * ow * 4..(oy + 1) * ow * 4].chunks_exact_mut(4) {
                            px[3] = 255;
                        }
                    }
                }
            });
            return Ok(Some(Arc::new(Image::new(ow as u32, oh as u32, rgba))));
        }
    }

    let mut reader = if is_flate {
        RowReader::Zlib(std::io::BufReader::with_capacity(
            256 << 10,
            flate2::read::ZlibDecoder::new(raw),
        ))
    } else {
        RowReader::Raw(raw)
    };

    let mut row_buf = vec![0u8; stride];
    let mut prev_row = if matches!(pred, StreamPredictor::Png) {
        vec![0u8; stride]
    } else {
        Vec::new()
    };
    let mut filter_byte = [0u8; 1];
    let mut accum = vec![[0u32; 4]; ow];
    let mut rgba = vec![0u8; ow * oh * 4];
    let mut comps = [0.0f32; 4];
    let mut first_row = true;
    let mut eof = false;

    for oy in 0..oh {
        let sy0 = (oy * h) / oh;
        let sy1 = ((oy + 1) * h) / oh;
        accum.fill([0; 4]);
        let mut rows_read = 0u32;

        for _ in sy0..sy1 {
            if eof {
                break;
            }
            let got = match pred {
                StreamPredictor::Png => {
                    let fb = reader.read_bytes(&mut filter_byte);
                    match fb {
                        Ok(0) => {
                            eof = true;
                            0
                        }
                        Ok(_) => match reader.read_bytes(&mut row_buf) {
                            Ok(k) => k,
                            Err(_) => {
                                eof = true;
                                0
                            }
                        },
                        Err(_) if first_row && is_flate => {
                            reader = RowReader::Deflate(std::io::BufReader::with_capacity(
                                256 << 10,
                                flate2::read::DeflateDecoder::new(raw),
                            ));
                            match reader.read_bytes(&mut filter_byte) {
                                Ok(1) => reader.read_bytes(&mut row_buf).unwrap_or(0),
                                _ => {
                                    eof = true;
                                    0
                                }
                            }
                        }
                        Err(_) => {
                            eof = true;
                            0
                        }
                    }
                }
                _ => match reader.read_bytes(&mut row_buf) {
                    Ok(k) => k,
                    Err(_) if first_row && is_flate => {
                        reader = RowReader::Deflate(std::io::BufReader::with_capacity(
                            256 << 10,
                            flate2::read::DeflateDecoder::new(raw),
                        ));
                        reader.read_bytes(&mut row_buf).unwrap_or(0)
                    }
                    Err(_) => {
                        eof = true;
                        0
                    }
                },
            };
            first_row = false;
            if got == 0 {
                eof = true;
                break;
            }
            if got < stride {
                row_buf[got..].fill(0);
                eof = true;
            }
            match pred {
                StreamPredictor::None => {}
                StreamPredictor::Tiff => {
                    for i in n..stride {
                        row_buf[i] = row_buf[i].wrapping_add(row_buf[i - n]);
                    }
                }
                StreamPredictor::Png => {
                    unfilter_png_row(filter_byte[0], &mut row_buf, &prev_row, n);
                    prev_row.copy_from_slice(&row_buf);
                }
            }
            rows_read += 1;

            let mut x = 0usize;
            match n {
                3 => {
                    for (acc, &xe) in accum.iter_mut().zip(&bin_end) {
                        let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                        for px in row_buf[x * 3..xe * 3].chunks_exact(3) {
                            r += px[0] as u32;
                            g += px[1] as u32;
                            b += px[2] as u32;
                        }
                        acc[0] += r;
                        acc[1] += g;
                        acc[2] += b;
                        x = xe;
                    }
                }
                1 => {
                    for (acc, &xe) in accum.iter_mut().zip(&bin_end) {
                        let mut g = 0u32;
                        for &px in &row_buf[x..xe] {
                            g += px as u32;
                        }
                        acc[0] += g;
                        x = xe;
                    }
                }
                4 => {
                    for (acc, &xe) in accum.iter_mut().zip(&bin_end) {
                        let (mut c0, mut c1, mut c2, mut c3) = (0u32, 0u32, 0u32, 0u32);
                        for px in row_buf[x * 4..xe * 4].chunks_exact(4) {
                            c0 += px[0] as u32;
                            c1 += px[1] as u32;
                            c2 += px[2] as u32;
                            c3 += px[3] as u32;
                        }
                        acc[0] += c0;
                        acc[1] += c1;
                        acc[2] += c2;
                        acc[3] += c3;
                        x = xe;
                    }
                }
                _ => {
                    for (acc, &xe) in accum.iter_mut().zip(&bin_end) {
                        for px in row_buf[x * n..xe * n].chunks_exact(n) {
                            for k in 0..n {
                                acc[k] += px[k] as u32;
                            }
                        }
                        x = xe;
                    }
                }
            }
        }

        let row_out = &mut rgba[oy * ow * 4..(oy + 1) * ow * 4];
        if rows_read == 0 {
            for px in row_out.chunks_exact_mut(4) {
                px[3] = 255;
            }
            continue;
        }
        if default_01 && matches!(cs, ColorSpace::Rgb) {
            for ((dst, acc), &bw) in row_out
                .chunks_exact_mut(4)
                .zip(&accum)
                .zip(&bin_w)
            {
                let cnt = bw * rows_read;
                let half = cnt / 2;
                dst[0] = ((acc[0] + half) / cnt) as u8;
                dst[1] = ((acc[1] + half) / cnt) as u8;
                dst[2] = ((acc[2] + half) / cnt) as u8;
                dst[3] = 255;
            }
        } else if default_01 && matches!(cs, ColorSpace::Gray) {
            for ((dst, acc), &bw) in row_out
                .chunks_exact_mut(4)
                .zip(&accum)
                .zip(&bin_w)
            {
                let cnt = bw * rows_read;
                let g = ((acc[0] + cnt / 2) / cnt) as u8;
                dst[0] = g;
                dst[1] = g;
                dst[2] = g;
                dst[3] = 255;
            }
        } else {
            for ((dst, acc), &bw) in row_out
                .chunks_exact_mut(4)
                .zip(&accum)
                .zip(&bin_w)
            {
                let cnt = (bw * rows_read) as f32;
                for k in 0..n {
                    let v = acc[k] as f32 / (cnt * 255.0);
                    let (a, b) = ranges[k];
                    comps[k] = a + v * (b - a);
                }
                let rgb = cs.to_rgb8_intent(&comps[..n], intent);
                dst[0] = rgb[0];
                dst[1] = rgb[1];
                dst[2] = rgb[2];
                dst[3] = 255;
            }
        }
    }

    Ok(Some(Arc::new(Image::new(ow as u32, oh as u32, rgba))))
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
