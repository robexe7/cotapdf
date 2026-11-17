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
