//! Lo propio de Android, hablando con la parte en Java (MainActivity):
//! abrir el selector de archivos para importar y recoger los PDF que llegan
//! (importados, «Abrir con» o «Compartir»), ya copiados a la biblioteca.

use std::path::{Path, PathBuf};

use jni::objects::{JObject, JString, JValue};
use jni::JNIEnv;
use winit::platform::android::activity::AndroidApp;

use crate::{FolderResult, Platform, PasswordResult, PinResult, OcrResult, SearchResult, TextResult};

pub struct AndroidPlatform {
    vm: jni::JavaVM,
    activity: jni::sys::jobject,
}

impl AndroidPlatform {
    pub fn new(app: &AndroidApp) -> Option<AndroidPlatform> {
        let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr() as *mut jni::sys::JavaVM) }.ok()?;
        Some(AndroidPlatform { vm, activity: app.activity_as_ptr() as jni::sys::jobject })
    }

    fn call<T>(&self, f: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<T>) -> Result<T, String> {
        let mut env = self.vm.attach_current_thread().map_err(|e| e.to_string())?;
        let activity = unsafe { JObject::from_raw(self.activity) };
        let r = f(&mut env, &activity);
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_describe();
            let _ = env.exception_clear();
        }
        r.map_err(|e| e.to_string())
    }

    fn string(&self, method: &str) -> Option<String> {
        self.call(|env, a| {
            let s = env.call_method(a, method, "()Ljava/lang/String;", &[])?.l()?;
            if s.is_null() {
                return Ok(None);
            }
            let s = JString::from(s);
            let out = String::from(env.get_string(&s)?);
            Ok(Some(out))
        })
        .unwrap_or_else(|e| {
            log::error!("{method}: {e}");
            None
        })
    }

    /// Queries Android's default JVM Locale language (e.g. "en", "es", "de").
    fn system_lang(&self) -> Option<visor_core::i18n::Lang> {
        let code = self
            .call(|env, _| {
                let locale = env
                    .call_static_method("java/util/Locale", "getDefault", "()Ljava/util/Locale;", &[])?
                    .l()?;
                if locale.is_null() {
                    return Ok(None);
                }
                let lang = env
                    .call_method(&locale, "getLanguage", "()Ljava/lang/String;", &[])?
                    .l()?;
                if lang.is_null() {
                    return Ok(None);
                }
                let s = JString::from(lang);
                Ok(Some(String::from(env.get_string(&s)?)))
            })
            .ok()
            .flatten()?;
        visor_core::i18n::Lang::from_code(&code)
    }
}

impl Platform for AndroidPlatform {
    fn import(&mut self, dest: &std::path::Path) -> Result<(), String> {
        let ruta = dest.to_string_lossy().into_owned();
        self.call(|env, a| {
            let js = env.new_string(&ruta)?;
            let j_obj = JObject::from(js);
            env.call_method(a, "importarEn", "(Ljava/lang/String;)V", &[JValue::Object(&j_obj)])
                .map(|_| ())
        })
    }

    fn import_folder(&mut self, dest: &std::path::Path) -> Result<(), String> {
        let ruta = dest.to_string_lossy().into_owned();
        self.call(|env, a| {
            let js = env.new_string(&ruta)?;
            let j_obj = JObject::from(js);
            env.call_method(a, "importarPastaEn", "(Ljava/lang/String;)V", &[JValue::Object(&j_obj)])
                .map(|_| ())
        })
    }

    fn take(&mut self) -> Option<Result<PathBuf, String>> {
        if let Some(e) = self.string("takeError") {
            return Some(Err(e));
        }
        self.string("takeOpened").map(|p| Ok(PathBuf::from(p)))
    }

    fn busy(&mut self) -> bool {
        self.call(|env, a| env.call_method(a, "busy", "()I", &[])?.i()).map(|n| n > 0).unwrap_or(false)
    }

    fn import_progress(&mut self) -> Option<(u32, u32)> {
        let total = self.call(|env, a| env.call_method(a, "importTotal", "()I", &[])?.i()).unwrap_or(0);
        if total <= 0 {
            return None;
        }
        let done = self.call(|env, a| env.call_method(a, "importDone", "()I", &[])?.i()).unwrap_or(0);
        Some((done.max(0) as u32, total as u32))
    }

