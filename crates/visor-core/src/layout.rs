//! Maquetación: páginas apiladas en vertical, centradas, en puntos.

/// Separación entre páginas, en puntos.
pub const GAP: f64 = 12.0;

#[derive(Clone)]
pub struct Layout {
    /// Tamaño visible (ya rotado) de cada página, en puntos.
    pub sizes: Vec<(f64, f64)>,
    /// Coordenada Y superior de cada página.
    pub tops: Vec<f64>,
    pub max_w: f64,
    pub total_h: f64,
}

impl Layout {
    pub fn new(sizes: Vec<(f64, f64)>) -> Layout {
        let mut tops = Vec::with_capacity(sizes.len());
        let mut y = GAP;
        let mut max_w: f64 = 1.0;
        for &(w, h) in &sizes {
            tops.push(y);
            y += h + GAP;
            max_w = max_w.max(w);
        }
        Layout {
            sizes,
            tops,
            max_w,
            total_h: y,
        }
    }

    pub fn len(&self) -> usize {
        self.sizes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sizes.is_empty()
    }

    /// Rectángulo de la página `i`: (x, y, ancho, alto) en puntos.
    pub fn rect(&self, i: usize) -> (f64, f64, f64, f64) {
        let (w, h) = self.sizes[i];
        ((self.max_w - w) / 2.0 + GAP, self.tops[i], w, h)
    }

    /// Ancho total del documento con márgenes.
    pub fn width(&self) -> f64 {
        self.max_w + 2.0 * GAP
    }

    /// Página que ocupa la coordenada vertical `y` (o la más cercana).
    pub fn page_at(&self, y: f64) -> usize {
        if self.tops.is_empty() {
            return 0;
        }
        let i = self.tops.partition_point(|&t| t <= y);
        i.saturating_sub(1).min(self.tops.len() - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localiza_paginas() {
        let l = Layout::new(vec![(100.0, 200.0), (50.0, 100.0), (100.0, 200.0)]);
        assert_eq!(l.page_at(0.0), 0);
        assert_eq!(l.page_at(GAP + 199.0), 0);
        assert_eq!(l.page_at(GAP + 200.0 + GAP + 1.0), 1);
        assert_eq!(l.page_at(1e9), 2);
        // La página estrecha queda centrada.
        assert_eq!(l.rect(1).0, 25.0 + GAP);
    }
}
