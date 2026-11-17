//! Edición de texto.
//!
//! Un PDF no guarda párrafos sino letras colocadas por instrucciones del
//! contenido (`Tj`, `TJ`...). Para cambiar un texto:
//!
//! 1. Se localiza de qué instrucción y de qué bytes sale cada letra
//!    seleccionada (la extracción de texto lo apunta).
//! 2. Si la fuente incrustada tiene todas las letras nuevas, se cambian esos
//!    bytes por los del texto nuevo: misma fuente, mismo tamaño, mismo color.
//! 3. Si no (las fuentes incrustadas suelen llevar solo las letras usadas),
//!    se quitan las letras viejas sin mover las demás y el texto nuevo se
//!    escribe encima con una fuente de respaldo (Helvetica), en la misma
//!    posición, tamaño y color.
//!
//! El resultado se guarda como actualización incremental: el original queda
//! intacto dentro del fichero.

use std::collections::BTreeMap;

use crate::document::Document;
use crate::error::{Error, Result};
use crate::lexer::Lexer;
use crate::object::{Dict, ObjRef, Object};
use crate::parser::Parser;
use crate::render::text::GlyphSrc;
use crate::writer::{new_stream, write_real, write_string, Update};

/// Trozo de una cadena de TJ ya editada.
#[derive(Clone, Debug)]
enum Piece {
    Bytes(Vec<u8>),
    /// Desplazamiento en milésimas de em (como los números de TJ).
    Kern(f64),
}

/// Cómo se hizo el cambio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditKind {
    /// Con la fuente original del PDF.
    SameFont,
    /// La fuente no tenía alguna letra: texto nuevo con fuente de respaldo.
    Fallback,
}

/// Resultado de una edición: el PDF completo nuevo.
pub struct Edited {
    pub bytes: Vec<u8>,
    pub kind: EditKind,
}

