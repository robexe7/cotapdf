use std::fmt;

use crate::object::ObjRef;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// Error de sintaxis en el fichero PDF.
    Syntax(String),
    /// Se pidió un objeto que no existe o no se pudo cargar.
    MissingObject(ObjRef),
    /// El objeto existe pero no es del tipo esperado.
    Invalid(String),
    /// Funcionalidad del formato PDF todavía no implementada.
    Unsupported(String),
    /// El PDF está protegido y la contraseña dada no sirve (o no se dio).
    Password,
    PageOutOfRange {
        index: usize,
        count: usize,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn syntax(msg: impl Into<String>) -> Self {
        Error::Syntax(msg.into())
    }
    pub fn invalid(msg: impl Into<String>) -> Self {
        Error::Invalid(msg.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "error de E/S: {e}"),
            Error::Syntax(m) => write!(f, "error de sintaxis PDF: {m}"),
            Error::MissingObject(r) => write!(f, "objeto {} {} no encontrado", r.num, r.generation),
            Error::Invalid(m) => write!(f, "PDF inválido: {m}"),
            Error::Unsupported(m) => write!(f, "no soportado todavía: {m}"),
            Error::Password => write!(f, "el PDF está protegido con contraseña"),
            Error::PageOutOfRange { index, count } => {
                write!(
                    f,
                    "página {} fuera de rango (el documento tiene {count})",
                    index + 1
                )
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}
