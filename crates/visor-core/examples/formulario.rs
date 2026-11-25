//! Formularios en el visor sin ventana: localiza campos bajo el ratón,
//! rellena y guarda una captura con los campos resaltados, uno en edición y
//! un desplegable abierto.
//!
//!   cargo run --release -p visor-core --example formulario -- formulario.pdf captura.png

use std::path::Path;
use std::time::{Duration, Instant};

use motor::forms::{FieldKind, Value};
use motor::render::pixmap::encode_png;
use visor_core::ui::{draw_inline_editor_at, Canvas, Menu, Text};
use visor_core::Viewer;

const W: u32 = 1000;
const H: u32 = 800;

fn settle(v: &mut Viewer, fb: &mut [u32]) {
    let t0 = Instant::now();
    while !(v.render(fb, W, H).is_none() && v.sharp() && v.idle()) && t0.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(3));
    }
    v.render(fb, W, H);
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut v = Viewer::open(Path::new(&a[1]), Box::new(|| {})).expect("abrir");
    let mut fb = vec![0u32; (W * H) as usize];
    settle(&mut v, &mut fb);
    println!("{} campos", v.form_fields().len());

    // El campo bajo el centro del widget "nombre" es "nombre".
    let fi = v.form_fields().iter().position(|f| f.name == "nombre").unwrap();
    let b = v.widget_box(fi, 0).unwrap();
    let hit = v.field_at((b.0 + b.2) / 2.0, (b.1 + b.3) / 2.0);
    println!("Bajo el ratón: {:?} (esperado {:?})", hit, Some((fi, 0)));
    assert_eq!(hit, Some((fi, 0)));

    // Rellenar: texto, casilla y desplegable.
    let f = |v: &Viewer, n: &str| v.form_fields().iter().find(|f| f.name == n).unwrap().id;
    let changes = vec![
        (f(&v, "nombre"), Value::Text("María López".into())),
        (f(&v, "acepto"), Value::Check(true)),
        (f(&v, "provincia"), Value::Choice("Sevilla".into())),
    ];
    let t = Instant::now();
    v.fill_fields(&changes).unwrap();
    println!("Rellenar 3 campos: {:.1} ms; sin guardar: {}", t.elapsed().as_secs_f64() * 1e3, v.is_dirty());
    let fs = v.form_fields();
    assert_eq!(fs.iter().find(|f| f.name == "nombre").unwrap().value, "María López");
    assert!(fs.iter().find(|f| f.name == "acepto").unwrap().checked());

    // Captura: editando "observaciones" y con el desplegable abierto.
    settle(&mut v, &mut fb);
    let mut t = Text::new(false).unwrap();
    let oi = v.form_fields().iter().position(|f| f.name == "observaciones").unwrap();
    let pi = v.form_fields().iter().position(|f| f.name == "provincia").unwrap();
    let mut cv = Canvas { px: &mut fb, w: W as usize, h: H as usize };
    if let Some(b) = v.widget_box(oi, 0) {
        let b = (b.0, b.1, b.2, b.3.min(b.1 + 26.0));
        let value = "Primera línea\nSegunda línea, más larga\nTercera";
        // Cursor justo antes de "línea" en la segunda línea.
        let cur = value.find("línea, más").unwrap();
        let eb = draw_inline_editor_at(&mut cv, &mut t, b, value, cur, Some((value.find("más").unwrap(), cur + 30)), "Intro: aplicar · ← → Inicio Fin", 1.0);
        // Clics: arriba a la derecha (fin de la 1.ª línea) y abajo a la
        // izquierda (inicio de la 3.ª).
        let i = eb.index_at(&t, value, eb.rect.2 as f64 - 3.0, eb.rect.1 as f64 + 4.0);
        assert_eq!(i, "Primera línea".len(), "clic al final de la primera línea");
        let i2 = eb.index_at(&t, value, eb.rect.0 as f64 + 3.0, eb.rect.3 as f64 - 4.0);
        assert_eq!(i2, value.find("Tercera").unwrap(), "clic al principio de la tercera");
        println!("Clics en el editor: bien ({i}, {i2})");
    }
    if let (Some(b), FieldKind::Choice { options, .. }) = (v.widget_box(pi, 0), &v.form_fields()[pi].kind) {
        let items: Vec<String> = options.iter().map(|(_, d)| d.clone()).collect();
        let m = Menu::layout(&t, items, b, (W as i32, H as i32), Some(3), 1.0);
        m.draw(&mut cv, &mut t, Some((b.0 + 20.0, b.3 + 40.0)), 1.0);
    }
    let rgba: Vec<u8> = fb.iter().flat_map(|&c| [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]).collect();
    std::fs::write(&a[2], encode_png(W, H, 6, &rgba)).unwrap();
    pad_capture(&Path::new(&a[2]).with_extension("firma.png"));

    // Texto libre y firma en la página, como haría la ventana.
    v.add_text(0, motor::render::geom::Pt::new(380.0, 560.0), "Revisado: OK", 12.0).unwrap();
    let sig: Vec<motor::render::geom::Pt> = (0..40)
        .map(|k| motor::render::geom::Pt::new(380.0 + k as f32 * 3.0, 230.0 + 15.0 * ((k as f32) * 0.3).sin().abs()))
        .collect();
    v.add_ink(0, &[sig], 1.6).unwrap();
    let mut fb2 = vec![0u32; (W * H) as usize];
    settle(&mut v, &mut fb2);
    let rgba: Vec<u8> = fb2.iter().flat_map(|&c| [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]).collect();
    std::fs::write(Path::new(&a[2]).with_extension("anotado.png"), encode_png(W, H, 6, &rgba)).unwrap();
}

/// Captura del panel de firma con una firma de ejemplo (para revisarlo).
#[allow(dead_code)]
pub fn pad_capture(path: &Path) {
    use visor_core::ui::SignPad;
    let mut fb = vec![0x3B3E43u32; (W * H) as usize];
    let mut t = Text::new(false).unwrap();
    let mut pad = SignPad::new(W as i32, H as i32, 1.0);
    // Una firma inventada: una curva tipo "M" y un subrayado.
    let (ox, oy) = (300.0, 360.0);
    for (i, k) in (0..60).enumerate() {
        let x = ox + k as f64 * 4.0;
        let y = oy - 40.0 * ((k as f64) * 0.2).sin().abs();
        pad.point(x, y, i == 0);
    }
    for (i, k) in (0..50).enumerate() {
        pad.point(ox - 10.0 + k as f64 * 6.0, oy + 22.0, i == 0);
    }
    let mut cv = Canvas { px: &mut fb, w: W as usize, h: H as usize };
    pad.draw(&mut cv, &mut t, None, 1.0);
    let rgba: Vec<u8> = fb.iter().flat_map(|&c| [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]).collect();
    std::fs::write(path, encode_png(W, H, 6, &rgba)).unwrap();
    assert!(pad.normalized().is_some());
}
