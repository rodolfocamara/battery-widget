//! BLE advertisements on Linux — the counterpart of Windows'
//! `BluetoothLEAdvertisementWatcher` (WinRT).
//!
//! BlueZ does not deliver advertisements as individual events: it keeps the
//! last payload seen for each device in the `ServiceData` property of
//! `org.bluez.Device1` and emits `PropertiesChanged` when it changes. Where
//! Windows gets one callback per packet, here the watcher turns LE discovery
//! on and re-reads the snapshot at a fixed interval. The practical effect is
//! the same, because the consumer already works from state differences — and
//! `DuplicateData` in the discovery filter keeps the daemon from suppressing
//! repeated updates.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use super::bluez::Device;
use crate::battery::{parse_fast_pair, BatteryPart, BatterySnapshot};

/// Interval between re-reads of the BlueZ snapshot.
const POLL_INTERVAL: Duration = Duration::from_secs(2);
/// Same keepalive as the Windows watcher: re-emit the reading periodically
/// even when nothing changed, so the consumer knows the device is still alive.
const KEEPALIVE: Duration = Duration::from_secs(5);
/// Maximum distance, in percentage points, between the Fast Pair reading and
/// the aggregate battery BlueZ already reports for the connected headset. It
/// exists to reject someone else's earbuds: both numbers describe the same
/// device, so diverging by a lot means it is not the same device. Twenty
/// points because the HFP aggregate has 10% granularity and can also lag
/// behind the advertisement.
const MAX_AGGREGATE_DELTA: i16 = 20;

pub struct BleWatcher {
    shutdown: Arc<AtomicBool>,
    join: JoinHandle<()>,
}

impl BleWatcher {
    /// Starts the watcher on its own thread. `on_snapshot` is called on every
    /// new reading (or on the keepalive) with the payload already parsed.
    ///
    /// `patterns` are the `match` values of the headset slots in the config.
    /// They do not filter the advertiser directly — see `pick_fast_pair` for
    /// why — but they say which device has to be connected for any
    /// advertisement to be accepted at all.
    pub fn start(
        patterns: Vec<String>,
        on_snapshot: impl Fn(BatterySnapshot) + Send + 'static,
    ) -> Self {
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_t = shutdown.clone();
        let join = thread::spawn(move || run(shutdown_t, patterns, on_snapshot));
        Self { shutdown, join }
    }

    pub fn stop(self) {
        self.shutdown.store(true, Ordering::Relaxed);
        let _ = self.join.join();
    }
}

fn run(shutdown: Arc<AtomicBool>, patterns: Vec<String>, on_snapshot: impl Fn(BatterySnapshot)) {
    // The connection is retried on every turn until it succeeds. The widget
    // usually starts from the session autostart, in parallel with
    // bluetooth.service — treating the first failure as final left Fast Pair
    // dead for the whole session, with a single log line as the only clue.
    let mut bluez: Option<super::bluez::Bluez> = None;
    let mut discovering = false;
    let mut last: (BatteryPart, BatteryPart, SystemTime) =
        (BatteryPart::EMPTY, BatteryPart::EMPTY, SystemTime::UNIX_EPOCH);

    while !shutdown.load(Ordering::Relaxed) {
        if bluez.is_none() {
            bluez = super::bluez::Bluez::connect();
            discovering = false;
        }
        if let Some(b) = &bluez {
            // Reading the snapshot costs nothing on the radio: it is a D-Bus
            // call into what BlueZ already has in memory, and it works whether
            // or not discovery is on.
            let devices = b.devices();

            // Discovery is the part that actually costs something. It puts the
            // adapter into active LE scanning for as long as it is on, which
            // makes advertisers answer our scan requests and makes the antenna
            // share time with any A2DP link in progress. With no configured
            // headset connected there is nothing to gain from it —
            // `pick_fast_pair` rejects every advertisement in that state — so
            // the scan follows the connection.
            let wanted = headset_connected(&devices, &patterns);
            if wanted && !discovering {
                discovering = b.start_le_discovery();
                if discovering {
                    crate::log::write("ble: discovery on (headset connected)");
                }
            } else if !wanted && discovering {
                b.stop_discovery();
                discovering = false;
                crate::log::write("ble: discovery off (no headset connected)");
            }

            if let Some(pick) = pick_fast_pair(&devices, &patterns) {
                let now = SystemTime::now();
                let changed = last.0 != pick.left || last.1 != pick.right;
                let keepalive = now.duration_since(last.2).unwrap_or(Duration::ZERO) >= KEEPALIVE;
                if changed || keepalive {
                    // The dump only goes out when there is news: formatting it
                    // on every poll turn would fill the log (capped at 1 MB)
                    // with repetition.
                    crate::log::write(&format!(
                        "BLE Fast Pair from '{}' (rssi={:?}, {} bytes): {}",
                        pick.name,
                        pick.rssi,
                        pick.payload.len(),
                        crate::log::hex(pick.payload)
                    ));
                    last = (pick.left, pick.right, now);
                    on_snapshot(BatterySnapshot {
                        left: pick.left,
                        right: pick.right,
                        seen_at: now,
                        aggregate: false,
                    });
                }
            }
        }
        thread::sleep(POLL_INTERVAL);
    }

    if let Some(b) = &bluez {
        if discovering {
            b.stop_discovery();
        }
    }
    crate::log::write("ble: watcher stopped");
}

