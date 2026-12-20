//! Display list: la página ya interpretada, en coordenadas de página (puntos).
//!
//! Se construye una sola vez por página y después se pinta tantas veces como
//! haga falta (cada mosaico, cada nivel de zoom) sin volver a leer el PDF.
//! Cada elemento lleva su caja envolvente para descartar en microsegundos lo
//! que cae fuera del mosaico: así el zoom profundo en un plano solo cuesta lo
//! que se ve.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use super::color::IccProfile;
use super::geom::{BBox, Matrix, Pt, Seg};
use super::image::Image;
use super::pixmap::Pixmap;
use super::shading::{Shading, Tiling};
use super::transparency::{Blend, SoftMask};
use super::stroke::{Cap, Join};

/// Trazado guardado en la arena de la display list.
///
/// Todos los trazados de la página viven en dos bloques contiguos, sin una
/// reserva de memoria por línea (una página CAD puede tener cientos de miles):
/// un byte por segmento (`verbs`) y los puntos justos (`pts`). Una línea ocupa
/// 9 bytes en vez de 32: importante en tablets con poca memoria.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathRef {
    pub verb: u32,
    pub nverbs: u32,
    pub pt: u32,
    pub npts: u32,
}

const MOVE: u8 = 0;
const LINE: u8 = 1;
const CUBIC: u8 = 2;
const CLOSE: u8 = 3;

/// Vista de un trazado de la arena.
#[derive(Clone, Copy)]
pub struct PathView<'a> {
    verbs: &'a [u8],
    pts: &'a [Pt],
}

