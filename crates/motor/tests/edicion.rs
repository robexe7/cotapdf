//! Edición de texto y guardado incremental.

use motor::edit::{replace_text, EditKind};
use motor::render::extract_text;
use motor::Document;

fn pdf(objs: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f\r\n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n\r\n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n",
            objs.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    [
        format!("<< {dict} /Length {} >>\nstream\n", data.len()).as_bytes(),
        data,
        b"\nendstream",
    ]
    .concat()
}

/// Helvetica estándar (tiene todas las letras de WinAnsi): Tj y TJ.
fn helvetica_pdf() -> Vec<u8> {
    let content = b"BT /F1 12 Tf 72 700 Td (Hola mundo) Tj 0 -16 Td [(Segunda) -250 (l\xEDnea)] TJ ET";
    pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_vec(),
        stream("", content),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
    ])
}

/// Fuente CID cuyo /ToUnicode solo conoce las letras de "Hola" (como un
/// subconjunto incrustado): escribir otras letras obliga a usar el respaldo.
fn subset_pdf() -> Vec<u8> {
    let cmap = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n1 begincodespacerange <0000> <FFFF> endcodespacerange\n4 beginbfchar <0001> <0048> <0002> <006F> <0003> <006C> <0004> <0061> endbfchar\nendcmap CMapName currentdict /CMap defineresource pop end end";
    let content = b"BT /F1 20 Tf 0.8 0 0 rg 72 700 Td <0001000200030004> Tj ET";
    pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_vec(),
        stream("", content),
        b"<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Arial-BoldMT /Encoding /Identity-H /DescendantFonts [6 0 R] /ToUnicode 7 0 R >>".to_vec(),
        b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Arial-BoldMT /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 >>".to_vec(),
        stream("", cmap),
    ])
}

fn text_of(bytes: &[u8]) -> String {
    let doc = Document::from_bytes(bytes.to_vec()).unwrap();
    extract_text(&doc, &doc.page(0).unwrap()).unwrap().text()
}

#[test]
fn editar_con_la_fuente_original() {
    let orig = helvetica_pdf();
    let doc = Document::from_bytes(orig.clone()).unwrap();
    let t = extract_text(&doc, &doc.page(0).unwrap()).unwrap();
    let m = &t.search("mundo")[0];
    let r = replace_text(&doc, 0, m.start, m.end, "amigos y amigas").unwrap();
    assert_eq!(r.kind, EditKind::SameFont);
    // Guardado incremental: el original sigue entero al principio.
    assert!(r.bytes.starts_with(&orig));
    assert_eq!(text_of(&r.bytes), "Hola amigos y amigas\nSegunda línea");

    // Dentro de un TJ y con letras acentuadas.
    let doc = Document::from_bytes(r.bytes).unwrap();
    let t = extract_text(&doc, &doc.page(0).unwrap()).unwrap();
    let m = &t.search("linea")[0];
    let r = replace_text(&doc, 0, m.start, m.end, "canción").unwrap();
    assert_eq!(r.kind, EditKind::SameFont);
    assert_eq!(text_of(&r.bytes), "Hola amigos y amigas\nSegunda canción");
}

#[test]
fn editar_varias_veces_y_entre_cadenas() {
    let doc = Document::from_bytes(helvetica_pdf()).unwrap();
    let t = extract_text(&doc, &doc.page(0).unwrap()).unwrap();
    // "Segunda línea" está repartida en dos cadenas de un TJ.
    let m = &t.search("segunda linea")[0];
    let r = replace_text(&doc, 0, m.start, m.end, "Otra cosa").unwrap();
    assert_eq!(text_of(&r.bytes), "Hola mundo\nOtra cosa");
}

