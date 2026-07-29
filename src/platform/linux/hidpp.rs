//! HID++ transport on Linux: finds the hidraw interfaces of Logitech devices
//! and exchanges reports with read/write + poll().
//!
//! The protocol lives in `crate::hidpp`. Two differences from Windows:
//!
//! 1. A single fd carries both report IDs. The Lightspeed receiver's
//!    descriptor declares `85 10` (short) and `85 11` (long) on the same
//!    vendor collection, so the pair of handles Win32 requires does not exist.
//! 2. The HID++ interface has no fixed number — on Windows it was MI_01, here
//!    the C545 exposes it on interface 02. So detection reads the *report
//!    descriptor* and looks for a vendor collection (usage page 0xFF00 or
//!    0xFF43) declaring report 0x11, instead of matching an interface number.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

use crate::config::DeviceSlot;
use crate::hidpp::{
    Endpoint, Transport, LONG_LEN, REPORT_LONG, VID_LOGITECH,
};

/// Diagnostics: for every live device on every receiver, list the complete
/// feature table.
pub fn dump_features() -> Vec<(u8, Vec<crate::hidpp::FeatureEntry>)> {
    let mut out = Vec::new();
    for endpoint in open_endpoints() {
        for dev_idx in 1..=6u8 {
            let table = endpoint.feature_table(dev_idx);
            if !table.is_empty() {
                out.push((dev_idx, table));
            }
        }
    }
    out
}

pub fn poll(slots: &[DeviceSlot]) -> Vec<Option<(i8, bool)>> {
    crate::hidpp::poll_endpoints(slots, open_endpoints())
}

/// A hidraw node that might speak HID++.
struct Candidate {
    node: PathBuf,
    /// Key of the physical device: keeps two interfaces of the same dongle
    /// from being opened as if they were separate receivers.
    group_key: String,
    product: u16,
    /// Bus HID: 0x0003 = USB, 0x0005 = Bluetooth.
    bus: u16,
}

fn open_endpoints() -> Vec<Endpoint<HidrawTransport>> {
    let mut candidates: Vec<Candidate> = Vec::new();
    let Ok(entries) = std::fs::read_dir("/sys/class/hidraw") else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let sys = entry.path();
        let Some(name) = sys.file_name().and_then(|n| n.to_str()).map(String::from) else {
            continue;
        };
        let device = sys.join("device");
        let Some((bus, vendor, product)) = read_hid_id(&device) else { continue };
        if vendor != VID_LOGITECH {
            continue;
        }
        // Only the collection that actually carries the protocol matters.
        let Ok(descriptor) = std::fs::read(device.join("report_descriptor")) else { continue };
        if !declares_hidpp(&descriptor) {
            continue;
        }
        crate::log::write(&format!(
            "hidpp: {name} vid={vendor:04X} pid={product:04X} bus={bus:04X} fala HID++"
        ));
        candidates.push(Candidate {
            node: PathBuf::from("/dev").join(&name),
            group_key: physical_device_key(&device),
            product,
            bus,
        });
    }

    // One endpoint per physical device.
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for c in candidates {
        if seen.contains(&c.group_key) {
            continue;
        }
        let Some(transport) = HidrawTransport::open(&c.node) else { continue };
        seen.push(c.group_key);
        // Logitech receiver: PIDs 0xC5xx, with device indexes 1..=6. Anything
        // else (Bluetooth included) is a direct device, which only answers at
        // index 0xFF.
        let is_receiver = c.bus == 0x0003 && (c.product & 0xFF00) == 0xC500;
        out.push(Endpoint::new(transport, !is_receiver));
    }
    out
}

/// Reads `HID_ID=bus:vendor:product` from the uevent of the hidraw's parent.
fn read_hid_id(device: &Path) -> Option<(u16, u16, u16)> {
    let uevent = std::fs::read_to_string(device.join("uevent")).ok()?;
    let line = uevent.lines().find_map(|l| l.strip_prefix("HID_ID="))?;
    let mut parts = line.split(':');
    let bus = u16::from_str_radix(parts.next()?.trim(), 16).ok()?;
    // Vendor and product come as 8 digits (0000046D) — parse as u32, then truncate.
    let vendor = u32::from_str_radix(parts.next()?.trim(), 16).ok()? as u16;
    let product = u32::from_str_radix(parts.next()?.trim(), 16).ok()? as u16;
    Some((bus, vendor, product))
}