impl<'a> PathView<'a> {
    pub fn iter(&self) -> impl Iterator<Item = Seg> + 'a {
        let pts = self.pts;
        let mut i = 0usize;
        self.verbs.iter().map(move |&v| match v {
            MOVE => {
                i += 1;
                Seg::Move(pts[i - 1])
            }
            LINE => {
                i += 1;
                Seg::Line(pts[i - 1])
            }
            CUBIC => {
                i += 3;
                Seg::Cubic(pts[i - 3], pts[i - 2], pts[i - 1])
            }
            _ => Seg::Close,
        })
    }

    pub fn points(&self) -> &'a [Pt] {
        self.pts
    }

    pub fn bbox(&self) -> BBox {
        let mut b = BBox::EMPTY;
        for &p in self.pts {
            b.add(p);
        }
        b
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StrokeStyle {
    /// Grosor en puntos de página (0 = línea más fina posible).
    pub width: f32,
    pub cap: Cap,
    pub join: Join,
    pub miter_limit: f32,
    /// Patrón de discontinuas en puntos de página.
    pub dash: Vec<f32>,
    pub dash_phase: f32,
}

/// Reusable Form XObject interpreted once in its own local coordinate space.
pub struct FormDef {
    pub list: DisplayList,
    /// Form `/BBox` in local Form coordinates.
    pub bbox: BBox,
    /// True when the Form defines an isolated transparency group (`/Group << /S /Transparency /I true >>`).
    pub isolated: bool,
    /// True when interpreting this Form emitted text glyphs (so text extraction can inline it).
    pub has_text: bool,
    /// Cached premultiplied RGBA sprites keyed by power-of-2 `(width, height)`.
    /// Per-size `OnceLock` ensures parallel tiles never redundantly render the same sprite.
    pub sprites: Mutex<HashMap<(u32, u32), Arc<OnceLock<Arc<Pixmap>>>>>,
}

impl FormDef {
    pub fn new(list: DisplayList, bbox: BBox, isolated: bool, has_text: bool) -> FormDef {
        FormDef {
            list,
            bbox,
            isolated,
            has_text,
            sprites: Mutex::new(HashMap::new()),
        }
    }
}

pub enum Item {
    Fill {
        path: PathRef,
        even_odd: bool,
        color: [u8; 3],
        alpha: f32,
        bbox: BBox,
    },
    Stroke {
        path: PathRef,
        style: Arc<StrokeStyle>,
        color: [u8; 3],
        alpha: f32,
        bbox: BBox,
    },
    Image {
        image: Arc<Image>,
        /// Cuadrado unidad de la imagen → página.
        matrix: Matrix,
        alpha: f32,
        bbox: BBox,
    },
    /// Degradado (`sh` o relleno con patrón de degradado, dentro de un recorte).
    Shade {
        shade: Arc<Shading>,
        /// Espacio del degradado → página.
        matrix: Matrix,
        alpha: f32,
        bbox: BBox,
    },
    /// Relleno con patrón de mosaico (dentro de un recorte).
    Tiling {
        tile: Arc<Tiling>,
        /// Espacio del patrón → página.
        matrix: Matrix,
        /// Color para patrones sin color propio.
        color: [u8; 3],
        alpha: f32,
        bbox: BBox,
    },
    /// Instanced Form XObject placed with `matrix` (Form local space -> parent space).
    Form {
        form: Arc<FormDef>,
        matrix: Matrix,
        bbox: BBox,
        is_group: bool,
        alpha: f32,
        blend: Blend,
        smask: Option<Arc<SoftMask>>,
    },
    /// Abre un grupo de transparencia: lo que sigue se pinta en una capa
    /// aparte y al cerrarlo se compone con opacidad, máscara suave y modo
    /// de fusión.
    PushGroup {
        bbox: BBox,
        alpha: f32,
        blend: Blend,
        smask: Option<Arc<SoftMask>>,
    },
    PopGroup,
    PushClip {
        path: PathRef,
        even_odd: bool,
        bbox: BBox,
    },
    /// Intersects an additional clip path directly into the current frame's top clip
    /// without pushing a new stack frame (no matching `PopClip`).
    IntersectClip {
        path: PathRef,
        even_odd: bool,
        bbox: BBox,
    },
    PopClip,
}

/// Spot ink plate definition (name + alternate CMYK at 100% tint).
#[derive(Debug, Clone)]
pub struct SpotPlate {
    pub name: Vec<u8>,
    pub alt_cmyk: [f32; 4],
}

/// Plate-aware CMYK + spot paint specification for overprint and CMYK transparency blending.
#[derive(Debug, Clone, Copy)]
pub struct CmykColor {
    /// Process CMYK ink values in 0..=255.
    pub cmyk: [u8; 4],
    /// Spot plate coverages in 0..=255 (up to 4 spot plates).
    pub spots: [u8; 4],
    /// Bitmask of plates written (bits 0..3 = C,M,Y,K; bits 4..7 = spot 0..3; 0xFF = knockout).
    pub mask: u8,
}

/// Optional CMYK + spot compositing metadata, populated only on pages using overprint
/// (`op`/`OP`) or CMYK transparency blending (`/CS /DeviceCMYK`).
pub struct CmykScene {
    pub spots: Vec<SpotPlate>,
    pub paints: HashMap<usize, CmykColor>,
    pub output_intent: Option<Arc<IccProfile>>,
}

#[derive(Default)]
pub struct DisplayList {
    pub items: Vec<Item>,
    /// Arena: tipo de cada segmento de todos los trazados.
    pub verbs: Vec<u8>,
    /// Arena: puntos de todos los trazados.
    pub pts: Vec<Pt>,
    /// Funciones del PDF que esta página usa y aún no soportamos (sin repetir).
    pub warnings: Vec<String>,
    /// Optional plate-aware CMYK/overprint metadata (None on normal RGB pages).
    pub cmyk: Option<Box<CmykScene>>,
    /// Índice espacial construido la primera vez que se pinta la página.
    index: OnceLock<Option<SpatialIndex>>,
}

/// Índice espacial de una [`DisplayList`]: permite que cada mosaico solo
/// visite los elementos que realmente cruzan su área, respetando el orden de
/// pintado y los bloques de recorte/transparencia.
pub(crate) struct SpatialIndex {
    /// Pares ordenados `(índice_push, índice_pop)` para saltar recortes o
    /// grupos fuera de vista en O(1).
    matching_pop: Vec<(u32, u32)>,
    /// Tramos contiguos sin recortes ni grupos con rejilla espacial.
    runs: Vec<Run>,
}

pub(crate) struct Run {
    pub start: u32,
    pub end: u32,
    pub grid: Grid,
}

pub(crate) enum QueryResult<'a> {
    /// La consulta cubre gran parte de la rejilla: conviene recorrer el tramo linealmente.
    FullRun,
    /// Resultado ya ordenado y sin duplicados (0 ó 1 celda).
    Slice(&'a [u32]),
    /// Índices recogidos, ordenados y deduplicados en el búfer temporal.
    Collected,
}

pub(crate) struct Grid {
    bounds: BBox,
    cols: u32,
    rows: u32,
    inv_w: f32,
    inv_h: f32,
    pub max_stroke_hw: f32,
    offsets: Vec<u32>,
    cells: Vec<u32>,
    oversize: Vec<u32>,
}

impl Grid {
    #[inline]
    fn item_bbox(item: &Item) -> Option<(BBox, f32)> {
        match item {
            Item::Fill { bbox, .. }
            | Item::Image { bbox, .. }
            | Item::Shade { bbox, .. }
            | Item::Tiling { bbox, .. }
            | Item::Form { bbox, .. } => Some((*bbox, 0.0)),
            Item::Stroke { bbox, style, .. } => {
                let hw = style.width * 0.5;
                Some((bbox.expand(hw), hw))
            }
            Item::PushClip { .. }
            | Item::IntersectClip { .. }
            | Item::PopClip
            | Item::PushGroup { .. }
            | Item::PopGroup => None,
        }
    }

    fn build(items: &[Item], start: usize, end: usize) -> Option<Grid> {
        let count = end - start;
        if count < 256 {
            return None;
        }
        let mut bounds = BBox::EMPTY;
        let mut max_stroke_hw = 0.0f32;
        for item in &items[start..end] {
            let Some((b, hw)) = Self::item_bbox(item) else {
                continue;
            };
            max_stroke_hw = max_stroke_hw.max(hw);
            if b.is_empty()
                || !(b.x0.is_finite() && b.y0.is_finite() && b.x1.is_finite() && b.y1.is_finite())
            {
                continue;
            }
            // Ignora cajas "infinitas" (p. ej. degradados HUGE) para no
            // comprimir toda la geometría real en una sola celda.
            if (b.x1 - b.x0) > 1e6 || (b.y1 - b.y0) > 1e6 {
                continue;
            }
            bounds.x0 = bounds.x0.min(b.x0);
            bounds.y0 = bounds.y0.min(b.y0);
            bounds.x1 = bounds.x1.max(b.x1);
            bounds.y1 = bounds.y1.max(b.y1);
        }
        if bounds.is_empty() {
            return None;
        }
        let bw = (bounds.x1 - bounds.x0).max(1e-3);
        let bh = (bounds.y1 - bounds.y0).max(1e-3);
        // Margen mínimo para evitar errores de redondeo en el borde máximo.
        bounds.x0 -= bw * 1e-4;
        bounds.y0 -= bh * 1e-4;
        bounds.x1 += bw * 1e-4;
        bounds.y1 += bh * 1e-4;
        let bw = bounds.x1 - bounds.x0;
        let bh = bounds.y1 - bounds.y0;

        // Entre 16 y 1024 celdas (hasta 32×32): `counts` y `cursor` caben en
        // caché L1, casi cada línea cae en 1 sola celda y construir la rejilla
        // cuesta solo unos pocos milisegundos incluso con 300k+ trazos.
        let target_cells = (count as f32 / 256.0).clamp(16.0, 1024.0);
        let aspect = (bw / bh).clamp(0.125, 8.0);
        let cols = (target_cells * aspect).sqrt().round().clamp(4.0, 32.0) as u32;
        let rows = (target_cells / aspect).sqrt().round().clamp(4.0, 32.0) as u32;
        let ncells = (cols * rows) as usize;
        let inv_w = cols as f32 / bw;
        let inv_h = rows as f32 / bh;

        let mut counts = vec![0u32; ncells];
        let mut oversize = Vec::new();
        // Empaqueta (cx0, cx1, cy0, cy1) en un u32 por elemento para no
        // releer `items` ni repetir flotantes en la pasada 2 (u32::MAX = omitir).
        let mut packed = vec![u32::MAX; count];
        let max_x = cols as i32 - 1;
        let max_y = rows as i32 - 1;

        // Pasada 1: contar entradas por celda y separar elementos enormes.
        for (off, item) in items[start..end].iter().enumerate() {
            let idx = (start + off) as u32;
            let Some((b, _)) = Self::item_bbox(item) else {
                continue;
            };
            if b.is_empty() {
                continue;
            }
            if !(b.x0.is_finite() && b.y0.is_finite() && b.x1.is_finite() && b.y1.is_finite()) {
                oversize.push(idx);
                continue;
            }
            let cx0 = (((b.x0 - bounds.x0) * inv_w) as i32).clamp(0, max_x) as u32;
            let cx1 = (((b.x1 - bounds.x0) * inv_w) as i32).clamp(0, max_x) as u32;
            let cy0 = (((b.y0 - bounds.y0) * inv_h) as i32).clamp(0, max_y) as u32;
            let cy1 = (((b.y1 - bounds.y0) * inv_h) as i32).clamp(0, max_y) as u32;
            let span = (cx1 - cx0 + 1) * (cy1 - cy0 + 1);
            if span > 16 {
                oversize.push(idx);
                continue;
            }
            packed[off] = cx0 | (cx1 << 8) | (cy0 << 16) | (cy1 << 24);
            for cy in cy0..=cy1 {
                let row = (cy * cols) as usize;
                for cx in cx0..=cx1 {
                    counts[row + cx as usize] += 1;
                }
            }
        }

        let mut offsets = Vec::with_capacity(ncells + 1);
        let mut total = 0u32;
        for &c in &counts {
            offsets.push(total);
            total += c;
        }
        offsets.push(total);

        let mut cells = vec![0u32; total as usize];
        let mut cursor = offsets[..ncells].to_vec();

        // Pasada 2: rellenar celdas en orden ascendente sin tocar `items`.
        for (off, &pk) in packed.iter().enumerate() {
            if pk == u32::MAX {
                continue;
            }
            let idx = (start + off) as u32;
            let cx0 = pk & 0xFF;
            let cx1 = (pk >> 8) & 0xFF;
            let cy0 = (pk >> 16) & 0xFF;
            let cy1 = (pk >> 24) & 0xFF;
            for cy in cy0..=cy1 {
                let row = (cy * cols) as usize;
                for cx in cx0..=cx1 {
                    let ci = row + cx as usize;
                    let pos = cursor[ci] as usize;
                    cells[pos] = idx;
                    cursor[ci] = pos as u32 + 1;
                }
            }
        }

        Some(Grid {
            bounds,
            cols,
            rows,
            inv_w,
            inv_h,
            max_stroke_hw,
            offsets,
            cells,
            oversize,
        })
    }

    pub(crate) fn query<'a>(&'a self, q: &BBox, out: &mut Vec<u32>) -> QueryResult<'a> {
        if !q.intersects(&self.bounds) {
            return QueryResult::Slice(&self.oversize);
        }
        let max_x = self.cols as i32 - 1;
        let max_y = self.rows as i32 - 1;
        let cx0 = (((q.x0 - self.bounds.x0) * self.inv_w).floor() as i32).clamp(0, max_x) as u32;
        let cx1 = (((q.x1 - self.bounds.x0) * self.inv_w).floor() as i32).clamp(0, max_x) as u32;
        let cy0 = (((q.y0 - self.bounds.y0) * self.inv_h).floor() as i32).clamp(0, max_y) as u32;
        let cy1 = (((q.y1 - self.bounds.y0) * self.inv_h).floor() as i32).clamp(0, max_y) as u32;
        let n_query = (cx1 - cx0 + 1) * (cy1 - cy0 + 1);
        if n_query * 2 >= self.cols * self.rows {
            return QueryResult::FullRun;
        }
        if n_query == 1 && self.oversize.is_empty() {
            let ci = (cy0 * self.cols + cx0) as usize;
            let s = self.offsets[ci] as usize;
            let e = self.offsets[ci + 1] as usize;
            return QueryResult::Slice(&self.cells[s..e]);
        }
        out.clear();
        if !self.oversize.is_empty() {
            out.extend_from_slice(&self.oversize);
        }
        for cy in cy0..=cy1 {
            let row = (cy * self.cols) as usize;
            for cx in cx0..=cx1 {
                let ci = row + cx as usize;
                let s = self.offsets[ci] as usize;
                let e = self.offsets[ci + 1] as usize;
                out.extend_from_slice(&self.cells[s..e]);
            }
        }
        out.sort_unstable();
        out.dedup();
        QueryResult::Collected
    }

    fn memory_bytes(&self) -> usize {
        (self.offsets.len() + self.cells.len() + self.oversize.len()) * std::mem::size_of::<u32>()
    }
}

