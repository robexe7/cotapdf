//! Guardar sin perder nada, pase lo que pase:
//!
//! 1. Se escribe en un fichero temporal junto al original y se fuerza la
//!    escritura al disco (un corte de luz no deja el PDF a medias).
//! 2. Se vuelve a leer y se compara byte a byte con lo que había que escribir.
//! 3. Se guarda una copia de seguridad del original (en la carpeta de copias
//!    del programa, con fecha; se conservan las más recientes).
//! 4. Se sustituye el original por el temporal de una sola vez. Si no se puede
//!    (el PDF está abierto en otro programa), se reintenta y, si sigue sin
//!    poderse, el temporal se queda donde está y se dice dónde: el trabajo
//!    nunca se borra.
//!
//! Además: recuperación (copias automáticas mientras se trabaja, para volver
//! a ellas si el programa se cierra de golpe).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Tamaño de bloque para verificar lo escrito en disco sin duplicar el PDF en RAM.
const VERIFY_CHUNK: usize = 64 * 1024;

/// Copias de seguridad que se conservan (las más recientes) y su tamaño total máximo.
const MAX_BACKUPS: usize = 20;
const MAX_BACKUP_BYTES: u64 = 2 << 30;

/// Pasos del guardado (para las pruebas de fallos).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paso {
    EscribirTemporal,
    ForzarDisco,
    Comprobar,
    CopiaSeguridad,
    Sustituir,
}

/// Resultado de guardar.
#[derive(Debug, Default)]
pub struct Guardado {
    /// Copia de seguridad del fichero anterior (si existía).
    pub copia: Option<PathBuf>,
}

/// Fichero temporal junto a `path`.
pub fn temporal(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".guardando");
    path.with_file_name(name)
}

/// Guarda `data` en `path` con todas las garantías. `copias` = carpeta de
/// copias de seguridad (None: sin copia).
pub fn guardar(path: &Path, data: &[u8], copias: Option<&Path>) -> std::io::Result<Guardado> {
    guardar_con(path, data, copias, &|_| Ok(()))
}

/// Igual, con un punto de fallo inyectable (`fallo` se llama al empezar cada
/// paso; si devuelve error, el guardado falla ahí).
pub fn guardar_con(
    path: &Path,
    data: &[u8],
    copias: Option<&Path>,
    fallo: &dyn Fn(Paso) -> std::io::Result<()>,
) -> std::io::Result<Guardado> {
    let tmp = temporal(path);
    let limpiar = |e: std::io::Error| {
        let _ = std::fs::remove_file(&tmp);
        e
    };
    // 1. Temporal, escrito del todo y forzado al disco.
    fallo(Paso::EscribirTemporal).map_err(limpiar)?;
    {
        let mut f = std::fs::File::create(&tmp).map_err(limpiar)?;
        f.write_all(data).map_err(limpiar)?;
        fallo(Paso::ForzarDisco).map_err(limpiar)?;
        f.sync_all().map_err(limpiar)?;
    }
    // 2. Comprobar lo escrito leyendo por bloques de 64 KB (evita duplicar el PDF entero en RAM).
    fallo(Paso::Comprobar).map_err(limpiar)?;
    if !coincide_con_disco(&tmp, data).map_err(limpiar)? {
        return Err(limpiar(std::io::Error::other(
            crate::i18n::pick("what was written to disk doesn't match the document (disk full or damaged?)", "lo escrito en el disco no coincide con el documento (¿disco lleno o dañado?)", "die geschriebenen Daten stimmen nicht mit dem Dokument überein (Datenträger voll oder beschädigt?)", "les données écrites ne correspondent pas au document (disque plein ou endommagé ?)", "o que foi gravado no disco não coincide com o documento (disco cheio ou danificado?)", "i dati scritti non corrispondono al documento (disco pieno o danneggiato?)"),
        )));
    }
    // 3. Copia de seguridad del original (si falla, se sigue: el original
    //    no se toca hasta el último paso).
    let mut out = Guardado::default();
    if path.exists() {
        if let Some(dir) = copias {
            if fallo(Paso::CopiaSeguridad).is_ok() {
                out.copia = copia_de_seguridad(path, dir).ok();
            }
        }
    }
    // 4. Sustituir de una vez. Windows no deja si el fichero está abierto en
    //    otro programa (o aún lo tiene mapeado un hilo que termina): se
    //    reintenta un poco.
    let mut last = None;
    for k in 0..10 {
        let r = fallo(Paso::Sustituir).and_then(|_| std::fs::rename(&tmp, path));
        match r {
            Ok(()) => return Ok(out),
            Err(e) => {
                last = Some(e);
                std::thread::sleep(Duration::from_millis(25 * (k + 1)));
            }
        }
    }
    // El temporal NO se borra: es el trabajo del usuario.
    let e = last.unwrap();
    Err(std::io::Error::new(
        e.kind(),
        crate::tr!(
            "couldn't replace {} ({e}); is it open in another program? Your work is safe in {}",
            "no se pudo sustituir {} ({e}); ¿está abierto en otro programa? Tu trabajo está a salvo en {}",
            "{} konnte nicht ersetzt werden ({e}); ist die Datei in einem anderen Programm geöffnet? Ihre Arbeit ist sicher in {}",
            "impossible de remplacer {} ({e}) ; est-il ouvert dans un autre programme ? Votre travail est en sécurité dans {}",
            "não foi possível substituir {} ({e}); está aberto em outro programa? Seu trabalho está seguro em {}",
            "impossibile sostituire {} ({e}); è aperto in un altro programma? Il tuo lavoro è al sicuro in {}",
            path.display(),
            tmp.display()
        ),
    ))
}

