//! System battery poll on Linux — the equivalent of Windows' `winbatt`, with
//! the same guarantees.
//!
//! Two complementary sources:
//!
//! * **BlueZ** (`org.bluez.Battery1`) — covers headsets and peripherals
//!   connected over Bluetooth. It is the only source that can tell "paired and
//!   powered off" from "unknown", so it is the one that produces the `offline`
//!   signal.
//! * **sysfs `power_supply`** — the kernel creates a node with `scope=Device`
//!   for peripherals whose driver reports a battery (`hid-logitech-hidpp` does
//!   this for the MX Master). The node *disappears* when the device
//!   disconnects, so its absence here proves nothing — hence it never produces
//!   `offline`.
//!
//! The machine's own battery (`scope=System`) is ignored on purpose: this
//! widget is about peripherals, and the desktop already shows the laptop's.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use crate::platform::SlotPoll;

const POWER_SUPPLY: &str = "/sys/class/power_supply";

/// A peripheral battery exposed by the kernel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SysfsBattery {
    /// Model name, lowercased, to match against the config patterns.
    pub name: String,
    pub percent: i8,
    pub charging: bool,
}

/// Enumerates the peripheral batteries in `/sys/class/power_supply`.
pub fn sysfs_batteries() -> Vec<SysfsBattery> {
    let Ok(entries) = std::fs::read_dir(POWER_SUPPLY) else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|entry| read_sysfs_battery(&entry.path()))
        .collect()
}

fn read_sysfs_battery(dir: &Path) -> Option<SysfsBattery> {
    // scope=Device separates peripherals from the computer's own battery.
    if read_attr(dir, "scope")?.to_lowercase() != "device" {
        return None;
    }
    let name = read_attr(dir, "model_name")
        .or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()))?
        .to_lowercase();
    let percent: i8 = read_attr(dir, "capacity")?.parse().ok()?;
    let charging = read_attr(dir, "status")
        .map(|s| s.eq_ignore_ascii_case("charging") || s.eq_ignore_ascii_case("full"))
        .unwrap_or(false);
    Some(SysfsBattery { name, percent: percent.clamp(0, 100), charging })
}

fn read_attr(dir: &Path, attr: &str) -> Option<String> {
    std::fs::read_to_string(PathBuf::from(dir).join(attr))
        .ok()
        .map(|s| s.trim().to_string())
}

thread_local! {
    /// Opening the system bus connection is expensive (socket, SASL, Hello)
    /// and the poll runs every 30 s — reopening it each time was pure waste. It
    /// lives on the poll thread, the only one that calls this.
    static BLUEZ: RefCell<Option<super::bluez::Bluez>> = const { RefCell::new(None) };
}

/// Matches the system sources against the config slots' patterns.
///
/// `patterns` deve vir em lowercase (o config normaliza no parse).
pub fn poll_all(patterns: &[String]) -> Vec<SlotPoll> {
    let bluez_devices = BLUEZ.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = super::bluez::Bluez::connect();
        }
        let devices = slot.as_ref().map(|b| b.devices()).unwrap_or_default();
        // An empty list means either the bus went away or no device is known.
        // Dropping the connection covers the first case; in the second the cost
        // is one reconnect every 30 s, which is cheap.
        if devices.is_empty() {
            *slot = None;
        }
        devices
    });
    let sysfs = sysfs_batteries();
    poll_all_from(patterns, &bluez_devices, &sysfs)
}