impl SpatialIndex {
    fn build(items: &[Item]) -> Option<SpatialIndex> {
        if items.len() < 512 {
            return None;
        }
        let mut stack: Vec<u32> = Vec::new();
        let mut matching_pop: Vec<(u32, u32)> = Vec::new();
        let mut runs: Vec<Run> = Vec::new();
        let mut run_start: Option<usize> = None;

        for (i, item) in items.iter().enumerate() {
            match item {
                Item::IntersectClip { .. } => {
                    if let Some(s) = run_start.take() {
                        if let Some(grid) = Grid::build(items, s, i) {
                            runs.push(Run {
                                start: s as u32,
                                end: i as u32,
                                grid,
                            });
                        }
                    }
                }
                Item::PushClip { .. } | Item::PushGroup { .. } => {
                    if let Some(s) = run_start.take() {
                        if let Some(grid) = Grid::build(items, s, i) {
                            runs.push(Run {
                                start: s as u32,
                                end: i as u32,
                                grid,
                            });
                        }
                    }
                    stack.push(i as u32);
                }
                Item::PopClip | Item::PopGroup => {
                    if let Some(s) = run_start.take() {
                        if let Some(grid) = Grid::build(items, s, i) {
                            runs.push(Run {
                                start: s as u32,
                                end: i as u32,
                                grid,
                            });
                        }
                    }
                    if let Some(push) = stack.pop() {
                        matching_pop.push((push, i as u32));
                    }
                }
                _ => {
                    if run_start.is_none() {
                        run_start = Some(i);
                    }
                }
            }
        }
        if let Some(s) = run_start.take() {
            if let Some(grid) = Grid::build(items, s, items.len()) {
                runs.push(Run {
                    start: s as u32,
                    end: items.len() as u32,
                    grid,
                });
            }
        }
        matching_pop.sort_unstable_by_key(|&(p, _)| p);
        if runs.is_empty() && matching_pop.is_empty() {
            return None;
        }
        Some(SpatialIndex { matching_pop, runs })
    }

