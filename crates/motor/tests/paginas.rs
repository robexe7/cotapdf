//! Organizar páginas: girar, borrar, mover, insertar de otro PDF y extraer.
//! Se comprueba que cada página resultante se pinta igual que la original.

use motor::pages::{all_pages, extract, rebuild, PageSpec, PageSrc};
use motor::render::{build_display_list, render_page_parallel};
use motor::Document;

fn fixture(name: &str) -> Document {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    Document::from_bytes(std::fs::read(p).unwrap()).unwrap()
}

/// Píxeles de una página (a media escala).
fn pixels(doc: &Document, i: usize) -> (u32, u32, Vec<u8>) {
    let p = doc.page(i).unwrap();
    let list = build_display_list(doc, &p).unwrap();
    let pix = render_page_parallel(&list, &p, 0.5, 256, 2);
    (pix.width, pix.height, pix.data)
}

#[test]
fn borrar_y_mover() {
    let doc = fixture("degradados.pdf"); // 9 páginas
    // Quitar la 1 y la 4, y poner la última delante.
    let specs: Vec<PageSpec> = [8, 1, 2, 4, 5, 6, 7].iter().map(|&i| PageSpec::own(i)).collect();
    let out = Document::from_bytes(rebuild(&doc, None, &specs).unwrap()).unwrap();
    assert_eq!(out.page_count(), 7);
    for (k, s) in specs.iter().enumerate() {
        let PageSrc::Own(i) = s.src else { unreachable!() };
        assert_eq!(pixels(&out, k), pixels(&doc, i), "página {k}");
    }
}

#[test]
fn girar() {
    let doc = fixture("degradados.pdf");
    let mut specs = all_pages(&doc);
    specs[2].rotate = 90;
    specs[3].rotate = -90;
    let out = Document::from_bytes(rebuild(&doc, None, &specs).unwrap()).unwrap();
    assert_eq!(out.page(2).unwrap().rotate, 90);
    assert_eq!(out.page(3).unwrap().rotate, 270);
    assert_eq!(out.page(0).unwrap().rotate, 0);
    // Girada 90°: el ancho y el alto se intercambian.
    let (w, h, _) = pixels(&doc, 2);
    let (w2, h2, _) = pixels(&out, 2);
    assert_eq!((w2, h2), (h, w));
    // Girar otra vez hasta 360° la deja como estaba.
    let mut specs = all_pages(&out);
    specs[2].rotate = 270;
    let back = Document::from_bytes(rebuild(&out, None, &specs).unwrap()).unwrap();
    assert_eq!(back.page(2).unwrap().rotate, 0);
    assert_eq!(pixels(&back, 2), pixels(&doc, 2));
}

#[test]
fn insertar_paginas_de_otro_pdf() {
    let doc = fixture("degradados.pdf");
    let other = fixture("transparencias.pdf"); // 4 páginas
    // Después de la primera: las 4 del otro (la segunda girada).
    let mut specs = vec![PageSpec::own(0)];
    for i in 0..4 {
        specs.push(PageSpec {
            src: PageSrc::Other(i),
            rotate: 0,
        });
    }
    specs.extend((1..9).map(PageSpec::own));
    let out = Document::from_bytes(rebuild(&doc, Some(&other), &specs).unwrap()).unwrap();
    assert_eq!(out.page_count(), 13);
    assert_eq!(pixels(&out, 0), pixels(&doc, 0));
    for i in 0..4 {
        assert_eq!(pixels(&out, 1 + i), pixels(&other, i), "insertada {i}");
    }
    assert_eq!(pixels(&out, 12), pixels(&doc, 8));
}

#[test]
fn extraer_a_un_pdf_nuevo() {
    let doc = fixture("degradados.pdf");
    let bytes = extract(&doc, &[5, 2]).unwrap();
    // PDF nuevo desde cero, más pequeño que el original.
    assert!(bytes.starts_with(b"%PDF-1.7"));
    assert!(bytes.len() < doc.data().len());
    let out = Document::from_bytes(bytes).unwrap();
    assert!(!out.was_repaired());
    assert_eq!(out.page_count(), 2);
    assert_eq!(pixels(&out, 0), pixels(&doc, 5));
    assert_eq!(pixels(&out, 1), pixels(&doc, 2));
}
