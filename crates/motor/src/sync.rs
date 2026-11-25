//! Bloqueos que no se "envenenan": si un hilo falla mientras tiene cogido un
//! bloqueo, Rust lo marca como envenenado y cualquier `lock().unwrap()`
//! posterior falla también, arrastrando a todo el programa. Aquí se recupera
//! el contenido (las cachés siguen siendo válidas: como mucho les falta lo que
//! se estaba añadiendo).

use std::sync::{Mutex, MutexGuard};

pub trait LockExt<T> {
    /// Coge el bloqueo aunque otro hilo haya fallado con él cogido.
    fn lk(&self) -> MutexGuard<'_, T>;
}

impl<T> LockExt<T> for Mutex<T> {
    fn lk(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Ejecuta `f`; si falla por dentro (un error de programación con un PDF
/// raro), devuelve None en vez de tumbar el programa. El fallo queda anotado
/// por el gancho de errores del programa (si lo hay).
pub fn guard<T>(f: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok()
}

/// Mensaje de un fallo capturado con `catch_unwind`.
pub fn panic_message(p: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "fallo interno".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn un_hilo_que_falla_no_envenena_el_bloqueo() {
        let m = Arc::new(Mutex::new(vec![1, 2]));
        let m2 = m.clone();
        let r = std::thread::spawn(move || {
            let mut g = m2.lock().unwrap();
            g.push(3);
            panic!("fallo con el bloqueo cogido");
        })
        .join();
        assert!(r.is_err());
        assert!(m.lock().is_err(), "el bloqueo de Rust queda envenenado");
        assert_eq!(*m.lk(), vec![1, 2, 3], "pero con lk() se sigue usando");
    }
}