/// Cambia el texto de los caracteres [a, b) de la página `page` (índices de
/// `TextPage::chars`) por `new_text`.
pub fn replace_text(doc: &Document, page: usize, a: usize, b: usize, new_text: &str) -> Result<Edited> {
    if doc.is_encrypted() {
        return Err(Error::Unsupported("editar PDFs cifrados (todavía)".into()));
    }
    let pg = doc.page(page)?;
    let text = crate::render::extract_text(doc, &pg)?;
    // Letras seleccionadas (sin repetir), en orden de lectura.
    let mut glyphs: Vec<&GlyphSrc> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for c in &text.chars[a.min(text.chars.len())..b.min(text.chars.len())] {
        if c.glyph == u32::MAX || !seen.insert(c.glyph) {
            continue;
        }
        match text.glyphs.get(c.glyph as usize).and_then(|g| g.as_ref()) {
            Some(g) => glyphs.push(g),
            None => return Err(Error::Unsupported("este texto no se puede editar".into())),
        }
    }
    let Some(first) = glyphs.first().copied() else {
        return Err(Error::invalid("no hay texto seleccionado"));
    };

    // ¿Tiene la fuente original todas las letras nuevas?
    let mut new_pieces: Vec<Piece> = Vec::new();
    let mut same_font = true;
    let space_w = first
        .font
        .encode(' ')
        .map(|(c, _)| first.font.width(c) as f64)
        .unwrap_or(250.0);
    for ch in new_text.chars() {
        match first.font.encode(ch) {
            Some((_, bytes)) => match new_pieces.last_mut() {
                Some(Piece::Bytes(v)) => v.extend_from_slice(&bytes),
                _ => new_pieces.push(Piece::Bytes(bytes)),
            },
            // Sin espacio en la fuente: se deja el hueco desplazando.
            None if ch == ' ' => new_pieces.push(Piece::Kern(-space_w)),
            None => {
                same_font = false;
                break;
            }
        }
    }

    // Cambios por operando: (stream, operando) → cadenas del array con los
    // trozos seleccionados y qué poner en su lugar.
    type Key = (Option<ObjRef>, (usize, usize));
    struct Change<'g> {
        first: &'g GlyphSrc,
        /// Por número de cadena: rango de bytes seleccionado.
        elems: BTreeMap<usize, (usize, usize)>,
    }
    let mut changes: BTreeMap<Key, Change> = BTreeMap::new();
    for g in &glyphs {
        let ch = changes.entry((g.stream, g.token)).or_insert(Change {
            first: g,
            elems: BTreeMap::new(),
        });
        let e = ch.elems.entry(g.elem).or_insert(g.code);
        e.0 = e.0.min(g.code.0);
        e.1 = e.1.max(g.code.1);
    }

    // Contenido decodificado de cada stream que se toca.
    let mut contents: BTreeMap<Option<ObjRef>, Vec<u8>> = BTreeMap::new();
    for (stream, _) in changes.keys() {
        if contents.contains_key(stream) {
            continue;
        }
        let r = stream.ok_or_else(|| Error::Unsupported("contenido sin objeto propio".into()))?;
        let o = doc.get(r)?;
        let s = o.as_stream().ok_or_else(|| Error::invalid("el contenido no es un stream"))?;
        contents.insert(*stream, doc.decode_stream(s)?);
    }

    // Reescribe cada operando, del final al principio de cada stream (así las
    // posiciones de los anteriores no cambian).
    let mut edits: BTreeMap<Option<ObjRef>, Vec<((usize, usize), Vec<u8>)>> = BTreeMap::new();
    for ((stream, token), ch) in &changes {
        let data = &contents[stream];
        let g = ch.first;
        let operand = &data[token.0..token.1];
        // Elementos del operando: cadenas y números (un Tj es una sola cadena).
        let elems: Vec<Object> = match g.kind {
            b'J' => parse_one(operand)?
                .as_array()
                .map(|a| a.to_vec())
                .ok_or_else(|| Error::invalid("TJ sin array"))?,
            _ => vec![parse_one(operand)?],
        };
        let mut out: Vec<Piece> = Vec::new();
        let mut si = 0usize; // número de cadena
        let (lo_e, hi_e) = (
            *ch.elems.keys().next().unwrap(),
            *ch.elems.keys().last().unwrap(),
        );
        for el in &elems {
            match el {
                Object::String(s) => {
                    let idx = si;
                    si += 1;
                    if idx < lo_e || idx > hi_e {
                        out.push(Piece::Bytes(s.clone()));
                        continue;
                    }
                    let (c0, c1) = match ch.elems.get(&idx) {
                        Some(&r) => r,
                        // Cadena entera entre la primera y la última tocadas.
                        None => (0, s.len()),
                    };
                    let (c0, c1) = (c0.min(s.len()), c1.min(s.len()));
                    out.push(Piece::Bytes(s[..c0].to_vec()));
                    // El texto nuevo va donde estaba la primera letra seleccionada.
                    let insert_here = same_font
                        && (*stream, *token) == (first.stream, first.token)
                        && idx == first.elem;
                    if insert_here {
                        out.extend(new_pieces.iter().cloned());
                    } else {
                        // Se quitan las letras sin mover las que siguen.
                        let w = width_of(&g.font, &s[c0..c1]);
                        out.push(Piece::Kern(-w));
                    }
                    out.push(Piece::Bytes(s[c1..].to_vec()));
                }
                other => {
                    // Números de TJ entre cadenas tocadas: se conservan.
                    if let Some(v) = other.as_f64() {
                        out.push(Piece::Kern(v));
                    }
                }
            }
        }
        let (range, bytes) = rewrite(data, g, *token, &out);
        edits.entry(*stream).or_default().push((range, bytes));
    }
    for (stream, list) in edits.iter_mut() {
        list.sort_by_key(|(r, _)| std::cmp::Reverse(r.0));
        let data = contents.get_mut(stream).unwrap();
        for ((s, e), bytes) in list.iter() {
            data.splice(*s..*e, bytes.iter().copied());
        }
    }

    let mut up = Update::new(doc);
    for (stream, data) in &contents {
        let r = stream.unwrap();
        let o = doc.get(r)?;
        up.set(r, new_stream(o.as_stream().map(|s| &s.dict), data));
    }

    // Respaldo: el texto nuevo con Helvetica, encima, en la misma posición.
    if !same_font {
        add_fallback_text(doc, &mut up, page, first, new_text)?;
    }
    Ok(Edited {
        bytes: up.apply(doc)?,
        kind: if same_font {
            EditKind::SameFont
        } else {
            EditKind::Fallback
        },
    })
}

/// Lee un objeto (cadena o array) de unos bytes de contenido.
fn parse_one(b: &[u8]) -> Result<Object> {
    let mut p = Parser::new(b, 0);
    p.parse_object()
}

/// Ancho (milésimas de em) de unos bytes con una fuente.
fn width_of(font: &crate::render::font::Font, s: &[u8]) -> f64 {
    let mut w = 0.0;
    let mut pos = 0;
    while pos < s.len() {
        let (code, len) = font.next_code(s, pos);
        pos += len.max(1);
        w += font.width(code) as f64;
    }
    w
}

