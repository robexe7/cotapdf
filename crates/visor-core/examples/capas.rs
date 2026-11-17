//! Panel de capas sin ventana: pinta el visor con el panel y mide cuánto
//! tarda en verse un cambio de capas.
//!
//!   cargo run --release -p visor-core --example capas -- plano.pdf [carpeta_salida]

use std::path::Path;
use std::time::{Duration, Instant};

use motor::render::pixmap::encode_png;
use visor_core::ui::{group_layers, Canvas, LayerPanel};
use visor_core::Viewer;

const W: u32 = 1600;
const H: u32 = 1000;
const SCALE: f32 = 1.0;

fn frame(v: &mut Viewer, panel: &mut LayerPanel, fb: &mut [u32], view: &mut [u32]) -> bool {
    let pw = panel.width(SCALE);
    let vw = W - pw;
    let wake = v.render(view, vw, H);
    for row in 0..H as usize {
        fb[row * W as usize..row * W as usize + vw as usize]
            .copy_from_slice(&view[row * vw as usize..(row + 1) * vw as usize]);
    }
    let layers = group_layers(&v.layers());
    let mut cv = Canvas {
        px: fb,
        w: W as usize,
        h: H as usize,
    };
    panel.draw(&mut cv, vw as i32, &layers, Some((150.0, 200.0)), SCALE);
    wake.is_none() && v.sharp()
}

fn settle(v: &mut Viewer, panel: &mut LayerPanel, fb: &mut [u32], view: &mut [u32]) -> Duration {
    let t0 = Instant::now();
    while !frame(v, panel, fb, view) && t0.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(2));
    }
    t0.elapsed()
}

fn save(fb: &[u32], path: &Path) {
    let rgba: Vec<u8> = fb
        .iter()
        .flat_map(|&c| [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255])
        .collect();
    std::fs::write(path, encode_png(W, H, 6, &rgba)).unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let pdf = Path::new(args.get(1).expect("uso: capas plano.pdf [salida]"));
    let out = Path::new(args.get(2).map(String::as_str).unwrap_or("."));
    std::fs::create_dir_all(out).unwrap();
    let mut v = Viewer::open(pdf, Box::new(|| {})).expect("abrir");
    let mut panel = LayerPanel::new();
    panel.open = true;
    let mut fb = vec![0u32; (W * H) as usize];
    let mut view = vec![0u32; (W * H) as usize];

    let t = settle(&mut v, &mut panel, &mut fb, &mut view);
    println!("Página nítida con el panel: {:.0} ms", t.as_secs_f64() * 1e3);
    save(&fb, &out.join("capas_1.png"));

    // Dibujar el panel solo (con 200+ capas) debe ser instantáneo.
    let layers = v.layers();
    let rows = group_layers(&layers);
    println!("{} capas, {} nombres distintos", layers.len(), rows.len());
    let t = Instant::now();
    for _ in 0..20 {
        let mut cv = Canvas {
            px: &mut fb,
            w: W as usize,
            h: H as usize,
        };
        panel.draw(&mut cv, (W - panel.width(SCALE)) as i32, &rows, None, SCALE);
    }
    println!(
        "Dibujar el panel ({} filas): {:.2} ms",
        rows.len(),
        t.elapsed().as_secs_f64() * 1e3 / 20.0
    );

    // Apaga las capas de texto (las que tienen "TEXT" o "ANNO" en el nombre).
    let changes: Vec<_> = layers
        .iter()
        .filter(|l| {
            let n = l.name.to_uppercase();
            l.visible && (n.contains("TEXT") || n.contains("ANNO"))
        })
        .map(|l| (l.id, false))
        .collect();
    let t = Instant::now();
    v.set_layers(&changes);
    let first = Instant::now();
    frame(&mut v, &mut panel, &mut fb, &mut view);
    let first = first.elapsed();
    let rest = settle(&mut v, &mut panel, &mut fb, &mut view);
    println!(
        "Apagar {} capas de texto: primer fotograma {:.1} ms (con la imagen anterior), nítido en {:.0} ms",
        changes.len(),
        first.as_secs_f64() * 1e3,
        (t.elapsed()).as_secs_f64() * 1e3
    );
    let _ = rest;
    save(&fb, &out.join("capas_2.png"));

    // Ocultar todas y volver a mostrarlas.
    let all: Vec<_> = v.layers().iter().map(|l| (l.id, false)).collect();
    v.set_layers(&all);
    let t = settle(&mut v, &mut panel, &mut fb, &mut view);
    println!("Ocultar todas: nítido en {:.0} ms", t.as_secs_f64() * 1e3);
    save(&fb, &out.join("capas_3.png"));
}