/// Compara un fichero en disco con `data` leyendo por bloques de 64 KB, sin cargar
/// una segunda copia completa en memoria.
fn coincide_con_disco(path: &Path, data: &[u8]) -> std::io::Result<bool> {
    let mut f = std::fs::File::open(path)?;
    let mut buf = vec![0u8; VERIFY_CHUNK];
    let mut pos = 0usize;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok(pos == data.len());
        }
        let Some(esperado) = data.get(pos..pos + n) else {
            return Ok(false);
        };
        if &buf[..n] != esperado {
            return Ok(false);
        }
        pos += n;
    }
}

/// Fecha y hora local aproximada (UTC) para nombres de fichero: 20261128-153012.
fn sello() -> String {
    let secs = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Copia `path` a la carpeta de copias con la fecha en el nombre y limpia
/// las más antiguas.
fn copia_de_seguridad(path: &Path, dir: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "documento".into());
    let mut dest = dir.join(format!("{stem} ({}).pdf", sello()));
    let mut k = 2;
    while dest.exists() {
        dest = dir.join(format!("{stem} ({}) {k}.pdf", sello()));
        k += 1;
    }
    std::fs::copy(path, &dest)?;
    limpiar_copias(dir);
    Ok(dest)
}

/// Conserva las copias más recientes (como mucho MAX_BACKUPS y MAX_BACKUP_BYTES).
fn limpiar_copias(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut v: Vec<(SystemTime, u64, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file().then(|| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len(), e.path()))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    let mut total = 0u64;
    for (i, (_, len, p)) in v.into_iter().enumerate() {
        total += len;
        if i >= MAX_BACKUPS || total > MAX_BACKUP_BYTES {
            let _ = std::fs::remove_file(p);
        }
    }
}

// ----------------------------------------------------------------------
// Recuperación tras un cierre inesperado
// ----------------------------------------------------------------------

/// Nombre estable de la recuperación de un documento (por su ruta).
fn clave(original: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    original.to_string_lossy().to_lowercase().hash(&mut h);
    format!("{:016x}", h.finish())
}

/// Ficheros de recuperación (PDF y nota con la ruta original) de un documento.
pub fn ficheros_recuperacion(dir: &Path, original: &Path) -> (PathBuf, PathBuf) {
    let k = clave(original);
    (dir.join(format!("{k}.pdf")), dir.join(format!("{k}.txt")))
}

