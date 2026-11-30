//! La app de tablet en una ventana del escritorio, para probarla sin aparato:
//! el ratón hace de dedo (arrastrar, doble clic = doble toque) y la rueda
//! hace de pellizco. En una pantalla táctil, los dedos funcionan de verdad.
//!
//!   cargo run --release -p movil --example escritorio -- carpeta   (biblioteca)
//!   cargo run --release -p movil --example escritorio -- plano.pdf

use winit::event_loop::EventLoop;

fn main() {
    let arg = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    let (library, open) = match arg {
        Some(p) if p.is_dir() => (Some(p), None),
        other => (None, other),
    };
    let el = EventLoop::<movil::Wake>::with_user_event().build().expect("bucle de eventos");
    movil::run(el, Box::new(movil::Desktop), library, open);
}
