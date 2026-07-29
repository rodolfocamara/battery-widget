//! Alerta sonoro no Linux.
//!
//! No audio dependency in the binary: this delegates to tools the session
//! already has. `canberra-gtk-play` plays the theme sound (the closest
//! equivalent of Windows' "SystemHand" alias); failing that, it falls back
//! to `paplay` with the freedesktop theme file.

use std::process::{Command, Stdio};

const THEME_SOUND: &str = "dialog-warning";
const FALLBACK_FILE: &str = "/usr/share/sounds/freedesktop/stereo/dialog-warning.oga";

pub fn play_alert_once() {
    if spawn("canberra-gtk-play", &["-i", THEME_SOUND]) {
        return;
    }
    if spawn("paplay", &[FALLBACK_FILE]) {
        return;
    }
    crate::log::write("sound: no player available (canberra-gtk-play/paplay)");
}

fn spawn(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}
