//! Extracción y búsqueda de texto.

use motor::render::extract_text;
use motor::render::geom::Pt;
use motor::Document;

fn build_pdf() -> Vec<u8> {
    // WinAnsi: í = 0xED, ó = 0xF3, ñ = 0xF1.
    let mut content: Vec<u8> = Vec::new();
    content.extend_from_slice(b"BT /F1 12 Tf 72 700 Td (Hola mundo) Tj 0 -16 Td [(Ca) 20 (nci) -10 (");
    content.extend_from_slice(&[0xF3]);
    content.extend_from_slice(b"n del ni");
    content.extend_from_slice(&[0xF1]);
    content.extend_from_slice(b"o) ] TJ ET\n");
    content.extend_from_slice(b"BT /F1 12 Tf 3 Tr 72 650 Td (texto invisible OCR) Tj ET\n");
    content.extend_from_slice(b"BT /F1 10 Tf 0 1 -1 0 300 300 Tm (vertical) Tj ET\n");
    content.extend_from_slice(b"BT /F1 12 Tf 72 900 Td (fuera de la pagina) Tj ET\n");
    content.extend_from_slice(b"q /X Do Q\n");
    let form = b"BT /F1 12 Tf 72 600 Td (dentro de un formulario) Tj ET";
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> /XObject << /X 6 0 R >> >> /Contents 4 0 R >>".to_vec(),
        [format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(), &content, b"\nendstream"].concat(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        [
            format!("<< /Type /XObject /Subtype /Form /BBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Length {} >>\nstream\n", form.len()).as_bytes(),
            form,
            b"\nendstream",
        ]
        .concat(),
    ];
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

#[test]
fn texto_en_orden_con_acentos() {
    let doc = Document::from_bytes(build_pdf()).unwrap();
    let page = doc.page(0).unwrap();
    let t = extract_text(&doc, &page).unwrap();
    assert_eq!(
        t.text(),
        "Hola mundo\nCanción del niño\ntexto invisible OCR\nvertical\ndentro de un formulario"
    );
}

#[test]
fn buscar_sin_acentos_ni_mayusculas() {
    let doc = Document::from_bytes(build_pdf()).unwrap();
    let t = extract_text(&doc, &doc.page(0).unwrap()).unwrap();
    let m = t.search("CANCION");
    assert_eq!(m.len(), 1);
    // El resultado está en la segunda línea (base en y = 684), a partir de x = 72.
    let q = m[0].quads[0];
    assert!((q[0].x - 72.0).abs() < 0.5 && q[0].y < 684.0 && q[3].y > 684.0);
    assert_eq!(t.search("niño").len(), 1);
    assert_eq!(t.search("nino").len(), 0); // la ñ no se confunde con la n
    assert_eq!(t.search("mundo canción").len(), 1); // a través del salto de línea
    assert_eq!(t.search("pagina").len(), 0); // lo de fuera de la página no cuenta
    assert_eq!(t.search("ocr").len(), 1); // el texto invisible sí (OCR de escaneos)
}

#[test]
fn seleccion_por_posicion() {
    let doc = Document::from_bytes(build_pdf()).unwrap();
    let t = extract_text(&doc, &doc.page(0).unwrap()).unwrap();
    // Desde antes de "Hola" hasta la mitad de "mundo".
    let a = t.caret_near(Pt::new(70.0, 704.0), 20.0).unwrap();
    let b = t.caret_near(Pt::new(118.0, 704.0), 20.0).unwrap();
    let s = t.range_text(a.min(b), a.max(b));
    assert!(s.starts_with("Hola m"), "{s}");
    assert!(!s.contains('\n'));
}
