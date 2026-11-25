//! Registro de errores: si algo falla por dentro, queda anotado en
//! `%APPDATA%\MotorPDF\errores.log` (qué, dónde, cuándo y con qué documento)
//! para poder enviarlo y arreglarlo. El programa sigue funcionando.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use visor_core::motor::sync::LockExt;

/// Documento abierto (para saber con qué PDF pasó).
static DOCUMENTO: Mutex<Option<String>> = Mutex::new(None);

/// Último fallo anotado (para avisar en pantalla).
static ULTIMO: Mutex<Option<String>> = Mutex::new(None);

pub fn carpeta() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("MotorPDF"))
}

pub fn fichero() -> Option<PathBuf> {
    carpeta().map(|c| c.join("errores.log"))
}

pub fn documento(path: Option<&std::path::Path>) {
    *DOCUMENTO.lk() = path.map(|p| p.display().to_string());
}

/// Devuelve (y olvida) el último fallo anotado.
pub fn ultimo() -> Option<String> {
    ULTIMO.lk().take()
}

/// Fecha y hora UTC legibles sin dependencias ("2026-11-25 14:03:07 UTC").
fn ahora() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Días desde 1970 → fecha civil (algoritmo de Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Anota una línea en el registro.
pub fn anotar(texto: &str) {
    let Some(f) = fichero() else { return };
    let _ = std::fs::create_dir_all(f.parent().unwrap_or(&f));
    if let Ok(mut out) = std::fs::OpenOptions::new().create(true).append(true).open(&f) {
        let _ = writeln!(out, "{texto}");
    }
}

/// Instala el gancho: cada fallo interno (aunque se recupere) se anota con
/// su mensaje, el lugar del código, el hilo, el documento y la traza.
pub fn instalar() {
    let anterior = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = visor_core::motor::sync::panic_message(info.payload());
        let lugar = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let hilo = std::thread::current().name().unwrap_or("sin nombre").to_string();
        let doc = DOCUMENTO.lk().clone().unwrap_or_else(|| "(ninguno)".into());
        let traza = std::backtrace::Backtrace::force_capture();
        anotar(&format!(
            "==== {} · versión {} ({})\nfallo: {msg}\nen: {lugar} · hilo: {hilo}\ndocumento: {doc}\n{traza}\n",
            ahora(),
            env!("CARGO_PKG_VERSION"),
            std::env::consts::ARCH,
        ));
        *ULTIMO.lk() = Some(msg);
        anterior(info);
    }));
}
