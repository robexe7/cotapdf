//! Display list: la página ya interpretada, en coordenadas de página (puntos).
//!
//! Se construye una sola vez por página y después se pinta tantas veces como
//! haga falta (cada mosaico, cada nivel de zoom) sin volver a leer el PDF.
//! Cada elemento lleva su caja envolvente para descartar en microsegundos lo
//! que cae fuera del mosaico: así el zoom profundo en un plano solo cuesta lo
//! que se ve.

use std::sync::Arc;

use super::geom::{BBox, Matrix, Path};
use super::image::Image;
use super::stroke::{Cap, Join};

#[derive(Debug, Clone)]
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
        path: Path,
        even_odd: bool,
        color: [u8; 3],
        alpha: f32,
        bbox: BBox,
    },
    Stroke {
        path: Path,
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
    PushClip {
        path: Path,
        even_odd: bool,
        bbox: BBox,
    },
    PopClip,
}

#[derive(Default)]
pub struct DisplayList {
    pub items: Vec<Item>,
    /// Funciones del PDF que esta página usa y aún no soportamos (sin repetir).
    pub warnings: Vec<String>,
}

impl DisplayList {
    pub fn stats(&self) -> (usize, usize, usize, usize) {
        let (mut f, mut s, mut i, mut c) = (0, 0, 0, 0);
        for it in &self.items {
            match it {
                Item::Fill { .. } => f += 1,
                Item::Stroke { .. } => s += 1,
                Item::Image { .. } => i += 1,
                Item::PushClip { .. } => c += 1,
                Item::PopClip => {}
            }
        }
        (f, s, i, c)
    }
}
