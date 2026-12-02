//! Lienzo de píxeles, máscaras de recorte y salida PNG / e-ink.

use std::io::Write;

use flate2::write::ZlibEncoder;
use flate2::Compression;

/// Imagen RGBA de 8 bits con alfa premultiplicado. La página es opaca (fondo
/// blanco); las capas de los grupos de transparencia empiezan transparentes.
#[derive(Clone)]
pub struct Pixmap {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// División exacta `((t + 127) / 255)` para todo `t` en `0..=65025` sin
/// instrucción de división (idéntica bit a bit).
#[inline(always)]
fn div255(t: u32) -> u8 {
    (((t + 128) * 257) >> 16) as u8
}

impl Pixmap {
    /// Lienzo blanco.
    pub fn new(width: u32, height: u32) -> Pixmap {
        Pixmap {
            width,
            height,
            data: vec![255u8; width as usize * height as usize * 4],
        }
    }

    /// Lienzo totalmente transparente (capas de grupos de transparencia).
    pub fn transparent(width: u32, height: u32) -> Pixmap {
        Pixmap {
            width,
            height,
            data: vec![0u8; width as usize * height as usize * 4],
        }
    }

    /// Mezcla un tramo de coberturas con un color sólido.
    /// `alpha` 0..=255; `mask` es la máscara de recorte activa (si hay).
    #[inline]
    pub fn blend_span(
        &mut self,
        y: u32,
        x: u32,
        cov: &[u8],
        color: [u8; 3],
        alpha: u32,
        mask: Option<&Mask>,
    ) {
        let w = self.width as usize;
        let row = y as usize * w;
        let x = x as usize;
        let len = cov.len().min(w.saturating_sub(x));
        if len == 0 || alpha == 0 {
            return;
        }
        let px = &mut self.data[(row + x) * 4..(row + x + len) * 4];
        let cov = &cov[..len];
        let solid = [color[0], color[1], color[2], 255];
        let (sr, sg, sb) = (color[0] as u32, color[1] as u32, color[2] as u32);

        if mask.is_none() {
            if alpha >= 255 {
                // Caso más frecuente (trazos y rellenos opacos sin máscara):
                // sin división entera ni rama de máscara en el bucle interno.
                for (p, &c) in px.chunks_exact_mut(4).zip(cov) {
                    if c == 0 {
                        continue;
                    }
                    if c == 255 {
                        p.copy_from_slice(&solid);
                    } else {
                        let a = c as u32;
                        let ia = 255 - a;
                        p[0] = div255(sr * a + p[0] as u32 * ia);
                        p[1] = div255(sg * a + p[1] as u32 * ia);
                        p[2] = div255(sb * a + p[2] as u32 * ia);
                        if p[3] != 255 {
                            p[3] = div255(255 * a + p[3] as u32 * ia);
                        }
                    }
                }
                return;
            }
            for (p, &c) in px.chunks_exact_mut(4).zip(cov) {
                if c == 0 {
                    continue;
                }
                let k = c as u32 * alpha;
                let ik = 65025 - k;
                p[0] = ((sr * k + p[0] as u32 * ik + 32512) / 65025) as u8;
                p[1] = ((sg * k + p[1] as u32 * ik + 32512) / 65025) as u8;
                p[2] = ((sb * k + p[2] as u32 * ik + 32512) / 65025) as u8;
                if p[3] != 255 {
                    p[3] = ((255 * k + p[3] as u32 * ik + 32512) / 65025) as u8;
                }
            }
            return;
        }

        let m = &mask.unwrap().data[row + x..row + x + len];
        for ((p, &c), &mv) in px.chunks_exact_mut(4).zip(cov).zip(m) {
            if c == 0 || mv == 0 {
                continue;
            }
            let k = c as u32 * alpha * mv as u32 / 255;
            if k == 0 {
                continue;
            }
            if k >= 65025 {
                p.copy_from_slice(&solid);
            } else {
                let ik = 65025 - k;
                p[0] = ((sr * k + p[0] as u32 * ik + 32512) / 65025) as u8;
                p[1] = ((sg * k + p[1] as u32 * ik + 32512) / 65025) as u8;
                p[2] = ((sb * k + p[2] as u32 * ik + 32512) / 65025) as u8;
                if p[3] != 255 {
                    p[3] = ((255 * k + p[3] as u32 * ik + 32512) / 65025) as u8;
                }
            }
        }
    }

    /// Mezcla un píxel con alpha 0..=65025 (cobertura × opacidad).
    #[inline]
    pub fn blend_pixel(&mut self, x: u32, y: u32, color: [u8; 3], k: u32) {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        let p = &mut self.data[i..i + 4];
        if k >= 65025 {
            p[0] = color[0];
            p[1] = color[1];
            p[2] = color[2];
            p[3] = 255;
            return;
        }
        let ik = 65025 - k;
        p[0] = ((color[0] as u32 * k + p[0] as u32 * ik + 32512) / 65025) as u8;
        p[1] = ((color[1] as u32 * k + p[1] as u32 * ik + 32512) / 65025) as u8;
        p[2] = ((color[2] as u32 * k + p[2] as u32 * ik + 32512) / 65025) as u8;
        if p[3] != 255 {
            p[3] = ((255 * k + p[3] as u32 * ik + 32512) / 65025) as u8;
        }
    }

