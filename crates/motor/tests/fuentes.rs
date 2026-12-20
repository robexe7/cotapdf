//! Lectores de fuentes CFF (dentro de OpenType) y Type1, con fuentes mínimas
//! generadas por tools/gen_font_fixtures.py.

use motor::render::geom::{bbox_of, BBox};
use motor::render::truetype::TrueType;
use motor::render::type1::Type1;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn close(b: BBox, e: (f32, f32, f32, f32)) {
    let ok = (b.x0 - e.0).abs() < 1e-3
        && (b.y0 - e.1).abs() < 1e-3
        && (b.x1 - e.2).abs() < 1e-3
        && (b.y1 - e.3).abs() < 1e-3;
    assert!(ok, "caja {b:?}, esperada {e:?}");
}

#[test]
fn opentype_cff() {
    let tt = TrueType::parse(fixture("mini.otf"), 0).expect("OpenType-CFF");
    let cff = tt.cff().expect("tabla CFF");
    let a = cff.gid_for_name("A").unwrap();
    let b = cff.gid_for_name("B").unwrap();
    // Por cmap también.
    assert_eq!(tt.unicode_gid('A' as u32), Some(a));
    close(bbox_of(&tt.outline(a).segs), (0.1, 0.0, 0.6, 0.7));
    close(bbox_of(&tt.outline(b).segs), (0.05, 0.0, 0.55, 0.7));
    assert!((cff.advance(a) - 0.7).abs() < 1e-9);
    assert!((cff.advance(b) - 0.65).abs() < 1e-9);
    // B lleva curvas.
    assert!(tt
        .outline(b)
        .segs
        .iter()
        .any(|s| matches!(s, motor::render::geom::Seg::Cubic(..))));
}

#[test]
fn type1() {
    let t = Type1::parse(&fixture("mini.t1")).expect("Type1");
    let a = t.glyph_index("A").unwrap();
    let b = t.glyph_index("B").unwrap();
    close(bbox_of(&t.outline(a).segs), (0.1, 0.0, 0.6, 0.7));
    close(bbox_of(&t.outline(b).segs), (0.05, 0.0, 0.55, 0.7));
    assert!((t.advance(a) - 0.7).abs() < 1e-9);
    // Codificación estándar: el código 65 es "A".
    assert_eq!(t.encoding[65].as_deref(), Some("A"));
}

#[test]
fn opentype_cff_cidfonttype2_uses_explicit_cid_to_gid_map() {
    // Regression test for Issue #17: PDF generators like ONLYOFFICE (Ascensio) embed
    // OpenType-CFF (.otf) fonts under /CIDFontType2 + /FontFile2 with an explicit
    // /CIDToGIDMap stream. Make sure /CIDToGIDMap takes precedence over CFF charset/CID.
    let otf = fixture("mini.otf");
    let tt = TrueType::parse(otf.clone(), 0).expect("mini.otf");
    let cff = tt.cff().expect("CFF table");
    let gid_a = cff.gid_for_name("A").unwrap();
    let gid_b = cff.gid_for_name("B").unwrap();
    assert_ne!(gid_a, gid_b);

    // Map CID 0 -> 0, CID 1 -> gid_b, CID 2 -> gid_a (deliberately swapped from natural GIDs).
    let mut map_bytes = Vec::new();
    for g in [0u16, gid_b, gid_a] {
        map_bytes.extend_from_slice(&g.to_be_bytes());
    }

    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");
    let mut offs = Vec::new();
    let mut push_obj = |id: usize, body: &[u8]| {
        offs.push(pdf.len());
        pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    };
    push_obj(1, b"<< /Type /Catalog /Pages 2 0 R >>");
    push_obj(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    push_obj(3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 4 0 R >> >> >>");
    push_obj(
        4,
        b"<< /Type /Font /Subtype /Type0 /BaseFont /MiniOTF /Encoding /Identity-H /DescendantFonts [5 0 R] >>",
    );
    push_obj(
        5,
        b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /MiniOTF /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor 6 0 R /CIDToGIDMap 8 0 R >>",
    );
    push_obj(
        6,
        b"<< /Type /FontDescriptor /FontName /MiniOTF /Flags 4 /FontBBox [0 0 1000 1000] /FontFile2 7 0 R >>",
    );
    let mut ff2 = format!("<< /Length {} >>\nstream\n", otf.len()).into_bytes();
    ff2.extend_from_slice(&otf);
    ff2.extend_from_slice(b"\nendstream");
    push_obj(7, &ff2);
    let mut c2g = format!("<< /Length {} >>\nstream\n", map_bytes.len()).into_bytes();
    c2g.extend_from_slice(&map_bytes);
    c2g.extend_from_slice(b"\nendstream");
    push_obj(8, &c2g);

    let xref_pos = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offs.len() + 1).as_bytes());
    for o in &offs {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            offs.len() + 1
        )
        .as_bytes(),
    );

    let doc = motor::Document::from_bytes(pdf).expect("valid PDF");
    let font_obj = doc.get(motor::ObjRef::new(4, 0)).expect("font 4 0 R");
    let font = motor::render::font::Font::load(&doc, &font_obj);

    let g1 = font.glyph(1).expect("CID 1 -> glyph B");
    let g2 = font.glyph(2).expect("CID 2 -> glyph A");
    close(bbox_of(&g1.segs), (0.05, 0.0, 0.55, 0.7));
    close(bbox_of(&g2.segs), (0.1, 0.0, 0.6, 0.7));
    assert!(g1
        .segs
        .iter()
        .any(|s| matches!(s, motor::render::geom::Seg::Cubic(..))));
}
