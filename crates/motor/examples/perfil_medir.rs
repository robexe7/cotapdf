//! Tiempo de cada paso del análisis para medir (display list, geometría,
//! texto, detección de escala) en unas hojas.
//!
//!   cargo run --release -p motor --example perfil_medir -- plano.pdf 16 4 1

use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let doc = motor::Document::open(std::path::Path::new(&a[1])).unwrap();
    for n in &a[2..] {
        let i: usize = n.parse::<usize>().unwrap() - 1;
        let pg = doc.page(i).unwrap();
        let t = Instant::now();
        let list = motor::render::build_display_list(&doc, &pg).unwrap();
        let t_list = t.elapsed();
        let t = Instant::now();
        let geom = motor::snap::Geometry::from_display_list(&list);
        let t_geom = t.elapsed();
        let t = Instant::now();
        let text = motor::render::extract_text(&doc, &pg).unwrap();
        let t_text = t.elapsed();
        let t = Instant::now();
        let (list2, text2) = motor::render::build_display_list_and_text(&doc, &pg).unwrap();
        let t_both = t.elapsed();
        assert_eq!(text2.text(), text.text(), "el texto en una pasada debe ser el mismo");
        assert_eq!(list2.items.len(), list.items.len());
        let t = Instant::now();
        let (w, h) = pg.size();
        let found = motor::measure::detect_scales(&text, &geom, w.max(h));
        let t_det = t.elapsed();
        let t = Instant::now();
        let quick = motor::measure::detect_scales(&text, &motor::snap::ListSegments(&list), w.max(h));
        let t_quick = t.elapsed();
        assert_eq!(quick, found, "sin índice debe salir lo mismo");
        let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
        println!(
            "hoja {:>2}: display list {:>6.0} ms · geometría {:>6.0} ms ({} líneas) · texto {:>6.0} ms ({} letras) · detectar {:>5.1} ms · {} escalas · dibujo+texto en una pasada {:>6.0} ms · escala sin índice {:>5.1} ms",
            i + 1,
            ms(t_list),
            ms(t_geom),
            geom.len(),
            ms(t_text),
            text.chars.len(),
            ms(t_det),
            found.len(),
            ms(t_both),
            ms(t_quick)
        );
    }
}
