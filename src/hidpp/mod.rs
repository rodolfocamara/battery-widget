//! Battery over HID++ 2.0 for Logitech devices on a receiver (Lightspeed,
//! Logi Bolt, Unifying).
//!
//! Neither the Windows nor the Linux Bluetooth stack can see devices hanging
//! off a proprietary dongle — the battery only comes out through Logitech's
//! protocol: long reports (ID 0x11, 20 bytes) on the receiver's vendor HID
//! collection (usage page 0xFF43 on Bolt, 0xFF00 on Unifying/Lightspeed).
//! Flow per device index (1..=6 on a receiver):
//!   1. root feature 0x0000 fn 0 getFeature(featId) → the feature index
//!   2. 0x1004 Unified Battery fn 1 getStatus → SoC% + charging
//!      (fallback: 0x1000 Battery Level Status fn 0, then 0x1001 Voltage)
//!   3. 0x0005 DeviceTypeAndName fn 2 getDeviceType → mapped to DeviceKind
//! Protocol reference: Solaar (logitech_receiver/hidpp20.py).
//!
//! This module is the protocol alone. The transport — opening the HID
//! interfaces and exchanging reports — lives in `platform::hidpp`, because it
//! is the only part that differs between Windows (overlapped CreateFile/
//! ReadFile over two collections) and Linux (a single /dev/hidrawN fd with
//! poll()).

use crate::config::{DeviceKind, DeviceSlot};

pub const VID_LOGITECH: u16 = 0x046D;
pub const REPORT_LONG: u8 = 0x11;
pub const REPORT_SHORT: u8 = 0x10;
pub const LONG_LEN: usize = 20;
pub const READ_TIMEOUT_MS: u32 = 300;

/// Report exchange with a HID++ interface. Implemented per platform.
///
/// `read_report` must return the next report *including the report ID in byte
/// 0* (0x10 short or 0x11 long), or None on timeout. On Windows the short and
/// long reports arrive on separate HID collections and the implementation has
/// to wait on both; on Linux the same hidraw carries both IDs.
pub trait Transport {
    fn write_report(&self, report: &[u8; LONG_LEN]) -> Option<()>;
    fn read_report(&self, timeout_ms: u32) -> Option<Vec<u8>>;
}

/// A unique sw_id per request (1..=15, 0 is reserved): late replies to an
/// earlier request do not match the current fnsw and are discarded — without
/// this, one timeout leaves an orphan reply that desynchronises everything
/// (the reply to getFeature(A) would be taken as the reply to getFeature(B)).
fn next_sw_id() -> u8 {
    use std::sync::atomic::{AtomicU8, Ordering};
    static NEXT: AtomicU8 = AtomicU8::new(1);
    loop {
        let v = NEXT.fetch_add(1, Ordering::Relaxed) & 0x0F;
        if v != 0 {
            return v;
        }
    }
}

const FEATURE_ROOT: u16 = 0x0000;
const FEATURE_FEATURE_SET: u16 = 0x0001;
const FEATURE_UNIFIED_BATTERY: u16 = 0x1004;
const FEATURE_BATTERY_STATUS: u16 = 0x1000;
const FEATURE_BATTERY_VOLTAGE: u16 = 0x1001;
const FEATURE_DEVICE_TYPE_NAME: u16 = 0x0005;

/// Li-ion discharge curve (mV → %) used when the device only exposes the
/// 0x1001 Battery Voltage feature (the G915 TKL, for one). Solaar's table.
const VOLTAGE_CURVE: [(u16, i8); 13] = [
    (4186, 100),
    (4067, 90),
    (3989, 80),
    (3922, 70),
    (3859, 60),
    (3811, 50),
    (3778, 40),
    (3751, 30),
    (3717, 20),
    (3671, 10),
    (3646, 5),
    (3579, 2),
    (3500, 0),
];

/// How much the terminal voltage rises simply from charging.
///
/// Under load the reading is `real_voltage + current × internal_resistance`,
/// and that is what made the number jump the moment the cable went in. The
/// value was measured on a G915: with the cable in, the reading held steady at
/// 3952 mV for 3.5 minutes and dropped to 3884 mV the instant it came out.
///
/// The correction is honest at the point where it was measured (~60% charge)
/// and *underestimates* on an empty battery, when the charger pulls more
/// current and the inflation is larger. It is still far less wrong than
/// ignoring the effect: without it, plugging the cable moved the reading a
/// whole band up the curve.
const CHARGING_OFFSET_MV: u16 = 68;

