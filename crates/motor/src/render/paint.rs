//! Pinta una display list en un lienzo. Funciona por mosaicos: el lienzo puede
//! ser un trozo cualquiera de la página a cualquier zoom, y todo lo que cae
//! fuera se descarta por su caja envolvente sin tocarlo.

use crate::sync::LockExt;
use std::sync::Arc;

use super::display::{DisplayList, Item};
use super::geom::{axis_rect, flatten, BBox, Matrix, Polylines};
use super::pixmap::{Mask, Pixmap};
use super::raster::Rasterizer;
use super::shading;
use super::transparency;
use super::stroke::{self, StrokeParams, Stroker};
use crate::document::Page;

/// Matriz página → píxeles para la página completa a `zoom` píxeles por punto,
/// con la rotación /Rotate aplicada. Devuelve también el tamaño en píxeles.
pub fn page_matrix(page: &Page, zoom: f64) -> (Matrix, u32, u32) {
    let cb = page.crop_box;
    let (w, h) = (cb.width(), cb.height());
    let rot = match page.rotate {
        90 => Matrix::new(0.0, 1.0, 1.0, 0.0, 0.0, 0.0),
        180 => Matrix::new(-1.0, 0.0, 0.0, 1.0, w, 0.0),
        270 => Matrix::new(0.0, -1.0, -1.0, 0.0, h, w),
        _ => Matrix::new(1.0, 0.0, 0.0, -1.0, 0.0, h),
    };
    let m = Matrix::translate(-cb.x0, -cb.y0)
        .then(&rot)
        .then(&Matrix::scale(zoom, zoom));
    let (pw, ph) = page.size();
    (
        m,
        (pw * zoom).ceil().max(1.0) as u32,
        (ph * zoom).ceil().max(1.0) as u32,
    )
}

/// Capa de un grupo de transparencia abierto.
struct Layer {
    pix: Pixmap,
    /// Zona del mosaico que ocupa el grupo.
    rect: [u32; 4],
    alpha: f32,
    blend: transparency::Blend,
    smask: Option<Arc<transparency::SoftMask>>,
}

/// Recorte activo: un rectángulo de píxeles (casi siempre basta: en planos CAD
/// casi todos los recortes son rectángulos) y, solo si hace falta, una máscara.
#[derive(Clone)]
struct Clip {
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    mask: Option<Arc<Mask>>,
}

impl Clip {
    fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    fn bbox(&self) -> BBox {
        BBox {
            x0: self.x0 as f32,
            y0: self.y0 as f32,
            x1: self.x1 as f32,
            y1: self.y1 as f32,
        }
    }

    /// Recorta un rectángulo (en píxeles; se redondea) con este recorte.
    fn intersect(&self, r: &BBox) -> Clip {
        let c = |v: f32, lo: u32, hi: u32| (v.round().max(0.0) as u32).clamp(lo, hi);
        Clip {
            x0: c(r.x0, self.x0, self.x1),
            y0: c(r.y0, self.y0, self.y1),
            x1: c(r.x1, self.x0, self.x1),
            y1: c(r.y1, self.y0, self.y1),
            mask: self.mask.clone(),
        }
    }
}

/// Mezcla un tramo de coberturas respetando el recorte.
#[inline]
fn blend(pix: &mut Pixmap, clip: &Clip, y: u32, x: u32, c: &[u8], color: [u8; 3], a: u32) {
    if y < clip.y0 || y >= clip.y1 {
        return;
    }
    let s = x.max(clip.x0);
    let e = (x + c.len() as u32).min(clip.x1);
    if s >= e {
        return;
    }
    pix.blend_span(
        y,
        s,
        &c[(s - x) as usize..(e - x) as usize],
        color,
        a,
        clip.mask.as_deref(),
    );
}

