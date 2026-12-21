//! Persistencia ligera de preferencias (herramienta, paleta HEX y grosores)
//! y de la última página leída de cada PDF en la biblioteca.
//!
//! Usa ficheros ocultos (empiezan por `.`, así la biblioteca los ignora) y
//! escritura atómica (temporal + renombrado) sin dependencias externas.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;

use crate::ui_tablet::{format_hex, parse_hex};
use crate::{
    Dock, Ink, DEFAULT_COVER_PALETTE, DEFAULT_ERASER_WIDTHS, DEFAULT_HL_PALETTE, DEFAULT_HL_WIDTHS,
    DEFAULT_PEN_PALETTE, DEFAULT_PEN_WIDTHS, DEFAULT_TEXT_SIZES, ERASER_MAX, ERASER_MIN, HL_MAX,
    HL_MIN, PEN_MAX, PEN_MIN, TEXT_MAX, TEXT_MIN,
};

const PREFS_FILE: &str = ".cota_prefs.txt";
const STATE_FILE: &str = ".cota_estado.txt";
const FAVORITES_FILE: &str = ".cota_favoritos.txt";
const SIGNATURE_FILE: &str = ".cota_firma.txt";
const BOOKMARKS_FILE: &str = ".cota_marcadores.txt";
const PIN_FILE: &str = ".cota_pin.txt";
const MAX_SAVED_PAGES: usize = 500;

/// Preferencias de dibujo de la barra de herramientas.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolPrefs {
    pub ink: Ink,
    pub pen_palette: [u32; 5],
    pub hl_palette: [u32; 5],
    pub cover_palette: [u32; 5],
    pub pen_color: usize,
    pub hl_color: usize,
    pub cover_color: usize,
    pub pen_widths: [f64; 3],
    pub hl_widths: [f64; 3],
    pub eraser_widths: [f64; 3],
    pub text_sizes: [f64; 3],
    pub pen_width_idx: usize,
    pub hl_width_idx: usize,
    pub eraser_width_idx: usize,
    pub text_size_idx: usize,
    pub straight_highlight: bool,
    /// When true, horizontal swiping switches pages instead of vertical scrolling.
    pub horizontal_swipe: bool,
    pub dock: Dock,
    /// Optional explicit UI language override persisted alongside tool preferences.
    pub lang: Option<visor_core::i18n::Lang>,
    /// Tema claro activado (por defecto, oscuro).
    pub light_theme: bool,
    /// El dedo dibuja/borra con Lápiz, Marcador o Goma (sin este interruptor
    /// solo funciona así con Cover; por omisión apagado).
    pub finger_draw: bool,
}

impl Default for ToolPrefs {
    fn default() -> Self {
        ToolPrefs {
            ink: Ink::Pen,
            pen_palette: DEFAULT_PEN_PALETTE,
            hl_palette: DEFAULT_HL_PALETTE,
            cover_palette: DEFAULT_COVER_PALETTE,
            pen_color: 0,
            hl_color: 0,
            cover_color: 0,
            pen_widths: DEFAULT_PEN_WIDTHS,
            hl_widths: DEFAULT_HL_WIDTHS,
            eraser_widths: DEFAULT_ERASER_WIDTHS,
            text_sizes: DEFAULT_TEXT_SIZES,
            pen_width_idx: 1,
            hl_width_idx: 1,
            eraser_width_idx: 1,
            text_size_idx: 1,
            straight_highlight: true,
            horizontal_swipe: false,
            dock: Dock::Top,
            lang: None,
            light_theme: false,
            finger_draw: false,
        }
    }
}

