//! CLI adapter implementing the `pdf-arena` benchmark protocol for `motor`.
//!
//! Usage:
//!   cota_arena <FILE.pdf> <SIDE_PX> <PREFIX> <PAGE> [PAGE...]
//!
//! Opens the PDF once, renders each 1-based page with its longer side fitted to
//! `SIDE_PX`, writes `<PREFIX>_p<PAGE>.ppm` (binary P6), and emits one JSON line
//! per step on stdout.

use std::env;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::time::Instant;

use motor::render::{build_display_list, render_page_parallel};
use motor::Document;

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn emit_line(line: &str) {
    let stdout = io::stdout();
    let mut lock = stdout.lock();
    let _ = writeln!(lock, "{line}");
    let _ = lock.flush();
}

fn write_ppm(path: &str, width: u32, height: u32, rgba: &[u8]) -> io::Result<()> {
    let file = File::create(path)?;
    let mut w = BufWriter::with_capacity(256 * 1024, file);
    write!(w, "P6\n{width} {height}\n255\n")?;
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for px in rgba.chunks_exact(4) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    w.write_all(&rgb)?;
    w.flush()
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 5 {
        eprintln!("usage: {} <FILE.pdf> <SIDE_PX> <PREFIX> <PAGE> [PAGE...]", args[0]);
        std::process::exit(2);
    }
    let pdf_path = &args[1];
    let side: u32 = args[2].parse().unwrap_or(1000).max(1);
    let prefix = &args[3];
    let pages: Vec<usize> = args[4..]
        .iter()
        .filter_map(|s| s.parse::<usize>().ok())
        .collect();

    emit_line(&format!(
        "{{\"paso\":\"motor\",\"nombre\":\"Cota PDF\",\"version\":\"{}\"}}",
        json_escape(env!("CARGO_PKG_VERSION"))
    ));

    let t0 = Instant::now();
    let doc = match Document::open(Path::new(pdf_path)) {
        Ok(d) => d,
        Err(e) => {
            emit_line(&format!(
                "{{\"paso\":\"abrir\",\"error\":\"{}\"}}",
                json_escape(&e.to_string())
            ));
            std::process::exit(1);
        }
    };
    let open_s = t0.elapsed().as_secs_f64();
    let total_pages = doc.page_count();
    emit_line(&format!(
        "{{\"paso\":\"abrir\",\"s\":{open_s:.6},\"paginas\":{total_pages}}}"
    ));

    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);

    for n in pages {
        if n == 0 || n > total_pages {
            emit_line(&format!(
                "{{\"paso\":\"pagina\",\"n\":{n},\"error\":\"page out of range\"}}"
            ));
            continue;
        }
        let tp = Instant::now();
        let pg = match doc.page(n - 1) {
            Ok(p) => p,
            Err(e) => {
                emit_line(&format!(
                    "{{\"paso\":\"pagina\",\"n\":{n},\"error\":\"{}\"}}",
                    json_escape(&e.to_string())
                ));
                continue;
            }
        };
        let (wpt, hpt) = pg.size();
        if !wpt.is_finite() || !hpt.is_finite() || wpt <= 0.0 || hpt <= 0.0 {
            emit_line(&format!(
                "{{\"paso\":\"pagina\",\"n\":{n},\"error\":\"invalid page dimensions\"}}"
            ));
            continue;
        }
        let max_pt = wpt.max(hpt);
        let zoom = (side as f64) / max_pt;
        let list = match build_display_list(&doc, &pg) {
            Ok(l) => l,
            Err(e) => {
                emit_line(&format!(
                    "{{\"paso\":\"pagina\",\"n\":{n},\"error\":\"{}\"}}",
                    json_escape(&e.to_string())
                ));
                continue;
            }
        };
        let pix = render_page_parallel(&list, &pg, zoom, 256, threads);
        let render_s = tp.elapsed().as_secs_f64();

        let ppm_path = format!("{prefix}_p{n}.ppm");
        if let Err(e) = write_ppm(&ppm_path, pix.width, pix.height, &pix.data) {
            emit_line(&format!(
                "{{\"paso\":\"pagina\",\"n\":{n},\"error\":\"{}\"}}",
                json_escape(&e.to_string())
            ));
            continue;
        }
        emit_line(&format!(
            "{{\"paso\":\"pagina\",\"n\":{n},\"s\":{render_s:.6},\"pt\":[{wpt:.3},{hpt:.3}],\"px\":[{},{}]}}",
            pix.width, pix.height
        ));
    }
}
