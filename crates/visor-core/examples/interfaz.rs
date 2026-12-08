//! Compone un fotograma de la interfaz (barra de herramientas, miniaturas y
//! documento) sin ventana, para revisarla.
//!
//!   cargo run --release -p visor-core --example interfaz -- fichero.pdf salida.png

use std::path::Path;
use std::time::{Duration, Instant};

use motor::render::pixmap::encode_png;
use visor_core::ui::{draw_toolbar, Canvas, Text, Thumbs, Toolbar, ToolbarState};
use visor_core::Viewer;

const W: u32 = 1500;
const H: u32 = 950;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let pdf = Path::new(&a[1]);
    let out = Path::new(&a[2]);
    let mut v = Viewer::open(pdf, Box::new(|| {})).expect("abrir");
    let mut text = Text::new(false).unwrap();
    let mut thumbs = Thumbs::new();
    thumbs.open = true;
    let scale = 1.0;
    let top = Toolbar::height(scale);
    let left = thumbs.width(scale);
    let (vw, vh) = (W - left, H - top);
    let mut view = vec![0u32; (vw * vh) as usize];
    let mut fb = vec![0u32; (W * H) as usize];
    v.resize(vw, vh);
    v.goto_page(2);
    let t0 = Instant::now();
    loop {
        let wake = v.render(&mut view, vw, vh);
        // Miniaturas (piden sus vistas previas).
        let mut tb = vec![0u32; (left * vh) as usize];
        let mut cv = Canvas { px: &mut tb, w: left as usize, h: vh as usize };
        let (fa, fz) = thumbs.draw(
            &mut cv,
            &mut text,
            v.page_count(),
            v.current_page(),
            &|i| v.page_aspect(i),
            &|i| v.thumbnail(i),
            Some((90.0, 300.0)),
            scale,
        );
        v.want_thumbnails(fa, fz);
        let thumbs_ready = (fa..=fz).all(|i| v.thumbnail(i).is_some());
        if (wake.is_none() && v.sharp() && v.idle() && thumbs_ready) || t0.elapsed() > Duration::from_secs(20) {
            // Barra vertical con su globo, como al arrastrarla.
            let (py, vy, ty) = v.scroll_v();
            if let Some(sb) = visor_core::ui::Scrollbar::layout(true, vw as i32, vh as i32, py, vy, ty, false, scale) {
                let mut cv = Canvas { px: &mut view, w: vw as usize, h: vh as usize };
                sb.draw(&mut cv, true, true, scale);
                let label = format!("Página {} de {}", v.current_page() + 1, v.page_count());
                visor_core::ui::draw_scroll_bubble(&mut cv, &mut text, &sb, &label, scale);
            }
            for row in 0..vh as usize {
                let o = (row + top as usize) * W as usize;
                fb[o..o + left as usize].copy_from_slice(&tb[row * left as usize..(row + 1) * left as usize]);
                fb[o + left as usize..o + W as usize]
                    .copy_from_slice(&view[row * vw as usize..(row + 1) * vw as usize]);
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    println!("Listo en {:.0} ms", t0.elapsed().as_secs_f64() * 1e3);
    let st = ToolbarState {
        has_doc: true,
        page: v.current_page(),
        pages: v.page_count(),
        zoom_pct: v.zoom() / (96.0 / 72.0) * 100.0,
        dirty: true,
        can_undo: true,
        has_layers: false,
        thumbs_on: true,
        layers_on: false,
        measures_on: false,
        search_on: false,
        goto: None,
        placing: Some(visor_core::ui::Tool::Measure),
        ..Default::default()
    };
    let mut cv = Canvas { px: &mut fb, w: W as usize, h: H as usize };
    // Ratón sobre "Página entera" para ver la ayuda.
    let tb = draw_toolbar(&mut cv, &mut text, &st, None, scale);
    let mut hover = None;
    'b: for x in (0..W as i32).step_by(4) {
        if tb.hit(x as f64, 20.0) == Some(visor_core::ui::Tool::FitPage) {
            hover = Some((x as f64 + 6.0, 20.0));
            break 'b;
        }
    }
    draw_toolbar(&mut cv, &mut text, &st, hover, scale);
    let rgba: Vec<u8> = fb
        .iter()
        .flat_map(|&c| [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255])
        .collect();
    std::fs::write(out, encode_png(W, H, 6, &rgba)).unwrap();
}
