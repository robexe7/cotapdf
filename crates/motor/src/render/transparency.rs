//! Transparencia: modos de fusión, máscaras suaves y composición de grupos.
//!
//! Un grupo de transparencia se pinta en una capa aparte (RGBA con alfa
//! premultiplicado) y al cerrarse se compone sobre lo de debajo con su
//! opacidad, su máscara suave (luminosidad o alfa de otro dibujo) y su modo
//! de fusión (multiplicar, trama, superponer...).

use std::collections::HashMap;
use std::sync::Arc;

use super::display::DisplayList;
use super::geom::Matrix;
use super::paint::paint;
use super::pixmap::Pixmap;

/// Modos de fusión de PDF (los 12 separables y los 4 no separables).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Blend {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

impl Blend {
    pub fn from_name(n: &[u8]) -> Option<Blend> {
        Some(match n {
            b"Normal" | b"Compatible" => Blend::Normal,
            b"Multiply" => Blend::Multiply,
            b"Screen" => Blend::Screen,
            b"Overlay" => Blend::Overlay,
            b"Darken" => Blend::Darken,
            b"Lighten" => Blend::Lighten,
            b"ColorDodge" => Blend::ColorDodge,
            b"ColorBurn" => Blend::ColorBurn,
            b"HardLight" => Blend::HardLight,
            b"SoftLight" => Blend::SoftLight,
            b"Difference" => Blend::Difference,
            b"Exclusion" => Blend::Exclusion,
            b"Hue" => Blend::Hue,
            b"Saturation" => Blend::Saturation,
            b"Color" => Blend::Color,
            b"Luminosity" => Blend::Luminosity,
            _ => return None,
        })
    }

    /// Mezcla de un canal (modos separables). cb = fondo, cs = fuente.
    pub(crate) fn channel(self, cb: f32, cs: f32) -> f32 {
        match self {
            Blend::Multiply => cb * cs,
            Blend::Screen => cb + cs - cb * cs,
            Blend::Overlay => Blend::HardLight.channel(cs, cb),
            Blend::Darken => cb.min(cs),
            Blend::Lighten => cb.max(cs),
            Blend::ColorDodge => {
                if cb <= 0.0 {
                    0.0
                } else if cs >= 1.0 {
                    1.0
                } else {
                    (cb / (1.0 - cs)).min(1.0)
                }
            }
            Blend::ColorBurn => {
                if cb >= 1.0 {
                    1.0
                } else if cs <= 0.0 {
                    0.0
                } else {
                    1.0 - ((1.0 - cb) / cs).min(1.0)
                }
            }
            Blend::HardLight => {
                if cs <= 0.5 {
                    cb * 2.0 * cs
                } else {
                    let s = 2.0 * cs - 1.0;
                    cb + s - cb * s
                }
            }
            Blend::SoftLight => {
                if cs <= 0.5 {
                    cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
                } else {
                    let d = if cb <= 0.25 {
                        ((16.0 * cb - 12.0) * cb + 4.0) * cb
                    } else {
                        cb.sqrt()
                    };
                    cb + (2.0 * cs - 1.0) * (d - cb)
                }
            }
            Blend::Difference => (cb - cs).abs(),
            Blend::Exclusion => cb + cs - 2.0 * cb * cs,
            _ => cs,
        }
    }