    fn insets(&mut self) -> (i32, i32) {
        let top = self.call(|env, a| env.call_method(a, "topInset", "()I", &[])?.i()).unwrap_or(0);
        let bottom = self.call(|env, a| env.call_method(a, "bottomInset", "()I", &[])?.i()).unwrap_or(0);
        (top.max(0), bottom.max(0))
    }

    fn display_density(&mut self) -> Option<f64> {
        let d = self.call(|env, a| env.call_method(a, "displayDensity", "()F", &[])?.f()).ok()?;
        if d.is_finite() && d > 0.0 {
            Some(d as f64)
        } else {
            None
        }
    }

    fn edit_text(&mut self, initial: &str, allow_delete: bool) -> Result<(), String> {
        let initial = initial.to_string();
        self.call(|env, a| {
            let js = env.new_string(&initial)?;
            let j_obj = JObject::from(js);
            env.call_method(
                a,
                "editarTexto",
                "(Ljava/lang/String;Z)V",
                &[JValue::Object(&j_obj), JValue::Bool(if allow_delete { 1 } else { 0 })],
            )
            .map(|_| ())
        })
    }

    fn take_text(&mut self) -> Option<TextResult> {
        let raw = self.string("takeTextEvent")?;
        if let Some(rest) = raw.strip_prefix('S') {
            Some(TextResult::Submit(rest.to_string()))
        } else if raw == "D" {
            Some(TextResult::Delete)
        } else {
            Some(TextResult::Cancel)
        }
    }

    fn share(&mut self, path: &std::path::Path) -> Result<(), String> {
        let ruta = path.to_string_lossy().into_owned();
        self.call(|env, a| {
            let js = env.new_string(&ruta)?;
            let j_obj = JObject::from(js);
            env.call_method(a, "compartir", "(Ljava/lang/String;)V", &[JValue::Object(&j_obj)])
                .map(|_| ())
        })
    }

    fn save_to_original(&mut self, path: &std::path::Path) -> Result<bool, String> {
        let ruta = path.to_string_lossy().into_owned();
        let res = self.call(|env, a| {
            let js = env.new_string(&ruta)?;
            let j_obj = JObject::from(js);
            let out = env
                .call_method(
                    a,
                    "guardarEnOriginal",
                    "(Ljava/lang/String;)Ljava/lang/String;",
                    &[JValue::Object(&j_obj)],
                )?
                .l()?;
            if out.is_null() {
                return Ok(String::new());
            }
            let s = JString::from(out);
            Ok(String::from(env.get_string(&s)?))
        })?;
        if res == "OK" {
            Ok(true)
        } else if let Some(err) = res.strip_prefix("E:") {
            Err(err.to_string())
        } else {
            Ok(false)
        }
    }

    fn forget_original(&mut self, path: &std::path::Path) {
        let ruta = path.to_string_lossy().into_owned();
        let _ = self.call(|env, a| {
            let js = env.new_string(&ruta)?;
            let j_obj = JObject::from(js);
            env.call_method(a, "olvidarOriginal", "(Ljava/lang/String;)V", &[JValue::Object(&j_obj)])
                .map(|_| ())
        });
    }

    fn search(&mut self, initial: &str) -> Result<(), String> {
        let initial = initial.to_string();
        self.call(|env, a| {
            let js = env.new_string(&initial)?;
            let j_obj = JObject::from(js);
            env.call_method(a, "buscarTexto", "(Ljava/lang/String;)V", &[JValue::Object(&j_obj)])
                .map(|_| ())
        })
    }

    fn take_search(&mut self) -> Option<SearchResult> {
        let raw = self.string("takeSearchEvent")?;
        if let Some(rest) = raw.strip_prefix('Q') {
            Some(SearchResult::Query(rest.to_string()))
        } else if raw == "X" {
            Some(SearchResult::Clear)
        } else {
            Some(SearchResult::Cancel)
        }
    }

    fn create_folder(&mut self) -> Result<(), String> {
        self.call(|env, a| env.call_method(a, "nuevaCarpeta", "()V", &[]).map(|_| ()))
    }

    fn take_folder(&mut self) -> Option<FolderResult> {
        let raw = self.string("takeFolderEvent")?;
        if let Some(rest) = raw.strip_prefix('N') {
            Some(FolderResult::Create(rest.to_string()))
        } else {
            Some(FolderResult::Cancel)
        }
    }