/// Pinta `list` en `pix`. `m` lleva de coordenadas de página a píxeles de `pix`
/// (para un mosaico basta con añadir la traslación al origen del mosaico).
pub fn paint(list: &DisplayList, m: &Matrix, base: &mut Pixmap) {
    let (w, h) = (base.width, base.height);
    let scale = m.expansion() as f32;
    let mut ras = Rasterizer::new(w, h);
    let mut lines = Polylines::default();
    let mut dashed = Polylines::default();
    let mut stroker = Stroker::new();
    let mut pattern: Vec<f32> = Vec::new();
    let full = Clip {
        x0: 0,
        y0: 0,
        x1: w,
        y1: h,
        mask: None,
    };
    let mut clips: Vec<Clip> = Vec::new();
    // >0: dentro de un recorte vacío (o de un grupo invisible) en este
    // mosaico; se salta todo hasta su cierre.
    let mut skip = 0usize;
    // Grupos de transparencia abiertos: cada uno pinta en su propia capa.
    let mut layers: Vec<Layer> = Vec::new();
    let mut pool: Vec<Pixmap> = Vec::new();
    let mut masks = transparency::MaskCache::default();

    for item in &list.items {
        if skip > 0 {
            match item {
                Item::PushClip { .. } | Item::PushGroup { .. } => skip += 1,
                Item::PopClip | Item::PopGroup => skip -= 1,
                _ => {}
            }
            continue;
        }
        let clip = clips.last().unwrap_or(&full).clone();
        let view = clip.bbox();
        match item {
            Item::PushGroup {
                bbox,
                alpha,
                blend,
                smask,
            } => {
                let r = clip.intersect(&bbox.transform(m).expand(2.0));
                if r.is_empty() || *alpha <= 0.0 {
                    skip = 1;
                    continue;
                }
                let mut layer = pool.pop().unwrap_or_else(|| Pixmap::transparent(w, h));
                transparency::clear(&mut layer, [r.x0, r.y0, r.x1, r.y1]);
                layers.push(Layer {
                    pix: layer,
                    rect: [r.x0, r.y0, r.x1, r.y1],
                    alpha: *alpha,
                    blend: *blend,
                    smask: smask.clone(),
                });
                continue;
            }
            Item::PopGroup => {
                let Some(l) = layers.pop() else { continue };
                let mask = l.smask.as_ref().map(|sm| masks.get(sm, m, w, h));
                let dst = match layers.last_mut() {
                    Some(p) => &mut p.pix,
                    None => &mut *base,
                };
                transparency::composite(dst, &l.pix, l.rect, l.alpha, l.blend, mask.as_ref().map(|v| v.as_slice()));
                pool.push(l.pix);
                continue;
            }
            _ => {}
        }
        let pix: &mut Pixmap = match layers.last_mut() {
            Some(l) => &mut l.pix,
            None => &mut *base,
        };
        match item {
            Item::PushGroup { .. } | Item::PopGroup => {}
            Item::Fill {
                path,
                even_odd,
                color,
                alpha,
                bbox,
            } => {
                if !bbox.transform(m).expand(1.0).intersects(&view) {
                    continue;
                }
                lines.clear();
                flatten(list.path(*path).iter(), m, &mut lines);
                for (pts, _) in lines.iter() {
                    if pts.len() > 1 {
                        ras.add_polygon(pts);
                    }
                }
                let a = (alpha * 255.0) as u32;
                ras.render(*even_odd, |y, x, c| blend(pix, &clip, y, x, c, *color, a));
            }
            Item::Stroke {
                path,
                style,
                color,
                alpha,
                bbox,
            } => {
                let dev_w = style.width * scale;
                // Las líneas finísimas se dibujan con 1 px mínimo para que los
                // planos no "desaparezcan" al alejarse (como hacen los visores CAD).
                let hw = dev_w.max(1.0) * 0.5;
                if !bbox.transform(m).expand(hw + 2.0).intersects(&view) {
                    continue;
                }
                lines.clear();
                flatten(list.path(*path).iter(), m, &mut lines);
                let mut use_dash = false;
                if !style.dash.is_empty() {
                    pattern.clear();
                    pattern.extend(style.dash.iter().map(|d| d * scale));
                    use_dash =
                        stroke::dash(&lines, &pattern, style.dash_phase * scale, &mut dashed);
                }
                let params = StrokeParams {
                    half_width: hw,
                    cap: style.cap,
                    join: style.join,
                    miter_limit: style.miter_limit,
                };
                stroker.stroke(if use_dash { &dashed } else { &lines }, &params, &mut ras);
                // Línea más fina que un píxel: se atenúa en vez de engordarla.
                let thin = if dev_w > 0.0 && dev_w < 1.0 {
                    dev_w.max(0.35)
                } else {
                    1.0
                };
                let a = (alpha * thin * 255.0) as u32;
                ras.render(false, |y, x, c| blend(pix, &clip, y, x, c, *color, a));
            }
            Item::Image {
                image,
                matrix,
                alpha,
                bbox,
            } => {
                if !bbox.transform(m).intersects(&view) {
                    continue;
                }
                draw_image(pix, image, &matrix.then(m), *alpha, &clip);
            }
            Item::Shade {
                shade,
                matrix,
                alpha,
                bbox,
            } => {
                let dev = bbox.transform(m);
                if !dev.intersects(&view) {
                    continue;
                }
                let r = clip.intersect(&dev.expand(1.0));
                let area = shading::Area {
                    x0: r.x0,
                    y0: r.y0,
                    x1: r.x1,
                    y1: r.y1,
                    mask: clip.mask.as_deref(),
                };
                shading::draw(pix, shade, &matrix.then(m), *alpha, &area);
            }
            Item::Tiling {
                tile,
                matrix,
                color,
                alpha,
                bbox,
            } => {
                let dev = bbox.transform(m);
                if !dev.intersects(&view) {
                    continue;
                }
                let r = clip.intersect(&dev.expand(1.0));
                let area = shading::Area {
                    x0: r.x0,
                    y0: r.y0,
                    x1: r.x1,
                    y1: r.y1,
                    mask: clip.mask.as_deref(),
                };
                shading::draw_tiling(pix, tile, &matrix.then(m), *color, *alpha, &area);
            }
            Item::PushClip {
                path,
                even_odd,
                bbox,
            } => {
                let dev = bbox.transform(m);
                if !dev.intersects(&view) {
                    skip = 1;
                    continue;
                }
                // Recorte rectangular: basta con estrechar el rectángulo.
                if let Some(r) = axis_rect(list.path(*path).iter(), m) {
                    let c = clip.intersect(&r);
                    if c.is_empty() {
                        skip = 1;
                    } else {
                        clips.push(c);
                    }
                    continue;
                }
                // Recorte con forma: máscara (limitada al rectángulo actual).
                let mut bounds = clip.intersect(&dev.expand(1.0));
                if bounds.is_empty() {
                    skip = 1;
                    continue;
                }
                let mut new = Mask::new(w, h, 0);
                lines.clear();
                flatten(list.path(*path).iter(), m, &mut lines);
                for (pts, _) in lines.iter() {
                    if pts.len() > 1 {
                        ras.add_polygon(pts);
                    }
                }
                let parent = clip.mask.as_deref();
                ras.render(*even_odd, |y, x, c| {
                    let o = (y * w + x) as usize;
                    let dst = &mut new.data[o..o + c.len()];
                    match parent {
                        Some(p) => {
                            let src = &p.data[o..o + c.len()];
                            for i in 0..c.len() {
                                dst[i] = ((c[i] as u32 * src[i] as u32 + 127) / 255) as u8;
                            }
                        }
                        None => dst.copy_from_slice(c),
                    }
                });
                bounds.mask = Some(Arc::new(new));
                clips.push(bounds);
            }
            Item::PopClip => {
                clips.pop();
            }
        }
    }
}