    pub(crate) fn mix(self, cb: [f32; 3], cs: [f32; 3]) -> [f32; 3] {
        match self {
            Blend::Hue => set_lum(set_sat(cs, sat(cb)), lum(cb)),
            Blend::Saturation => set_lum(set_sat(cb, sat(cs)), lum(cb)),
            Blend::Color => set_lum(cs, lum(cb)),
            Blend::Luminosity => set_lum(cb, lum(cs)),
            m => [
                m.channel(cb[0], cs[0]),
                m.channel(cb[1], cs[1]),
                m.channel(cb[2], cs[2]),
            ],
        }
    }
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn clip_color(c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    let mut c = c;
    if n < 0.0 && l - n > 1e-6 {
        c = c.map(|v| l + (v - l) * l / (l - n));
    }
    if x > 1.0 && x - l > 1e-6 {
        c = c.map(|v| l + (v - l) * (1.0 - l) / (x - l));
    }
    c
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    clip_color(c.map(|v| v + d))
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let mut idx = [0usize, 1, 2];
    idx.sort_by(|&a, &b| c[a].total_cmp(&c[b]));
    let (mn, md, mx) = (idx[0], idx[1], idx[2]);
    let mut out = [0f32; 3];
    if c[mx] > c[mn] {
        out[md] = (c[md] - c[mn]) * s / (c[mx] - c[mn]);
        out[mx] = s;
    }
    out
}

/// Máscara suave (`/SMask` de un ExtGState): un dibujo cuya luminosidad (o
/// alfa) decide la opacidad de lo que se pinta.
pub struct SoftMask {
    pub luminosity: bool,
    /// Contenido del grupo de la máscara, en coordenadas de página.
    pub list: DisplayList,
    /// Fondo sobre el que se pinta la máscara de luminosidad (/BC).
    pub backdrop: [u8; 3],
    /// Función de transferencia (/TR) como tabla de 256 valores.
    pub transfer: Option<Vec<u8>>,
}

impl SoftMask {
    /// Valores de la máscara (0..255) para un lienzo de `w`×`h` con matriz `m`.
    pub fn render(&self, m: &Matrix, w: u32, h: u32) -> Vec<u8> {
        let mut pix = if self.luminosity {
            let mut p = Pixmap::new(w, h);
            for px in p.data.chunks_exact_mut(4) {
                px[..3].copy_from_slice(&self.backdrop);
            }
            p
        } else {
            Pixmap::transparent(w, h)
        };
        paint(&self.list, m, &mut pix);
        pix.data
            .chunks_exact(4)
            .map(|p| {
                let v = if self.luminosity {
                    ((p[0] as u32 * 77 + p[1] as u32 * 151 + p[2] as u32 * 28 + 128) >> 8) as u8
                } else {
                    p[3]
                };
                match &self.transfer {
                    Some(t) => t[v as usize],
                    None => v,
                }
            })
            .collect()
    }
}

/// Máscaras ya calculadas en este mosaico (una misma máscara suele afectar a
/// muchos objetos seguidos).
#[derive(Default)]
pub struct MaskCache {
    map: HashMap<*const SoftMask, Arc<Vec<u8>>>,
}

impl MaskCache {
    pub fn get(&mut self, sm: &Arc<SoftMask>, m: &Matrix, w: u32, h: u32) -> Arc<Vec<u8>> {
        self.map
            .entry(Arc::as_ptr(sm))
            .or_insert_with(|| Arc::new(sm.render(m, w, h)))
            .clone()
    }
}

/// Deja transparente un rectángulo de una capa.
pub fn clear(pix: &mut Pixmap, r: [u32; 4]) {
    let w = pix.width as usize;
    for y in r[1]..r[3] {
        let row = y as usize * w;
        pix.data[(row + r[0] as usize) * 4..(row + r[2] as usize) * 4].fill(0);
    }
}

/// Compone la capa `src` sobre `dst` en el rectángulo `r`.
pub fn composite(
    dst: &mut Pixmap,
    src: &Pixmap,
    r: [u32; 4],
    alpha: f32,
    blend: Blend,
    mask: Option<&[u8]>,
) {
    let w = dst.width as usize;
    let galpha = alpha.clamp(0.0, 1.0);
    for y in r[1]..r[3] {
        for x in r[0]..r[2] {
            let i = y as usize * w + x as usize;
            let s = &src.data[i * 4..i * 4 + 4];
            if s[3] == 0 {
                continue;
            }
            let mut m = galpha;
            if let Some(mk) = mask {
                m *= mk[i] as f32 / 255.0;
            }
            if m <= 0.0 {
                continue;
            }
            let d = &mut dst.data[i * 4..i * 4 + 4];
            if blend == Blend::Normal {
                // Premultiplicado: d = s·m + d·(1 − αs·m)
                let k = 1.0 - s[3] as f32 / 255.0 * m;
                for c in 0..4 {
                    d[c] = (s[c] as f32 * m + d[c] as f32 * k + 0.5).min(255.0) as u8;
                }
                continue;
            }
            let sa0 = s[3] as f32 / 255.0;
            let sa = sa0 * m;
            let ba = d[3] as f32 / 255.0;
            let cs = [0, 1, 2].map(|c| (s[c] as f32 / 255.0 / sa0).min(1.0));
            let cb = if ba > 0.0 {
                [0, 1, 2].map(|c| (d[c] as f32 / 255.0 / ba).min(1.0))
            } else {
                [0.0; 3]
            };
            let b = blend.mix(cb, cs);
            for c in 0..3 {
                let co = sa * cs[c] * (1.0 - ba) + ba * cb[c] * (1.0 - sa) + sa * ba * b[c];
                d[c] = (co * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
            let ao = sa + ba - sa * ba;
            d[3] = (ao * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modos_separables() {
        assert_eq!(Blend::Multiply.channel(0.5, 0.5), 0.25);
        assert_eq!(Blend::Screen.channel(0.5, 0.5), 0.75);
        assert_eq!(Blend::Difference.channel(0.2, 0.7), 0.5);
        assert!((Blend::Overlay.channel(0.25, 1.0) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn luminosidad_conserva_el_tono() {
        let c = Blend::Luminosity.mix([1.0, 0.0, 0.0], [0.5, 0.5, 0.5]);
        assert!((lum(c) - 0.5).abs() < 1e-3);
        assert!(c[0] > c[1] && c[1] == c[2]);
    }
}
