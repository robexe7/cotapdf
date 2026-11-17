//! Decodificación de imágenes PDF (XObject /Image e imágenes en línea) a RGBA.

use std::sync::Arc;

use super::color::ColorSpace;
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
}

fn last_filter(d: &Dict) -> Option<Vec<u8>> {
    match d.get(b"Filter") {
        Some(Object::Name(n)) => Some(n.clone()),
        Some(Object::Array(a)) => a.last().and_then(|o| o.as_name()).map(|n| n.to_vec()),
        _ => None,
    }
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

/// Muestras decodificadas. Si venían de un JPEG, también (ancho, alto, componentes)
/// reales del JPEG, que mandan sobre lo que diga el diccionario.
fn samples(doc: &Document, s: &Stream) -> Result<(Vec<u8>, Option<(usize, usize, usize)>)> {
    match last_filter(&s.dict) {
        Some(f) if f == b"DCTDecode" || f == b"DCT" => {
            let raw = doc.decode_stream(s)?;
            let (data, w, h, n) = decode_jpeg(&raw)?;
            Ok((data, Some((w, h, n))))
        }
        Some(f) if filter::is_image_filter(&f) => Err(Error::Unsupported(format!(
            "imagen {}",
            String::from_utf8_lossy(&f)
        ))),
        _ => Ok((doc.decode_stream(s)?, None)),
    }
}

/// ¿Lleva el JPEG la marca APP14 de Adobe? (sus CMYK van invertidos)
fn has_adobe_marker(raw: &[u8]) -> bool {
    raw.windows(9)
        .take(64 * 1024)
        .any(|w| w[0] == 0xFF && w[1] == 0xEE && &w[4..9] == b"Adobe")
}

/// Decodifica un JPEG a muestras de 8 bits: (datos, ancho, alto, componentes).
fn decode_jpeg(raw: &[u8]) -> Result<(Vec<u8>, usize, usize, usize)> {
    use zune_jpeg::zune_core::colorspace::ColorSpace as ZCs;
    use zune_jpeg::zune_core::options::DecoderOptions;
    use zune_jpeg::JpegDecoder;

    let err = |e: zune_jpeg::errors::DecodeErrors| Error::invalid(format!("JPEG: {e:?}"));
    let mut probe = JpegDecoder::new(raw);
    probe.decode_headers().map_err(err)?;
    let input = probe.get_input_colorspace().unwrap_or(ZCs::YCbCr);
    let (out, n) = match input {
        ZCs::Luma => (ZCs::Luma, 1),
        ZCs::CMYK => (ZCs::CMYK, 4),
        // YCCK (CMYK de Adobe con transformada): zune lo convierte bien a RGB.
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
    if n == 4 && has_adobe_marker(raw) {
        for v in data.iter_mut() {
            *v = 255 - *v;
        }
    }
    Ok((data, info.width as usize, info.height as usize, n))
}

/// Decodifica una imagen. `fill` es el color actual (para máscaras /ImageMask).
pub fn decode(
    doc: &Document,
    s: &Stream,
    resources: Option<&Dict>,
    fill: [u8; 3],
) -> Result<Arc<Image>> {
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
        .and_then(|o| o.as_bool())
        .unwrap_or(false);
    let mut bpc = if is_mask {
        1
    } else {
        int(b"BitsPerComponent").unwrap_or(8).clamp(1, 16) as u32
    };
    let (data, jpeg) = samples(doc, s)?;
    if let Some((jw, jh, _)) = jpeg {
        w = jw;
        h = jh;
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
        return Ok(Arc::new(Image {
            width: ow as u32,
            height: oh as u32,
            rgba,
        }));
    }

    let mut cs = match d.get(b"ColorSpace").or_else(|| d.get(b"CS")) {
        Some(o) => ColorSpace::parse(doc, o, resources).unwrap_or(ColorSpace::Gray),
        None => ColorSpace::Gray,
    };
    // Un JPEG manda sobre el espacio de color declarado si no coinciden
    // (p. ej. YCCK ya convertido a RGB).
    if let Some((_, _, jn)) = jpeg {
        if cs.ncomps() != jn {
            cs = match jn {
                1 => ColorSpace::Gray,
                4 => ColorSpace::Cmyk,
                _ => ColorSpace::Rgb,
            };
        }
    }
    let n = cs.ncomps();
    let ranges: Vec<(f32, f32)> = match &decode_arr {
        Some(v) if v.len() >= 2 * n => v.chunks(2).map(|c| (c[0], c[1])).collect(),
        _ => cs.default_decode(bpc),
    };
    let max = ((1u32 << bpc) - 1) as f32;
    let stride = (w * n * bpc as usize).div_ceil(8);
    let mut comps = vec![0.0f32; n];

    // Caché para 8 bits en un solo canal (lo más común en planos escaneados).
    let lut: Option<Vec<[u8; 3]>> = (n == 1 && bpc <= 8).then(|| {
        (0..=max as u32)
            .map(|v| {
                let (a, b) = ranges[0];
                cs.to_rgb8(&[a + v as f32 / max * (b - a)])
            })
            .collect()
    });
    let indexed = matches!(cs, ColorSpace::Indexed { .. });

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
                cs.to_rgb8(&comps)
            };
            rgba[o..o + 3].copy_from_slice(&rgb);
            rgba[o + 3] = 255;
        }
    }

    // Transparencia: /SMask (máscara suave) o /Mask (máscara de bits o rango de colores).
    if let Some(sm) = d.get(b"SMask").and_then(|o| doc.resolve(o).ok()) {
        if let Some(ss) = sm.as_stream() {
            if let Ok(alpha) = decode_gray(doc, ss) {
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

    Ok(Arc::new(Image {
        width: ow as u32,
        height: oh as u32,
        rgba,
    }))
}

/// Decodifica una imagen de un canal (máscaras) como (ancho, alto, valores 0..255).
fn decode_gray(doc: &Document, s: &Stream) -> Result<(usize, usize, Vec<u8>)> {
    let d = &s.dict;
    let mut w = d.get_int(b"Width").unwrap_or(0).max(0) as usize;
    let mut h = d.get_int(b"Height").unwrap_or(0).max(0) as usize;
    let is_mask = d
        .get(b"ImageMask")
        .and_then(|o| o.as_bool())
        .unwrap_or(false);
    let mut bpc = if is_mask {
        1
    } else {
        d.get_int(b"BitsPerComponent").unwrap_or(1).clamp(1, 16) as u32
    };
    let (mut data, jpeg) = samples(doc, s)?;
    if let Some((jw, jh, n)) = jpeg {
        (w, h, bpc) = (jw, jh, 8);
        if n > 1 {
            // Máscara JPEG en color (raro): nos quedamos con el primer canal.
            data = data.chunks(n).map(|c| c[0]).collect();
        }
    }
    if w == 0 || h == 0 || w * h > MAX_PIXELS * 4 {
        return Err(Error::invalid("máscara con tamaño inválido"));
    }
    let invert = d
        .get(b"Decode")
        .and_then(|o| o.as_array())
        .and_then(|a| a.first())
        .and_then(|v| v.as_f64())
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
