//! Anotaciones: marcas de texto, notas, formas; listar, mover y borrar.

use motor::annot::{self, Markup, Shape};
use motor::render::geom::Pt;
use motor::render::{build_display_list, extract_text, render_page_parallel};
use motor::Document;

fn pdf() -> Vec<u8> {
    let content = b"BT /F1 24 Tf 72 700 Td (Texto de prueba) Tj ET";
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_vec(),
        [format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(), content, b"\nendstream"].concat(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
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
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// Color del píxel (x, y) de la página (coordenadas PDF).
fn px(bytes: &[u8], x: f32, y: f32) -> [u8; 3] {
    let d = Document::from_bytes(bytes.to_vec()).unwrap();
    let page = d.page(0).unwrap();
    let list = build_display_list(&d, &page).unwrap();
    let pix = render_page_parallel(&list, &page, 1.0, 256, 2);
    let i = (((792.0 - y) as usize) * pix.width as usize + x as usize) * 4;
    [pix.data[i], pix.data[i + 1], pix.data[i + 2]]
}

fn is_red(c: [u8; 3]) -> bool {
    c[0] > 150 && c[1] < 100 && c[2] < 100
}

#[test]
fn subrayar_tachar_y_ondulado() {
    let doc = Document::from_bytes(pdf()).unwrap();
    let t = extract_text(&doc, &doc.page(0).unwrap()).unwrap();
    let m = &t.search("prueba")[0];
    let q = m.quads[0];
    let h = q[3].y - q[0].y;
    let red = [0.9, 0.0, 0.0];
    for (kind, name, at) in [
        (Markup::Underline, "Underline", 0.12),
        (Markup::StrikeOut, "StrikeOut", 0.45),
        (Markup::Squiggly, "Squiggly", 0.085),
    ] {
        let b = annot::add_markup(&doc, 0, &m.quads, kind, red).unwrap();
        assert!(String::from_utf8_lossy(&b).contains(&format!("/Subtype /{name}")));
        // Buscar la línea roja en una columna del medio de la palabra.
        let x = (q[0].x + q[1].x) / 2.0;
        let y = q[0].y + h * at;
        let hit = (-2..=2).any(|k| is_red(px(&b, x + k as f32 * 0.7, y)));
        assert!(hit, "{name}: no se ve la línea");
        // Y no tapa toda la palabra (no es un resaltado).
        assert!(!is_red(px(&b, x, q[0].y + h * 0.85)), "{name}: pinta demasiado");
    }
}

#[test]
fn nota_y_formas_se_ven_y_se_listan() {
    let doc = Document::from_bytes(pdf()).unwrap();
    let red = [0.9, 0.0, 0.0];
    let b = annot::add_note(&doc, 0, Pt::new(400.0, 600.0), "Revisar esta cota", [1.0, 0.85, 0.2]).unwrap();
    let d = Document::from_bytes(b).unwrap();
    let b = annot::add_shape(&d, 0, Shape::Rect, Pt::new(100.0, 100.0), Pt::new(200.0, 160.0), 2.0, red, None).unwrap();
    let d = Document::from_bytes(b).unwrap();
    let b = annot::add_shape(&d, 0, Shape::Ellipse, Pt::new(300.0, 100.0), Pt::new(400.0, 200.0), 2.0, red, Some([0.2, 0.4, 1.0])).unwrap();
    let d = Document::from_bytes(b).unwrap();
    let b = annot::add_shape(&d, 0, Shape::Arrow, Pt::new(100.0, 400.0), Pt::new(250.0, 400.0), 2.0, red, None).unwrap();

    // Se pintan.
    assert!(px(&b, 405.0, 590.0)[2] < 120, "la nota no se ve"); // amarillo
    assert!(is_red(px(&b, 150.0, 100.0)), "el rectángulo no se ve");
    assert!(px(&b, 150.0, 130.0)[1] > 200, "el rectángulo no debe rellenarse");
    assert!(px(&b, 350.0, 150.0)[2] > 200, "la elipse no se rellena");
    assert!(is_red(px(&b, 175.0, 400.0)), "la flecha no se ve");
    assert!(is_red(px(&b, 246.0, 401.5)) || is_red(px(&b, 245.0, 402.0)), "falta la punta");

    // Se listan con su tipo y su comentario.
    let d = Document::from_bytes(b).unwrap();
    let l = annot::list(&d, 0).unwrap();
    let kinds: Vec<&str> = l.iter().map(|a| a.subtype.as_str()).collect();
    assert_eq!(kinds, ["Text", "Square", "Circle", "Line"]);
    assert_eq!(l[0].contents, "Revisar esta cota");
    assert!(l.iter().all(|a| a.is_markup()));
    let sq = &l[1];
    assert_eq!(sq.rect, [99.0, 99.0, 201.0, 161.0]);
}

#[test]
fn mover_borrar_y_comentar() {
    let doc = Document::from_bytes(pdf()).unwrap();
    let red = [0.9, 0.0, 0.0];
    let b = annot::add_shape(&doc, 0, Shape::Rect, Pt::new(100.0, 100.0), Pt::new(200.0, 160.0), 2.0, red, None).unwrap();
    let d = Document::from_bytes(b).unwrap();
    let stroke: Vec<Pt> = (0..10).map(|i| Pt::new(300.0 + i as f32 * 5.0, 300.0)).collect();
    let b = annot::add_ink(&d, 0, &[stroke], 2.0, red).unwrap();
    let d = Document::from_bytes(b).unwrap();
    let l = annot::list(&d, 0).unwrap();
    let (sq, ink) = (l[0].id, l[1].id);

    // Mover el rectángulo 50 a la derecha y 20 arriba.
    let b = annot::translate(&d, sq, 50.0, 20.0).unwrap();
    assert!(is_red(px(&b, 200.0, 120.0)), "no se ha movido");
    assert!(!is_red(px(&b, 100.0, 130.0)), "sigue en el sitio viejo");
    let d = Document::from_bytes(b).unwrap();
    assert_eq!(annot::list(&d, 0).unwrap()[0].rect, [149.0, 119.0, 251.0, 181.0]);

    // Mover la tinta también mueve su InkList.
    let b = annot::translate(&d, ink, 0.0, -100.0).unwrap();
    let d = Document::from_bytes(b).unwrap();
    let o = d.get(ink).unwrap();
    let il = o.as_dict().unwrap().get(b"InkList").unwrap().as_array().unwrap()[0].as_array().unwrap()[1].as_f64();
    assert_eq!(il, Some(200.0));
    assert!(is_red(px(d.data(), 320.0, 200.0)));

    // Comentario.
    let b = annot::set_contents(&d, sq, "Ampliar ventana").unwrap();
    let d = Document::from_bytes(b).unwrap();
    assert_eq!(annot::list(&d, 0).unwrap()[0].contents, "Ampliar ventana");

    // Borrar.
    let b = annot::delete(&d, 0, sq).unwrap();
    assert!(!is_red(px(&b, 200.0, 120.0)), "sigue viéndose tras borrar");
    let d = Document::from_bytes(b).unwrap();
    let l = annot::list(&d, 0).unwrap();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].id, ink);
    assert!(annot::delete(&d, 0, sq).is_err());
}

