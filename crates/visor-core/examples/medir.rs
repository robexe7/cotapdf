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
    let v = Viewer::open(Path::new(&a[1]), Box::new(|| {})).expect("abrir");
    let doc = motor::Document::open(Path::new(&a[1])).unwrap();
    for page in 0..v.page_count() {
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
        let snap = m.geom.snap(c, 30.0);
        let st = t1.elapsed();
        println!(
            "hoja {:>2}: {:<45} 100 pt = {:<9} análisis {:>6.0} ms · imán {:?} en {:.2} ms",
            page + 1,
            format!("{} ({:?})", s.ratio, s.source),
            s.fmt_distance(100.0),
            el.as_secs_f64() * 1e3,
            snap.map(|s| s.kind),
            st.as_secs_f64() * 1e3
        );
    }
}