fn write_atomic(path: &Path, content: &str) {
    let tmp = path.with_extension("tmp");
    let ok = std::fs::File::create(&tmp)
        .and_then(|mut f| {
            f.write_all(content.as_bytes())?;
            f.sync_all()
        })
        .is_ok();
    if ok {
        let _ = std::fs::rename(&tmp, path);
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn parse_palette(val: &str, default: [u32; 5]) -> [u32; 5] {
    let mut out = default;
    for (i, part) in val.split(',').take(5).enumerate() {
        if let Some(c) = parse_hex(part) {
            out[i] = c;
        }
    }
    out
}

fn parse_widths(val: &str, default: [f64; 3], min: f64, max: f64) -> [f64; 3] {
    let mut out = default;
    for (i, part) in val.split(',').take(3).enumerate() {
        if let Ok(w) = part.trim().parse::<f64>() {
            if w.is_finite() {
                out[i] = w.clamp(min, max);
            }
        }
    }
    out
}

/// Carga las preferencias de herramientas desde `dir/.cota_prefs.txt`.
pub fn load_prefs(dir: &Path) -> ToolPrefs {
    let mut p = ToolPrefs::default();
    let Ok(txt) = std::fs::read_to_string(dir.join(PREFS_FILE)) else {
        return p;
    };
    for line in txt.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "ink" => {
                p.ink = match v {
                    "highlighter" => Ink::Highlighter,
                    "eraser" => Ink::Eraser,
                    "text" => Ink::Text,
                    "cover" => Ink::Cover,
                    "lasso" => Ink::Lasso,
                    "shape" => Ink::Shape,
                    _ => Ink::Pen,
                };
            }
            "pen_palette" => p.pen_palette = parse_palette(v, DEFAULT_PEN_PALETTE),
            "hl_palette" => p.hl_palette = parse_palette(v, DEFAULT_HL_PALETTE),
            "cover_palette" => p.cover_palette = parse_palette(v, DEFAULT_COVER_PALETTE),
            "pen_color" => {
                if let Ok(i) = v.parse::<usize>() {
                    p.pen_color = i.min(4);
                }
            }
            "hl_color" => {
                if let Ok(i) = v.parse::<usize>() {
                    p.hl_color = i.min(4);
                }
            }
            "cover_color" => {
                if let Ok(i) = v.parse::<usize>() {
                    p.cover_color = i.min(4);
                }
            }
            "pen_widths" => p.pen_widths = parse_widths(v, DEFAULT_PEN_WIDTHS, PEN_MIN, PEN_MAX),
            "hl_widths" => p.hl_widths = parse_widths(v, DEFAULT_HL_WIDTHS, HL_MIN, HL_MAX),
            "eraser_widths" => {
                p.eraser_widths = parse_widths(v, DEFAULT_ERASER_WIDTHS, ERASER_MIN, ERASER_MAX)
            }
            "pen_width_idx" => {
                if let Ok(i) = v.parse::<usize>() {
                    p.pen_width_idx = i.min(2);
                }
            }
            "hl_width_idx" => {
                if let Ok(i) = v.parse::<usize>() {
                    p.hl_width_idx = i.min(2);
                }
            }
            "eraser_width_idx" => {
                if let Ok(i) = v.parse::<usize>() {
                    p.eraser_width_idx = i.min(2);
                }
            }
            "text_sizes" => p.text_sizes = parse_widths(v, DEFAULT_TEXT_SIZES, TEXT_MIN, TEXT_MAX),
            "text_size_idx" => {
                if let Ok(i) = v.parse::<usize>() {
                    p.text_size_idx = i.min(2);
                }
            }
            "straight_highlight" => {
                p.straight_highlight = !matches!(v, "0" | "false" | "no");
            }
            "horizontal_swipe" => {
                p.horizontal_swipe = matches!(v, "1" | "true" | "yes");
            }
            "dock" => {
                p.dock = match v {
                    "bottom" => Dock::Bottom,
                    "left" => Dock::Left,
                    "right" => Dock::Right,
                    _ => Dock::Top,
                };
            }
            "lang" => {
                p.lang = visor_core::i18n::Lang::from_code(v);
            }
            "light_theme" => {
                p.light_theme = matches!(v, "1" | "true" | "yes");
            }
            "finger_draw" => {
                p.finger_draw = matches!(v, "1" | "true" | "yes");
            }
            _ => {}
        }
    }
    p
}