    /// Copia `src` en la posición (x, y) de este lienzo.
    pub fn blit(&mut self, src: &Pixmap, x: u32, y: u32) {
        let w = src.width.min(self.width.saturating_sub(x)) as usize;
        for row in 0..src.height.min(self.height.saturating_sub(y)) {
            let s = row as usize * src.width as usize * 4;
            let d = ((y + row) as usize * self.width as usize + x as usize) * 4;
            self.data[d..d + w * 4].copy_from_slice(&src.data[s..s + w * 4]);
        }
    }

    /// Luminancia 0..255 de cada píxel (Rec. 709).
    pub fn to_gray(&self) -> Vec<u8> {
        self.data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| ((p[0] as u32 * 54 + p[1] as u32 * 183 + p[2] as u32 * 19) >> 8) as u8)
            .collect()
    }

    /// Escala de grises reducida a `levels` niveles con difusión de error
    /// Floyd–Steinberg: lo que necesitan las pantallas de tinta electrónica
    /// (normalmente 16 niveles; 2 para el modo rápido en blanco y negro).
    pub fn to_eink(&self, levels: u32) -> Vec<u8> {
        let levels = levels.clamp(2, 256) as f32;
        let (w, h) = (self.width as usize, self.height as usize);
        let mut g: Vec<f32> = self.to_gray().into_iter().map(|v| v as f32).collect();
        let step = 255.0 / (levels - 1.0);
        let mut out = vec![0u8; w * h];
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let old = g[i].clamp(0.0, 255.0);
                let new = (old / step).round() * step;
                out[i] = new as u8;
                let err = old - new;
                if x + 1 < w {
                    g[i + 1] += err * 7.0 / 16.0;
                }
                if y + 1 < h {
                    if x > 0 {
                        g[i + w - 1] += err * 3.0 / 16.0;
                    }
                    g[i + w] += err * 5.0 / 16.0;
                    if x + 1 < w {
                        g[i + w + 1] += err / 16.0;
                    }
                }
            }
        }
        out
    }

    pub fn encode_png(&self) -> Vec<u8> {
        encode_png(self.width, self.height, 6, &self.data)
    }
}

/// Máscara de recorte: 0 = invisible, 255 = visible.
#[derive(Clone)]
pub struct Mask {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Mask {
    pub fn new(width: u32, height: u32, value: u8) -> Mask {
        Mask {
            width,
            height,
            data: vec![value; width as usize * height as usize],
        }
    }
}

fn crc32_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    for (i, v) in t.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *v = c;
    }
    t
}

fn crc32(table: &[u32; 256], parts: &[&[u8]]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for p in parts {
        for &b in *p {
            c = table[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
        }
    }
    c ^ 0xFFFF_FFFF
}

/// Codifica un PNG. `color_type`: 0 = gris (1 byte/píxel), 6 = RGBA.
pub fn encode_png(width: u32, height: u32, color_type: u8, pixels: &[u8]) -> Vec<u8> {
    let bpp = if color_type == 6 { 4 } else { 1 };
    let table = crc32_table();
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let chunk = |out: &mut Vec<u8>, kind: &[u8], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&crc32(&table, &[kind, data]).to_be_bytes());
    };
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, color_type, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);

    let stride = width as usize * bpp;
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    let mut prev = vec![0u8; stride];
    let mut line = vec![0u8; stride + 1];
    for row in pixels.chunks_exact(stride) {
        // Filtro "Up": comprime mucho mejor las páginas con zonas uniformes.
        line[0] = 2;
        for i in 0..stride {
            line[i + 1] = row[i].wrapping_sub(prev[i]);
        }
        let _ = enc.write_all(&line);
        prev.copy_from_slice(row);
    }
    let idat = enc.finish().unwrap_or_default();
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_de_iend() {
        // CRC conocido del chunk IEND vacío.
        assert_eq!(crc32(&crc32_table(), &[b"IEND"]), 0xAE42_6082);
    }

    #[test]
    fn div255_es_exacta_en_todo_el_rango() {
        for t in 0..=65025u32 {
            assert_eq!(div255(t), ((t + 127) / 255) as u8, "t={t}");
        }
    }

    #[test]
    fn eink_solo_usa_los_niveles_pedidos() {
        let mut p = Pixmap::new(16, 16);
        for (i, v) in p.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let g = (i * 255 / 256) as u8;
            v[0] = g;
            v[1] = g;
            v[2] = g;
        }
        let out = p.to_eink(16);
        assert!(out.iter().all(|&v| v % 17 == 0));
    }
}