/// The join as pure logic — testable without D-Bus or sysfs.
pub fn poll_all_from(
    patterns: &[String],
    bluez_devices: &[super::bluez::Device],
    sysfs: &[SysfsBattery],
) -> Vec<SlotPoll> {
    patterns
        .iter()
        .map(|pattern| {
            let matching: Vec<&super::bluez::Device> = bluez_devices
                .iter()
                .filter(|d| d.name.contains(pattern.as_str()))
                .collect();
            let connected: Vec<&&super::bluez::Device> =
                matching.iter().filter(|d| d.connected).collect();

            // The kernel node carries more than BlueZ does (charging as well as
            // level) and only exists while the device is connected, so when it
            // shows up it is the preferred source.
            let from_kernel = sysfs.iter().find(|b| b.name.contains(pattern.as_str()));

            // Only readings from connected devices get in: a paired offline one
            // keeps its last value, and showing that is the "ghost battery".
            let percent = from_kernel.map(|b| b.percent).or_else(|| {
                connected.iter().find_map(|d| d.battery).map(|p| p.min(100) as i8)
            });

            SlotPoll {
                percent,
                charging: from_kernel.map(|b| b.charging).unwrap_or(false),
                // Known to BlueZ, no instance connected, and the kernel does not
                // expose a battery for it either.
                offline: !matching.is_empty() && connected.is_empty() && from_kernel.is_none(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::bluez::Device;

    fn bt(name: &str, connected: bool, battery: Option<u8>) -> Device {
        Device { name: name.into(), connected, battery, fast_pair: None, rssi: None }
    }

    #[test]
    fn connected_device_reports_percent() {
        let devices = [bt("mx master 3s", true, Some(45))];
        let r = poll_all_from(&["mx master".into()], &devices, &[]);
        assert_eq!(r[0], SlotPoll { percent: Some(45), charging: false, offline: false });
    }

    /// The central rule: paired but powered off is not a reading, it is offline.
    #[test]
    fn paired_but_disconnected_is_offline_without_percent() {
        let devices = [bt("soundcore liberty 4 pro", false, Some(80))];
        let r = poll_all_from(&["soundcore liberty 4 pro".into()], &devices, &[]);
        assert_eq!(r[0], SlotPoll { percent: None, charging: false, offline: true });
    }

    #[test]
    fn unknown_device_is_neither_reading_nor_offline() {
        let r = poll_all_from(&["nao existe".into()], &[], &[]);
        assert_eq!(r[0], SlotPoll { percent: None, charging: false, offline: false });
    }

    #[test]
    fn falls_back_to_sysfs_when_bluez_has_no_battery() {
        let devices = [bt("mx master 3s", true, None)];
        let sysfs = [SysfsBattery { name: "mx master 3s".into(), percent: 45, charging: false }];
        let r = poll_all_from(&["mx master".into()], &devices, &sysfs);
        assert_eq!(r[0], SlotPoll { percent: Some(45), charging: false, offline: false });
    }

    /// A peripheral on a Lightspeed receiver does not appear in BlueZ, only in
    /// sysfs — and in that case there is no offline state to report.
    #[test]
    fn sysfs_only_device_is_not_offline() {
        let sysfs = [SysfsBattery { name: "g915 tkl".into(), percent: 70, charging: false }];
        let r = poll_all_from(&["g915".into()], &[], &sysfs);
        assert_eq!(r[0], SlotPoll { percent: Some(70), charging: false, offline: false });
    }

    /// A device disconnected in BlueZ that still has a sysfs node (the kernel
    /// has not removed it yet) must not be declared offline.
    #[test]
    fn sysfs_presence_suppresses_offline() {
        let devices = [bt("mx master 3s", false, None)];
        let sysfs = [SysfsBattery { name: "mx master 3s".into(), percent: 45, charging: false }];
        let r = poll_all_from(&["mx master".into()], &devices, &sysfs);
        assert_eq!(r[0], SlotPoll { percent: Some(45), charging: false, offline: false });
    }

    #[test]
    fn prefers_connected_instance_when_device_is_paired_twice() {
        // Two Easy-Switch channels of the same mouse: one connected, one not.
        let devices = [bt("mx master 3s", false, Some(10)), bt("mx master 3s", true, Some(45))];
        let r = poll_all_from(&["mx master".into()], &devices, &[]);
        assert_eq!(r[0], SlotPoll { percent: Some(45), charging: false, offline: false });
    }
}
