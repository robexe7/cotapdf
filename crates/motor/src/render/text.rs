//! Texto de una página: cada letra con su posición, en orden de lectura.
//!
//! Sirve para copiar, buscar y seleccionar (y será la base de la edición).
//! Los PDF no guardan "texto" sino letras sueltas colocadas en coordenadas;
//! aquí se reconstruyen las palabras (espacios que el PDF no trae) y las
//! líneas a partir de la geometría.

use std::sync::Arc;

use super::font::Font;
use super::geom::{BBox, Matrix, Pt};
use crate::object::ObjRef;

/// De dónde sale una letra en el PDF: lo necesario para editarla.
#[derive(Clone)]
pub struct GlyphSrc {
    /// Content stream (de la página o de un formulario).
    pub stream: Option<ObjRef>,
    /// Bytes del operando (la cadena, o el array de TJ) en el stream decodificado.
    pub token: (usize, usize),
    /// Bytes del operador.
    pub op: (usize, usize),
    /// b'j' = Tj, b'J' = TJ, b'\'' = ', b'"' = ".
    pub kind: u8,
    /// Número de cadena dentro del array de TJ (0 en los demás).
    pub elem: usize,
    /// Bytes del código de la letra dentro de la cadena.
    pub code: (usize, usize),
    pub code_value: u32,
    pub font: Arc<Font>,
    /// Nombre de la fuente en los recursos (/F1...).
    pub font_res: Vec<u8>,
    pub fill: [u8; 3],
    /// Glifo → página (tamaño, escala horizontal y subida incluidos).
    pub trm: Matrix,
}

impl std::fmt::Debug for GlyphSrc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "GlyphSrc({:?} token {:?} elem {} code {:?})",
            self.stream, self.token, self.elem, self.code
        )
    }
}

/// Una letra tal y como la coloca el PDF.
#[derive(Clone, Debug)]
pub struct RawGlyph {
    /// Texto Unicode de la letra (puede ser más de un carácter: "ﬁ" → "fi").
    pub text: String,
    /// Esquinas en coordenadas de página: abajo-izq., abajo-der., arriba-der., arriba-izq.
    pub quad: [Pt; 4],
    /// Origen (inicio de la línea base) y dirección de escritura (unitaria).
    pub origin: Pt,
    pub dir: (f32, f32),
    /// Tamaño de la letra en puntos de página.
    pub size: f32,
    /// Origen en el contenido (solo al extraer para editar).
    pub src: Option<GlyphSrc>,
}

/// Un carácter de la página (o un espacio / salto de línea deducido).
#[derive(Clone, Debug)]
pub struct TextChar {
    pub c: char,
    pub quad: [Pt; 4],
    /// Deducido de la geometría (no estaba en el PDF).
    pub synthetic: bool,
    pub line: u32,
    /// Índice en `TextPage::glyphs` (u32::MAX si es deducido).
    pub glyph: u32,
}

#[derive(Default, Debug)]
pub struct TextPage {
    pub chars: Vec<TextChar>,
    /// Origen de cada letra en el contenido (puede faltar).
    pub glyphs: Vec<Option<GlyphSrc>>,
}

/// Coincidencia de una búsqueda: caracteres [start, end) y sus rectángulos
/// (uno por línea).
#[derive(Clone, Debug)]
pub struct Match {
    pub start: usize,
    pub end: usize,
    pub quads: Vec<[Pt; 4]>,
}

fn quad_bbox(q: &[Pt; 4]) -> BBox {
    let mut b = BBox::EMPTY;
    for p in q {
        b.add(*p);
    }
    b
}

/// Parte un cuadrilátero en `n` trozos iguales a lo largo de la escritura.
fn split_quad(q: &[Pt; 4], i: usize, n: usize) -> [Pt; 4] {
    let lerp = |a: Pt, b: Pt, t: f32| Pt::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
    let (t0, t1) = (i as f32 / n as f32, (i + 1) as f32 / n as f32);
    [
        lerp(q[0], q[1], t0),
        lerp(q[0], q[1], t1),
        lerp(q[3], q[2], t1),
        lerp(q[3], q[2], t0),
    ]
}