fn voltage_to_percent(mv: u16) -> i8 {
    for (v, pct) in VOLTAGE_CURVE {
        if mv >= v {
            return pct;
        }
    }
    0
}

/// One row of the feature table: (index, id, type, version).
pub type FeatureEntry = (u8, u16, u8, u8);

/// A reading from a device paired to the receiver.
#[derive(Clone, Copy, Debug)]
pub struct HidppReading {
    pub percent: i8,
    pub charging: bool,
    pub kind: Option<DeviceKind>,
}

/// An open HID++ interface: a dongle with its device indexes, or a Logitech
/// device connected directly (BT/USB).
pub struct Endpoint<T: Transport> {
    transport: T,
    /// true = a direct Logitech device (BT/USB), no receiver: a single reading
    /// at device index 0xFF — iterating indexes on those produces duplicates,
    /// because they echo back any value.
    direct: bool,
}

impl<T: Transport> Endpoint<T> {
    pub fn new(transport: T, direct: bool) -> Self {
        Self { transport, direct }
    }

    /// Sweeps the receiver's device indexes and reads battery + type of each.
    pub fn poll_devices(&self) -> Vec<HidppReading> {
        let mut out = Vec::new();
        let indexes: &[u8] = if self.direct { &[0xFF] } else { &[1, 2, 3, 4, 5, 6] };
        for &dev_idx in indexes {
            // Ping primeiro: index vazio responde erro imediato (pula);
            // a sleeping device times out — the first request only starts the
            // link wake-up, so wait and try the ping again.
            match self.request_ex(dev_idx, FEATURE_ROOT as u8, 1, &[0, 0, 0]) {
                ReqResult::Error => continue,
                ReqResult::Reply(_) => {}
                ReqResult::Timeout => {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    if !matches!(
                        self.request_ex(dev_idx, FEATURE_ROOT as u8, 1, &[0, 0, 0]),
                        ReqResult::Reply(_)
                    ) {
                        continue;
                    }
                }
            }
            let Some((percent, charging, feature)) = self.read_battery(dev_idx) else { continue };
            let kind = match self.feature_index(dev_idx, FEATURE_DEVICE_TYPE_NAME) {
                FeatureLookup::Index(fi) => self
                    .request(dev_idx, fi, 2, &[])
                    .and_then(|r| kind_from_device_type(r[0])),
                _ => None,
            };
            crate::log::write(&format!(
                "hidpp: dev {dev_idx} battery={percent}% charging={charging} kind={kind:?} \
                 feature={feature:#06x}"
            ));
            out.push(HidppReading { percent, charging, kind });
        }
        out
    }

    /// Enumerates the device's full feature table through feature 0x0001
    /// (`IFeatureSet`): fn 0 returns the count, fn 1 returns the id at each
    /// index.
    ///
    /// This is for diagnosis: testing only the known battery features answers
    /// "does what I looked for exist?", not "what does this device have?". The
    /// difference matters when a vendor exposes charge through a path that is
    /// not on the list.
    pub fn feature_table(&self, dev_idx: u8) -> Vec<FeatureEntry> {
        let FeatureLookup::Index(fs) = self.feature_index(dev_idx, FEATURE_FEATURE_SET) else {
            return Vec::new();
        };
        let Some(count) = self.request(dev_idx, fs, 0, &[]).map(|r| r[0]) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        // Index 0 is the root itself; the table runs from 1 to count.
        for idx in 1..=count {
            let Some(r) = self.request(dev_idx, fs, 1, &[idx]) else { continue };
            let id = u16::from_be_bytes([r[0], r[1]]);
            out.push((idx, id, r[2], r[3]));
        }
        out
    }

