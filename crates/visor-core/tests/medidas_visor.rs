//! Medir desde el visor: grupos, lista de todo el documento, calibrar
//! recalcula lo ya medido (con un solo deshacer) y exportar a Excel.

use motor::measure::Calibration;
use motor::medidas::Kind;
use motor::render::geom::Pt;
use visor_core::Viewer;

fn pdf() -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 600] >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 600] >>",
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
    out
}

#[test]
fn medir_en_grupos_calibrar_y_exportar() {
    let dir = std::env::temp_dir().join(format!("motorpdf-medidas-visor-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("plano.pdf");
    std::fs::write(&path, pdf()).unwrap();
    let mut v = Viewer::open(&path, Box::new(|| {})).unwrap();
    v.resize(800, 600);
    let p = |x: f32, y: f32| Pt::new(x, y);

    // Hoja 1: una cota sin grupo y dos puertas contadas.
    v.add_measure(0, Kind::Distance, &[p(100.0, 100.0), p(300.0, 100.0)], 1.0).unwrap();
    v.set_measure_group("  Puertas ");
    assert_eq!(v.measure_group(), "Puertas");
    assert_eq!(v.add_measure(0, Kind::Count, &[p(400.0, 400.0)], 1.0).unwrap(), "Puertas: 1");
    assert_eq!(v.add_measure(0, Kind::Count, &[p(420.0, 400.0)], 1.0).unwrap(), "Puertas: 2");
    // Hoja 2: un solado.
    v.set_measure_group("Solados");
    v.add_measure(1, Kind::Area, &[p(0.0, 0.0), p(100.0, 0.0), p(100.0, 100.0), p(0.0, 100.0)], 1.0).unwrap();

    let all = v.all_measures();
    assert_eq!(all.len(), 4);
    assert_eq!(all.iter().map(|(pg, _)| *pg).collect::<Vec<_>>(), [0, 0, 0, 1]);
    assert_eq!(all[1].1.group, "Puertas");
    // Cada grupo con su color, siempre el mismo.
    assert_eq!(all[1].1.color, all[2].1.color);
    assert_ne!(all[1].1.color, all[3].1.color);

    // Calibrar: esos 200 pt son 5 m. La cota ya hecha pasa a medir 5 m.
    v.calibrate(0, p(200.0, 100.0), 200.0, Calibration::Length(5.0)).unwrap();
    let all = v.all_measures();
    assert_eq!(all[0].1.label, "5,00 m");
    assert_eq!(all[1].1.kind, Kind::Count, "los conteos siguen");
    // Un solo deshacer devuelve la escala y la medida de antes.
    v.undo().unwrap();
    assert_ne!(v.all_measures()[0].1.label, "5,00 m");
    v.calibrate(0, p(200.0, 100.0), 200.0, Calibration::Length(5.0)).unwrap();

    // Nombre y grupo desde la lista.
    let id = v.all_measures()[0].1.id;
    v.set_measure_meta(0, id, Some("Cotas"), Some("Fachada")).unwrap();
    let m = &v.all_measures()[0].1;
    assert_eq!((m.group.as_str(), m.name.as_str(), m.label.as_str()), ("Cotas", "Fachada", "5,00 m"));

    // Una puerta que en realidad es una ventana: toma el color y el número
    // de su grupo nuevo.
    let ventana = v.all_measures()[2].1.id;
    v.set_measure_meta(0, ventana, Some("Ventanas"), None).unwrap();
    let all = v.all_measures();
    let w = all.iter().find(|(_, m)| m.id == ventana).unwrap();
    assert_eq!((w.1.group.as_str(), w.1.number), ("Ventanas", 1));
    assert_eq!(w.1.color, visor_core::viewer::group_color("Ventanas"));
    assert_ne!(w.1.color, all[1].1.color);
    visor_core::i18n::set_in_memory(visor_core::i18n::Lang::Es);
    assert_eq!(visor_core::panel_medidas::describe(&w.1), "Ventanas nº 1");
    visor_core::i18n::set_in_memory(visor_core::i18n::Lang::En);
    assert_eq!(visor_core::panel_medidas::describe(&w.1), "Ventanas #1");

    // Excel.
    let csv = v.measures_csv();
    assert!(csv.contains("1;Cotas;Fachada;Distancia;5,000;m"), "{csv}");
    assert!(csv.contains("Puertas;1;1;ud") && csv.contains("Ventanas;1;1;ud"), "{csv}");
    let _ = std::fs::remove_dir_all(&dir);
}
