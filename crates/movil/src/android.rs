//! Lo propio de Android, hablando con la parte en Java (MainActivity):
//! abrir el selector de archivos para importar y recoger los PDF que llegan
//! (importados, «Abrir con» o «Compartir»), ya copiados a la biblioteca.

use std::path::PathBuf;

use jni::objects::{JObject, JString};
use jni::JNIEnv;
use winit::platform::android::activity::AndroidApp;

use crate::Platform;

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
}

impl Platform for AndroidPlatform {
    fn import(&mut self) -> Result<(), String> {
        self.call(|env, a| env.call_method(a, "importar", "()V", &[]).map(|_| ()))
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
}
