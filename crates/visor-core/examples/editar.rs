//! Edición sin ventana: busca un texto, lo cambia, deshace, vuelve a
//! cambiarlo y guarda en otro fichero, que se vuelve a abrir para comprobarlo.
//!
//!   cargo run --release -p visor-core --example editar -- libro.pdf "viejo" "nuevo" salida.pdf

use std::path::Path;
use std::time::{Duration, Instant};

use visor_core::Viewer;

const W: u32 = 1400;
const H: u32 = 900;

fn settle(v: &mut Viewer, fb: &mut [u32]) -> Duration {
    let t0 = Instant::now();
    loop {
        let wake = v.render(fb, W, H);
        if wake.is_none() && v.sharp() && v.idle() {
            return t0.elapsed();
        }
        std::thread::sleep(Duration::from_millis(2));
        if t0.elapsed() > Duration::from_secs(20) {
            return t0.elapsed();
        }
    }
}

fn find(v: &mut Viewer, fb: &mut [u32], q: &str) -> usize {
    v.search(q);
    loop {
        v.render(fb, W, H);
        let (n, _, done, _, _) = v.search_status().unwrap();
        if done {
            return n;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (pdf, old, new, out) = (Path::new(&a[1]), &a[2], &a[3], Path::new(&a[4]));
    let mut fb = vec![0u32; (W * H) as usize];
    let mut v = Viewer::open(pdf, Box::new(|| {})).expect("abrir");
    settle(&mut v, &mut fb);

    println!("\"{old}\": {} veces", find(&mut v, &mut fb, old));
    assert!(v.select_search_hit());
    println!("Seleccionado: {:?}", v.editable_selection());
    let t = Instant::now();
    let kind = v.edit_selection(new).expect("editar");
    let t_edit = t.elapsed();
    let t_sharp = settle(&mut v, &mut fb);
    println!(
        "Editado ({kind:?}) en {:.1} ms, página nítida de nuevo en {:.0} ms; cambios sin guardar: {}",
        t_edit.as_secs_f64() * 1e3,
        t_sharp.as_secs_f64() * 1e3,
        v.is_dirty()
    );
    println!("Ahora \"{new}\": {} veces", find(&mut v, &mut fb, new));

    v.undo().unwrap();
    settle(&mut v, &mut fb);
    println!(
        "Tras deshacer: \"{old}\" {} veces, \"{new}\" {} veces, sin guardar: {}",
        find(&mut v, &mut fb, old),
        find(&mut v, &mut fb, new),
        v.is_dirty()
    );

    find(&mut v, &mut fb, old);
    v.select_search_hit();
    v.edit_selection(new).unwrap();
    v.save_to(out).expect("guardar");
    println!("Guardado en {} (sin guardar: {})", out.display(), v.is_dirty());

    let mut w = Viewer::open(out, Box::new(|| {})).expect("reabrir");
    settle(&mut w, &mut fb);
    println!("Reabierto: \"{new}\" {} veces", find(&mut w, &mut fb, new));
}
