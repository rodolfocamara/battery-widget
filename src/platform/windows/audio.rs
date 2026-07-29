use std::cell::Cell;
use windows::core::{Interface, GUID, HRESULT, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    eCommunications, eMultimedia, eRender, ERole, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_DISABLED,
    DEVICE_STATE_UNPLUGGED,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED, STGM_READ,
};

use crate::config::Config;
use crate::audio::{classify, toggle_targets, AudioOutputKind};

thread_local! {
    // COM apartments are per-thread, not per-process — so the init must be per-thread.
    static COM_INIT: Cell<bool> = const { Cell::new(false) };
}

fn ensure_com() {
    COM_INIT.with(|c| {
        if !c.get() {
            unsafe {
                let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                crate::log::write(&format!("audio::ensure_com CoInitializeEx hr={:#x}", hr.0));
            }
            c.set(true);
        }
    });
}

unsafe fn enumerator() -> Option<IMMDeviceEnumerator> {
    match CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) {
        Ok(e) => Some(e),
        Err(e) => {
            crate::log::write(&format!("audio: CoCreateInstance(MMDeviceEnumerator) failed: {e:?}"));
            None
        }
    }
}

unsafe fn device_friendly_name_lc(device: &IMMDevice) -> Option<String> {
    let store = device.OpenPropertyStore(STGM_READ).ok()?;
    let mut pv = store.GetValue(&PKEY_Device_FriendlyName as *const _).ok()?;
    let name = pv.to_string().to_lowercase();
    let _ = PropVariantClear(&mut pv);
    Some(name)
}

pub fn get_current_output(cfg: &Config) -> AudioOutputKind {
    ensure_com();
    unsafe {
        let Some(enumerator) = enumerator() else { return AudioOutputKind::Unknown };
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) else {
            return AudioOutputKind::Unknown;
        };
        let Some(name) = device_friendly_name_lc(&device) else {
            return AudioOutputKind::Unknown;
        };
        classify(&name, cfg)
    }
}

// IPolicyConfig is an undocumented Windows COM interface (same layout used by
// AudioSwitcher / nircmd / SoundSwitch). We need it because there's no public
// API to change the default audio endpoint programmatically.
//
// There are two ABI-compatible variants in the wild:
//   - IPolicyConfig (Win7+, current): adds ResetDeviceFormat to the vtable.
//   - IPolicyConfigVista (legacy):    same minus ResetDeviceFormat.
// Win11 typically exposes only the modern one, while older Windows versions
// expose only the Vista one. We try modern first and fall back to Vista.

#[allow(non_upper_case_globals)]
const CLSID_PolicyConfig: GUID = GUID::from_u128(0x870AF99C_171D_4F9E_AF0D_E63DF40C2BC9);

#[allow(non_upper_case_globals)]
const IID_IPolicyConfig: GUID = GUID::from_u128(0xF8679F50_850A_41CF_9C72_430F290290C8);

#[allow(non_upper_case_globals)]
const IID_IPolicyConfigVista: GUID = GUID::from_u128(0x568B9108_44BF_40B4_9006_86AFE5B5A620);

#[allow(non_snake_case)]
#[repr(C)]
struct IPolicyConfig_Vtbl {
    base: windows::core::IUnknown_Vtbl,
    GetMixFormat: usize,
    GetDeviceFormat: usize,
    ResetDeviceFormat: usize,
    SetDeviceFormat: usize,
    GetProcessingPeriod: usize,
    SetProcessingPeriod: usize,
    GetShareMode: usize,
    SetShareMode: usize,
    GetPropertyValue: usize,
    SetPropertyValue: usize,
    SetDefaultEndpoint: unsafe extern "system" fn(
        this: *mut std::ffi::c_void,
        device_id: PCWSTR,
        role: i32,
    ) -> HRESULT,
    SetEndpointVisibility: usize,
}

#[derive(Clone)]
#[repr(transparent)]
struct IPolicyConfig(windows::core::IUnknown);

unsafe impl Interface for IPolicyConfig {
    type Vtable = IPolicyConfig_Vtbl;
    const IID: GUID = IID_IPolicyConfig;
}

impl IPolicyConfig {
    unsafe fn set_default_endpoint(&self, device_id: PCWSTR, role: ERole) -> HRESULT {
        let vtable = (Interface::as_raw(self) as *mut *mut IPolicyConfig_Vtbl).read();
        ((*vtable).SetDefaultEndpoint)(Interface::as_raw(self), device_id, role.0)
    }
}

