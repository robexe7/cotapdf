//! Compone un fotograma con las herramientas de medir: la barra, el
//! desplegable «Medir ▾» y el panel «Medidas», sin ventana, para revisarlo.
//!
//!   cargo run --release -p visor-core --example interfaz_medidas -- con_medidas.pdf salida.png

use std::path::Path;
use std::time::{Duration, Instant};

use motor::render::pixmap::encode_png;
use visor_core::panel_medidas::{build_rows, MeasurePanel, Row};
use visor_core::ui::{draw_toolbar, Canvas, Menu, Text, Tool, Toolbar, ToolbarState};
use visor_core::Viewer;

const W: u32 = 1400;
const H: u32 = 860;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut v = Viewer::open(Path::new(&a[1]), Box::new(|| {})).expect("abrir");
    let out = Path::new(&a[2]);
    let mut text = Text::new(false).unwrap();
    let scale = 1.0;
    let mut panel = MeasurePanel::new();
    panel.open = true;
    let top = Toolbar::height(scale);
    let pw = panel.width(scale);
    let (vw, vh) = (W - pw, H - top);
    let mut view = vec![0u32; (vw * vh) as usize];
    v.resize(vw, vh);
    v.fit_page();
    let t0 = Instant::now();
    while !(v.render(&mut view, vw, vh).is_none() && v.sharp() && v.idle()) && t0.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(5));
    }
    v.render(&mut view, vw, vh);

    let mut fb = vec![0u32; (W * H) as usize];
    let st = ToolbarState {
        has_doc: true,
        page: v.current_page(),
        pages: v.page_count(),
        zoom_pct: 100.0,
        dirty: true,
        can_undo: true,
        has_layers: false,
        thumbs_on: false,
        layers_on: false,
        measures_on: true,
        search_on: false,
        goto: None,
        placing: Some(Tool::Measure),
        ..Default::default()
    };
    let tb = {
        let mut cv = Canvas { px: &mut fb, w: W as usize, h: H as usize };
        draw_toolbar(&mut cv, &mut text, &st, None, scale)
    };
    // Desplegable abierto bajo «Medir ▾».
    let r = tb.rect_of(Tool::Measure).unwrap();
    let items: Vec<String> = [
        "Distancia  (arrastra entre dos puntos)",
        "Longitud con tramos  (clic en cada punto)",
        "Área  (clic en cada esquina)",
        "Perímetro  (clic en cada esquina)",
        "Contar elementos  (clic en cada uno)",
        "Calibrar la escala de la hoja",
        "Grupo de las medidas: Solados…",
        "Ocultar la lista de medidas",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let anchor = (r.0 as f64, r.1 as f64 - top as f64, r.2 as f64, r.3 as f64 - top as f64);
    let menu = Menu::layout(&text, items, anchor, (vw as i32, vh as i32), Some(2), scale);
    {
        let mut cv = Canvas { px: &mut view, w: vw as usize, h: vh as usize };
        visor_core::ui::draw_scale_badge(
            &mut cv,
            &mut text,
            10.0,
            10.0,
            "Área · Grupo «Solados» · escala 1:100 (escala gráfica del plano)",
            "sin confirmar",
            0xE8A93C,
            Some("Es correcta"),
            None,
            scale,
        );
        menu.draw(&mut cv, &mut text, Some((anchor.0 + 40.0, menu.rect.1 as f64 + 26.0 * 3.5)), scale);
    }
    // Panel a la derecha.
    let ms = v.all_measures();
    let rows = build_rows(&ms, None);
    let n = rows.iter().filter(|r| matches!(r, Row::Item { .. })).count();
    let line = visor_core::panel_medidas::ScaleLine {
        text: "Hojas: 1 verificada · 2 sin confirmar · 1 sin escala".into(),
        color: 0xE8A93C,
        review: true,
    };
    let mut pb = vec![0u32; (pw * vh) as usize];
    {
        let mut cv = Canvas { px: &mut pb, w: pw as usize, h: vh as usize };
        panel.draw(&mut cv, 0, &rows, n, &line, Some((200.0, 160.0 + 26.0 * 3.9 + 13.0)), scale);
    }
    for row in 0..vh as usize {
        let o = (row + top as usize) * W as usize;
        fb[o..o + vw as usize].copy_from_slice(&view[row * vw as usize..(row + 1) * vw as usize]);
        fb[o + vw as usize..o + W as usize].copy_from_slice(&pb[row * pw as usize..(row + 1) * pw as usize]);
    }
    let rgba: Vec<u8> = fb.iter().flat_map(|&c| [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]).collect();
    std::fs::write(out, encode_png(W, H, 6, &rgba)).unwrap();
    for r in &rows {
        println!("{r:?}");
    }
}
