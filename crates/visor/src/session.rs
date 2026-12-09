//! Session persistence and Recent Files history (zero external dependencies).
//! Stored alongside `settings.txt` (or `cota-session.txt` in portable mode).

use std::path::{Path, PathBuf};

const MAX_RECENT: usize = 16;

/// One recently opened PDF with its last reading position.
#[derive(Clone, Debug)]
pub struct RecentDoc {
    pub path: PathBuf,
    pub page: usize,
    pub scroll_y: f64,
    pub zoom: f64,
}

/// Window size and position (physical pixels) to reopen it as it was.
/// `x`/`y`/`w`/`h` are the normal (not maximized) geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowGeom {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub maximized: bool,
}

/// Persisted session: recent file history + tabs open on exit + window.
#[derive(Clone, Debug, Default)]
pub struct SessionData {
    pub recent: Vec<RecentDoc>,
    pub open_tabs: Vec<PathBuf>,
    pub active_tab: usize,
    pub window: Option<WindowGeom>,
}

impl SessionData {
    pub fn session_path() -> Option<PathBuf> {
        let settings = visor_core::i18n::settings_path()?;
        let name = if settings.file_name().and_then(|s| s.to_str()) == Some("cota-settings.txt") {
            "cota-session.txt"
        } else {
            "session.txt"
        };
        Some(settings.with_file_name(name))
    }

    pub fn load() -> SessionData {
        let Some(path) = Self::session_path() else {
            return SessionData::default();
        };
        let Ok(txt) = std::fs::read_to_string(path) else {
            return SessionData::default();
        };
        Self::parse(&txt)
    }

    pub fn save(&self) {
        let Some(path) = Self::session_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, self.serialize());
    }

    pub fn parse(txt: &str) -> SessionData {
        let mut out = SessionData::default();
        for line in txt.lines() {
            let mut parts = line.splitn(5, '\t');
            match parts.next() {
                Some("R") => {
                    let page = parts.next().and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
                    let scroll_y = parts.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
                    let zoom = parts.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
                    if let Some(p) = parts.next() {
                        if !p.is_empty() {
                            out.recent.push(RecentDoc {
                                path: PathBuf::from(p),
                                page,
                                scroll_y,
                                zoom,
                            });
                        }
                    }
                }
                Some("T") => {
                    if let Some(p) = line.strip_prefix("T\t") {
                        if !p.is_empty() {
                            out.open_tabs.push(PathBuf::from(p));
                        }
                    }
                }
                Some("A") => {
                    if let Some(v) = line.strip_prefix("A\t") {
                        out.active_tab = v.trim().parse::<usize>().unwrap_or(0);
                    }
                }
                Some("W") => {
                    let n: Vec<i64> = line.split('\t').skip(1).filter_map(|v| v.trim().parse().ok()).collect();
                    if let [x, y, w, h, m] = n[..] {
                        let sane = (1..=100_000).contains(&w) && (1..=100_000).contains(&h);
                        if sane && x.abs() <= 100_000 && y.abs() <= 100_000 {
                            out.window = Some(WindowGeom {
                                x: x as i32,
                                y: y as i32,
                                w: w as u32,
                                h: h as u32,
                                maximized: m != 0,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        out.recent.truncate(MAX_RECENT);
        out
    }

    pub fn serialize(&self) -> String {
        let mut out = String::new();
        for r in self.recent.iter().take(MAX_RECENT) {
            let p = r.path.to_string_lossy();
            if p.contains('\n') || p.contains('\r') || p.contains('\t') {
                continue;
            }
            out.push_str(&format!("R\t{}\t{:.3}\t{:.6}\t{}\n", r.page, r.scroll_y, r.zoom, p));
        }
        for t in &self.open_tabs {
            let p = t.to_string_lossy();
            if p.contains('\n') || p.contains('\r') || p.contains('\t') {
                continue;
            }
            out.push_str(&format!("T\t{}\n", p));
        }
        out.push_str(&format!("A\t{}\n", self.active_tab));
        if let Some(g) = self.window {
            out.push_str(&format!("W\t{}\t{}\t{}\t{}\t{}\n", g.x, g.y, g.w, g.h, u8::from(g.maximized)));
        }
        out
    }

    /// Updates or inserts `path` at the top of the recent files list with its reading position.
    pub fn record(&mut self, path: &Path, page: usize, scroll_y: f64, zoom: f64) {
        self.recent.retain(|r| !paths_match(&r.path, path));
        self.recent.insert(
            0,
            RecentDoc {
                path: path.to_path_buf(),
                page,
                scroll_y,
                zoom,
            },
        );
        self.recent.truncate(MAX_RECENT);
    }

    /// Looks up the last saved `(page, scroll_y, zoom)` for `path`, if known.
    pub fn view_for(&self, path: &Path) -> Option<(usize, f64, f64)> {
        self.recent
            .iter()
            .find(|r| paths_match(&r.path, path))
            .map(|r| (r.page, r.scroll_y, r.zoom))
    }

    /// Returns only recent entries that still exist on disk.
    pub fn existing_recents(&self) -> Vec<&RecentDoc> {
        self.recent.iter().filter(|r| r.path.is_file()).collect()
    }
}

fn paths_match(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(target_os = "windows")]
    {
        if a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()) {
            return true;
        }
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_session_and_recents() {
        let mut s = SessionData::default();
        s.record(Path::new("/tmp/book one.pdf"), 42, 1234.5, 1.35);
        s.record(Path::new("/tmp/paper.pdf"), 3, 210.0, 1.0);
        s.open_tabs = vec![PathBuf::from("/tmp/paper.pdf"), PathBuf::from("/tmp/book one.pdf")];
        s.active_tab = 1;

        let raw = s.serialize();
        let parsed = SessionData::parse(&raw);
        assert_eq!(parsed.recent.len(), 2);
        assert_eq!(parsed.recent[0].path, PathBuf::from("/tmp/paper.pdf"));
        assert_eq!(parsed.recent[1].page, 42);
        assert!((parsed.recent[1].zoom - 1.35).abs() < 1e-4);
        assert_eq!(parsed.open_tabs.len(), 2);
        assert_eq!(parsed.active_tab, 1);
        assert_eq!(parsed.window, None);
    }

    #[test]
    fn roundtrips_window_geometry() {
        let mut s = SessionData::default();
        let g = WindowGeom { x: -1200, y: 40, w: 1600, h: 1000, maximized: true };
        s.window = Some(g);
        assert_eq!(SessionData::parse(&s.serialize()).window, Some(g));
        // Broken or absurd lines are ignored.
        assert_eq!(SessionData::parse("W\t1\t2\t0\t500\t0\n").window, None);
        assert_eq!(SessionData::parse("W\tx\t2\t800\t500\t0\n").window, None);
    }
}
