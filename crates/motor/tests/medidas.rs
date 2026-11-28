//! Medidas como datos: tipos, grupos, totales, recálculo de escala,
//! medidas de otros programas y exportación para Excel.

use motor::measure::Scale;
use motor::medidas::{self, Kind, NewMeasure};
use motor::render::geom::Pt;
use motor::Document;

fn pdf() -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 600] >>",
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(b"xref\n0 4\n0000000000 65535 f\r\n");
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n\r\n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n").as_bytes());
    out
}

/// 1:100: 1 pt de papel = 0,0352778 m.
fn s100() -> Scale {
    Scale::ratio(100.0)
}

fn p(x: f32, y: f32) -> Pt {
    Pt::new(x, y)
}

fn add(doc: &Document, kind: Kind, pts: &[Pt], group: &str, name: &str, number: usize) -> Document {
    let sc = s100();
    let m = NewMeasure { kind, points: pts, scale: &sc, px: 1.0, group, name, color: [0.8, 0.1, 0.1], number };
    Document::from_bytes(medidas::add(doc, 0, &m).unwrap()).unwrap()
}

#[test]
fn tipos_de_medida_y_sus_valores() {
    let k = 72.0 / 0.0254 / 100.0; // pt por metro a 1:100
    let d = Document::from_bytes(pdf()).unwrap();
    // Polilínea en L: 3 m + 4 m.
    let d = add(&d, Kind::Polyline, &[p(100.0, 100.0), p(100.0 + 3.0 * k, 100.0), p(100.0 + 3.0 * k, 100.0 + 4.0 * k)], "Muros", "Muro norte", 1);
    // Rectángulo de 5 x 2 m: área 10 m², perímetro 14 m.
    let r = [p(50.0, 300.0), p(50.0 + 5.0 * k, 300.0), p(50.0 + 5.0 * k, 300.0 + 2.0 * k), p(50.0, 300.0 + 2.0 * k)];
    let d = add(&d, Kind::Area, &r, "Solados", "Salón", 1);
    let d = add(&d, Kind::Perimeter, &r, "Rodapiés", "Salón", 1);
    // Dos puertas contadas.
    let d = add(&d, Kind::Count, &[p(500.0, 500.0)], "Puertas", "", medidas::next_count(&d, 0, "Puertas"));
    assert_eq!(medidas::next_count(&d, 0, "Puertas"), 2);
    let d = add(&d, Kind::Count, &[p(520.0, 500.0)], "Puertas", "", 2);
    assert_eq!(medidas::list(&d, 0).iter().map(|m| m.number).collect::<Vec<_>>(), [0, 0, 0, 1, 2]);

    let ms = medidas::list(&d, 0);
    let kinds: Vec<Kind> = ms.iter().map(|m| m.kind).collect();
    assert_eq!(kinds, [Kind::Polyline, Kind::Area, Kind::Perimeter, Kind::Count, Kind::Count]);
    assert!(ms.iter().all(|m| m.ours));
    let v = |i: usize| (ms[i].value * 100.0).round() / 100.0;
    assert_eq!((v(0), ms[0].unit.as_str(), ms[0].label.as_str()), (7.0, "m", "7,00 m"));
    assert_eq!((v(1), ms[1].unit.as_str(), ms[1].label.as_str()), (10.0, "m²", "10,00 m²"));
    assert_eq!((v(2), ms[2].unit.as_str()), (14.0, "m"));
    assert_eq!((ms[3].value, ms[3].unit.as_str()), (1.0, "ud"));
    assert_eq!(ms[0].group, "Muros");
    assert_eq!(ms[0].name, "Muro norte");
    assert_eq!(ms[0].ratio, "1:100");
    // Siguen siendo medidas estándar (Acrobat las reconoce).
    let s = String::from_utf8_lossy(d.data()).to_string();
    assert!(s.contains("/IT /PolyLineDimension") && s.contains("/IT /PolygonDimension"));
    let an = motor::annot::list(&d, 0).unwrap();
    assert_eq!(an[1].subject, "Solados");
    assert_eq!(an[1].contents, "Salón: 10,00 m²", "lo que ve Acrobat");

    // Totales por grupo y unidad.
    let t = medidas::totals(&ms);
    let puertas = t.iter().find(|t| t.group == "Puertas").unwrap();
    assert_eq!((puertas.count, puertas.value, puertas.unit.as_str()), (2, 2.0, "ud"));
}

#[test]
fn cambiar_la_escala_recalcula_las_medidas() {
    let k = 72.0 / 0.0254 / 100.0;
    let d = Document::from_bytes(pdf()).unwrap();
    let d = add(&d, Kind::Distance, &[p(100.0, 100.0), p(100.0 + 5.0 * k, 100.0)], "Cotas", "", 1);
    let d = add(&d, Kind::Count, &[p(300.0, 300.0)], "Puertas", "", 1);
    assert_eq!(medidas::list(&d, 0)[0].label, "5,00 m");
    // Resulta que el plano estaba a 1:50: la misma línea mide la mitad.
    let d = Document::from_bytes(medidas::rescale(&d, 0, &Scale::ratio(50.0)).unwrap()).unwrap();
    let ms = medidas::list(&d, 0);
    assert_eq!(ms[0].label, "2,50 m");
    assert_eq!(ms[0].ratio, "1:50");
    assert_eq!(ms[0].group, "Cotas", "el grupo se conserva");
    assert_eq!(ms[1].kind, Kind::Count, "el conteo sigue ahí");
    // Y lo que ve Acrobat también cambia.
    assert_eq!(motor::annot::list(&d, 0).unwrap()[0].contents, "2,50 m");
}

