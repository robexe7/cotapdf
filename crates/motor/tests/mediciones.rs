//! Mediciones: escala del PDF, calibración, cotas y áreas.

use motor::measure::{self, Calibration, Scale, ScaleSource};
use motor::render::geom::Pt;
use motor::render::{build_display_list, render_page_parallel};
use motor::Document;

/// Página de 612×792 con dos zonas de escala: la de abajo a 1:100 en metros
/// y un detalle arriba a la derecha a 1:20.
fn plano() -> Vec<u8> {
    let content = b"0 0 0 RG 1 w 100 100 m 400 100 l S";
    let vp = "/VP [ << /Type /Viewport /BBox [0 0 612 792] /Name (Planta) /Measure << /Type /Measure /Subtype /RL /R (1:100) /X [ << /Type /NumberFormat /U (m) /C 0.0352778 /D 100 >> ] >> >> \
               << /Type /Viewport /BBox [400 600 612 792] /Name (Detalle) /Measure << /Type /Measure /Subtype /RL /R (1:20) /X [ << /U (m) /C 0.00705556 >> ] >> >> ]";
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] {vp} /Contents 4 0 R >>").into_bytes(),
        [format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(), content, b"\nendstream"].concat(),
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

fn px(bytes: &[u8], x: f32, y: f32) -> [u8; 3] {
    let d = Document::from_bytes(bytes.to_vec()).unwrap();
    let page = d.page(0).unwrap();
    let list = build_display_list(&d, &page).unwrap();
    let pix = render_page_parallel(&list, &page, 1.0, 256, 2);
    let i = (((792.0 - y) as usize) * pix.width as usize + x as usize) * 4;
    [pix.data[i], pix.data[i + 1], pix.data[i + 2]]
}

#[test]
fn escala_del_pdf_por_zonas() {
    let doc = Document::from_bytes(plano()).unwrap();
    let s = measure::scale_at(&doc, 0, Pt::new(200.0, 200.0)).unwrap();
    assert_eq!((s.unit.as_str(), s.ratio.as_str(), s.source), ("m", "1:100", ScaleSource::Pdf));
    // 300 pt a 1:100 = 10,58 m.
    assert_eq!(s.fmt_distance(300.0), "10,58 m");
    // En el detalle manda la zona de encima.
    let d = measure::scale_at(&doc, 0, Pt::new(500.0, 700.0)).unwrap();
    assert_eq!(d.ratio, "1:20");
    assert_eq!(d.fmt_distance(300.0), "2,12 m");
}

#[test]
fn calibrar_y_escalas() {
    assert_eq!(measure::parse_calibration("3,5"), Some(Calibration::Length(3.5)));
    assert_eq!(measure::parse_calibration(" 350 cm "), Some(Calibration::Length(3.5)));
    assert_eq!(measure::parse_calibration("3500mm"), Some(Calibration::Length(3.5)));
    assert_eq!(measure::parse_calibration("1:50"), Some(Calibration::Ratio(50.0)));
    assert_eq!(measure::parse_calibration("1/200"), Some(Calibration::Ratio(200.0)));
    assert_eq!(measure::parse_calibration("hola"), None);
    assert_eq!(measure::parse_calibration("0"), None);
    // 1:50 → 1 pt de papel (0,3528 mm) son 17,64 mm reales.
    let s = Scale::ratio(50.0);
    assert_eq!(s.fmt_distance(1000.0), "17,64 m");
    // Calibrar: 283,46 pt (10 cm de papel) son 5 m → 1:50.
    let c = Scale::calibrated(283.4646, 5.0);
    assert_eq!(c.ratio, "≈1:50");
    assert_eq!(c.fmt_distance(283.4646), "5,00 m");
    // Sin escala: milímetros de papel.
    assert_eq!(Scale::paper().fmt_distance(72.0), "25,4 mm");
    // Áreas.
    let sq = [Pt::new(0.0, 0.0), Pt::new(100.0, 0.0), Pt::new(100.0, 100.0), Pt::new(0.0, 100.0)];
    assert_eq!(measure::polygon_area(&sq), 10000.0);
    assert_eq!(Scale::ratio(100.0).fmt_area(10000.0), "12,45 m²");
}

#[test]
fn cota_y_area_como_anotaciones() {
    let doc = Document::from_bytes(plano()).unwrap();
    let s = measure::scale_at(&doc, 0, Pt::new(200.0, 200.0)).unwrap();
    let b = measure::add_distance(&doc, 0, Pt::new(100.0, 100.0), Pt::new(400.0, 100.0), &s, 1.0).unwrap();
    let txt = String::from_utf8_lossy(&b).to_string();
    assert!(txt.contains("/IT /LineDimension") && txt.contains("/Measure"));
    // Se ve la línea azul y la etiqueta (texto azul) encima del centro.
    let c = px(&b, 250.0, 100.0);
    assert!(c[2] > 150 && c[0] < 80, "línea {c:?}");
    let d = Document::from_bytes(b).unwrap();
    let l = motor::annot::list(&d, 0).unwrap();
    assert_eq!(l[0].subtype, "Line");
    assert_eq!(l[0].contents, "10,58 m");

    let poly = [Pt::new(100.0, 200.0), Pt::new(300.0, 200.0), Pt::new(300.0, 400.0), Pt::new(100.0, 400.0)];
    let b = measure::add_area(&d, 0, &poly, &s, 1.0).unwrap();
    assert!(String::from_utf8_lossy(&b).contains("/IT /PolygonDimension"));
    // Relleno translúcido: azulado claro, no blanco ni azul fuerte.
    let c = px(&b, 120.0, 220.0);
    assert!(c[2] > 220 && c[0] < 240 && c[0] > 170, "relleno {c:?}");
    let d = Document::from_bytes(b).unwrap();
    let l = motor::annot::list(&d, 0).unwrap();
    // 200×200 pt a 1:100 = 7,06 × 7,06 m = 49,78 m².
    assert_eq!(l[1].contents, "49,78 m²");
}