/// Nuevo texto del operando (y del operador si hace falta cambiarlo).
fn rewrite(data: &[u8], g: &GlyphSrc, token: (usize, usize), pieces: &[Piece]) -> ((usize, usize), Vec<u8>) {
    // Une cadenas contiguas y quita desplazamientos nulos.
    let mut norm: Vec<Piece> = Vec::new();
    for p in pieces {
        match (norm.last_mut(), p) {
            (Some(Piece::Bytes(a)), Piece::Bytes(b)) => a.extend_from_slice(b),
            (Some(Piece::Kern(a)), Piece::Kern(b)) => *a += b,
            (_, Piece::Kern(k)) if k.abs() < 1e-9 => {}
            (_, Piece::Bytes(b)) if b.is_empty() => {}
            (_, p) => norm.push(p.clone()),
        }
    }
    let simple = norm.iter().all(|p| matches!(p, Piece::Bytes(_)));
    let mut arr = Vec::new();
    arr.push(b'[');
    for (i, p) in norm.iter().enumerate() {
        if i > 0 {
            arr.push(b' ');
        }
        match p {
            Piece::Bytes(b) => write_string(b, &mut arr),
            Piece::Kern(k) => write_real(*k, &mut arr),
        }
    }
    arr.push(b']');
    match g.kind {
        b'J' => (token, arr),
        // Tj con una sola cadena: basta con cambiar la cadena.
        b'j' if simple => {
            let mut s = Vec::new();
            let b = match norm.first() {
                Some(Piece::Bytes(b)) => b.clone(),
                _ => Vec::new(),
            };
            write_string(&b, &mut s);
            (token, s)
        }
        // Tj con desplazamientos: pasa a ser TJ.
        b'j' => {
            let mut s = arr;
            s.extend_from_slice(b" TJ");
            ((token.0, g.op.1), s)
        }
        // ' y ": salto de línea (y espaciados) + TJ.
        b'\'' => {
            let mut s = b"T* ".to_vec();
            s.extend_from_slice(&arr);
            s.extend_from_slice(b" TJ");
            ((token.0, g.op.1), s)
        }
        _ => {
            // aw ac (cadena) "  →  aw Tw ac Tc T* [...] TJ
            let before = &data[..token.0];
            let nums: Vec<f64> = numbers_before(before, 2);
            let mut s = Vec::new();
            if nums.len() == 2 {
                write_real(nums[0], &mut s);
                s.extend_from_slice(b" Tw ");
                write_real(nums[1], &mut s);
                s.extend_from_slice(b" Tc ");
            }
            s.extend_from_slice(b"T* ");
            s.extend_from_slice(&arr);
            s.extend_from_slice(b" TJ");
            // Se sustituyen también los dos números de delante.
            let start = start_of_numbers(before, 2).unwrap_or(token.0);
            ((start, g.op.1), s)
        }
    }
}

/// Los `n` últimos números antes de una posición.
fn numbers_before(b: &[u8], n: usize) -> Vec<f64> {
    let Some(start) = start_of_numbers(b, n) else {
        return Vec::new();
    };
    let mut lex = Lexer::new(&b[start..]);
    let mut v = Vec::new();
    while let Ok(Some(t)) = lex.next() {
        match t {
            crate::lexer::Token::Int(i) => v.push(i as f64),
            crate::lexer::Token::Real(r) => v.push(r),
            _ => {}
        }
    }
    v
}

fn start_of_numbers(b: &[u8], n: usize) -> Option<usize> {
    let mut i = b.len();
    for _ in 0..n {
        while i > 0 && b[i - 1].is_ascii_whitespace() {
            i -= 1;
        }
        let end = i;
        while i > 0 && (b[i - 1].is_ascii_digit() || matches!(b[i - 1], b'.' | b'-' | b'+')) {
            i -= 1;
        }
        if i == end {
            return None;
        }
    }
    Some(i)
}

/// Codifica en WinAnsi (Helvetica de respaldo). `None` si alguna letra no cabe.
fn win_ansi(s: &str) -> Option<Vec<u8>> {
    s.chars()
        .map(|c| match c as u32 {
            0x20..=0x7E | 0xA0..=0xFF => Some(c as u8),
            0x20AC => Some(0x80),
            0x2018 => Some(0x91),
            0x2019 => Some(0x92),
            0x201C => Some(0x93),
            0x201D => Some(0x94),
            0x2022 => Some(0x95),
            0x2013 => Some(0x96),
            0x2014 => Some(0x97),
            _ => None,
        })
        .collect()
}