#[test]
fn reagrupar_y_renombrar() {
    let d = Document::from_bytes(pdf()).unwrap();
    let d = add(&d, Kind::Distance, &[p(10.0, 10.0), p(200.0, 10.0)], "", "", 1);
    let id = medidas::list(&d, 0)[0].id;
    let d = Document::from_bytes(medidas::set_meta(&d, 0, id, Some("Fachada"), Some("Alero"), Some([0.1, 0.2, 0.3])).unwrap()).unwrap();
    let m = &medidas::list(&d, 0)[0];
    assert_eq!((m.group.as_str(), m.name.as_str(), m.id), ("Fachada", "Alero", id));
    assert_eq!(m.color, [0.1, 0.2, 0.3], "toma el color del grupo nuevo");
    assert!(m.label.ends_with(" m"));
}

#[test]
fn lee_medidas_estandar_de_otros_programas() {
    // Una cota de Acrobat (sin nuestros datos): 1 pt = 0,1 m.
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 600] /Annots [4 0 R] >>",
        "<< /Type /Annot /Subtype /Line /Rect [0 0 300 20] /L [0 10 250 10] /IT /LineDimension /Subj (Acotaciones) \
          /Measure << /Type /Measure /Subtype /RL /R (1 pt = 0,1 m) /X [ << /U (m) /C 0.1 >> ] >> >>",
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(b"xref\n0 5\n0000000000 65535 f\r\n");
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n\r\n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n").as_bytes());
    let d = Document::from_bytes(out).unwrap();
    let ms = medidas::list(&d, 0);
    assert_eq!(ms.len(), 1);
    let m = &ms[0];
    assert_eq!((m.kind, m.ours, m.group.as_str()), (Kind::Distance, false, "Acotaciones"));
    assert!((m.value - 25.0).abs() < 1e-6);
    // Ponerle nombre la convierte en nuestra, con la misma medida.
    let d = Document::from_bytes(medidas::set_meta(&d, 0, m.id, None, Some("Línea de fachada"), None).unwrap()).unwrap();
    let m = &medidas::list(&d, 0)[0];
    assert!(m.ours && (m.value - 25.0).abs() < 1e-6, "{m:?}");
    assert_eq!(m.name, "Línea de fachada");
}

#[test]
fn csv_para_excel_en_espanol() {
    let k = 72.0 / 0.0254 / 100.0;
    let d = Document::from_bytes(pdf()).unwrap();
    let d = add(&d, Kind::Distance, &[p(10.0, 10.0), p(10.0 + 2.5 * k, 10.0)], "Muros; exteriores", "Muro \"A\"", 1);
    let d = add(&d, Kind::Distance, &[p(10.0, 50.0), p(10.0 + 1.5 * k, 50.0)], "Muros; exteriores", "", 1);
    let d = add(&d, Kind::Count, &[p(300.0, 300.0)], "Puertas", "", 1);
    let ms: Vec<(usize, medidas::Measure)> = medidas::list(&d, 0).into_iter().map(|m| (0, m)).collect();
    let csv = medidas::csv(&ms);
    assert!(csv.starts_with('\u{FEFF}'), "con BOM para los acentos");
    let lines: Vec<&str> = csv.trim_start_matches('\u{FEFF}').lines().collect();
    assert_eq!(lines[0], "Hoja;Grupo;Nombre;Tipo;Valor;Unidad;Escala;Fiabilidad");
    // Campo con ; y comillas, entre comillas; coma decimal.
    assert_eq!(lines[1], "1;\"Muros; exteriores\";\"Muro \"\"A\"\"\";Distancia;2,500;m;1:100;Verificada");
    assert!(csv.contains("\"Muros; exteriores\";2;4,000;m"), "{csv}");
    assert!(csv.contains("Puertas;1;1;ud"), "{csv}");
}

#[test]
fn fiabilidad_de_la_escala() {
    use motor::measure::{ScaleSource, Trust};
    // Una escala detectada en el dibujo, con el rótulo en contra.
    let mut det = Scale::ratio(100.0);
    det.source = ScaleSource::Bar;
    det.ratio = "1:100 (el rótulo dice 1:50)".into();
    assert_eq!(det.trust(), Trust::Detected);
    assert!(det.warning().unwrap().contains("no coinciden"));
    let ok = det.confirmed();
    assert_eq!((ok.trust(), ok.ratio.as_str(), ok.warning()), (Trust::Verified, "1:100", None));
    assert_eq!(Scale::paper().trust(), Trust::None);
    assert!(Trust::None < Trust::Detected && Trust::Detected < Trust::Pdf && Trust::Pdf < Trust::Verified);

    // La medida recuerda con qué fiabilidad se hizo, también al renombrarla.
    let d = Document::from_bytes(pdf()).unwrap();
    let m = NewMeasure { kind: Kind::Distance, points: &[p(10.0, 10.0), p(200.0, 10.0)], scale: &det, px: 1.0, group: "", name: "", color: [0.0, 0.0, 1.0], number: 1 };
    let d = Document::from_bytes(medidas::add(&d, 0, &m).unwrap()).unwrap();
    let id = medidas::list(&d, 0)[0].id;
    assert_eq!(medidas::list(&d, 0)[0].trust, Trust::Detected);
    let d = Document::from_bytes(medidas::set_meta(&d, 0, id, None, Some("Fachada"), None).unwrap()).unwrap();
    assert_eq!(medidas::list(&d, 0)[0].trust, Trust::Detected, "renombrar no la confirma");
    assert!(medidas::csv(&[(0, medidas::list(&d, 0)[0].clone())]).contains(";Sin confirmar"));
    // Confirmar la escala la deja verificada.
    let d = Document::from_bytes(medidas::rescale(&d, 0, &ok).unwrap()).unwrap();
    assert_eq!(medidas::list(&d, 0)[0].trust, Trust::Verified);
}