    fn read_battery(&self, dev_idx: u8) -> Option<(i8, bool, u16)> {
        match self.feature_index(dev_idx, FEATURE_UNIFIED_BATTERY) {
            // Paired but unresponsive (asleep): trying another feature is
            // pointless — this saves an entire timeout.
            FeatureLookup::NoReply => return None,
            FeatureLookup::Index(fi) => {
                // fn 1 getStatus → [state_of_charge%, level_flags, charging_status, ext_power]
                let r = self.request(dev_idx, fi, 1, &[])?;
                let pct = r[0].min(100) as i8;
                // 0=discharging, 1=charging, 2=charging slow, 3=full (on cable)
                let charging = (1..=3).contains(&r[2]);
                return Some((pct, charging, FEATURE_UNIFIED_BATTERY));
            }
            FeatureLookup::Missing => {}
        }
        if let FeatureLookup::Index(fi) = self.feature_index(dev_idx, FEATURE_BATTERY_STATUS) {
            // fn 0 getBatteryLevelStatus → [level%, next_level%, status]
            let r = self.request(dev_idx, fi, 0, &[])?;
            let pct = r[0].min(100) as i8;
            // 1=recharging, 2=charge nearly complete, 3=charging complete
            let charging = (1..=3).contains(&r[2]);
            return Some((pct, charging, FEATURE_BATTERY_STATUS));
        }
        if let FeatureLookup::Index(fi) = self.feature_index(dev_idx, FEATURE_BATTERY_VOLTAGE) {
            // fn 0 getBatteryVoltage → [mV_hi, mV_lo, flags]; bit7 = plugged in
            // (the G915 TKL, for one, exposes only this feature).
            let r = self.request(dev_idx, fi, 0, &[])?;
            let mv = u16::from_be_bytes([r[0], r[1]]);
            let charging = r[2] & 0x80 != 0;
            let effective = if charging { mv.saturating_sub(CHARGING_OFFSET_MV) } else { mv };
            crate::log::write(&format!(
                "hidpp: dev {dev_idx} voltage={mv}mV{}",
                if charging { format!(" (corrected to {effective}mV)") } else { String::new() }
            ));
            return Some((voltage_to_percent(effective), charging, FEATURE_BATTERY_VOLTAGE));
        }
        None
    }

    /// root.getFeature(featId).
    fn feature_index(&self, dev_idx: u8, feat: u16) -> FeatureLookup {
        match self.request(dev_idx, FEATURE_ROOT as u8, 0, &[(feat >> 8) as u8, feat as u8]) {
            None => FeatureLookup::NoReply,
            Some(r) if r[0] == 0 => FeatureLookup::Missing,
            Some(r) => FeatureLookup::Index(r[0]),
        }
    }

    /// Sends a long report and waits for the matching reply, skipping
    /// unrelated notifications.
    fn request_ex(&self, dev_idx: u8, feat_idx: u8, fn_id: u8, params: &[u8]) -> ReqResult {
        // Drain orphan replies and accumulated notifications before sending.
        self.flush_pending();

        let sw_id = next_sw_id();
        let fnsw = (fn_id << 4) | sw_id;
        let mut report = [0u8; LONG_LEN];
        report[0] = REPORT_LONG;
        report[1] = dev_idx;
        report[2] = feat_idx;
        report[3] = fnsw;
        report[4..4 + params.len()].copy_from_slice(params);
        if self.transport.write_report(&report).is_none() {
            return ReqResult::Timeout;
        }

        // Up to 8 reads to get through interleaved broadcast notifications.
        for _ in 0..8 {
            let Some(buf) = self.transport.read_report(READ_TIMEOUT_MS) else {
                return ReqResult::Timeout;
            };
            match classify_report(&buf, dev_idx, feat_idx, fnsw) {
                ReportKind::Reply(params) => return ReqResult::Reply(params),
                ReportKind::Error => {
                    let hex = crate::log::hex(&buf[..buf.len().min(8)]);
                    crate::log::write(&format!(
                        "hidpp: err dev={dev_idx} feat={feat_idx:#04x} fn={fn_id} <- {hex}"
                    ));
                    return ReqResult::Error;
                }
                ReportKind::Unrelated => continue,
            }
        }
        ReqResult::Timeout
    }

    fn request(&self, dev_idx: u8, feat_idx: u8, fn_id: u8, params: &[u8]) -> Option<[u8; 16]> {
        match self.request_ex(dev_idx, feat_idx, fn_id, params) {
            ReqResult::Reply(p) => Some(p),
            _ => None,
        }
    }

    /// Reads and discards anything pending.
    fn flush_pending(&self) {
        for _ in 0..8 {
            if self.transport.read_report(0).is_none() {
                return;
            }
        }
    }
}

