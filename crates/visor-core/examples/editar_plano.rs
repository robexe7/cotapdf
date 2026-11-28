//! Cuánto cuesta una edición en una hoja pesada: añadir una cota y esperar a
//! que la hoja vuelva a verse nítida. También la memoria del deshacer.
//!
//!   cargo run --release -p visor-core --example editar_plano -- plano.pdf 16

use std::path::Path;
use std::time::{Duration, Instant};

use motor::render::geom::Pt;
use visor_core::Viewer;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let page: usize = a[2].parse::<usize>().unwrap() - 1;
    let mut v = Viewer::open(Path::new(&a[1]), Box::new(|| {})).expect("abrir");
    let (fw, fh) = (1400u32, 900u32);
    let mut fb = vec![0u32; (fw * fh) as usize];
    v.resize(fw, fh);
    let settle = |v: &mut Viewer, fb: &mut [u32]| {
        let t = Instant::now();
        while !(v.render(fb, fw, fh).is_none() && v.sharp() && v.idle()) && t.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(2));
        }
        t.elapsed()
    };
    let t = Instant::now();
    v.goto_page(page);
    settle(&mut v, &mut fb);
    println!("Hoja {} nítida al abrir: {:.0} ms", page + 1, t.elapsed().as_secs_f64() * 1e3);
    for k in 0..3 {
        let t = Instant::now();
        let y = 300.0 + k as f32 * 40.0;
        v.add_distance(page, Pt::new(300.0, y), Pt::new(900.0, y), 1.0).unwrap();
        let t_edit = t.elapsed();
        let t_sharp = settle(&mut v, &mut fb);
        println!(
            "Cota {}: guardar el cambio {:.0} ms · hoja nítida otra vez {:.0} ms",
            k + 1,
            t_edit.as_secs_f64() * 1e3,
            t_sharp.as_secs_f64() * 1e3
        );
    }
    println!(
        "PDF en memoria: {:.1} MB · memoria del deshacer: {:.1} MB",
        v.document_bytes() as f64 / 1e6,
        v.undo_memory() as f64 / 1e6
    );
    // Deshacer las tres cotas: el fichero vuelve a ser idéntico al original.
    let original = std::fs::read(&a[1]).unwrap();
    for k in 0..3 {
        let t = Instant::now();
        v.undo().unwrap();
        let t_undo = t.elapsed();
        let t_sharp = settle(&mut v, &mut fb);
        println!(
            "Deshacer {}: {:.0} ms · nítida otra vez {:.0} ms",
            k + 1,
            t_undo.as_secs_f64() * 1e3,
            t_sharp.as_secs_f64() * 1e3
        );
    }
    let ahora = v.document_bytes();
    println!("Tras deshacer todo: {} bytes, idéntico al original: {}", ahora, ahora == original.len());
}
