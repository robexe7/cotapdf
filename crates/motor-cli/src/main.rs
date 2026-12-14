//! `motor`: herramienta para probar y medir el motor PDF.
//!
//!   motor info  <fichero.pdf>
//!   motor page  <fichero.pdf> <n>        (n empieza en 1)
//!   motor obj   <fichero.pdf> <num>
//!   motor bench <fichero.pdf>
//!   motor capas <fichero.pdf>
//!   motor texto <fichero.pdf> <n>
//!   motor buscar <fichero.pdf> <texto>
//!   motor paginas <fichero.pdf> 3,1,2g90 <salida.pdf>   (orden, borrar, girar)
//!   motor extraer <fichero.pdf> 2,5 <salida.pdf>
//!   motor unir <a.pdf> <b.pdf> <salida.pdf>
//!   motor campos <fichero.pdf>
//!   motor rellenar <fichero.pdf> <salida.pdf> nombre=valor ...
//!   motor render <fichero.pdf> <n> <salida.png> [--dpi 150] [--gray] [--eink 16]
//!                [--threads N] [--tile 256] [--crop x,y,w,h]
//!                [--todas-capas] [--mostrar NOMBRE] [--ocultar NOMBRE]

use std::process::ExitCode;
use std::time::{Duration, Instant};

use motor::render::{self, pixmap::encode_png};
use motor::{Document, ObjRef, Object};

fn render_cmd(args: &[String]) -> Result<(), String> {
    let [path, n, out, rest @ ..] = args else {
        return Err("uso: motor render <fichero.pdf> <n> <salida.png> [opciones]".into());
    };
    let n: usize = n
        .parse()
        .map_err(|_| "número de página inválido".to_string())?;
    let mut dpi = 150.0f64;
    let mut gray = false;
    let mut eink: Option<u32> = None;
    let mut threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let mut tile = 256u32;
    let mut crop: Option<[u32; 4]> = None;
    // Capas: (nombre o "*", visible)
    let mut layer_changes: Vec<(String, bool)> = Vec::new();
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().ok_or(format!("falta el valor de {a}"));
        match a.as_str() {
            "--dpi" => dpi = val()?.parse().map_err(|_| "dpi inválido")?,
            "--gray" => gray = true,
            "--eink" => eink = Some(val()?.parse().map_err(|_| "niveles inválidos")?),
            "--threads" => threads = val()?.parse().map_err(|_| "hilos inválidos")?,
            "--tile" => tile = val()?.parse().map_err(|_| "tamaño de mosaico inválido")?,
            "--crop" => {
                let v: Vec<u32> = val()?.split(',').filter_map(|s| s.parse().ok()).collect();
                if v.len() != 4 {
                    return Err("--crop necesita x,y,ancho,alto (en píxeles)".into());
                }
                crop = Some([v[0], v[1], v[2], v[3]]);
            }
            "--todas-capas" => layer_changes.push(("*".into(), true)),
            "--mostrar" => layer_changes.push((val()?, true)),
            "--ocultar" => layer_changes.push((val()?, false)),
            other => return Err(format!("opción desconocida {other}")),
        }
    }
    if n == 0 {
        return Err("las páginas empiezan en 1".into());
    }

    let (doc, t_open) = open(path)?;
    for (name, visible) in &layer_changes {
        for l in doc.layers() {
            if name == "*" || l.name == *name {
                doc.set_layer_visible(l.id, *visible);
            }
        }
    }
    let t = Instant::now();
    let page = doc.page(n - 1).map_err(|e| e.to_string())?;
    let t_page = t.elapsed();

    let t = Instant::now();
    let list = render::build_display_list(&doc, &page).map_err(|e| e.to_string())?;
    let t_list = t.elapsed();

    let zoom = dpi / 72.0;
    let t = Instant::now();
    let pix = match crop {
        Some([x, y, w, h]) => render::render_tile(&list, &page, zoom, x, y, w, h),
        None => render::render_page_parallel(&list, &page, zoom, tile, threads),
    };
    let t_paint = t.elapsed();

    let t = Instant::now();
    let png = if let Some(levels) = eink {
        encode_png(pix.width, pix.height, 0, &pix.to_eink(levels))
    } else if gray {
        encode_png(pix.width, pix.height, 0, &pix.to_gray())
    } else {
        pix.encode_png()
    };
    std::fs::write(out, &png).map_err(|e| format!("no se pudo escribir {out}: {e}"))?;
    let t_png = t.elapsed();

    let (f, s, i, c) = list.stats();
    println!(
        "Página {n}: {}x{} px a {dpi} ppp → {out}",
        pix.width, pix.height
    );
    println!(
        "Elementos: {f} rellenos, {s} trazos, {i} imágenes, {c} recortes ({:.1} MB en memoria, {} segmentos)",
        list.memory_bytes() as f64 / 1e6,
        list.verbs.len()
    );
    println!("Abrir:            {}", ms(t_open));
    println!("Localizar página: {}", ms(t_page));
    println!("Interpretar:      {}", ms(t_list));
    println!(
        "Pintar:           {}{}",
        ms(t_paint),
        if crop.is_some() {
            " (1 mosaico)".to_string()
        } else {
            format!(" ({threads} hilos)")
        }
    );
    println!("Guardar PNG:      {}", ms(t_png));
    if !list.warnings.is_empty() {
        println!(
            "Aún no soportado en esta página: {}",
            list.warnings.join("; ")
        );
    }
    Ok(())
}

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
    // Contraseña opcional para PDFs protegidos: variable MOTOR_PASSWORD.
    let pw = std::env::var("MOTOR_PASSWORD").unwrap_or_default();
    let doc = Document::open_with_password(path, pw.as_bytes())
        .map_err(|e| format!("no se pudo abrir '{path}': {e}"))?;
    Ok((doc, t.elapsed()))
}

