//! `motor`: herramienta para probar y medir el motor PDF.
//!
//!   motor info  <fichero.pdf>
//!   motor page  <fichero.pdf> <n>        (n empieza en 1)
//!   motor obj   <fichero.pdf> <num>
//!   motor bench <fichero.pdf>

use std::process::ExitCode;
use std::time::{Duration, Instant};

use motor::{Document, ObjRef};

fn ms(d: Duration) -> String {
    let us = d.as_secs_f64() * 1e6;
    if us < 1000.0 {
        format!("{us:.1} µs")
    } else {
        format!("{:.2} ms", us / 1000.0)
    }
}

fn open(path: &str) -> Result<(Document, Duration), String> {
    let t = Instant::now();
    let doc = Document::open(path).map_err(|e| format!("no se pudo abrir '{path}': {e}"))?;
    Ok((doc, t.elapsed()))
}

fn info(path: &str) -> Result<(), String> {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let (doc, t) = open(path)?;
    println!("Fichero:     {path}");
    println!("Tamaño:      {:.2} MB", size as f64 / 1_048_576.0);
    println!("Versión PDF: {}", doc.version());
    println!("Páginas:     {}", doc.page_count());
    println!("Objetos:     {}", doc.object_count());
    println!("Cifrado:     {}", if doc.is_encrypted() { "sí" } else { "no" });
    println!("Reparado:    {}", if doc.was_repaired() { "sí" } else { "no" });
    println!("Apertura:    {}", ms(t));
    Ok(())
}

fn page(path: &str, n: &str) -> Result<(), String> {
    let n: usize = n.parse().map_err(|_| "número de página inválido".to_string())?;
    if n == 0 {
        return Err("las páginas empiezan en 1".into());
    }
    let (doc, t_open) = open(path)?;
    let t = Instant::now();
    let p = doc.page(n - 1).map_err(|e| e.to_string())?;
    let t_page = t.elapsed();
    let (w, h) = p.size();
    println!("Página {} de {}", n, doc.page_count());
    println!("Objeto:   {} {} R", p.id.num, p.id.gen);
    println!(
        "Tamaño:   {:.1} x {:.1} pt ({:.0} x {:.0} mm)",
        w,
        h,
        w * 25.4 / 72.0,
        h * 25.4 / 72.0
    );
    println!("Rotación: {}°", p.rotate);
    println!("Apertura: {}   Ir a la página: {}", ms(t_open), ms(t_page));
    Ok(())
}

fn obj(path: &str, num: &str) -> Result<(), String> {
    let num: u32 = num.parse().map_err(|_| "número de objeto inválido".to_string())?;
    let (doc, _) = open(path)?;
    let o = doc.get(ObjRef::new(num, 0)).map_err(|e| e.to_string())?;
    println!("{num} 0 obj\n{o}");
    if let Some(s) = o.as_stream() {
        match doc.decode_stream(s) {
            Ok(d) => {
                let shown = &d[..d.len().min(2000)];
                println!("--- {} bytes decodificados ---", d.len());
                println!("{}", String::from_utf8_lossy(shown));
            }
            Err(e) => println!("(no se pudo decodificar: {e})"),
        }
    }
    Ok(())
}

fn bench(path: &str) -> Result<(), String> {
    // Apertura: mejor de 5 (la primera incluye la caché de disco del sistema).
    let mut best = Duration::MAX;
    for _ in 0..5 {
        let (_, t) = open(path)?;
        best = best.min(t);
    }
    let (doc, _) = open(path)?;
    let n = doc.page_count();
    println!("{} páginas, {} objetos", n, doc.object_count());
    println!("Apertura (mejor de 5):        {}", ms(best));
    if n == 0 {
        return Ok(());
    }

    let t = Instant::now();
    doc.page(n - 1).map_err(|e| e.to_string())?;
    println!("Saltar a la última página:    {}", ms(t.elapsed()));

    let mid = n / 2;
    let t = Instant::now();
    doc.page(mid).map_err(|e| e.to_string())?;
    println!("Saltar a la página {:<9} {}", format!("{}:", mid + 1), ms(t.elapsed()));

    // Accesos aleatorios en un documento recién abierto.
    let (doc, _) = open(path)?;
    let samples = 1000.min(n);
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let t = Instant::now();
    for _ in 0..samples {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        doc.page((x % n as u64) as usize).map_err(|e| e.to_string())?;
    }
    let el = t.elapsed();
    println!(
        "{} saltos aleatorios:        {} total, {} de media",
        samples,
        ms(el),
        ms(el / samples as u32)
    );

    let (doc, _) = open(path)?;
    let t = Instant::now();
    for i in 0..n {
        doc.page(i).map_err(|e| e.to_string())?;
    }
    println!("Recorrer todas las páginas:   {}", ms(t.elapsed()));
    Ok(())
}

fn usage() -> ExitCode {
    eprintln!(
        "Uso:\n  motor info  <fichero.pdf>\n  motor page  <fichero.pdf> <n>\n  motor obj   <fichero.pdf> <num>\n  motor bench <fichero.pdf>"
    );
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let a = |i: usize| args.get(i).map(String::as_str);
    let r = match (a(1), a(2), a(3)) {
        (Some("info"), Some(f), _) => info(f),
        (Some("page"), Some(f), Some(n)) => page(f, n),
        (Some("obj"), Some(f), Some(n)) => obj(f, n),
        (Some("bench"), Some(f), _) => bench(f),
        _ => return usage(),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}