impl TextPage {
    /// Ordena las letras en líneas y deduce espacios y saltos de línea.
    /// Se respeta el orden del contenido (que en casi todos los PDF es el de
    /// lectura) y solo se corta la línea cuando la geometría lo indica.
    pub fn build(glyphs: &[RawGlyph]) -> TextPage {
        let mut chars: Vec<TextChar> = Vec::with_capacity(glyphs.len() + glyphs.len() / 4);
        let mut srcs: Vec<Option<GlyphSrc>> = Vec::with_capacity(glyphs.len());
        let mut line = 0u32;
        let mut prev: Option<&RawGlyph> = None;
        // Final (a lo largo de la escritura) de la letra anterior.
        let mut prev_end = 0f32;
        for g in glyphs {
            if g.text.is_empty() {
                continue;
            }
            let along = |p: Pt| p.x * g.dir.0 + p.y * g.dir.1;
            let across = |p: Pt| -p.x * g.dir.1 + p.y * g.dir.0;
            let start = along(g.origin);
            let end = along(g.quad[1]).max(start);
            if let Some(p) = prev {
                let same_dir = (p.dir.0 * g.dir.0 + p.dir.1 * g.dir.1) > 0.98;
                let size = p.size.max(g.size).max(0.1);
                let dy = (across(g.origin) - across(p.origin)).abs();
                let gap = start - prev_end;
                let new_line = !same_dir || dy > size * 0.5 || gap < -size * 1.5;
                let last_space = chars.last().is_some_and(|c| c.c.is_whitespace());
                if new_line {
                    line += 1;
                    let q = chars.last().map(|c| c.quad).unwrap_or(g.quad);
                    chars.push(TextChar {
                        c: '\n',
                        quad: [q[1], q[1], q[2], q[2]],
                        synthetic: true,
                        line: line - 1,
                        glyph: u32::MAX,
                    });
                } else if gap > size * 0.18 && !last_space && !g.text.starts_with(' ') {
                    // Hueco entre letras: el PDF no puso el espacio pero lo hay.
                    let q = chars.last().map(|c| c.quad).unwrap_or(g.quad);
                    chars.push(TextChar {
                        c: ' ',
                        quad: [q[1], g.quad[0], g.quad[3], q[2]],
                        synthetic: true,
                        line,
                        glyph: u32::MAX,
                    });
                }
            }
            let n = g.text.chars().count();
            let gi = srcs.len() as u32;
            srcs.push(g.src.clone());
            for (i, c) in g.text.chars().enumerate() {
                chars.push(TextChar {
                    c,
                    quad: if n == 1 { g.quad } else { split_quad(&g.quad, i, n) },
                    synthetic: false,
                    line,
                    glyph: gi,
                });
            }
            prev = Some(g);
            prev_end = end;
        }
        TextPage {
            chars,
            glyphs: srcs,
        }
    }

    /// Todo el texto, con saltos de línea.
    pub fn text(&self) -> String {
        self.range_text(0, self.chars.len())
    }

    /// Texto de los caracteres [a, b).
    pub fn range_text(&self, a: usize, b: usize) -> String {
        let b = b.min(self.chars.len());
        let mut s: String = self.chars[a.min(b)..b].iter().map(|c| c.c).collect();
        // Sin espacios al final de cada línea.
        while s.ends_with([' ', '\n']) {
            s.pop();
        }
        s.lines().map(|l| l.trim_end()).collect::<Vec<_>>().join("\n")
    }

    /// Rectángulos (uno por tramo de línea) de los caracteres [a, b).
    pub fn range_quads(&self, a: usize, b: usize) -> Vec<[Pt; 4]> {
        let mut out = Vec::new();
        let mut run: Option<(usize, usize)> = None;
        let flush = |run: Option<(usize, usize)>, out: &mut Vec<[Pt; 4]>| {
            if let Some((s, e)) = run {
                let (f, l) = (&self.chars[s].quad, &self.chars[e].quad);
                out.push([f[0], l[1], l[2], f[3]]);
            }
        };
        for i in a..b.min(self.chars.len()) {
            let c = &self.chars[i];
            if c.c == '\n' {
                flush(run.take(), &mut out);
                continue;
            }
            match run {
                Some((s, _)) if self.chars[s].line == c.line => run = Some((s, i)),
                _ => {
                    flush(run.take(), &mut out);
                    run = Some((i, i));
                }
            }
        }
        flush(run, &mut out);
        out
    }