fn layers(path: &str) -> Result<(), String> {
    let (doc, _) = open(path)?;
    let ls = doc.layers();
    if ls.is_empty() {
        println!("El documento no tiene capas.");
    }
    for l in &ls {
        println!("[{}] {}", if l.default_visible { "x" } else { " " }, l.name);
    }
    if !ls.is_empty() {
        let pages: Vec<String> = (0..doc.page_count())
            .filter(|&i| doc.page_uses_layers(i))
            .map(|i| (i + 1).to_string())
            .collect();
        println!(
            "Páginas que usan capas: {} de {} ({})",
            pages.len(),
            doc.page_count(),
            pages.join(", ")
        );
    }
    Ok(())
}

fn text_cmd(path: &str, n: &str) -> Result<(), String> {
    let n: usize = n.parse().map_err(|_| "número de página inválido".to_string())?;
    if n == 0 {
        return Err("las páginas empiezan en 1".into());
    }
    let (doc, _) = open(path)?;
    let page = doc.page(n - 1).map_err(|e| e.to_string())?;
    let t = Instant::now();
    let text = render::extract_text(&doc, &page).map_err(|e| e.to_string())?;
    let el = t.elapsed();
    println!("{}", text.text());
    eprintln!("({} caracteres en {})", text.chars.len(), ms(el));
    Ok(())
}

/// Busca en todo el documento, repartiendo las páginas entre hilos.
fn search_cmd(path: &str, query: &str) -> Result<(), String> {
    let (doc, _) = open(path)?;
    let n = doc.page_count();
    let t = Instant::now();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let found = std::sync::Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= n {
                    break;
                }
                let Ok(page) = doc.page(i) else { continue };
                let Ok(text) = render::extract_text(&doc, &page) else {
                    continue;
                };
                let m = text.search(query);
                if !m.is_empty() {
                    let ctx: Vec<String> = m
                        .iter()
                        .take(3)
                        .map(|m| {
                            let a = m.start.saturating_sub(30);
                            text.range_text(a, (m.end + 30).min(text.chars.len()))
                                .replace('\n', " ")
                        })
                        .collect();
                    found.lock().unwrap().push((i, m.len(), ctx));
                }
            });
        }
    });
    let mut found = found.into_inner().unwrap();
    found.sort();
    let total: usize = found.iter().map(|f| f.1).sum();
    for (i, k, ctx) in &found {
        println!("Página {}: {k} veces", i + 1);
        for c in ctx {
            println!("    …{c}…");
        }
    }
    println!(
        "{total} resultados en {} de {n} páginas ({})",
        found.len(),
        ms(t.elapsed())
    );
    Ok(())
}