/// Identity of the physical device behind a HID interface, used to avoid
/// opening two interfaces of the same dongle as if they were separate
/// receivers.
///
/// Walking up the sysfs path does *not* work: for USB the path is
/// `.../3-7.2/3-7.2:1.2/0003:046D:C545.0004` and two levels up gives the
/// device, but for Bluetooth it is `/sys/devices/virtual/misc/uhid/...`, and
/// two levels up gives `/sys/devices/virtual/misc` — common to *every* uhid
/// device on the machine, which merged distinct peripherals into one key and
/// dropped the second.
///
/// The uevent already carries the right identity:
///   * `HID_UNIQ` is the device address (unique per Bluetooth peripheral);
///   * `HID_PHYS` is `usb-0000:00:14.0-7.2/inputN` over USB, where only the
///     `/inputN` suffix separates interfaces of the same dongle — and it is the
///     *adapter* address over Bluetooth, which is why it would not be enough on
///     its own.
fn physical_device_key(device: &Path) -> String {
    let uevent = std::fs::read_to_string(device.join("uevent")).unwrap_or_default();
    key_from_uevent(&uevent).unwrap_or_else(|| {
        // With no identity in the uevent, the node itself is already unique (it
        // only loses the grouping between interfaces of the same dongle).
        std::fs::canonicalize(device)
            .unwrap_or_else(|_| device.to_path_buf())
            .to_string_lossy()
            .into_owned()
    })
}

