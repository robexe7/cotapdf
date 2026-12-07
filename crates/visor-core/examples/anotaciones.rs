//! Anotaciones en el visor sin ventana: deja una nota y dibuja formas;
//! luego selecciona una anotación, la mueve y guarda una captura con el
//! marco, su barra y el comentario de la nota.
//!
//!   cargo run --release -p visor-core --example anotaciones -- libro.pdf captura.png

use std::path::Path;
use std::time::{Duration, Instant};

use motor::annot::Shape;
use motor::render::geom::Pt;
use motor::render::pixmap::encode_png;
use visor_core::ui::{annot_actions, draw_annot_frame, draw_note_popup, ActionBar, Canvas, Text};
use visor_core::Viewer;

const W: u32 = 1100;
const H: u32 = 900;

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
    let page = 4;
    v.goto_page(page);
    v.fit_width();
    settle(&mut v, &mut fb);

    let t0 = Instant::now();
    v.add_note(page, Pt::new(420.0, 700.0), "Revisar el índice:\nfaltan los anexos del capítulo 9").unwrap();
    v.add_shape(page, Shape::Rect, Pt::new(60.0, 400.0), Pt::new(300.0, 470.0)).unwrap();
    v.add_shape(page, Shape::Ellipse, Pt::new(330.0, 400.0), Pt::new(500.0, 470.0)).unwrap();
    v.add_shape(page, Shape::Arrow, Pt::new(100.0, 300.0), Pt::new(330.0, 350.0)).unwrap();
    let stroke: Vec<Pt> = (0..60)
        .map(|i| Pt::new(380.0 + i as f32 * 2.5, 300.0 + 12.0 * (i as f32 * 0.35).sin()))
        .collect();
    v.add_drawing(page, &stroke).unwrap();
    println!("5 anotaciones: {:.1} ms", t0.elapsed().as_secs_f64() * 1e3);

    // Lista y selección por posición.
    let list = v.annotations(page);
    println!("{} anotaciones en la página", list.iter().filter(|a| a.is_markup()).count());
    let rect = list.iter().find(|a| a.subtype == "Square").unwrap().clone();
    let b = v.page_rect_box(page, rect.rect).unwrap();
    let hit = v.annot_at(b.0 + 2.0, (b.1 + b.3) / 2.0).map(|h| h.1.subtype);
    println!("Bajo el ratón (borde del rectángulo): {hit:?}");
    assert_eq!(hit.as_deref(), Some("Square"));

    // Mover el rectángulo 30 puntos a la derecha.
    let t1 = Instant::now();
    v.move_annot(page, rect.id, 30.0, 0.0).unwrap();
    println!("Mover: {:.1} ms", t1.elapsed().as_secs_f64() * 1e3);
    let moved = v.annotations(page).iter().find(|a| a.id == rect.id).unwrap().rect;
    assert!((moved[0] - rect.rect[0] - 30.0).abs() < 0.1);

    settle(&mut v, &mut fb);
    let mut tx = Text::new(false).unwrap();
    let mut cv = Canvas { px: &mut fb, w: W as usize, h: H as usize };
    // Rectángulo seleccionado con su barra.
    let b = v.page_rect_box(page, moved).unwrap();
    draw_annot_frame(&mut cv, b, true, 1.0);
    let items = annot_actions();
    let bar = ActionBar::layout_items(&tx, &items, b, (W as i32, H as i32), 1.0);
    bar.draw(&mut cv, &mut tx, None, 1.0);
    // Comentario de la nota como al pasar el ratón.
    let note = v.annotations(page).iter().find(|a| a.subtype == "Text").unwrap().clone();
    let nb = v.page_rect_box(page, note.rect).unwrap();
    draw_note_popup(&mut cv, &mut tx, nb, &note.author, &note.contents, 1.0);
    let rgba: Vec<u8> = fb.iter().flat_map(|&c| [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]).collect();
    std::fs::write(&a[2], encode_png(W, H, 6, &rgba)).unwrap();

    // Borrar y deshacer.
    v.delete_annot(page, rect.id).unwrap();
    assert!(v.annotations(page).iter().all(|a| a.id != rect.id));
    v.undo().unwrap();
    assert!(v.annotations(page).iter().any(|a| a.id == rect.id));
    println!("Borrar y deshacer: ok");
}