/// Prueba del guardado incremental: reescribe el contenido de la página 1
/// (idéntico, recomprimido) como una actualización al final del fichero.
fn rewrite_cmd(path: &str, out: &str) -> Result<(), String> {
    let (doc, _) = open(path)?;
    let page = doc.page(0).map_err(|e| e.to_string())?;
    let mut up = motor::writer::Update::new(&doc);
    let contents = page.dict.get(b"Contents").cloned();
    let refs: Vec<ObjRef> = match &contents {
        Some(Object::Ref(r)) => vec![*r],
        Some(Object::Array(a)) => a.iter().filter_map(|o| o.as_objref()).collect(),
        _ => Vec::new(),
    };
    for r in refs {
        let o = doc.get(r).map_err(|e| e.to_string())?;
        if let Some(s) = o.as_stream() {
            let data = doc.decode_stream(s).map_err(|e| e.to_string())?;
            up.set(r, motor::writer::new_stream(Some(&s.dict), &data));
        }
    }
    let t = Instant::now();
    let bytes = up.apply(&doc).map_err(|e| e.to_string())?;
    std::fs::write(out, &bytes).map_err(|e| e.to_string())?;
    println!(
        "{} objetos reescritos; +{} bytes; {}",
        up.objects.len(),
        bytes.len() - doc.data().len(),
        ms(t.elapsed())
    );
    Ok(())
}

/// Cambia la primera aparición de un texto en una página y guarda el resultado.
fn edit_cmd(path: &str, n: &str, old: &str, new: &str, out: &str) -> Result<(), String> {
    let n: usize = n.parse().map_err(|_| "número de página inválido".to_string())?;
    let (doc, _) = open(path)?;
    let page = doc.page(n.saturating_sub(1)).map_err(|e| e.to_string())?;
    let text = render::extract_text(&doc, &page).map_err(|e| e.to_string())?;
    let m = text
        .search(old)
        .into_iter()
        .next()
        .ok_or(format!("no se encontró \"{old}\" en la página {n}"))?;
    let t = Instant::now();
    let r = motor::edit::replace_text(&doc, n - 1, m.start, m.end, new).map_err(|e| e.to_string())?;
    std::fs::write(out, &r.bytes).map_err(|e| e.to_string())?;
    println!(
        "Cambiado \"{}\" → \"{new}\" ({}) en {}; +{} bytes",
        text.range_text(m.start, m.end),
        match r.kind {
            motor::edit::EditKind::SameFont => "con la fuente original",
            motor::edit::EditKind::Fallback => "con fuente de respaldo: la original no tiene esas letras",
        },
        ms(t.elapsed()),
        r.bytes.len() - doc.data().len()
    );
    Ok(())
}

/// Resalta todas las apariciones de un texto en una página.
fn highlight_cmd(path: &str, n: &str, what: &str, out: &str) -> Result<(), String> {
    let n: usize = n.parse().map_err(|_| "número de página inválido".to_string())?;
    let (doc, _) = open(path)?;
    let page = doc.page(n.saturating_sub(1)).map_err(|e| e.to_string())?;
    let text = render::extract_text(&doc, &page).map_err(|e| e.to_string())?;
    let quads: Vec<_> = text.search(what).into_iter().flat_map(|m| m.quads).collect();
    if quads.is_empty() {
        return Err(format!("no se encontró \"{what}\" en la página {n}"));
    }
    let bytes = motor::annot::add_highlight(&doc, n - 1, &quads, [1.0, 0.85, 0.0])
        .map_err(|e| e.to_string())?;
    std::fs::write(out, &bytes).map_err(|e| e.to_string())?;
    println!("{} rectángulos resaltados → {out}", quads.len());
    Ok(())
}

/// Lista las anotaciones de todas las páginas.
fn annots_cmd(path: &str) -> Result<(), String> {
    let (doc, _) = open(path)?;
    let mut n = 0;
    for p in 0..doc.page_count() {
        for a in motor::annot::list(&doc, p).map_err(|e| e.to_string())? {
            n += 1;
            let r = a.rect;
            println!(
                "pág. {:>3}  {:<10} obj {:>5}  [{:.0} {:.0} {:.0} {:.0}]{}{}",
                p + 1,
                a.subtype,
                a.id.num,
                r[0],
                r[1],
                r[2],
                r[3],
                if a.contents.is_empty() { String::new() } else { format!("  «{}»", a.contents.replace('\n', " / ")) },
                if a.hidden { "  (oculta)" } else { "" }
            );
        }
    }
    println!("{n} anotaciones");
    Ok(())
}

