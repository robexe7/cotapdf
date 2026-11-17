//! Búsqueda y selección sin ventana: busca, salta al primer resultado,
//! selecciona un trozo de texto y guarda la imagen.
//!
//!   cargo run --release -p visor-core --example texto -- libro.pdf "texto" [salida]

use std::path::Path;
use std::time::{Duration, Instant};

use motor::render::pixmap::encode_png;
use visor_core::Viewer;

const W: u32 = 1400;
const H: u32 = 900;

fn settle(v: &mut Viewer, fb: &mut [u32]) {
    let t0 = Instant::now();
    loop {
        let wake = v.render(fb, W, H);
        if wake.is_none() && v.sharp() && v.idle() {
            v.render(fb, W, H);
            return;
        }
        std::thread::sleep(Duration::from_millis(3));
        if t0.elapsed() > Duration::from_secs(20) {
            return;
        }
    }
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
    let pdf = Path::new(&args[1]);
    let query = &args[2];
    let out = Path::new(args.get(3).map(String::as_str).unwrap_or("."));
    std::fs::create_dir_all(out).unwrap();
    let mut fb = vec![0u32; (W * H) as usize];
    let mut v = Viewer::open(pdf, Box::new(|| {})).expect("abrir");
    settle(&mut v, &mut fb);

    let t = Instant::now();
    v.search(query);
    let mut first = None;
    loop {
        v.render(&mut fb, W, H);
        let (n, cur, done, _, _) = v.search_status().unwrap();
        if first.is_none() && cur.is_some() {
            first = Some(t.elapsed());
        }
        if done {
            println!(
                "Buscar \"{query}\": {n} resultados, el primero visible en {:.1} ms, búsqueda completa en {:.1} ms",
                first.unwrap_or_default().as_secs_f64() * 1e3,
                t.elapsed().as_secs_f64() * 1e3
            );
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    settle(&mut v, &mut fb);
    println!(
        "Resultado {:?} en la página {}",
        v.search_status().map(|s| s.1),
        v.current_page() + 1
    );
    save(&fb, &out.join("busqueda.png"));

    // Selección: arrastrar por el centro de la pantalla hasta encontrar texto.
    let mut started = None;
    'outer: for y in (H as i32 / 3..H as i32 * 2 / 3).step_by(6) {
        for x in (200..W as i32 - 200).step_by(10) {
            if v.select_start(x as f64, y as f64) {
                started = Some((x, y));
                break 'outer;
            }
        }
    }
    if let Some((x, y)) = started {
        v.select_to(x as f64 + 400.0, y as f64 + 60.0);
        settle(&mut v, &mut fb);
        println!("Seleccionado:\n{}", copy(&v).0);
        save(&fb, &out.join("seleccion.png"));
    } else {
        println!("No se encontró texto para seleccionar");
    }

    // Seleccionar todo el documento y copiarlo.
    v.select_all();
    let t = Instant::now();
    let (text, pages) = copy(&v);
    println!(
        "Copiar todo: {} caracteres de {pages} páginas en {:.0} ms",
        text.chars().count(),
        t.elapsed().as_secs_f64() * 1e3
    );
}

/// Copia la selección (en segundo plano) y espera al resultado.
fn copy(v: &Viewer) -> (String, usize) {
    let (tx, rx) = std::sync::mpsc::channel();
    v.copy_selection(Box::new(move |s, n| {
        let _ = tx.send((s, n));
    }));
    rx.recv_timeout(Duration::from_secs(60)).unwrap_or_default()
}
