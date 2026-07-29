//! Audio output classification — the platform-agnostic part.
//!
//! The widget only needs to know whether the current output is the headset
//! (primary) or the monitor (secondary), to pick the icon and to know what
//! "the other one" is when toggling. Finding and changing the default device
//! is the job of
//! `platform::audio`.

use crate::config::Config;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioOutputKind {
    Unknown,
    Headset,
    Monitor,
}

/// Matches an endpoint name (already lowercased) against the config patterns.
pub fn classify(name: &str, cfg: &Config) -> AudioOutputKind {
    if name.contains(&cfg.primary.to_lowercase()) {
        AudioOutputKind::Headset
    } else if name.contains(&cfg.secondary.to_lowercase()) {
        AudioOutputKind::Monitor
    } else {
        AudioOutputKind::Unknown
    }
}

/// Ordem de tentativa do toggle: o oposto do atual primeiro, o outro como
/// reserva.
///
/// The fallback exists because the current output may be neither of the two
/// configured ones — here the default is often a USB audio interface. In that
/// case the click should land on the headset or the monitor, whichever is
/// available, rather than failing and leaving audio where it was. Without it,
/// the button simply did nothing while the headset was off.
pub fn toggle_targets(current: AudioOutputKind, cfg: &Config) -> [String; 2] {
    let primary = cfg.primary.to_lowercase();
    let secondary = cfg.secondary.to_lowercase();
    match current {
        AudioOutputKind::Headset => [secondary, primary],
        // Coming from the monitor or from an unrelated device, the headset is
        // the first
        // escolha; se ele estiver desligado, o monitor atende.
        AudioOutputKind::Monitor | AudioOutputKind::Unknown => [primary, secondary],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config {
            primary: "soundcore Liberty 4 Pro".into(),
            secondary: "LG".into(),
            ..Config::default()
        }
    }

    #[test]
    fn matches_primary_and_secondary_case_insensitively() {
        assert_eq!(classify("soundcore liberty 4 pro", &cfg()), AudioOutputKind::Headset);
        assert_eq!(classify("lg hdr 4k", &cfg()), AudioOutputKind::Monitor);
    }

    #[test]
    fn unrelated_endpoint_is_unknown() {
        assert_eq!(classify("vocaster one usb", &cfg()), AudioOutputKind::Unknown);
    }

    #[test]
    fn toggle_from_headset_prefers_monitor() {
        let t = toggle_targets(AudioOutputKind::Headset, &cfg());
        assert_eq!(t[0], "lg");
        assert_eq!(t[1], "soundcore liberty 4 pro");
    }

    #[test]
    fn toggle_from_monitor_prefers_headset() {
        let t = toggle_targets(AudioOutputKind::Monitor, &cfg());
        assert_eq!(t[0], "soundcore liberty 4 pro");
    }

    /// The case that motivated the fallback: output on a device that is
    /// neither of the two. The click has to get out of there regardless.
    #[test]
    fn toggle_from_unknown_offers_both() {
        let t = toggle_targets(AudioOutputKind::Unknown, &cfg());
        assert_eq!(t[0], "soundcore liberty 4 pro");
        assert_eq!(t[1], "lg");
    }
}
