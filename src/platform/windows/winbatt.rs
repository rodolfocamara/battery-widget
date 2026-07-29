use windows::core::{w, GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Properties::*;

use crate::platform::SlotPoll;

// DEVPKEY {104EA319-6EE2-4701-BD47-8DDBF425BBE5} PID 2 = Bluetooth device battery level
// (Populated by the Windows Bluetooth stack when the paired device reports its battery.)
const DEVPKEY_BTBATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104EA319_6EE2_4701_BD47_8DDBF425BBE5),
    pid: 2,
};

// DEVPKEY {83DA6326-97A6-4088-9453-A1923F573B29} PID 15 = device connected (boolean).
// Crucial: o devnode BT pareado continua DIGCF_PRESENT e a DEVPKEY de bateria
// keeps the last reported value even with the headset switched off — without
// this check the poll returns a ghost reading (20%, days later).
const DEVPKEY_DEVICE_IS_CONNECTED: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x83DA6326_97A6_4088_9453_A1923F573B29),
    pid: 15,
};

/// Enumerates Bluetooth devnodes (classic `BTHENUM` + LE `BTHLE`) and matches
/// each FriendlyName against the slot patterns. A devnode only counts
/// se estiver conectado (regra anti-bateria-fantasma); a leitura vem da
/// DEVPKEY de bateria do stack BT.
///
/// `patterns` deve vir em lowercase (config normaliza no parse).
pub fn poll_all(patterns: &[String]) -> Vec<SlotPoll> {
    let mut saw_named = vec![false; patterns.len()];
    let mut saw_connected = vec![false; patterns.len()];
    let mut percent: Vec<Option<i8>> = vec![None; patterns.len()];

    for enumerator in [w!("BTHENUM"), w!("BTHLE")] {
        unsafe {
            scan_enumerator(
                enumerator,
                patterns,
                &mut saw_named,
                &mut saw_connected,
                &mut percent,
            );
        }
    }

    (0..patterns.len())
        .map(|i| SlotPoll {
            percent: percent[i],
            // The Windows BT stack does not report charging; only HID++ does.
            charging: false,
            offline: saw_named[i] && !saw_connected[i],
        })
        .collect()
}

unsafe fn scan_enumerator(
    enumerator: PCWSTR,
    patterns: &[String],
    saw_named: &mut [bool],
    saw_connected: &mut [bool],
    percent: &mut [Option<i8>],
) {
    let Ok(hdev) = SetupDiGetClassDevsW(
        None,
        enumerator,
        None,
        DIGCF_PRESENT | DIGCF_ALLCLASSES,
    ) else {
        return;
    };

    let mut info = SP_DEVINFO_DATA {
        cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
        ..Default::default()
    };

    let mut i = 0u32;
    while SetupDiEnumDeviceInfo(hdev, i, &mut info).is_ok() {
        i += 1;

        let Some(name) = friendly_name(hdev, &info) else { continue };
        let matched: Vec<usize> = patterns
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.is_empty() && name.contains(p.as_str()))
            .map(|(idx, _)| idx)
            .collect();
        if matched.is_empty() {
            continue;
        }
        for &idx in &matched {
            saw_named[idx] = true;
        }

        // Fail-safe: if the property is missing or the read fails, treat it as
        // disconnected — better no reading at all than reporting a
        // valor persistido do registro.
        if prop_byte(hdev, &info, &DEVPKEY_DEVICE_IS_CONNECTED).unwrap_or(0) == 0 {
            continue;
        }
        for &idx in &matched {
            saw_connected[idx] = true;
        }

        let Some(batt) = prop_byte(hdev, &info, &DEVPKEY_BTBATTERY) else { continue };
        if batt > 100 {
            continue;
        }
        for &idx in &matched {
            if percent[idx].is_none() {
                percent[idx] = Some(batt as i8);
            }
        }
    }

    let _ = SetupDiDestroyDeviceInfoList(hdev);
}

unsafe fn friendly_name(hdev: HDEVINFO, info: &SP_DEVINFO_DATA) -> Option<String> {
    let mut name_buf = [0u16; 256];
    let name_bytes: &mut [u8] =
        std::slice::from_raw_parts_mut(name_buf.as_mut_ptr() as *mut u8, name_buf.len() * 2);
    let mut name_size = 0u32;
    SetupDiGetDeviceRegistryPropertyW(
        hdev,
        info,
        SPDRP_FRIENDLYNAME,
        None,
        Some(name_bytes),
        Some(&mut name_size),
    )
    .ok()?;
    // name_size is the byte count returned by SetupApi; clamp to the buffer
    // and trim the trailing null before decoding.
    let char_count = ((name_size as usize) / 2).min(name_buf.len());
    let end = name_buf[..char_count]
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(char_count);
    Some(String::from_utf16_lossy(&name_buf[..end]).to_lowercase())
}

unsafe fn prop_byte(hdev: HDEVINFO, info: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<u8> {
    let mut prop_type = DEVPROPTYPE(0);
    let mut value: u8 = 0;
    let value_buf: &mut [u8] = std::slice::from_raw_parts_mut(&mut value, 1);
    let mut got = 0u32;
    SetupDiGetDevicePropertyW(
        hdev,
        info,
        key,
        &mut prop_type,
        Some(value_buf),
        Some(&mut got),
        0,
    )
    .ok()?;
    if got == 0 {
        return None;
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_patterns_yield_empty() {
        assert!(poll_all(&[]).is_empty());
    }

    #[test]
    fn empty_pattern_never_matches() {
        let r = poll_all(&[String::new()]);
        assert_eq!(r.len(), 1);
        assert!(r[0].percent.is_none());
        assert!(!r[0].offline);
    }

    /// Manual probe against real hardware — it depends on the state of the
    /// devices, so it stays `#[ignore]`
    /// (run with `cargo test winbatt -- --ignored --nocapture`).
    ///
    /// Expected state on the reference machine: MX Master 3S mouse over BLE
    /// (leitura presente), teclado MX MCHNCL no dongle Bolt (pareado mas
    /// desconectado do BT → offline), fone desligado → offline.
    #[test]
    #[ignore]
    fn probe_real_hardware() {
        let patterns = vec![
            "wh-xb900n".to_string(),
            "mx mchncl".to_string(),
            "mx master".to_string(),
        ];
        let r = poll_all(&patterns);
        for (p, s) in patterns.iter().zip(&r) {
            println!("{p:12} -> {s:?}");
        }
        assert!(
            r[2].percent.is_some(),
            "mouse em uso via BLE deveria ter leitura de bateria"
        );
        // Ghost battery regression: offline slots never carry a reading.
        for s in &r {
            if s.offline {
                assert!(s.percent.is_none());
            }
        }
    }
}
