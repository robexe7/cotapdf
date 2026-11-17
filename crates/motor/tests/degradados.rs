//! Degradados (tipos 1 a 7) y patrones comparados con el render de MuPDF
//! (referencias generadas por tools/gen_shading_fixtures.py).

use motor::render::{build_display_list, render_page_parallel};
use motor::Document;

fn fixture(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// Lee un PPM binario (P6): (ancho, alto, RGB).
fn read_ppm(name: &str) -> (usize, usize, Vec<u8>) {
    let data = std::fs::read(fixture(name)).unwrap();
    let mut fields = Vec::new();
    let mut pos = 0;
    while fields.len() < 4 {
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
    let (w, h): (usize, usize) = (fields[1].parse().unwrap(), fields[2].parse().unwrap());
    (w, h, data[pos..pos + w * h * 3].to_vec())
}

/// Diferencia media (0..255) y % de píxeles con diferencia > 32, en las
/// columnas [x0, x1).
fn diff(page: usize, x0: usize, x1: usize) -> (f64, f64) {
    let doc = Document::open(fixture("degradados.pdf")).unwrap();
    let p = doc.page(page - 1).unwrap();
    let list = build_display_list(&doc, &p).unwrap();
    assert!(list.warnings.is_empty(), "página {page}: {:?}", list.warnings);
    let pix = render_page_parallel(&list, &p, 1.0, 64, 4);
    let (w, h, refp) = read_ppm(&format!("degradados_{page}.ppm"));
    assert_eq!((pix.width as usize, pix.height as usize), (w, h));
    let (mut sum, mut big, mut n) = (0u64, 0u64, 0u64);
    for y in 0..h {
        for x in x0..x1.min(w) {
            let mut d = 0u32;
            for k in 0..3 {
                let a = pix.data[(y * w + x) * 4 + k] as i32;
                let b = refp[(y * w + x) * 3 + k] as i32;
                d = d.max((a - b).unsigned_abs());
            }
            sum += d as u64;
            big += (d > 32) as u64;
            n += 1;
        }
    }
    (sum as f64 / n as f64, big as f64 * 100.0 / n as f64)
}

fn check(page: usize, max_mean: f64, max_big: f64) {
    let (mean, big) = diff(page, 0, usize::MAX);
    assert!(
        mean <= max_mean && big <= max_big,
        "página {page}: diferencia media {mean:.2}, {big:.2}% píxeles muy distintos"
    );
}

#[test]
fn axial() {
    check(1, 2.0, 0.5);
}

#[test]
fn radial() {
    check(2, 4.5, 0.5);
}

#[test]
fn por_funcion_postscript() {
    check(3, 2.0, 0.5);
}

#[test]
fn malla_libre() {
    check(4, 3.0, 0.5);
}

#[test]
fn malla_en_rejilla() {
    check(5, 4.0, 2.0);
}

#[test]
fn parches_coons() {
    check(6, 5.0, 3.0);
}

#[test]
fn parche_tensorial() {
    check(7, 3.0, 0.5);
}

#[test]
fn patron_de_degradado() {
    check(8, 2.0, 0.5);
}

#[test]
fn patrones_de_mosaico() {
    // Rayas sin color propio: exactas.
    let (mean, _) = diff(9, 0, 48);
    assert!(mean < 1.0, "rayas: {mean:.2}");
    // Cuadros girados 30°: MuPDF ajusta la celda a píxeles enteros y nosotros
    // usamos la posición exacta (con cuadros de 5 px eso da diferencias en
    // los bordes), así que se comprueban los centros calculados a mano.
    let doc = Document::open(fixture("degradados.pdf")).unwrap();
    let p = doc.page(8).unwrap();
    let list = build_display_list(&doc, &p).unwrap();
    let pix = render_page_parallel(&list, &p, 1.0, 64, 4);
    let at = |x: usize, y: usize| {
        let i = (y * pix.width as usize + x) * 4;
        [pix.data[i], pix.data[i + 1], pix.data[i + 2]]
    };
    // Centro de un cuadro rojo, (72.5, 2.5) en el patrón → (61.5, 38.4) en la página.
    assert_eq!(at(61, 61), [255, 0, 0]);
    // Centro de un cuadro azul, (77.5, 7.5) → (63.4, 45.2).
    assert_eq!(at(63, 54), [0, 0, 255]);
}
