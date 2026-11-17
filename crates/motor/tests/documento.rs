use motor::Document;

/// Construye un PDF mínimo con `n` páginas hijas directas de la raíz.
/// Algunas páginas tienen /Rotate y la raíz define el /MediaBox heredado.
fn build_pdf(n: usize) -> Vec<u8> {
    let mut bodies: Vec<String> = Vec::new();
    bodies.push("<< /Type /Catalog /Pages 2 0 R >>".into());
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 3 + i)).collect();
    bodies.push(format!(
        "<< /Type /Pages /Kids [{}] /Count {} /MediaBox [0 0 100 200] >>",
        kids.join(" "),
        n
    ));
    for i in 0..n {
        let rot = if i % 3 == 0 { " /Rotate 90" } else { "" };
        bodies.push(format!("<< /Type /Page /Parent 2 0 R /Idx {i}{rot} >>"));
    }
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, b) in bodies.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", i + 1, b).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f\r\n", bodies.len() + 1).as_bytes(),
    );
    for o in &offsets {
        out.extend_from_slice(format!("{o:010} 00000 n\r\n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            bodies.len() + 1,
            xref
        )
        .as_bytes(),
    );
    out
}

#[test]
fn abre_y_localiza_paginas() {
    let doc = Document::from_bytes(build_pdf(50)).unwrap();
    assert_eq!(doc.version(), "1.4");
    assert_eq!(doc.page_count(), 50);
    assert!(!doc.was_repaired());
    for i in [0usize, 1, 25, 49] {
        let p = doc.page(i).unwrap();
        assert_eq!(p.dict.get_int(b"Idx"), Some(i as i64));
        assert_eq!(p.media_box.width(), 100.0);
        assert_eq!(p.media_box.height(), 200.0);
        let expected_rot = if i % 3 == 0 { 90 } else { 0 };
        assert_eq!(p.rotate, expected_rot);
    }
    assert!(doc.page(50).is_err());
}

#[test]
fn repara_tabla_xref_corrupta() {
    let mut pdf = build_pdf(10);
    // Estropeamos el desplazamiento de startxref.
    let pos = pdf.windows(9).rposition(|w| w == b"startxref").unwrap();
    pdf.truncate(pos);
    pdf.extend_from_slice(b"startxref\n12\n%%EOF\n");
    let doc = Document::from_bytes(pdf).unwrap();
    assert!(doc.was_repaired());
    assert_eq!(doc.page_count(), 10);
    assert_eq!(doc.page(9).unwrap().dict.get_int(b"Idx"), Some(9));
}

#[test]
fn repara_desplazamientos_desfasados() {
    let mut pdf = build_pdf(5);
    // Insertamos basura al principio: todos los desplazamientos quedan mal.
    let mut shifted = b"%PDF-1.4\n% basura basura basura\n".to_vec();
    shifted.extend_from_slice(&pdf.split_off(9));
    let doc = Document::from_bytes(shifted).unwrap();
    assert_eq!(doc.page_count(), 5);
    assert_eq!(doc.page(4).unwrap().dict.get_int(b"Idx"), Some(4));
}