    fn ask_password(&mut self, _path: &Path) -> Result<(), String> {
        self.call(|env, a| env.call_method(a, "pedirContrasena", "()V", &[]).map(|_| ()))
    }

    fn take_password(&mut self) -> Option<PasswordResult> {
        let raw = self.string("takePasswordEvent")?;
        if let Some(rest) = raw.strip_prefix('P') {
            Some(PasswordResult::Submit(rest.to_string()))
        } else {
            Some(PasswordResult::Cancel)
        }
    }

    fn ask_pin(&mut self, title: &str) -> Result<(), String> {
        let title = title.to_string();
        self.call(|env, a| {
            let js = env.new_string(&title)?;
            let j_obj = JObject::from(js);
            env.call_method(a, "pedirPin", "(Ljava/lang/String;)V", &[JValue::Object(&j_obj)])
                .map(|_| ())
        })
    }

    fn take_pin(&mut self) -> Option<PinResult> {
        let raw = self.string("takePinEvent")?;
        if let Some(rest) = raw.strip_prefix('P') {
            Some(PinResult::Submit(rest.to_string()))
        } else {
            Some(PinResult::Cancel)
        }
    }

    fn run_ocr(&mut self, rgba: &[u8], w: u32, h: u32) -> Result<(), String> {
        let rgba = rgba.to_vec();
        self.call(|env, a| {
            let arr = env.byte_array_from_slice(&rgba)?;
            let j_arr = JObject::from(arr);
            env.call_method(
                a,
                "reconocerTexto",
                "([BII)V",
                &[JValue::Object(&j_arr), JValue::Int(w as i32), JValue::Int(h as i32)],
            )
            .map(|_| ())
        })
    }

    fn take_ocr(&mut self) -> Option<OcrResult> {
        let raw = self.string("takeOcrEvent")?;
        if let Some(rest) = raw.strip_prefix('T') {
            Some(OcrResult::Done(rest.to_string()))
        } else if let Some(rest) = raw.strip_prefix('E') {
            Some(OcrResult::Error(rest.to_string()))
        } else {
            Some(OcrResult::Error("OCR: respuesta desconocida".into()))
        }
    }
}

// ----------------------------------------------------------------------
// Bucle de la app (sin winit: Android dice si cada toque es dedo o lápiz)
// ----------------------------------------------------------------------

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use winit::event::TouchPhase;
use winit::platform::android::activity::input::{InputEvent, KeyAction, Keycode, MotionAction, ToolType};
use winit::platform::android::activity::ndk::hardware_buffer_format::HardwareBufferFormat;
use winit::platform::android::activity::ndk::native_window::{NativeWindow, Rect as ARect};
use winit::platform::android::activity::{InputStatus, MainEvent, PollEvent};

use crate::{Action, Desktop, Screen};

