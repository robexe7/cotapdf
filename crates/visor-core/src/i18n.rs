//! Lightweight internationalization (i18n) shared across desktop and mobile UIs.
//!
//! Supports 6 Latin-script languages (English, Spanish, German, French,
//! Portuguese, and Italian), automatic OS locale detection, and portable-safe
//! preference persistence.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

/// Supported UI languages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Lang {
    En = 0,
    Es = 1,
    De = 2,
    Fr = 3,
    Pt = 4,
    It = 5,
}

impl Lang {
    /// All supported languages in display order.
    pub const ALL: [Lang; 6] = [Lang::En, Lang::Es, Lang::De, Lang::Fr, Lang::Pt, Lang::It];

    /// ISO 639-1 two-letter language code.
    pub const fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Es => "es",
            Lang::De => "de",
            Lang::Fr => "fr",
            Lang::Pt => "pt",
            Lang::It => "it",
        }
    }

    /// Native language name shown in the settings selector.
    pub const fn native_name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Es => "Español",
            Lang::De => "Deutsch",
            Lang::Fr => "Français",
            Lang::Pt => "Português",
            Lang::It => "Italiano",
        }
    }

    /// Parse a language or locale tag such as `"en"`, `"es-ES"`, `"pt_BR.UTF-8"`.
    pub fn from_code(raw: &str) -> Option<Lang> {
        let trimmed = raw.trim();
        let primary = trimmed
            .split(['-', '_', '.', '@'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match primary.as_str() {
            "en" => Some(Lang::En),
            "es" => Some(Lang::Es),
            "de" => Some(Lang::De),
            "fr" => Some(Lang::Fr),
            "pt" => Some(Lang::Pt),
            "it" => Some(Lang::It),
            _ => None,
        }
    }

    fn from_u8(v: u8) -> Lang {
        match v {
            1 => Lang::Es,
            2 => Lang::De,
            3 => Lang::Fr,
            4 => Lang::Pt,
            5 => Lang::It,
            _ => Lang::En,
        }
    }
}

static ACTIVE: OnceLock<AtomicU8> = OnceLock::new();

fn slot() -> &'static AtomicU8 {
    ACTIVE.get_or_init(|| {
        let initial = load_saved_lang().unwrap_or_else(detect_system_lang);
        AtomicU8::new(initial as u8)
    })
}

/// Returns the active UI language.
pub fn current() -> Lang {
    Lang::from_u8(slot().load(Ordering::Relaxed))
}

/// Sets the active UI language in memory without writing to disk.
pub fn set_in_memory(lang: Lang) {
    slot().store(lang as u8, Ordering::Relaxed);
}

/// Sets the active UI language and persists it to the settings file.
pub fn set(lang: Lang) {
    set_in_memory(lang);
    save_lang(lang);
}

/// Selects a localized static string for the currently active language.
#[inline]
pub fn pick(
    en: &'static str,
    es: &'static str,
    de: &'static str,
    fr: &'static str,
    pt: &'static str,
    it: &'static str,
) -> &'static str {
    match current() {
        Lang::En => en,
        Lang::Es => es,
        Lang::De => de,
        Lang::Fr => fr,
        Lang::Pt => pt,
        Lang::It => it,
    }
}

/// Like [`pick`], but each argument is a `format!` string (with the same
/// arguments in all six), so messages with numbers or names get translated.
///
/// ```ignore
/// tr!("{n} pages", "{n} páginas", "{n} Seiten", "{n} pages", "{n} páginas", "{n} pagine")
/// ```
#[macro_export]
macro_rules! tr {
    ($en:literal, $es:literal, $de:literal, $fr:literal, $pt:literal, $it:literal $(, $arg:expr)* $(,)?) => {
        match $crate::i18n::current() {
            $crate::i18n::Lang::En => format!($en $(, $arg)*),
            $crate::i18n::Lang::Es => format!($es $(, $arg)*),
            $crate::i18n::Lang::De => format!($de $(, $arg)*),
            $crate::i18n::Lang::Fr => format!($fr $(, $arg)*),
            $crate::i18n::Lang::Pt => format!($pt $(, $arg)*),
            $crate::i18n::Lang::It => format!($it $(, $arg)*),
        }
    };
}

/// "Couldn't <action>: <error>" in the active language. `action` comes from
/// [`pick`] with a verb (en/es/pt/it) or a noun (de/fr), e.g.
/// `pick("save", "guardar", "Speichern", "Enregistrement", "salvar", "salvare")`.
pub fn failed(action: &str, err: impl std::fmt::Display) -> String {
    match current() {
        Lang::En => format!("Couldn't {action}: {err}"),
        Lang::Es => format!("No se pudo {action}: {err}"),
        Lang::De => format!("{action} fehlgeschlagen: {err}"),
        Lang::Fr => format!("{action} impossible : {err}"),
        Lang::Pt => format!("Não foi possível {action}: {err}"),
        Lang::It => format!("Impossibile {action}: {err}"),
    }
}

/// "Ctrl+Z undoes" (Strg+Z in German), for status-bar hints.
pub fn undo_hint() -> &'static str {
    pick("Ctrl+Z undoes", "Ctrl+Z deshace", "Strg+Z macht rückgängig", "Ctrl+Z annule", "Ctrl+Z desfaz", "Ctrl+Z annulla")
}

/// "Ctrl+S saves" (Strg+S in German), for status-bar hints.
pub fn save_hint() -> &'static str {
    pick("Ctrl+S saves", "Ctrl+S guarda", "Strg+S speichert", "Ctrl+S enregistre", "Ctrl+S salva", "Ctrl+S salva")
}

/// "Esc to finish", for status-bar hints.
pub fn esc_hint() -> &'static str {
    pick("Esc to finish", "Esc para terminar", "Esc zum Beenden", "Échap pour terminer", "Esc para concluir", "Esc per terminare")
}

