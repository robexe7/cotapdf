//! Construye objetos PDF a partir de tokens.

use memchr::memmem;

use crate::error::{Error, Result};
use crate::lexer::{is_whitespace, Lexer, Token};
use crate::object::{Dict, ObjRef, Object, Stream, StreamData};

/// Límite de anidamiento para protegerse de PDFs maliciosos.
const MAX_DEPTH: usize = 256;

pub struct Parser<'a> {
    pub lex: Lexer<'a>,
}

impl<'a> Parser<'a> {
    pub fn new(data: &'a [u8], pos: usize) -> Self {
        Parser {
            lex: Lexer::at(data, pos),
        }
    }

    pub fn parse_object(&mut self) -> Result<Object> {
        let tok = self
            .lex
            .next()?
            .ok_or_else(|| Error::syntax("fin de datos inesperado"))?;
        self.from_token(tok, 0)
    }

    /// Convierte un token ya leído en objeto (leyendo más tokens si hace falta).
    pub fn from_token(&mut self, tok: Token<'a>, depth: usize) -> Result<Object> {
        if depth > MAX_DEPTH {
            return Err(Error::syntax("anidamiento demasiado profundo"));
        }
        Ok(match tok {
            Token::Int(n) => {
                // ¿Es una referencia "num gen R"?
                if n >= 0 && n <= u32::MAX as i64 {
                    let save = self.lex.pos();
                    if let Ok(Some(Token::Int(g))) = self.lex.next() {
                        if (0..=u16::MAX as i64).contains(&g) {
                            if let Ok(Some(Token::Keyword(k))) = self.lex.next() {
                                if k == b"R" {
                                    return Ok(Object::Ref(ObjRef::new(n as u32, g as u16)));
                                }
                            }
                        }
                    }
                    self.lex.set_pos(save);
                }
                Object::Int(n)
            }
            Token::Real(r) => Object::Real(r),
            Token::Name(n) => Object::Name(n),
            Token::String(s) => Object::String(s),
            Token::ArrayStart => {
                let mut v = Vec::new();
                loop {
                    match self.lex.next()? {
                        None | Some(Token::ArrayEnd) => break,
                        Some(t) => v.push(self.from_token(t, depth + 1)?),
                    }
                }
                Object::Array(v)
            }
            Token::DictStart => Object::Dict(self.dict_body(depth)?),
            Token::Keyword(k) => match k {
                b"true" => Object::Bool(true),
                b"false" => Object::Bool(false),
                b"null" => Object::Null,
                _ => {
                    return Err(Error::syntax(format!(
                        "palabra clave inesperada '{}'",
                        String::from_utf8_lossy(k)
                    )))
                }
            },
            Token::ArrayEnd | Token::DictEnd | Token::BraceOpen | Token::BraceClose => {
                return Err(Error::syntax("delimitador inesperado"))
            }
        })
    }

    /// Lee el contenido de un diccionario (tras `<<`) hasta `>>`.
    fn dict_body(&mut self, depth: usize) -> Result<Dict> {
        let mut d = Dict::new();
        loop {
            match self.lex.next()? {
                None | Some(Token::DictEnd) => break,
                Some(Token::Name(key)) => {
                    let tok = self
                        .lex
                        .next()?
                        .ok_or_else(|| Error::syntax("diccionario sin terminar"))?;
                    if matches!(tok, Token::DictEnd) {
                        d.insert(key, Object::Null);
                        break;
                    }
                    let v = self.from_token(tok, depth + 1)?;
                    d.insert(key, v);
                }
                // Basura entre claves: se ignora (muchos PDFs reales la tienen).
                Some(_) => continue,
            }
        }
        Ok(d)
    }

    /// Lee `num gen obj ... endobj`. `resolve_len` resuelve un `/Length` indirecto.
    pub fn parse_indirect(
        &mut self,
        mut resolve_len: impl FnMut(ObjRef) -> Option<i64>,
    ) -> Result<(ObjRef, Object)> {
        let num = match self.lex.next()? {
            Some(Token::Int(n)) if (0..=u32::MAX as i64).contains(&n) => n as u32,
            _ => return Err(Error::syntax("se esperaba número de objeto")),
        };
        let generation = match self.lex.next()? {
            Some(Token::Int(g)) if (0..=u16::MAX as i64).contains(&g) => g as u16,
            _ => return Err(Error::syntax("se esperaba generación de objeto")),
        };
        match self.lex.next()? {
            Some(Token::Keyword(k)) if k == b"obj" => {}
            _ => return Err(Error::syntax("se esperaba 'obj'")),
        }
        let id = ObjRef::new(num, generation);

        let tok = self
            .lex
            .next()?
            .ok_or_else(|| Error::syntax("objeto vacío al final del fichero"))?;
        if let Token::Keyword(k) = tok {
            if k == b"endobj" {
                return Ok((id, Object::Null));
            }
        }
        let obj = self.from_token(tok, 0)?;

        match obj {
            Object::Dict(dict) => {
                let save = self.lex.pos();
                if let Ok(Some(Token::Keyword(k))) = self.lex.next() {
                    if k == b"stream" {
                        let s = self.stream_body(dict, &mut resolve_len)?;
                        return Ok((id, Object::Stream(s)));
                    }
                }
                self.lex.set_pos(save);
                Ok((id, Object::Dict(dict)))
            }
            other => Ok((id, other)),
        }
    }