pub fn main(app: AndroidApp) {
    let density_fallback = |app: &AndroidApp| app.config().density().map(|d| d as f64 / 160.0).unwrap_or(2.0);
    let mut platform: Box<dyn Platform> = match AndroidPlatform::new(&app) {
        Some(p) => {
            if let Some(lang) = p.system_lang() {
                visor_core::i18n::set_in_memory(lang);
            }
            Box::new(p)
        }
        None => Box::new(Desktop),
    };
    // `AConfiguration_getDensity()` (NDK) puede devolver un bucket mal
    // redondeado o ausente en algunos fabricantes (visto en MIUI/HyperOS en
    // ciertos modelos), lo que desajusta toda la interfaz dibujada a mano:
    // textos e iconos terminan superpuestos porque la escala no coincide con
    // los píxeles reales de la pantalla. `DisplayMetrics.density` de Java es
    // la fuente fiable, así que se prefiere siempre que esté disponible.
    let initial_density = platform.display_density().unwrap_or_else(|| density_fallback(&app));
    let mut screen = Screen::new(initial_density);
    if let Some(d) = app.internal_data_path() {
        screen.set_library(d.join("biblioteca"));
    }
    // Los mosaicos nuevos llegan desde otros hilos: despiertan el bucle.
    let waker = Arc::new(Mutex::new(app.create_waker()));
    let pending = Arc::new(AtomicBool::new(false));
    let make_notify = || -> Box<dyn Fn() + Send + Sync> {
        let (w, p) = (waker.clone(), pending.clone());
        Box::new(move || {
            p.store(true, Ordering::Release);
            if let Ok(w) = w.lock() {
                w.wake();
            }
        })
    };

    let mut window: Option<NativeWindow> = None;
    let mut size = (0usize, 0usize);
    let mut buf: Vec<u32> = Vec::new();
    let mut redraw = true;
    let mut next: Option<Instant> = None;
    let mut was_busy = false;
    let mut check_jni = true;
    let mut last_jni = Instant::now();
    let mut quit = false;
    while !quit {
        let timeout = if redraw && window.is_some() {
            Some(Duration::ZERO)
        } else {
            next.map(|t| t.saturating_duration_since(Instant::now()))
        };
        app.poll_events(timeout, |ev| match ev {
            PollEvent::Wake | PollEvent::Timeout => redraw = true,
            PollEvent::Main(m) => match m {
                MainEvent::InitWindow { .. } => {
                    window = app.native_window();
                    size = (0, 0);
                    screen.invalidate_frame();
                    redraw = true;
                    check_jni = true;
                }
                MainEvent::TerminateWindow { .. } => {
                    window = None;
                    screen.invalidate_frame();
                }
                MainEvent::ConfigChanged { .. } => {
                    let d = platform.display_density().unwrap_or_else(|| density_fallback(&app));
                    screen.set_scale(d);
                    redraw = true;
                    check_jni = true;
                }
                MainEvent::WindowResized { .. } | MainEvent::ContentRectChanged { .. } => {
                    screen.invalidate_frame();
                    redraw = true;
                    check_jni = true;
                }
                MainEvent::RedrawNeeded { .. } => {
                    screen.invalidate_frame();
                    redraw = true;
                }
                MainEvent::GainedFocus | MainEvent::Resume { .. } => {
                    screen.invalidate_frame();
                    redraw = true;
                    check_jni = true;
                }
                // Al salir de la app se guarda lo pintado (y se sincroniza con el archivo original SAF si existe).
                MainEvent::Pause | MainEvent::Stop | MainEvent::SaveState { .. } => {
                    if let Some(e) = screen.save() {
                        screen.set_message(e);
                    }
                    if let Some(sync_path) = screen.take_original_sync() {
                        let _ = platform.save_to_original(&sync_path);
                    }
                }
                MainEvent::Destroy => quit = true,
                _ => {}
            },
            _ => {}
        });

        // Toques, lápiz y teclas.
        let mut actions = Vec::new();
        if let Ok(mut it) = app.input_events_iter() {
            while it.next(|ev| input(ev, &mut screen, &mut actions, &mut redraw)) {}
        }
        for a in actions {
            match a {
                Action::Import(dir) => {
                    check_jni = true;
                    if let Err(e) = platform.import(&dir) {
                        screen.set_message(e);
                    }
                }
                Action::ImportFolder(dir) => {
                    check_jni = true;
                    if let Err(e) = platform.import_folder(&dir) {
                        screen.set_message(e);
                    }
                }
                Action::CreateFolder => {
                    check_jni = true;
                    if let Err(e) = platform.create_folder() {
                        screen.cancel_folder_input();
                        screen.set_message(e);
                    }
                }
                Action::Open(p) => {
                    screen.open(&p, make_notify());
                    if screen.is_asking_password() {
                        check_jni = true;
                        if let Err(e) = platform.ask_password(&p) {
                            screen.cancel_password_input();
                            screen.set_message(e);
                        }
                    }
                }
                Action::Remove(p) => {
                    let res = if p.is_dir() {
                        std::fs::remove_dir_all(&p)
                    } else {
                        std::fs::remove_file(&p)
                    };
                    if let Err(e) = res {
                        screen.set_message(format!("No se pudo quitar: {e}"));
                    } else {
                        platform.forget_original(&p);
                        screen.forget_page(&p);
                    }
                    screen.refresh_library();
                }
                Action::EditText { initial, allow_delete } => {
                    check_jni = true;
                    if let Err(e) = platform.edit_text(&initial, allow_delete) {
                        screen.cancel_text_edit();
                        screen.set_message(e);
                    }
                }
                Action::Search(initial) => {
                    check_jni = true;
                    if let Err(e) = platform.search(&initial) {
                        screen.cancel_search_input();
                        screen.set_message(e);
                    }
                }
                Action::SearchLibrary(initial) => {
                    check_jni = true;
                    if let Err(e) = platform.search(&initial) {
                        screen.cancel_library_search_input();
                        screen.set_message(e);
                    }
                }
                Action::AskPin(title) => {
                    check_jni = true;
                    if let Err(e) = platform.ask_pin(&title) {
                        screen.cancel_pin_input();
                        screen.set_message(e);
                    }
                }
                Action::RunOcr { w, h, rgba } => {
                    check_jni = true;
                    if let Err(e) = platform.run_ocr(&rgba, w, h) {
                        screen.finish_ocr(OcrResult::Error(e));
                    }
                }
                Action::Share(p) => {
                    check_jni = true;
                    if let Err(e) = platform.share(&p) {
                        screen.set_message(e);
                    }
                }
                Action::SaveOriginal { path, explicit } => {
                    match platform.save_to_original(&path) {
                        Ok(true) => {
                            if explicit {
                                screen.set_message(visor_core::i18n::pick(
                                    "Saved to original file",
                                    "Guardado en el archivo original",
                                    "In Originaldatei gespeichert",
                                    "Enregistré dans le fichier d'origine",
                                    "Salvo no arquivo original",
                                    "Salvato nel file originale",
                                ));
                            }
                        }
                        Ok(false) => {
                            if explicit {
                                screen.set_message(visor_core::i18n::pick(
                                    "Saved in library",
                                    "Guardado en la biblioteca",
                                    "In der Bibliothek gespeichert",
                                    "Enregistré dans la bibliothèque",
                                    "Salvo na biblioteca",
                                    "Salvato nella libreria",
                                ));
                            }
                        }
                        Err(e) => {
                            if explicit {
                                screen.set_message(e);
                            }
                        }
                    }
                }
            }
            redraw = true;
        }
        // Also flush original-file sync when closing a modified document via Back/hardware back.
        if let Some(sync_path) = screen.take_original_sync() {
            if !screen.has_document() {
                let _ = platform.save_to_original(&sync_path);
            } else {
                screen.restore_original_sync(sync_path);
            }
        }
        // Lo que llega del sistema: importados, «Abrir con», «Compartir», cuadro de texto o búsqueda.
        // Evitamos cruzar JNI en cada evento táctil/lápiz (240 Hz): se consulta
        // al volver a primer plano, al importar, o como mucho cada 250 ms (100 ms si hay diálogo abierto).
        let dialog_open = screen.is_editing_text() || screen.is_searching_input() || screen.is_creating_folder() || screen.is_asking_password() || screen.is_searching_library_input() || screen.is_asking_pin();
        let jni_interval = if dialog_open {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(250)
        };
        let poll_jni = check_jni || was_busy || last_jni.elapsed() >= jni_interval;
        if poll_jni {
            check_jni = false;
            last_jni = Instant::now();
            while let Some(r) = platform.take() {
                match r {
                    Ok(p) => {
                        screen.close();
                        screen.open(&p, make_notify());
                    }
                    Err(e) => screen.set_message(e),
                }
                redraw = true;
            }
            if let Some(tr) = platform.take_text() {
                screen.finish_text_edit(tr);
                screen.invalidate_frame();
                redraw = true;
            }
            if let Some(sr) = platform.take_search() {
                // El mismo diálogo nativo sirve para buscar en el PDF o en la
                // biblioteca: solo uno puede estar pendiente a la vez.
                let consumed = if screen.is_searching_library_input() {
                    screen.finish_library_search_input(sr)
                } else {
                    screen.finish_search_input(sr)
                };
                if consumed {
                    redraw = true;
                }
            }
            if let Some(fr) = platform.take_folder() {
                if screen.finish_folder_input(fr) {
                    redraw = true;
                }
            }
            if let Some(pr) = platform.take_password() {
                if screen.finish_password_input(pr, make_notify()) {
                    redraw = true;
                }
            }
            if let Some(pinr) = platform.take_pin() {
                if let Some(title) = screen.finish_pin_input(pinr) {
                    check_jni = true;
                    if let Err(e) = platform.ask_pin(&title) {
                        screen.cancel_pin_input();
                        screen.set_message(e);
                    }
                }
                redraw = true;
            }
            if screen.is_ocr_busy() {
                if let Some(ocrr) = platform.take_ocr() {
                    screen.finish_ocr(ocrr);
                    redraw = true;
                }
            }
            let busy = platform.busy();
            if busy != was_busy {
                was_busy = busy;
                screen.set_importing(busy);
                screen.refresh_library();
                screen.invalidate_frame();
                redraw = true;
            }
            let scale = platform.display_density().unwrap_or_else(|| density_fallback(&app));
            let cr = app.content_rect();
            let (j_top, j_bottom) = platform.insets();
            let raw_top = j_top.max(cr.top.max(0));
            // Respiro extra de 4 dp bajo la barra de estado (hora, notificaciones, Wi-Fi).
            let top_inset = if raw_top > 0 { raw_top as f64 + (4.0 * scale).round() } else { 0.0 };
            let bottom_inset = j_bottom.max(0) as f64;
            if screen.set_insets(top_inset, bottom_inset) {
                redraw = true;
            }
        }
        let busy = was_busy;
        if pending.swap(false, Ordering::AcqRel) {
            screen.invalidate_frame();
            redraw = true;
        }

        if redraw {
            redraw = false;
            next = None;
            if let Some(win) = &window {
                screen.tick();
                let (w, h) = (win.width().max(0) as usize, win.height().max(0) as usize);
                if w > 0 && h > 0 {
                    if size != (w, h) {
                        let _ = win.set_buffers_geometry(w as i32, h as i32, Some(HardwareBufferFormat::R8G8B8X8_UNORM));
                        size = (w, h);
                        screen.resized(w as u32, h as u32);
                    }
                    buf.resize(w * h, 0);
                    next = visor_core::motor::sync::guard(|| screen.paint(&mut buf, w, h)).flatten();
                    present(win, &buf, w, h, screen.last_dirty_rect());
                }
            }
            let dialog_open = screen.is_editing_text() || screen.is_searching_input() || screen.is_creating_folder() || screen.is_asking_password() || screen.is_searching_library_input() || screen.is_asking_pin();
            if busy || dialog_open {
                let soon = Instant::now() + Duration::from_millis(if dialog_open { 120 } else { 300 });
                next = Some(next.map_or(soon, |t| t.min(soon)));
            }
        }
    }
    let _ = screen.save();
}