/// The pure part of the rule above, so it is testable without sysfs.
fn key_from_uevent(uevent: &str) -> Option<String> {
    let field = |name: &str| {
        uevent
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    if let Some(uniq) = field("HID_UNIQ=") {
        return Some(uniq.to_string());
    }
    let phys = field("HID_PHYS=")?;
    Some(phys.rsplit_once("/input").map(|(base, _)| base).unwrap_or(phys).to_string())
}

/// Walks a HID report descriptor looking for a vendor collection (usage page
/// 0xFF00 / 0xFF43) that declares the long report 0x11.
///
/// Walking the items properly — instead of searching for the byte sequence
/// `85 11` — matters because those same bytes appear as *data* inside other
/// items (logical maximum, usage minimum), and the naive search matches
/// descriptors that speak no HID++ at all.
fn declares_hidpp(descriptor: &[u8]) -> bool {
    let mut vendor_page_seen = false;
    let mut i = 0usize;
    while i < descriptor.len() {
        let prefix = descriptor[i];
        // Item longo: 0xFE, bDataSize, bLongItemTag, dados...
        if prefix == 0xFE {
            let size = *descriptor.get(i + 1).unwrap_or(&0) as usize;
            i += 3 + size;
            continue;
        }
        let size = match prefix & 0x03 {
            3 => 4,
            n => n as usize,
        };
        let tag = prefix >> 4;
        let item_type = (prefix >> 2) & 0x03;
        let data_start = i + 1;
        if data_start + size > descriptor.len() {
            break;
        }
        let data: u32 = descriptor[data_start..data_start + size]
            .iter()
            .enumerate()
            .map(|(n, b)| (*b as u32) << (8 * n))
            .sum();
        // Itens globais (type 1): tag 0x0 = Usage Page, tag 0x8 = Report ID.
        if item_type == 1 {
            match tag {
                0x0 => vendor_page_seen = data == 0xFF00 || data == 0xFF43,
                0x8 if vendor_page_seen && data as u8 == REPORT_LONG => return true,
                _ => {}
            }
        }
        i = data_start + size;
    }
    false
}

pub struct HidrawTransport {
    file: File,
}

impl HidrawTransport {
    fn open(node: &Path) -> Option<Self> {
        match OpenOptions::new().read(true).write(true).open(node) {
            Ok(file) => Some(Self { file }),
            Err(e) => {
                // The common case: /dev/hidraw* is born root-only. Without the
                // udev rule the widget simply does not see the keyboard, so an
                // explicit log beats silence.
                crate::log::write(&format!(
                    "hidpp: no access to {} ({e}) — is the udev rule missing?",
                    node.display()
                ));
                None
            }
        }
    }
}

impl Transport for HidrawTransport {
    fn write_report(&self, report: &[u8; LONG_LEN]) -> Option<()> {
        // Byte 0 is already the report ID, which is exactly what hidraw expects.
        (&self.file).write_all(report).ok()
    }

    fn read_report(&self, timeout_ms: u32) -> Option<Vec<u8>> {
        let mut pfd = libc::pollfd {
            fd: self.file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: pfd is valid for the duration of the call and the fd is owned
        // by the File.
        let ready = unsafe { libc::poll(&mut pfd, 1, timeout_ms as libc::c_int) };
        if ready <= 0 || pfd.revents & libc::POLLIN == 0 {
            return None;
        }
        let mut buf = [0u8; 64];
        match (&self.file).read(&mut buf) {
            Ok(n) if n > 0 => Some(buf[..n].to_vec()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Descriptor real da interface HID++ do receiver Lightspeed C545
    /// (`/sys/class/hidraw/hidraw3/device/report_descriptor` on the reference
    /// machine):
    /// two vendor collections, reports 0x10 (6 bytes) and 0x11 (19 bytes).
    const G915_RECEIVER: &[u8] = &[
        0x06, 0x00, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x10, 0x95, 0x06, 0x75, 0x08, 0x15, 0x00,
        0x26, 0xff, 0x00, 0x09, 0x01, 0x81, 0x00, 0x09, 0x01, 0x91, 0x00, 0xc0, 0x06, 0x00, 0xff,
        0x09, 0x02, 0xa1, 0x01, 0x85, 0x11, 0x95, 0x13, 0x75, 0x08, 0x15, 0x00, 0x26, 0xff, 0x00,
        0x09, 0x02, 0x81, 0x00, 0x09, 0x02, 0x91, 0x00, 0xc0,
    ];

    /// Mouse interface of the same dongle (hidraw1): generic usage page,
    /// sem report 0x11.
    const G915_MOUSE_IFACE: &[u8] = &[
        0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x95, 0x10, 0x75, 0x01, 0x15,
        0x00, 0x25, 0x01, 0x05, 0x09, 0x19, 0x01, 0x29, 0x10, 0x81, 0x02, 0x95, 0x02, 0x75, 0x10,
        0x16, 0x01, 0x80, 0x26, 0xff, 0x7f, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x81, 0x06, 0xc0,
        0x06, 0x00, 0xff, 0x09, 0xf1, 0x75, 0x08, 0x95, 0x05, 0x15, 0x00, 0x26, 0xff, 0x00, 0x81,
        0x00, 0xc0,
    ];

    #[test]
    fn detects_hidpp_collection() {
        assert!(declares_hidpp(G915_RECEIVER));
    }

    #[test]
    fn ignores_interface_without_long_report() {
        // Has a vendor page (0x06 0x00 0xff at the end) but no report 0x11.
        assert!(!declares_hidpp(G915_MOUSE_IFACE));
    }

    /// Report ID 0x11 only counts after a vendor page: an ordinary keyboard can
    /// have report 0x11 inside a consumer control collection.
    #[test]
    fn ignores_long_report_outside_vendor_page() {
        let desc = [
            0x05, 0x01, // Usage Page (Generic Desktop)
            0x09, 0x06, 0xa1, 0x01, 0x85, 0x11, 0x95, 0x13, 0x75, 0x08, 0xc0,
        ];
        assert!(!declares_hidpp(&desc));
    }

    /// Bytes that *look like* `85 11` but are data of another item must not
    /// trigger detection — that is why the walker exists.
    #[test]
    fn ignores_report_id_bytes_appearing_as_data() {
        let desc = [
            0x06, 0x00, 0xff, // Usage Page (Vendor)
            0x26, 0x85, 0x11, // Logical Maximum (0x1185) — holds 85 11 as data
            0xc0,
        ];
        assert!(!declares_hidpp(&desc));
    }

    /// The three interfaces of the USB receiver share the physical device: only
    /// the `/inputN` suffix of HID_PHYS separates them, and it has to go.
    #[test]
    fn usb_receiver_interfaces_share_one_key() {
        let iface = |n: u8| {
            format!("HID_ID=0003:0000046D:0000C545\nHID_PHYS=usb-0000:00:14.0-7.2/input{n}\nHID_UNIQ=\n")
        };
        let k0 = key_from_uevent(&iface(0)).unwrap();
        assert_eq!(k0, "usb-0000:00:14.0-7.2");
        assert_eq!(key_from_uevent(&iface(1)).unwrap(), k0);
        assert_eq!(key_from_uevent(&iface(2)).unwrap(), k0);
    }

    /// Regression: two distinct Bluetooth peripherals need distinct keys.
    /// Walking up the sysfs path merged them into
    /// `/sys/devices/virtual/misc`, e o segundo era descartado do poll.
    #[test]
    fn distinct_bluetooth_devices_get_distinct_keys() {
        // HID_PHYS is the adapter address — the same for both.
        let dev = |uniq: &str| {
            format!("HID_PHYS=aa:aa:aa:00:00:01\nHID_UNIQ={uniq}\n")
        };
        let mouse = key_from_uevent(&dev("bb:bb:bb:00:00:02")).unwrap();
        let keyboard = key_from_uevent(&dev("cc:cc:cc:00:00:03")).unwrap();
        assert_ne!(mouse, keyboard, "distinct devices must not collide");
        assert_eq!(mouse, "bb:bb:bb:00:00:02");
    }

    /// Um dispositivo BT e um dongle USB nunca podem colidir entre si.
    #[test]
    fn usb_and_bluetooth_keys_do_not_collide() {
        let usb = key_from_uevent("HID_PHYS=usb-0000:00:14.0-7.2/input2\nHID_UNIQ=\n").unwrap();
        let bt = key_from_uevent("HID_PHYS=aa:aa:aa:00:00:01\nHID_UNIQ=bb:bb:bb:00:00:02\n").unwrap();
        assert_ne!(usb, bt);
    }

    #[test]
    fn uevent_without_identity_yields_nothing() {
        assert!(key_from_uevent("HID_ID=0003:0000046D:0000C545\n").is_none());
    }

    #[test]
    fn empty_descriptor_is_not_hidpp() {
        assert!(!declares_hidpp(&[]));
    }
}