#[allow(non_snake_case)]
#[repr(C)]
struct IPolicyConfigVista_Vtbl {
    base: windows::core::IUnknown_Vtbl,
    GetMixFormat: usize,
    GetDeviceFormat: usize,
    SetDeviceFormat: usize,
    GetProcessingPeriod: usize,
    SetProcessingPeriod: usize,
    GetShareMode: usize,
    SetShareMode: usize,
    GetPropertyValue: usize,
    SetPropertyValue: usize,
    SetDefaultEndpoint: unsafe extern "system" fn(
        this: *mut std::ffi::c_void,
        device_id: PCWSTR,
        role: i32,
    ) -> HRESULT,
    SetEndpointVisibility: usize,
}

#[derive(Clone)]
#[repr(transparent)]
struct IPolicyConfigVista(windows::core::IUnknown);

unsafe impl Interface for IPolicyConfigVista {
    type Vtable = IPolicyConfigVista_Vtbl;
    const IID: GUID = IID_IPolicyConfigVista;
}

impl IPolicyConfigVista {
    unsafe fn set_default_endpoint(&self, device_id: PCWSTR, role: ERole) -> HRESULT {
        let vtable = (Interface::as_raw(self) as *mut *mut IPolicyConfigVista_Vtbl).read();
        ((*vtable).SetDefaultEndpoint)(Interface::as_raw(self), device_id, role.0)
    }
}

unsafe fn set_default_endpoint(device_id: PCWSTR, role: ERole) -> Option<HRESULT> {
    let unknown: windows::core::IUnknown =
        match CoCreateInstance(&CLSID_PolicyConfig, None, CLSCTX_ALL) {
            Ok(u) => u,
            Err(e) => {
                crate::log::write(&format!(
                    "set_default_endpoint: CoCreateInstance(PolicyConfig) failed: {e:?}"
                ));
                return None;
            }
        };
    if let Ok(p) = unknown.cast::<IPolicyConfig>() {
        return Some(p.set_default_endpoint(device_id, role));
    }
    if let Ok(p) = unknown.cast::<IPolicyConfigVista>() {
        return Some(p.set_default_endpoint(device_id, role));
    }
    crate::log::write("set_default_endpoint: neither IPolicyConfig nor IPolicyConfigVista supported");
    None
}

pub fn toggle_output(cfg: &Config) -> bool {
    ensure_com();
    unsafe {
        let current = get_current_output(cfg);
        // Same order of attempts as Linux. The second target is the fallback:
        // if the preferred one has no endpoint (headset switched off, say), it
        // takes the other rather than leaving audio on a device that is
        // neither.
        let targets = toggle_targets(current, cfg);
        crate::log::write(&format!(
            "toggle_output: current={current:?}, targets={targets:?}"
        ));

        let Some(enumerator) = enumerator() else {
            crate::log::write("toggle_output: enumerator failed");
            return false;
        };
        // Include UNPLUGGED + DISABLED: a Bluetooth headset can sit in those
        // states between sessions, and IPolicyConfig::SetDefaultEndpoint still
        // accepts the device ID — Windows promotes it to Active when it
        // reconnects.
        let states = DEVICE_STATE(
            DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0 | DEVICE_STATE_DISABLED.0,
        );
        let coll = match enumerator.EnumAudioEndpoints(eRender, states) {
            Ok(c) => c,
            Err(e) => {
                crate::log::write(&format!("toggle_output: EnumAudioEndpoints failed: {e:?}"));
                return false;
            }
        };
        let n = coll.GetCount().unwrap_or(0);
        crate::log::write(&format!("toggle_output: {n} render endpoints (active+unplugged+disabled)"));

        // Collect the names once; both targets are tested against the same
        // enumeration.
        let mut endpoints: Vec<(String, IMMDevice)> = Vec::new();
        for i in 0..n {
            let Ok(dev) = coll.Item(i) else { continue };
            let Some(name) = device_friendly_name_lc(&dev) else { continue };
            let state = dev.GetState().map(|s| s.0).unwrap_or(0);
            crate::log::write(&format!("  endpoint[{i}] state={state} name='{name}'"));
            endpoints.push((name, dev));
        }

        let mut target_id: Option<windows::core::PWSTR> = None;
        for pattern in &targets {
            match endpoints.iter().find(|(name, _)| name.contains(pattern.as_str())) {
                Some((_, dev)) => {
                    if let Ok(id) = dev.GetId() {
                        crate::log::write(&format!("toggle_output: target '{pattern}'"));
                        target_id = Some(id);
                        break;
                    }
                }
                None => crate::log::write(&format!(
                    "toggle_output: '{pattern}' has no endpoint; trying the next"
                )),
            }
        }
        let Some(id) = target_id else {
            crate::log::write("toggle_output: nenhum alvo casou");
            return false;
        };

        let hr_default = set_default_endpoint(PCWSTR(id.0), eMultimedia);
        let hr_comm = set_default_endpoint(PCWSTR(id.0), eCommunications);
        crate::log::write(&format!(
            "toggle_output: SetDefaultEndpoint multimedia={:?}, communications={:?}",
            hr_default.map(|h| format!("{:#x}", h.0)),
            hr_comm.map(|h| format!("{:#x}", h.0)),
        ));

        let ok = matches!(hr_default, Some(h) if h.0 >= 0)
            || matches!(hr_comm, Some(h) if h.0 >= 0);
        ok
    }
}

