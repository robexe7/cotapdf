//! Añade una medida de cada tipo a una página (para revisarlas con otros
//! programas).
//!
//!   cargo run --release -p motor --example medidas_demo -- entrada.pdf salida.pdf [página]

use motor::measure::Scale;
use motor::medidas::{self, Kind, NewMeasure};
use motor::render::geom::Pt;
use motor::Document;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let page: usize = a.get(3).and_then(|p| p.parse::<usize>().ok()).unwrap_or(1) - 1;
    let mut doc = Document::open(std::path::Path::new(&a[1])).unwrap();
    let sc = Scale::ratio(100.0);
    let p = |x: f32, y: f32| Pt::new(x, y);
    let cases: Vec<(Kind, Vec<Pt>, &str, &str, [f32; 3])> = vec![
        (Kind::Distance, vec![p(80.0, 120.0), p(300.0, 120.0)], "Cotas", "Ancho", [0.0, 0.36, 0.85]),
        (Kind::Polyline, vec![p(80.0, 200.0), p(250.0, 200.0), p(250.0, 300.0), p(350.0, 320.0)], "Muros", "Muro norte", [0.8, 0.2, 0.1]),
        (Kind::Area, vec![p(380.0, 120.0), p(540.0, 120.0), p(540.0, 230.0), p(380.0, 230.0)], "Solados", "Salón", [0.1, 0.6, 0.2]),
        (Kind::Perimeter, vec![p(380.0, 260.0), p(540.0, 260.0), p(540.0, 360.0), p(380.0, 360.0)], "Rodapiés", "Salón", [0.5, 0.2, 0.7]),
        (Kind::Count, vec![p(120.0, 420.0)], "Puertas", "", [0.9, 0.5, 0.0]),
        (Kind::Count, vec![p(160.0, 420.0)], "Puertas", "", [0.9, 0.5, 0.0]),
    ];
    for (kind, pts, group, name, color) in &cases {
        let number = medidas::next_count(&doc, page, group);
        let m = NewMeasure { kind: *kind, points: pts, scale: &sc, px: 1.0, group, name, color: *color, number };
        doc = Document::from_bytes(medidas::add(&doc, page, &m).unwrap()).unwrap();
    }
    std::fs::write(&a[2], doc.data()).unwrap();
    for m in medidas::list(&doc, page) {
        println!("{:<10} {:<10} {:<12} {:>12} {}", m.kind.label(), m.group, m.name, m.label, m.unit);
    }
}
