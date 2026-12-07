//! El visor aguanta una página que falla por dentro: esa página queda
//! marcada (con aviso), el resto se ve y se puede trabajar con normalidad.
//!
//! Usa la trampa de pruebas del motor (operador `MotorFalloDePrueba`, activo
//! solo con la variable MOTOR_PRUEBA_FALLOS). Va en su propio fichero para que
//! la variable afecte solo a este proceso.

use std::time::{Duration, Instant};

use motor::render::geom::Pt;
use visor_core::Viewer;

/// Tres páginas; la segunda trae el operador trampa.
fn pdf() -> Vec<u8> {
    let page = |content: &str| content.as_bytes().to_vec();
    let contents = [page("0 0 1 rg 50 50 100 100 re f"), page("MotorFalloDePrueba"), page("1 0 0 rg 50 50 100 100 re f")];
    let mut objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".to_vec(),
    ];
    for k in 0..3 {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents {} 0 R >>", 6 + k).into_bytes());
    }
    for c in &contents {
        objs.push([format!("<< /Length {} >>\nstream\n", c.len()).as_bytes(), c, b"\nendstream"].concat());
    }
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

#[test]
fn una_pagina_que_falla_no_tumba_el_visor() {
    // SAFETY: test aislado en su propio binario; se fija antes de arrancar hilos del visor.
    unsafe { std::env::set_var("MOTOR_PRUEBA_FALLOS", "1"); }
    std::panic::set_hook(Box::new(|_| {}));
    let dir = std::env::temp_dir().join(format!("motorpdf-robustez-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tres.pdf");
    std::fs::write(&path, pdf()).unwrap();

    let mut v = Viewer::open(&path, Box::new(|| {})).unwrap();
    let (w, h) = (800u32, 2400u32); // las tres páginas a la vista
    let mut fb = vec![0u32; (w * h) as usize];
    v.resize(w, h);
    let t0 = Instant::now();
    loop {
        let again = v.render(&mut fb, w, h);
        if again.is_none() && v.sharp() && v.idle() {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(20), "el visor no termina de pintar (¿espera a la página rota?)");
        std::thread::sleep(Duration::from_millis(5));
    }
    // Solo la segunda página queda marcada.
    let failed: Vec<usize> = v.failed_pages().iter().map(|f| f.0).collect();
    assert_eq!(failed, vec![1]);
    // Las otras se pintaron: hay azul y rojo en pantalla.
    assert!(fb.iter().any(|&c| c == 0x0000FF), "la página 1 no se ve");
    assert!(fb.iter().any(|&c| c == 0xFF0000), "la página 3 no se ve");
    // Y se sigue trabajando: anotar en la página 3 y guardar.
    v.add_note(2, Pt::new(100.0, 250.0), "Sigue funcionando").unwrap();
    let out = dir.join("guardado.pdf");
    v.save_to(&out).unwrap();
    let d = motor::Document::from_bytes(std::fs::read(&out).unwrap()).unwrap();
    assert_eq!(motor::annot::list(&d, 2).unwrap().len(), 1);
    drop(v);
    let _ = std::fs::remove_dir_all(&dir);
}