/// Guarda una copia de recuperación del trabajo en curso.
pub fn guardar_recuperacion(dir: &Path, original: &Path, data: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let (pdf, nota) = ficheros_recuperacion(dir, original);
    // Primero a un temporal: una recuperación a medias no sirve de nada.
    let tmp = pdf.with_extension("pdf.tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &pdf)?;
    std::fs::write(nota, original.to_string_lossy().as_bytes())?;
    Ok(())
}

/// Trabajo sin guardar de una sesión anterior para este documento: la
/// copia de recuperación, si es más nueva que el propio fichero.
pub fn recuperacion_pendiente(dir: &Path, original: &Path) -> Option<(PathBuf, SystemTime)> {
    let (pdf, nota) = ficheros_recuperacion(dir, original);
    let ruta = std::fs::read_to_string(&nota).ok()?;
    if !Path::new(&ruta).eq(original) && ruta.to_lowercase() != original.to_string_lossy().to_lowercase() {
        return None;
    }
    let cuando = std::fs::metadata(&pdf).ok()?.modified().ok()?;
    let del_fichero = std::fs::metadata(original).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
    // Misma hora también vale: en discos que guardan la hora con poca
    // precisión (USB en FAT: 2 s) la copia y el fichero pueden coincidir. Al
    // guardar se borra la recuperación, así que solo hay que descartar la que
    // es más vieja que el fichero (lo cambió otro programa después).
    (cuando >= del_fichero).then_some((pdf, cuando))
}

/// Ya no hace falta la recuperación (se guardó o se descartó).
pub fn borrar_recuperacion(dir: &Path, original: &Path) {
    let (pdf, nota) = ficheros_recuperacion(dir, original);
    let _ = std::fs::remove_file(pdf);
    let _ = std::fs::remove_file(nota);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn carpeta(nombre: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("motorpdf-guardar-{nombre}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn guardar_normal_deja_copia_y_sin_temporal() {
        let d = carpeta("normal");
        let f = d.join("plano.pdf");
        std::fs::write(&f, b"VIEJO").unwrap();
        let r = guardar(&f, b"NUEVO", Some(&d.join("copias"))).unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"NUEVO");
        assert!(!temporal(&f).exists());
        let copia = r.copia.expect("copia de seguridad");
        assert_eq!(std::fs::read(copia).unwrap(), b"VIEJO");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn un_fallo_en_cualquier_paso_nunca_pierde_el_original() {
        for paso in [Paso::EscribirTemporal, Paso::ForzarDisco, Paso::Comprobar, Paso::CopiaSeguridad, Paso::Sustituir] {
            let d = carpeta(&format!("{paso:?}"));
            let f = d.join("plano.pdf");
            std::fs::write(&f, b"ORIGINAL").unwrap();
            let r = guardar_con(&f, b"TRABAJO NUEVO", Some(&d.join("copias")), &|p| {
                if p == paso {
                    Err(std::io::Error::other("fallo provocado"))
                } else {
                    Ok(())
                }
            });
            match paso {
                // Sin copia de seguridad se guarda igual (la copia es un extra).
                Paso::CopiaSeguridad => {
                    r.unwrap();
                    assert_eq!(std::fs::read(&f).unwrap(), b"TRABAJO NUEVO");
                }
                // Si no se puede sustituir: el original intacto y el trabajo
                // a salvo en el temporal (y el mensaje dice dónde).
                Paso::Sustituir => {
                    let e = r.unwrap_err().to_string();
                    assert!(e.contains(&temporal(&f).display().to_string()), "{e}");
                    assert_eq!(std::fs::read(&f).unwrap(), b"ORIGINAL");
                    assert_eq!(std::fs::read(temporal(&f)).unwrap(), b"TRABAJO NUEVO");
                }
                // Antes de sustituir: original intacto y sin restos.
                _ => {
                    assert!(r.is_err());
                    assert_eq!(std::fs::read(&f).unwrap(), b"ORIGINAL", "{paso:?}");
                    assert!(!temporal(&f).exists(), "{paso:?}: quedó el temporal");
                }
            }
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn las_copias_viejas_se_limpian() {
        let d = carpeta("limpiar");
        let copias = d.join("copias");
        std::fs::create_dir_all(&copias).unwrap();
        for i in 0..(MAX_BACKUPS + 5) {
            std::fs::write(copias.join(format!("v{i}.pdf")), b"x").unwrap();
        }
        let f = d.join("plano.pdf");
        std::fs::write(&f, b"A").unwrap();
        guardar(&f, b"B", Some(&copias)).unwrap();
        assert_eq!(std::fs::read_dir(&copias).unwrap().count(), MAX_BACKUPS);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn recuperacion_tras_un_cierre_inesperado() {
        let d = carpeta("recuperar");
        let f = d.join("plano.pdf");
        std::fs::write(&f, b"ORIGINAL").unwrap();
        let rec = d.join("recuperacion");
        assert!(recuperacion_pendiente(&rec, &f).is_none());
        std::thread::sleep(Duration::from_millis(20));
        guardar_recuperacion(&rec, &f, b"CAMBIOS SIN GUARDAR").unwrap();
        let (pdf, _) = recuperacion_pendiente(&rec, &f).expect("hay recuperación");
        assert_eq!(std::fs::read(pdf).unwrap(), b"CAMBIOS SIN GUARDAR");
        // Otro documento no la ve.
        assert!(recuperacion_pendiente(&rec, &d.join("otro.pdf")).is_none());
        // Si otro programa cambia el fichero después, la copia ya no vale.
        std::thread::sleep(Duration::from_millis(50));
        std::fs::write(&f, b"CAMBIADO POR OTRO").unwrap();
        assert!(recuperacion_pendiente(&rec, &f).is_none());
        guardar_recuperacion(&rec, &f, b"OTRA VEZ").unwrap();
        borrar_recuperacion(&rec, &f);
        assert!(recuperacion_pendiente(&rec, &f).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn verificacion_por_bloques_detecta_coincidencia_y_corrupcion() {
        let d = carpeta("streaming");
        let f = d.join("grande.pdf");
        // Más de 2 bloques de 64 KB para probar múltiples lecturas consecutivas.
        let data: Vec<u8> = (0..(VERIFY_CHUNK * 2 + 1234))
            .map(|i| ((i * 31 + 7) & 0xFF) as u8)
            .collect();
        guardar(&f, &data, None).unwrap();
        assert!(coincide_con_disco(&f, &data).unwrap());

        // Byte alterado en el último bloque.
        let mut alterado = data.clone();
        *alterado.last_mut().unwrap() ^= 0xFF;
        assert!(!coincide_con_disco(&f, &alterado).unwrap());

        // Fichero truncado en disco.
        std::fs::write(&f, &data[..data.len() - 1]).unwrap();
        assert!(!coincide_con_disco(&f, &data).unwrap());

        // Bytes extra al final en disco.
        let mut extra = data.clone();
        extra.push(0xAA);
        std::fs::write(&f, &extra).unwrap();
        assert!(!coincide_con_disco(&f, &data).unwrap());

        let _ = std::fs::remove_dir_all(&d);
    }
}
