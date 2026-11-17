//! Organizar páginas sin ventana: gira, borra, mueve, inserta otro PDF,
//! extrae y deshace, comprobando cada paso; guarda una captura del panel de
//! miniaturas con páginas seleccionadas y la línea de "soltar aquí".
//!
//!   cargo run --release -p visor-core --example organizar -- a.pdf b.pdf captura.png

use std::path::Path;
use std::time::{Duration, Instant};

use motor::render::pixmap::encode_png;
use visor_core::ui::{Canvas, Text, Thumbs};
use visor_core::Viewer;

fn settle(v: &mut Viewer) {
    let mut fb = vec![0u32; 800 * 600];
    let t0 = Instant::now();
    while !(v.render(&mut fb, 800, 600).is_none() && v.sharp() && v.idle()) && t0.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (pa, pb, out) = (Path::new(&a[1]), Path::new(&a[2]), Path::new(&a[3]));
    let mut v = Viewer::open(pa, Box::new(|| {})).expect("abrir");
    settle(&mut v);
    let n0 = v.page_count();
    println!("Inicio: {n0} páginas");

    let t = Instant::now();
    v.rotate_pages(&[1], 90).unwrap();
    println!("Girar la 2: {:.1} ms, páginas {}", t.elapsed().as_secs_f64() * 1e3, v.page_count());
    v.delete_pages(&[0]).unwrap();
    println!("Borrar la 1: páginas {}", v.page_count());
    assert_eq!(v.page_count(), n0 - 1);
    let new = v.move_pages(&[3, 4], 0).unwrap();
    println!("Mover 4 y 5 al principio: ahora en {:?}", new);
    assert_eq!(new, vec![0, 1]);
    let k = v.insert_pdf(pb, 2).unwrap();
    println!("Insertar {k} páginas de otro PDF en la 3: páginas {}", v.page_count());
    assert_eq!(v.page_count(), n0 - 1 + k);
    let bytes = v.extract_pages(&[0, 2]).unwrap();
    let ex = motor::Document::from_bytes(bytes).unwrap();
    println!("Extraer 2 páginas: PDF nuevo con {} páginas", ex.page_count());
    assert!(v.is_dirty());

    // Captura del panel: dos seleccionadas y arrastrando entre la 4 y la 5.
    settle(&mut v);
    let mut thumbs = Thumbs::new();
    thumbs.open = true;
    thumbs.select_click(2, false, false);
    thumbs.select_click(3, false, true);
    thumbs.drop_at = Some(5);
    let mut text = Text::new(false).unwrap();
    let (w, h) = (190usize, 900usize);
    let mut px = vec![0u32; w * h];
    for _ in 0..200 {
        let mut cv = Canvas { px: &mut px, w, h };
        let (fa, fz) = thumbs.draw(
            &mut cv,
            &mut text,
            v.page_count(),
            v.current_page(),
            &|i| v.page_aspect(i),
            &|i| v.thumbnail(i),
            Some((60.0, 20.0)),
            1.0,
        );
        v.want_thumbnails(fa, fz);
        if (fa..=fz).all(|i| v.thumbnail(i).is_some()) {
            break;
        }
        settle(&mut v);
    }
    let rgba: Vec<u8> = px.iter().flat_map(|&c| [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]).collect();
    std::fs::write(out, encode_png(w as u32, h as u32, 6, &rgba)).unwrap();

    // Deshacer los cinco cambios devuelve el documento original.
    for _ in 0..4 {
        v.undo().unwrap();
    }
    println!("Tras deshacer todo: {} páginas, cambios sin guardar: {}", v.page_count(), v.is_dirty());
    assert_eq!(v.page_count(), n0);
    assert!(!v.is_dirty());
}