/// Reads every endpoint and matches the result against the config slots. The
/// two platforms differ only in how they discover endpoints; from here on the
/// path is the same.
pub fn poll_endpoints<T: Transport>(
    slots: &[DeviceSlot],
    endpoints: impl IntoIterator<Item = Endpoint<T>>,
) -> Vec<Option<(i8, bool)>> {
    let mut readings: Vec<HidppReading> = Vec::new();
    for endpoint in endpoints {
        readings.extend(endpoint.poll_devices());
    }
    assign_to_slots(slots, &readings)
}

/// Matches readings (by device type) against the config slots, in order. Each
/// reading serves at most one slot.
pub fn assign_to_slots(slots: &[DeviceSlot], readings: &[HidppReading]) -> Vec<Option<(i8, bool)>> {
    let mut used = vec![false; readings.len()];
    slots
        .iter()
        .map(|slot| {
            if slot.kind == DeviceKind::Headset {
                return None;
            }
            for (i, r) in readings.iter().enumerate() {
                if !used[i] && r.kind == Some(slot.kind) {
                    used[i] = true;
                    return Some((r.percent, r.charging));
                }
            }
            None
        })
        .collect()
}

/// Maps the HID++ deviceType (feature 0x0005) to the config kind.
/// 0=Keyboard, 3=Mouse, 4=Trackpad, 5=Trackball (Solaar hidpp20.py).
fn kind_from_device_type(t: u8) -> Option<DeviceKind> {
    match t {
        0 | 2 => Some(DeviceKind::Keyboard),
        3 | 4 | 5 => Some(DeviceKind::Mouse),
        _ => None,
    }
}

enum ReportKind {
    Reply([u8; 16]),
    Error,
    Unrelated,
}

enum FeatureLookup {
    /// No answer from the device (asleep, or the request was lost).
    NoReply,
    /// The device answered: feature not supported.
    Missing,
    /// Feature available at this index.
    Index(u8),
}

enum ReqResult {
    Reply([u8; 16]),
    /// Resposta de erro do receiver/device (ex.: index vazio).
    Error,
    /// No reply within the timeout (device asleep).
    Timeout,
}

