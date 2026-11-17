//! Texto en el visor: caché de páginas extraídas, búsqueda en segundo plano
//! y selección.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use motor::render::text::{Match, TextPage};
use motor::Document;

/// Páginas de texto guardadas (el texto ocupa poco, pero un documento de
/// 100.000 páginas no cabe entero).
const TEXT_PAGES: usize = 96;

pub struct TextCache {
    pages: Mutex<(HashMap<usize, Arc<TextPage>>, VecDeque<usize>)>,
    pending: Mutex<HashSet<usize>>,
}

impl TextCache {
    pub fn new() -> TextCache {
        TextCache {
            pages: Mutex::new((HashMap::new(), VecDeque::new())),
            pending: Mutex::new(HashSet::new()),
        }
    }

    pub fn get(&self, page: usize) -> Option<Arc<TextPage>> {
        self.pages.lock().unwrap().0.get(&page).cloned()
    }

    pub fn insert(&self, page: usize, t: Arc<TextPage>) {
        let mut g = self.pages.lock().unwrap();
        if g.0.insert(page, t).is_none() {
            g.1.push_back(page);
        }
        while g.1.len() > TEXT_PAGES {
            if let Some(old) = g.1.pop_front() {
                g.0.remove(&old);
            }
        }
    }

    /// Extrae (o devuelve guardado) el texto de una página, en este hilo.
    pub fn load(&self, doc: &Document, page: usize) -> Option<Arc<TextPage>> {
        if let Some(t) = self.get(page) {
            return Some(t);
        }
        let p = doc.page(page).ok()?;
        let t = Arc::new(motor::render::extract_text(doc, &p).ok()?);
        self.insert(page, t.clone());
        Some(t)
    }

    /// Pide el texto de una página en segundo plano (si no está ya).
    pub fn prefetch(
        self: &Arc<Self>,
        shared: &Arc<crate::engine::Shared>,
        page: usize,
        notify: Arc<dyn Fn() + Send + Sync>,
    ) {
        if self.get(page).is_some() || !self.pending.lock().unwrap().insert(page) {
            return;
        }
        let (me, sh) = (self.clone(), shared.clone());
        std::thread::spawn(move || {
            me.load(&sh.doc, page);
            me.pending.lock().unwrap().remove(&page);
            notify();
        });
    }
}

impl Default for TextCache {
    fn default() -> Self {
        Self::new()
    }
}

/// Búsqueda en todo el documento, en segundo plano.
pub struct Search {
    pub query: String,
    /// Resultados por página (solo las páginas con alguno), en orden.
    pub hits: Arc<Mutex<Vec<(usize, Vec<Match>)>>>,
    pub done: Arc<AtomicBool>,
    pub scanned: Arc<AtomicUsize>,
    pub total_pages: usize,
    /// Resultado actual: (página, índice dentro de la página).
    pub current: Option<(usize, usize)>,
    cancel: Arc<AtomicU64>,
    id: u64,
}

