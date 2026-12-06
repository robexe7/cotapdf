//! Edición rápida: al anotar, el visor conserva el dibujo de la hoja y solo
//! pinta las anotaciones encima. El resultado tiene que ser idéntico, píxel a
//! píxel, a abrir el fichero guardado desde cero; y deshacer tiene que volver
//! exactamente a la imagen y al fichero de antes, sin guardar copias.

use std::path::Path;
use std::time::{Duration, Instant};

use motor::annot::Shape;
use motor::render::geom::Pt;
use visor_core::Viewer;

fn pdf() -> Vec<u8> {
    // Una hoja con algo de dibujo (para que las anotaciones caigan encima).
    let content = b"0 0 0.8 rg 40 40 200 120 re f 0.9 0.4 0 RG 3 w 30 300 m 270 200 l S \
                    0 0.6 0 rg 150 220 m 250 280 l 200 330 l h f";
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 360] /Contents 4 0 R >>".to_vec(),
        [format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(), &content[..], b"\nendstream"].concat(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f\r\n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n\r\n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

const W: u32 = 700;
const H: u32 = 820;

/// Pinta hasta que todo esté nítido y devuelve la imagen.
fn frame(v: &mut Viewer) -> Vec<u32> {
    let mut fb = vec![0u32; (W * H) as usize];
    let t0 = Instant::now();
    loop {
        let again = v.render(&mut fb, W, H);
        if again.is_none() && v.sharp() && v.idle() {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(20), "no termina de pintar");
        std::thread::sleep(Duration::from_millis(2));
    }
    // Un fotograma más con todo ya en la caché.
    v.render(&mut fb, W, H);
    fb
}

fn open(path: &Path) -> Viewer {
    let mut v = Viewer::open(path, Box::new(|| {})).unwrap();
    v.resize(W, H);
    v
}

#[test]
fn anotar_rapido_pinta_igual_que_abrir_de_cero_y_deshacer_vuelve_atras() {
    let dir = std::env::temp_dir().join(format!("motorpdf-edicion-rapida-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let orig = dir.join("hoja.pdf");
    std::fs::write(&orig, pdf()).unwrap();

    let mut v = open(&orig);
    let antes = frame(&mut v);

    // Anotaciones de varios tipos encima del dibujo.
    v.add_note(0, Pt::new(60.0, 300.0), "Revisar").unwrap();
    v.add_shape(0, Shape::Rect, Pt::new(30.0, 30.0), Pt::new(150.0, 100.0)).unwrap();
    v.add_cover(0, Pt::new(180.0, 50.0), Pt::new(230.0, 140.0)).unwrap();
    v.add_distance(0, Pt::new(20.0, 180.0), Pt::new(280.0, 180.0), 1.0).unwrap();
    let rapido = frame(&mut v);
    assert_ne!(rapido, antes, "las anotaciones no se ven");

    // Lo mismo abriendo el fichero guardado desde cero (todo pintado junto).
    let guardado = dir.join("guardado.pdf");
    v.save_to(&guardado).unwrap();
    let mut v2 = open(&guardado);
    let de_cero = frame(&mut v2);
    let distintos = rapido.iter().zip(&de_cero).filter(|(a, b)| a != b).count();
    assert_eq!(distintos, 0, "{distintos} píxeles distintos entre la edición rápida y abrir de cero");

    // Deshacer las cuatro: misma imagen y mismo fichero que al principio, y
    // el historial no guarda copias del PDF.
    assert_eq!(v.undo_memory(), 0);
    for _ in 0..4 {
        v.undo().unwrap();
    }
    assert!(!v.can_undo());
    assert_eq!(v.document_bytes(), pdf().len());
    let deshecho = frame(&mut v);
    let distintos = deshecho.iter().zip(&antes).filter(|(a, b)| a != b).count();
    assert_eq!(distintos, 0, "{distintos} píxeles distintos tras deshacer");
    drop((v, v2));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn subrayar_sin_parpadeo_blanco_al_instante() {
    let dir = std::env::temp_dir().join(format!("motorpdf-sin-parpadeo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let orig = dir.join("hoja.pdf");
    std::fs::write(&orig, pdf()).unwrap();

    let mut v = open(&orig);
    let antes = frame(&mut v);
    let blancos_antes = antes.iter().filter(|&&c| c == 0xFFFFFF).count();

    // 6 subrayados consecutivos sin esperar a los hilos: el fotograma inmediato
    // tras cada subrayado ya debe tener todos los mosaicos listos (sin huecos blancos)
    // y mostrar exactamente la misma imagen que esperar a que terminen los hilos.
    let mut fb = vec![0u32; (W * H) as usize];
    for k in 0..6 {
        let y = 80.0 + k as f32 * 35.0;
        v.add_pen_stroke(0, &[Pt::new(40.0, y), Pt::new(240.0, y)], 12.0, [1.0, 0.9, 0.16], true)
            .unwrap();
        v.render(&mut fb, W, H);
        let blancos_ahora = fb.iter().filter(|&&c| c == 0xFFFFFF).count();
        assert!(
            blancos_ahora <= blancos_antes,
            "subrayado {k}: aparecieron píxeles blancos extra ({blancos_ahora} > {blancos_antes})"
        );
        assert_ne!(fb, antes, "subrayado {k} debe verse en el fotograma inmediato");
    }

    let final_nitido = frame(&mut v);
    let distintos = fb.iter().zip(&final_nitido).filter(|(a, b)| a != b).count();
    assert_eq!(distintos, 0, "{distintos} píxeles distintos entre fotograma inmediato y nítido");

    drop(v);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn zoom_continuo_y_reajuste_sin_parpadeo_blanco() {
    // Hoja entera pintada de azul (0 píxeles blancos reales): cualquier hueco o
    // costura al hacer zoom aparecería inmediatamente como 0xFFFFFF.
    let content = b"0.2 0.35 0.65 rg 0 0 300 360 re f";
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 360] /Contents 4 0 R >>".to_vec(),
        [
            format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(),
            &content[..],
            b"\nendstream",
        ]
        .concat(),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        bytes.extend_from_slice(o);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let x = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f\r\n", objs.len() + 1).as_bytes());
    for o in offs {
        bytes.extend_from_slice(format!("{o:010} 00000 n\r\n").as_bytes());
    }
    bytes.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes(),
    );

    let dir = std::env::temp_dir().join(format!("motorpdf-zoom-smooth-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let orig = dir.join("azul.pdf");
    std::fs::write(&orig, bytes).unwrap();

    let mut v = open(&orig);
    v.fit_width();
    let _ = frame(&mut v);

    let mut fb = vec![0u32; (W * H) as usize];
    let comprobar_sin_blancos = |fb: &[u32], paso: &str| {
        // Comprobamos la zona central de la hoja (lejos del borde de 1 px).
        let mut blancos = 0usize;
        for y in 60..(H as usize - 60) {
            for x in 60..(W as usize - 60) {
                if fb[y * W as usize + x] == 0xFFFFFF {
                    blancos += 1;
                }
            }
        }
        assert_eq!(blancos, 0, "{paso}: aparecieron {blancos} píxeles blancos al hacer zoom");
    };

    // Pellizco 1 (acercar).
    v.set_pinching(true);
    for k in 0..8 {
        v.zoom_at(1.12, W as f64 * 0.5, H as f64 * 0.5);
        v.render(&mut fb, W, H);
        comprobar_sin_blancos(&fb, &format!("pellizco 1 paso {k}"));
    }
    v.set_pinching(false);
    // Esperar a que asiente y disparar un segundo pellizco inmediato antes de terminar mosaicos.
    std::thread::sleep(Duration::from_millis(75));
    v.render(&mut fb, W, H);
    comprobar_sin_blancos(&fb, "asentamiento 1");

    // Pellizco 2 encadenado (acercar más sin perder el zoom base en recent_zooms).
    v.set_pinching(true);
    for k in 0..6 {
        v.zoom_at(1.14, W as f64 * 0.5, H as f64 * 0.5);
        v.render(&mut fb, W, H);
        comprobar_sin_blancos(&fb, &format!("pellizco 2 paso {k}"));
    }
    v.set_pinching(false);
    std::thread::sleep(Duration::from_millis(75));
    v.render(&mut fb, W, H);
    comprobar_sin_blancos(&fb, "asentamiento 2");

    // Pellizco 3 (alejar rápido de golpe).
    v.set_pinching(true);
    for k in 0..8 {
        v.zoom_at(0.84, W as f64 * 0.5, H as f64 * 0.5);
        v.render(&mut fb, W, H);
        comprobar_sin_blancos(&fb, &format!("alejar paso {k}"));
    }
    v.set_pinching(false);
    std::thread::sleep(Duration::from_millis(75));
    v.render(&mut fb, W, H);
    comprobar_sin_blancos(&fb, "asentamiento 3");

    // Al esperar a que termine, queda nítido sin ningún píxel blanco.
    let fin = frame(&mut v);
    comprobar_sin_blancos(&fin, "final nítido");

    drop(v);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn zoom_sobre_zona_subrayada_nunca_oculta_el_subrayado() {
    // Hoja blanca con un subrayado amarillo grueso en el centro: al hacer zoom
    // acercando, subrayar de nuevo y volver al zoom anterior, el subrayado no
    // puede desaparecer en ningún fotograma intermedio mientras trabajan los hilos.
    let content = b"";
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 360] /Contents 4 0 R >>".to_vec(),
        [
            format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(),
            &content[..],
            b"\nendstream",
        ]
        .concat(),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        bytes.extend_from_slice(o);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let x = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f\r\n", objs.len() + 1).as_bytes());
    for o in offs {
        bytes.extend_from_slice(format!("{o:010} 00000 n\r\n").as_bytes());
    }
    bytes.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes(),
    );

    let dir = std::env::temp_dir().join(format!("motorpdf-zoom-hl-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let orig = dir.join("subrayado.pdf");
    std::fs::write(&orig, bytes).unwrap();

    let mut v = open(&orig);
    v.fit_width();
    let _ = frame(&mut v);

    // Subrayado grueso horizontal cruzando todo el centro de la hoja.
    v.add_pen_stroke(0, &[Pt::new(20.0, 180.0), Pt::new(280.0, 180.0)], 40.0, [1.0, 0.9, 0.16], true)
        .unwrap();
    let _ = frame(&mut v);

    let mut fb = vec![0u32; (W * H) as usize];
    let comprobar_subrayado_visible = |v: &Viewer, fb: &[u32], paso: &str| {
        let Some((sx, sy)) = v.page_to_screen(0, Pt::new(150.0, 180.0)) else {
            return;
        };
        let (ix, iy) = (sx.round() as isize, sy.round() as isize);
        if ix < 0 || iy < 0 || ix >= W as isize || iy >= H as isize {
            return;
        }
        let px = fb[iy as usize * W as usize + ix as usize];
        let r = (px >> 16) & 0xFF;
        let g = (px >> 8) & 0xFF;
        let b = px & 0xFF;
        assert!(
            r > 200 && g > 180 && b < 150,
            "{paso}: el subrayado desapareció (px=0x{px:06X} en ({ix},{iy}))"
        );
    };

    // 1. Acercar con pellizco sobre el centro del subrayado y muestrear cada fotograma
    //    mientras los hilos componen los mosaicos del nuevo zoom.
    let (cx, cy) = v.page_to_screen(0, Pt::new(150.0, 180.0)).unwrap();
    v.set_pinching(true);
    for k in 0..6 {
        v.zoom_at(1.15, cx, cy);
        v.render(&mut fb, W, H);
        comprobar_subrayado_visible(&v, &fb, &format!("acercar {k}"));
    }
    v.set_pinching(false);
    std::thread::sleep(Duration::from_millis(75));
    let t0 = Instant::now();
    loop {
        let again = v.render(&mut fb, W, H);
        comprobar_subrayado_visible(&v, &fb, "asentar acercar");
        if again.is_none() && v.sharp() && v.idle() {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(1));
    }

    // 2. Añadir un segundo subrayado a este zoom y volver al zoom anterior (donde
    //    aún existen mosaicos viejos sin este segundo subrayado).
    v.add_pen_stroke(0, &[Pt::new(20.0, 180.0), Pt::new(280.0, 180.0)], 40.0, [0.2, 0.9, 0.3], true)
        .unwrap();
    v.render(&mut fb, W, H);

    let (cx2, cy2) = v.page_to_screen(0, Pt::new(150.0, 180.0)).unwrap();
    v.set_pinching(true);
    for k in 0..6 {
        v.zoom_at(1.0 / 1.15, cx2, cy2);
        v.render(&mut fb, W, H);
        let Some((sx, sy)) = v.page_to_screen(0, Pt::new(150.0, 180.0)) else { continue };
        let px = fb[sy.round() as usize * W as usize + sx.round() as usize];
        // Con amarillo + verde multiplicados, el canal azul sigue bajo y rojo bajó mucho (verde).
        assert_ne!(px, 0xFFFFFF, "alejar {k}: parpadeó a blanco");
        assert!((px & 0xFF) < 120, "alejar {k}: desaparecieron los subrayados (0x{px:06X})");
        assert!(((px >> 16) & 0xFF) < 150, "alejar {k}: volvió al subrayado viejo sin el verde (0x{px:06X})");
    }
    v.set_pinching(false);
    std::thread::sleep(Duration::from_millis(75));
    let t1 = Instant::now();
    loop {
        let again = v.render(&mut fb, W, H);
        let Some((sx, sy)) = v.page_to_screen(0, Pt::new(150.0, 180.0)) else { break };
        let px = fb[sy.round() as usize * W as usize + sx.round() as usize];
        assert_ne!(px, 0xFFFFFF, "asentar alejar: parpadeó a blanco");
        assert!(((px >> 16) & 0xFF) < 150, "asentar alejar: parpadeó al subrayado viejo (0x{px:06X})");
        if again.is_none() && v.sharp() && v.idle() {
            break;
        }
        assert!(t1.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(1));
    }

    drop(v);
    let _ = std::fs::remove_dir_all(&dir);
}