/// Añade una anotación: subrayar|tachar|ondulado <texto>, nota <x> <y> <texto>,
/// rect|elipse|linea|flecha <x0> <y0> <x1> <y1>.
fn annotate_cmd(path: &str, out: &str, n: &str, kind: &str, rest: &[String]) -> Result<(), String> {
    use motor::annot::{Markup, Shape};
    use motor::render::geom::Pt;
    let n: usize = n.parse().map_err(|_| "número de página inválido".to_string())?;
    let (doc, _) = open(path)?;
    let pi = n.saturating_sub(1);
    let red = [0.85, 0.1, 0.1];
    let num = |i: usize| -> Result<f32, String> {
        rest.get(i).and_then(|s| s.parse().ok()).ok_or_else(|| format!("falta el número {}", i + 1))
    };
    let t0 = Instant::now();
    let bytes = match kind {
        "subrayar" | "tachar" | "ondulado" => {
            let what = rest.first().ok_or("falta el texto")?;
            let page = doc.page(pi).map_err(|e| e.to_string())?;
            let text = render::extract_text(&doc, &page).map_err(|e| e.to_string())?;
            let quads: Vec<_> = text.search(what).into_iter().flat_map(|m| m.quads).collect();
            if quads.is_empty() {
                return Err(format!("no se encontró \"{what}\" en la página {n}"));
            }
            let m = match kind {
                "subrayar" => Markup::Underline,
                "tachar" => Markup::StrikeOut,
                _ => Markup::Squiggly,
            };
            motor::annot::add_markup(&doc, pi, &quads, m, red)
        }
        "nota" => {
            let text = rest.get(2).ok_or("falta el texto de la nota")?;
            motor::annot::add_note(&doc, pi, Pt::new(num(0)?, num(1)?), text, [1.0, 0.85, 0.2])
        }
        "rect" | "elipse" | "linea" | "flecha" => {
            let s = match kind {
                "rect" => Shape::Rect,
                "elipse" => Shape::Ellipse,
                "linea" => Shape::Line,
                _ => Shape::Arrow,
            };
            motor::annot::add_shape(&doc, pi, s, Pt::new(num(0)?, num(1)?), Pt::new(num(2)?, num(3)?), 2.0, red, None)
        }
        _ => return Err(format!("tipo desconocido: {kind}")),
    }
    .map_err(|e| e.to_string())?;
    std::fs::write(out, &bytes).map_err(|e| e.to_string())?;
    println!("{kind} en la página {n} → {out} ({})", ms(t0.elapsed()));
    Ok(())
}

/// Escalas de cada página: la que declara el PDF y las que se detectan en
/// el dibujo (barras de escala gráfica y rótulos "ESCALA 1:100").
fn scale_cmd(path: &str) -> Result<(), String> {
    use motor::render::geom::Pt;
    let (doc, _) = open(path)?;
    for p in 0..doc.page_count() {
        let pg = doc.page(p).map_err(|e| e.to_string())?;
        let (w, h) = pg.size();
        let c = Pt::new((w / 2.0) as f32, (h / 2.0) as f32);
        let t0 = Instant::now();
        let list = render::build_display_list(&doc, &pg).map_err(|e| e.to_string())?;
        let geom = motor::snap::Geometry::from_display_list(&list);
        let text = render::extract_text(&doc, &pg).map_err(|e| e.to_string())?;
        let found = motor::measure::detect_scales(&text, &geom, w.max(h));
        let el = t0.elapsed();
        let vp = motor::measure::scale_at(&doc, p, c);
        let mut line = format!("pág. {:>3}  ", p + 1);
        if let Some(s) = &vp {
            line.push_str(&format!("PDF: {} {} · ", if s.ratio.is_empty() { "escala" } else { &s.ratio }, s.fmt_distance(100.0)));
        }
        if found.is_empty() {
            line.push_str("nada detectado");
        }
        for d in &found {
            let kind = match d.scale.source {
                motor::measure::ScaleSource::Bar => "barra",
                _ => "rótulo",
            };
            line.push_str(&format!(
                "[{kind} {} en ({:.0},{:.0}): 100 pt = {}] ",
                d.scale.ratio, d.at.x, d.at.y, d.scale.fmt_distance(100.0)
            ));
        }
        println!("{line} ({} líneas, {})", geom.len(), ms(el));
    }
    Ok(())
}

