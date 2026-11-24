//! Texto que se está escribiendo, con su cursor: moverse con las flechas
//! (letra a letra o palabra a palabra), Inicio/Fin, arriba/abajo en textos
//! de varias líneas, borrar a los dos lados y escribir en medio.

/// Texto en edición y posición del cursor (índice en bytes, siempre en el
/// límite de una letra).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextEdit {
    text: String,
    cursor: usize,
}

impl TextEdit {
    /// Con el cursor al final.
    pub fn new(s: impl Into<String>) -> TextEdit {
        let text = s.into();
        let cursor = text.len();
        TextEdit { text, cursor }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Pone el cursor en `i` (ajustado al límite de letra más cercano por la izquierda).
    pub fn set_cursor(&mut self, i: usize) {
        let mut i = i.min(self.text.len());
        while !self.text.is_char_boundary(i) {
            i -= 1;
        }
        self.cursor = i;
    }

    /// Escribe en el cursor.
    pub fn insert(&mut self, s: &str) {
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
    }

    fn prev(&self, i: usize) -> usize {
        self.text[..i].char_indices().next_back().map(|(p, _)| p).unwrap_or(0)
    }

    fn next(&self, i: usize) -> usize {
        self.text[i..].chars().next().map(|c| i + c.len_utf8()).unwrap_or(i)
    }

    /// Inicio de la palabra anterior (salta los espacios y luego la palabra).
    fn word_left(&self, mut i: usize) -> usize {
        while i > 0 && !is_word(self.text[..i].chars().next_back().unwrap()) {
            i = self.prev(i);
        }
        while i > 0 && is_word(self.text[..i].chars().next_back().unwrap()) {
            i = self.prev(i);
        }
        i
    }

    /// Final de la palabra siguiente.
    fn word_right(&self, mut i: usize) -> usize {
        let n = self.text.len();
        while i < n && !is_word(self.text[i..].chars().next().unwrap()) {
            i = self.next(i);
        }
        while i < n && is_word(self.text[i..].chars().next().unwrap()) {
            i = self.next(i);
        }
        i
    }

    pub fn left(&mut self, word: bool) {
        self.cursor = if word { self.word_left(self.cursor) } else { self.prev(self.cursor) };
    }

    pub fn right(&mut self, word: bool) {
        self.cursor = if word { self.word_right(self.cursor) } else { self.next(self.cursor) };
    }

    /// Borra lo que hay antes del cursor (una letra o una palabra).
    pub fn backspace(&mut self, word: bool) {
        let from = if word { self.word_left(self.cursor) } else { self.prev(self.cursor) };
        self.text.replace_range(from..self.cursor, "");
        self.cursor = from;
    }

    /// Borra lo que hay después del cursor (Supr).
    pub fn delete(&mut self, word: bool) {
        let to = if word { self.word_right(self.cursor) } else { self.next(self.cursor) };
        self.text.replace_range(self.cursor..to, "");
    }

    fn line_start(&self, i: usize) -> usize {
        self.text[..i].rfind('\n').map(|p| p + 1).unwrap_or(0)
    }

    fn line_end(&self, i: usize) -> usize {
        self.text[i..].find('\n').map(|p| i + p).unwrap_or(self.text.len())
    }

    /// Inicio de la línea.
    pub fn home(&mut self) {
        self.cursor = self.line_start(self.cursor);
    }

    /// Final de la línea.
    pub fn end(&mut self) {
        self.cursor = self.line_end(self.cursor);
    }

    /// Columna (en letras) del cursor dentro de su línea.
    fn column(&self) -> usize {
        self.text[self.line_start(self.cursor)..self.cursor].chars().count()
    }

    /// Lleva el cursor a la columna `col` de la línea que empieza en `start`.
    fn to_column(&mut self, start: usize, col: usize) {
        let end = self.line_end(start);
        self.cursor = self.text[start..end].char_indices().nth(col).map(|(p, _)| start + p).unwrap_or(end);
    }

    /// Línea de arriba (misma columna). false si ya está en la primera.
    pub fn up(&mut self) -> bool {
        let start = self.line_start(self.cursor);
        if start == 0 {
            return false;
        }
        let col = self.column();
        let prev_start = self.line_start(start - 1);
        self.to_column(prev_start, col);
        true
    }

    /// Línea de abajo (misma columna). false si ya está en la última.
    pub fn down(&mut self) -> bool {
        let end = self.line_end(self.cursor);
        if end >= self.text.len() {
            return false;
        }
        let col = self.column();
        self.to_column(end + 1, col);
        true
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escribir_en_medio_y_borrar_a_los_dos_lados() {
        let mut t = TextEdit::new("Hola mundo");
        assert_eq!(t.cursor(), 10);
        for _ in 0..5 {
            t.left(false);
        }
        t.insert("gran ");
        assert_eq!(t.text(), "Hola gran mundo");
        t.backspace(false);
        assert_eq!(t.text(), "Hola granmundo");
        t.delete(false);
        assert_eq!(t.text(), "Hola granundo");
        t.home();
        t.delete(false);
        assert_eq!(t.text(), "ola granundo");
        t.end();
        t.insert("!");
        assert_eq!(t.text(), "ola granundo!");
    }

    #[test]
    fn acentos_y_enes_no_se_parten() {
        let mut t = TextEdit::new("Año más");
        t.home();
        t.right(false);
        t.right(false); // tras "Añ"
        t.backspace(false);
        assert_eq!(t.text(), "Ao más");
        t.insert("ñ");
        assert_eq!(t.text(), "Año más");
        // La "ñ" ocupa los bytes 1 y 2: el 2 cae a mitad y se ajusta al 1.
        t.set_cursor(2);
        assert_eq!(t.cursor(), 1);
        t.end();
        t.backspace(false);
        t.backspace(false);
        assert_eq!(t.text(), "Año m");
    }

    #[test]
    fn palabra_a_palabra() {
        let mut t = TextEdit::new("uno dos  tres");
        t.left(true);
        assert_eq!(&t.text()[t.cursor()..], "tres");
        t.left(true);
        assert_eq!(&t.text()[t.cursor()..], "dos  tres");
        t.right(true);
        assert_eq!(&t.text()[t.cursor()..], "  tres");
        t.backspace(true);
        assert_eq!(t.text(), "uno   tres");
        t.home();
        t.delete(true);
        assert_eq!(t.text(), "   tres");
    }

    #[test]
    fn varias_lineas_arriba_abajo() {
        let mut t = TextEdit::new("primera\nsegunda línea\nter");
        // Al final de "ter" (columna 3) → arriba: columna 3 de "segunda".
        assert!(t.up());
        assert_eq!(&t.text()[t.cursor()..t.cursor() + 4], "unda");
        assert!(t.up());
        assert_eq!(&t.text()[t.cursor()..t.cursor() + 4], "mera");
        assert!(!t.up());
        t.end();
        assert!(t.down());
        // Columna 7 de "segunda línea" → tras "segunda".
        assert!(t.text()[t.cursor()..].starts_with(" línea"));
        assert!(t.down()); // "ter" es más corta: al final
        assert_eq!(t.cursor(), t.text().len());
        assert!(!t.down());
    }
}
