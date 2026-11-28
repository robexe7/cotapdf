//! Panel «Medidas»: la lista de todas las medidas, agrupadas, con sus
//! totales, para ir a cada una y exportarlas a Excel.

use motor::measure::{fmt_num, Trust};
use motor::medidas::{totals, Kind, Measure};

use crate::ui::{Canvas, Text};

const BG: u32 = 0x2B2D31;
const EDGE: u32 = 0x1E1F22;
const HOVER: u32 = 0x35373C;
const TEXT: u32 = 0xE8E8EA;
const DIM: u32 = 0x8C8F95;
const BUTTON: u32 = 0x3A3D43;
const ACTIVE: u32 = 0x37475F;

/// Una fila del panel.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// Cabecera de un grupo, con sus totales ("12,40 m² · 5 ud").
    Group { name: String, color: u32, count: usize, totals: String },
    /// Una medida: `idx` es su posición en la lista de medidas.
    Item { idx: usize, title: String, value: String, color: u32, trust: Trust },
    /// Aviso arriba de la lista ("2 medidas con escala sin confirmar").
    Warning(String),
    /// Suma de todo lo que se ve.
    Total { totals: String },
    /// Aviso cuando no hay nada.
    Empty(String),
}

/// Qué hacer tras un clic en el panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MeasureAction {
    /// Ver solo la hoja actual (true) o todo el documento (false).
    Scope(bool),
    Export,
    /// Ir a la medida `idx`.
    Go(usize),
    /// Abrir las opciones (nombre, grupo) de la medida `idx`; la y es la
    /// de la fila, relativa al panel.
    Edit(usize, f32),
    /// Ir a la siguiente hoja con la escala por revisar.
    Review,
}

/// Línea de las escalas del documento en la cabecera del panel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScaleLine {
    pub text: String,
    pub color: u32,
    /// Hay hojas por revisar (se muestra «Revisar ›»).
    pub review: bool,
}

/// Color de pantalla de un color del PDF.
fn rgb(c: [f32; 3]) -> u32 {
    let b = |v: f32| ((v.clamp(0.0, 1.0) * 255.0).round() as u32) & 0xFF;
    (b(c[0]) << 16) | (b(c[1]) << 8) | b(c[2])
}