/// Cota o área con la escala del PDF (o "1:n" al final para forzarla).
fn measure_cmd(path: &str, out: &str, n: &str, area: bool, rest: &[String]) -> Result<(), String> {
    use motor::render::geom::Pt;
    let n: usize = n.parse().map_err(|_| "número de página inválido".to_string())?;
    let (doc, _) = open(path)?;
    let pi = n.saturating_sub(1);
    let mut forced = None;
    let mut pts = Vec::new();
    for r in rest {
        if let Some(motor::measure::Calibration::Ratio(k)) = r.starts_with("1:").then(|| motor::measure::parse_calibration(r)).flatten() {
            forced = Some(motor::measure::Scale::ratio(k));
        } else {
            let (x, y) = r.split_once(',').ok_or_else(|| format!("punto inválido: {r} (usa x,y)"))?;
            pts.push(Pt::new(x.parse().map_err(|_| "x inválida")?, y.parse().map_err(|_| "y inválida")?));
        }
    }
    if pts.len() < 2 {
        return Err("hacen falta al menos dos puntos x,y".into());
    }
    let scale = forced
        .or_else(|| motor::measure::scale_at(&doc, pi, pts[0]))
        .unwrap_or_else(motor::measure::Scale::paper);
    let bytes = if area {
        motor::measure::add_area(&doc, pi, &pts, &scale, 1.0)
    } else {
        motor::measure::add_distance(&doc, pi, pts[0], pts[1], &scale, 1.0)
    }
    .map_err(|e| e.to_string())?;
    std::fs::write(out, &bytes).map_err(|e| e.to_string())?;
    let label = if area {
        scale.fmt_area(motor::measure::polygon_area(&pts))
    } else {
        scale.fmt_distance(((pts[1].x - pts[0].x) as f64).hypot((pts[1].y - pts[0].y) as f64))
    };
    println!("{label} (escala {}) → {out}", if scale.ratio.is_empty() { "del PDF" } else { &scale.ratio });
    Ok(())
}

/// Lista de páginas "3,1,2g90,5" (desde 1; gN = girar N grados).
fn parse_pages(spec: &str) -> Result<Vec<(usize, i32)>, String> {
    spec.split(',')
        .filter(|t| !t.trim().is_empty())
        .map(|t| {
            let t = t.trim();
            let (n, rot) = match t.split_once('g') {
                Some((n, r)) => (n, r.parse::<i32>().map_err(|_| format!("giro inválido en {t}"))?),
                None => (t, 0),
            };
            let n: usize = n.parse().map_err(|_| format!("página inválida: {t}"))?;
            if n == 0 {
                return Err("las páginas empiezan en 1".to_string());
            }
            Ok((n - 1, rot))
        })
        .collect()
}

/// Reordena, borra (las que no se nombran) y gira páginas.
fn pages_cmd(path: &str, spec: &str, out: &str) -> Result<(), String> {
    let (doc, _) = open(path)?;
    let specs: Vec<motor::pages::PageSpec> = parse_pages(spec)?
        .into_iter()
        .map(|(i, r)| motor::pages::PageSpec {
            src: motor::pages::PageSrc::Own(i),
            rotate: r,
        })
        .collect();
    let t = Instant::now();
    let bytes = motor::pages::rebuild(&doc, None, &specs).map_err(|e| e.to_string())?;
    std::fs::write(out, &bytes).map_err(|e| e.to_string())?;
    println!("{} páginas → {out} ({})", specs.len(), ms(t.elapsed()));
    Ok(())
}

/// Copia unas páginas a un PDF nuevo.
fn extract_cmd(path: &str, spec: &str, out: &str) -> Result<(), String> {
    let (doc, _) = open(path)?;
    let pages: Vec<usize> = parse_pages(spec)?.into_iter().map(|(i, _)| i).collect();
    let t = Instant::now();
    let bytes = motor::pages::extract(&doc, &pages).map_err(|e| e.to_string())?;
    std::fs::write(out, &bytes).map_err(|e| e.to_string())?;
    println!(
        "{} páginas → {out}: {:.1} MB (el original {:.1} MB) en {}",
        pages.len(),
        bytes.len() as f64 / 1e6,
        doc.data().len() as f64 / 1e6,
        ms(t.elapsed())
    );
    Ok(())
}

/// Une dos PDFs: todas las páginas del primero y después las del segundo.
fn merge_cmd(a: &str, b: &str, out: &str) -> Result<(), String> {
    let (da, _) = open(a)?;
    let (db, _) = open(b)?;
    let mut specs = motor::pages::all_pages(&da);
    specs.extend((0..db.page_count()).map(|i| motor::pages::PageSpec {
        src: motor::pages::PageSrc::Other(i),
        rotate: 0,
    }));
    let t = Instant::now();
    let bytes = motor::pages::rebuild(&da, Some(&db), &specs).map_err(|e| e.to_string())?;
    std::fs::write(out, &bytes).map_err(|e| e.to_string())?;
    println!("{} + {} páginas → {out} ({})", da.page_count(), db.page_count(), ms(t.elapsed()));
    Ok(())
}

