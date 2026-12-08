//! Núcleo del visor, sin dependencias de plataforma.
//!
//! La interfaz (Windows, Mac, iPad, Android, e-ink) solo tiene que:
//! 1. reenviar la entrada (desplazar, zoom en un punto, ir a página...);
//! 2. llamar a [`Viewer::render`] con un búfer de píxeles y mostrarlo;
//! 3. repintar cuando el núcleo avise de que hay mosaicos nuevos.

pub mod engine;
pub mod gestos;
pub mod guardar;
pub mod i18n;
pub mod layout;
pub mod panel_medidas;
pub mod text;
pub mod textedit;
pub mod viewer;

pub use motor;
pub use layout::PageLayout;
pub use viewer::{PageMeasure, PageTheme, Viewer};
pub mod ui;
