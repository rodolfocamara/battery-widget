//! The line between what is widget logic and what is operating system.
//!
//! Each platform exposes the same submodules with the same signatures, and
//! the rest of the code calls `platform::<area>::<fn>` without knowing where
//! it is running:
//!
//! | submodule | Windows                          | Linux                          |
//! |-----------|----------------------------------|--------------------------------|
//! | `devbatt` | SetupDi + DEVPKEY do stack BT    | BlueZ (D-Bus) + power_supply   |
//! | `hidpp`   | CreateFile/ReadFile overlapped   | /dev/hidraw + poll()           |
//! | `ble`     | WinRT AdvertisementWatcher       | BlueZ discovery + ServiceData  |
//! | `audio`   | IMMDeviceEnumerator/IPolicyConfig| wpctl / pactl                  |
//! | `sound`   | PlaySoundW                       | canberra / paplay              |
//! | `time`    | GetLocalTime                     | localtime_r                    |
//!
//! What is *not* here is the drawing: the renderer is single-source code
//! painting into a BGRA buffer, and only the presentation of that buffer
//! (UpdateLayeredWindow vs wl_shm) is platform-specific.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use self::linux::*;

/// Result of the system battery poll for one config slot.
///
/// The distinction between "no reading" and "offline" is the heart of the
/// rule this app is built on: a paired but powered-off device keeps its last
/// value in the OS records, and showing that is worse than showing nothing.
/// Only `offline` — active confirmation that the device exists and is not
/// connected — authorises removing the cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotPoll {
    /// Battery (0–100) of the slot's first CONNECTED device, if any.
    pub percent: Option<i8>,
    /// The device is plugged in. Not every source knows this: the Windows
    /// DEVPKEY does not expose it, and neither does `org.bluez.Battery1` — but
    /// the kernel's `power_supply` does, and that is what lights the charging
    /// animation for the mouse on Linux.
    pub charging: bool,
    /// true when the slot's device is known (paired) but no instance of it is
    /// connected.
    pub offline: bool,
}

/// Local time, broken down — enough for the log and for the LED auto-off
/// rule, without dragging in a date crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub millis: u16,
}

impl LocalTime {
    /// Day key used for "have I already applied auto-off today?".
    pub fn day_key(&self) -> u32 {
        (self.year as u32) * 10_000 + (self.month as u32) * 100 + self.day as u32
    }

    /// Minutes since midnight.
    pub fn minutes_of_day(&self) -> u16 {
        self.hour as u16 * 60 + self.minute as u16
    }
}
