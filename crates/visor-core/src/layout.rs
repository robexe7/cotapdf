//! Document page layout: single column, 2-page facing spread, or book spread
//! (cover page alone, then paired pages), measured in PDF points.

/// Spacing between pages (vertical and horizontal between spread pages), in points.
pub const GAP: f64 = 12.0;

/// How pages are arranged in the viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PageLayout {
    /// Traditional single centered column.
    #[default]
    Single,
    /// 2 pages side by side: (1, 2), (3, 4), ...
    Facing,
    /// Book view: cover page (1) alone, then (2, 3), (4, 5), ...
    Book,
}

impl PageLayout {
    pub const fn next(self) -> PageLayout {
        match self {
            PageLayout::Single => PageLayout::Facing,
            PageLayout::Facing => PageLayout::Book,
            PageLayout::Book => PageLayout::Single,
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            PageLayout::Single => "single",
            PageLayout::Facing => "facing",
            PageLayout::Book => "book",
        }
    }

    pub fn from_code(s: &str) -> Option<PageLayout> {
        match s.trim().to_ascii_lowercase().as_str() {
            "single" => Some(PageLayout::Single),
            "facing" => Some(PageLayout::Facing),
            "book" => Some(PageLayout::Book),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct Layout {
    /// Visible (rotated) size of each page, in points.
    pub sizes: Vec<(f64, f64)>,
    /// Left X coordinate of each page, in points.
    pub xs: Vec<f64>,
    /// Top Y coordinate of each page, in points.
    pub tops: Vec<f64>,
    /// Row top Y coordinate for each page (identical for both pages in a 2-page spread).
    row_tops: Vec<f64>,
    /// Row `(width, height)` for each page (used for Fit Width / Fit Page).
    row_sizes: Vec<(f64, f64)>,
    pub mode: PageLayout,
    pub max_w: f64,
    pub total_h: f64,
}

impl Layout {
    pub fn new(sizes: Vec<(f64, f64)>) -> Layout {
        Self::with_mode(sizes, PageLayout::Single)
    }

    pub fn with_mode(sizes: Vec<(f64, f64)>, mode: PageLayout) -> Layout {
        let n = sizes.len();
        let mut rows: Vec<(usize, usize)> = Vec::new();
        let mut i = 0;
        while i < n {
            let take = match mode {
                PageLayout::Single => 1,
                PageLayout::Facing => if i + 1 < n { 2 } else { 1 },
                PageLayout::Book => {
                    if i == 0 {
                        1
                    } else if i + 1 < n {
                        2
                    } else {
                        1
                    }
                }
            };
            rows.push((i, i + take));
            i += take;
        }

        let mut max_w: f64 = 1.0;
        for &(a, b) in &rows {
            let rw = if b - a == 2 {
                sizes[a].0 + GAP + sizes[a + 1].0
            } else {
                sizes[a].0
            };
            max_w = max_w.max(rw);
        }

        let mut xs = vec![0.0; n];
        let mut tops = vec![0.0; n];
        let mut row_tops = vec![0.0; n];
        let mut row_sizes = vec![(0.0, 0.0); n];
        let mut y = GAP;

        for &(a, b) in &rows {
            if b - a == 2 {
                let (wl, hl) = sizes[a];
                let (wr, hr) = sizes[a + 1];
                let rw = wl + GAP + wr;
                let rh = hl.max(hr);
                let x0 = (max_w - rw) / 2.0 + GAP;
                xs[a] = x0;
                xs[a + 1] = x0 + wl + GAP;
                tops[a] = y + (rh - hl) / 2.0;
                tops[a + 1] = y + (rh - hr) / 2.0;
                row_tops[a] = y;
                row_tops[a + 1] = y;
                row_sizes[a] = (rw, rh);
                row_sizes[a + 1] = (rw, rh);
                y += rh + GAP;
            } else {
                let (w, h) = sizes[a];
                let x0 = (max_w - w) / 2.0 + GAP;
                xs[a] = x0;
                tops[a] = y;
                row_tops[a] = y;
                row_sizes[a] = (w, h);
                y += h + GAP;
            }
        }

        Layout {
            sizes,
            xs,
            tops,
            row_tops,
            row_sizes,
            mode,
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

    /// Bounding box of page `i`: `(x, y, width, height)` in document points.
    pub fn rect(&self, i: usize) -> (f64, f64, f64, f64) {
        let (w, h) = self.sizes[i];
        (self.xs[i], self.tops[i], w, h)
    }

    /// Size `(width, height)` of the row (single page or 2-page spread) containing page `i`.
    pub fn row_size(&self, i: usize) -> (f64, f64) {
        self.row_sizes.get(i).copied().unwrap_or((1.0, 1.0))
    }

    /// Top Y coordinate of the row containing page `i`.
    pub fn row_top(&self, i: usize) -> f64 {
        self.row_tops.get(i).copied().unwrap_or(GAP)
    }

    /// First page index of the row strictly after the row containing page `i`
    /// (returns the first page of the last row if already at the end).
    pub fn next_row_page(&self, i: usize) -> usize {
        if self.row_tops.is_empty() {
            return 0;
        }
        let cur = i.min(self.row_tops.len() - 1);
        let cur_top = self.row_tops[cur];
        for j in (cur + 1)..self.row_tops.len() {
            if self.row_tops[j] > cur_top + 1e-6 {
                return j;
            }
        }
        self.page_at(cur_top + 0.5)
    }

    /// First page index of the row strictly before the row containing page `i`
    /// (returns `0` if already on the first row).
    pub fn prev_row_page(&self, i: usize) -> usize {
        if self.row_tops.is_empty() {
            return 0;
        }
        let cur = i.min(self.row_tops.len() - 1);
        let cur_top = self.row_tops[cur];
        for j in (0..cur).rev() {
            if self.row_tops[j] + 1e-6 < cur_top {
                return self.page_at(self.row_tops[j] + 0.5);
            }
        }
        0
    }

    /// Total document width including outer margins.
    pub fn width(&self) -> f64 {
        self.max_w + 2.0 * GAP
    }

    /// First (leftmost) page index in the row occupying vertical coordinate `y`.
    pub fn page_at(&self, y: f64) -> usize {
        if self.row_tops.is_empty() {
            return 0;
        }
        let mut i = self.row_tops.partition_point(|&t| t <= y);
        i = i.saturating_sub(1).min(self.row_tops.len() - 1);
        // Step back to the first page of the spread row if `i` is the right-hand page.
        while i > 0 && (self.row_tops[i - 1] - self.row_tops[i]).abs() < 1e-6 {
            i -= 1;
        }
        i
    }

    /// Last (rightmost) page index in the row occupying vertical coordinate `y`.
    pub fn page_at_last(&self, y: f64) -> usize {
        if self.row_tops.is_empty() {
            return 0;
        }
        let mut i = self.row_tops.partition_point(|&t| t <= y);
        i = i.saturating_sub(1).min(self.row_tops.len() - 1);
        while i + 1 < self.row_tops.len() && (self.row_tops[i + 1] - self.row_tops[i]).abs() < 1e-6 {
            i += 1;
        }
        i
    }

    /// Inclusive range of page indices visible between vertical coordinates `y0..=y1`.
    pub fn visible_pages(&self, y0: f64, y1: f64) -> std::ops::RangeInclusive<usize> {
        let first = self.page_at(y0);
        let last = self.page_at_last(y1);
        first..=last
    }

    /// Page index at document point `(x, y)` (distinguishes left vs right page in spreads).
    pub fn page_at_point(&self, x: f64, y: f64) -> usize {
        if self.row_tops.is_empty() {
            return 0;
        }
        let first = self.page_at(y);
        let last = self.page_at_last(y);
        if first == last {
            return first;
        }
        let mut best = first;
        let mut best_dist = f64::INFINITY;
        for i in first..=last {
            let (px, _, pw, _) = self.rect(i);
            if x >= px && x <= px + pw {
                return i;
            }
            let d = if x < px { px - x } else { x - (px + pw) };
            if d < best_dist {
                best_dist = d;
                best = i;
            }
        }
        best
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
        // Narrow page stays centered.
        assert_eq!(l.rect(1).0, 25.0 + GAP);
    }

    #[test]
    fn facing_and_book_spreads() {
        let sizes = vec![(100.0, 200.0); 4];
        let f = Layout::with_mode(sizes.clone(), PageLayout::Facing);
        assert_eq!(f.rect(0).1, f.rect(1).1);
        assert!(f.rect(1).0 > f.rect(0).0 + 100.0);
        assert_eq!(f.visible_pages(0.0, 100.0), 0..=1);
        assert_eq!(f.page_at_point(f.rect(0).0 + 10.0, 50.0), 0);
        assert_eq!(f.page_at_point(f.rect(1).0 + 10.0, 50.0), 1);

        let b = Layout::with_mode(sizes, PageLayout::Book);
        // Page 0 is cover alone; pages 1 & 2 share row 2; page 3 is alone on row 3.
        assert_eq!(b.visible_pages(0.0, 100.0), 0..=0);
        assert_eq!(b.rect(1).1, b.rect(2).1);
        assert!(b.rect(3).1 > b.rect(2).1);

        // Row navigation across Facing and Book spreads.
        assert_eq!(f.next_row_page(0), 2);
        assert_eq!(f.next_row_page(1), 2);
        assert_eq!(f.next_row_page(2), 2);
        assert_eq!(f.prev_row_page(2), 0);
        assert_eq!(f.prev_row_page(3), 0);
        assert_eq!(f.prev_row_page(0), 0);

        assert_eq!(b.next_row_page(0), 1);
        assert_eq!(b.next_row_page(1), 3);
        assert_eq!(b.next_row_page(2), 3);
        assert_eq!(b.next_row_page(3), 3);
        assert_eq!(b.prev_row_page(3), 1);
        assert_eq!(b.prev_row_page(1), 0);
        assert_eq!(b.prev_row_page(2), 0);
    }
}