/// Fuente estándar de PDF (no hace falta incrustarla) con el mismo estilo
/// que la original: con o sin serifa, monoespaciada, negrita, cursiva.
fn standard_font(name: &str, flags: i64) -> &'static str {
    let n = name.to_ascii_lowercase();
    let bold = flags & (1 << 18) != 0
        || ["bold", "black", "heavy", "semibold", "demi"].iter().any(|k| n.contains(k));
    let italic = flags & 64 != 0 || n.contains("italic") || n.contains("oblique");
    let mono = flags & 1 != 0 || n.contains("courier") || n.contains("mono");
    let serif = !mono
        && (flags & 2 != 0 && !n.contains("sans")
            || ["times", "georgia", "garamond", "minion", "roman", "serif"]
                .iter()
                .any(|k| n.contains(k)) && !n.contains("sans"));
    match (mono, serif, bold, italic) {
        (true, _, false, false) => "Courier",
        (true, _, true, false) => "Courier-Bold",
        (true, _, false, true) => "Courier-Oblique",
        (true, _, true, true) => "Courier-BoldOblique",
        (_, true, false, false) => "Times-Roman",
        (_, true, true, false) => "Times-Bold",
        (_, true, false, true) => "Times-Italic",
        (_, true, true, true) => "Times-BoldItalic",
        (_, _, false, false) => "Helvetica",
        (_, _, true, false) => "Helvetica-Bold",
        (_, _, false, true) => "Helvetica-Oblique",
        _ => "Helvetica-BoldOblique",
    }
}

/// Escribe `new_text` con una fuente estándar donde estaba la primera letra.
fn add_fallback_text(doc: &Document, up: &mut Update, page: usize, g: &GlyphSrc, new_text: &str) -> Result<()> {
    let Some(bytes) = win_ansi(new_text) else {
        return Err(Error::Unsupported(
            "la fuente del PDF no tiene estas letras y la de respaldo tampoco".into(),
        ));
    };
    let pg = doc.page(page)?;
    let mut pd: Dict = pg.dict.clone();
    // Recursos (pueden ser heredados o indirectos): se escriben en la página.
    // Solo el primer nivel: lo de dentro (fuentes, imágenes...) sigue siendo
    // una referencia a los objetos originales.
    let shallow = |o: &Object| -> Option<Dict> {
        doc.resolve(o).ok().and_then(|r| r.as_dict().cloned())
    };
    let mut res: Dict = pg.resources.as_ref().and_then(shallow).unwrap_or_default();
    let mut fonts: Dict = res.get(b"Font").and_then(shallow).unwrap_or_default();
    let mut helv = Dict::new();
    helv.insert(b"Type".to_vec(), Object::Name(b"Font".to_vec()));
    helv.insert(b"Subtype".to_vec(), Object::Name(b"Type1".to_vec()));
    helv.insert(
        b"BaseFont".to_vec(),
        Object::Name(standard_font(&g.font.name, g.font.flags).as_bytes().to_vec()),
    );
    helv.insert(b"Encoding".to_vec(), Object::Name(b"WinAnsiEncoding".to_vec()));
    fonts.insert(b"MotorHelv".to_vec(), Object::Dict(helv));
    res.insert(b"Font".to_vec(), Object::Dict(fonts));
    pd.insert(b"Resources".to_vec(), Object::Dict(res));

    // Contenido: el original entre q/Q (así el estado gráfico vuelve a
    // empezar limpio) y después el texto nuevo.
    let m = g.trm;
    let mut c = Vec::new();
    c.extend_from_slice(b"q BT /MotorHelv 1 Tf ");
    for v in [g.fill[0], g.fill[1], g.fill[2]] {
        write_real(v as f64 / 255.0, &mut c);
        c.push(b' ');
    }
    c.extend_from_slice(b"rg ");
    for v in [m.a, m.b, m.c, m.d, m.e, m.f] {
        write_real(v, &mut c);
        c.push(b' ');
    }
    c.extend_from_slice(b"Tm ");
    write_string(&bytes, &mut c);
    c.extend_from_slice(b" Tj ET Q\n");
    let open = up.add(new_stream(None, b"q\n"));
    let close = up.add(new_stream(None, b"\nQ\n"));
    let added = up.add(new_stream(None, &c));
    let mut list = vec![Object::Ref(open)];
    match pd.get(b"Contents") {
        Some(Object::Array(a)) => list.extend(a.iter().cloned()),
        Some(o @ Object::Ref(_)) => list.push(o.clone()),
        _ => {}
    }
    // Si el contenido ya se reescribió en esta edición, se usa la versión nueva
    // (las referencias no cambian: los objetos sustituidos conservan su número).
    list.push(Object::Ref(close));
    list.push(Object::Ref(added));
    pd.insert(b"Contents".to_vec(), Object::Array(list));
    up.set(pg.id, Object::Dict(pd));
    Ok(())
}
