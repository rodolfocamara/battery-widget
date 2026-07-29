//! Toggle da fita de LED (ROBOBLOQ / DX-LIGHT Quiklight) delegando ao script
//! Python do dotfiles.
//!
//! The script talks HID straight to the strip through `python-hid`, which is
//! cross-platform — only the interpreter changes (`pythonw.exe` on Windows so
//! no console opens, `python3` on Linux). It stays fire-and-forget: the
//! processo aplica a cor e sai sozinho em ~1s.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// Applies (or clears, with `off`) the static colour. Returns whether the
/// process started.
pub fn apply(interpreter: &Path, script: &Path, off: bool) -> bool {
    if !interpreter.exists() {
        crate::log::write(&format!(
            "quicklight: interpreter not found at {}",
            interpreter.display()
        ));
        return false;
    }
    if !script.exists() {
        crate::log::write(&format!("quicklight: script not found at {}", script.display()));
        return false;
    }
    // `spawn` succeeds even when the script dies right after — that is how a
    // `ModuleNotFoundError: hid` became "LED toggled" in the log, with an icon
    // changing colour while the LED did not. Confirming the dependency once is
    // cheap and keeps the UI from lying.
    if !interpreter_can_drive_leds(interpreter) {
        return false;
    }
    let mut cmd = Command::new(interpreter);
    cmd.arg(script);
    if off {
        cmd.arg("--off");
    }
    hide_console(&mut cmd);
    match cmd.spawn() {
        Ok(_child) => {
            crate::log::write(&format!("quicklight: disparado (off={off})"));
            true
        }
        Err(e) => {
            crate::log::write(&format!("quicklight: spawn falhou: {e}"));
            false
        }
    }
}

/// Can the interpreter import the `hid` module? Tested once per run: the
/// answer would only change with a package install, and a widget restart is
/// expected after one of those anyway.
fn interpreter_can_drive_leds(interpreter: &Path) -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| {
        let ok = Command::new(interpreter)
            .args(["-c", "import hid"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            crate::log::write(&format!(
                "quicklight: {} cannot import the 'hid' module — \
                 install python-hidapi; the LED button stays inert",
                interpreter.display()
            ));
        }
        ok
    })
}

/// No Windows, impede o flash de janela de console do processo filho.
#[cfg(windows)]
fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_cmd: &mut Command) {}