    fn stream_body(
        &mut self,
        dict: Dict,
        resolve_len: &mut impl FnMut(ObjRef) -> Option<i64>,
    ) -> Result<Stream> {
        let data = self.lex.data();
        let mut pos = self.lex.pos();
        // Tras "stream" va CRLF o LF (algunos PDFs rotos usan solo CR).
        if data.get(pos) == Some(&b'\r') {
            pos += 1;
            if data.get(pos) == Some(&b'\n') {
                pos += 1;
            }
        } else if data.get(pos) == Some(&b'\n') {
            pos += 1;
        }
        let start = pos;

        let declared = match dict.get(b"Length") {
            Some(Object::Int(n)) => Some(*n),
            Some(Object::Ref(r)) => resolve_len(*r),
            _ => None,
        };
        let len = match declared {
            Some(n) if n >= 0 && endstream_at(data, start.saturating_add(n as usize)) => n as usize,
            // /Length ausente o incorrecto: buscamos "endstream".
            _ => find_endstream(data, start)?,
        };
        self.lex.set_pos(start + len);
        let save = self.lex.pos();
        match self.lex.next() {
            Ok(Some(Token::Keyword(k))) if k == b"endstream" => {}
            _ => self.lex.set_pos(save),
        }
        Ok(Stream {
            dict,
            data: StreamData::File { start, len },
            owner: None,
        })
    }
}

fn endstream_at(data: &[u8], end: usize) -> bool {
    if end > data.len() {
        return false;
    }
    let mut p = end;
    while p < data.len() && is_whitespace(data[p]) {
        p += 1;
    }
    data[p..].starts_with(b"endstream")
}

fn find_endstream(data: &[u8], start: usize) -> Result<usize> {
    let hay = data
        .get(start..)
        .ok_or_else(|| Error::syntax("stream fuera del fichero"))?;
    let rel =
        memmem::find(hay, b"endstream").ok_or_else(|| Error::syntax("stream sin 'endstream'"))?;
    let mut end = start + rel;
    if end > start && data[end - 1] == b'\n' {
        end -= 1;
        if end > start && data[end - 1] == b'\r' {
            end -= 1;
        }
    } else if end > start && data[end - 1] == b'\r' {
        end -= 1;
    }
    Ok(end - start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diccionario_con_referencias() {
        let src = b"<< /Type /Page /Parent 3 0 R /MediaBox [0 0 612.5 792] /N null >>";
        let o = Parser::new(src, 0).parse_object().unwrap();
        let d = o.as_dict().unwrap();
        assert_eq!(d.get_name(b"Type"), Some(&b"Page"[..]));
        assert_eq!(d.get(b"Parent"), Some(&Object::Ref(ObjRef::new(3, 0))));
        let mb = d.get(b"MediaBox").unwrap().as_array().unwrap();
        assert_eq!(mb[2], Object::Real(612.5));
        assert_eq!(d.get(b"N"), Some(&Object::Null));
    }

    #[test]
    fn enteros_que_no_son_referencias() {
        let o = Parser::new(b"[1 2 3 0 R 4]", 0).parse_object().unwrap();
        assert_eq!(
            o,
            Object::Array(vec![
                Object::Int(1),
                Object::Int(2),
                Object::Ref(ObjRef::new(3, 0)),
                Object::Int(4)
            ])
        );
    }

    #[test]
    fn stream_con_length_incorrecto() {
        let src = b"7 0 obj\n<< /Length 999 >>\nstream\nHOLA\nendstream\nendobj";
        let (id, o) = Parser::new(src, 0).parse_indirect(|_| None).unwrap();
        assert_eq!(id, ObjRef::new(7, 0));
        let s = o.as_stream().unwrap();
        assert_eq!(s.raw(src).unwrap(), b"HOLA");
    }

    #[test]
    fn stream_con_length_indirecto() {
        let src = b"7 0 obj\n<< /Length 8 0 R >>\nstream\r\nAB\r\nendstream\nendobj";
        let (_, o) = Parser::new(src, 0)
            .parse_indirect(|r| (r.num == 8).then_some(2))
            .unwrap();
        assert_eq!(o.as_stream().unwrap().raw(src).unwrap(), b"AB");
    }
}
