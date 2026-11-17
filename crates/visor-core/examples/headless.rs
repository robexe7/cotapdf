//! Conduce el visor sin ventana y mide la fluidez.
//!
//!   cargo run --release -p visor-core --example headless -- fichero.pdf [carpeta_salida]

use std::path::Path;
use std::time::{Duration, Instant};

use motor::render::pixmap::encode_png;
use visor_core::Viewer;

const W: u32 = 1600;
const H: u32 = 1000;

fn save(fb: &[u32], path: &Path) {
    let rgba: Vec<u8> = fb
        .iter()
        .flat_map(|&c| [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255])
        .collect();
    std::fs::write(path, encode_png(W, H, 6, &rgba)).unwrap();
}

/// Pinta fotogramas hasta que todo esté nítido. Devuelve (tiempo hasta nítido,
/// peor tiempo de composición de un fotograma).
fn settle(v: &mut Viewer, fb: &mut [u32]) -> (Duration, Duration) {
    let t0 = Instant::now();
    let mut worst = Duration::ZERO;
    loop {
        let t = Instant::now();
        let wake = v.render(fb, W, H);
        worst = worst.max(t.elapsed());
        if wake.is_none() && v.sharp() {
            // Un fotograma más para mostrar lo último que llegó.
            v.render(fb, W, H);
            return (t0.elapsed(), worst);
        }
        std::thread::sleep(Duration::from_millis(4));
        if t0.elapsed() > Duration::from_secs(30) {
            return (t0.elapsed(), worst);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let pdf = Path::new(args.get(1).expect("uso: headless fichero.pdf [salida]"));
    let out = Path::new(args.get(2).map(String::as_str).unwrap_or("."));
    std::fs::create_dir_all(out).unwrap();
    let mut fb = vec![0u32; (W * H) as usize];

    let t = Instant::now();
    let mut v = Viewer::open(pdf, Box::new(|| {})).expect("abrir");
    println!(
        "Abrir: {:.1} ms ({} páginas)",
        t.elapsed().as_secs_f64() * 1e3,
        v.page_count()
    );

    // Primer fotograma: cuánto tarda en salir algo y en estar nítido.
    let t = Instant::now();
    v.render(&mut fb, W, H);
    println!(
        "Primer fotograma (composición): {:.2} ms",
        t.elapsed().as_secs_f64() * 1e3
    );
    let (sharp, worst) = settle(&mut v, &mut fb);
    println!(
        "Página entera nítida en {:.0} ms (peor fotograma {:.2} ms)",
        sharp.as_secs_f64() * 1e3,
        worst.as_secs_f64() * 1e3
    );
    save(&fb, &out.join("1_inicio.png"));

    // Zoom fuerte hacia un punto: gesto de 30 pasos (como la rueda).
    let mut worst = Duration::ZERO;
    for _ in 0..30 {
        let t = Instant::now();
        v.zoom_at(1.15, 900.0, 450.0);
        v.render(&mut fb, W, H);
        worst = worst.max(t.elapsed());
    }
    println!(
        "Gesto de zoom x{:.0}: peor fotograma {:.2} ms",
        1.15f64.powi(30),
        worst.as_secs_f64() * 1e3
    );
    save(&fb, &out.join("2_zoom_durante_gesto.png"));
    std::thread::sleep(Duration::from_millis(200));
    let (sharp, worst) = settle(&mut v, &mut fb);
    println!(
        "Zoom nítido en {:.0} ms (peor fotograma {:.2} ms)",
        sharp.as_secs_f64() * 1e3,
        worst.as_secs_f64() * 1e3
    );
    save(&fb, &out.join("3_zoom_nitido.png"));

    // Desplazamiento con el zoom puesto.
    let mut worst = Duration::ZERO;
    for _ in 0..60 {
        let t = Instant::now();
        v.scroll_by(25.0, 15.0);
        v.render(&mut fb, W, H);
        worst = worst.max(t.elapsed());
    }
    println!(
        "Desplazar 60 fotogramas con zoom: peor fotograma {:.2} ms",
        worst.as_secs_f64() * 1e3
    );
    let (sharp, _) = settle(&mut v, &mut fb);
    println!(
        "Tras desplazar, nítido en {:.0} ms",
        sharp.as_secs_f64() * 1e3
    );
    save(&fb, &out.join("4_desplazado.png"));

    // Salto de página.
    let target = v.page_count() / 2;
    v.fit_page();
    let t = Instant::now();
    v.goto_page(target);
    v.render(&mut fb, W, H);
    println!(
        "Saltar a la página {}: primer fotograma {:.2} ms",
        target + 1,
        t.elapsed().as_secs_f64() * 1e3
    );
    let (sharp, _) = settle(&mut v, &mut fb);
    println!(
        "Página {} nítida en {:.0} ms",
        target + 1,
        sharp.as_secs_f64() * 1e3
    );
    save(&fb, &out.join("5_salto.png"));
}