/// Lista los campos del formulario.
fn fields_cmd(path: &str) -> Result<(), String> {
    let (doc, _) = open(path)?;
    let fs = motor::forms::fields(&doc);
    if fs.is_empty() {
        println!("El documento no tiene formulario.");
    }
    for f in fs {
        let kind = match &f.kind {
            motor::forms::FieldKind::Text { multiline: true, .. } => "texto (varias líneas)".to_string(),
            motor::forms::FieldKind::Text { .. } => "texto".to_string(),
            motor::forms::FieldKind::Check => "casilla".to_string(),
            motor::forms::FieldKind::Radio => {
                let opts: Vec<String> = f
                    .widgets
                    .iter()
                    .filter_map(|w| w.on_state.as_ref().map(|s| String::from_utf8_lossy(s).into_owned()))
                    .collect();
                format!("opciones [{}]", opts.join(", "))
            }
            motor::forms::FieldKind::Choice { options, .. } => {
                let o: Vec<&str> = options.iter().map(|(v, _)| v.as_str()).collect();
                format!("lista [{}]", o.join(", "))
            }
            motor::forms::FieldKind::Button => "botón".to_string(),
            motor::forms::FieldKind::Signature => "firma".to_string(),
            motor::forms::FieldKind::Other => "otro".to_string(),
        };
        println!(
            "{:<24} {:<28} = {:?}{}",
            f.name,
            kind,
            f.value,
            if f.read_only { " (solo lectura)" } else { "" }
        );
    }
    Ok(())
}

/// Rellena campos: "nombre=valor" (casillas: si/no; opciones: el nombre de la opción).
fn fill_cmd(path: &str, out: &str, assigns: &[String]) -> Result<(), String> {
    use motor::forms::{FieldKind, Value};
    let (doc, _) = open(path)?;
    let fs = motor::forms::fields(&doc);
    let mut changes = Vec::new();
    for a in assigns {
        let (name, val) = a.split_once('=').ok_or(format!("se esperaba nombre=valor: {a}"))?;
        let group: Vec<_> = fs.iter().filter(|f| f.name == name).collect();
        let f = group.first().ok_or(format!("no hay ningún campo \"{name}\""))?;
        match &f.kind {
            FieldKind::Check => {
                let on = matches!(val.to_lowercase().as_str(), "si" | "sí" | "true" | "1" | "x");
                changes.push((f.id, Value::Check(on)));
            }
            FieldKind::Radio => {
                for g in &group {
                    let mine = g.widgets.iter().any(|w| w.on_state.as_deref() == Some(val.as_bytes()));
                    let v = if mine { val.as_bytes().to_vec() } else { b"Off".to_vec() };
                    changes.push((g.id, Value::Radio(v)));
                }
            }
            FieldKind::Choice { .. } => changes.push((f.id, Value::Choice(val.to_string()))),
            _ => changes.push((f.id, Value::Text(val.to_string()))),
        }
    }
    let t = Instant::now();
    let bytes = motor::forms::fill(&doc, &changes).map_err(|e| e.to_string())?;
    std::fs::write(out, &bytes).map_err(|e| e.to_string())?;
    println!("{} campos rellenados → {out} ({})", assigns.len(), ms(t.elapsed()));
    Ok(())
}

fn info(path: &str) -> Result<(), String> {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let (doc, t) = open(path)?;
    println!("Fichero:     {path}");
    println!("Tamaño:      {:.2} MB", size as f64 / 1_048_576.0);
    println!("Versión PDF: {}", doc.version());
    println!("Páginas:     {}", doc.page_count());
    println!("Objetos:     {}", doc.object_count());
    println!(
        "Cifrado:     {}",
        if doc.is_encrypted() { "sí" } else { "no" }
    );
    println!(
        "Reparado:    {}",
        if doc.was_repaired() { "sí" } else { "no" }
    );
    println!("Apertura:    {}", ms(t));
    Ok(())
}