#[test]
fn letras_que_la_fuente_no_tiene_usan_el_respaldo() {
    let doc = Document::from_bytes(subset_pdf()).unwrap();
    let t = extract_text(&doc, &doc.page(0).unwrap()).unwrap();
    assert_eq!(t.text(), "Hola");
    // Con las letras que sí tiene: misma fuente.
    let r = replace_text(&doc, 0, 0, 4, "la").unwrap();
    assert_eq!(r.kind, EditKind::SameFont);
    assert_eq!(text_of(&r.bytes), "la");
    // Con letras nuevas: se quita lo viejo y se escribe con Helvetica-Bold
    // (la original era Arial Bold) en el mismo sitio y color.
    let r = replace_text(&doc, 0, 0, 4, "Adiós").unwrap();
    assert_eq!(r.kind, EditKind::Fallback);
    let doc2 = Document::from_bytes(r.bytes.clone()).unwrap();
    let t2 = extract_text(&doc2, &doc2.page(0).unwrap()).unwrap();
    assert_eq!(t2.text(), "Adiós");
    let q = t2.chars[0].quad;
    assert!((q[0].x - 72.0).abs() < 0.5, "x = {}", q[0].x);
    let s = String::from_utf8_lossy(&r.bytes);
    assert!(s.contains("/Helvetica-Bold"));
    assert!(s.contains("0.8 0 0 rg"));
}

#[test]
fn resaltar_crea_una_anotacion_que_se_ve() {
    use motor::render::{build_display_list, render_page_parallel};
    let doc = Document::from_bytes(helvetica_pdf()).unwrap();
    let t = extract_text(&doc, &doc.page(0).unwrap()).unwrap();
    let m = &t.search("mundo")[0];
    let bytes = motor::annot::add_highlight(&doc, 0, &m.quads, [1.0, 0.85, 0.0]).unwrap();
    let doc2 = Document::from_bytes(bytes).unwrap();
    let page = doc2.page(0).unwrap();
    let s = String::from_utf8_lossy(doc2.data());
    assert!(s.contains("/Subtype /Highlight") && s.contains("/QuadPoints"));
    // Se pinta: un punto del hueco entre letras de "mundo" sale amarillo.
    let list = build_display_list(&doc2, &page).unwrap();
    let pix = render_page_parallel(&list, &page, 1.0, 256, 2);
    let q = m.quads[0];
    let (x, y) = ((q[0].x + 1.0) as usize, (792.0 - (q[0].y + 1.0)) as usize);
    let i = (y * pix.width as usize + x) * 4;
    let c = &pix.data[i..i + 3];
    assert!(c[0] > 200 && c[1] > 170 && c[2] < 80, "color {c:?}");
}

/// Píxel oscuro en (x, y) de la página (coordenadas PDF, página de 792 de alto).
fn dark_at(bytes: &[u8], x: f32, y: f32) -> bool {
    use motor::render::{build_display_list, render_page_parallel};
    let d = Document::from_bytes(bytes.to_vec()).unwrap();
    let page = d.page(0).unwrap();
    let list = build_display_list(&d, &page).unwrap();
    let pix = render_page_parallel(&list, &page, 1.0, 256, 2);
    let (px, py) = (x as usize, (792.0 - y) as usize);
    (py.saturating_sub(2)..py + 3).any(|yy| {
        (px.saturating_sub(2)..px + 3).any(|xx| pix.data[(yy * pix.width as usize + xx) * 4] < 120)
    })
}

#[test]
fn texto_libre_y_firma() {
    use motor::render::geom::Pt;
    let doc = Document::from_bytes(helvetica_pdf()).unwrap();
    // Texto libre arriba a la izquierda en (300, 400).
    let b = motor::annot::add_free_text(&doc, 0, Pt::new(300.0, 400.0), "Recibido el 17/11/2026", 14.0, [0.0, 0.0, 0.0]).unwrap();
    let s = String::from_utf8_lossy(&b);
    assert!(s.contains("/Subtype /FreeText"));
    assert!(dark_at(&b, 305.0, 392.0), "el texto no se ve");
    // Firma: un trazo en zigzag.
    let doc2 = Document::from_bytes(b).unwrap();
    let stroke: Vec<Pt> = (0..20).map(|i| Pt::new(100.0 + i as f32 * 5.0, 200.0 + (i % 2) as f32 * 20.0)).collect();
    let b2 = motor::annot::add_ink(&doc2, 0, &[stroke], 2.0, [0.0, 0.0, 0.6]).unwrap();
    assert!(String::from_utf8_lossy(&b2).contains("/Subtype /Ink"));
    assert!(dark_at(&b2, 100.0, 200.0), "la firma no se ve");
    // Las dos anotaciones siguen ahí.
    let d3 = Document::from_bytes(b2).unwrap();
    let annots = d3.page(0).unwrap().dict.get(b"Annots").cloned().unwrap();
    assert_eq!(d3.resolve(&annots).unwrap().as_array().unwrap().len(), 2);
}