/// Classifies a received report against a request (dev_idx, feat_idx, fn|sw).
/// Pure — testable without hardware.
fn classify_report(buf: &[u8], dev_idx: u8, feat_idx: u8, fnsw: u8) -> ReportKind {
    if buf.len() < 7 || (buf[0] != REPORT_LONG && buf[0] != REPORT_SHORT) || buf[1] != dev_idx {
        return ReportKind::Unrelated;
    }
    // HID++ 1.0 error (receiver): [10, idx, 8F, sub, addr, err] — covers
    // "device desconectado/dormindo".
    if buf[2] == 0x8F {
        return ReportKind::Error;
    }
    // Erro HID++ 2.0: [11, idx, FF, feat_idx, fn|sw, err]
    if buf[2] == 0xFF && buf[3] == feat_idx && buf[4] == fnsw {
        return ReportKind::Error;
    }
    if buf[2] == feat_idx && buf[3] == fnsw {
        let mut params = [0u8; 16];
        let n = (buf.len() - 4).min(16);
        params[..n].copy_from_slice(&buf[4..4 + n]);
        return ReportKind::Reply(params);
    }
    ReportKind::Unrelated
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_reply() {
        let mut buf = vec![0u8; 20];
        buf[0] = 0x11;
        buf[1] = 2;
        buf[2] = 0x08;
        buf[3] = 0x19; // fn 1, sw 9
        buf[4] = 77; // SoC
        buf[6] = 1; // charging
        match classify_report(&buf, 2, 0x08, 0x19) {
            ReportKind::Reply(p) => {
                assert_eq!(p[0], 77);
                assert_eq!(p[2], 1);
            }
            _ => panic!("esperava Reply"),
        }
    }

    #[test]
    fn classify_hidpp1_error_is_error() {
        // The receiver answers 0x8F when the device index is disconnected.
        // Short report: 7 bytes on the wire (id + 6 of payload).
        let buf = [0x10u8, 3, 0x8F, 0x00, 0x10, 0x08, 0x00];
        assert!(matches!(classify_report(&buf, 3, 0x00, 0x09), ReportKind::Error));
    }

    #[test]
    fn classify_hidpp2_error_is_error() {
        let mut buf = vec![0u8; 20];
        buf[0] = 0x11;
        buf[1] = 1;
        buf[2] = 0xFF;
        buf[3] = 0x08;
        buf[4] = 0x19;
        buf[5] = 0x06; // err
        assert!(matches!(classify_report(&buf, 1, 0x08, 0x19), ReportKind::Error));
    }

    #[test]
    fn classify_other_device_or_feature_is_unrelated() {
        let mut buf = vec![0u8; 20];
        buf[0] = 0x11;
        buf[1] = 5; // outro device
        buf[2] = 0x08;
        buf[3] = 0x19;
        assert!(matches!(classify_report(&buf, 2, 0x08, 0x19), ReportKind::Unrelated));
        buf[1] = 2;
        buf[2] = 0x04; // a different feature (a notification)
        assert!(matches!(classify_report(&buf, 2, 0x08, 0x19), ReportKind::Unrelated));
    }

    #[test]
    fn assign_prefers_matching_kind_in_slot_order() {
        let slots = vec![
            DeviceSlot { pattern: "wh".into(), kind: DeviceKind::Headset, alert_below: 30, stale_after_secs: 150, expire_after_secs: Some(1800) },
            DeviceSlot { pattern: "kb".into(), kind: DeviceKind::Keyboard, alert_below: 10, stale_after_secs: 150, expire_after_secs: Some(1800) },
            DeviceSlot { pattern: "ms".into(), kind: DeviceKind::Mouse, alert_below: 10, stale_after_secs: 150, expire_after_secs: Some(1800) },
        ];
        let readings = vec![
            HidppReading { percent: 85, charging: false, kind: Some(DeviceKind::Keyboard) },
            HidppReading { percent: 50, charging: true, kind: Some(DeviceKind::Mouse) },
        ];
        let r = assign_to_slots(&slots, &readings);
        assert_eq!(r[0], None); // headset nunca via HID++
        assert_eq!(r[1], Some((85, false)));
        assert_eq!(r[2], Some((50, true)));
    }

    #[test]
    fn assign_unknown_kind_is_not_used() {
        let slots = vec![DeviceSlot { pattern: "kb".into(), kind: DeviceKind::Keyboard, alert_below: 10, stale_after_secs: 150, expire_after_secs: Some(1800) }];
        let readings = vec![HidppReading { percent: 40, charging: false, kind: None }];
        assert_eq!(assign_to_slots(&slots, &readings), vec![None]);
    }

    /// The measurement the constant came from: 3952 mV with the cable in and
    /// 3884 mV the instant after taking it out. Corrected, the charging reading
    /// has to land in the same band as the free one — that is what removes the
    /// jump on plugging in.
    #[test]
    fn charging_correction_removes_the_jump() {
        let unplugged = voltage_to_percent(3884);
        let charging = voltage_to_percent(3952 - CHARGING_OFFSET_MV as u16);
        assert_eq!(unplugged, charging, "plugging the cable must not change the band");
        assert_eq!(unplugged, 60);
        // Without the correction, that same instant would read a band higher.
        assert_eq!(voltage_to_percent(3952), 70);
    }

    #[test]
    fn charging_correction_never_underflows() {
        // Battery at the bottom of the curve: the subtraction must not wrap.
        assert_eq!(voltage_to_percent(10u16.saturating_sub(CHARGING_OFFSET_MV)), 0);
    }

    #[test]
    fn voltage_curve_maps_to_percent() {
        assert_eq!(voltage_to_percent(4200), 100);
        assert_eq!(voltage_to_percent(4186), 100);
        assert_eq!(voltage_to_percent(3900), 60);
        assert_eq!(voltage_to_percent(3751), 30);
        assert_eq!(voltage_to_percent(3671), 10);
        assert_eq!(voltage_to_percent(3400), 0);
    }

    #[test]
    fn device_type_mapping() {
        assert_eq!(kind_from_device_type(0), Some(DeviceKind::Keyboard));
        assert_eq!(kind_from_device_type(3), Some(DeviceKind::Mouse));
        assert_eq!(kind_from_device_type(5), Some(DeviceKind::Mouse));
        assert_eq!(kind_from_device_type(7), None);
    }
}
