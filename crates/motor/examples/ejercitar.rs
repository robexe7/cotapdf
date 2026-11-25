//! Hace con un PDF lo mismo que el test de robustez, diciendo cada paso antes
//! de darlo (para encontrar dónde se cuelga o falla un fichero roto).
//!
//!   cargo run --release -p motor --example ejercitar -- roto.pdf

use std::io::Write;

fn paso(s: &str) {
    eprintln!("→ {s}");
    let _ = std::io::stderr().flush();
}

fn main() {
    let path = std::env::args().nth(1).expect("falta el PDF");
    let bytes = std::fs::read(&path).unwrap();
    paso("abrir");
    let Ok(doc) = motor::Document::from_bytes(bytes) else {
        eprintln!("no se abre (error normal)");
        return;
    };
    let n = doc.page_count().min(3);
    paso(&format!("{} páginas", doc.page_count()));
    for i in 0..n {
        paso(&format!("página {} · leer", i + 1));
        let Ok(page) = doc.page(i) else { continue };
        paso(&format!("página {} · dibujo + texto", i + 1));
        if let Ok((list, _)) = motor::render::build_display_list_and_text(&doc, &page) {
            paso(&format!("página {} · pintar ({} elementos)", i + 1, list.items.len()));
            let _ = motor::render::render_page_parallel(&list, &page, 0.2, 128, 1);
        }
        paso(&format!("página {} · anotaciones", i + 1));
        let _ = motor::annot::list(&doc, i);
    }
    paso("campos");
    let _ = motor::forms::fields(&doc);
    paso("capas");
    let _ = doc.layers();
    paso("fin");
}