    #[inline]
    pub(crate) fn find_run(&self, start: u32) -> Option<&Run> {
        if self.runs.len() <= 8 {
            self.runs.iter().find(|r| r.start == start)
        } else {
            self.runs
                .binary_search_by_key(&start, |r| r.start)
                .ok()
                .map(|i| &self.runs[i])
        }
    }

    #[inline]
    pub(crate) fn find_pop(&self, push: u32) -> Option<u32> {
        self.matching_pop
            .binary_search_by_key(&push, |&(p, _)| p)
            .ok()
            .map(|i| self.matching_pop[i].1)
    }

    fn memory_bytes(&self) -> usize {
        self.matching_pop.len() * std::mem::size_of::<(u32, u32)>()
            + self.runs.iter().map(|r| r.grid.memory_bytes()).sum::<usize>()
    }
}

impl DisplayList {
    /// Un trazado de la arena.
    #[inline]
    pub fn path(&self, r: PathRef) -> PathView<'_> {
        PathView {
            verbs: &self.verbs[r.verb as usize..(r.verb + r.nverbs) as usize],
            pts: &self.pts[r.pt as usize..(r.pt + r.npts) as usize],
        }
    }

    /// Copia un trazado a la arena.
    pub fn push_path(&mut self, segs: &[Seg]) -> PathRef {
        self.push_path_transformed(segs, &Matrix::IDENTITY)
    }

    /// Copia un trazado a la arena transformándolo.
    pub fn push_path_transformed(&mut self, segs: &[Seg], m: &Matrix) -> PathRef {
        let verb = self.verbs.len() as u32;
        let pt = self.pts.len() as u32;
        let identity = *m == Matrix::IDENTITY;
        let t = |p: Pt| if identity { p } else { m.apply_f32(p) };
        for s in segs {
            match *s {
                Seg::Move(p) => {
                    self.verbs.push(MOVE);
                    self.pts.push(t(p));
                }
                Seg::Line(p) => {
                    self.verbs.push(LINE);
                    self.pts.push(t(p));
                }
                Seg::Cubic(a, b, c) => {
                    self.verbs.push(CUBIC);
                    self.pts.extend_from_slice(&[t(a), t(b), t(c)]);
                }
                Seg::Close => self.verbs.push(CLOSE),
            }
        }
        PathRef {
            verb,
            nverbs: self.verbs.len() as u32 - verb,
            pt,
            npts: self.pts.len() as u32 - pt,
        }
    }

    /// Devuelve (construyéndolo una sola vez) el índice espacial de la página.
    #[inline]
    pub(crate) fn spatial_index(&self) -> Option<&SpatialIndex> {
        self.index.get_or_init(|| SpatialIndex::build(&self.items)).as_ref()
    }

    /// Memoria aproximada que ocupa la página interpretada.
    pub fn memory_bytes(&self) -> usize {
        let idx = self
            .index
            .get()
            .and_then(|o| o.as_ref())
            .map_or(0, SpatialIndex::memory_bytes);
        self.items.len() * std::mem::size_of::<Item>()
            + self.verbs.len()
            + self.pts.len() * std::mem::size_of::<Pt>()
            + idx
    }

    pub fn stats(&self) -> (usize, usize, usize, usize) {
        let (mut f, mut s, mut i, mut c) = (0, 0, 0, 0);
        for it in &self.items {
            match it {
                Item::Fill { .. } | Item::Shade { .. } | Item::Tiling { .. } | Item::Form { .. } => f += 1,
                Item::Stroke { .. } => s += 1,
                Item::Image { .. } => i += 1,
                Item::PushClip { .. } | Item::IntersectClip { .. } => c += 1,
                Item::PopClip | Item::PushGroup { .. } | Item::PopGroup => {}
            }
        }
        (f, s, i, c)
    }
}
