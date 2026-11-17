//! Render: de la página PDF a píxeles.
//!
//! Flujo: [`content`] interpreta la página una vez → [`display::DisplayList`] →
//! [`paint`] la pinta por mosaicos a cualquier zoom, en paralelo.
//! Todo es Rust puro y portable (Windows, Mac, iPad, Android, e-ink).

pub mod color;
pub mod content;
pub mod display;
mod encodings;
pub mod font;
pub mod geom;
pub mod image;
pub mod paint;
pub mod pixmap;
pub mod raster;
pub mod stroke;
pub mod truetype;

pub use content::build_display_list;
pub use display::DisplayList;
pub use paint::{page_matrix, paint, render_page_parallel, render_tile};
pub use pixmap::Pixmap;