/// Guarda las preferencias de herramientas en `dir/.cota_prefs.txt`.
pub fn save_prefs(dir: &Path, p: &ToolPrefs) {
    let ink = match p.ink {
        Ink::Pen => "pen",
        Ink::Highlighter => "highlighter",
        Ink::Eraser => "eraser",
        Ink::Text => "text",
        Ink::Cover => "cover",
        Ink::Lasso => "lasso",
        Ink::Shape => "shape",
    };
    let dock = match p.dock {
        Dock::Top => "top",
        Dock::Bottom => "bottom",
        Dock::Left => "left",
        Dock::Right => "right",
    };
    let straight = if p.straight_highlight { "true" } else { "false" };
    let horiz_swipe = if p.horizontal_swipe { "true" } else { "false" };
    let fmt_pal = |a: &[u32; 5]| a.iter().map(|&c| format_hex(c)).collect::<Vec<_>>().join(",");
    let fmt_w = |a: &[f64; 3]| {
        a.iter()
            .map(|&w| format!("{w:.2}"))
            .collect::<Vec<_>>()
            .join(",")
    };
    let lang_line = p.lang.map(|l| format!("lang={}\n", l.code())).unwrap_or_default();
    let light = if p.light_theme { "true" } else { "false" };
    let finger = if p.finger_draw { "true" } else { "false" };
    let out = format!(
        "ink={ink}\n\
         pen_palette={}\n\
         hl_palette={}\n\
         cover_palette={}\n\
         pen_color={}\n\
         hl_color={}\n\
         cover_color={}\n\
         pen_widths={}\n\
         hl_widths={}\n\
         eraser_widths={}\n\
         text_sizes={}\n\
         pen_width_idx={}\n\
         hl_width_idx={}\n\
         eraser_width_idx={}\n\
         text_size_idx={}\n\
         straight_highlight={straight}\n\
         horizontal_swipe={horiz_swipe}\n\
         dock={dock}\n\
         light_theme={light}\n\
         finger_draw={finger}\n\
         {lang_line}",
        fmt_pal(&p.pen_palette),
        fmt_pal(&p.hl_palette),
        fmt_pal(&p.cover_palette),
        p.pen_color,
        p.hl_color,
        p.cover_color,
        fmt_w(&p.pen_widths),
        fmt_w(&p.hl_widths),
        fmt_w(&p.eraser_widths),
        fmt_w(&p.text_sizes),
        p.pen_width_idx,
        p.hl_width_idx,
        p.eraser_width_idx,
        p.text_size_idx,
    );
    write_atomic(&dir.join(PREFS_FILE), &out);
}

/// Carga el mapa `nombre_fichero -> página` desde `dir/.cota_estado.txt`.
pub fn load_pages(dir: &Path) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    let Ok(txt) = std::fs::read_to_string(dir.join(STATE_FILE)) else {
        return map;
    };
    for line in txt.lines() {
        let Some((name, page)) = line.rsplit_once('\t') else { continue };
        if let Ok(p) = page.trim().parse::<usize>() {
            if !name.is_empty() {
                map.insert(name.to_string(), p);
            }
        }
    }
    map
}

/// Guarda el mapa `nombre_fichero -> página` en `dir/.cota_estado.txt`.
pub fn save_pages(dir: &Path, pages: &HashMap<String, usize>) {
    let mut items: Vec<(&String, &usize)> = pages.iter().collect();
    items.sort_by(|a, b| a.0.cmp(b.0));
    let mut out = String::new();
    for (name, page) in items.into_iter().take(MAX_SAVED_PAGES) {
        if !name.contains('\n') && !name.contains('\r') && !name.contains('\t') {
            out.push_str(name);
            out.push('\t');
            out.push_str(&page.to_string());
            out.push('\n');
        }
    }
    write_atomic(&dir.join(STATE_FILE), &out);
}

/// Carga el conjunto de rutas (relativas a la biblioteca) marcadas como favoritas,
/// desde `dir/.cota_favoritos.txt` (una por línea).
pub fn load_favorites(dir: &Path) -> std::collections::HashSet<String> {
    let Ok(txt) = std::fs::read_to_string(dir.join(FAVORITES_FILE)) else {
        return std::collections::HashSet::new();
    };
    txt.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect()
}

