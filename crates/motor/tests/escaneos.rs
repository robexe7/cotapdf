//! Escaneos en blanco y negro: CCITT (G3 1D, G3 2D, G4) y JBIG2 (genérica
//! aritmética, MMR, símbolos + texto). Los ficheros los generan codificadores
//! independientes (libtiff) o un codificador validado con MuPDF; ver
//! tools/gen_scan_fixtures.py. Se exige igualdad exacta píxel a píxel.

use motor::render::image;
use motor::Document;

fn fixture(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// Lee un PBM binario (P4): (ancho, alto, píxeles con true = negro).
fn read_pbm(name: &str) -> (usize, usize, Vec<bool>) {
    let data = std::fs::read(fixture(name)).unwrap();
    let mut fields = Vec::new();
    let mut pos = 0;
    while fields.len() < 3 {
        while data[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let start = pos;
        while !data[pos].is_ascii_whitespace() {
            pos += 1;
        }
        fields.push(String::from_utf8_lossy(&data[start..pos]).to_string());
    }
    pos += 1;
    assert_eq!(fields[0], "P4");
    let (w, h): (usize, usize) = (fields[1].parse().unwrap(), fields[2].parse().unwrap());
    let stride = w.div_ceil(8);
    let mut px = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            px.push(data[pos + y * stride + x / 8] & (0x80 >> (x % 8)) != 0);
        }
    }
    (w, h, px)
}

fn check(pdf: &str, pages: &[&str]) {
    let doc = Document::open(fixture(pdf)).unwrap();
    assert_eq!(doc.page_count(), pages.len());
    for (i, pbm) in pages.iter().enumerate() {
        let (w, h, expected) = read_pbm(pbm);
        let page = doc.page(i).unwrap();
        let res = doc.resolve(page.resources.as_ref().unwrap()).unwrap();
        let xo = doc
            .resolve(res.as_dict().unwrap().get(b"XObject").unwrap())
            .unwrap();
        let im = doc
            .resolve(xo.as_dict().unwrap().get(b"Im0").unwrap())
            .unwrap();
        let img = image::decode(&doc, im.as_stream().unwrap(), None, [0, 0, 0])
            .unwrap_or_else(|e| panic!("{pdf} página {}: {e}", i + 1));
        assert_eq!((img.width as usize, img.height as usize), (w, h));
        let mut wrong = 0;
        for (p, &black) in expected.iter().enumerate() {
            let v = img.rgba[p * 4];
            if (v < 128) != black {
                wrong += 1;
            }
        }
        assert_eq!(wrong, 0, "{pdf} página {}: {wrong} píxeles distintos", i + 1);
    }
}

#[test]
fn ccitt_grupo4() {
    check("ccitt_g4.pdf", &["escaneo_a.pbm", "escaneo_b.pbm"]);
}

#[test]
fn ccitt_grupo3_1d() {
    check("ccitt_g3_1d.pdf", &["escaneo_a.pbm", "escaneo_b.pbm"]);
}

#[test]
fn ccitt_grupo3_2d() {
    check("ccitt_g3_2d.pdf", &["escaneo_a.pbm", "escaneo_b.pbm"]);
}

#[test]
fn jbig2_generica_aritmetica() {
    check("jbig2_generica.pdf", &["escaneo_a.pbm", "escaneo_b.pbm"]);
}

#[test]
fn jbig2_mmr() {
    check("jbig2_mmr.pdf", &["escaneo_a.pbm", "escaneo_b.pbm"]);
}

#[test]
fn jbig2_simbolos_y_texto() {
    check("jbig2_simbolos.pdf", &["escaneo_simbolos.pbm"]);
}

/// JPEG 2000 (JPXDecode), sin /ColorSpace en el diccionario: el color lo da
/// la propia imagen. Cuatro franjas sin pérdidas (tools/gen_jpx_fixture.py).
#[test]
fn jpeg2000_franjas_de_color() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/jpx.pdf");
    let doc = motor::Document::open(&path).unwrap();
    let page = doc.page(0).unwrap();
    let list = motor::render::build_display_list(&doc, &page).unwrap();
    assert!(list.warnings.is_empty(), "{:?}", list.warnings);
    let pix = motor::render::render_page_parallel(&list, &page, 1.0, 64, 1);
    let at = |x: usize, y: usize| {
        let i = (y * pix.width as usize + x) * 4;
        [pix.data[i], pix.data[i + 1], pix.data[i + 2]]
    };
    let close = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(x, y)| (*x as i32 - y as i32).abs() <= 6);
    for (k, c) in [[220, 30, 30], [30, 160, 60], [30, 60, 200], [240, 200, 40]].into_iter().enumerate() {
        let got = at(8 + 16 * k, 24);
        assert!(close(got, c), "franja {k}: {got:?} en vez de {c:?}");
    }
}
