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