impl Search {
    /// Empieza a buscar `query` desde la página `from` (luego da la vuelta).
    pub fn start(
        shared: &Arc<crate::engine::Shared>,
        texts: &Arc<TextCache>,
        cancel: &Arc<AtomicU64>,
        query: &str,
        from: usize,
        notify: Arc<dyn Fn() + Send + Sync>,
    ) -> Search {
        let id = cancel.fetch_add(1, Ordering::AcqRel) + 1;
        let n = shared.doc.page_count();
        let s = Search {
            query: query.to_string(),
            hits: Arc::new(Mutex::new(Vec::new())),
            done: Arc::new(AtomicBool::new(false)),
            scanned: Arc::new(AtomicUsize::new(0)),
            total_pages: n,
            current: None,
            cancel: cancel.clone(),
            id,
        };
        if query.trim().is_empty() || n == 0 {
            s.done.store(true, Ordering::Release);
            return s;
        }
        let threads = std::thread::available_parallelism()
            .map(|n| n.get() / 2)
            .unwrap_or(2)
            .clamp(1, 6);
        let next = Arc::new(AtomicUsize::new(0));
        let running = Arc::new(AtomicUsize::new(threads));
        for _ in 0..threads {
            let (sh, tx, hits, done, scanned, cancel, next, running, q, notify) = (
                shared.clone(),
                texts.clone(),
                s.hits.clone(),
                s.done.clone(),
                s.scanned.clone(),
                cancel.clone(),
                next.clone(),
                running.clone(),
                query.to_string(),
                notify.clone(),
            );
            std::thread::spawn(move || {
                let mut since = std::time::Instant::now();
                loop {
                    if cancel.load(Ordering::Acquire) != id {
                        return;
                    }
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    if k >= n {
                        break;
                    }
                    let page = (from + k) % n;
                    // Las páginas guardadas se reaprovechan; las demás no se
                    // guardan (no llenar la caché con todo el documento).
                    let found = match tx.get(page) {
                        Some(t) => t.search(&q),
                        None => sh
                            .doc
                            .page(page)
                            .ok()
                            .and_then(|p| motor::render::extract_text(&sh.doc, &p).ok())
                            .map(|t| t.search(&q))
                            .unwrap_or_default(),
                    };
                    scanned.fetch_add(1, Ordering::Relaxed);
                    if !found.is_empty() {
                        let mut h = hits.lock().unwrap();
                        let pos = h.partition_point(|(p, _)| *p < page);
                        h.insert(pos, (page, found));
                        drop(h);
                        notify();
                        since = std::time::Instant::now();
                    } else if since.elapsed().as_millis() > 100 {
                        // Para que el contador de progreso avance.
                        notify();
                        since = std::time::Instant::now();
                    }
                }
                if running.fetch_sub(1, Ordering::AcqRel) == 1 {
                    done.store(true, Ordering::Release);
                    notify();
                }
            });
        }
        s
    }

    pub fn count(&self) -> usize {
        self.hits.lock().unwrap().iter().map(|(_, m)| m.len()).sum()
    }

    /// Número (desde 1) del resultado actual entre todos.
    pub fn current_index(&self) -> Option<usize> {
        let (cp, ci) = self.current?;
        let h = self.hits.lock().unwrap();
        let before: usize = h.iter().take_while(|(p, _)| *p < cp).map(|(_, m)| m.len()).sum();
        Some(before + ci + 1)
    }

    /// Avanza (o retrocede) al resultado siguiente desde `page` si no hay actual.
    pub fn step(&mut self, forward: bool, page: usize) -> Option<(usize, usize)> {
        let h = self.hits.lock().unwrap();
        if h.is_empty() {
            return None;
        }
        // Lista plana (página, índice) en orden.
        let flat: Vec<(usize, usize)> = h
            .iter()
            .flat_map(|(p, m)| (0..m.len()).map(move |i| (*p, i)))
            .collect();
        let next = match self.current {
            Some(cur) => {
                let i = flat.iter().position(|&x| x == cur).unwrap_or(0);
                if forward {
                    flat[(i + 1) % flat.len()]
                } else {
                    flat[(i + flat.len() - 1) % flat.len()]
                }
            }
            None => {
                if forward {
                    *flat.iter().find(|x| x.0 >= page).unwrap_or(&flat[0])
                } else {
                    *flat.iter().rev().find(|x| x.0 <= page).unwrap_or(flat.last().unwrap())
                }
            }
        };
        drop(h);
        self.current = Some(next);
        Some(next)
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        // Cancela los hilos de esta búsqueda si siguen.
        let _ = self
            .cancel
            .compare_exchange(self.id, self.id + 1, Ordering::AcqRel, Ordering::Relaxed);
    }
}

/// Selección de texto, que puede abarcar varias páginas: desde `anchor`
/// (donde empezó) hasta `head` (donde está ahora), como (página, carácter).
/// `usize::MAX` como carácter significa "hasta el final de la página".
#[derive(Clone, Copy, Debug)]
pub struct Selection {
    pub anchor: (usize, usize),
    pub head: (usize, usize),
}

impl Selection {
    /// (inicio, fin) en orden de lectura.
    pub fn ordered(&self) -> ((usize, usize), (usize, usize)) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    /// Caracteres [a, b) seleccionados en la página `p`, si alguno.
    pub fn page_range(&self, p: usize) -> Option<(usize, usize)> {
        let (s, e) = self.ordered();
        if p < s.0 || p > e.0 {
            return None;
        }
        let a = if p == s.0 { s.1 } else { 0 };
        let b = if p == e.0 { e.1 } else { usize::MAX };
        (b > a).then_some((a, b))
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}
