//! Display list: la página ya interpretada, en coordenadas de página (puntos).
//!
//! Se construye una sola vez por página y después se pinta tantas veces como
//! haga falta (cada mosaico, cada nivel de zoom) sin volver a leer el PDF.
//! Cada elemento lleva su caja envolvente para descartar en microsegundos lo
//! que cae fuera del mosaico: así el zoom profundo en un plano solo cuesta lo
//! que se ve.

use std::sync::Arc;

use super::geom::{BBox, Matrix, Pt, Seg};
use super::image::Image;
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
    PopClip,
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

    /// Memoria aproximada que ocupa la página interpretada.
    pub fn memory_bytes(&self) -> usize {
        self.items.len() * std::mem::size_of::<Item>()
            + self.verbs.len()
            + self.pts.len() * std::mem::size_of::<Pt>()
    }

    pub fn stats(&self) -> (usize, usize, usize, usize) {
        let (mut f, mut s, mut i, mut c) = (0, 0, 0, 0);
        for it in &self.items {
            match it {
                Item::Fill { .. } | Item::Shade { .. } | Item::Tiling { .. } => f += 1,
                Item::Stroke { .. } => s += 1,
                Item::Image { .. } => i += 1,
                Item::PushClip { .. } => c += 1,
                Item::PopClip | Item::PushGroup { .. } | Item::PopGroup => {}
            }
        }
        (f, s, i, c)
    }
}