fn draw_image(pix: &mut Pixmap, img: &super::image::Image, m: &Matrix, alpha: f32, clip: &Clip) {
    let Some(inv) = m.invert() else { return };
    if img.width == 0 || img.height == 0 {
        return;
    }
    let b = BBox {
        x0: 0.0,
        y0: 0.0,
        x1: 1.0,
        y1: 1.0,
    }
    .transform(m);
    let x0 = (b.x0.floor().max(0.0) as u32).max(clip.x0);
    let y0 = (b.y0.floor().max(0.0) as u32).max(clip.y0);
    let x1 = ((b.x1.ceil() as i64).clamp(0, pix.width as i64) as u32).min(clip.x1);
    let y1 = ((b.y1.ceil() as i64).clamp(0, pix.height as i64) as u32).min(clip.y1);
    let (iw, ih) = (img.width as f64, img.height as f64);
    let a = (alpha * 255.0) as u32;
    let pw = pix.width;
    let mask = clip.mask.as_deref();
    // Píxeles de imagen por píxel de pantalla. Si la imagen se ve más pequeña
    // que su resolución, se muestrea un nivel reducido con interpolación
    // bilineal: un escaneo a página completa se ve suave y legible en vez de
    // pixelado (y sin parpadeos al cambiar de zoom).
    let rx = ((inv.a * iw).powi(2) + (inv.b * ih).powi(2)).sqrt();
    let ry = ((inv.c * iw).powi(2) + (inv.d * ih).powi(2)).sqrt();
    let ratio = rx.max(ry);
    if ratio > 1.0 {
        let lvl = ratio.log2().floor().max(0.0) as usize;
        let (lw, lh, data) = match img.level(lvl) {
            Some(l) => (l.width, l.height, &l.rgba[..]),
            None => (img.width, img.height, &img.rgba[..]),
        };
        let (fw, fh) = (lw as f32, lh as f32);
        let (mx, my) = (lw as i32 - 1, lh as i32 - 1);
        for y in y0..y1 {
            let py = y as f64 + 0.5;
            for x in x0..x1 {
                let (u, v) = inv.apply(x as f64 + 0.5, py);
                if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                    continue;
                }
                let fx = u as f32 * fw - 0.5;
                let fy = (1.0 - v as f32) * fh - 0.5;
                let (bx, by) = (fx.floor(), fy.floor());
                let (tx, ty) = (fx - bx, fy - by);
                let (bx, by) = (bx as i32, by as i32);
                let mut c = [0f32; 3];
                let mut sa = 0f32;
                for (dx, dy, wgt) in [
                    (0, 0, (1.0 - tx) * (1.0 - ty)),
                    (1, 0, tx * (1.0 - ty)),
                    (0, 1, (1.0 - tx) * ty),
                    (1, 1, tx * ty),
                ] {
                    let sx = (bx + dx).clamp(0, mx) as usize;
                    let sy = (by + dy).clamp(0, my) as usize;
                    let i = (sy * lw as usize + sx) * 4;
                    let wa = wgt * data[i + 3] as f32;
                    c[0] += wa * data[i] as f32;
                    c[1] += wa * data[i + 1] as f32;
                    c[2] += wa * data[i + 2] as f32;
                    sa += wa;
                }
                if sa <= 0.0 {
                    continue;
                }
                let mut k = (sa + 0.5) as u32 * a;
                if let Some(mk) = mask {
                    k = k * mk.data[(y * pw + x) as usize] as u32 / 255;
                }
                if k == 0 {
                    continue;
                }
                let col = [
                    (c[0] / sa + 0.5) as u8,
                    (c[1] / sa + 0.5) as u8,
                    (c[2] / sa + 0.5) as u8,
                ];
                pix.blend_pixel(x, y, col, k.min(65025));
            }
        }
        return;
    }
    for y in y0..y1 {
        let py = y as f64 + 0.5;
        for x in x0..x1 {
            let (u, v) = inv.apply(x as f64 + 0.5, py);
            if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                continue;
            }
            let sx = ((u * iw) as u32).min(img.width - 1);
            let sy = (((1.0 - v) * ih) as u32).min(img.height - 1);
            let si = ((sy * img.width + sx) * 4) as usize;
            let mut k = img.rgba[si + 3] as u32 * a;
            if let Some(mk) = mask {
                k = k * mk.data[(y * pw + x) as usize] as u32 / 255;
            }
            if k == 0 {
                continue;
            }
            let c = [img.rgba[si], img.rgba[si + 1], img.rgba[si + 2]];
            pix.blend_pixel(x, y, c, k);
        }
    }
}

