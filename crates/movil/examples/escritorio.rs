//! La app de tablet en una ventana del escritorio, para probarla sin aparato:
//! el ratón hace de dedo (arrastrar, doble clic = doble toque) y la rueda
//! hace de pellizco. En una pantalla táctil, los dedos funcionan de verdad.
//!
//!   cargo run --release -p movil --example escritorio -- plano.pdf

use winit::event_loop::EventLoop;

fn main() {
    let pdf = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    let el = EventLoop::<movil::Wake>::with_user_event().build().expect("bucle de eventos");
    movil::run(el, Ok(pdf));
}
