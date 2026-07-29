use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

const MAX_BYTES: u64 = 1_000_000;

static LOG: Mutex<Option<File>> = Mutex::new(None);

pub fn init() {
    if !enabled() {
        return;
    }
    let Some(path) = log_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) >= MAX_BYTES {
        let _ = std::fs::write(&path, "");
    }
    if let Ok(mut guard) = LOG.lock() {
        *guard = OpenOptions::new().create(true).append(true).open(&path).ok();
    }
}

pub fn write(msg: &str) {
    #[cfg(test)]
    eprintln!("[LOG] {msg}");

    if let Ok(mut guard) = LOG.lock() {
        if let Some(file) = guard.as_mut() {
            let t = crate::platform::time::local_time();
            let _ = writeln!(
                file,
                "{:02}:{:02}:{:02}.{:03} {}",
                t.hour, t.minute, t.second, t.millis, msg
            );
        }
    }
}

/// Bytes as space-separated hex. This was copy-pasted in five places
/// (payload de Fast Pair, dumps do probe, erro de HID++).
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn enabled() -> bool {
    cfg!(debug_assertions)
        || std::env::var_os("BATTERY_WIDGET_LOG").as_deref() == Some(std::ffi::OsStr::new("1"))
}

/// Windows: `%LOCALAPPDATA%\BatteryWidget\app.log`.
/// Linux: `$XDG_STATE_HOME/battery-widget/app.log`, defaulting to
/// `~/.local/state` per the XDG spec — where application logs belong.
fn log_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let mut p = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
        p.push("BatteryWidget");
        p.push("app.log");
        Some(p)
    }
    #[cfg(target_os = "linux")]
    {
        let mut p = match std::env::var_os("XDG_STATE_HOME") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => {
                let mut home = PathBuf::from(std::env::var_os("HOME")?);
                home.push(".local");
                home.push("state");
                home
            }
        };
        p.push("battery-widget");
        p.push("app.log");
        Some(p)
    }
}