/// Guarda el conjunto de favoritos en `dir/.cota_favoritos.txt`.
pub fn save_favorites(dir: &Path, favorites: &std::collections::HashSet<String>) {
    let mut items: Vec<&String> = favorites.iter().collect();
    items.sort();
    let mut out = String::new();
    for name in items {
        if !name.contains('\n') && !name.contains('\r') {
            out.push_str(name);
            out.push('\n');
        }
    }
    write_atomic(&dir.join(FAVORITES_FILE), &out);
}

/// Carga la firma guardada (trazos normalizados 0..1 dentro de su propia caja),
/// desde `dir/.cota_firma.txt`. Cada trazo es una línea `x,y x,y x,y ...`.
pub fn load_signature(dir: &Path) -> Option<Vec<Vec<(f32, f32)>>> {
    let txt = std::fs::read_to_string(dir.join(SIGNATURE_FILE)).ok()?;
    let mut strokes = Vec::new();
    for line in txt.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let pts: Vec<(f32, f32)> = line
            .split(' ')
            .filter_map(|p| {
                let (xs, ys) = p.split_once(',')?;
                Some((xs.parse::<f32>().ok()?, ys.parse::<f32>().ok()?))
            })
            .collect();
        if pts.len() >= 2 {
            strokes.push(pts);
        }
    }
    (!strokes.is_empty()).then_some(strokes)
}

/// Guarda la firma (trazos normalizados) en `dir/.cota_firma.txt`.
pub fn save_signature(dir: &Path, strokes: &[Vec<(f32, f32)>]) {
    let mut out = String::new();
    for stroke in strokes {
        if stroke.len() < 2 {
            continue;
        }
        let line: Vec<String> = stroke.iter().map(|(x, y)| format!("{x:.4},{y:.4}")).collect();
        out.push_str(&line.join(" "));
        out.push('\n');
    }
    write_atomic(&dir.join(SIGNATURE_FILE), &out);
}

/// Borra la firma guardada (si existe).
pub fn clear_signature(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(SIGNATURE_FILE));
}

/// Carga los marcadores manuales de página: `clave_de_documento -> [página, ...]`,
/// desde `dir/.cota_marcadores.txt`. Cada línea: `clave\tp1,p2,p3`.
pub fn load_bookmarks(dir: &Path) -> HashMap<String, Vec<usize>> {
    let mut map = HashMap::new();
    let Ok(txt) = std::fs::read_to_string(dir.join(BOOKMARKS_FILE)) else {
        return map;
    };
    for line in txt.lines() {
        let Some((key, pages)) = line.split_once('\t') else { continue };
        if key.is_empty() {
            continue;
        }
        let mut list: Vec<usize> = pages.split(',').filter_map(|p| p.trim().parse().ok()).collect();
        list.sort_unstable();
        list.dedup();
        if !list.is_empty() {
            map.insert(key.to_string(), list);
        }
    }
    map
}

/// Guarda los marcadores manuales de página en `dir/.cota_marcadores.txt`.
pub fn save_bookmarks(dir: &Path, marks: &HashMap<String, Vec<usize>>) {
    let mut keys: Vec<&String> = marks.keys().collect();
    keys.sort();
    let mut out = String::new();
    for key in keys {
        if key.contains('\n') || key.contains('\r') || key.contains('\t') {
            continue;
        }
        let pages = &marks[key];
        if pages.is_empty() {
            continue;
        }
        let joined: Vec<String> = pages.iter().map(|p| p.to_string()).collect();
        out.push_str(key);
        out.push('\t');
        out.push_str(&joined.join(","));
        out.push('\n');
    }
    write_atomic(&dir.join(BOOKMARKS_FILE), &out);
}

/// Carga el hash del PIN de la app (SHA-256 en hexadecimal), si hay uno guardado.
pub fn load_pin_hash(dir: &Path) -> Option<String> {
    let txt = std::fs::read_to_string(dir.join(PIN_FILE)).ok()?;
    let h = txt.trim().to_string();
    (!h.is_empty()).then_some(h)
}

/// Guarda (o borra, con `None`) el hash del PIN de la app.
pub fn save_pin_hash(dir: &Path, hash: Option<&str>) {
    match hash {
        Some(h) => write_atomic(&dir.join(PIN_FILE), h),
        None => {
            let _ = std::fs::remove_file(dir.join(PIN_FILE));
        }
    }
}
