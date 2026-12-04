//! Guardado en segundo plano para el autoguardado de `movil`.
//!
//! Un único hilo dedicado ejecuta `visor_core::guardar::guardar` fuera del hilo
//! de interfaz para que escribir un PDF grande no congele el lápiz ni el scroll.
//! Si llegan varias peticiones mientras hay una escritura en curso, se conserva
//! únicamente la instantánea más reciente (último gana). Al cerrar, pausar o
//! compartir, `wait_idle()` sincroniza antes de cualquier escritura síncrona,
//! evitando colisiones sobre el fichero temporal `.guardando`.

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

pub(crate) struct SaveJob {
    pub path: PathBuf,
    pub rev: u64,
    pub data: Vec<u8>,
    pub backup_dir: Option<PathBuf>,
}

pub(crate) struct SaveDone {
    pub path: PathBuf,
    pub rev: u64,
    pub result: Result<Option<PathBuf>, String>,
}

#[derive(Default)]
struct State {
    pending: Option<SaveJob>,
    busy: bool,
    done: Vec<SaveDone>,
    stop: bool,
}

pub(crate) struct BgSaver {
    shared: Arc<(Mutex<State>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl BgSaver {
    pub(crate) fn new() -> Self {
        Self {
            shared: Arc::new((Mutex::new(State::default()), Condvar::new())),
            worker: None,
        }
    }

    fn ensure_worker(&mut self) {
        if self.worker.is_some() {
            return;
        }
        let shared = Arc::clone(&self.shared);
        let handle = std::thread::Builder::new()
            .name("cota-autosave".into())
            .spawn(move || {
                let (lock, cvar) = &*shared;
                loop {
                    let job = {
                        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(j) = st.pending.take() {
                                st.busy = true;
                                break j;
                            }
                            if st.stop {
                                return;
                            }
                            st = cvar.wait(st).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    let result = visor_core::guardar::guardar(
                        &job.path,
                        &job.data,
                        job.backup_dir.as_deref(),
                    )
                    .map(|g| g.copia)
                    .map_err(|e| format!("No se pudo guardar: {e}"));
                    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                    st.done.push(SaveDone {
                        path: job.path,
                        rev: job.rev,
                        result,
                    });
                    st.busy = false;
                    cvar.notify_all();
                }
            })
            .ok();
        self.worker = handle;
    }

    /// Encola un guardado en segundo plano (si ya había uno pendiente, lo sustituye).
    /// Devuelve `false` si no se pudo crear el hilo (el llamador puede guardar en síncrono).
    pub(crate) fn enqueue(&mut self, job: SaveJob) -> bool {
        self.ensure_worker();
        if self.worker.is_none() {
            return false;
        }
        let (lock, cvar) = &*self.shared;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.pending = Some(job);
        cvar.notify_all();
        true
    }

    /// Hay una escritura en curso o pendiente.
    pub(crate) fn is_active(&self) -> bool {
        let (lock, _) = &*self.shared;
        let st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.busy || st.pending.is_some()
    }

    /// Recoge resultados completados sin bloquear el hilo de interfaz.
    pub(crate) fn poll(&self) -> Vec<SaveDone> {
        let (lock, _) = &*self.shared;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut st.done)
    }

    /// Espera a que terminen todas las escrituras en curso o pendientes y recoge sus resultados.
    pub(crate) fn wait_idle(&self) -> Vec<SaveDone> {
        let (lock, cvar) = &*self.shared;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        while st.busy || st.pending.is_some() {
            st = cvar.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        std::mem::take(&mut st.done)
    }
}

impl Drop for BgSaver {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.shared;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.stop = true;
            cvar.notify_all();
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}
