//! Pinta una display list en un lienzo. Funciona por mosaicos: el lienzo puede
//! ser un trozo cualquiera de la página a cualquier zoom, y todo lo que cae
//! fuera se descarta por su caja envolvente sin tocarlo.

use crate::sync::LockExt;
use std::cell::RefCell;
use std::sync::Arc;

use super::color::{cmyk_to_rgb, RenderIntent};
use super::display::{CmykColor, CmykScene, DisplayList, FormDef, Item, QueryResult};
use super::geom::{axis_rect, flatten, BBox, Matrix, Polylines, Seg};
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
    clip_tmp: Vec<u8>,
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
            clip_tmp: Vec::new(),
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

/// Detects a standard N-cubic Bezier circle (N in 4..=16, e.g. 4 quarter-arcs or
/// 8 eighth-arcs with exact tangent factor `4/3 * tan(pi / (2*N))`) after transform `m`
/// and returns `(cx, cy, radius)` in device pixels. Uses squared distances and a
/// precomputed constant table (only 1 `sqrt` at the very end).
fn as_circle(mut segs: impl Iterator<Item = Seg>, m: &Matrix) -> Option<(f32, f32, f32)> {
    // Table for even N in 4..=16: (cos(2*pi/N), 1 + (4/3 * tan(pi / (2*N)))^2).
    const CIRCLE_PARAMS: [(f32, f32); 7] = [
        (0.0, 1.304_961_8),            // N = 4
        (0.5, 1.127_535_2),            // N = 6
        (0.707_106_77, 1.070_345_5),   // N = 8
        (0.809_017, 1.044_603_5),      // N = 10
        (0.866_025_4, 1.030_821_3),    // N = 12
        (0.900_968_85, 1.022_576_6),   // N = 14
        (0.923_879_5, 1.017_251_4),    // N = 16
    ];
    let Seg::Move(p0) = segs.next()? else { return None };
    let mut on_pts = [super::geom::Pt::default(); 17];
    let mut c1_pts = [super::geom::Pt::default(); 16];
    let mut c2_pts = [super::geom::Pt::default(); 16];
    on_pts[0] = m.apply_f32(p0);
    let mut n = 0usize;
    for s in segs {
        match s {
            Seg::Cubic(a, b, p) => {
                if n >= 16 {
                    return None;
                }
                c1_pts[n] = m.apply_f32(a);
                c2_pts[n] = m.apply_f32(b);
                on_pts[n + 1] = m.apply_f32(p);
                n += 1;
            }
            Seg::Close => {}
            _ => return None,
        }
    }
    if n < 4 || (n & 1) != 0 {
        return None;
    }
    let cdx = on_pts[n].x - on_pts[0].x;
    let cdy = on_pts[n].y - on_pts[0].y;
    if cdx * cdx + cdy * cdy > 0.0625 {
        return None;
    }
    let inv_n = 1.0 / n as f32;
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    for p in &on_pts[..n] {
        sx += p.x;
        sy += p.y;
    }
    let (cx, cy) = (sx * inv_n, sy * inv_n);
    let dx0 = on_pts[0].x - cx;
    let dy0 = on_pts[0].y - cy;
    let r2 = dx0 * dx0 + dy0 * dy0;
    if !(r2 >= 1.0 && r2.is_finite()) {
        return None;
    }
    let (expected_cos, expected_d2_ratio) = CIRCLE_PARAMS[(n - 4) >> 1];
    // Squared-distance tolerance: |(d - r)| <= max(0.005*r, 0.25) => |d^2 - r^2| <= ~2*r*tol.
    let r2_tol = (r2 * 0.012).max(0.6 * r2.sqrt());
    let dot_lo = (expected_cos - 0.015) * r2;
    let dot_hi = (expected_cos + 0.015) * r2;
    for i in 0..n {
        let px = on_pts[i].x - cx;
        let py = on_pts[i].y - cy;
        let d2 = px * px + py * py;
        if (d2 - r2).abs() > r2_tol {
            return None;
        }
        let qx = on_pts[i + 1].x - cx;
        let qy = on_pts[i + 1].y - cy;
        let dot = px * qx + py * qy;
        if dot < dot_lo || dot > dot_hi {
            return None;
        }
    }
    let exp_d2 = r2 * expected_d2_ratio;
    let c2_tol = (exp_d2 * 0.045).max(r2_tol * 2.0);
    for i in 0..n {
        let a1x = c1_pts[i].x - cx;
        let a1y = c1_pts[i].y - cy;
        let a2x = c2_pts[i].x - cx;
        let a2y = c2_pts[i].y - cy;
        if (a1x * a1x + a1y * a1y - exp_d2).abs() > c2_tol
            || (a2x * a2x + a2y * a2y - exp_d2).abs() > c2_tol
        {
            return None;
        }
    }
    Some((cx, cy, r2.sqrt()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RectRel {
    Covers,
    Disjoint,
    Partial,
}

/// Exact f64 containment/disjointness test for a path that is an axis-aligned
/// rectangle in local space against a device-space clip rectangle (handles
/// rotated or extreme-zoom transforms without f32 precision loss).
fn local_rect_vs_clip(r: &BBox, inv: &Matrix, clip: &Clip) -> RectRel {
    let corners = [
        inv.apply(clip.x0 as f64, clip.y0 as f64),
        inv.apply(clip.x1 as f64, clip.y0 as f64),
        inv.apply(clip.x1 as f64, clip.y1 as f64),
        inv.apply(clip.x0 as f64, clip.y1 as f64),
    ];
    let (rx0, ry0, rx1, ry1) = (r.x0 as f64, r.y0 as f64, r.x1 as f64, r.y1 as f64);
    let mut all_in = true;
    let (mut all_lt_x, mut all_gt_x, mut all_lt_y, mut all_gt_y) = (true, true, true, true);
    for (u, v) in corners {
        if !(u.is_finite() && v.is_finite()) {
            return RectRel::Partial;
        }
        if u < rx0 || u > rx1 || v < ry0 || v > ry1 {
            all_in = false;
        }
        if u >= rx0 {
            all_lt_x = false;
        }
        if u <= rx1 {
            all_gt_x = false;
        }
        if v >= ry0 {
            all_lt_y = false;
        }
        if v <= ry1 {
            all_gt_y = false;
        }
    }
    if all_in {
        RectRel::Covers
    } else if all_lt_x || all_gt_x || all_lt_y || all_gt_y {
        RectRel::Disjoint
    } else {
        RectRel::Partial
    }
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn paint_leaf(
    list: &DisplayList,
    item: &Item,
    m: &Matrix,
    inv: Option<&Matrix>,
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
    masks: &mut transparency::MaskCache,
) {
    match item {
        Item::Fill {
            path,
            even_odd,
            color,
            alpha,
            bbox,
        } => {
            if clip.is_empty() {
                return;
            }
            if let Some(pv) = page_view {
                if !bbox.intersects(pv) {
                    return;
                }
            } else if !bbox.transform(m).expand(1.0).intersects(view) {
                return;
            }
            let a = (alpha * 255.0) as u32;
            if a == 0 {
                return;
            }
            // Fast path: axis-aligned or rotated rectangle covering the entire active clip box
            // skips flattening and rasterization.
            let mut covers_clip = false;
            if let Some(r) = axis_rect(list.path(*path).iter(), m) {
                if r.x0 <= clip.x0 as f32
                    && r.y0 <= clip.y0 as f32
                    && r.x1 >= clip.x1 as f32
                    && r.y1 >= clip.y1 as f32
                {
                    covers_clip = true;
                }
            } else if let (Some(im), Some(lr)) =
                (inv, axis_rect(list.path(*path).iter(), &Matrix::IDENTITY))
            {
                match local_rect_vs_clip(&lr, im, clip) {
                    RectRel::Covers => covers_clip = true,
                    RectRel::Disjoint => return,
                    RectRel::Partial => {}
                }
            }
            if covers_clip {
                const ONES: [u8; 256] = [255u8; 256];
                let mask = clip.mask.as_deref();
                for y in clip.y0..clip.y1 {
                    let mut x = clip.x0;
                    while x < clip.x1 {
                        let chunk = (clip.x1 - x).min(ONES.len() as u32);
                        pix.blend_span(y, x, &ONES[..chunk as usize], *color, a, mask);
                        x += chunk;
                    }
                }
                return;
            }
            super::geom::stream_fill_edges(
                list.path(*path).iter(),
                m,
                pix.width as f32,
                pix.height as f32,
                |p0, p1| ras.line(p0, p1),
            );
            ras.render(*even_odd, |y, x, c| blend(pix, clip, y, x, c, *color, a));
        }
        Item::Stroke {
            path,
            style,
            color,
            alpha,
            bbox,
        } => {
            if clip.is_empty() {
                return;
            }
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
            if let (Some(im), Some(lr)) =
                (inv, axis_rect(list.path(*path).iter(), &Matrix::IDENTITY))
            {
                let sc = (scale as f64).max(1e-30);
                let hw_local = (style.width as f64 * 0.5).max(0.5 / sc) + 2.0 / sc;
                if (lr.x1 as f64 - lr.x0 as f64) > 2.0 * hw_local
                    && (lr.y1 as f64 - lr.y0 as f64) > 2.0 * hw_local
                {
                    let inner = BBox {
                        x0: (lr.x0 as f64 + hw_local) as f32,
                        y0: (lr.y0 as f64 + hw_local) as f32,
                        x1: (lr.x1 as f64 - hw_local) as f32,
                        y1: (lr.y1 as f64 - hw_local) as f32,
                    };
                    if local_rect_vs_clip(&inner, im, clip) == RectRel::Covers {
                        return;
                    }
                }
            }
            lines.clear();
            flatten(list.path(*path).iter(), m, lines);
            let mut use_dash = false;
            let mut dash_alpha = 1.0f32;
            if !style.dash.is_empty() {
                pattern.clear();
                pattern.extend(style.dash.iter().map(|d| d * scale));
                use_dash =
                    stroke::dash(lines, pattern, style.dash_phase * scale, dashed);
                if !use_dash {
                    if let Some(duty) = stroke::dash_duty(pattern, style.cap, hw) {
                        dash_alpha = duty;
                    }
                }
            }
            let params = StrokeParams {
                half_width: hw,
                cap: style.cap,
                join: style.join,
                miter_limit: style.miter_limit,
            };
            // Línea más fina que un píxel: se atenúa en vez de engordarla.
            let thin = if dev_w > 0.0 && dev_w < 1.0 {
                dev_w.max(0.35)
            } else {
                1.0
            };
            let a = (alpha * thin * dash_alpha * 255.0 + 0.5) as u32;
            if a == 0 {
                return;
            }
            stroker.stroke(if use_dash { dashed } else { lines }, &params, ras);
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
        Item::Form {
            form,
            matrix,
            bbox,
            is_group,
            alpha,
            blend,
            smask,
        } => {
            if clip.is_empty() || (*is_group && *alpha <= 0.0) {
                return;
            }
            if let Some(pv) = page_view {
                if !bbox.intersects(pv) {
                    return;
                }
            }
            let fm = matrix.then(m);
            let dev = form.bbox.transform(&fm);
            if !dev.intersects(view) {
                return;
            }
            let r = clip.intersect(&dev.expand(2.0));
            if r.is_empty() {
                return;
            }
            draw_form(
                pix,
                form,
                &fm,
                m,
                *is_group,
                *alpha,
                *blend,
                smask.as_ref(),
                &r,
                clip,
                masks,
            );
        }
        _ => {}
    }
}

/// Pinta `list` en `pix`. `m` lleva de coordenadas de página a píxeles de `pix`
/// (para un mosaico basta con añadir la traslación al origen del mosaico).
pub fn paint(list: &DisplayList, m: &Matrix, base: &mut Pixmap) {
    let full = Clip {
        x0: 0,
        y0: 0,
        x1: base.width,
        y1: base.height,
        mask: None,
    };
    paint_with_clip(list, m, base, full);
}

/// Paints `list` into `base` restricted to the pixel rectangle `[x0, y0, x1, y1]`.
pub(crate) fn paint_in_rect(list: &DisplayList, m: &Matrix, base: &mut Pixmap, rect: [u32; 4]) {
    let full = Clip {
        x0: rect[0].min(base.width),
        y0: rect[1].min(base.height),
        x1: rect[2].min(base.width),
        y1: rect[3].min(base.height),
        mask: None,
    };
    if full.is_empty() {
        return;
    }
    paint_with_clip(list, m, base, full);
}

fn paint_with_clip(list: &DisplayList, m: &Matrix, base: &mut Pixmap, full: Clip) {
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
    let index = list.spatial_index();
    let mut masks = transparency::MaskCache::default();

    let mut cur_clip = full.clone();
    let mut cur_view = cur_clip.bbox();
    let mut cur_page_view = inv.map(|im| cur_view.expand(3.0).transform(&im));

    // Deferred opaque full-clip fill optimization: collapses consecutive
    // `IntersectClip + FullOpaqueFill` chains so interior pixels are written once
    // instead of being overwritten on every clip step.
    let mut pending_fill: Option<([u8; 3], bool)> = None; // (color, solid_only)
    let mut edge_pixels: Vec<u32> = Vec::new();
    let mut edges_valid = false;
    // Per-row active nonzero X span [x0, x1) for incremental mask intersection
    // (avoids scanning untouched interior pixels across long clip chains).
    let mut row_spans: Vec<(u16, u16)> = Vec::new();
    let mut spans_valid = false;

    macro_rules! flush_pending_fill {
        () => {
            if let Some((col, solid_only)) = pending_fill.take() {
                if !cur_clip.is_empty() {
                    let pix: &mut Pixmap = match s.layers.last_mut() {
                        Some(l) => &mut l.pix,
                        None => &mut *base,
                    };
                    let solid = [col[0], col[1], col[2], 255];
                    match cur_clip.mask.as_deref() {
                        None => {
                            for y in cur_clip.y0..cur_clip.y1 {
                                let row = (y * w) as usize;
                                for x in cur_clip.x0..cur_clip.x1 {
                                    let o = (row + x as usize) * 4;
                                    pix.data[o..o + 4].copy_from_slice(&solid);
                                }
                            }
                        }
                        Some(mask) => {
                            if solid_only {
                                for y in cur_clip.y0..cur_clip.y1 {
                                    let row = (y * w) as usize;
                                    for x in cur_clip.x0..cur_clip.x1 {
                                        let oi = row + x as usize;
                                        if mask.data[oi] == 255 {
                                            pix.data[oi * 4..oi * 4 + 4].copy_from_slice(&solid);
                                        }
                                    }
                                }
                            } else {
                                const ONES: [u8; 256] = [255u8; 256];
                                for y in cur_clip.y0..cur_clip.y1 {
                                    let mut x = cur_clip.x0;
                                    while x < cur_clip.x1 {
                                        let chunk = (cur_clip.x1 - x).min(ONES.len() as u32);
                                        pix.blend_span(y, x, &ONES[..chunk as usize], col, 255, Some(mask));
                                        x += chunk;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        };
    }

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
                flush_pending_fill!();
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
                                inv.as_ref(),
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
                                &mut masks,
                            );
                        }
                    }
                    QueryResult::Slice(slice) => {
                        for &ii in slice {
                            paint_leaf(
                                list,
                                &items[ii as usize],
                                m,
                                inv.as_ref(),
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
                                &mut masks,
                            );
                        }
                    }
                    QueryResult::Collected => {
                        for &ii in &s.candidates {
                            paint_leaf(
                                list,
                                &items[ii as usize],
                                m,
                                inv.as_ref(),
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
                                &mut masks,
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
                flush_pending_fill!();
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
                flush_pending_fill!();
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
                flush_pending_fill!();
                edges_valid = false;
                spans_valid = false;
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
                if let (Some(im), Some(lr)) =
                    (inv, axis_rect(list.path(*path).iter(), &Matrix::IDENTITY))
                {
                    match local_rect_vs_clip(&lr, &im, &cur_clip) {
                        RectRel::Covers => {
                            s.clips.push(cur_clip.clone());
                            idx += 1;
                            continue;
                        }
                        RectRel::Disjoint => {
                            if let Some(pop) = index.and_then(|ix| ix.find_pop(idx as u32)) {
                                idx = pop as usize + 1;
                                continue;
                            }
                            skip = 1;
                            idx += 1;
                            continue;
                        }
                        RectRel::Partial => {}
                    }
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
                let (mut nx0, mut ny0, mut nx1, mut ny1) = (bounds.x1, bounds.y1, bounds.x0, bounds.y0);
                s.ras.render(*even_odd, |y, x, c| {
                    if y < bounds.y0 || y >= bounds.y1 {
                        return;
                    }
                    let sx = x.max(bounds.x0);
                    let ex = (x + c.len() as u32).min(bounds.x1);
                    if sx >= ex {
                        return;
                    }
                    let src_c = &c[(sx - x) as usize..(ex - x) as usize];
                    let o = (y * w + sx) as usize;
                    let dst = &mut new.data[o..o + src_c.len()];
                    let mut row_any = false;
                    match parent {
                        Some(p) => {
                            let src = &p.data[o..o + src_c.len()];
                            for i in 0..src_c.len() {
                                let v = ((src_c[i] as u32 * src[i] as u32 + 127) / 255) as u8;
                                dst[i] = v;
                                if v != 0 {
                                    let px = sx + i as u32;
                                    nx0 = nx0.min(px);
                                    nx1 = nx1.max(px + 1);
                                    row_any = true;
                                }
                            }
                        }
                        None => {
                            for i in 0..src_c.len() {
                                let v = src_c[i];
                                dst[i] = v;
                                if v != 0 {
                                    let px = sx + i as u32;
                                    nx0 = nx0.min(px);
                                    nx1 = nx1.max(px + 1);
                                    row_any = true;
                                }
                            }
                        }
                    }
                    if row_any {
                        ny0 = ny0.min(y);
                        ny1 = ny1.max(y + 1);
                    }
                });
                if nx0 >= nx1 || ny0 >= ny1 {
                    if let Some(pop) = index.and_then(|ix| ix.find_pop(idx as u32)) {
                        idx = pop as usize + 1;
                        continue;
                    }
                    skip = 1;
                    idx += 1;
                    continue;
                }
                bounds.x0 = nx0;
                bounds.y0 = ny0;
                bounds.x1 = nx1;
                bounds.y1 = ny1;
                bounds.mask = Some(Arc::new(new));
                cur_view = bounds.bbox();
                cur_page_view = inv.map(|im| cur_view.expand(3.0).transform(&im));
                cur_clip = bounds.clone();
                s.clips.push(bounds);
            }
            Item::IntersectClip {
                path,
                even_odd,
                bbox,
            } => {
                if cur_clip.is_empty() {
                    idx += 1;
                    continue;
                }
                let dev = bbox.transform(m);
                if !dev.intersects(&cur_view) {
                    flush_pending_fill!();
                    edges_valid = false;
                    spans_valid = false;
                    if let Some(top) = s.clips.last_mut() {
                        top.x1 = top.x0;
                        top.y1 = top.y0;
                        top.mask = None;
                        cur_clip = top.clone();
                    } else {
                        cur_clip.x1 = cur_clip.x0;
                        cur_clip.y1 = cur_clip.y0;
                        cur_clip.mask = None;
                    }
                    cur_view = cur_clip.bbox();
                    cur_page_view = inv.map(|im| cur_view.expand(3.0).transform(&im));
                    idx += 1;
                    continue;
                }
                if let Some(r) = axis_rect(list.path(*path).iter(), m) {
                    let c = cur_clip.intersect(&r);
                    if c.x0 == cur_clip.x0 && c.y0 == cur_clip.y0 && c.x1 == cur_clip.x1 && c.y1 == cur_clip.y1 {
                        idx += 1;
                        continue;
                    }
                    flush_pending_fill!();
                    edges_valid = false;
                    spans_valid = false;
                    if let Some(top) = s.clips.last_mut() {
                        top.x0 = c.x0;
                        top.y0 = c.y0;
                        top.x1 = c.x1;
                        top.y1 = c.y1;
                        if top.is_empty() {
                            top.mask = None;
                        }
                        cur_clip = top.clone();
                    } else {
                        cur_clip = c;
                    }
                    cur_view = cur_clip.bbox();
                    cur_page_view = inv.map(|im| cur_view.expand(3.0).transform(&im));
                    idx += 1;
                    continue;
                }
                if let (Some(im), Some(lr)) =
                    (inv, axis_rect(list.path(*path).iter(), &Matrix::IDENTITY))
                {
                    match local_rect_vs_clip(&lr, &im, &cur_clip) {
                        RectRel::Covers => {
                            idx += 1;
                            continue;
                        }
                        RectRel::Disjoint => {
                            flush_pending_fill!();
                            edges_valid = false;
                            if let Some(top) = s.clips.last_mut() {
                                top.x1 = top.x0;
                                top.y1 = top.y0;
                                top.mask = None;
                                cur_clip = top.clone();
                            } else {
                                cur_clip.x1 = cur_clip.x0;
                                cur_clip.y1 = cur_clip.y0;
                                cur_clip.mask = None;
                            }
                            cur_view = cur_clip.bbox();
                            cur_page_view = inv.map(|im| cur_view.expand(3.0).transform(&im));
                            idx += 1;
                            continue;
                        }
                        RectRel::Partial => {}
                    }
                }
                // Fast analytic circle intersection: skips Bezier flattening and polygon
                // rasterization completely, and only touches newly-clipped boundary pixels.
                if let Some((cx, cy, rad)) = as_circle(list.path(*path).iter(), m) {
                    let (fx0, fy0, fx1, fy1) = (
                        cur_clip.x0 as f32,
                        cur_clip.y0 as f32,
                        cur_clip.x1 as f32,
                        cur_clip.y1 as f32,
                    );
                    // Farthest corner distance squared: if strictly inside circle, clip is a 5ns no-op!
                    let dx_far = (cx - fx0).abs().max((cx - fx1).abs());
                    let dy_far = (cy - fy0).abs().max((cy - fy1).abs());
                    let r_in = (rad - 1.5).max(0.0);
                    if dx_far * dx_far + dy_far * dy_far <= r_in * r_in {
                        idx += 1;
                        continue;
                    }
                    // Nearest point distance squared: if strictly outside circle, collapse clip to empty!
                    let dx_near = if cx < fx0 { fx0 - cx } else if cx > fx1 { cx - fx1 } else { 0.0 };
                    let dy_near = if cy < fy0 { fy0 - cy } else if cy > fy1 { cy - fy1 } else { 0.0 };
                    let r_out = rad + 1.5;
                    if dx_near * dx_near + dy_near * dy_near >= r_out * r_out {
                        flush_pending_fill!();
                        edges_valid = false;
                        if let Some(top) = s.clips.last_mut() {
                            top.x1 = top.x0;
                            top.y1 = top.y0;
                            top.mask = None;
                            cur_clip = top.clone();
                        } else {
                            cur_clip.x1 = cur_clip.x0;
                            cur_clip.y1 = cur_clip.y0;
                            cur_clip.mask = None;
                        }
                        cur_view = cur_clip.bbox();
                        cur_page_view = inv.map(|im| cur_view.expand(3.0).transform(&im));
                        idx += 1;
                        continue;
                    }
                    // Partial circle intersection: commit pending_fill on current AA edge pixels first,
                    // then update mask analytically, committing pending_fill only where mask drops from 255.
                    let pix: &mut Pixmap = match s.layers.last_mut() {
                        Some(l) => &mut l.pix,
                        None => &mut *base,
                    };
                    if let Some((col, solid_only)) = pending_fill {
                        if !solid_only {
                            if let Some(mask) = cur_clip.mask.as_deref() {
                                if edges_valid {
                                    for &oi in &edge_pixels {
                                        let mv = mask.data[oi as usize] as u32;
                                        if mv > 0 && mv < 255 {
                                            let p = &mut pix.data[oi as usize * 4..oi as usize * 4 + 4];
                                            let ia = 255 - mv;
                                            p[0] = (((col[0] as u32 * mv + p[0] as u32 * ia) + 128) * 257 >> 16) as u8;
                                            p[1] = (((col[1] as u32 * mv + p[1] as u32 * ia) + 128) * 257 >> 16) as u8;
                                            p[2] = (((col[2] as u32 * mv + p[2] as u32 * ia) + 128) * 257 >> 16) as u8;
                                            if p[3] != 255 {
                                                p[3] = (((255 * mv + p[3] as u32 * ia) + 128) * 257 >> 16) as u8;
                                            }
                                        }
                                    }
                                } else {
                                    for y in cur_clip.y0..cur_clip.y1 {
                                        let row = (y * w) as usize;
                                        for x in cur_clip.x0..cur_clip.x1 {
                                            let oi = row + x as usize;
                                            let mv = mask.data[oi] as u32;
                                            if mv > 0 && mv < 255 {
                                                let p = &mut pix.data[oi * 4..oi * 4 + 4];
                                                let ia = 255 - mv;
                                                p[0] = (((col[0] as u32 * mv + p[0] as u32 * ia) + 128) * 257 >> 16) as u8;
                                                p[1] = (((col[1] as u32 * mv + p[1] as u32 * ia) + 128) * 257 >> 16) as u8;
                                                p[2] = (((col[2] as u32 * mv + p[2] as u32 * ia) + 128) * 257 >> 16) as u8;
                                                if p[3] != 255 {
                                                    p[3] = (((255 * mv + p[3] as u32 * ia) + 128) * 257 >> 16) as u8;
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        pending_fill = Some((col, true));
                    }
                    let pend_solid = pending_fill.map(|(c, _)| [c[0], c[1], c[2], 255]);
                    let (bx0, by0, bx1, by1) = (cur_clip.x0, cur_clip.y0, cur_clip.x1, cur_clip.y1);
                    cur_clip.mask = None;
                    if let Some(top) = s.clips.last_mut() {
                        let fresh_mask = top.mask.is_none();
                        if fresh_mask {
                            let mut nm = Mask::new(w, h, 0);
                            for y in by0..by1 {
                                let row = (y * w) as usize;
                                nm.data[row + bx0 as usize..row + bx1 as usize].fill(255);
                            }
                            top.mask = Some(Arc::new(nm));
                            spans_valid = false;
                            edges_valid = false;
                        }
                        let mask = Arc::make_mut(top.mask.as_mut().unwrap());
                        if !spans_valid {
                            row_spans.resize(h as usize, (0, 0));
                            if fresh_mask {
                                for y in 0..h {
                                    row_spans[y as usize] = if y >= by0 && y < by1 {
                                        (bx0 as u16, bx1 as u16)
                                    } else {
                                        (0, 0)
                                    };
                                }
                            } else {
                                for y in 0..h {
                                    if y < by0 || y >= by1 {
                                        row_spans[y as usize] = (0, 0);
                                        continue;
                                    }
                                    let row = (y * w) as usize;
                                    let sl = &mask.data[row + bx0 as usize..row + bx1 as usize];
                                    if let Some(f) = sl.iter().position(|&v| v != 0) {
                                        let l = sl.iter().rposition(|&v| v != 0).unwrap();
                                        row_spans[y as usize] =
                                            ((bx0 + f as u32) as u16, (bx0 + l as u32 + 1) as u16);
                                    } else {
                                        row_spans[y as usize] = (0, 0);
                                    }
                                }
                            }
                            spans_valid = true;
                        }
                        if !edges_valid {
                            edge_pixels.clear();
                            if !fresh_mask {
                                for y in by0..by1 {
                                    let (sx0, sx1) = row_spans[y as usize];
                                    if sx0 >= sx1 {
                                        continue;
                                    }
                                    let row = (y * w) as usize;
                                    for x in sx0 as u32..sx1 as u32 {
                                        let v = mask.data[row + x as usize];
                                        if v > 0 && v < 255 {
                                            edge_pixels.push((row + x as usize) as u32);
                                        }
                                    }
                                }
                            }
                            edges_valid = true;
                        }
                        let r_in_sq = (rad - 0.75).max(0.0).powi(2);
                        let r_out_sq = (rad + 0.75).powi(2);
                        let (mut nx0, mut ny0, mut nx1, mut ny1) = (bx1, by1, bx0, by0);
                        let mut any_edge_dropped = false;
                        for y in by0..by1 {
                            let (rs0_u, rs1_u) = row_spans[y as usize];
                            if rs0_u >= rs1_u {
                                continue;
                            }
                            let (rs0, rs1) = (rs0_u as u32, rs1_u as u32);
                            let dy = (y as f32 + 0.5) - cy;
                            let dy2 = dy * dy;
                            let row = (y * w) as usize;
                            // Zero-sqrt fast check: if both endpoints of the active row span lie
                            // strictly inside `r_in`, the entire span is strictly inside the circle.
                            if dy2 < r_in_sq {
                                let dxl = (rs0 as f32 + 0.5) - cx;
                                let dxr = (rs1 as f32 - 0.5) - cx;
                                if dxl * dxl + dy2 <= r_in_sq && dxr * dxr + dy2 <= r_in_sq {
                                    nx0 = nx0.min(rs0);
                                    nx1 = nx1.max(rs1);
                                    ny0 = ny0.min(y);
                                    ny1 = ny1.max(y + 1);
                                    continue;
                                }
                            }
                            if dy2 >= r_out_sq {
                                if let Some(sc) = pend_solid {
                                    for x in rs0..rs1 {
                                        let oi = row + x as usize;
                                        let old = mask.data[oi];
                                        if old != 0 {
                                            if old == 255 {
                                                pix.data[oi * 4..oi * 4 + 4].copy_from_slice(&sc);
                                            } else {
                                                any_edge_dropped = true;
                                            }
                                            mask.data[oi] = 0;
                                        }
                                    }
                                } else {
                                    mask.data[row + rs0 as usize..row + rs1 as usize].fill(0);
                                    any_edge_dropped = true;
                                }
                                row_spans[y as usize] = (0, 0);
                                continue;
                            }
                            let dx_out = (r_out_sq - dy2).sqrt();
                            let out_l = ((cx - dx_out).floor().max(0.0) as u32).clamp(rs0, rs1);
                            let out_r = ((cx + dx_out).ceil().max(0.0) as u32).clamp(rs0, rs1);
                            if out_l >= out_r {
                                if let Some(sc) = pend_solid {
                                    for x in rs0..rs1 {
                                        let oi = row + x as usize;
                                        let old = mask.data[oi];
                                        if old != 0 {
                                            if old == 255 {
                                                pix.data[oi * 4..oi * 4 + 4].copy_from_slice(&sc);
                                            } else {
                                                any_edge_dropped = true;
                                            }
                                            mask.data[oi] = 0;
                                        }
                                    }
                                } else {
                                    mask.data[row + rs0 as usize..row + rs1 as usize].fill(0);
                                    any_edge_dropped = true;
                                }
                                row_spans[y as usize] = (0, 0);
                                continue;
                            }
                            let (in_l, in_r) = if dy2 < r_in_sq {
                                let dx_in = (r_in_sq - dy2).sqrt();
                                (
                                    ((cx - dx_in).ceil().max(0.0) as u32).clamp(out_l, out_r),
                                    ((cx + dx_in).floor().max(0.0) as u32).clamp(out_l, out_r),
                                )
                            } else {
                                (out_r, out_l)
                            };
                            // Fast path: entire active row span [rs0..rs1) is strictly inside circle!
                            if rs0 >= in_l && rs1 <= in_r {
                                nx0 = nx0.min(rs0);
                                nx1 = nx1.max(rs1);
                                ny0 = ny0.min(y);
                                ny1 = ny1.max(y + 1);
                                continue;
                            }
                            // Zero left exterior [rs0..out_l)
                            if rs0 < out_l {
                                if let Some(sc) = pend_solid {
                                    for x in rs0..out_l {
                                        let oi = row + x as usize;
                                        let old = mask.data[oi];
                                        if old != 0 {
                                            if old == 255 {
                                                pix.data[oi * 4..oi * 4 + 4].copy_from_slice(&sc);
                                            } else {
                                                any_edge_dropped = true;
                                            }
                                            mask.data[oi] = 0;
                                        }
                                    }
                                } else {
                                    mask.data[row + rs0 as usize..row + out_l as usize].fill(0);
                                    any_edge_dropped = true;
                                }
                            }
                            // Zero right exterior [out_r..rs1)
                            if out_r < rs1 {
                                if let Some(sc) = pend_solid {
                                    for x in out_r..rs1 {
                                        let oi = row + x as usize;
                                        let old = mask.data[oi];
                                        if old != 0 {
                                            if old == 255 {
                                                pix.data[oi * 4..oi * 4 + 4].copy_from_slice(&sc);
                                            } else {
                                                any_edge_dropped = true;
                                            }
                                            mask.data[oi] = 0;
                                        }
                                    }
                                } else {
                                    mask.data[row + out_r as usize..row + rs1 as usize].fill(0);
                                    any_edge_dropped = true;
                                }
                            }
                            let mut do_aa_range = |xs: u32, xe: u32| {
                                for x in xs..xe {
                                    let oi = row + x as usize;
                                    let old = mask.data[oi];
                                    if old == 0 {
                                        continue;
                                    }
                                    let dx = (x as f32 + 0.5) - cx;
                                    let dist = (dx * dx + dy2).sqrt();
                                    let cov = ((rad + 0.5 - dist).clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
                                    let v = if cov >= 255 {
                                        old
                                    } else if cov == 0 {
                                        0
                                    } else {
                                        ((old as u32 * cov + 128) * 257 >> 16) as u8
                                    };
                                    if old == 255 && v < 255 {
                                        if let Some(sc) = pend_solid {
                                            pix.data[oi * 4..oi * 4 + 4].copy_from_slice(&sc);
                                        }
                                        if v > 0 {
                                            edge_pixels.push(oi as u32);
                                        }
                                    } else if old < 255 && v == 0 {
                                        any_edge_dropped = true;
                                    }
                                    mask.data[oi] = v;
                                }
                            };
                            if in_l < in_r {
                                do_aa_range(out_l, in_l);
                                do_aa_range(in_r, out_r);
                            } else {
                                do_aa_range(out_l, out_r);
                            }
                            // Tighten row_spans[y] from the outer ends only (O(1) amortized!).
                            let mut nl = out_l;
                            let mut nr = out_r;
                            while nl < nr && mask.data[row + nl as usize] == 0 {
                                nl += 1;
                            }
                            while nr > nl && mask.data[row + (nr - 1) as usize] == 0 {
                                nr -= 1;
                            }
                            if nl < nr {
                                row_spans[y as usize] = (nl as u16, nr as u16);
                                nx0 = nx0.min(nl);
                                nx1 = nx1.max(nr);
                                ny0 = ny0.min(y);
                                ny1 = ny1.max(y + 1);
                            } else {
                                row_spans[y as usize] = (0, 0);
                            }
                        }
                        if any_edge_dropped {
                            edge_pixels.retain(|&oi| {
                                let v = mask.data[oi as usize];
                                v > 0 && v < 255
                            });
                        }
                        if nx0 >= nx1 || ny0 >= ny1 {
                            top.x1 = top.x0;
                            top.y1 = top.y0;
                            top.mask = None;
                            pending_fill = None;
                            edges_valid = false;
                            spans_valid = false;
                        } else {
                            top.x0 = nx0;
                            top.y0 = ny0;
                            top.x1 = nx1;
                            top.y1 = ny1;
                        }
                        cur_clip = top.clone();
                    }
                    cur_view = cur_clip.bbox();
                    cur_page_view = inv.map(|im| cur_view.expand(3.0).transform(&im));
                    idx += 1;
                    continue;
                }
                flush_pending_fill!();
                edges_valid = false;
                spans_valid = false;
                let bounds = cur_clip.intersect(&dev.expand(1.0));
                if bounds.is_empty() {
                    if let Some(top) = s.clips.last_mut() {
                        top.x1 = top.x0;
                        top.y1 = top.y0;
                        top.mask = None;
                        cur_clip = top.clone();
                    } else {
                        cur_clip.x1 = cur_clip.x0;
                        cur_clip.y1 = cur_clip.y0;
                        cur_clip.mask = None;
                    }
                    cur_view = cur_clip.bbox();
                    cur_page_view = inv.map(|im| cur_view.expand(3.0).transform(&im));
                    idx += 1;
                    continue;
                }
                // Release our local Arc clone so Arc::make_mut mutates the top clip mask
                // strictly in place with zero allocations across arbitrary clip chains.
                cur_clip.mask = None;
                let need = (w as usize) * (h as usize);
                if s.clip_tmp.len() < need {
                    s.clip_tmp.resize(need, 0);
                }
                for y in bounds.y0..bounds.y1 {
                    let row = (y * w) as usize;
                    s.clip_tmp[row + bounds.x0 as usize..row + bounds.x1 as usize].fill(0);
                }
                s.lines.clear();
                flatten(list.path(*path).iter(), m, &mut s.lines);
                for (pts, _) in s.lines.iter() {
                    if pts.len() > 1 {
                        s.ras.add_polygon(pts);
                    }
                }
                s.ras.render(*even_odd, |y, x, c| {
                    if y < bounds.y0 || y >= bounds.y1 {
                        return;
                    }
                    let sx = x.max(bounds.x0);
                    let ex = (x + c.len() as u32).min(bounds.x1);
                    if sx >= ex {
                        return;
                    }
                    let o = (y * w + sx) as usize;
                    s.clip_tmp[o..o + (ex - sx) as usize]
                        .copy_from_slice(&c[(sx - x) as usize..(ex - x) as usize]);
                });
                let (mut nx0, mut ny0, mut nx1, mut ny1) = (bounds.x1, bounds.y1, bounds.x0, bounds.y0);
                if let Some(top) = s.clips.last_mut() {
                    if let Some(arc_mask) = top.mask.as_mut() {
                        let mask = Arc::make_mut(arc_mask);
                        for y in bounds.y0..bounds.y1 {
                            let row = (y * w) as usize;
                            let mut row_any = false;
                            for x in bounds.x0..bounds.x1 {
                                let o = row + x as usize;
                                let v = ((mask.data[o] as u32 * s.clip_tmp[o] as u32 + 127) / 255) as u8;
                                mask.data[o] = v;
                                if v != 0 {
                                    nx0 = nx0.min(x);
                                    nx1 = nx1.max(x + 1);
                                    row_any = true;
                                }
                            }
                            if row_any {
                                ny0 = ny0.min(y);
                                ny1 = ny1.max(y + 1);
                            }
                        }
                    } else {
                        let mut new = Mask::new(w, h, 0);
                        for y in bounds.y0..bounds.y1 {
                            let row = (y * w) as usize;
                            let mut row_any = false;
                            for x in bounds.x0..bounds.x1 {
                                let o = row + x as usize;
                                let v = s.clip_tmp[o];
                                new.data[o] = v;
                                if v != 0 {
                                    nx0 = nx0.min(x);
                                    nx1 = nx1.max(x + 1);
                                    row_any = true;
                                }
                            }
                            if row_any {
                                ny0 = ny0.min(y);
                                ny1 = ny1.max(y + 1);
                            }
                        }
                        top.mask = Some(Arc::new(new));
                    }
                    if nx0 >= nx1 || ny0 >= ny1 {
                        top.x1 = top.x0;
                        top.y1 = top.y0;
                        top.mask = None;
                    } else {
                        top.x0 = nx0;
                        top.y0 = ny0;
                        top.x1 = nx1;
                        top.y1 = ny1;
                    }
                    cur_clip = top.clone();
                }
                cur_view = cur_clip.bbox();
                cur_page_view = inv.map(|im| cur_view.expand(3.0).transform(&im));
            }
            Item::PopClip => {
                flush_pending_fill!();
                edges_valid = false;
                spans_valid = false;
                s.clips.pop();
                cur_clip = s.clips.last().unwrap_or(&full).clone();
                cur_view = cur_clip.bbox();
                cur_page_view = inv.map(|im| cur_view.expand(3.0).transform(&im));
            }
            Item::Fill {
                path,
                color,
                alpha,
                bbox,
                ..
            } if *alpha >= 1.0 && !cur_clip.is_empty() && {
                let covers = if let Some(r) = axis_rect(list.path(*path).iter(), m) {
                    r.x0 <= cur_clip.x0 as f32
                        && r.y0 <= cur_clip.y0 as f32
                        && r.x1 >= cur_clip.x1 as f32
                        && r.y1 >= cur_clip.y1 as f32
                } else if let (Some(im), Some(lr)) =
                    (inv, axis_rect(list.path(*path).iter(), &Matrix::IDENTITY))
                {
                    local_rect_vs_clip(&lr, &im, &cur_clip) == RectRel::Covers
                } else {
                    false
                };
                covers && (cur_page_view.map_or(true, |pv| bbox.intersects(&pv)))
            } => {
                // Opaque full-clip fill: commit any previous pending fill on AA edge pixels only
                // (solid interior pixels with mask == 255 will be 100% overwritten by `*color`).
                if let Some((old_col, solid_only)) = pending_fill {
                    if !solid_only {
                        if let Some(mask) = cur_clip.mask.as_deref() {
                            let pix: &mut Pixmap = match s.layers.last_mut() {
                                Some(l) => &mut l.pix,
                                None => &mut *base,
                            };
                            if edges_valid {
                                for &oi in &edge_pixels {
                                    let mv = mask.data[oi as usize] as u32;
                                    if mv > 0 && mv < 255 {
                                        let p = &mut pix.data[oi as usize * 4..oi as usize * 4 + 4];
                                        let ia = 255 - mv;
                                        p[0] = (((old_col[0] as u32 * mv + p[0] as u32 * ia) + 128) * 257 >> 16) as u8;
                                        p[1] = (((old_col[1] as u32 * mv + p[1] as u32 * ia) + 128) * 257 >> 16) as u8;
                                        p[2] = (((old_col[2] as u32 * mv + p[2] as u32 * ia) + 128) * 257 >> 16) as u8;
                                        if p[3] != 255 {
                                            p[3] = (((255 * mv + p[3] as u32 * ia) + 128) * 257 >> 16) as u8;
                                        }
                                    }
                                }
                            } else {
                                for y in cur_clip.y0..cur_clip.y1 {
                                    let row = (y * w) as usize;
                                    for x in cur_clip.x0..cur_clip.x1 {
                                        let oi = row + x as usize;
                                        let mv = mask.data[oi] as u32;
                                        if mv > 0 && mv < 255 {
                                            let p = &mut pix.data[oi * 4..oi * 4 + 4];
                                            let ia = 255 - mv;
                                            p[0] = (((old_col[0] as u32 * mv + p[0] as u32 * ia) + 128) * 257 >> 16) as u8;
                                            p[1] = (((old_col[1] as u32 * mv + p[1] as u32 * ia) + 128) * 257 >> 16) as u8;
                                            p[2] = (((old_col[2] as u32 * mv + p[2] as u32 * ia) + 128) * 257 >> 16) as u8;
                                            if p[3] != 255 {
                                                p[3] = (((255 * mv + p[3] as u32 * ia) + 128) * 257 >> 16) as u8;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                pending_fill = Some((*color, false));
            }
            _ => {
                flush_pending_fill!();
                let pix: &mut Pixmap = match s.layers.last_mut() {
                    Some(l) => &mut l.pix,
                    None => &mut *base,
                };
                paint_leaf(
                    list,
                    item,
                    m,
                    inv.as_ref(),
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
                    &mut masks,
                );
            }
        }
        idx += 1;
    }
    flush_pending_fill!();
}

#[allow(clippy::too_many_arguments)]
fn draw_form(
    pix: &mut Pixmap,
    form: &FormDef,
    fm: &Matrix,
    parent_m: &Matrix,
    is_group: bool,
    alpha: f32,
    blend: transparency::Blend,
    smask: Option<&Arc<transparency::SoftMask>>,
    r: &Clip,
    clip: &Clip,
    masks: &mut transparency::MaskCache,
) {
    let bw = (form.bbox.x1 - form.bbox.x0) as f64;
    let bh = (form.bbox.y1 - form.bbox.y0) as f64;
    if bw <= 0.0 || bh <= 0.0 {
        return;
    }
    if form.isolated {
        let px_w = (bw * fm.a).hypot(bw * fm.b);
        let px_h = (bh * fm.c).hypot(bh * fm.d);
        // Cache isolated Form XObjects as power-of-2 premultiplied RGBA sprites
        // when they project within the sprite budget (accelerates repeated symbols and fractals).
        if px_w <= 600.0 && px_h <= 600.0 && px_w.is_finite() && px_h.is_finite() {
            let sw = (px_w.ceil().max(1.0) as u32).next_power_of_two().clamp(1, 512);
            let sh = (px_h.ceil().max(1.0) as u32).next_power_of_two().clamp(1, 512);
            let sprite = get_or_render_form_sprite(form, sw, sh);
            // Reuse full-canvas cached SoftMask across sibling form draws on the same canvas.
            let smask_arc = smask.map(|sm| masks.get(sm, parent_m, pix.width, pix.height));
            composite_sprite(
                pix,
                &sprite,
                &form.bbox,
                fm,
                alpha,
                blend,
                smask_arc.as_deref().map(|v| v.as_slice()),
                r,
                clip.mask.as_deref(),
            );
            return;
        }
    }
    if is_group || form.isolated {
        let rw = r.x1 - r.x0;
        let rh = r.y1 - r.y0;
        let shift = Matrix::translate(-(r.x0 as f64), -(r.y0 as f64));
        let mut sub = Pixmap::transparent(rw, rh);
        paint(&form.list, &fm.then(&shift), &mut sub);
        let smask_arc = smask.map(|sm| masks.get(sm, parent_m, pix.width, pix.height));
        composite_cropped(
            pix,
            &sub,
            r,
            alpha,
            blend,
            smask_arc.as_deref().map(|v| v.as_slice()),
            clip.mask.as_deref(),
        );
    } else {
        paint_with_clip(&form.list, fm, pix, clip.clone());
    }
}

fn get_or_render_form_sprite(form: &FormDef, sw: u32, sh: u32) -> Arc<Pixmap> {
    let slot = {
        let mut cache = form.sprites.lk();
        cache
            .entry((sw, sh))
            .or_insert_with(|| Arc::new(std::sync::OnceLock::new()))
            .clone()
    };
    slot.get_or_init(|| {
        if sw < 8 || sh < 8 {
            let base_w = sw.max(8);
            let base_h = sh.max(8);
            let base = get_or_render_form_sprite(form, base_w, base_h);
            return Arc::new(box_downsample_pixmap(&base, sw, sh));
        }
        let bb = form.bbox;
        let bw = (bb.x1 - bb.x0) as f64;
        let bh = (bb.y1 - bb.y0) as f64;
        let sprite_m = Matrix::translate(-bb.x0 as f64, -bb.y0 as f64)
            .then(&Matrix::scale(sw as f64 / bw, sh as f64 / bh));
        let mut pix = Pixmap::transparent(sw, sh);
        paint(&form.list, &sprite_m, &mut pix);
        Arc::new(pix)
    })
    .clone()
}

fn box_downsample_pixmap(src: &Pixmap, dw: u32, dh: u32) -> Pixmap {
    let sx = (src.width / dw).max(1);
    let sy = (src.height / dh).max(1);
    let count = (sx * sy) as u32;
    let half = count / 2;
    let mut out = Pixmap::transparent(dw, dh);
    let sw = src.width as usize;
    for y in 0..dh {
        for x in 0..dw {
            let mut sum = [0u32; 4];
            let y0 = y * sy;
            let x0 = x * sx;
            for oy in 0..sy {
                let row = (y0 + oy) as usize * sw;
                for ox in 0..sx {
                    let i = (row + (x0 + ox) as usize) * 4;
                    sum[0] += src.data[i] as u32;
                    sum[1] += src.data[i + 1] as u32;
                    sum[2] += src.data[i + 2] as u32;
                    sum[3] += src.data[i + 3] as u32;
                }
            }
            let o = (y as usize * dw as usize + x as usize) * 4;
            out.data[o] = ((sum[0] + half) / count) as u8;
            out.data[o + 1] = ((sum[1] + half) / count) as u8;
            out.data[o + 2] = ((sum[2] + half) / count) as u8;
            out.data[o + 3] = ((sum[3] + half) / count) as u8;
        }
    }
    out
}

#[inline]
fn blend_premul_pixel(d: &mut [u8], s: [f32; 4], m: f32, blend: transparency::Blend) {
    if blend == transparency::Blend::Normal {
        let k = 1.0 - s[3] / 255.0 * m;
        for c in 0..4 {
            d[c] = (s[c] * m + d[c] as f32 * k + 0.5).clamp(0.0, 255.0) as u8;
        }
        return;
    }
    let sa0 = (s[3] / 255.0).clamp(0.0, 1.0);
    if sa0 <= 0.0 {
        return;
    }
    let sa = sa0 * m;
    let ba = d[3] as f32 / 255.0;
    let cs = [0, 1, 2].map(|c| (s[c] / 255.0 / sa0).clamp(0.0, 1.0));
    let cb = if ba > 0.0 {
        [0, 1, 2].map(|c| (d[c] as f32 / 255.0 / ba).clamp(0.0, 1.0))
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

#[allow(clippy::too_many_arguments)]
fn composite_cropped(
    dst: &mut Pixmap,
    src: &Pixmap,
    r: &Clip,
    alpha: f32,
    blend: transparency::Blend,
    smask: Option<&[u8]>,
    clip_mask: Option<&Mask>,
) {
    let dw = dst.width as usize;
    let rw = (r.x1 - r.x0) as usize;
    let rh = (r.y1 - r.y0) as usize;
    let galpha = alpha.clamp(0.0, 1.0);
    for dy in 0..rh {
        let y = r.y0 as usize + dy;
        for dx in 0..rw {
            let si = dy * rw + dx;
            let s = &src.data[si * 4..si * 4 + 4];
            if s[3] == 0 {
                continue;
            }
            let x = r.x0 as usize + dx;
            let mut m = galpha;
            if let Some(mk) = smask {
                m *= mk[y * dw + x] as f32 / 255.0;
            }
            if let Some(cm) = clip_mask {
                m *= cm.data[y * dw + x] as f32 / 255.0;
            }
            if m <= 0.0 {
                continue;
            }
            let di = (y * dw + x) * 4;
            let sf = [s[0] as f32, s[1] as f32, s[2] as f32, s[3] as f32];
            blend_premul_pixel(&mut dst.data[di..di + 4], sf, m, blend);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn composite_sprite(
    dst: &mut Pixmap,
    sprite: &Pixmap,
    bbox: &BBox,
    fm: &Matrix,
    alpha: f32,
    blend: transparency::Blend,
    smask: Option<&[u8]>,
    r: &Clip,
    clip_mask: Option<&Mask>,
) {
    let Some(inv_fm) = fm.invert() else {
        return;
    };
    let (sw, sh) = (sprite.width, sprite.height);
    let bw = (bbox.x1 - bbox.x0) as f64;
    let bh = (bbox.y1 - bbox.y0) as f64;
    let sprite_m = Matrix::translate(-bbox.x0 as f64, -bbox.y0 as f64)
        .then(&Matrix::scale(sw as f64 / bw, sh as f64 / bh));
    let d2s = inv_fm.then(&sprite_m);
    let dw = dst.width as usize;
    let sw_f = sw as f64;
    let sh_f = sh as f64;
    let sw_max = (sw - 1) as f64;
    let sh_max = (sh - 1) as f64;
    let sw_u = sw as usize;
    let galpha = alpha.clamp(0.0, 1.0);
    let galpha_u8 = (galpha * 255.0 + 0.5) as u32;

    if blend == transparency::Blend::Normal && galpha_u8 > 0 {
        for dy in 0..(r.y1 - r.y0) {
            let y = r.y0 + dy;
            let y_f = y as f64 + 0.5;
            let row_dst = y as usize * dw;
            let mut u = d2s.a * (r.x0 as f64 + 0.5) + d2s.c * y_f + d2s.e;
            let mut v = d2s.b * (r.x0 as f64 + 0.5) + d2s.d * y_f + d2s.f;
            for dx in 0..(r.x1 - r.x0) {
                if u >= 0.0 && u < sw_f && v >= 0.0 && v < sh_f {
                    let x = r.x0 + dx;
                    let pi = row_dst + x as usize;
                    let mut m_u = galpha_u8;
                    if let Some(mk) = smask {
                        let mv = mk[pi] as u32;
                        if mv == 0 {
                            u += d2s.a;
                            v += d2s.b;
                            continue;
                        }
                        m_u = (m_u * mv + 128) * 257 >> 16;
                    }
                    if let Some(cm) = clip_mask {
                        let cv = cm.data[pi] as u32;
                        if cv == 0 {
                            u += d2s.a;
                            v += d2s.b;
                            continue;
                        }
                        m_u = (m_u * cv + 128) * 257 >> 16;
                    }
                    if m_u > 0 {
                        let sx = (u - 0.5).clamp(0.0, sw_max);
                        let sy = (v - 0.5).clamp(0.0, sh_max);
                        let ix0 = sx as u32;
                        let iy0 = sy as u32;
                        let ix1 = (ix0 + 1).min(sw - 1);
                        let iy1 = (iy0 + 1).min(sh - 1);
                        let fx = ((sx - ix0 as f64) * 256.0 + 0.5) as u32;
                        let fy = ((sy - iy0 as f64) * 256.0 + 0.5) as u32;
                        let ifx = 256 - fx;
                        let ify = 256 - fy;
                        let w00 = ifx * ify;
                        let w10 = fx * ify;
                        let w01 = ifx * fy;
                        let w11 = fx * fy;
                        let i00 = (iy0 as usize * sw_u + ix0 as usize) * 4;
                        let i10 = (iy0 as usize * sw_u + ix1 as usize) * 4;
                        let i01 = (iy1 as usize * sw_u + ix0 as usize) * 4;
                        let i11 = (iy1 as usize * sw_u + ix1 as usize) * 4;
                        let sd = &sprite.data;
                        let sa = (sd[i00 + 3] as u32 * w00
                            + sd[i10 + 3] as u32 * w10
                            + sd[i01 + 3] as u32 * w01
                            + sd[i11 + 3] as u32 * w11
                            + 32_768)
                            >> 16;
                        if sa > 0 {
                            let sr = (sd[i00] as u32 * w00
                                + sd[i10] as u32 * w10
                                + sd[i01] as u32 * w01
                                + sd[i11] as u32 * w11
                                + 32_768)
                                >> 16;
                            let sg = (sd[i00 + 1] as u32 * w00
                                + sd[i10 + 1] as u32 * w10
                                + sd[i01 + 1] as u32 * w01
                                + sd[i11 + 1] as u32 * w11
                                + 32_768)
                                >> 16;
                            let sb = (sd[i00 + 2] as u32 * w00
                                + sd[i10 + 2] as u32 * w10
                                + sd[i01 + 2] as u32 * w01
                                + sd[i11 + 2] as u32 * w11
                                + 32_768)
                                >> 16;
                            let (sr, sg, sb, sa) = if m_u < 255 {
                                (
                                    (sr * m_u + 128) * 257 >> 16,
                                    (sg * m_u + 128) * 257 >> 16,
                                    (sb * m_u + 128) * 257 >> 16,
                                    (sa * m_u + 128) * 257 >> 16,
                                )
                            } else {
                                (sr, sg, sb, sa)
                            };
                            let ia = 255 - sa;
                            let d = &mut dst.data[pi * 4..pi * 4 + 4];
                            d[0] = (sr + ((d[0] as u32 * ia + 128) * 257 >> 16)).min(255) as u8;
                            d[1] = (sg + ((d[1] as u32 * ia + 128) * 257 >> 16)).min(255) as u8;
                            d[2] = (sb + ((d[2] as u32 * ia + 128) * 257 >> 16)).min(255) as u8;
                            d[3] = (sa + ((d[3] as u32 * ia + 128) * 257 >> 16)).min(255) as u8;
                        }
                    }
                }
                u += d2s.a;
                v += d2s.b;
            }
        }
        return;
    }

    for dy in 0..(r.y1 - r.y0) {
        let y = r.y0 + dy;
        let y_f = y as f64 + 0.5;
        let row_dst = y as usize * dw;
        let mut u = d2s.a * (r.x0 as f64 + 0.5) + d2s.c * y_f + d2s.e;
        let mut v = d2s.b * (r.x0 as f64 + 0.5) + d2s.d * y_f + d2s.f;
        for dx in 0..(r.x1 - r.x0) {
            if u >= 0.0 && u < sw_f && v >= 0.0 && v < sh_f {
                let x = r.x0 + dx;
                let mut m = galpha;
                if let Some(mk) = smask {
                    let mv = mk[row_dst + x as usize];
                    if mv == 0 {
                        u += d2s.a;
                        v += d2s.b;
                        continue;
                    }
                    m *= mv as f32 / 255.0;
                }
                if let Some(cm) = clip_mask {
                    let cv = cm.data[row_dst + x as usize];
                    if cv == 0 {
                        u += d2s.a;
                        v += d2s.b;
                        continue;
                    }
                    m *= cv as f32 / 255.0;
                }
                if m > 0.0 {
                    let sx = (u - 0.5).clamp(0.0, sw_max);
                    let sy = (v - 0.5).clamp(0.0, sh_max);
                    let ix0 = sx as u32;
                    let iy0 = sy as u32;
                    let ix1 = (ix0 + 1).min(sw - 1);
                    let iy1 = (iy0 + 1).min(sh - 1);
                    let fx = (sx - ix0 as f64) as f32;
                    let fy = (sy - iy0 as f64) as f32;
                    let w00 = (1.0 - fx) * (1.0 - fy);
                    let w10 = fx * (1.0 - fy);
                    let w01 = (1.0 - fx) * fy;
                    let w11 = fx * fy;
                    let i00 = (iy0 as usize * sw_u + ix0 as usize) * 4;
                    let i10 = (iy0 as usize * sw_u + ix1 as usize) * 4;
                    let i01 = (iy1 as usize * sw_u + ix0 as usize) * 4;
                    let i11 = (iy1 as usize * sw_u + ix1 as usize) * 4;
                    let p00 = &sprite.data[i00..i00 + 4];
                    let p10 = &sprite.data[i10..i10 + 4];
                    let p01 = &sprite.data[i01..i01 + 4];
                    let p11 = &sprite.data[i11..i11 + 4];
                    let sa = p00[3] as f32 * w00
                        + p10[3] as f32 * w10
                        + p01[3] as f32 * w01
                        + p11[3] as f32 * w11;
                    if sa > 0.5 {
                        let sf = [
                            p00[0] as f32 * w00 + p10[0] as f32 * w10 + p01[0] as f32 * w01 + p11[0] as f32 * w11,
                            p00[1] as f32 * w00 + p10[1] as f32 * w10 + p01[1] as f32 * w01 + p11[1] as f32 * w11,
                            p00[2] as f32 * w00 + p10[2] as f32 * w10 + p01[2] as f32 * w01 + p11[2] as f32 * w11,
                            sa,
                        ];
                        let di = (row_dst + x as usize) * 4;
                        blend_premul_pixel(&mut dst.data[di..di + 4], sf, m, blend);
                    }
                }
            }
            u += d2s.a;
            v += d2s.b;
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
    // Finer tiling when the page has heavy pixel-evaluated shadings improves multi-core load balance.
    let tile = if tile > 64
        && list.items.len() <= 64
        && list.items.iter().any(|it| matches!(it, Item::Shade { .. }))
    {
        64
    } else {
        tile
    };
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
                let mut dash_alpha = 1.0f32;
                if !style.dash.is_empty() {
                    pattern.clear();
                    pattern.extend(style.dash.iter().map(|d| d * scale));
                    use_dash =
                        stroke::dash(&lines, &pattern, style.dash_phase * scale, &mut dashed);
                    if !use_dash {
                        if let Some(duty) = stroke::dash_duty(&pattern, style.cap, hw) {
                            dash_alpha = duty;
                        }
                    }
                }
                let params = StrokeParams {
                    half_width: hw,
                    cap: style.cap,
                    join: style.join,
                    miter_limit: style.miter_limit,
                };
                let thin = if dev_w > 0.0 && dev_w < 1.0 {
                    dev_w.max(0.35)
                } else {
                    1.0
                };
                let a = (alpha * thin * dash_alpha * 255.0 + 0.5) as u32;
                if a == 0 {
                    continue;
                }
                stroker.stroke(if use_dash { &dashed } else { &lines }, &params, &mut ras);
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
            Item::IntersectClip {
                path,
                even_odd,
                bbox,
            } => {
                if cur_clip.is_empty() {
                    continue;
                }
                let dev = bbox.transform(m);
                if !dev.intersects(&cur_view) {
                    if let Some(top) = clips.last_mut() {
                        top.x1 = top.x0;
                        top.y1 = top.y0;
                        top.mask = None;
                        cur_clip = top.clone();
                    }
                    cur_view = cur_clip.bbox();
                    continue;
                }
                if let Some(r) = axis_rect(list.path(*path).iter(), m) {
                    let c = cur_clip.intersect(&r);
                    if let Some(top) = clips.last_mut() {
                        top.x0 = c.x0;
                        top.y0 = c.y0;
                        top.x1 = c.x1;
                        top.y1 = c.y1;
                        if top.is_empty() {
                            top.mask = None;
                        }
                        cur_clip = top.clone();
                    }
                    cur_view = cur_clip.bbox();
                    continue;
                }
                let bounds = cur_clip.intersect(&dev.expand(1.0));
                if bounds.is_empty() {
                    if let Some(top) = clips.last_mut() {
                        top.x1 = top.x0;
                        top.y1 = top.y0;
                        top.mask = None;
                        cur_clip = top.clone();
                    }
                    cur_view = cur_clip.bbox();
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
                if let Some(top) = clips.last_mut() {
                    top.x0 = bounds.x0;
                    top.y0 = bounds.y0;
                    top.x1 = bounds.x1;
                    top.y1 = bounds.y1;
                    top.mask = Some(Arc::new(new));
                    cur_clip = top.clone();
                }
                cur_view = cur_clip.bbox();
            }
            Item::PopClip => {
                clips.pop();
                cur_clip = clips.last().cloned().unwrap_or_else(|| full.clone());
                cur_view = cur_clip.bbox();
            }
            Item::Image { bbox, .. }
            | Item::Shade { bbox, .. }
            | Item::Tiling { bbox, .. }
            | Item::Form { bbox, .. } => {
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
                    None,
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
                    &mut masks,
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
