//! Audio output on Linux, through `pactl` (PipeWire or PulseAudio).
//!
//! Windows needs the undocumented `IPolicyConfig` COM interface just to change
//! the default device. Here the operation is officially supported, so instead
//! of linking against the PipeWire API this module calls the command-line tool
//! that ships with the sound server: no dependency in the binary, and it works
//! the same on both servers.
//!
//! One behavioural difference from Windows needs an explicit fix: there,
//! changing the default endpoint drags along streams that are already playing;
//! here `set-default-sink` only affects *future* streams. So the toggle moves
//! the existing sink-inputs right after — without that, the video already
//! playing would stay on the old device.

use std::process::Command;

use crate::audio::{classify, toggle_targets, AudioOutputKind};
use crate::config::Config;

/// An audio destination the sound server knows about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sink {
    pub name: String,
    pub description: String,
}

impl Sink {
    /// The text matched against the config patterns. It joins description and
    /// name because each carries part of the identity: the description has the
    /// commercial name ("LG HDR 4K"), the name has the transport
    /// ("bluez_output.<address>.1").
    fn haystack(&self) -> String {
        format!("{} {}", self.description, self.name).to_lowercase()
    }
}

pub fn get_current_output(cfg: &Config) -> AudioOutputKind {
    let Some(default_name) = run(&["get-default-sink"]) else {
        return AudioOutputKind::Unknown;
    };
    let default_name = default_name.trim();
    let sinks = sinks();
    let Some(sink) = sinks.iter().find(|s| s.name == default_name) else {
        // Without the sink in the list we can still classify by the raw name.
        return classify(&default_name.to_lowercase(), cfg);
    };
    classify(&sink.haystack(), cfg)
}

pub fn toggle_output(cfg: &Config) -> bool {
    let current = get_current_output(cfg);
    let targets = toggle_targets(current, cfg);
    let sinks = sinks();
    let default_now = run(&["get-default-sink"]).map(|s| s.trim().to_string());

    for pattern in &targets {
        let Some(target) = sinks.iter().find(|s| s.haystack().contains(pattern.as_str())) else {
            crate::log::write(&format!("toggle_output: '{pattern}' has no sink; trying the next"));
            continue;
        };
        // When the preferred target does not exist (headset off), the fallback
        // may be the device we are already on. Redoing the work here is not
        // harmless: moving a playing stream to the same sink can produce an
        // audible hiccup.
        if default_now.as_deref() == Some(target.name.as_str()) {
            crate::log::write(&format!(
                "toggle_output: already on {} — nothing to do",
                target.description
            ));
            return false;
        }
        if run(&["set-default-sink", &target.name]).is_none() {
            crate::log::write("toggle_output: set-default-sink falhou");
            continue;
        }
        move_active_streams(&target.name);
        crate::log::write(&format!(
            "toggle_output: {current:?} -> {} ({})",
            target.description, target.name
        ));
        return true;
    }

    crate::log::write(&format!(
        "toggle_output: no sink matches {targets:?} (candidates: {})",
        sinks.iter().map(|s| s.description.as_str()).collect::<Vec<_>>().join(" | ")
    ));
    false
}

/// Moves already-playing streams to the new destination, reproducing what
/// Windows does on its own when the default endpoint changes.
fn move_active_streams(sink_name: &str) {
    let Some(list) = run(&["list", "short", "sink-inputs"]) else { return };
    for line in list.lines() {
        let Some(id) = line.split_whitespace().next() else { continue };
        let _ = run(&["move-sink-input", id, sink_name]);
    }
}

/// Enumera os sinks parseando `pactl list sinks`.
pub fn sinks() -> Vec<Sink> {
    run(&["list", "sinks"]).map(|out| parse_sinks(&out)).unwrap_or_default()
}

/// Used only for startup diagnostics — parity with the Windows endpoint
/// enumeration.
pub fn list_all_endpoints() -> Vec<(String, u32)> {
    sinks().into_iter().map(|s| (format!("{} [{}]", s.description, s.name), 1)).collect()
}

/// Parser for `pactl list sinks`: blocks opened by "Sink #N", with indented
/// "Name:" and "Description:" lines.
fn parse_sinks(output: &str) -> Vec<Sink> {
    let mut sinks = Vec::new();
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;

    let mut flush = |name: &mut Option<String>, description: &mut Option<String>| {
        if let Some(n) = name.take() {
            sinks.push(Sink { name: n, description: description.take().unwrap_or_default() });
        } else {
            *description = None;
        }
    };

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Sink #") {
            flush(&mut name, &mut description);
        } else if let Some(v) = trimmed.strip_prefix("Name:") {
            name = Some(v.trim().to_string());
        } else if let Some(v) = trimmed.strip_prefix("Description:") {
            description = Some(v.trim().to_string());
        }
    }
    flush(&mut name, &mut description);
    sinks
}

fn run(args: &[&str]) -> Option<String> {
    let output = Command::new("pactl").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real excerpt of `pactl list sinks` from the development machine.
    const SAMPLE: &str = "Sink #53\n\
        \tState: SUSPENDED\n\
        \tName: alsa_output.pci-0000_01_00.1.hdmi-stereo\n\
        \tDescription: LG HDR 4K Digital Stereo (HDMI)\n\
        Sink #71\n\
        \tState: SUSPENDED\n\
        \tName: alsa_output.usb-Focusrite_Vocaster_One_USB-00.HiFi__USB1__sink\n\
        \tDescription: Vocaster One USB Video Call\n";

    #[test]
    fn parses_name_and_description_pairs() {
        let sinks = parse_sinks(SAMPLE);
        assert_eq!(sinks.len(), 2);
        assert_eq!(sinks[0].name, "alsa_output.pci-0000_01_00.1.hdmi-stereo");
        assert_eq!(sinks[0].description, "LG HDR 4K Digital Stereo (HDMI)");
        assert_eq!(sinks[1].description, "Vocaster One USB Video Call");
    }

    #[test]
    fn empty_output_yields_no_sinks() {
        assert!(parse_sinks("").is_empty());
    }

    /// The monitor is recognised by its description, not by the sink name — the
    /// ALSA name contains no "LG" anywhere.
    #[test]
    fn haystack_matches_config_pattern_from_description() {
        let sinks = parse_sinks(SAMPLE);
        let cfg = Config { primary: "soundcore".into(), secondary: "LG".into(), ..Config::default() };
        assert_eq!(classify(&sinks[0].haystack(), &cfg), AudioOutputKind::Monitor);
        assert_eq!(classify(&sinks[1].haystack(), &cfg), AudioOutputKind::Unknown);
    }

    /// A Bluetooth headset matches by sink name (bluez_output…) even when the
    /// description comes back generic.
    #[test]
    fn haystack_also_matches_from_sink_name() {
        let sink = Sink {
            name: "bluez_output.AA_BB_CC_00_11_22.soundcore_liberty_4_pro".into(),
            description: "Headset".into(),
        };
        let cfg = Config { primary: "soundcore".into(), secondary: "LG".into(), ..Config::default() };
        assert_eq!(classify(&sink.haystack(), &cfg), AudioOutputKind::Headset);
    }
}