/// The advertisement chosen to feed the headset cell.
struct Pick<'a> {
    name: &'a str,
    payload: &'a [u8],
    rssi: Option<i16>,
    left: BatteryPart,
    right: BatteryPart,
}

/// Is any configured headset connected right now?
///
/// This gates both what we accept and whether we scan at all, so it is one
/// function rather than the same `find` written twice.
fn headset_connected(devices: &[Device], patterns: &[String]) -> bool {
    anchor(devices, patterns).is_some()
}

/// The connected headset the advertisement is checked against.
fn anchor<'a>(devices: &'a [Device], patterns: &[String]) -> Option<&'a Device> {
    devices
        .iter()
        .find(|d| d.connected && matches_any(&d.name, patterns))
}

/// Picks, among the devices BlueZ knows about, the Fast Pair advertisement
/// that belongs to the configured headset.
///
/// The previous version matched the advertiser by name, like Windows does, and
/// never found anything: the earbuds broadcast Fast Pair from a random address
/// separate from the one they are paired with, and BlueZ creates a nameless
/// `Device1` of its own for it. Measured here with a Liberty 4 Pro: the paired
/// device came with `ServiceData=None`, while an anonymous `C0:5C:72:00:66:84`
/// carried `33 53 4e 64` — L=83%, R=78%, case=100%. That address is a static
/// random one, so it changes on every power cycle of the earbuds (every trip
/// to the case); pinning it in the config would not work either.
///
/// What is left is identifying the advertiser by corroboration:
///
/// 1. a headset slot has to be **connected** — with no headset in use no
///    advertisement is accepted, which is what keeps the cell from being fed
///    by someone else's device while yours is put away;
/// 2. the values have to agree with the aggregate battery BlueZ already
///    reports for that headset (`MAX_AGGREGATE_DELTA`);
/// 3. on a tie, the strongest RSSI wins.
///
/// This preserves the protection the name filter was reaching for — the
/// spurious "5% charging" reading that motivated that filter would be rejected
/// today by rule 2, with the aggregate at 80% — without depending on a name
/// the advertiser never has.
fn pick_fast_pair<'a>(devices: &'a [Device], patterns: &[String]) -> Option<Pick<'a>> {
    let anchor = anchor(devices, patterns)?;

    let mut best: Option<Pick<'a>> = None;
    for device in devices {
        let Some(payload) = device.fast_pair.as_deref() else { continue };
        let Some((left, right)) = parse_fast_pair(payload) else { continue };
        // A frame can carry the battery TLV with unknown values only (0x7f on
        // both sides, seen with both earbuds in the case). That is not data.
        if left.percent < 0 && right.percent < 0 {
            continue;
        }
        let candidate = Pick { name: &device.name, payload, rssi: device.rssi, left, right };

        // An advertiser that identifies itself by name needs no heuristic.
        if matches_any(&device.name, patterns) {
            return Some(candidate);
        }
        if let Some(aggregate) = anchor.battery {
            if !agrees_with_aggregate(left, right, aggregate) {
                continue;
            }
        }
        if best.as_ref().is_none_or(|b| candidate.rssi > b.rssi) {
            best = Some(candidate);
        }
    }
    best
}

/// Is either side close enough to the BlueZ aggregate?
///
/// One is enough: with an earbud in the case the other side comes back as
/// unknown, and with one earbud in use the two sides drift apart as they
/// discharge.
fn agrees_with_aggregate(left: BatteryPart, right: BatteryPart, aggregate: u8) -> bool {
    [left, right]
        .into_iter()
        .filter(|part| part.percent >= 0)
        .any(|part| (i16::from(part.percent) - i16::from(aggregate)).abs() <= MAX_AGGREGATE_DELTA)
}