/// Renderiza un rectángulo `(x, y, w, h)` (en píxeles de la página completa a
/// `zoom`) en un lienzo nuevo. Es la unidad de trabajo del visor: un mosaico.
pub fn render_tile(
    list: &DisplayList,
    page: &Page,
    zoom: f64,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
) -> Pixmap {
    let (m, _, _) = page_matrix(page, zoom);
    let m = m.then(&Matrix::translate(-(x as f64), -(y as f64)));
    let mut pix = Pixmap::new(w, h);
    paint(list, &m, &mut pix);
    pix
}

/// Pinta `list` encima de `base` (un mosaico ya pintado en (x, y) al mismo
/// zoom): así las anotaciones se mezclan con el dibujo de debajo igual que si
/// se hubiera pintado todo junto.
pub fn render_tile_over(list: &DisplayList, page: &Page, zoom: f64, x: u32, y: u32, base: &mut Pixmap) {
    let (m, _, _) = page_matrix(page, zoom);
    let m = m.then(&Matrix::translate(-(x as f64), -(y as f64)));
    paint(list, &m, base);
}

/// Renderiza la página completa dividiéndola en mosaicos repartidos entre
/// `threads` hilos.
/// Píxeles máximos de una página pintada entera (unos 256 MB en RGBA).
pub const MAX_FULL_PIXELS: usize = 64 << 20;

pub fn render_page_parallel(
    list: &DisplayList,
    page: &Page,
    zoom: f64,
    tile: u32,
    threads: usize,
) -> Pixmap {
    let (_, pw, ph) = page_matrix(page, zoom);
    // La página entera va en una sola imagen: si a este zoom saldría
    // gigantesca, se pinta a menos resolución (el visor normal pinta por
    // mosaicos y no pasa por aquí).
    let px = pw as f64 * ph as f64;
    let zoom = if px > MAX_FULL_PIXELS as f64 { zoom * (MAX_FULL_PIXELS as f64 / px).sqrt() } else { zoom };
    let (_, pw, ph) = page_matrix(page, zoom);
    let mut tiles = Vec::new();
    for ty in (0..ph).step_by(tile as usize) {
        for tx in (0..pw).step_by(tile as usize) {
            tiles.push((tx, ty, tile.min(pw - tx), tile.min(ph - ty)));
        }
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(Vec::with_capacity(tiles.len()));
    std::thread::scope(|s| {
        for _ in 0..threads.max(1) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(&(x, y, w, h)) = tiles.get(i) else {
                    break;
                };
                let p = render_tile(list, page, zoom, x, y, w, h);
                results.lk().push((x, y, p));
            });
        }
    });
    let mut out = Pixmap::new(pw, ph);
    for (x, y, p) in results.into_inner().unwrap() {
        out.blit(&p, x, y);
    }
    out
}
