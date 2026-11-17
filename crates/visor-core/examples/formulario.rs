//! Formularios en el visor sin ventana: localiza campos bajo el ratón,
//! rellena y guarda una captura con los campos resaltados, uno en edición y
//! un desplegable abierto.
//!
//!   cargo run --release -p visor-core --example formulario -- formulario.pdf captura.png

use std::path::Path;
use std::time::{Duration, Instant};

use motor::forms::{FieldKind, Value};
use motor::render::pixmap::encode_png;
use visor_core::ui::{draw_inline_editor, Canvas, Menu, Text};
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
        draw_inline_editor(&mut cv, &mut t, b, "Escribiendo aquí…", 1.0);
    }
    if let (Some(b), FieldKind::Choice { options, .. }) = (v.widget_box(pi, 0), &v.form_fields()[pi].kind) {
        let items: Vec<String> = options.iter().map(|(_, d)| d.clone()).collect();
        let m = Menu::layout(&t, items, b, (W as i32, H as i32), Some(3), 1.0);
        m.draw(&mut cv, &mut t, Some((b.0 + 20.0, b.3 + 40.0)), 1.0);
    }
    let rgba: Vec<u8> = fb.iter().flat_map(|&c| [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]).collect();
    std::fs::write(&a[2], encode_png(W, H, 6, &rgba)).unwrap();
}
