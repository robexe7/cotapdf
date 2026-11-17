//! Capas (contenido opcional): visibilidad por defecto, contenido marcado,
//! XObjects con /OC y cambio de visibilidad.

use motor::render::display::Item;
use motor::render::{build_display_list, DisplayList};
use motor::{Document, ObjRef};

fn build_pdf() -> Vec<u8> {
    let content = b"/OC /P1 BDC 1 0 0 rg 0 0 10 10 re f EMC\n\
                    /OC /P2 BDC 0 1 0 rg 20 0 10 10 re f EMC\n\
                    /X Do\n";
    let form = b"0 0 1 rg 40 0 10 10 re f";
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] /D << /OFF [6 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << /Properties << /P1 5 0 R /P2 6 0 R >> /XObject << /X 7 0 R >> >> /Contents 4 0 R >>".to_vec(),
        [format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(), content, b"\nendstream"].concat(),
        b"<< /Type /OCG /Name (Visible) >>".to_vec(),
        b"<< /Type /OCG /Name <FEFF004F00630075006C00740061> >>".to_vec(),
        [
            format!("<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /OC 6 0 R /Length {} >>\nstream\n", form.len()).as_bytes(),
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

fn fills(list: &DisplayList) -> Vec<[u8; 3]> {
    list.items
        .iter()
        .filter_map(|i| match i {
            Item::Fill { color, .. } => Some(*color),
            _ => None,
        })
        .collect()
}

#[test]
fn capas_por_defecto_y_cambio() {
    let doc = Document::from_bytes(build_pdf()).unwrap();
    let ls = doc.layers();
    assert_eq!(ls.len(), 2);
    assert_eq!(ls[0].name, "Visible");
    assert!(ls[0].default_visible);
    assert_eq!(ls[1].name, "Oculta"); // nombre en UTF-16
    assert!(!ls[1].default_visible);

    let page = doc.page(0).unwrap();
    // Solo el rectángulo rojo: el verde y el XObject azul están en la capa apagada.
    assert_eq!(
        fills(&build_display_list(&doc, &page).unwrap()),
        vec![[255, 0, 0]]
    );

    // Al encender la capa aparecen los dos.
    doc.set_layer_visible(ObjRef::new(6, 0), true);
    assert_eq!(
        fills(&build_display_list(&doc, &page).unwrap()),
        vec![[255, 0, 0], [0, 255, 0], [0, 0, 255]]
    );

    // Y al apagar la primera, desaparece el rojo.
    doc.set_layer_visible(ObjRef::new(5, 0), false);
    assert_eq!(
        fills(&build_display_list(&doc, &page).unwrap()),
        vec![[0, 255, 0], [0, 0, 255]]
    );
}