/// "Esc cancels", for status-bar hints.
pub fn esc_cancel() -> &'static str {
    pick("Esc cancels", "Esc cancela", "Esc bricht ab", "Échap annule", "Esc cancela", "Esc annulla")
}

/// Shortcut names as the platform writes them: on macOS the app's shortcuts
/// use ⌘, so "Ctrl+Z" / "Strg+Z" in a message become "Cmd+Z".
pub fn platform_keys(s: &str) -> std::borrow::Cow<'_, str> {
    if cfg!(target_os = "macos") && (s.contains("Ctrl+") || s.contains("Strg+")) {
        std::borrow::Cow::Owned(s.replace("Ctrl+", "Cmd+").replace("Strg+", "Cmd+"))
    } else {
        std::borrow::Cow::Borrowed(s)
    }
}

/// Display name of a measurement unit ("ud" = units/pieces is stored in Spanish).
pub fn unit(u: &str) -> &str {
    if u == "ud" { pick("pcs", "ud", "Stk", "u", "un", "pz") } else { u }
}

/// Detects the user's preferred OS language, defaulting to English.
pub fn detect_system_lang() -> Lang {
    if let Ok(v) = std::env::var("COTAPDF_LANG") {
        if let Some(l) = Lang::from_code(&v) {
            return l;
        }
    }

    #[cfg(target_os = "windows")]
    if let Some(l) = detect_windows_lang() {
        return l;
    }

    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(v) = std::env::var(var) {
            if let Some(l) = Lang::from_code(&v) {
                return l;
            }
        }
    }

    #[cfg(target_os = "macos")]
    if let Some(l) = detect_macos_lang() {
        return l;
    }

    Lang::En
}

#[cfg(target_os = "windows")]
fn detect_windows_lang() -> Option<Lang> {
    unsafe extern "system" {
        fn GetUserDefaultLocaleName(lp_locale_name: *mut u16, cch_locale_name: i32) -> i32;
    }
    let mut buf = [0u16; 85];
    // SAFETY: `buf` is a valid writable UTF-16 buffer of length 85 (`LOCALE_NAME_MAX_LENGTH`).
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if len > 1 {
        let s = String::from_utf16_lossy(&buf[..(len as usize - 1)]);
        return Lang::from_code(&s);
    }
    None
}

#[cfg(target_os = "macos")]
fn detect_macos_lang() -> Option<Lang> {
    let out = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .ok()?;
    let txt = String::from_utf8_lossy(&out.stdout);
    for line in txt.lines() {
        let clean = line.trim().trim_matches(|c| c == '"' || c == ',' || c == '(' || c == ')');
        if let Some(l) = Lang::from_code(clean) {
            return Some(l);
        }
    }
    None
}

/// Resolves the settings file path, preferring a sibling `cota-settings.txt`
/// next to the executable for portable mode.
pub fn settings_path() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let portable = dir.join("cota-settings.txt");
            if portable.exists() {
                return Some(portable);
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(dir) = std::env::var("APPDATA") {
            return Some(PathBuf::from(dir).join("CotaPDF").join("settings.txt"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return Some(
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("CotaPDF")
                    .join("settings.txt"),
            );
        }
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos"), not(target_os = "android")))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            return Some(PathBuf::from(xdg).join("cotapdf").join("settings.txt"));
        }
        if let Ok(home) = std::env::var("HOME") {
            return Some(
                PathBuf::from(home)
                    .join(".config")
                    .join("cotapdf")
                    .join("settings.txt"),
            );
        }
    }
    None
}

/// Reads a single `key=value` entry from the persistent settings file.
pub fn load_setting(key: &str) -> Option<String> {
    let path = settings_path()?;
    let txt = std::fs::read_to_string(path).ok()?;
    let prefix = format!("{key}=");
    for line in txt.lines() {
        if let Some(val) = line.strip_prefix(&prefix) {
            return Some(val.trim().to_string());
        }
    }
    None
}

/// Writes or updates a single `key=value` entry in the persistent settings file.
pub fn save_setting(key: &str, value: &str) {
    let Some(path) = settings_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let prefix = format!("{key}=");
    let mut lines: Vec<String> = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.starts_with(&prefix))
        .map(String::from)
        .collect();
    lines.push(format!("{prefix}{value}"));
    let _ = std::fs::write(path, lines.join("\n") + "\n");
}

fn load_saved_lang() -> Option<Lang> {
    load_setting("lang").and_then(|v| Lang::from_code(&v))
}

fn save_lang(lang: Lang) {
    save_setting("lang", lang.code());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_locale_tags() {
        assert_eq!(Lang::from_code("en"), Some(Lang::En));
        assert_eq!(Lang::from_code("en-US"), Some(Lang::En));
        assert_eq!(Lang::from_code("es_ES.UTF-8"), Some(Lang::Es));
        assert_eq!(Lang::from_code("de-DE"), Some(Lang::De));
        assert_eq!(Lang::from_code("fr-CA"), Some(Lang::Fr));
        assert_eq!(Lang::from_code("pt_BR"), Some(Lang::Pt));
        assert_eq!(Lang::from_code("it-IT"), Some(Lang::It));
        assert_eq!(Lang::from_code("ja-JP"), None);
    }

    #[test]
    fn switches_language_in_memory() {
        let prev = current();
        set_in_memory(Lang::En);
        assert_eq!(pick("Open", "Abrir", "Öffnen", "Ouvrir", "Abrir", "Apri"), "Open");
        set_in_memory(Lang::De);
        assert_eq!(pick("Open", "Abrir", "Öffnen", "Ouvrir", "Abrir", "Apri"), "Öffnen");
        set_in_memory(prev);
    }
}
