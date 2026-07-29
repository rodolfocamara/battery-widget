//! BlueZ client (D-Bus) — the Linux counterpart of the Windows Bluetooth
//! stack.
//!
//! It covers two roles that live in separate modules on Windows:
//!
//! * the `winbatt` one — enumerate paired devices, know which are connected,
//!   and read the battery BlueZ already exposes in `org.bluez.Battery1` (GATT
//!   Battery Service for HOGP peripherals, the HFP indicator for headsets);
//! * the `ble` one — the raw Fast Pair advertisement payload, which arrives in
//!   the `ServiceData` property of `org.bluez.Device1` under UUID 0xFE2C and is
//!   parsed by the same `battery::parse_fast_pair` Windows uses.

use std::collections::HashMap;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

/// The Google Fast Pair UUID as BlueZ writes it in ServiceData keys.
const FAST_PAIR_UUID: &str = "0000fe2c-0000-1000-8000-00805f9b34fb";
/// The two UUID bytes (little-endian) the Fast Pair parser expects at the
/// start of the payload. BlueZ has already split the UUID out into the map
/// key, so we put it back to reuse the Windows parser unchanged.
const FAST_PAIR_UUID_LE: [u8; 2] = [0x2C, 0xFE];

type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

/// A device BlueZ knows about.
#[derive(Clone, Debug)]
pub struct Device {
    /// Friendly name, lowercased — matches the config patterns directly, which
    /// are normalised at parse time as well.
    pub name: String,
    pub connected: bool,
    /// Aggregate battery, when BlueZ has a provider for the device.
    pub battery: Option<u8>,
    /// Fast Pair payload ready for `battery::parse_fast_pair`, or None.
    pub fast_pair: Option<Vec<u8>>,
    /// Signal of the last advertisement, in dBm. BlueZ only publishes it for
    /// devices seen while scanning — a connected device usually has none. It is
    /// the tie-breaker between Fast Pair advertisers.
    pub rssi: Option<i16>,
}

pub struct Bluez {
    conn: Connection,
}

impl Bluez {
    pub fn connect() -> Option<Self> {
        match Connection::system() {
            Ok(conn) => Some(Self { conn }),
            Err(e) => {
                crate::log::write(&format!("bluez: no system bus ({e})"));
                None
            }
        }
    }

    /// Snapshot of every device BlueZ knows about.
    pub fn devices(&self) -> Vec<Device> {
        let Some(objects) = self.managed_objects() else { return Vec::new() };
        objects
            .values()
            .filter_map(|interfaces| {
                let props = interfaces.get("org.bluez.Device1")?;
                // Alias is the name the user sees (and may have renamed); Name
                // is what the device advertises. Alias comes first.
                let name = prop_string(props, "Alias")
                    .or_else(|| prop_string(props, "Name"))
                    .unwrap_or_default()
                    .to_lowercase();
                Some(Device {
                    name,
                    connected: prop_bool(props, "Connected").unwrap_or(false),
                    battery: interfaces
                        .get("org.bluez.Battery1")
                        .and_then(|b| prop_u8(b, "Percentage")),
                    fast_pair: fast_pair_payload(props),
                    rssi: prop_i16(props, "RSSI"),
                })
            })
            .collect()
    }

    /// Turns LE advertisement scanning on. Without it BlueZ does not update
    /// `ServiceData`, and Fast Pair (the earbuds' L/R battery) never arrives.
    ///
    /// `DuplicateData` is essential: without it BlueZ delivers only the first
    /// appearance of each payload and the battery updates vanish.
    pub fn start_le_discovery(&self) -> bool {
        let mut filter: HashMap<&str, Value> = HashMap::new();
        filter.insert("Transport", Value::from("le"));
        filter.insert("DuplicateData", Value::from(true));

        let mut started = false;
        for adapter in self.adapters() {
            let Some(proxy) = self.adapter_proxy(&adapter) else { continue };
            if let Err(e) = proxy.call::<_, _, ()>("SetDiscoveryFilter", &(&filter,)) {
                crate::log::write(&format!("bluez: SetDiscoveryFilter failed on {adapter}: {e}"));
                continue;
            }
            match proxy.call::<_, _, ()>("StartDiscovery", &()) {
                Ok(()) => {
                    crate::log::write(&format!("bluez: LE discovery on for {adapter}"));
                    started = true;
                }
                Err(e) => {
                    // "InProgress" means a scan was already running — not a
                    // failure, ServiceData updates all the same.
                    let msg = e.to_string();
                    if msg.contains("InProgress") {
                        crate::log::write(&format!("bluez: discovery already active on {adapter}"));
                        started = true;
                    } else {
                        crate::log::write(&format!("bluez: StartDiscovery failed: {e}"));
                    }
                }
            }
        }
        started
    }