/// "12,40 m² · 34,20 m · 5 ud" (una cifra por unidad).
fn totals_text<'a>(ms: impl IntoIterator<Item = &'a Measure>) -> String {
    let mut by_unit: Vec<(String, f64)> = Vec::new();
    for t in totals(ms) {
        match by_unit.iter_mut().find(|(u, _)| *u == t.unit) {
            Some((_, v)) => *v += t.value,
            None => by_unit.push((t.unit, t.value)),
        }
    }
    // Primero superficies, luego longitudes, luego unidades.
    by_unit.sort_by_key(|(u, _)| if u.ends_with('²') { 0 } else if u == "ud" { 2 } else { 1 });
    by_unit
        .iter()
        .map(|(u, v)| format!("{} {u}", fmt_num(*v, if u == "ud" { 0 } else { 2 })))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Cómo se llama una medida en la lista: su nombre, o "Puertas nº 3" en un
/// conteo, o el tipo ("Área").
pub fn describe(m: &Measure) -> String {
    if !m.name.is_empty() {
        m.name.clone()
    } else if m.kind == Kind::Count {
        let g = if m.group.is_empty() { "Conteo" } else { m.group.as_str() };
        format!("{g} nº {}", m.number.max(1))
    } else {
        m.kind.label().to_string()
    }
}

/// Filas del panel para las medidas `ms` (hoja, medida), solo las de la hoja
/// `page` si se da. Grupos por orden alfabético; «Sin grupo» al final.
pub fn build_rows(ms: &[(usize, Measure)], page: Option<usize>) -> Vec<Row> {
    let shown: Vec<usize> = (0..ms.len()).filter(|&i| page.is_none_or(|p| ms[i].0 == p)).collect();
    if shown.is_empty() {
        let msg = if page.is_some() { "No hay medidas en esta hoja" } else { "Aún no hay medidas: usa Medir ▾" };
        return vec![Row::Empty(msg.into())];
    }
    let mut groups: Vec<&str> = Vec::new();
    for &i in &shown {
        let g = ms[i].1.group.as_str();
        if !groups.contains(&g) {
            groups.push(g);
        }
    }
    groups.sort_by_key(|g| (g.is_empty(), g.to_lowercase()));
    let mut rows = Vec::new();
    let unsure = shown.iter().filter(|&&i| ms[i].1.trust <= Trust::Detected).count();
    if unsure > 0 {
        rows.push(Row::Warning(match unsure {
            1 => "1 medida con escala sin confirmar (en ámbar)".into(),
            n => format!("{n} medidas con escala sin confirmar (en ámbar)"),
        }));
    }
    for g in groups {
        let items: Vec<usize> = shown.iter().copied().filter(|&i| ms[i].1.group == g).collect();
        let first = &ms[items[0]].1;
        rows.push(Row::Group {
            name: if g.is_empty() { "Sin grupo".into() } else { g.to_string() },
            color: rgb(first.color),
            count: items.len(),
            totals: totals_text(items.iter().map(|&i| &ms[i].1)),
        });
        for i in items {
            let (p, m) = &ms[i];
            let what = describe(m);
            let title = if page.is_some() { what } else { format!("H{} · {what}", p + 1) };
            let value = if m.kind == Kind::Count { "1 ud".to_string() } else { m.label.clone() };
            rows.push(Row::Item { idx: i, title, value, color: rgb(m.color), trust: m.trust });
        }
    }
    rows.push(Row::Total { totals: totals_text(shown.iter().map(|&i| &ms[i].1)) });
    rows
}

pub struct MeasurePanel {
    pub open: bool,
    /// Solo la hoja actual.
    pub only_page: bool,
    scroll: f32,
    text: Option<Text>,
    bold: Option<Text>,
}

impl Default for MeasurePanel {
    fn default() -> Self {
        Self::new()
    }
}

impl MeasurePanel {
    pub fn new() -> MeasurePanel {
        MeasurePanel { open: false, only_page: false, scroll: 0.0, text: Text::new(false), bold: Text::new(true) }
    }

    pub fn width(&self, scale: f32) -> u32 {
        if self.open {
            (340.0 * scale) as u32
        } else {
            0
        }
    }

    /// (alto de la cabecera, alto de fila, tamaño de letra)
    fn metrics(scale: f32) -> (f32, f32, f32) {
        (160.0 * scale, 26.0 * scale, 13.0 * scale)
    }

    fn row_h(r: &Row, row: f32) -> f32 {
        match r {
            Row::Group { .. } | Row::Total { .. } => row * 1.9,
            _ => row,
        }
    }

    /// Fila bajo la altura `y` (relativa al panel) y dónde empieza.
    fn row_at(&self, rows: &[Row], y: f32, scale: f32) -> Option<(usize, f32)> {
        let (head, row, _) = Self::metrics(scale);
        if y < head {
            return None;
        }
        let mut ry = head - self.scroll;
        for (i, r) in rows.iter().enumerate() {
            let h = Self::row_h(r, row);
            if y >= ry && y < ry + h {
                return Some((i, ry));
            }
            ry += h;
        }
        None
    }

    pub fn reset_scroll(&mut self) {
        self.scroll = 0.0;
    }

    pub fn wheel(&mut self, dy: f32, rows: &[Row], h: u32, scale: f32) {
        let (head, row, _) = Self::metrics(scale);
        let content: f32 = rows.iter().map(|r| Self::row_h(r, row)).sum();
        let view = h as f32 - head;
        self.scroll = (self.scroll - dy).clamp(0.0, (content - view).max(0.0));
    }

    /// Botones de la cabecera: (x0, y0, x1, y1) de «Todo», «Esta hoja» y «Exportar».
    fn buttons(w: f32, scale: f32) -> [(f32, f32, f32, f32); 3] {
        let pad = 14.0 * scale;
        let half = w / 2.0;
        let (a0, a1) = (42.0 * scale, 64.0 * scale);
        let (b0, b1) = (72.0 * scale, 96.0 * scale);
        [(pad, a0, half - 2.0 * scale, a1), (half + 2.0 * scale, a0, w - pad, a1), (pad, b0, w - pad, b1)]
    }

    /// Botón «Revisar ›» de la línea de escalas.
    fn review_button(w: f32, scale: f32) -> (f32, f32, f32, f32) {
        let pad = 14.0 * scale;
        (pad, 126.0 * scale, w - pad, 150.0 * scale)
    }

    /// Clic en (x, y) relativo a la esquina del panel.
    pub fn click(&self, x: f32, y: f32, rows: &[Row], w: f32, scale: f32) -> Option<MeasureAction> {
        let (head, _, _) = Self::metrics(scale);
        if y < head {
            let b = Self::buttons(w, scale);
            let inside = |r: (f32, f32, f32, f32)| x >= r.0 && x < r.2 && y >= r.1 && y < r.3;
            return if inside(Self::review_button(w, scale)) {
                Some(MeasureAction::Review)
            } else if inside(b[0]) {
                Some(MeasureAction::Scope(false))
            } else if inside(b[1]) {
                Some(MeasureAction::Scope(true))
            } else if inside(b[2]) {
                Some(MeasureAction::Export)
            } else {
                None
            };
        }
        let (i, ry) = self.row_at(rows, y, scale)?;
        match &rows[i] {
            Row::Item { idx, .. } if x >= w - 30.0 * scale => Some(MeasureAction::Edit(*idx, ry)),
            Row::Item { idx, .. } => Some(MeasureAction::Go(*idx)),
            _ => None,
        }
    }

    /// Dibuja el panel ocupando las columnas [x0, x0 + ancho) de `cv`.
    /// `mouse` es la posición del ratón relativa al panel, si está encima.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        cv: &mut Canvas,
        x0: i32,
        rows: &[Row],
        count: usize,
        scales: &ScaleLine,
        mouse: Option<(f32, f32)>,
        scale: f32,
    ) {
        let pw = self.width(scale) as i32;
        let h = cv.h as i32;
        let (head, row, size) = Self::metrics(scale);
        cv.fill(x0, 0, x0 + pw, h, BG);
        cv.fill(x0, 0, x0 + (1.0 * scale).max(1.0) as i32, h, EDGE);
        let pad = 14.0 * scale;
        let fx = x0 as f32;
        let right = fx + pw as f32 - pad;
        let hover = mouse.and_then(|(_, my)| self.row_at(rows, my, scale)).map(|(i, _)| i);
        let over_edit = mouse.is_some_and(|(mx, _)| mx >= pw as f32 - 30.0 * scale);

        let mut ry = head - self.scroll;
        for (i, r) in rows.iter().enumerate() {
            let rh = Self::row_h(r, row);
            if ry + rh <= head {
                ry += rh;
                continue;
            }
            if ry > h as f32 {
                break;
            }
            match r {
                Row::Group { name, color, count, totals } => {
                    cv.fill(x0 + 1, (ry + 4.0 * scale) as i32, x0 + pw, (ry + rh) as i32, 0x26282C);
                    let sw = 10.0 * scale;
                    let sy = ry + 4.0 * scale + row * 0.5 - sw / 2.0 + 2.0 * scale;
                    cv.fill((fx + pad) as i32, sy as i32, (fx + pad + sw) as i32, (sy + sw) as i32, *color);
                    let tx = fx + pad + sw + 8.0 * scale;
                    let base = ry + 4.0 * scale + row * 0.5 + size * 0.36 + 2.0 * scale;
                    let n = format!("{count}");
                    if let Some(t) = self.text.as_mut() {
                        let nw = t.width(&n, 12.0 * scale);
                        t.draw(cv, right - nw, base, &n, 12.0 * scale, DIM);
                        let tot = t.fit(totals, 12.5 * scale, right - tx);
                        t.draw(cv, tx, base + row * 0.8, &tot, 12.5 * scale, 0xB8D0F0);
                    }
                    if let Some(b) = self.bold.as_mut() {
                        let nm = b.fit(name, size, right - tx - 30.0 * scale);
                        b.draw(cv, tx, base, &nm, size, TEXT);
                    }
                }
                Row::Item { title, value, color, trust, .. } => {
                    if hover == Some(i) {
                        cv.fill(x0 + 1, ry as i32, x0 + pw, (ry + rh) as i32, HOVER);
                    }
                    let d = 6.0 * scale;
                    let (dx, dy) = (fx + pad + 2.0 * scale, ry + rh / 2.0 - d / 2.0);
                    cv.fill(dx as i32, dy as i32, (dx + d) as i32, (dy + d) as i32, *color);
                    let base = ry + rh / 2.0 + size * 0.36;
                    let edit_x = fx + pw as f32 - 30.0 * scale;
                    if let Some(t) = self.text.as_mut() {
                        let vw = t.width(value, size);
                        let vc = match trust {
                            Trust::None => 0xE5574A,
                            Trust::Detected => 0xE8A93C,
                            _ => TEXT,
                        };
                        t.draw(cv, edit_x - vw, base, value, size, vc);
                        let tx = dx + d + 10.0 * scale;
                        let tt = t.fit(title, size, edit_x - vw - tx - 10.0 * scale);
                        t.draw(cv, tx, base, &tt, size, 0xC8CACE);
                    }
                    // «···»: opciones (nombre y grupo).
                    let c = if hover == Some(i) && over_edit { TEXT } else { DIM };
                    let k = (2.0 * scale).max(1.5);
                    for j in 0..3 {
                        let cx = edit_x + 9.0 * scale + j as f32 * 5.0 * scale;
                        let cy = ry + rh / 2.0;
                        cv.fill((cx - k / 2.0) as i32, (cy - k / 2.0) as i32, (cx + k / 2.0).ceil() as i32, (cy + k / 2.0).ceil() as i32, c);
                    }
                }
                Row::Total { totals } => {
                    cv.fill(x0 + 1, (ry + 6.0 * scale) as i32, x0 + pw, (ry + 6.0 * scale + 1.0) as i32, 0x44474D);
                    let base = ry + 6.0 * scale + row * 0.5 + size * 0.36;
                    if let Some(b) = self.bold.as_mut() {
                        b.draw(cv, fx + pad, base, "Total", size, TEXT);
                    }
                    if let Some(t) = self.text.as_mut() {
                        let tot = t.fit(totals, 12.5 * scale, right - fx - pad);
                        t.draw(cv, fx + pad, base + row * 0.8, &tot, 12.5 * scale, 0xB8D0F0);
                    }
                }
                Row::Warning(msg) => {
                    cv.fill(x0 + 1, ry as i32, x0 + pw, (ry + rh) as i32, 0x3A3222);
                    if let Some(t) = self.text.as_mut() {
                        let m = t.fit(msg, 12.5 * scale, right - fx - pad);
                        t.draw(cv, fx + pad, ry + rh / 2.0 + 12.5 * scale * 0.36, &m, 12.5 * scale, 0xE8A93C);
                    }
                }
                Row::Empty(msg) => {
                    if let Some(t) = self.text.as_mut() {
                        t.draw(cv, fx + pad, ry + rh / 2.0 + size * 0.36 + 8.0 * scale, msg, size, DIM);
                    }
                }
            }
            ry += rh;
        }

        // Barra de desplazamiento.
        let content: f32 = rows.iter().map(|r| Self::row_h(r, row)).sum();
        let view = h as f32 - head;
        if content > view {
            let bh = (view * view / content).max(24.0 * scale);
            let by = head + (view - bh) * self.scroll / (content - view);
            let bw = 4.0 * scale;
            cv.fill(x0 + pw - (bw + 3.0 * scale) as i32, by as i32, x0 + pw - (3.0 * scale) as i32, (by + bh) as i32, 0x55585E);
        }

        // Cabecera (encima de la lista).
        cv.fill(x0 + 1, 0, x0 + pw, head as i32, BG);
        cv.fill(x0 + 1, head as i32 - 1, x0 + pw, head as i32, EDGE);
        if let Some(b) = self.bold.as_mut() {
            b.draw(cv, fx + pad, 26.0 * scale, "Medidas", 15.0 * scale, TEXT);
        }
        if let Some(t) = self.text.as_mut() {
            let info = match count {
                1 => "1 medida".to_string(),
                n => format!("{n} medidas"),
            };
            let iw = t.width(&info, 12.0 * scale);
            t.draw(cv, right - iw, 26.0 * scale, &info, 12.0 * scale, DIM);
            let bs = Self::buttons(pw as f32, scale);
            let labels = ["Todo el documento", "Esta hoja", "Exportar a Excel (CSV)"];
            for (k, (b, label)) in bs.iter().zip(labels).enumerate() {
                let on = (k == 0 && !self.only_page) || (k == 1 && self.only_page);
                let over = mouse.is_some_and(|(mx, my)| mx >= b.0 && mx < b.2 && my >= b.1 && my < b.3);
                let bg = if on { ACTIVE } else if over { 0x4A4E55 } else { BUTTON };
                cv.fill((fx + b.0) as i32, b.1 as i32, (fx + b.2) as i32, b.3 as i32, bg);
                let ls = 12.5 * scale;
                let lw = t.width(label, ls);
                let col = if on { 0x9CC2FF } else { TEXT };
                t.draw(cv, fx + (b.0 + b.2 - lw) / 2.0, (b.1 + b.3) / 2.0 + ls * 0.36, label, ls, col);
            }
            // Escalas del documento y «Revisar ›».
            let rb = Self::review_button(pw as f32, scale);
            let ls = 12.0 * scale;
            let line = t.fit(&scales.text, ls, pw as f32 - 2.0 * pad - 14.0 * scale);
            let ly = 112.0 * scale;
            cv.fill((fx + pad) as i32, (ly - 7.0 * scale) as i32, (fx + pad + 8.0 * scale) as i32, (ly + 1.0 * scale) as i32, scales.color);
            t.draw(cv, fx + pad + 14.0 * scale, ly, &line, ls, 0xC8CACE);
            if scales.review {
                let over = mouse.is_some_and(|(mx, my)| mx >= rb.0 && mx < rb.2 && my >= rb.1 && my < rb.3);
                cv.fill((fx + rb.0) as i32, rb.1 as i32, (fx + rb.2) as i32, rb.3 as i32, if over { 0xF2C068 } else { 0xE8A93C });
                let label = "Revisar las hojas con la escala sin confirmar ›";
                let lw = t.width(label, ls);
                t.draw(cv, fx + (rb.0 + rb.2 - lw) / 2.0, (rb.1 + rb.3) / 2.0 + ls * 0.36, label, ls, 0x1A1A1A);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use motor::medidas::Kind;
    use motor::ObjRef;

    fn m(kind: Kind, group: &str, name: &str, value: f64, unit: &str, label: &str) -> Measure {
        Measure {
            id: ObjRef { num: 1, gen: 0 },
            kind,
            points: vec![],
            value,
            unit: unit.into(),
            label: label.into(),
            group: group.into(),
            name: name.into(),
            color: [1.0, 0.0, 0.0],
            ratio: "1:100".into(),
            rect: [0.0; 4],
            ours: true,
            number: if kind == Kind::Count { 1 } else { 0 },
            trust: if name == "?" { Trust::Detected } else { Trust::Verified },
        }
    }

    #[test]
    fn filas_agrupadas_con_totales() {
        let ms = vec![
            (0, m(Kind::Area, "Solados", "Salón", 10.0, "m²", "10,00 m²")),
            (1, m(Kind::Distance, "", "", 2.5, "m", "2,50 m")),
            (1, m(Kind::Area, "Solados", "", 4.5, "m²", "4,50 m²")),
            (1, m(Kind::Count, "Puertas", "", 1.0, "ud", "")),
            (2, m(Kind::Count, "Puertas", "", 1.0, "ud", "")),
        ];
        let rows = build_rows(&ms, None);
        let groups: Vec<(&str, &str)> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Group { name, totals, .. } => Some((name.as_str(), totals.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(groups, [("Puertas", "2 ud"), ("Solados", "14,50 m²"), ("Sin grupo", "2,50 m")]);
        assert!(matches!(&rows[1], Row::Item { idx: 3, title, value, .. } if title == "H2 · Puertas nº 1" && value == "1 ud"));
        assert!(matches!(&rows[4], Row::Item { title, .. } if title == "H1 · Salón"));
        assert_eq!(rows.last(), Some(&Row::Total { totals: "14,50 m² · 2,50 m · 2 ud".into() }));
        // Solo la hoja 2.
        let rows = build_rows(&ms, Some(1));
        assert_eq!(rows.iter().filter(|r| matches!(r, Row::Item { .. })).count(), 3);
        assert!(matches!(&rows[rows.len() - 1], Row::Total { totals } if totals == "4,50 m² · 2,50 m · 1 ud"));
        assert!(matches!(build_rows(&ms, Some(7))[0], Row::Empty(_)));
        // Medidas con la escala sin confirmar: aviso arriba.
        let ms2 = vec![(0, m(Kind::Distance, "", "?", 2.5, "m", "2,50 m"))];
        assert_eq!(build_rows(&ms2, None)[0], Row::Warning("1 medida con escala sin confirmar (en ámbar)".into()));
    }

    #[test]
    fn clic_en_la_lista() {
        let ms = vec![(0, m(Kind::Distance, "", "", 2.5, "m", "2,50 m"))];
        let rows = build_rows(&ms, None);
        let p = MeasurePanel::new();
        let s = 1.0;
        let (head, row, _) = MeasurePanel::metrics(s);
        // Debajo de la cabecera del grupo, la medida.
        let y = head + row * 1.9 + row / 2.0;
        assert_eq!(p.click(50.0, y, &rows, 340.0, s), Some(MeasureAction::Go(0)));
        assert_eq!(p.click(330.0, y, &rows, 340.0, s), Some(MeasureAction::Edit(0, head + row * 1.9)));
        assert_eq!(p.click(300.0, 80.0, &rows, 340.0, s), Some(MeasureAction::Export));
        assert_eq!(p.click(250.0, 50.0, &rows, 340.0, s), Some(MeasureAction::Scope(true)));
        assert_eq!(p.click(300.0, 135.0, &rows, 340.0, s), Some(MeasureAction::Review));
    }
}
