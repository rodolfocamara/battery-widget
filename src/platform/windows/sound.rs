//! Alerta sonoro no Windows.

use windows::core::w;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC};

/// Plays the system "critical stop" sound. Beep() proved unreliable on
/// modern Windows (it depends on legacy PC-speaker drivers that may not be
/// there); PlaySound goes through the normal audio stack and obeys system volume.
pub fn play_alert_once() {
    unsafe {
        let _ = PlaySoundW(w!("SystemHand"), None, SND_ALIAS | SND_ASYNC);
    }
}
