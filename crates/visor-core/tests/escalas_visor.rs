//! Estados de la escala desde el visor: una hoja con dos dibujos a distinta
//! escala (una barra 1:1000 abajo y un detalle «ESCALA 1:200» arriba).
//! Confirmar o calibrar uno no toca el otro; las medidas recuerdan con qué
//! fiabilidad se hicieron; el resumen del documento lo cuenta.

use std::time::{Duration, Instant};

use motor::measure::{Calibration, Trust};
use motor::medidas::Kind;
use motor::render::geom::Pt;
use visor_core::Viewer;

/// Plano de 612×792: barra de escala 1:1000 abajo y un detalle a 1:200
/// arriba a la derecha (copiado de las pruebas del motor).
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

fn abrir(path: &std::path::Path) -> Viewer {
    let mut v = Viewer::open(path, Box::new(|| {})).unwrap();
    v.resize(800, 900);
    // Espera a que la hoja esté analizada.
    let t0 = Instant::now();
    while v.page_measure(0).is_none() {
        v.want_measure(0);
        let mut fb = vec![0u32; 800 * 900];
        v.render(&mut fb, 800, 900);
        assert!(t0.elapsed() < Duration::from_secs(20), "no termina de analizar");
        std::thread::sleep(Duration::from_millis(5));
    }
    v
}

fn p(x: f32, y: f32) -> Pt {
    Pt::new(x, y)
}

#[test]
fn confirmar_y_calibrar_por_zonas() {
    let dir = std::env::temp_dir().join(format!("motorpdf-escalas-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("plano.pdf");
    std::fs::write(&path, plano_con_barra()).unwrap();
    let mut v = abrir(&path);
    let (abajo, arriba) = (p(200.0, 150.0), p(470.0, 650.0));

    // Detectadas, sin confirmar, cada zona con la suya.
    assert!(v.has_zones(0));
    assert_eq!(v.page_trust(0), Some(Trust::Detected));
    assert_eq!(v.measure_scale(0, abajo).ratio, "1:1000");
    assert_eq!(v.measure_scale(0, arriba).ratio, "1:200");
    assert_eq!(v.measure_scale(0, abajo).trust(), Trust::Detected);

    // Una medida en cada zona: recuerdan que la escala no estaba confirmada.
    v.add_measure(0, Kind::Distance, &[p(150.0, 200.0), p(250.0, 200.0)], 1.0).unwrap();
    v.add_measure(0, Kind::Distance, &[p(450.0, 640.0), p(550.0, 640.0)], 1.0).unwrap();
    let ms = v.all_measures();
    assert!(ms.iter().all(|(_, m)| m.trust == Trust::Detected));
    let antes_arriba = ms[1].1.label.clone();
    assert!(v.measures_csv().contains(";Sin confirmar"));

    // «Es correcta» abajo: abajo verificada; arriba sigue igual.
    let s = v.confirm_scale(0, abajo).unwrap();
    assert_eq!((s.ratio.as_str(), s.trust()), ("1:1000", Trust::Verified));
    assert_eq!(v.measure_scale(0, abajo).trust(), Trust::Verified);
    assert_eq!(v.measure_scale(0, arriba).trust(), Trust::Detected);
    assert_eq!(v.measure_scale(0, arriba).ratio, "1:200");
    let ms = v.all_measures();
    assert_eq!(ms[0].1.trust, Trust::Verified, "la medida de abajo queda verificada");
    assert_eq!(ms[1].1.trust, Trust::Detected, "la de arriba no se toca");
    assert_eq!(v.page_trust(0), Some(Trust::Detected), "la hoja aún tiene una zona sin confirmar");

    // Calibrar arriba (el detalle era 1:50): solo esa zona y su medida.
    v.calibrate(0, arriba, 100.0, Calibration::Ratio(50.0)).unwrap();
    assert_eq!(v.measure_scale(0, arriba).ratio, "1:50");
    assert_eq!(v.measure_scale(0, abajo).ratio, "1:1000", "abajo se conserva");
    let ms = v.all_measures();
    assert_eq!(ms[1].1.trust, Trust::Verified);
    assert_ne!(ms[1].1.label, antes_arriba);
    assert_eq!(v.page_trust(0), Some(Trust::Verified));
    assert_eq!(v.scale_summary().pages[Trust::Verified as usize], [0]);
    // Deshacer vuelve a la de antes.
    v.undo().unwrap();
    assert_eq!(v.measure_scale(0, arriba).ratio, "1:200");
    v.calibrate(0, arriba, 100.0, Calibration::Ratio(50.0)).unwrap();

    // Guardado y reabierto: cada zona conserva lo suyo.
    let out = dir.join("plano2.pdf");
    v.save_to(&out).unwrap();
    let v2 = abrir(&out);
    assert_eq!(v2.measure_scale(0, arriba).ratio, "1:50");
    assert_eq!(v2.measure_scale(0, abajo).ratio, "1:1000");
    assert_eq!(v2.page_trust(0), Some(Trust::Verified));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn repaso_de_todas_las_hojas() {
    let dir = std::env::temp_dir().join(format!("motorpdf-repaso-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("plano.pdf");
    std::fs::write(&path, plano_con_barra()).unwrap();
    let v = Viewer::open(&path, Box::new(|| {})).unwrap();
    assert_eq!(v.scale_summary().pending, 1);
    v.scan_scales();
    let t0 = Instant::now();
    while v.scan_progress().0 < v.scan_progress().1 {
        assert!(t0.elapsed() < Duration::from_secs(20), "el repaso no termina");
        std::thread::sleep(Duration::from_millis(5));
    }
    let s = v.scale_summary();
    assert_eq!((s.pending, s.zoned.clone(), s.to_check()), (0, vec![0], vec![0]));
    let _ = std::fs::remove_dir_all(&dir);
}
