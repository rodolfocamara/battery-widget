use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryPart {
    pub percent: i8,
    pub charging: bool,
}

impl BatteryPart {
    pub const EMPTY: Self = Self { percent: -1, charging: false };
}

/// Parse a Service Data 16-bit UUID payload (advertisement section type 0x16)
/// looking for a Fast Pair Battery Notification TLV.
///
/// Wire format:
///   [0..2]  UUID, little-endian (must be 0xFE2C = Google Fast Pair)
///   [2..]   Fast Pair service data: an optional 1-byte version/flags header,
///           followed by zero or more TLVs.
///
/// Each TLV is:
///   byte 0:        (length << 4) | type    // 4-bit length, 4-bit type
///   bytes 1..L+1:  value
///
/// Battery Notification: type = 0x3, length = 1..=3 (left, right, case).
/// Each battery byte: bit 7 = charging, bits 0..=6 = percent (>100 → unknown).
///
/// The previous implementation searched byte-by-byte for 0x33 in the body,
/// which silently picked up the byte 0x33 when it appeared inside another
/// TLV's value (e.g. inside an Account Key Filter bloom). That caused
/// occasional bogus readings like "76% → 1%" — the false-positive offset
/// landed on unrelated bytes.
pub fn parse_fast_pair(payload: &[u8]) -> Option<(BatteryPart, BatteryPart)> {
    if payload.len() < 3 {
        return None;
    }
    let uuid = u16::from_le_bytes([payload[0], payload[1]]);
    if uuid != 0xFE2C {
        return None;
    }
    let body = &payload[2..];
    // Try with the optional version/flags byte first, then without — different
    // Fast Pair senders include or omit it.
    walk_tlvs(body)
        .or_else(|| body.split_first().and_then(|(_, rest)| walk_tlvs(rest)))
}

fn walk_tlvs(buf: &[u8]) -> Option<(BatteryPart, BatteryPart)> {
    let mut i = 0;
    while i < buf.len() {
        let header = buf[i];
        let length = (header >> 4) as usize;
        let typ = header & 0x0F;
        if length == 0 || i + 1 + length > buf.len() {
            return None;
        }
        if typ == 0x3 {
            let values = &buf[i + 1..i + 1 + length];
            let left = parse_part(values[0]);
            let right = values.get(1).copied().map(parse_part).unwrap_or(BatteryPart::EMPTY);
            return Some((left, right));
        }
        i += 1 + length;
    }
    None
}