#[test]
fn tapar_y_cambiar_tamano() {
    let doc = Document::from_bytes(pdf()).unwrap();
    let t = extract_text(&doc, &doc.page(0).unwrap()).unwrap();
    let q = t.search("prueba")[0].quads[0];
    let (cx, cy) = ((q[0].x + q[1].x) / 2.0, (q[0].y + q[3].y) / 2.0);
    // Antes hay letra oscura en algún punto de la palabra.
    let dark = |b: &[u8]| (0..30).any(|k| px(b, q[0].x + k as f32 * 2.5, cy)[0] < 100);
    assert!(dark(&pdf()));
    // Tapar la palabra: ya no se ve nada oscuro ahí.
    let b = annot::add_cover(&doc, 0, Pt::new(q[0].x - 2.0, q[0].y - 2.0), Pt::new(q[1].x + 2.0, q[3].y + 2.0), [1.0; 3]).unwrap();
    assert!(!dark(&b), "la palabra sigue viéndose");
    assert_eq!(px(&b, cx, cy), [255, 255, 255]);
    let d = Document::from_bytes(b).unwrap();
    let l = annot::list(&d, 0).unwrap();
    assert!(l[0].is_cover() && l[0].resizable());
    // El texto sigue en el PDF (tapar no es borrar).
    assert!(!extract_text(&d, &d.page(0).unwrap()).unwrap().search("prueba").is_empty());

    // Encoger el tapado a la mitad izquierda: la mitad derecha vuelve a verse.
    let r = l[0].rect;
    let b = annot::set_rect(&d, l[0].id, [r[0], r[1], (r[0] + r[2]) / 2.0, r[3]]).unwrap();
    let right_dark = (0..20).any(|k| px(&b, cx + 4.0 + k as f32 * 2.0, cy)[0] < 100);
    assert!(right_dark, "al encoger, lo de la derecha debería verse");
    let d = Document::from_bytes(b).unwrap();
    let l2 = annot::list(&d, 0).unwrap();
    assert!((l2[0].rect[2] - (r[0] + r[2]) / 2.0).abs() < 0.02);
    assert!(l2[0].is_cover());

    // Un rectángulo normal conserva su color y grosor al cambiar de tamaño.
    let b = annot::add_shape(&d, 0, Shape::Rect, Pt::new(100.0, 100.0), Pt::new(200.0, 160.0), 2.0, [0.9, 0.0, 0.0], None).unwrap();
    let d = Document::from_bytes(b).unwrap();
    let sq = annot::list(&d, 0).unwrap().into_iter().find(|a| a.subtype == "Square" && !a.is_cover()).unwrap();
    let b = annot::set_rect(&d, sq.id, [99.0, 99.0, 301.0, 161.0]).unwrap();
    assert!(is_red(px(&b, 300.0, 130.0)), "el borde derecho nuevo no se ve");
    assert!(!is_red(px(&b, 200.0, 130.0)), "sigue el borde viejo");
    // Las líneas no se redimensionan así.
    let b = annot::add_shape(&Document::from_bytes(b).unwrap(), 0, Shape::Line, Pt::new(10.0, 10.0), Pt::new(50.0, 10.0), 1.0, [0.0; 3], None).unwrap();
    let d = Document::from_bytes(b).unwrap();
    let line = annot::list(&d, 0).unwrap().into_iter().find(|a| a.subtype == "Line").unwrap();
    assert!(!line.resizable());
    assert!(annot::set_rect(&d, line.id, [0.0, 0.0, 10.0, 10.0]).is_err());
}

