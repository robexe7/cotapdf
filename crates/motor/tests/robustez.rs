//! Robustez: PDFs rotos, trucados o maliciosos no pueden tumbar el motor.
//! Como mucho, una página da error; nunca un fallo interno ni un cuelgue.

use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;
use std::time::Duration;

use motor::render::{build_display_list_and_text, render_page_parallel};
use motor::Document;

fn fixtures() -> Vec<(String, Vec<u8>)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut v: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "pdf"))
        .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(&p).unwrap()))
        .collect();
    v.sort();
    v
}

/// Todo lo que hace el visor con un PDF: abrir, interpretar, pintar (a poca
/// resolución), texto, anotaciones, campos y capas.
fn exercise(bytes: Vec<u8>) {
    let Ok(doc) = Document::from_bytes(bytes) else { return };
    let n = doc.page_count().min(3);
    for i in 0..n {
        let Ok(page) = doc.page(i) else { continue };
        if let Ok((list, _text)) = build_display_list_and_text(&doc, &page) {
            let _ = render_page_parallel(&list, &page, 0.2, 128, 1);
        }
        let _ = motor::annot::list(&doc, i);
    }
    let _ = motor::forms::fields(&doc);
    let _ = doc.layers();
}

/// Generador pseudoaleatorio determinista (los fallos se pueden repetir).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Estropea un PDF de una de varias maneras.
fn mutate(src: &[u8], rng: &mut Rng) -> Vec<u8> {
    let mut b = src.to_vec();
    let edits = 1 + rng.below(6);
    for _ in 0..edits {
        if b.is_empty() {
            break;
        }
        let i = rng.below(b.len());
        match rng.below(7) {
            // Un byte cualquiera.
            0 => b[i] = rng.next() as u8,
            // Un carácter "peligroso" del formato.
            1 => b[i] = b"0123456789-.<>[]()/ \nRobjR"[rng.below(26)],
            // Un número enorme o negativo en medio.
            2 => {
                let n: &[u8] = [&b"999999999"[..], b"-1", b"4294967296", b"0"][rng.below(4)];
                b.splice(i..(i + 1).min(b.len()), n.iter().copied());
            }
            // Borrar un trozo.
            3 => {
                let len = 1 + rng.below(64);
                b.drain(i..(i + len).min(b.len()));
            }
            // Duplicar un trozo.
            4 => {
                let len = 1 + rng.below(256);
                let piece: Vec<u8> = b[i..(i + len).min(b.len())].to_vec();
                b.splice(i..i, piece);
            }
            // Cortar el fichero.
            5 => b.truncate(i),
            // Cambiar bytes por otros del propio fichero.
            _ => {
                let j = rng.below(b.len());
                b.swap(i, j);
            }
        }
    }
    b
}

/// Ejecuta `exercise` en otro hilo con un límite de tiempo. Devuelve el
/// problema encontrado, si lo hay.
fn run_case(bytes: Vec<u8>, limit: Duration) -> Option<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let r = catch_unwind(AssertUnwindSafe(|| exercise(bytes)));
        let _ = tx.send(r.err().map(|p| motor::sync::panic_message(&*p)));
    });
    match rx.recv_timeout(limit) {
        Ok(None) => None,
        Ok(Some(msg)) => Some(format!("fallo interno: {msg}")),
        Err(_) => Some("cuelgue (más de 20 s)".into()),
    }
}

#[test]
fn pdfs_estropeados_no_tumban_el_motor() {
    // Los fallos se cuentan aquí; que no ensucien la salida.
    std::panic::set_hook(Box::new(|_| {}));
    let cases_per_file = std::env::var("MOTOR_FUZZ_CASOS").ok().and_then(|v| v.parse().ok()).unwrap_or(40usize);
    let mut problems: Vec<String> = Vec::new();
    let mut total = 0;
    for (name, src) in fixtures() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (src.len() as u64).wrapping_mul(31));
        for k in 0..cases_per_file {
            let bytes = mutate(&src, &mut rng);
            total += 1;
            if let Some(dir) = std::env::var_os("MOTOR_FUZZ_TRAZA") {
                // Deja el caso en disco antes de probarlo (si el proceso
                // aborta, el último fichero es el culpable).
                let _ = std::fs::write(std::path::Path::new(&dir).join("ultimo.pdf"), &bytes);
                eprintln!("{name} caso {k}");
            }
            let t0 = std::time::Instant::now();
            let keep = bytes.clone();
            let r = run_case(bytes, Duration::from_secs(20));
            if std::env::var_os("MOTOR_FUZZ_TRAZA").is_some() && t0.elapsed() > Duration::from_millis(500) {
                eprintln!("LENTO {name} caso {k}: {:?}", t0.elapsed());
                let dir = std::env::var_os("MOTOR_FUZZ_TRAZA").unwrap();
                let _ = std::fs::write(std::path::Path::new(&dir).join(format!("lento_{name}_{k}.pdf")), &keep);
            }
            if let Some(p) = r {
                problems.push(format!("{name} caso {k}: {p}"));
            }
        }
    }
    let _ = std::panic::take_hook();
    assert!(
        problems.is_empty(),
        "{} de {total} PDFs estropeados dieron problemas:\n{}",
        problems.len(),
        problems.iter().take(25).cloned().collect::<Vec<_>>().join("\n")
    );
}

/// PDF de una página cuyo contenido es una "bomba": pocos KB comprimidos que
/// se convierten en más de 512 MB al descomprimirse.
fn bomba() -> Vec<u8> {
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    let zeros = vec![b' '; 1 << 20];
    for _ in 0..600 {
        enc.write_all(&zeros).unwrap();
    }
    let data = enc.finish().unwrap();
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >>".to_vec(),
        [format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", data.len()).as_bytes(), &data, b"\nendstream"].concat(),
    ];
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let x = out.len();
    out.extend_from_slice(b"xref\n0 5\n0000000000 65535 f\r\n");
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n\r\n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n").as_bytes());
    out
}

#[test]
fn bomba_de_descompresion_se_rechaza() {
    let pdf = bomba();
    assert!(pdf.len() < 2 << 20, "la bomba ocupa {} bytes", pdf.len());
    let doc = Document::from_bytes(pdf).unwrap();
    let page = doc.page(0).unwrap();
    // No revienta ni se queda con 600 MB: la página sale vacía (o con error).
    let r = catch_unwind(AssertUnwindSafe(|| build_display_list_and_text(&doc, &page)));
    let r = r.expect("no debe haber fallo interno");
    if let Ok((list, _)) = r {
        assert!(list.items.is_empty());
    }
    // El filtro, directamente, da un error claro.
    let e = motor::filter::flate(&{
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        let zeros = vec![0u8; 1 << 20];
        for _ in 0..(motor::filter::MAX_DECODED >> 20) + 8 {
            enc.write_all(&zeros).unwrap();
        }
        enc.finish().unwrap()
    })
    .unwrap_err();
    assert!(e.to_string().contains("bomba"), "{e}");
}
