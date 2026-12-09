//! Guardado a prueba de fallos en el visor: copia de seguridad al guardar,
//! recuperación del trabajo sin guardar y aviso en PDFs firmados.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use motor::render::geom::Pt;
use visor_core::Viewer;

fn pdf(extra_catalog: &str, extra_objs: &[&str]) -> Vec<u8> {
    let mut objs: Vec<String> = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {extra_catalog} >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] >>".into(),
    ];
    objs.extend(extra_objs.iter().map(|s| s.to_string()));
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f\r\n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n\r\n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

fn carpeta(n: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("motorpdf-guardado-{n}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn guardar_deja_copia_de_seguridad_del_anterior() {
    let d = carpeta("copia");
    let f = d.join("doc.pdf");
    let original = pdf("", &[]);
    std::fs::write(&f, &original).unwrap();
    let mut v = Viewer::open(&f, Box::new(|| {})).unwrap();
    v.set_backup_dir(Some(d.join("copias")));
    v.add_note(0, Pt::new(50.0, 250.0), "Hola").unwrap();
    v.save_to(&f).unwrap();
    let copia = v.last_backup().expect("copia").to_path_buf();
    assert_eq!(std::fs::read(copia).unwrap(), original, "la copia es el fichero de antes");
    assert!(std::fs::read(&f).unwrap().len() > original.len());
    drop(v);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn recuperar_trabajo_sin_guardar_y_volver_al_original() {
    let d = carpeta("recuperar");
    let f = d.join("doc.pdf");
    let original = pdf("", &[]);
    std::fs::write(&f, &original).unwrap();
    // Sesión 1: se trabaja y se autoguarda... y el programa "se cierra".
    let mut v = Viewer::open(&f, Box::new(|| {})).unwrap();
    v.add_note(0, Pt::new(50.0, 250.0), "Sin guardar").unwrap();
    let rec = d.join("recuperacion");
    visor_core::guardar::guardar_recuperacion(&rec, &f, v.document_data()).unwrap();
    drop(v);
    // Sesión 2: al abrir hay recuperación pendiente; se carga.
    let (pdf_rec, _) = visor_core::guardar::recuperacion_pendiente(&rec, &f).expect("pendiente");
    let mut v = Viewer::open(&f, Box::new(|| {})).unwrap();
    v.load_recovered(std::fs::read(pdf_rec).unwrap()).unwrap();
    assert!(v.is_dirty());
    let doc = motor::Document::from_bytes(v.document_data().to_vec()).unwrap();
    assert_eq!(motor::annot::list(&doc, 0).unwrap()[0].contents, "Sin guardar");
    // Deshacer vuelve al fichero tal como estaba (sin copias en memoria).
    v.undo().unwrap();
    assert_eq!(v.document_data(), &original[..]);
    assert_eq!(v.undo_memory(), 0);
    drop(v);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn pdf_firmado_pregunta_antes_de_la_primera_edicion() {
    let d = carpeta("firmado");
    let f = d.join("firmado.pdf");
    std::fs::write(
        &f,
        pdf(
            "/AcroForm << /Fields [4 0 R] /SigFlags 3 >>",
            &["<< /FT /Sig /T (Firma) /V 5 0 R /Rect [0 0 0 0] >>", "<< /Type /Sig /Contents <00> >>"],
        ),
    )
    .unwrap();
    let mut v = Viewer::open(&f, Box::new(|| {})).unwrap();
    assert!(v.is_signed());
    let preguntas = Rc::new(Cell::new(0));
    let respuesta = Rc::new(Cell::new(false));
    let (p2, r2) = (preguntas.clone(), respuesta.clone());
    v.set_edit_confirm(Box::new(move || {
        p2.set(p2.get() + 1);
        r2.get()
    }));
    // "No": no se toca nada.
    let antes = v.document_data().to_vec();
    assert!(v.add_note(0, Pt::new(50.0, 250.0), "x").is_err());
    assert_eq!(v.document_data(), &antes[..]);
    assert!(!v.is_dirty());
    // "Sí": se edita, y ya no se vuelve a preguntar.
    respuesta.set(true);
    v.add_note(0, Pt::new(50.0, 250.0), "x").unwrap();
    v.add_note(0, Pt::new(80.0, 250.0), "y").unwrap();
    assert_eq!(preguntas.get(), 2);
    drop(v);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn guardar_enseguida_con_trabajos_en_segundo_plano() {
    // Peor caso en Windows: el fichero original está mapeado en memoria y
    // hay hilos (análisis para medir, texto) que aún lo usan al guardar.
    let d = carpeta("hilos");
    let f = d.join("doc.pdf");
    std::fs::write(&f, pdf("", &[])).unwrap();
    for _ in 0..5 {
        let mut v = Viewer::open(&f, Box::new(|| {})).unwrap();
        v.want_measure(0);
        v.add_note(0, Pt::new(50.0, 250.0), "rápido").unwrap();
        v.save_to(&f).expect("debe poder sustituir el fichero");
        assert!(!visor_core::guardar::temporal(&f).exists());
    }
    let doc = motor::Document::open(&f).unwrap();
    assert_eq!(motor::annot::list(&doc, 0).unwrap().len(), 5);
    let _ = std::fs::remove_dir_all(&d);
}

/// El PDF está abierto y bloqueado por otro programa (como hace Acrobat):
/// no se puede sustituir, pero el trabajo queda a salvo y se dice dónde.
#[cfg(windows)]
#[test]
fn pdf_bloqueado_por_otro_programa_no_pierde_el_trabajo() {
    use std::os::windows::fs::OpenOptionsExt;
    let d = carpeta("bloqueado");
    let f = d.join("doc.pdf");
    let original = pdf("", &[]);
    std::fs::write(&f, &original).unwrap();
    let mut v = Viewer::open(&f, Box::new(|| {})).unwrap();
    v.add_note(0, Pt::new(50.0, 250.0), "trabajo").unwrap();
    // Como Acrobat: los demás pueden leerlo, pero nadie puede sustituirlo
    // ni escribir en él (FILE_SHARE_READ).
    let bloqueo = std::fs::OpenOptions::new().read(true).share_mode(1).open(&f).unwrap();
    let e = v.save_to(&f).unwrap_err().to_string();
    let a_salvo = visor_core::guardar::temporal(&f).display().to_string();
    assert!(e.contains(&a_salvo), "el mensaje dice dónde está el trabajo: {e}");
    assert!(v.is_dirty(), "sigue marcado como sin guardar");
    drop(bloqueo);
    assert_eq!(std::fs::read(&f).unwrap(), original, "el original, intacto");
    let tmp = visor_core::guardar::temporal(&f);
    let rescatado = motor::Document::from_bytes(std::fs::read(&tmp).unwrap()).unwrap();
    assert_eq!(motor::annot::list(&rescatado, 0).unwrap()[0].contents, "trabajo");
    // Cerrado el otro programa, guardar funciona y no deja restos.
    v.save_to(&f).unwrap();
    assert!(!tmp.exists());
    drop(v);
    let _ = std::fs::remove_dir_all(&d);
}