    /// Carácter más cercano a un punto de la página (para empezar o acabar
    /// una selección). `None` si no hay texto cerca.
    pub fn char_near(&self, p: Pt, max_dist: f32) -> Option<usize> {
        let mut best: Option<(f32, usize)> = None;
        for (i, c) in self.chars.iter().enumerate() {
            if c.c == '\n' {
                continue;
            }
            let b = quad_bbox(&c.quad);
            let dx = (b.x0 - p.x).max(p.x - b.x1).max(0.0);
            let dy = (b.y0 - p.y).max(p.y - b.y1).max(0.0);
            // La distancia vertical pesa más: se prefiere la misma línea.
            let d = dx + dy * 3.0;
            if best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, i));
                if d == 0.0 {
                    // Dentro de la letra: ¿mitad izquierda o derecha?
                    break;
                }
            }
        }
        let (d, i) = best?;
        (d <= max_dist).then_some(i)
    }

    /// Índice para una selección: el hueco antes o después del carácter
    /// según en qué mitad cae el punto.
    pub fn caret_near(&self, p: Pt, max_dist: f32) -> Option<usize> {
        let i = self.char_near(p, max_dist)?;
        let q = &self.chars[i].quad;
        let mid = Pt::new((q[0].x + q[1].x) / 2.0, (q[0].y + q[1].y) / 2.0);
        let dir = (q[1].x - q[0].x, q[1].y - q[0].y);
        let after = (p.x - mid.x) * dir.0 + (p.y - mid.y) * dir.1 > 0.0;
        Some(if after { i + 1 } else { i })
    }

    /// Busca `query` sin distinguir mayúsculas ni acentos; los saltos de línea
    /// cuentan como espacios (una frase partida en dos líneas se encuentra).
    pub fn search(&self, query: &str) -> Vec<Match> {
        let q: Vec<char> = normalize_str(query);
        if q.is_empty() {
            return Vec::new();
        }
        // Texto normalizado y, para cada posición, el carácter de origen.
        let mut norm: Vec<char> = Vec::with_capacity(self.chars.len());
        let mut map: Vec<usize> = Vec::with_capacity(self.chars.len());
        for (i, c) in self.chars.iter().enumerate() {
            let n = fold(c.c);
            if n == ' ' && norm.last() == Some(&' ') {
                continue;
            }
            norm.push(n);
            map.push(i);
        }
        let mut out = Vec::new();
        let mut i = 0;
        while i + q.len() <= norm.len() {
            if norm[i..i + q.len()] == q[..] {
                let start = map[i];
                let end = map[i + q.len() - 1] + 1;
                out.push(Match {
                    start,
                    end,
                    quads: self.range_quads(start, end),
                });
                i += q.len();
            } else {
                i += 1;
            }
        }
        out
    }
}

/// Minúsculas y sin acentos (la ñ se conserva).
pub fn fold(c: char) -> char {
    let c = if c.is_whitespace() { ' ' } else { c };
    let l = c.to_lowercase().next().unwrap_or(c);
    match l {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'ā' => 'a',
        'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ę' => 'e',
        'í' | 'ì' | 'î' | 'ï' | 'ī' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ō' | 'ø' => 'o',
        'ú' | 'ù' | 'û' | 'ü' | 'ū' => 'u',
        'ç' => 'c',
        'ý' | 'ÿ' => 'y',
        // Comillas y guiones tipográficos como los normales.
        '‘' | '’' | '´' => '\'',
        '“' | '”' => '"',
        '–' | '—' | '‐' | '‑' => '-',
        '\u{a0}' => ' ',
        other => other,
    }
}

fn normalize_str(s: &str) -> Vec<char> {
    let mut out: Vec<char> = Vec::new();
    for c in s.trim().chars() {
        let n = fold(c);
        if n == ' ' && out.last() == Some(&' ') {
            continue;
        }
        out.push(n);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glyph(t: &str, x: f32, y: f32, w: f32) -> RawGlyph {
        RawGlyph {
            text: t.into(),
            quad: [
                Pt::new(x, y - 2.0),
                Pt::new(x + w, y - 2.0),
                Pt::new(x + w, y + 8.0),
                Pt::new(x, y + 8.0),
            ],
            origin: Pt::new(x, y),
            dir: (1.0, 0.0),
            size: 10.0,
            src: None,
        }
    }

    #[test]
    fn espacios_y_lineas_deducidos() {
        // "Hola" + hueco + "mundo" en una línea, y "Adiós" en la siguiente.
        let mut g = Vec::new();
        let mut x = 0.0;
        for c in "Hola".chars() {
            g.push(glyph(&c.to_string(), x, 100.0, 5.0));
            x += 5.0;
        }
        x += 3.0;
        for c in "mundo".chars() {
            g.push(glyph(&c.to_string(), x, 100.0, 5.0));
            x += 5.0;
        }
        x = 0.0;
        for c in "Adiós".chars() {
            g.push(glyph(&c.to_string(), x, 86.0, 5.0));
            x += 5.0;
        }
        let t = TextPage::build(&g);
        assert_eq!(t.text(), "Hola mundo\nAdiós");
        let m = t.search("MUNDO adios");
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].quads.len(), 2); // partida en dos líneas
        assert_eq!(t.range_text(m[0].start, m[0].end), "mundo\nAdiós");
    }

    #[test]
    fn ligaduras_se_reparten() {
        let t = TextPage::build(&[glyph("fi", 0.0, 0.0, 10.0)]);
        assert_eq!(t.text(), "fi");
        assert_eq!(t.chars[1].quad[0].x, 5.0);
    }
}
