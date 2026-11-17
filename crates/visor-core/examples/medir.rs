//! Medir en el visor sin ventana: analiza cada hoja en segundo plano y dice
//! qué escala usaría en el centro y si el imán engancha.
//!
//!   cargo run --release -p visor-core --example medir -- plano.pdf

use std::path::Path;
use std::time::{Duration, Instant};

use motor::render::geom::Pt;
use visor_core::Viewer;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut v = Viewer::open(Path::new(&a[1]), Box::new(|| {})).expect("abrir");
    let (fw, fh) = (1400u32, 900u32);
    let mut fb = vec![0u32; (fw * fh) as usize];
    v.resize(fw, fh);
    let doc = motor::Document::open(Path::new(&a[1])).unwrap();
    for page in 0..v.page_count() {
        // Como en la ventana: primero se ve la hoja y luego se pulsa Medir.
        v.goto_page(page);
        let tv = Instant::now();
        while !(v.render(&mut fb, fw, fh).is_none() && v.sharp() && v.idle()) && tv.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(3));
        }
        let t0 = Instant::now();
        v.want_measure(page);
        while v.page_measure(page).is_none() && t0.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let el = t0.elapsed();
        let m = v.page_measure(page).expect("analizada");
        let (w, h) = doc.page(page).unwrap().size();
        let c = Pt::new((w / 2.0) as f32, (h / 2.0) as f32);
        let s = v.measure_scale(page, c);
        // Imán: primer extremo de línea que haya cerca del centro.
        let t1 = Instant::now();
        while m.geom.get().is_none() {
            std::thread::sleep(Duration::from_millis(2));
        }
        let iman = t0.elapsed();
        let snap = m.geom.get().unwrap().snap(c, 30.0);
        let st = t1.elapsed();
        println!(
            "hoja {:>2}: {:<45} 100 pt = {:<9} escala lista en {:>5.0} ms · imán listo en {:>5.0} ms · {:?} en {:.2} ms",
            page + 1,
            format!("{} ({:?})", s.ratio, s.source),
            s.fmt_distance(100.0),
            el.as_secs_f64() * 1e3,
            iman.as_secs_f64() * 1e3,
            snap.map(|s| s.kind),
            st.as_secs_f64() * 1e3
        );
    }
}