#[test]
fn edit_free_text_updates_appearance() {
    let doc = Document::from_bytes(pdf()).unwrap();
    let b1 = annot::add_free_text(&doc, 0, Pt::new(100.0, 500.0), "Hi", 14.0, [0.0, 0.0, 0.0]).unwrap();
    let d1 = Document::from_bytes(b1.clone()).unwrap();
    let ft = annot::list(&d1, 0).unwrap().into_iter().find(|a| a.subtype == "FreeText").unwrap();
    let old_rect = ft.rect;

    // Update the FreeText annotation with a longer string and verify both /Contents and /AP update.
    let b2 = annot::set_contents(&d1, ft.id, "Updated much longer text").unwrap();
    let d2 = Document::from_bytes(b2.clone()).unwrap();
    let ft2 = annot::list(&d2, 0).unwrap().into_iter().find(|a| a.id == ft.id).unwrap();
    assert_eq!(ft2.contents, "Updated much longer text");
    assert!(ft2.rect[2] > old_rect[2] + 40.0, "FreeText rect should expand for longer text");

    // Verify rendered ink appears beyond the old right edge (appearance stream regenerated).
    let mid_y = ((ft2.rect[1] + ft2.rect[3]) * 0.5) as f32;
    let has_ink_past_old_right = |bytes: &[u8]| {
        (0..40).any(|k| {
            let x = old_rect[2] as f32 + 10.0 + k as f32 * 2.0;
            (-4..=4).any(|dy| px(bytes, x, mid_y + dy as f32)[0] < 120)
        })
    };
    assert!(!has_ink_past_old_right(&b1), "old FreeText should not render past its initial rect");
    assert!(has_ink_past_old_right(&b2), "updated FreeText appearance should render past the old rect");
}