fn page(path: &str, n: &str) -> Result<(), String> {
    let n: usize = n
        .parse()
        .map_err(|_| "número de página inválido".to_string())?;
    if n == 0 {
        return Err("las páginas empiezan en 1".into());
    }
    let (doc, t_open) = open(path)?;
    let t = Instant::now();
    let p = doc.page(n - 1).map_err(|e| e.to_string())?;
    let t_page = t.elapsed();
    let (w, h) = p.size();
    println!("Página {} de {}", n, doc.page_count());
    println!("Objeto:   {} {} R", p.id.num, p.id.generation);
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
    let num: u32 = num
        .parse()
        .map_err(|_| "número de objeto inválido".to_string())?;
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
    println!(
        "Saltar a la página {:<9} {}",
        format!("{}:", mid + 1),
        ms(t.elapsed())
    );

    // Accesos aleatorios en un documento recién abierto.
    let (doc, _) = open(path)?;
    let samples = 1000.min(n);
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let t = Instant::now();
    for _ in 0..samples {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        doc.page((x % n as u64) as usize)
            .map_err(|e| e.to_string())?;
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
        "Uso:\n  motor info  <fichero.pdf>\n  motor page  <fichero.pdf> <n>\n  motor obj   <fichero.pdf> <num>\n  motor bench <fichero.pdf>\n  motor render <fichero.pdf> <n> <salida.png> [--dpi 150] [--gray] [--eink 16] [--threads N] [--tile 256] [--crop x,y,w,h]"
    );
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().collect();
    let json_mode = args.len() > 1 && args.iter().skip(1).any(|x| x == "--json");
    if json_mode {
        args.retain(|x| x != "--json");
    }
    let a = |i: usize| args.get(i).map(String::as_str);
    if a(1) == Some("render") {
        return match render_cmd(&args[2..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("Error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let run = |r: Result<(), String>| match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    };
    match (a(1), a(2), a(3), a(4)) {
        (Some("paginas"), Some(f), Some(spec), Some(out)) => return run(pages_cmd(f, spec, out)),
        (Some("extraer"), Some(f), Some(spec), Some(out)) => return run(extract_cmd(f, spec, out)),
        (Some("unir"), Some(x), Some(y), Some(out)) => return run(merge_cmd(x, y, out)),
        (Some("campos"), Some(f), _, _) => return run(fields_cmd(f)),
        (Some("anotaciones"), Some(f), _, _) => return run(if json_mode { annots_json_cmd(f) } else { annots_cmd(f) }),
        (Some("escala"), Some(f), _, _) => return run(scale_cmd(f)),
        (Some("rellenar"), Some(f), Some(out), _) => return run(fill_cmd(f, out, &args[4..])),
        _ => {}
    }
    if let (Some(cmd @ ("medir" | "area")), Some(f), Some(out), Some(n)) = (a(1), a(2), a(3), a(4)) {
        return run(measure_cmd(f, out, n, cmd == "area", &args[5..]));
    }
    if let (Some("anotar"), Some(f), Some(out), Some(n), Some(k)) = (a(1), a(2), a(3), a(4), a(5)) {
        return run(annotate_cmd(f, out, n, k, &args[6..]));
    }
    if let (Some("resaltar"), Some(f), Some(n), Some(w), Some(out)) = (a(1), a(2), a(3), a(4), a(5)) {
        return match highlight_cmd(f, n, w, out) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("Error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if let (Some("editar"), Some(f), Some(n), Some(old), Some(new), Some(out)) =
        (a(1), a(2), a(3), a(4), a(5), a(6))
    {
        return match edit_cmd(f, n, old, new, out) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("Error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let r = match (a(1), a(2), a(3)) {
        (Some("info"), Some(f), _) => if json_mode { info_json(f) } else { info(f) },
        (Some("page"), Some(f), Some(n)) => page(f, n),
        (Some("obj"), Some(f), Some(n)) => obj(f, n),
        (Some("bench"), Some(f), _) => bench(f),
        (Some("capas"), Some(f), _) => if json_mode { layers_json(f) } else { layers(f) },
        (Some("texto"), Some(f), Some(n)) => if json_mode { text_json(f, n) } else { text_cmd(f, n) },
        (Some("buscar"), Some(f), Some(q)) => if json_mode { search_json_cmd(f, q) } else { search_cmd(f, q) },
        (Some("reescribir"), Some(f), Some(o)) => rewrite_cmd(f, o),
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

fn emit<T: serde::Serialize>(data: &T) -> Result<(), String> {
    println!("{}", serde_json::to_string_pretty(data).map_err(|e| e.to_string())?);
    Ok(())
}

#[derive(serde::Serialize)]
struct InfoOut {
    file: String,
    size_bytes: u64,
    pdf_version: String,
    pages: usize,
    objects: usize,
    encrypted: bool,
    repaired: bool,
}

fn info_json(path: &str) -> Result<(), String> {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let (doc, _) = open(path)?;
    emit(&InfoOut {
        file: path.to_string(),
        size_bytes: size,
        pdf_version: doc.version().to_string(),
        pages: doc.page_count(),
        objects: doc.object_count(),
        encrypted: doc.is_encrypted(),
        repaired: doc.was_repaired(),
    })
}

#[derive(serde::Serialize)]
struct TextOut {
    file: String,
    page: usize,
    chars: usize,
    text: String,
}

fn text_json(path: &str, n: &str) -> Result<(), String> {
    let n: usize = n.parse().map_err(|_| "número de página inválido".to_string())?;
    if n == 0 {
        return Err("las páginas empiezan en 1".into());
    }
    let (doc, _) = open(path)?;
    let page = doc.page(n - 1).map_err(|e| e.to_string())?;
    let text = render::extract_text(&doc, &page).map_err(|e| e.to_string())?;
    emit(&TextOut {
        file: path.to_string(),
        page: n,
        chars: text.chars.len(),
        text: text.text().to_string(),
    })
}

#[derive(serde::Serialize)]
struct LayersOut {
    file: String,
    layers: Vec<LayerOut>,
    pages_using_layers: Vec<usize>,
}

#[derive(serde::Serialize)]
struct LayerOut {
    name: String,
    visible: bool,
}

fn layers_json(path: &str) -> Result<(), String> {
    let (doc, _) = open(path)?;
    let ls = doc.layers();
    emit(&LayersOut {
        file: path.to_string(),
        layers: ls
            .iter()
            .map(|l| LayerOut {
                name: format!("{}", l.name),
                visible: l.default_visible,
            })
            .collect(),
        pages_using_layers: (0..doc.page_count())
            .filter(|&i| doc.page_uses_layers(i))
            .map(|i| i + 1)
            .collect(),
    })
}

#[derive(serde::Serialize)]
struct AnnotsOut {
    file: String,
    total: usize,
    annotations: Vec<AnnotOut>,
}

#[derive(serde::Serialize)]
struct AnnotOut {
    page: usize,
    subtype: String,
    id: u32,
    rect: [f64; 4],
    contents: String,
    author: String,
    hidden: bool,
}

fn annots_json_cmd(path: &str) -> Result<(), String> {
    let (doc, _) = open(path)?;
    let mut annotations = Vec::new();
    for p in 0..doc.page_count() {
        for a in motor::annot::list(&doc, p).map_err(|e| e.to_string())? {
            annotations.push(AnnotOut {
                page: p + 1,
                subtype: a.subtype,
                id: a.id.num,
                rect: a.rect,
                contents: a.contents,
                author: a.author,
                hidden: a.hidden,
            });
        }
    }
    let total = annotations.len();
    emit(&AnnotsOut {
        file: path.to_string(),
        total,
        annotations,
    })
}

#[derive(serde::Serialize)]
struct SearchOut {
    file: String,
    query: String,
    total: usize,
    pages: Vec<SearchPageOut>,
}

#[derive(serde::Serialize)]
struct SearchPageOut {
    page: usize,
    count: usize,
    contexts: Vec<String>,
}

/// Igual que `search_cmd`, pero emite JSON (mismo reparto de páginas entre hilos).
fn search_json_cmd(path: &str, query: &str) -> Result<(), String> {
    let (doc, _) = open(path)?;
    let n = doc.page_count();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let found = std::sync::Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= n {
                    break;
                }
                let Ok(page) = doc.page(i) else { continue };
                let Ok(text) = render::extract_text(&doc, &page) else {
                    continue;
                };
                let m = text.search(query);
                if !m.is_empty() {
                    let ctx: Vec<String> = m
                        .iter()
                        .take(3)
                        .map(|m| {
                            let a = m.start.saturating_sub(30);
                            text.range_text(a, (m.end + 30).min(text.chars.len()))
                                .replace('\n', " ")
                        })
                        .collect();
                    found.lock().unwrap().push((i, m.len(), ctx));
                }
            });
        }
    });
    let mut found = found.into_inner().unwrap();
    found.sort();
    let total: usize = found.iter().map(|f| f.1).sum();
    emit(&SearchOut {
        file: path.to_string(),
        query: query.to_string(),
        total,
        pages: found
            .iter()
            .map(|(i, k, ctx)| SearchPageOut {
                page: i + 1,
                count: *k,
                contexts: ctx.clone(),
            })
            .collect(),
    })
}