fn parse_part(b: u8) -> BatteryPart {
    let percent = (b & 0x7F) as i8;
    let charging = (b & 0x80) != 0;
    if percent > 100 {
        BatteryPart { percent: -1, charging: false }
    } else {
        BatteryPart { percent, charging }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BatterySnapshot {
    pub left: BatteryPart,
    pub right: BatteryPart,
    pub seen_at: SystemTime,
    pub aggregate: bool,
}

impl BatterySnapshot {
    pub const EMPTY: Self = Self {
        left: BatteryPart::EMPTY,
        right: BatteryPart::EMPTY,
        seen_at: SystemTime::UNIX_EPOCH,
        aggregate: false,
    };

    pub fn has_data(&self) -> bool {
        self.left.percent >= 0 || self.right.percent >= 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_has_no_data() {
        assert!(!BatterySnapshot::EMPTY.has_data());
    }

    #[test]
    fn snapshot_with_left_has_data() {
        let s = BatterySnapshot {
            left: BatteryPart { percent: 50, charging: false },
            right: BatteryPart::EMPTY,
            seen_at: SystemTime::now(),
            aggregate: false,
        };
        assert!(s.has_data());
    }

    // Wire layout:
    //   [UUID lo][UUID hi]               UUID = 0xFE2C (Fast Pair)
    //   [TLV header][TLV value...]       repeated
    //
    // TLV header: (length << 4) | type
    // Battery Notification: type=0x3, length=1..=3 (left, right, case)
    // Each value byte: bit 7 = charging, bits 0..=6 = percent (>100 → -1).

    #[test]
    fn parse_no_fast_pair_uuid_returns_none() {
        let payload = [0xAA, 0xBB, 0x33, 50, 60];
        assert!(parse_fast_pair(&payload).is_none());
    }

    #[test]
    fn parse_too_short_returns_none() {
        assert!(parse_fast_pair(&[]).is_none());
        assert!(parse_fast_pair(&[0x2C]).is_none());
        assert!(parse_fast_pair(&[0x2C, 0xFE]).is_none());
    }

    #[test]
    fn parse_no_battery_tlv_returns_none() {
        // TLV type 0x0, length 0x2, with two arbitrary value bytes — no battery.
        let payload = [0x2C, 0xFE, 0x20, 0xAA, 0xBB];
        assert!(parse_fast_pair(&payload).is_none());
    }

    #[test]
    fn parse_basic_battery_tlv() {
        let payload = [0x2C, 0xFE, 0x33, 50, 60, 70];
        let (l, r) = parse_fast_pair(&payload).unwrap();
        assert_eq!(l, BatteryPart { percent: 50, charging: false });
        assert_eq!(r, BatteryPart { percent: 60, charging: false });
    }

    #[test]
    fn parse_charging_bit() {
        let payload = [0x2C, 0xFE, 0x33, 0x80 | 30, 0x80 | 40, 0];
        let (l, r) = parse_fast_pair(&payload).unwrap();
        assert_eq!(l, BatteryPart { percent: 30, charging: true });
        assert_eq!(r, BatteryPart { percent: 40, charging: true });
    }

    #[test]
    fn parse_invalid_percent_becomes_minus_one() {
        let payload = [0x2C, 0xFE, 0x33, 0x7F, 0x7E, 0x7F];
        let (l, r) = parse_fast_pair(&payload).unwrap();
        assert_eq!(l.percent, -1);
        assert_eq!(r.percent, -1);
    }

    #[test]
    fn parse_skips_other_tlvs_before_battery() {
        // Type 0x1 (Account Key Filter) length 2 + battery TLV
        let payload = [0x2C, 0xFE, 0x21, 0xAA, 0xBB, 0x33, 25, 35, 80];
        let (l, r) = parse_fast_pair(&payload).unwrap();
        assert_eq!(l.percent, 25);
        assert_eq!(r.percent, 35);
    }

    #[test]
    fn parse_percent_100_is_valid_boundary() {
        let payload = [0x2C, 0xFE, 0x33, 100, 0x80 | 100, 50];
        let (l, r) = parse_fast_pair(&payload).unwrap();
        assert_eq!(l, BatteryPart { percent: 100, charging: false });
        assert_eq!(r, BatteryPart { percent: 100, charging: true });
    }

    /// Regression: previous naive parser would scan byte-by-byte for 0x33
    /// and falsely match the byte 0x33 sitting inside an Account Key Filter
    /// bloom — yielding bogus values like 1% for the next two bytes.
    #[test]
    fn parse_ignores_0x33_inside_other_tlv_value() {
        // Account Key Filter (type 0x0) length 5 with 0x33 in its payload.
        // The (1, 1) values after the embedded 0x33 must NOT be returned.
        let payload = [
            0x2C, 0xFE,
            0x50, 0xAA, 0x33, 0x01, 0x01, 0xCC, // type=0 length=5 (contains 0x33 in value)
        ];
        assert_eq!(parse_fast_pair(&payload), None);
    }

    /// Same regression, but battery follows after the misleading TLV — the
    /// correct values should come from the real battery TLV, not the bytes
    /// after the 0x33 hidden in the bloom.
    #[test]
    fn parse_finds_battery_after_tlv_with_embedded_0x33() {
        let payload = [
            0x2C, 0xFE,
            0x50, 0xAA, 0x33, 0x01, 0x01, 0xCC, // type=0 length=5 (red herring)
            0x33, 80, 70, 60,                    // real battery: 80%, 70%, case 60%
        ];
        let (l, r) = parse_fast_pair(&payload).unwrap();
        assert_eq!(l.percent, 80);
        assert_eq!(r.percent, 70);
    }

    /// Tolerates the optional Fast Pair version/flags byte at offset 0.
    #[test]
    fn parse_skips_version_flags_byte() {
        // [version=0x00] [battery TLV: type=3 length=3] [80%, 70%, 60%]
        let payload = [0x2C, 0xFE, 0x00, 0x33, 80, 70, 60];
        let (l, r) = parse_fast_pair(&payload).unwrap();
        assert_eq!(l.percent, 80);
        assert_eq!(r.percent, 70);
    }

    /// A single-byte battery TLV (length=1) should still work and leave the
    /// right earbud as EMPTY.
    #[test]
    fn parse_length_1_battery_tlv() {
        let payload = [0x2C, 0xFE, 0x13, 0x80 | 50];
        let (l, r) = parse_fast_pair(&payload).unwrap();
        assert_eq!(l, BatteryPart { percent: 50, charging: true });
        assert_eq!(r, BatteryPart::EMPTY);
    }
}
