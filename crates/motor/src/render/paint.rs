//! Pinta una display list en un lienzo. Funciona por mosaicos: el lienzo puede
//! ser un trozo cualquiera de la página a cualquier zoom, y todo lo que cae
//! fuera se descarta por su caja envolvente sin tocarlo.

use crate::sync::LockExt;
use std::cell::RefCell;
use std::sync::Arc;

use super::color::{cmyk_to_rgb, RenderIntent};
use super::display::{CmykColor, CmykScene, DisplayList, Item, QueryResult};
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

/// Búferes temporales reutilizados por hilo entre mosaicos (evita reservar un
/// rasterizador y vectores en cada mosaico de 256×256).
struct PaintScratch {
    ras: Rasterizer,
    lines: Polylines,
    dashed: Polylines,
    stroker: Stroker,
    pattern: Vec<f32>,
    clips: Vec<Clip>,
    layers: Vec<Layer>,
    pool: Vec<Pixmap>,
    candidates: Vec<u32>,
}

impl PaintScratch {
    fn new(w: u32, h: u32) -> PaintScratch {
        PaintScratch {
            ras: Rasterizer::new(w, h),
            lines: Polylines::default(),
            dashed: Polylines::default(),
            stroker: Stroker::new(),
            pattern: Vec::new(),
            clips: Vec::new(),
            layers: Vec::new(),
            pool: Vec::new(),
            candidates: Vec::new(),
        }
    }

    fn prepare(&mut self, w: u32, h: u32) {
        self.ras.resize(w, h);
        self.lines.clear();
        self.dashed.clear();
        self.pattern.clear();
        self.clips.clear();
        self.layers.clear();
        self.candidates.clear();
    }

    fn trim_for_cache(&mut self) {
        self.clips.clear();
        self.layers.clear();
        // No retener capas gigantes de renders de página completa en memoria TLS.
        self.pool.retain(|p| p.data.capacity() <= (2 << 20));
        if self.pool.len() > 4 {
            self.pool.truncate(4);
        }
        if self.candidates.capacity() > 65_536 {
            self.candidates = Vec::new();
        }
    }
}

thread_local! {
    static TLS_SCRATCH: RefCell<Option<PaintScratch>> = const { RefCell::new(None) };
}

struct ScratchGuard(Option<PaintScratch>);

impl ScratchGuard {
    fn take(w: u32, h: u32) -> ScratchGuard {
        let mut s = TLS_SCRATCH
            .try_with(|c| c.borrow_mut().take())
            .ok()
            .flatten()
            .unwrap_or_else(|| PaintScratch::new(w, h));
        s.prepare(w, h);
        ScratchGuard(Some(s))
    }
}