/// Hoja con una barra de escala gráfica 1:1000 (0-10-50-100 m) con su rótulo
/// debajo, pendientes "1:20" sueltas que no son escalas y un detalle a otra
/// escala con su rótulo "ESCALA 1:200".
fn plano_con_barra() -> Vec<u8> {
    let k = 72.0 / 25.4; // pt por metro a 1:1000 (1 m = 1 mm de papel)
    let (x0, y0) = (100.0, 100.0);
    let mut c = String::from("0 0 0 RG 0.5 w\n");
    // Bordes de la barra y tramos negros alternos.
    c += &format!("{x0} {y0} m {} {y0} l S {x0} {} m {} {} l S\n", x0 + 100.0 * k, y0 + 5.0, x0 + 100.0 * k, y0 + 5.0);
    for (a, b) in [(0.0, 10.0), (20.0, 30.0), (50.0, 100.0)] {
        c += &format!("0 0 0 rg {} {y0} {} 5 re f\n", x0 + a * k, (b - a) * k);
    }
    for v in [0.0, 10.0, 20.0, 30.0, 40.0, 50.0, 100.0] {
        c += &format!("{} {y0} m {} {} l S\n", x0 + v * k, x0 + v * k, y0 + 5.0);
    }
    // Números encima (centrados en su marca) y el rótulo debajo.
    let label = |t: &str, x: f64, y: f64| format!("BT /F1 8 Tf {} {y} Td ({t}) Tj ET\n", x - t.len() as f64 * 2.2);
    for (t, v) in [("0", 0.0), ("10", 10.0), ("50", 50.0), ("100", 100.0)] {
        c += &label(t, x0 + v * k, y0 + 8.0);
    }
    c += &label("m", x0 + 100.0 * k + 12.0, y0 + 8.0);
    c += &label("1:1000", x0 + 10.0, y0 - 12.0);
    // Pendientes de rampa (no son escalas).
    c += &label("1:20", 400.0, 500.0);
    c += &label("1:12", 420.0, 520.0);
    // Detalle a otra escala.
    c += "BT /F1 9 Tf 450 700 Td (ESCALA 1:200) Tj ET\n";
    let c = c.into_bytes();
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_vec(),
        [format!("<< /Length {} >>\nstream\n", c.len()).as_bytes(), &c, b"\nendstream"].concat(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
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

fn detectar(bytes: Vec<u8>) -> (Document, Vec<measure::Detected>) {
    let doc = Document::from_bytes(bytes).unwrap();
    let pg = doc.page(0).unwrap();
    let list = build_display_list(&doc, &pg).unwrap();
    let geom = motor::snap::Geometry::from_display_list(&list);
    let text = motor::render::extract_text(&doc, &pg).unwrap();
    let found = measure::detect_scales(&text, &geom, 792.0);
    (doc, found)
}

#[test]
fn detecta_barra_y_rotulos_por_zonas() {
    let (_, found) = detectar(plano_con_barra());
    let bars: Vec<_> = found.iter().filter(|d| d.scale.source == ScaleSource::Bar).collect();
    assert_eq!(bars.len(), 1, "{found:#?}");
    let b = &bars[0].scale;
    assert_eq!(b.ratio, "1:1000");
    assert_eq!(b.fmt_distance(72.0 / 25.4 * 100.0), "100,0 m");
    // El rótulo del detalle sí; las pendientes no.
    let texts: Vec<&str> = found.iter().filter(|d| d.scale.source == ScaleSource::Text).map(|d| d.scale.ratio.as_str()).collect();
    assert_eq!(texts, ["1:200"]);
    // Cada zona usa la suya.
    assert_eq!(measure::pick(&found, Pt::new(200.0, 150.0)).unwrap().scale.ratio, "1:1000");
    assert_eq!(measure::pick(&found, Pt::new(470.0, 650.0)).unwrap().scale.ratio, "1:200");
}

#[test]
fn calibrar_una_hoja_se_guarda_en_el_pdf() {
    let doc = Document::from_bytes(plano_con_barra()).unwrap();
    assert!(measure::scale_at(&doc, 0, Pt::new(10.0, 10.0)).is_none());
    let s = Scale::calibrated(283.4646, 5.0);
    let b = measure::set_page_scale(&doc, 0, &s).unwrap();
    let d = Document::from_bytes(b).unwrap();
    let got = measure::scale_at(&d, 0, Pt::new(10.0, 10.0)).unwrap();
    assert_eq!(got.source, ScaleSource::Calibrated);
    assert_eq!(got.fmt_distance(283.4646), "5,00 m");
    // Recalibrar sustituye la anterior (no se acumulan).
    let b2 = measure::set_page_scale(&d, 0, &Scale::ratio(100.0)).unwrap();
    let d2 = Document::from_bytes(b2).unwrap();
    let vp = d2.page(0).unwrap().dict.get(b"VP").cloned().unwrap();
    assert_eq!(d2.resolve(&vp).unwrap().as_array().unwrap().len(), 1);
    assert_eq!(measure::scale_at(&d2, 0, Pt::new(1.0, 1.0)).unwrap().ratio, "1:100");
}