/// Copia la imagen (o solo la región sucia `dirty` durante un trazo del lápiz)
/// a la ventana de Android. Nuestros píxeles son 0x00RRGGBB; la ventana, bytes
/// R, G, B, X. Sin comprobaciones por píxel para que LLVM vectorice con NEON.
fn present(win: &NativeWindow, buf: &[u32], w: usize, h: usize, dirty: Option<[i32; 4]>) {
    let mut bounds = dirty.map(|[l, t, r, b]| ARect {
        left: l.clamp(0, w as i32),
        top: t.clamp(0, h as i32),
        right: r.clamp(0, w as i32),
        bottom: b.clamp(0, h as i32),
    });
    let Ok(mut lock) = win.lock(bounds.as_mut()) else { return };
    let lw = lock.width().min(w);
    let lh = lock.height().min(h);
    let (x0, y0, x1, y1) = match bounds {
        Some(r) => {
            let x0 = (r.left.max(0) as usize).min(lw);
            let y0 = (r.top.max(0) as usize).min(lh);
            let x1 = (r.right.max(0) as usize).clamp(x0, lw);
            let y1 = (r.bottom.max(0) as usize).clamp(y0, lh);
            (x0, y0, x1, y1)
        }
        None => (0, 0, lw, lh),
    };
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let Some(lines) = lock.lines() else { return };
    for (row, line) in lines.enumerate().skip(y0).take(y1 - y0) {
        let src = &buf[row * w + x0..row * w + x1];
        let dst_row = &mut line[x0 * 4..x1 * 4];
        for (dst, &px) in dst_row.chunks_exact_mut(4).zip(src) {
            let [r, g, b, a] = ((px.swap_bytes() >> 8) | 0xFF00_0000).to_le_bytes();
            dst[0].write(r);
            dst[1].write(g);
            dst[2].write(b);
            dst[3].write(a);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn send(screen: &mut Screen, actions: &mut Vec<Action>, redraw: &mut bool, id: i32, tool: ToolType, single_pointer: bool, button: bool, phase: TouchPhase, x: f32, y: f32) {
    let (x, y) = (x as f64, y as f64);
    let (a, r) = match tool {
        ToolType::Stylus => screen.pen(phase, x, y, button),
        ToolType::Eraser => screen.pen(phase, x, y, true),
        // `Unknown` solo se trata como lápiz cuando es el único contacto en
        // pantalla: así las tablets que mal-reportan el lápiz real como
        // `Unknown` (ver comentario en `input()`) quedan arregladas sin
        // romper el pellizco a dos dedos en equipos donde, por lo que sea,
        // también lo hacen con los dedos.
        ToolType::Unknown if single_pointer => screen.pen(phase, x, y, button),
        _ => screen.touch(id as u64, phase, x, y),
    };
    if let Some(a) = a {
        actions.push(a);
    }
    if r || phase != TouchPhase::Moved {
        *redraw = true;
    }
}

fn input(ev: &InputEvent, screen: &mut Screen, actions: &mut Vec<Action>, redraw: &mut bool) -> InputStatus {
    match ev {
        InputEvent::MotionEvent(m) => {
            // Con el botón del S Pen apretado, el lápiz borra.
            let button = m.button_state().stylus_primary();
            // Algunas tablets (sobre todo con lápices de terceros o drivers
            // imperfectos) no reportan `ToolType::Stylus` para el lápiz real:
            // mandan `ToolType::Unknown`. Un dedo normal SIEMPRE llega como
            // `ToolType::Finger` en Android, así que tratar `Unknown` como
            // lápiz es seguro y arregla "el lápiz no dibuja nada al
            // principio" en esos equipos (antes cualquier tool_type que no
            // fuera Stylus/Eraser caía en touch(), que sin el interruptor
            // "el dedo dibuja" no pinta nada con Lápiz/Marcador/Goma).
            // OJO: `ToolType::Palm` se deja afuera a propósito — Android lo
            // usa para marcar un contacto como rechazo de palma, tratarlo
            // como lápiz pintaría justo lo que se quiere ignorar.
            let is_pen = |t: ToolType| matches!(t, ToolType::Stylus | ToolType::Eraser | ToolType::Unknown);
            let single = m.pointer_count() <= 1;
            match m.action() {
                MotionAction::Down | MotionAction::PointerDown => {
                    let p = m.pointer_at_index(m.pointer_index());
                    send(screen, actions, redraw, p.pointer_id(), p.tool_type(), single, button, TouchPhase::Started, p.x(), p.y());
                }
                MotionAction::Up | MotionAction::PointerUp => {
                    let p = m.pointer_at_index(m.pointer_index());
                    send(screen, actions, redraw, p.pointer_id(), p.tool_type(), single, button, TouchPhase::Ended, p.x(), p.y());
                }
                MotionAction::Cancel => {
                    for p in m.pointers() {
                        send(screen, actions, redraw, p.pointer_id(), p.tool_type(), single, button, TouchPhase::Cancelled, p.x(), p.y());
                    }
                }
                MotionAction::Move => {
                    for p in m.pointers() {
                        // El lápiz manda muchos más puntos que fotogramas: se
                        // usan todos (trazo suave).
                        if is_pen(p.tool_type()) {
                            for hp in p.history() {
                                send(screen, actions, redraw, p.pointer_id(), p.tool_type(), single, button, TouchPhase::Moved, hp.x(), hp.y());
                            }
                        }
                        send(screen, actions, redraw, p.pointer_id(), p.tool_type(), single, button, TouchPhase::Moved, p.x(), p.y());
                    }
                }
                MotionAction::HoverEnter | MotionAction::HoverMove => {
                    if m.pointers().any(|p| is_pen(p.tool_type())) {
                        screen.pen_near();
                    }
                }
                _ => return InputStatus::Unhandled,
            }
            InputStatus::Handled
        }
        InputEvent::KeyEvent(k) if k.key_code() == Keycode::Back => match k.action() {
            KeyAction::Down if screen.has_document() => InputStatus::Handled,
            KeyAction::Up if screen.back() => {
                *redraw = true;
                InputStatus::Handled
            }
            _ => InputStatus::Unhandled,
        },
        _ => InputStatus::Unhandled,
    }
}