/// List every audio render endpoint regardless of state. Useful for diagnosing
/// device-name mismatches (e.g. the Soundcore appears as just "Liberty 4 Pro"
/// without the "Soundcore" prefix in some firmware versions).
pub fn list_all_endpoints() -> Vec<(String, u32)> {
    use windows::Win32::Media::Audio::DEVICE_STATE_NOTPRESENT;
    ensure_com();
    let all = DEVICE_STATE(
        DEVICE_STATE_ACTIVE.0
            | DEVICE_STATE_DISABLED.0
            | DEVICE_STATE_NOTPRESENT.0
            | DEVICE_STATE_UNPLUGGED.0,
    );
    unsafe {
        let Some(enumerator) = enumerator() else { return Vec::new() };
        let Ok(coll) = enumerator.EnumAudioEndpoints(eRender, all) else { return Vec::new() };
        let n = coll.GetCount().unwrap_or(0);
        let mut out = Vec::with_capacity(n as usize);
        for i in 0..n {
            let Ok(dev) = coll.Item(i) else { continue };
            let Some(name) = device_friendly_name_lc(&dev) else { continue };
            let state = dev.GetState().map(|s| s.0).unwrap_or(0);
            out.push((name, state));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Print every audio endpoint with its state so the user can paste the
    /// real name of the Soundcore device into battery-widget.toml.
    /// Run with:
    ///   cargo test --bin battery-widget audio::tests::dump_all -- --nocapture --test-threads=1
    #[test]
    fn dump_all_endpoints() {
        let list = list_all_endpoints();
        eprintln!("--- {} render endpoints ---", list.len());
        for (name, state) in &list {
            let state_name = match *state {
                1 => "ACTIVE",
                2 => "DISABLED",
                4 => "NOTPRESENT",
                8 => "UNPLUGGED",
                _ => "?",
            };
            eprintln!("  [{state_name:>10}] {name}");
        }
    }

    #[test]
    fn current_output_returns_something() {
        let cfg = Config::default();
        let kind = get_current_output(&cfg);
        eprintln!(
            "current_output = {kind:?} (primary='{}' secondary='{}')",
            cfg.primary, cfg.secondary
        );
    }

    /// Tries toggling and back. Skips if the primary device isn't visible in
    /// the system right now (e.g. headphones unpaired).
    #[test]
    fn toggle_round_trip() {
        let cfg = Config::default();
        let primary_lc = cfg.primary.to_lowercase();
        let secondary_lc = cfg.secondary.to_lowercase();
        let endpoints = list_all_endpoints();
        let has_primary = endpoints.iter().any(|(n, s)| *s == 1 && n.contains(&primary_lc));
        let has_secondary = endpoints.iter().any(|(n, s)| *s == 1 && n.contains(&secondary_lc));
        if !has_primary || !has_secondary {
            eprintln!(
                "skipping: need both '{}' and '{}' as active render endpoints. has_primary={has_primary} has_secondary={has_secondary}",
                cfg.primary, cfg.secondary
            );
            return;
        }

        let before = get_current_output(&cfg);
        eprintln!("before toggle: {before:?}");
        if before == AudioOutputKind::Unknown {
            eprintln!("skipping: current output is Unknown");
            return;
        }
        let first = toggle_output(&cfg);
        let mid = get_current_output(&cfg);
        eprintln!("after 1st toggle: returned={first}, current={mid:?}");

        let second = toggle_output(&cfg);
        let after = get_current_output(&cfg);
        eprintln!("after 2nd toggle: returned={second}, current={after:?}");

        assert!(first, "first toggle returned false");
        assert!(second, "second toggle returned false");
        assert_eq!(before, after, "round-trip didn't return to initial state");
    }
}
