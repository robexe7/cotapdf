//! Motor PDF propio.
//!
//! Capas (de abajo a arriba):
//! - [`lexer`]: convierte bytes en tokens PDF (sin copias para palabras clave).
//! - [`parser`]: construye objetos PDF a partir de tokens.
//! - [`xref`]: tabla de referencias cruzadas (dónde está cada objeto en el fichero),
//!   con reconstrucción automática si el PDF está roto.
//! - [`filter`]: descompresión de streams (Flate, LZW, ASCII85...).
//! - [`document`]: documento con carga perezosa: el fichero se mapea en memoria y
//!   solo se lee lo que se pide. Abrir un PDF de miles de páginas cuesta lo mismo
//!   que abrir uno de una página.
//! - [`render`]: intérprete de contenido, rasterizador propio con antialiasing,
//!   trazos, colores, imágenes y fuentes; pinta por mosaicos en paralelo.

pub mod annot;
pub mod codec;
pub mod crypt;
pub mod document;
pub mod edit;
pub mod error;
pub mod filter;
pub mod forms;
pub mod lexer;
pub mod measure;
pub mod medidas;
pub mod nav;
pub mod object;
pub mod objstm;
pub mod pages;
pub mod parser;
pub mod pdeflate;
pub mod snap;
pub mod sync;
pub mod render;
pub mod writer;
pub mod xref;

pub use document::{text_string, Document, Layer, Page, Rect};
pub use error::{Error, Result};
pub use object::{Dict, ObjRef, Object, Stream, StreamData};