/// Does the device name match any of the configured patterns?
///
/// With no patterns nothing matches — and that is the right behaviour: only
/// headset slots use Fast Pair, so a config without a headset should accept no
/// advertisement at all.
fn matches_any(name: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|p| name.contains(p.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_configured_headset() {
        let patterns = vec!["soundcore liberty 4 pro".to_string()];
        assert!(matches_any("soundcore liberty 4 pro", &patterns));
    }

    #[test]
    fn without_patterns_nothing_matches() {
        assert!(!matches_any("soundcore liberty 4 pro", &[]));
    }

    /// A real frame captured from a Liberty 4 Pro, with the battery values
    /// parameterised: version, account key filter, salt and the 0x3 TLV.
    fn advert(left: u8, right: u8) -> Vec<u8> {
        vec![0x2C, 0xFE, 0x00, 0x40, 0x00, 0x21, 0x0B, 0x01, 0x11, 0xBA, 0x33, left, right, 0x64]
    }

    fn device(name: &str, connected: bool, battery: Option<u8>) -> Device {
        Device { name: name.to_string(), connected, battery, fast_pair: None, rssi: None }
    }

    fn advertiser(name: &str, payload: Vec<u8>, rssi: i16) -> Device {
        Device {
            name: name.to_string(),
            connected: false,
            battery: None,
            fast_pair: Some(payload),
            rssi: Some(rssi),
        }
    }

    fn patterns() -> Vec<String> {
        vec!["soundcore liberty 4 pro".to_string()]
    }

    /// Regression for the bug this module had: the earbuds advertise from a
    /// nameless random address, and the name filter threw away the only frame
    /// that carries L/R. With the headset connected and the aggregate
    /// corroborating, it gets in.
    #[test]
    fn random_address_advertiser_feeds_the_cell() {
        let devices = vec![
            device("soundcore liberty 4 pro", true, Some(80)),
            advertiser("c0-69-a4-db-3e-bd", advert(83, 78), -72),
        ];
        let pick = pick_fast_pair(&devices, &patterns()).expect("advertisement should be accepted");
        assert_eq!(pick.left.percent, 83);
        assert_eq!(pick.right.percent, 78);
    }

    /// With no headset connected there is nothing to corroborate against — the
    /// state in which the cell used to be fed by someone else's device.
    #[test]
    fn without_a_connected_headset_nothing_is_accepted() {
        let devices = vec![
            device("soundcore liberty 4 pro", false, None),
            advertiser("c0-69-a4-db-3e-bd", advert(83, 78), -72),
        ];
        assert!(pick_fast_pair(&devices, &patterns()).is_none());
    }

    /// The case that motivated the name filter: a "5% charging" advertisement
    /// while the connected headset reports 80%.
    #[test]
    fn rejects_advertiser_that_disagrees_with_the_aggregate() {
        let devices = vec![
            device("soundcore liberty 4 pro", true, Some(80)),
            advertiser("c0-60-f9-a6-77-bc", advert(0x85, 0x85), -60),
        ];
        assert!(pick_fast_pair(&devices, &patterns()).is_none());
    }

    #[test]
    fn strongest_rssi_wins_among_plausible_advertisers() {
        let devices = vec![
            device("soundcore liberty 4 pro", true, Some(80)),
            advertiser("c0-11-11-11-11-11", advert(70, 70), -90),
            advertiser("c0-22-22-22-22-22", advert(82, 79), -55),
        ];
        let pick = pick_fast_pair(&devices, &patterns()).expect("one of the two should get in");
        assert_eq!(pick.name, "c0-22-22-22-22-22");
    }

    /// Both earbuds in the case: the TLV is there but both sides come back
    /// unknown (0x7f). That is not a reading, and must not become an empty
    /// cell.
    #[test]
    fn frame_without_known_sides_is_not_data() {
        let devices = vec![
            device("soundcore liberty 4 pro", true, Some(80)),
            advertiser("c0-69-a4-db-3e-bd", advert(0x7F, 0x7F), -72),
        ];
        assert!(pick_fast_pair(&devices, &patterns()).is_none());
    }

    /// One side in the case (0x7f) and the other in use: the reading counts,
    /// and the unknown side arrives empty for the renderer to decide about.
    #[test]
    fn one_side_unknown_still_counts() {
        let devices = vec![
            device("soundcore liberty 4 pro", true, Some(80)),
            advertiser("c0-69-a4-db-3e-bd", advert(76, 0x7F), -72),
        ];
        let pick = pick_fast_pair(&devices, &patterns()).expect("the left side is valid data");
        assert_eq!(pick.left.percent, 76);
        assert_eq!(pick.right.percent, -1);
    }

    /// When BlueZ has no aggregate for the headset, rule 1 (headset connected)
    /// and the RSSI are all that is left. It is the best that can be done
    /// without corroboration.
    #[test]
    fn without_aggregate_the_connection_is_the_only_guard() {
        let devices = vec![
            device("soundcore liberty 4 pro", true, None),
            advertiser("c0-69-a4-db-3e-bd", advert(83, 78), -72),
        ];
        assert!(pick_fast_pair(&devices, &patterns()).is_some());
    }

    /// Scanning follows the connection: it is the only part of this module
    /// that touches the radio, and with nothing connected it would be pure
    /// waste, since no advertisement would be accepted anyway.
    #[test]
    fn scanning_is_wanted_only_while_a_headset_is_connected() {
        let connected = vec![device("soundcore liberty 4 pro", true, Some(80))];
        let away = vec![device("soundcore liberty 4 pro", false, None)];
        let other = vec![device("some other device", true, Some(50))];

        assert!(headset_connected(&connected, &patterns()));
        assert!(!headset_connected(&away, &patterns()));
        assert!(!headset_connected(&other, &patterns()));
    }
}
