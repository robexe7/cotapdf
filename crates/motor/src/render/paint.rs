//! Pinta una display list en un lienzo. Funciona por mosaicos: el lienzo puede
//! ser un trozo cualquiera de la página a cualquier zoom, y todo lo que cae
//! fuera se descarta por su caja envolvente sin tocarlo.

use std::sync::Arc;

use super::display::{DisplayList, Item};
use super::geom::{axis_rect, flatten, BBox, Matrix, Polyline};
use super::pixmap::{Mask, Pixmap};
use super::raster::Rasterizer;
use super::stroke::{self, StrokeParams};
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

/// Pinta `list` en `pix`. `m` lleva de coordenadas de página a píxeles de `pix`
/// (para un mosaico basta con añadir la traslación al origen del mosaico).
pub fn paint(list: &DisplayList, m: &Matrix, pix: &mut Pixmap) {
    let (w, h) = (pix.width, pix.height);
    let view = BBox {
        x0: 0.0,
        y0: 0.0,
        x1: w as f32,
        y1: h as f32,
    };
    let scale = m.expansion() as f32;
    let mut ras = Rasterizer::new(w, h);
    let mut lines: Vec<Polyline> = Vec::new();
    let mut clips: Vec<Option<Arc<Mask>>> = Vec::new();
    // >0: dentro de un recorte que no toca este mosaico; se salta todo hasta su cierre.
    let mut skip = 0usize;

    for item in &list.items {
        if skip > 0 {
            match item {
                Item::PushClip { .. } => skip += 1,
                Item::PopClip => skip -= 1,
                _ => {}
            }
            continue;
        }
        let mask = clips.last().and_then(|c| c.as_deref());
        match item {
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
                for l in &lines {
                    if l.pts.len() > 1 {
                        ras.add_polygon(&l.pts);
                    }
                }
                let a = (alpha * 255.0) as u32;
                ras.render(*even_odd, |y, x, c| {
                    pix.blend_span(y, x, c, *color, a, mask)
                });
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
                if !style.dash.is_empty() {
                    let pat: Vec<f32> = style.dash.iter().map(|d| d * scale).collect();
                    lines = stroke::dash(&lines, &pat, style.dash_phase * scale);
                }
                let params = StrokeParams {
                    half_width: hw,
                    cap: style.cap,
                    join: style.join,
                    miter_limit: style.miter_limit,
                };
                stroke::stroke(&lines, &params, &mut ras);
                // Línea más fina que un píxel: se atenúa en vez de engordarla.
                let thin = if dev_w > 0.0 && dev_w < 1.0 {
                    dev_w.max(0.35)
                } else {
                    1.0
                };
                let a = (alpha * thin * 255.0) as u32;
                ras.render(false, |y, x, c| pix.blend_span(y, x, c, *color, a, mask));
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
                draw_image(pix, image, &matrix.then(m), *alpha, mask);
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
                // Rectángulo que cubre el mosaico entero: no recorta nada.
                if let Some(r) = axis_rect(list.path(*path).iter(), m) {
                    if r.x0 <= 0.0 && r.y0 <= 0.0 && r.x1 >= w as f32 && r.y1 >= h as f32 {
                        clips.push(clips.last().cloned().flatten());
                        continue;
                    }
                }
                let mut new = Mask::new(w, h, 0);
                lines.clear();
                flatten(list.path(*path).iter(), m, &mut lines);
                for l in &lines {
                    if l.pts.len() > 1 {
                        ras.add_polygon(&l.pts);
                    }
                }
                let parent = mask;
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
                clips.push(Some(Arc::new(new)));
            }
            Item::PopClip => {
                clips.pop();
            }
        }
    }
}

fn draw_image(
    pix: &mut Pixmap,
    img: &super::image::Image,
    m: &Matrix,
    alpha: f32,
    mask: Option<&Mask>,
) {
    let Some(inv) = m.invert() else { return };
    let b = BBox {
        x0: 0.0,
        y0: 0.0,
        x1: 1.0,
        y1: 1.0,
    }
    .transform(m);
    let x0 = b.x0.floor().max(0.0) as u32;
    let y0 = b.y0.floor().max(0.0) as u32;
    let x1 = (b.x1.ceil() as i64).clamp(0, pix.width as i64) as u32;
    let y1 = (b.y1.ceil() as i64).clamp(0, pix.height as i64) as u32;
    let (iw, ih) = (img.width as f64, img.height as f64);
    let a = (alpha * 255.0) as u32;
    let pw = pix.width;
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

/// Renderiza la página completa dividiéndola en mosaicos repartidos entre
/// `threads` hilos.
pub fn render_page_parallel(
    list: &DisplayList,
    page: &Page,
    zoom: f64,
    tile: u32,
    threads: usize,
) -> Pixmap {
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
                results.lock().unwrap().push((x, y, p));
            });
        }
    });
    let mut out = Pixmap::new(pw, ph);
    for (x, y, p) in results.into_inner().unwrap() {
        out.blit(&p, x, y);
    }
    out
}
