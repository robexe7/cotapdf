//! Pinta la pantalla de la tablet sin ventana (para revisarla) y guarda la
//! imagen. Con un PDF: lo abre y hace un pellizco con «dedos» simulados. Con
//! una carpeta: la enseña como biblioteca.
//!
//!   cargo run --release -p movil --example captura -- plano.pdf salida.png [ancho alto escala]
//!   cargo run --release -p movil --example captura -- carpeta salida.png [ancho alto escala]

use std::time::{Duration, Instant};

use visor_core::motor::render::pixmap::encode_png;
use winit::event::TouchPhase;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let w: usize = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(1600);
    let h: usize = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(1000);
    let scale: f64 = a.get(5).and_then(|s| s.parse().ok()).unwrap_or(2.0);
    let mut s = movil::Screen::new(scale);
    let mut buf = vec![0u32; w * h];
    let src = std::path::Path::new(&a[1]);
    if src.is_dir() {
        s.set_library(src.to_path_buf());
    } else if a[1] != "-" {
        s.open(src, Box::new(|| {}));
    }
    let settle = |s: &mut movil::Screen, buf: &mut Vec<u32>| {
        let t0 = Instant::now();
        while (s.paint(buf, w, h).is_some() || !s.settled()) && t0.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    settle(&mut s, &mut buf);
    let mode = a.get(6).map(String::as_str).unwrap_or("");
    if s.has_document() && mode == "lapiz" {
        // Lápiz: un subrayado a lo largo de una línea y una firma con bolígrafo.
        let top = s.bar_height();
        let y = top + h as f64 * 0.12;
        for (x0, x1, yy, hl) in [(w as f64 * 0.12, w as f64 * 0.55, y, true), (w as f64 * 0.2, w as f64 * 0.45, y + 300.0, false)] {
            s.set_ink(if hl { movil::Ink::Highlighter } else { movil::Ink::Pen });
            s.pen(TouchPhase::Started, x0, yy, false);
            let n = 40;
            for i in 1..=n {
                let t = i as f64 / n as f64;
                let wob = if hl { 0.0 } else { (t * 18.0).sin() * 25.0 };
                s.pen(TouchPhase::Moved, x0 + (x1 - x0) * t, yy + wob, false);
            }
            s.pen(TouchPhase::Ended, x1, yy, false);
        }
        settle(&mut s, &mut buf);
    } else if s.has_document() && mode == "sidebar" {
        s.set_sidebar_open(true);
        settle(&mut s, &mut buf);
    } else if s.has_document() && mode == "color" {
        s.open_color_picker();
        settle(&mut s, &mut buf);
    } else if s.has_document() && mode == "grosor" {
        s.set_ink(movil::Ink::Highlighter);
        s.open_size_picker();
        settle(&mut s, &mut buf);
    } else if s.has_document() && mode == "derecha" {
        s.set_dock(movil::Dock::Right);
        s.set_ink(movil::Ink::Highlighter);
        settle(&mut s, &mut buf);
    } else if s.has_document() && mode == "paginas" {
        s.set_sidebar_open(true);
        s.open_page_menu();
        settle(&mut s, &mut buf);
    } else if s.has_document() && mode == "texto" {
        s.set_ink(movil::Ink::Text);
        s.open_size_picker();
        settle(&mut s, &mut buf);
    } else if s.has_document() {
        // Pellizco: dos dedos que se separan en el centro.
        let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
        s.touch(1, TouchPhase::Started, cx - 100.0, cy);
        s.touch(2, TouchPhase::Started, cx + 100.0, cy);
        for i in 1..=10 {
            let d = 100.0 + i as f64 * 15.0;
            s.touch(1, TouchPhase::Moved, cx - d, cy);
            s.touch(2, TouchPhase::Moved, cx + d, cy);
        }
        s.touch(2, TouchPhase::Ended, cx + 250.0, cy);
        s.touch(1, TouchPhase::Ended, cx - 250.0, cy);
        settle(&mut s, &mut buf);
    }
    let rgba: Vec<u8> = buf.iter().flat_map(|&c| [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]).collect();
    std::fs::write(&a[2], encode_png(w as u32, h as u32, 6, &rgba)).unwrap();
    println!("listo");
}
