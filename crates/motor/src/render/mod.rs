//! Render: de la página PDF a píxeles.
//!
//! Flujo: [`content`] interpreta la página una vez → [`display::DisplayList`] →
//! [`paint`] la pinta por mosaicos a cualquier zoom, en paralelo.
//! Todo es Rust puro y portable (Windows, Mac, iPad, Android, e-ink).

pub mod cff;
mod cff_tables;
pub mod color;
pub mod content;
pub mod display;
mod encodings;
pub mod font;
pub mod geom;
pub mod image;
pub mod paint;
pub mod pixmap;
pub mod ps4;
pub mod raster;
pub mod shading;
pub mod stroke;
pub mod text;
pub mod transparency;
pub mod truetype;
pub mod type1;

pub use content::{build_annotations, build_content_and_text, build_display_list, build_display_list_and_text, extract_text};
pub use display::DisplayList;
pub use paint::{page_matrix, paint, render_page_parallel, render_tile, render_tile_over};
pub use pixmap::Pixmap;