    pub fn stop_discovery(&self) {
        for adapter in self.adapters() {
            if let Some(proxy) = self.adapter_proxy(&adapter) {
                let _ = proxy.call::<_, _, ()>("StopDiscovery", &());
            }
        }
    }

    fn adapters(&self) -> Vec<String> {
        let Some(objects) = self.managed_objects() else { return Vec::new() };
        objects
            .iter()
            .filter(|(_, ifaces)| ifaces.contains_key("org.bluez.Adapter1"))
            .map(|(path, _)| path.as_str().to_string())
            .collect()
    }

    fn adapter_proxy(&self, path: &str) -> Option<Proxy<'_>> {
        Proxy::new(&self.conn, "org.bluez", path.to_string(), "org.bluez.Adapter1").ok()
    }

    fn managed_objects(&self) -> Option<ManagedObjects> {
        let proxy = Proxy::new(
            &self.conn,
            "org.bluez",
            "/",
            "org.freedesktop.DBus.ObjectManager",
        )
        .ok()?;
        match proxy.call::<_, _, ManagedObjects>("GetManagedObjects", &()) {
            Ok(objects) => Some(objects),
            Err(e) => {
                crate::log::write(&format!("bluez: GetManagedObjects failed: {e}"));
                None
            }
        }
    }
}

/// Extracts the Fast Pair payload from ServiceData, putting back the UUID
/// BlueZ moved into the map key.
fn fast_pair_payload(props: &HashMap<String, OwnedValue>) -> Option<Vec<u8>> {
    let service_data = props.get("ServiceData")?;
    let dict = match &**service_data {
        Value::Dict(d) => d,
        _ => return None,
    };
    for (key, value) in dict.iter() {
        let Value::Str(uuid) = key else { continue };
        if !uuid.as_str().eq_ignore_ascii_case(FAST_PAIR_UUID) {
            continue;
        }
        let bytes = value_to_bytes(value)?;
        let mut payload = Vec::with_capacity(bytes.len() + 2);
        payload.extend_from_slice(&FAST_PAIR_UUID_LE);
        payload.extend_from_slice(&bytes);
        return Some(payload);
    }
    None
}

fn value_to_bytes(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::Array(array) => array
            .iter()
            .map(|v| match v {
                Value::U8(b) => Some(*b),
                _ => None,
            })
            .collect(),
        // Some paths deliver the array wrapped in a variant.
        Value::Value(inner) => value_to_bytes(inner),
        _ => None,
    }
}

fn prop_string(props: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    match &**props.get(key)? {
        Value::Str(s) => Some(s.as_str().to_string()),
        _ => None,
    }
}

fn prop_bool(props: &HashMap<String, OwnedValue>, key: &str) -> Option<bool> {
    match &**props.get(key)? {
        Value::Bool(b) => Some(*b),
        _ => None,
    }
}

fn prop_i16(props: &HashMap<String, OwnedValue>, key: &str) -> Option<i16> {
    match &**props.get(key)? {
        Value::I16(v) => Some(*v),
        _ => None,
    }
}

fn prop_u8(props: &HashMap<String, OwnedValue>, key: &str) -> Option<u8> {
    match &**props.get(key)? {
        Value::U8(v) => Some(*v),
        _ => None,
    }
}
