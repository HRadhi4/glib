//! Starts Glib: a small local connection (127.0.0.1 only) plus the app window.
//!
//! Built to start reliably on ordinary Windows PCs:
//! - everything is logged to the data folder, and a start-up failure is shown in a message box;
//! - if the usual port is taken or reserved (Docker, WSL and Hyper-V often reserve port ranges),
//!   Glib picks a free one and remembers it, so a second launch finds the running copy;
//! - Glib closes by itself once its window is closed and no work is running.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod jobs;
mod recorder;
mod server;

use glib_core::config;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

const PREFERRED_PORT: u16 = 8756;

pub fn log(msg: &str) {
    let line = format!("[{:.0}] {msg}\n", glib_core::store::now_s());
    eprint!("{line}");
    let f = config::data_dir().join("glib.log");
    if f.metadata().map(|m| m.len() > 2_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&f, f.with_extension("old.log"));
    }
    if let Ok(mut h) = std::fs::OpenOptions::new().create(true).append(true).open(f) {
        let _ = h.write_all(line.as_bytes());
    }
}

/// A plain Windows message box (only the log elsewhere).
fn message(text: &str, title: &str) {
    log(&format!("[message] {title}: {text}"));
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn MessageBoxW(hwnd: *mut core::ffi::c_void, text: *const u16, caption: *const u16, kind: u32) -> i32;
        }
        let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (t, c) = (w(text), w(title));
        unsafe {
            MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), 0x40);
        }
    }
}

fn port_file() -> std::path::PathBuf {
    config::data_dir().join("glib.port")
}

fn is_glib(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(800)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_millis(1500)));
    if s.write_all(b"GET /api/hello HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n").is_err() {
        return false;
    }
    let mut b = String::new();
    let _ = s.read_to_string(&mut b);
    b.contains("\"glib\"")
}

fn in_use(port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_millis(300)).is_ok()
}

/// A listener on the usual port, or the next free one, or any port Windows offers.
fn listen() -> std::io::Result<TcpListener> {
    for port in PREFERRED_PORT..PREFERRED_PORT + 40 {
        if in_use(port) {
            continue; // something already answers here (another program may share the port)
        }
        if let Ok(l) = TcpListener::bind(("127.0.0.1", port)) {
            return Ok(l);
        }
    }
    TcpListener::bind(("127.0.0.1", 0))
}

/// Open Glib in its own window (Edge or Chrome app mode); fall back to the normal browser.
fn open_window(url: &str) {
    if std::env::var_os("GLIB_NO_WINDOW").is_some() {
        return;
    }
    let mut candidates: Vec<std::path::PathBuf> = vec![];
    for var in ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(var) {
            let b = std::path::PathBuf::from(base);
            candidates.push(b.join("Microsoft").join("Edge").join("Application").join("msedge.exe"));
            candidates.push(b.join("Google").join("Chrome").join("Application").join("chrome.exe"));
        }
    }
    for exe in candidates.iter().filter(|p| p.exists()) {
        if std::process::Command::new(exe).arg(format!("--app={url}")).arg("--window-size=1280,860").spawn().is_ok() {
            log(&format!("window: {}", exe.display()));
            return;
        }
    }
    log("window: default browser");
    let opener = if cfg!(windows) { ("cmd", vec!["/C", "start", "", url]) } else if cfg!(target_os = "macos") { ("open", vec![url]) } else { ("xdg-open", vec![url]) };
    let mut cmd = std::process::Command::new(opener.0);
    cmd.args(opener.1);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // no console window flashing up
    }
    let _ = cmd.spawn();
}

/// Close quietly once the window has been closed and no work is running. A closing window says
/// goodbye; if it never does (crash, power cut), give up after a long silence. Minimised windows
/// are slowed down by Windows, so silence alone must be long.
fn watch() {
    loop {
        std::thread::sleep(Duration::from_secs(5));
        if recorder::on() || jobs::busy() {
            continue;
        }
        let s = server::SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if !s.ever {
            continue;
        }
        let now = server::now();
        let quiet = now - s.t;
        if (s.bye > 0.0 && now - s.bye > 20.0 && quiet > 20.0) || quiet > 20.0 * 60.0 {
            log("window closed: stopping");
            std::process::exit(0);
        }
    }
}

fn run() -> Result<(), String> {
    config::ensure_dirs();
    log(&format!("=== Glib {} starting", env!("CARGO_PKG_VERSION")));
    // a copy of Glib is already running: just show its window
    let saved = std::fs::read_to_string(port_file()).ok().and_then(|t| t.trim().parse::<u16>().ok());
    for port in saved.into_iter().chain(std::iter::once(PREFERRED_PORT)) {
        if is_glib(port) {
            log(&format!("already running on port {port}"));
            open_window(&format!("http://127.0.0.1:{port}/"));
            return Ok(());
        }
    }
    let listener = listen().map_err(|e| format!("the local connection could not be opened ({e})"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let server = tiny_http::Server::from_listener(listener, None).map_err(|e| e.to_string())?;
    std::fs::write(port_file(), port.to_string()).map_err(|e| e.to_string())?;
    log(&format!("port {port}"));
    server::SEEN.lock().unwrap_or_else(|e| e.into_inner()).t = server::now();
    std::thread::spawn(watch);
    open_window(&format!("http://127.0.0.1:{port}/"));
    server::serve(server);
    Ok(())
}

fn main() {
    std::panic::set_hook(Box::new(|info| log(&format!("panic: {info}"))));
    if let Err(e) = run() {
        let logf = config::data_dir().join("glib.log");
        message(&format!("Glib could not start.\n\nWhat happened: {e}\n\nThe details are saved in:\n{}\n\nPlease send that file so the problem can be fixed.",
                         logf.display()), "Glib could not start");
    }
}