impl Drop for ScratchGuard {
    fn drop(&mut self) {
        if let Some(mut s) = self.0.take() {
            s.trim_for_cache();
            let _ = TLS_SCRATCH.try_with(|c| {
                let mut slot = c.borrow_mut();
                if slot.is_none() {
                    *slot = Some(s);
                }
            });
        }
    }
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn paint_leaf(
    list: &DisplayList,
    item: &Item,
    m: &Matrix,
    scale: f32,
    stroke_scale: f32,
    view: &BBox,
    page_view: Option<&BBox>,
    clip: &Clip,
    pix: &mut Pixmap,
    ras: &mut Rasterizer,
    lines: &mut Polylines,
    dashed: &mut Polylines,
    stroker: &mut Stroker,
    pattern: &mut Vec<f32>,
) {
    match item {
        Item::Fill {
            path,
            even_odd,
            color,
            alpha,
            bbox,
        } => {
            if let Some(pv) = page_view {
                if !bbox.intersects(pv) {
                    return;
                }
            } else if !bbox.transform(m).expand(1.0).intersects(view) {
                return;
            }
            lines.clear();
            flatten(list.path(*path).iter(), m, lines);
            for (pts, _) in lines.iter() {
                if pts.len() > 1 {
                    ras.add_polygon(pts);
                }
            }
            let a = (alpha * 255.0) as u32;
            ras.render(*even_odd, |y, x, c| blend(pix, clip, y, x, c, *color, a));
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
            if let Some(pv) = page_view {
                let pad = style.width * 0.5 * stroke_scale;
                if !bbox.expand(pad).intersects(pv) {
                    return;
                }
            } else if !bbox.transform(m).expand(hw + 2.0).intersects(view) {
                return;
            }
            lines.clear();
            flatten(list.path(*path).iter(), m, lines);
            let mut use_dash = false;
            if !style.dash.is_empty() {
                pattern.clear();
                pattern.extend(style.dash.iter().map(|d| d * scale));
                use_dash =
                    stroke::dash(lines, pattern, style.dash_phase * scale, dashed);
            }
            let params = StrokeParams {
                half_width: hw,
                cap: style.cap,
                join: style.join,
                miter_limit: style.miter_limit,
            };
            stroker.stroke(if use_dash { dashed } else { lines }, &params, ras);
            // Línea más fina que un píxel: se atenúa en vez de engordarla.
            let thin = if dev_w > 0.0 && dev_w < 1.0 {
                dev_w.max(0.35)
            } else {
                1.0
            };
            let a = (alpha * thin * 255.0) as u32;
            ras.render(false, |y, x, c| blend(pix, clip, y, x, c, *color, a));
        }
        Item::Image {
            image,
            matrix,
            alpha,
            bbox,
        } => {
            if let Some(pv) = page_view {
                if !bbox.intersects(pv) {
                    return;
                }
            } else if !bbox.transform(m).intersects(view) {
                return;
            }
            draw_image(pix, image, &matrix.then(m), *alpha, clip);
        }
        Item::Shade {
            shade,
            matrix,
            alpha,
            bbox,
        } => {
            if let Some(pv) = page_view {
                if !bbox.intersects(pv) {
                    return;
                }
            }
            let dev = bbox.transform(m);
            if !dev.intersects(view) {
                return;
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
            if let Some(pv) = page_view {
                if !bbox.intersects(pv) {
                    return;
                }
            }
            let dev = bbox.transform(m);
            if !dev.intersects(view) {
                return;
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
        _ => {}
    }
}

/// Pinta `list` en `pix`. `m` lleva de coordenadas de página a píxeles de `pix`
/// (para un mosaico basta con añadir la traslación al origen del mosaico).
pub fn paint(list: &DisplayList, m: &Matrix, base: &mut Pixmap) {
    if let Some(scene) = &list.cmyk {
        paint_cmyk(list, scene, m, base);
        return;
    }
    let (w, h) = (base.width, base.height);
    let scale = m.expansion() as f32;
    let inv = m.invert();
    let stroke_scale = match inv {
        Some(im) => (scale * (im.a.abs() + im.c.abs()).max(im.b.abs() + im.d.abs()) as f32).max(1.0),
        None => 1.0,
    };
    let mut guard = ScratchGuard::take(w, h);
    let s = guard.0.as_mut().unwrap();
    let full = Clip {
        x0: 0,
        y0: 0,
        x1: w,
        y1: h,
        mask: None,
    };
    let index = list.spatial_index();
    let mut masks = transparency::MaskCache::default();

    let mut cur_clip = full.clone();
    let mut cur_view = cur_clip.bbox();
    let mut cur_page_view = inv.map(|im| cur_view.expand(3.0).transform(&im));

    let items = &list.items;
    let mut idx = 0usize;
    let mut skip = 0usize;

    while idx < items.len() {
        let item = &items[idx];
        if skip > 0 {
            match item {
                Item::PushClip { .. } | Item::PushGroup { .. } => {
                    if let Some(pop) = index.and_then(|ix| ix.find_pop(idx as u32)) {
                        idx = pop as usize + 1;
                        continue;
                    }
                    skip += 1;
                }
                Item::PopClip | Item::PopGroup => skip -= 1,
                _ => {}
            }
            idx += 1;
            continue;
        }

        // Tramo plano indexado: solo visitamos los elementos que cruzan este mosaico.
        if let (Some(ix), Some(pv)) = (index, cur_page_view) {
            if let Some(run) = ix.find_run(idx as u32) {
                let q = if stroke_scale > 1.001 && run.grid.max_stroke_hw > 0.0 {
                    pv.expand((stroke_scale - 1.0) * run.grid.max_stroke_hw)
                } else {
                    pv
                };
                let pix: &mut Pixmap = match s.layers.last_mut() {
                    Some(l) => &mut l.pix,
                    None => &mut *base,
                };
                match run.grid.query(&q, &mut s.candidates) {
                    QueryResult::FullRun => {
                        for it in &items[run.start as usize..run.end as usize] {
                            paint_leaf(
                                list,
                                it,
                                m,
                                scale,
                                stroke_scale,
                                &cur_view,
                                Some(&pv),
                                &cur_clip,
                                pix,
                                &mut s.ras,
                                &mut s.lines,
                                &mut s.dashed,
                                &mut s.stroker,
                                &mut s.pattern,
                            );
                        }
                    }
                    QueryResult::Slice(slice) => {
                        for &ii in slice {
                            paint_leaf(
                                list,
                                &items[ii as usize],
                                m,
                                scale,
                                stroke_scale,
                                &cur_view,
                                Some(&pv),
                                &cur_clip,
                                pix,
                                &mut s.ras,
                                &mut s.lines,
                                &mut s.dashed,
                                &mut s.stroker,
                                &mut s.pattern,
                            );
                        }
                    }
                    QueryResult::Collected => {
                        for &ii in &s.candidates {
                            paint_leaf(
                                list,
                                &items[ii as usize],
                                m,
                                scale,
                                stroke_scale,
                                &cur_view,
                                Some(&pv),
                                &cur_clip,
                                pix,
                                &mut s.ras,
                                &mut s.lines,
                                &mut s.dashed,
                                &mut s.stroker,
                                &mut s.pattern,
                            );
                        }
                    }
                }
                idx = run.end as usize;
                continue;
            }
        }

        match item {
            Item::PushGroup {
                bbox,
                alpha,
                blend,
                smask,
            } => {
                let r = cur_clip.intersect(&bbox.transform(m).expand(2.0));
                if r.is_empty() || *alpha <= 0.0 {
                    if let Some(pop) = index.and_then(|ix| ix.find_pop(idx as u32)) {
                        idx = pop as usize + 1;
                    } else {
                        skip = 1;
                        idx += 1;
                    }
                    continue;
                }
                let need = w as usize * h as usize * 4;
                let mut layer = match s.pool.pop() {
                    Some(mut p) => {
                        p.width = w;
                        p.height = h;
                        if p.data.len() < need {
                            p.data.resize(need, 0);
                        } else {
                            p.data.truncate(need);
                        }
                        p
                    }
                    None => Pixmap::transparent(w, h),
                };
                transparency::clear(&mut layer, [r.x0, r.y0, r.x1, r.y1]);
                s.layers.push(Layer {
                    pix: layer,
                    rect: [r.x0, r.y0, r.x1, r.y1],
                    alpha: *alpha,
                    blend: *blend,
                    smask: smask.clone(),
                });
            }
            Item::PopGroup => {
                let Some(l) = s.layers.pop() else {
                    idx += 1;
                    continue;
                };
                let mask = l.smask.as_ref().map(|sm| masks.get(sm, m, w, h));
                let dst = match s.layers.last_mut() {
                    Some(p) => &mut p.pix,
                    None => &mut *base,
                };
                transparency::composite(
                    dst,
                    &l.pix,
                    l.rect,
                    l.alpha,
                    l.blend,
                    mask.as_ref().map(|v| v.as_slice()),
                );
                s.pool.push(l.pix);
            }
            Item::PushClip {
                path,
                even_odd,
                bbox,
            } => {
                let dev = bbox.transform(m);
                if !dev.intersects(&cur_view) {
                    if let Some(pop) = index.and_then(|ix| ix.find_pop(idx as u32)) {
                        idx = pop as usize + 1;
                    } else {
                        skip = 1;
                        idx += 1;
                    }
                    continue;
                }
                // Recorte rectangular: basta con estrechar el rectángulo.
                if let Some(r) = axis_rect(list.path(*path).iter(), m) {
                    let c = cur_clip.intersect(&r);
                    if c.is_empty() {
                        if let Some(pop) = index.and_then(|ix| ix.find_pop(idx as u32)) {
                            idx = pop as usize + 1;
                            continue;
                        }
                        skip = 1;
                    } else {
                        cur_view = c.bbox();
                        cur_page_view = inv.map(|im| cur_view.expand(3.0).transform(&im));
                        cur_clip = c.clone();
                        s.clips.push(c);
                    }
                    idx += 1;
                    continue;
                }
                // Recorte con forma: máscara (limitada al rectángulo actual).
                let mut bounds = cur_clip.intersect(&dev.expand(1.0));
                if bounds.is_empty() {
                    if let Some(pop) = index.and_then(|ix| ix.find_pop(idx as u32)) {
                        idx = pop as usize + 1;
                        continue;
                    }
                    skip = 1;
                    idx += 1;
                    continue;
                }
                let mut new = Mask::new(w, h, 0);
                s.lines.clear();
                flatten(list.path(*path).iter(), m, &mut s.lines);
                for (pts, _) in s.lines.iter() {
                    if pts.len() > 1 {
                        s.ras.add_polygon(pts);
                    }
                }
                let parent = cur_clip.mask.as_deref();
                s.ras.render(*even_odd, |y, x, c| {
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
                cur_view = bounds.bbox();
                cur_page_view = inv.map(|im| cur_view.expand(3.0).transform(&im));
                cur_clip = bounds.clone();
                s.clips.push(bounds);
            }
            Item::PopClip => {
                s.clips.pop();
                cur_clip = s.clips.last().unwrap_or(&full).clone();
                cur_view = cur_clip.bbox();
                cur_page_view = inv.map(|im| cur_view.expand(3.0).transform(&im));
            }
            _ => {
                let pix: &mut Pixmap = match s.layers.last_mut() {
                    Some(l) => &mut l.pix,
                    None => &mut *base,
                };
                paint_leaf(
                    list,
                    item,
                    m,
                    scale,
                    stroke_scale,
                    &cur_view,
                    cur_page_view.as_ref(),
                    &cur_clip,
                    pix,
                    &mut s.ras,
                    &mut s.lines,
                    &mut s.dashed,
                    &mut s.stroker,
                    &mut s.pattern,
                );
            }
        }
        idx += 1;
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
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let (iw, ih) = (img.width as f64, img.height as f64);
    let a = (alpha * 255.0) as u32;
    if a == 0 {
        return;
    }
    let pw = pix.width;
    let mask = clip.mask.as_deref();
    let opaque_fast = img.opaque && a >= 255 && mask.is_none();
    // Píxeles de imagen por píxel de pantalla. Si la imagen se ve más pequeña
    // que su resolución, se muestrea un nivel reducido con interpolación
    // bilineal: un escaneo a página completa se ve suave y legible en vez de
    // pixelado (y sin parpadeos al cambiar de zoom).
    let rx = ((inv.a * iw).powi(2) + (inv.b * ih).powi(2)).sqrt();
    let ry = ((inv.c * iw).powi(2) + (inv.d * ih).powi(2)).sqrt();
    let ratio = rx.max(ry);
    let du = inv.a;
    let dv = inv.b;
    let x0f = x0 as f64 + 0.5;
    if ratio > 1.0 {
        let lvl = ratio.log2().floor().max(0.0) as usize;
        let (lw, lh, data) = match img.level(lvl) {
            Some(l) => (l.width, l.height, &l.rgba[..]),
            None => (img.width, img.height, &img.rgba[..]),
        };
        let (fw, fh) = (lw as f32, lh as f32);
        let (mx, my) = (lw as i32 - 1, lh as i32 - 1);
        let lwu = lw as usize;
        if opaque_fast {
            for y in y0..y1 {
                let py = y as f64 + 0.5;
                let (mut u, mut v) = inv.apply(x0f, py);
                let row_dst = (y * pw) as usize * 4;
                for x in x0..x1 {
                    if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) {
                        let fx = u as f32 * fw - 0.5;
                        let fy = (1.0 - v as f32) * fh - 0.5;
                        let (bx, by) = (fx.floor(), fy.floor());
                        let (tx, ty) = (fx - bx, fy - by);
                        let (bx, by) = (bx as i32, by as i32);
                        let sx0 = bx.clamp(0, mx) as usize;
                        let sx1 = (bx + 1).clamp(0, mx) as usize;
                        let sy0 = by.clamp(0, my) as usize * lwu;
                        let sy1 = (by + 1).clamp(0, my) as usize * lwu;
                        let i00 = (sy0 + sx0) * 4;
                        let i10 = (sy0 + sx1) * 4;
                        let i01 = (sy1 + sx0) * 4;
                        let i11 = (sy1 + sx1) * 4;
                        let itx = 1.0 - tx;
                        let ity = 1.0 - ty;
                        let w00 = itx * ity;
                        let w10 = tx * ity;
                        let w01 = itx * ty;
                        let w11 = tx * ty;
                        let o = row_dst + x as usize * 4;
                        pix.data[o] = (data[i00] as f32 * w00
                            + data[i10] as f32 * w10
                            + data[i01] as f32 * w01
                            + data[i11] as f32 * w11
                            + 0.5) as u8;
                        pix.data[o + 1] = (data[i00 + 1] as f32 * w00
                            + data[i10 + 1] as f32 * w10
                            + data[i01 + 1] as f32 * w01
                            + data[i11 + 1] as f32 * w11
                            + 0.5) as u8;
                        pix.data[o + 2] = (data[i00 + 2] as f32 * w00
                            + data[i10 + 2] as f32 * w10
                            + data[i01 + 2] as f32 * w01
                            + data[i11 + 2] as f32 * w11
                            + 0.5) as u8;
                        pix.data[o + 3] = 255;
                    }
                    u += du;
                    v += dv;
                }
            }
            return;
        }
        for y in y0..y1 {
            let py = y as f64 + 0.5;
            let (mut u, mut v) = inv.apply(x0f, py);
            for x in x0..x1 {
                if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) {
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
                        let i = (sy * lwu + sx) * 4;
                        let wa = wgt * data[i + 3] as f32;
                        c[0] += wa * data[i] as f32;
                        c[1] += wa * data[i + 1] as f32;
                        c[2] += wa * data[i + 2] as f32;
                        sa += wa;
                    }
                    if sa > 0.0 {
                        let mut k = (sa + 0.5) as u32 * a;
                        if let Some(mk) = mask {
                            k = k * mk.data[(y * pw + x) as usize] as u32 / 255;
                        }
                        if k > 0 {
                            let inv_sa = 1.0 / sa;
                            let col = [
                                (c[0] * inv_sa + 0.5) as u8,
                                (c[1] * inv_sa + 0.5) as u8,
                                (c[2] * inv_sa + 0.5) as u8,
                            ];
                            pix.blend_pixel(x, y, col, k.min(65025));
                        }
                    }
                }
                u += du;
                v += dv;
            }
        }
        return;
    }
    if opaque_fast {
        let max_sx = img.width - 1;
        let max_sy = img.height - 1;
        let iwu = img.width as usize;
        for y in y0..y1 {
            let py = y as f64 + 0.5;
            let (mut u, mut v) = inv.apply(x0f, py);
            let row_dst = (y * pw) as usize * 4;
            for x in x0..x1 {
                if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) {
                    let sx = ((u * iw) as u32).min(max_sx) as usize;
                    let sy = (((1.0 - v) * ih) as u32).min(max_sy) as usize;
                    let si = (sy * iwu + sx) * 4;
                    let o = row_dst + x as usize * 4;
                    pix.data[o] = img.rgba[si];
                    pix.data[o + 1] = img.rgba[si + 1];
                    pix.data[o + 2] = img.rgba[si + 2];
                    pix.data[o + 3] = 255;
                }
                u += du;
                v += dv;
            }
        }
        return;
    }
    for y in y0..y1 {
        let py = y as f64 + 0.5;
        let (mut u, mut v) = inv.apply(x0f, py);
        for x in x0..x1 {
            if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) {
                let sx = ((u * iw) as u32).min(img.width - 1);
                let sy = (((1.0 - v) * ih) as u32).min(img.height - 1);
                let si = ((sy * img.width + sx) * 4) as usize;
                let mut k = img.rgba[si + 3] as u32 * a;
                if let Some(mk) = mask {
                    k = k * mk.data[(y * pw + x) as usize] as u32 / 255;
                }
                if k > 0 {
                    let c = [img.rgba[si], img.rgba[si + 1], img.rgba[si + 2]];
                    pix.blend_pixel(x, y, c, k);
                }
            }
            u += du;
            v += dv;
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
    // Construye el índice espacial una vez antes de repartir mosaicos entre hilos.
    let _ = list.spatial_index();
    let threads = threads.max(1);
    let mut tiles = Vec::new();
    for ty in (0..ph).step_by(tile as usize) {
        for tx in (0..pw).step_by(tile as usize) {
            tiles.push((tx, ty, tile.min(pw - tx), tile.min(ph - ty)));
        }
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(Vec::with_capacity(tiles.len()));
    std::thread::scope(|s| {
        for _ in 0..threads {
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

/// Plate-aware CMYK (+ up to 4 spot inks) rasterizer for pages using overprint (`op`/`OP`/`OPM`)
/// or CMYK transparency blending (`/Group << /CS /DeviceCMYK >>`).
fn paint_cmyk(list: &DisplayList, scene: &CmykScene, m: &Matrix, base: &mut Pixmap) {
    struct CmykLayer {
        data: Vec<u8>, // w * h * 9: [C, M, Y, K, S0, S1, S2, S3, A]
        rect: [u32; 4],
        alpha: f32,
        blend: transparency::Blend,
        smask: Option<Arc<transparency::SoftMask>>,
    }

    #[inline]
    fn plate_val(c: CmykColor, p: usize) -> u32 {
        if p < 4 {
            c.cmyk[p] as u32
        } else {
            c.spots[p - 4] as u32
        }
    }

    #[inline]
    fn blend_cmyk_span(
        buf: &mut [u8],
        w: u32,
        clip: &Clip,
        y: u32,
        x: u32,
        covs: &[u8],
        color: CmykColor,
        alpha: u32,
    ) {
        if color.mask == 0 || y < clip.y0 || y >= clip.y1 {
            return;
        }
        let x0 = x.max(clip.x0);
        let x1 = (x + covs.len() as u32).min(clip.x1);
        if x0 >= x1 {
            return;
        }
        let mask_data = clip.mask.as_deref().map(|m| m.data.as_slice());
        for px in x0..x1 {
            let cov = covs[(px - x) as usize] as u32;
            let mut a = (cov * alpha + 127) / 255;
            if let Some(md) = mask_data {
                let m = md[(y * w + px) as usize] as u32;
                a = (a * m + 127) / 255;
            }
            if a == 0 {
                continue;
            }
            let o = ((y * w + px) * 9) as usize;
            let da = buf[o + 8] as u32;
            let inv = 255 - a;
            if da == 255 {
                for p in 0..8 {
                    if (color.mask & (1 << p)) != 0 {
                        let sv = plate_val(color, p);
                        buf[o + p] = ((sv * a + buf[o + p] as u32 * inv + 127) / 255) as u8;
                    }
                }
            } else {
                let out_a = a + (da * inv + 127) / 255;
                if out_a > 0 {
                    let denom = out_a * 255;
                    let half = denom / 2;
                    for p in 0..8 {
                        if (color.mask & (1 << p)) != 0 {
                            let sv = plate_val(color, p);
                            let num = sv * a * 255 + buf[o + p] as u32 * da * inv;
                            buf[o + p] = ((num + half) / denom).min(255) as u8;
                        }
                    }
                    buf[o + 8] = out_a.min(255) as u8;
                }
            }
        }
    }

    let (w, h) = (base.width, base.height);
    if w == 0 || h == 0 {
        return;
    }
    let scale = m.expansion() as f32;
    let npix = (w as usize) * (h as usize);
    let mut canvas = vec![0u8; npix * 9];
    for px in canvas.chunks_exact_mut(9) {
        px[8] = 255; // opaque paper white
    }
    // Tracks pixels whose final sRGB value already lives in `base` (drawn by Image/Shade/Tiling).
    let mut rgb_valid = vec![0u8; npix];
    let mut any_rgb_valid = false;

    let flush_cmyk_rect = |canvas: &[u8],
                           rgb_valid: &mut [u8],
                           base: &mut Pixmap,
                           x0: u32,
                           y0: u32,
                           x1: u32,
                           y1: u32| {
        let nspots = scene.spots.len().min(4);
        let mut coords: Vec<usize> = Vec::new();
        let mut cmyk_batch: Vec<u8> = Vec::new();
        for y in y0..y1 {
            for x in x0..x1 {
                let pi = (y * w + x) as usize;
                if rgb_valid[pi] != 0 {
                    continue;
                }
                let px = &canvas[pi * 9..pi * 9 + 9];
                let mut c = [
                    px[0] as f32 / 255.0,
                    px[1] as f32 / 255.0,
                    px[2] as f32 / 255.0,
                    px[3] as f32 / 255.0,
                ];
                for s in 0..nspots {
                    let t = px[4 + s] as f32 / 255.0;
                    if t > 0.0 {
                        let alt = scene.spots[s].alt_cmyk;
                        for ch in 0..4 {
                            c[ch] = 1.0 - (1.0 - c[ch]) * (1.0 - t * alt[ch]);
                        }
                    }
                }
                coords.push(pi);
                for ch in 0..4 {
                    cmyk_batch.push((c[ch].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
                }
                rgb_valid[pi] = 1;
            }
        }
        if coords.is_empty() {
            return;
        }
        if let Some(oi) = &scene.output_intent {
            let mut rgb_buf = vec![0u8; coords.len() * 3];
            if oi.transform_u8(&cmyk_batch, &mut rgb_buf, RenderIntent::RelativeColorimetric) {
                for (&pi, rgb) in coords.iter().zip(rgb_buf.chunks_exact(3)) {
                    let o = pi * 4;
                    base.data[o] = rgb[0];
                    base.data[o + 1] = rgb[1];
                    base.data[o + 2] = rgb[2];
                    base.data[o + 3] = 255;
                }
                return;
            }
        }
        for (&pi, cm) in coords.iter().zip(cmyk_batch.chunks_exact(4)) {
            let [r, g, b] = cmyk_to_rgb(
                cm[0] as f32 / 255.0,
                cm[1] as f32 / 255.0,
                cm[2] as f32 / 255.0,
                cm[3] as f32 / 255.0,
            );
            let o = pi * 4;
            base.data[o] = (r * 255.0 + 0.5) as u8;
            base.data[o + 1] = (g * 255.0 + 0.5) as u8;
            base.data[o + 2] = (b * 255.0 + 0.5) as u8;
            base.data[o + 3] = 255;
        }
    };

    let mut ras = Rasterizer::new(w, h);
    let mut stroker = Stroker::new();
    let mut lines = Polylines::default();
    let mut dashed = Polylines::default();
    let mut pattern: Vec<f32> = Vec::new();
    let mut masks = transparency::MaskCache::default();
    let mut layers: Vec<CmykLayer> = Vec::new();

    let full = Clip {
        x0: 0,
        y0: 0,
        x1: w,
        y1: h,
        mask: None,
    };
    let mut clips: Vec<Clip> = Vec::new();
    let mut cur_clip = full.clone();
    let mut cur_view = cur_clip.bbox();
    let mut skip = 0usize;

    for (idx, item) in list.items.iter().enumerate() {
        if skip > 0 {
            match item {
                Item::PushClip { .. } | Item::PushGroup { .. } => skip += 1,
                Item::PopClip | Item::PopGroup => skip -= 1,
                _ => {}
            }
            continue;
        }

        let fallback_cmyk = |rgb: [u8; 3]| CmykColor {
            cmyk: [255 - rgb[0], 255 - rgb[1], 255 - rgb[2], 0],
            spots: [0; 4],
            mask: 0xFF,
        };

        match item {
            Item::Fill {
                path,
                even_odd,
                color,
                alpha,
                bbox,
            } => {
                if !bbox.transform(m).expand(1.0).intersects(&cur_view) {
                    continue;
                }
                let cc = scene
                    .paints
                    .get(&idx)
                    .copied()
                    .unwrap_or_else(|| fallback_cmyk(*color));
                if cc.mask == 0 {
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
                let dst: &mut [u8] = match layers.last_mut() {
                    Some(l) => &mut l.data,
                    None => &mut canvas,
                };
                ras.render(*even_odd, |y, x, c| {
                    blend_cmyk_span(dst, w, &cur_clip, y, x, c, cc, a);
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
                let hw = dev_w.max(1.0) * 0.5;
                if !bbox.transform(m).expand(hw + 2.0).intersects(&cur_view) {
                    continue;
                }
                let cc = scene
                    .paints
                    .get(&idx)
                    .copied()
                    .unwrap_or_else(|| fallback_cmyk(*color));
                if cc.mask == 0 {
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
                let thin = if dev_w > 0.0 && dev_w < 1.0 {
                    dev_w.max(0.35)
                } else {
                    1.0
                };
                let a = (alpha * thin * 255.0) as u32;
                let dst: &mut [u8] = match layers.last_mut() {
                    Some(l) => &mut l.data,
                    None => &mut canvas,
                };
                ras.render(false, |y, x, c| {
                    blend_cmyk_span(dst, w, &cur_clip, y, x, c, cc, a);
                });
            }
            Item::PushGroup {
                bbox,
                alpha,
                blend,
                smask,
            } => {
                let r = cur_clip.intersect(&bbox.transform(m).expand(2.0));
                if r.is_empty() || *alpha <= 0.0 {
                    skip = 1;
                    continue;
                }
                layers.push(CmykLayer {
                    data: vec![0u8; npix * 9],
                    rect: [r.x0, r.y0, r.x1, r.y1],
                    alpha: *alpha,
                    blend: *blend,
                    smask: smask.clone(),
                });
            }
            Item::PopGroup => {
                let Some(l) = layers.pop() else { continue };
                let mask = l.smask.as_ref().map(|sm| masks.get(sm, m, w, h));
                let dst: &mut [u8] = match layers.last_mut() {
                    Some(p) => &mut p.data,
                    None => &mut canvas,
                };
                let [x0, y0, x1, y1] = l.rect;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let pi = (y * w + x) as usize;
                        let o = pi * 9;
                        let mut sa = (l.data[o + 8] as f32 / 255.0) * l.alpha;
                        if let Some(mk) = &mask {
                            sa *= mk[pi] as f32 / 255.0;
                        }
                        if sa <= 0.0 {
                            continue;
                        }
                        let da = dst[o + 8] as f32 / 255.0;
                        let out_a = sa + da * (1.0 - sa);
                        if out_a <= 0.0 {
                            continue;
                        }
                        for p in 0..8 {
                            let b_ink = dst[o + p] as f32 / 255.0;
                            let s_ink = l.data[o + p] as f32 / 255.0;
                            let blended_ink = if l.blend == transparency::Blend::Normal {
                                s_ink
                            } else {
                                // ISO 32000-1 §11.3.5: subtractive CMYK blending converts ink to
                                // reflectance (1 - ink), applies the blend mode, and converts back.
                                (1.0 - l.blend.channel(1.0 - b_ink, 1.0 - s_ink)).clamp(0.0, 1.0)
                            };
                            let c_res = (1.0 - sa) * da * b_ink
                                + sa * (1.0 - da) * s_ink
                                + sa * da * blended_ink;
                            dst[o + p] = ((c_res / out_a).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                        }
                        dst[o + 8] = (out_a.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    }
                }
            }
            Item::PushClip {
                path,
                even_odd,
                bbox,
            } => {
                let dev = bbox.transform(m);
                if !dev.intersects(&cur_view) {
                    skip = 1;
                    continue;
                }
                if let Some(r) = axis_rect(list.path(*path).iter(), m) {
                    let c = cur_clip.intersect(&r);
                    if c.is_empty() {
                        skip = 1;
                    } else {
                        cur_view = c.bbox();
                        cur_clip = c.clone();
                        clips.push(c);
                    }
                } else {
                    let mut bounds = cur_clip.intersect(&dev.expand(1.0));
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
                    let parent = cur_clip.mask.as_deref();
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
                    cur_view = bounds.bbox();
                    cur_clip = bounds.clone();
                    clips.push(bounds);
                }
            }
            Item::PopClip => {
                clips.pop();
                cur_clip = clips.last().cloned().unwrap_or_else(|| full.clone());
                cur_view = cur_clip.bbox();
            }
            Item::Image { bbox, .. } | Item::Shade { bbox, .. } | Item::Tiling { bbox, .. } => {
                let dev = bbox.transform(m);
                if !dev.intersects(&cur_view) {
                    continue;
                }
                let r = cur_clip.intersect(&dev.expand(2.0));
                if r.is_empty() {
                    continue;
                }
                flush_cmyk_rect(&canvas, &mut rgb_valid, base, r.x0, r.y0, r.x1, r.y1);
                any_rgb_valid = true;
                paint_leaf(
                    list,
                    item,
                    m,
                    scale,
                    1.0,
                    &cur_view,
                    None,
                    &cur_clip,
                    base,
                    &mut ras,
                    &mut lines,
                    &mut dashed,
                    &mut stroker,
                    &mut pattern,
                );
            }
        }
    }

    if any_rgb_valid {
        flush_cmyk_rect(&canvas, &mut rgb_valid, base, 0, 0, w, h);
        return;
    }

    // Flatten CMYK + spot plates into 4-channel CMYK and convert to sRGB via OutputIntent ICC.
    let mut cmyk_bytes = vec![0u8; npix * 4];
    let nspots = scene.spots.len().min(4);
    for (pi, px) in canvas.chunks_exact(9).enumerate() {
        let mut c = [
            px[0] as f32 / 255.0,
            px[1] as f32 / 255.0,
            px[2] as f32 / 255.0,
            px[3] as f32 / 255.0,
        ];
        for s in 0..nspots {
            let t = px[4 + s] as f32 / 255.0;
            if t > 0.0 {
                let alt = scene.spots[s].alt_cmyk;
                for ch in 0..4 {
                    c[ch] = 1.0 - (1.0 - c[ch]) * (1.0 - t * alt[ch]);
                }
            }
        }
        let o = pi * 4;
        for ch in 0..4 {
            cmyk_bytes[o + ch] = (c[ch].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
    }

    if let Some(oi) = &scene.output_intent {
        let mut rgb_buf = vec![0u8; npix * 3];
        if oi.transform_u8(&cmyk_bytes, &mut rgb_buf, RenderIntent::RelativeColorimetric) {
            for (rgb, dst) in rgb_buf.chunks_exact(3).zip(base.data.chunks_exact_mut(4)) {
                dst[0] = rgb[0];
                dst[1] = rgb[1];
                dst[2] = rgb[2];
                dst[3] = 255;
            }
            return;
        }
    }
    for (cm, dst) in cmyk_bytes.chunks_exact(4).zip(base.data.chunks_exact_mut(4)) {
        let [r, g, b] = cmyk_to_rgb(
            cm[0] as f32 / 255.0,
            cm[1] as f32 / 255.0,
            cm[2] as f32 / 255.0,
            cm[3] as f32 / 255.0,
        );
        dst[0] = (r * 255.0 + 0.5) as u8;
        dst[1] = (g * 255.0 + 0.5) as u8;
        dst[2] = (b * 255.0 + 0.5) as u8;
        dst[3] = 255;
    }
}
