//! Formularios: leer y rellenar campos (formulario creado con PyMuPDF,
//! ver tools/gen_form_fixtures.py).

use motor::forms::{fields, fill, FieldKind, Value};
use motor::render::{build_display_list, render_page_parallel};
use motor::Document;

fn doc() -> Document {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/formulario.pdf");
    Document::from_bytes(std::fs::read(p).unwrap()).unwrap()
}

fn find<'a>(fs: &'a [motor::forms::Field], name: &str) -> &'a motor::forms::Field {
    fs.iter().find(|f| f.name == name).unwrap_or_else(|| panic!("falta {name}"))
}

#[test]
fn lee_los_campos() {
    let fs = fields(&doc());
    let nombre = find(&fs, "nombre");
    assert!(matches!(nombre.kind, FieldKind::Text { multiline: false, .. }));
    assert!(matches!(find(&fs, "observaciones").kind, FieldKind::Text { multiline: true, .. }));
    assert!(matches!(
        find(&fs, "dni").kind,
        FieldKind::Text { comb: true, max_len: Some(9), .. }
    ));
    let acepto = find(&fs, "acepto");
    assert_eq!(acepto.kind, FieldKind::Check);
    assert!(!acepto.checked());
    assert_eq!(acepto.widgets[0].on_state.as_deref(), Some(&b"Yes"[..]));
    match &find(&fs, "provincia").kind {
        FieldKind::Choice { combo: true, options } => assert_eq!(options.len(), 4),
        k => panic!("{k:?}"),
    }
    assert_eq!(find(&fs, "provincia").value, "Madrid");
    let exp = find(&fs, "expediente");
    assert!(exp.read_only);
    assert_eq!(exp.value, "2026/0001");
    let radios: Vec<_> = fs.iter().filter(|f| f.kind == FieldKind::Radio).collect();
    assert_eq!(radios.iter().map(|f| f.widgets.len()).sum::<usize>(), 3);
    assert!(fs.iter().all(|f| f.widgets.iter().all(|w| w.page == Some(0))));
}

#[test]
fn rellena_y_se_ve() {
    let d = doc();
    let fs = fields(&d);
    let radios: Vec<_> = fs.iter().filter(|f| f.kind == FieldKind::Radio).collect();
    // Tercera opción del grupo.
    let third = radios
        .iter()
        .flat_map(|f| f.widgets.iter().map(move |w| (f, w)))
        .nth(2)
        .unwrap();
    let mut changes = vec![
        (find(&fs, "nombre").id, Value::Text("José Pérez Núñez".into())),
        (
            find(&fs, "observaciones").id,
            Value::Text("Texto largo que tiene que repartirse en varias líneas dentro del recuadro del campo".into()),
        ),
        (find(&fs, "dni").id, Value::Text("12345678Z".into())),
        (find(&fs, "acepto").id, Value::Check(true)),
        (find(&fs, "provincia").id, Value::Choice("Girona".into())),
        (third.0.id, Value::Radio(third.1.on_state.clone().unwrap())),
    ];
    // Las demás opciones del grupo, desmarcadas.
    for f in &radios {
        if f.id != third.0.id {
            changes.push((f.id, Value::Radio(b"Off".to_vec())));
        }
    }
    let bytes = fill(&d, &changes).unwrap();
    let d2 = Document::from_bytes(bytes).unwrap();
    let fs2 = fields(&d2);
    assert_eq!(find(&fs2, "nombre").value, "José Pérez Núñez");
    assert_eq!(find(&fs2, "dni").value, "12345678Z");
    assert!(find(&fs2, "acepto").checked());
    assert_eq!(find(&fs2, "provincia").value, "Girona");
    let checked: Vec<_> = fs2
        .iter()
        .filter(|f| f.kind == FieldKind::Radio)
        .flat_map(|f| f.widgets.iter())
        .map(|w| w.state.as_deref() != Some(&b"Off"[..]))
        .collect();
    assert_eq!(checked, vec![false, false, true]);

    // Lo escrito se ve: dentro del campo "nombre" hay píxeles oscuros.
    let page = d2.page(0).unwrap();
    let list = build_display_list(&d2, &page).unwrap();
    let pix = render_page_parallel(&list, &page, 1.0, 256, 2);
    let r = find(&fs2, "nombre").widgets[0].rect;
    let (x0, x1) = (r[0] as usize + 2, r[2] as usize - 2);
    let (y0, y1) = ((842.0 - r[3]) as usize + 2, (842.0 - r[1]) as usize - 2);
    let dark = (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| (x, y)))
        .filter(|&(x, y)| pix.data[(y * pix.width as usize + x) * 4] < 100)
        .count();
    assert!(dark > 50, "solo {dark} píxeles oscuros en el campo");
}

#[test]
fn solo_lectura_no_se_cambia() {
    let d = doc();
    let fs = fields(&d);
    assert!(fill(&d, &[(find(&fs, "expediente").id, Value::Text("x".into()))]).is_err());
}

#[test]
fn detecta_pdfs_firmados() {
    let pdf = |acro: &str| {
        let objs = [
            format!("<< /Type /Catalog /Pages 2 0 R {acro} >>"),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>".to_string(),
            "<< /FT /Sig /T (Firma1) /V 5 0 R /Rect [0 0 0 0] >>".to_string(),
            "<< /Type /Sig /Filter /Adobe.PPKLite /Contents <00> >>".to_string(),
            "<< /FT /Sig /T (Firma2) /Rect [0 0 0 0] >>".to_string(),
        ];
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
        motor::Document::from_bytes(out).unwrap()
    };
    assert!(motor::forms::is_signed(&pdf("/AcroForm << /Fields [4 0 R] /SigFlags 3 >>")));
    // Campo de firma vacío (sin firmar): no cuenta.
    assert!(!motor::forms::is_signed(&pdf("/AcroForm << /Fields [6 0 R] >>")));
    assert!(!motor::forms::is_signed(&pdf("")));
}
