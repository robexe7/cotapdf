//! Lo propio de Android: leer el PDF con el que se abrió la app («Abrir con»
//! desde Archivos, Drive, el correo...). Llega como una dirección content://
//! que solo se puede leer pidiéndoselo a Android (ContentResolver), así que se
//! copia a la carpeta de la app y se abre desde ahí.

use std::path::PathBuf;

use jni::objects::{JByteArray, JObject, JString, JValue};
use jni::JNIEnv;
use winit::platform::android::activity::AndroidApp;

/// El PDF del «Abrir con»: Ok(None) si la app se abrió sin documento.
pub fn pdf_from_intent(app: &AndroidApp) -> Result<Option<PathBuf>, String> {
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr() as *mut jni::sys::JavaVM) }.map_err(|e| e.to_string())?;
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr() as jni::sys::jobject) };
    let r = read(&mut env, &activity);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    let Some((name, bytes)) = r.map_err(|e| format!("No se pudo leer el PDF: {e}"))? else { return Ok(None) };
    let dir = app.internal_data_path().unwrap_or_else(|| PathBuf::from("/data/local/tmp")).join("abiertos");
    let _ = std::fs::create_dir_all(&dir);
    // Un nombre seguro (sin barras) y que acabe en .pdf.
    let mut safe: String = name.chars().map(|c| if c == '/' || c == '\\' || c == ':' { '_' } else { c }).collect();
    if !safe.to_lowercase().ends_with(".pdf") {
        safe.push_str(".pdf");
    }
    let path = dir.join(safe);
    std::fs::write(&path, bytes).map_err(|e| format!("No se pudo copiar el PDF: {e}"))?;
    log::info!("abierto {} ({} bytes)", path.display(), std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0));
    Ok(Some(path))
}

fn read(env: &mut JNIEnv, activity: &JObject) -> jni::errors::Result<Option<(String, Vec<u8>)>> {
    let intent = env.call_method(activity, "getIntent", "()Landroid/content/Intent;", &[])?.l()?;
    if intent.is_null() {
        return Ok(None);
    }
    let uri = env.call_method(&intent, "getData", "()Landroid/net/Uri;", &[])?.l()?;
    if uri.is_null() {
        return Ok(None);
    }
    let resolver = env.call_method(activity, "getContentResolver", "()Landroid/content/ContentResolver;", &[])?.l()?;
    let name = display_name(env, &resolver, &uri).unwrap_or_else(|_| {
        let _ = env.exception_clear();
        "documento.pdf".into()
    });
    let stream = env
        .call_method(&resolver, "openInputStream", "(Landroid/net/Uri;)Ljava/io/InputStream;", &[JValue::Object(&uri)])?
        .l()?;
    let buf: JByteArray = env.new_byte_array(1 << 16)?;
    let mut out = Vec::new();
    let mut tmp = vec![0i8; 1 << 16];
    loop {
        let n = env.call_method(&stream, "read", "([B)I", &[JValue::Object(&buf)])?.i()?;
        if n < 0 {
            break;
        }
        let n = n as usize;
        env.get_byte_array_region(&buf, 0, &mut tmp[..n])?;
        out.extend(tmp[..n].iter().map(|&b| b as u8));
    }
    let _ = env.call_method(&stream, "close", "()V", &[]);
    Ok(Some((name, out)))
}

/// Nombre del fichero tal como lo ve el usuario («Planta baja.pdf»).
fn display_name(env: &mut JNIEnv, resolver: &JObject, uri: &JObject) -> jni::errors::Result<String> {
    let null = JObject::null();
    let cursor = env
        .call_method(
            resolver,
            "query",
            "(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Ljava/lang/String;)Landroid/database/Cursor;",
            &[JValue::Object(uri), JValue::Object(&null), JValue::Object(&null), JValue::Object(&null), JValue::Object(&null)],
        )?
        .l()?;
    let mut name = None;
    if !cursor.is_null() {
        if env.call_method(&cursor, "moveToFirst", "()Z", &[])?.z()? {
            let col = env.new_string("_display_name")?;
            let i = env.call_method(&cursor, "getColumnIndex", "(Ljava/lang/String;)I", &[JValue::Object(&col)])?.i()?;
            if i >= 0 {
                let s = env.call_method(&cursor, "getString", "(I)Ljava/lang/String;", &[JValue::Int(i)])?.l()?;
                if !s.is_null() {
                    let s = JString::from(s);
                    name = Some(String::from(env.get_string(&s)?));
                }
            }
        }
        let _ = env.call_method(&cursor, "close", "()V", &[]);
    }
    if let Some(n) = name {
        return Ok(n);
    }
    // Sin nombre: el último trozo de la dirección.
    let seg = env.call_method(uri, "getLastPathSegment", "()Ljava/lang/String;", &[])?.l()?;
    if seg.is_null() {
        return Ok("documento.pdf".into());
    }
    let s = JString::from(seg);
    let n = String::from(env.get_string(&s)?);
    Ok(n)
}
