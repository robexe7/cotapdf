//! A single window: if Cota PDF is already open and another PDF is opened
//! (double click in Explorer, «Open with»...), it goes to that window as a
//! new tab instead of opening a second window.
//!
//! The first instance holds a lock (a locked file) and listens on 127.0.0.1
//! on a free port; it writes the port, a random key and its PID to a file in
//! the settings folder (only readable by the user). Later instances, if the
//! lock is taken, read that file and send it the paths with the key. If
//! anything fails, a normal window opens: the user never loses the file.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAGIC: &str = "COTAPDF1";
/// Most a request may weigh (thousands of long paths).
const MAX_REQUEST: u64 = 1 << 20;

/// What to do after [`start`].
pub enum Start {
    /// Carry on starting up (as the main window if `Some`).
    Primary(Option<Server>),
    /// The files are already open in the window that was running.
    Forwarded,
}

/// Lock + listening socket of the main window.
pub struct Server {
    listener: TcpListener,
    token: String,
    lock: File,
}

/// Decides at launch whether this process opens a window or hands `paths`
/// to the one already open. Set `COTAPDF_NEW_WINDOW=1` to always get a new
/// window.
pub fn start(paths: &[PathBuf]) -> Start {
    if std::env::var_os("COTAPDF_NEW_WINDOW").is_some() {
        return Start::Primary(None);
    }
    let Some((lock_path, info_path)) = files() else { return Start::Primary(None) };
    if let Some(dir) = lock_path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(lock) = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(&lock_path) else {
        return Start::Primary(None);
    };
    if lock.try_lock().is_ok() {
        return Start::Primary(serve(lock, &info_path));
    }
    // Another window is open.
    if !paths.is_empty() && forward(&info_path, paths) {
        Start::Forwarded
    } else {
        Start::Primary(None)
    }
}

impl Server {
    /// Listens (on its own thread, for the whole run) and calls `deliver`
    /// with the paths that other launches send.
    pub fn run(self, deliver: impl Fn(Vec<PathBuf>) + Send + 'static) {
        let Server { listener, token, lock } = self;
        let _ = std::thread::Builder::new().name("instancia".into()).spawn(move || {
            // The lock lasts as long as this thread, which is the whole run.
            let _lock = lock;
            for conn in listener.incoming() {
                let Ok(mut s) = conn else { continue };
                if let Some(paths) = read_request(&mut s, &token) {
                    let _ = s.write_all(b"OK\n");
                    if !paths.is_empty() {
                        deliver(paths);
                    }
                }
            }
        });
    }
}

/// (lock file, info file) next to the settings (or the .exe when portable).
fn files() -> Option<(PathBuf, PathBuf)> {
    let settings = visor_core::i18n::settings_path()?;
    let portable = settings.file_name().and_then(|s| s.to_str()) == Some("cota-settings.txt");
    let (lock, info) = if portable {
        ("cota-instance.lock", "cota-instance.txt")
    } else {
        ("instance.lock", "instance.txt")
    };
    Some((settings.with_file_name(lock), settings.with_file_name(info)))
}

fn serve(lock: File, info: &Path) -> Option<Server> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
    let port = listener.local_addr().ok()?.port();
    let token = random_token();
    // Written whole and then renamed: a reader never sees half a file.
    let tmp = info.with_extension("tmp");
    std::fs::write(&tmp, format!("{port}\t{token}\t{}\n", std::process::id())).ok()?;
    std::fs::rename(&tmp, info).ok()?;
    Some(Server { listener, token, lock })
}

/// 128 random bits (std's hasher keys come from the OS's randomness).
fn random_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let mut out = String::new();
    for i in 0..2u8 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(nanos);
        h.write_u32(std::process::id());
        h.write_u8(i);
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

/// Reads `MAGIC key` + one path per line + `END`. `None` if the key is wrong.
fn read_request(s: &mut TcpStream, token: &str) -> Option<Vec<PathBuf>> {
    s.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    let mut lines = BufReader::new(s.take(MAX_REQUEST)).lines();
    let head = lines.next()?.ok()?;
    let (magic, key) = head.split_once('\t')?;
    if magic != MAGIC || key != token {
        return None;
    }
    let mut paths = Vec::new();
    for line in lines {
        let line = line.ok()?;
        if line == "END" {
            return Some(paths);
        }
        let p = PathBuf::from(line);
        if p.is_absolute() {
            paths.push(p);
        }
    }
    None
}

/// (port, key, pid) of the main window, if the file makes sense.
fn read_info(info: &Path) -> Option<(u16, String, u32)> {
    let txt = std::fs::read_to_string(info).ok()?;
    let mut it = txt.trim().split('\t');
    let port = it.next()?.parse().ok()?;
    let token = it.next()?.to_string();
    let pid = it.next()?.parse().ok()?;
    (token.len() == 32).then_some((port, token, pid))
}

/// Sends the paths to the open window. It retries for a few seconds: when
/// several PDFs are opened at once, the first window may still be starting.
fn forward(info: &Path, paths: &[PathBuf]) -> bool {
    let mut abs = Vec::new();
    for p in paths {
        let Ok(a) = std::path::absolute(p) else { return false };
        let Some(s) = a.to_str() else { return false };
        if s.contains(['\n', '\r']) {
            return false;
        }
        abs.push(s.to_string());
    }
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if let Some((port, token, pid)) = read_info(info) {
            // The window we hand the files to may come to the front.
            allow_foreground(pid);
            if send(port, &token, &abs) {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn send(port: u16, token: &str, paths: &[String]) -> bool {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(400)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(3)));
    let mut msg = format!("{MAGIC}\t{token}\n");
    for p in paths {
        msg.push_str(p);
        msg.push('\n');
    }
    msg.push_str("END\n");
    if s.write_all(msg.as_bytes()).is_err() {
        return false;
    }
    let mut reply = [0u8; 3];
    s.read_exact(&mut reply).is_ok() && &reply == b"OK\n"
}

/// Windows only lets the program in front pass the focus on: this process
/// (the one Explorer just launched) lets the open window come forward.
#[cfg(windows)]
fn allow_foreground(pid: u32) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn AllowSetForegroundWindow(pid: u32) -> i32;
    }
    // SAFETY: plain Win32 call with a number; it only grants permission.
    unsafe {
        AllowSetForegroundWindow(pid);
    }
}

#[cfg(not(windows))]
fn allow_foreground(_pid: u32) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hands_paths_to_the_server() {
        let dir = std::env::temp_dir().join(format!("cota-instancia-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lock = File::create(dir.join("instance.lock")).unwrap();
        lock.try_lock().unwrap();
        let info = dir.join("instance.txt");
        let server = serve(lock, &info).expect("server");
        let (tx, rx) = std::sync::mpsc::channel();
        server.run(move |p| {
            let _ = tx.send(p);
        });

        let pdf = dir.join("plano 1.pdf");
        assert!(forward(&info, std::slice::from_ref(&pdf)));
        let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(got, vec![std::path::absolute(&pdf).unwrap()]);

        // A wrong key is refused and nothing is delivered.
        let (port, _, _) = read_info(&info).unwrap();
        assert!(!send(port, &"0".repeat(32), &["C:/x.pdf".into()]));
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_lock_fails_while_first_is_held() {
        let p = std::env::temp_dir().join(format!("cota-lock-{}.lock", std::process::id()));
        let a = File::create(&p).unwrap();
        a.try_lock().unwrap();
        let b = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
        assert!(b.try_lock().is_err());
        drop(a);
        assert!(b.try_lock().is_ok());
        drop(b);
        let _ = std::fs::remove_file(&p);
    }
}
