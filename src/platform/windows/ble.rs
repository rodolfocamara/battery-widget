use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use windows::core::Result;
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementWatcher, BluetoothLEScanningMode,
};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::DataReader;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::battery::{parse_fast_pair, BatteryPart, BatterySnapshot};

pub struct BleWatcher {
    shutdown: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl BleWatcher {
    pub fn start(hwnd: HWND) -> Self {
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_t = shutdown.clone();
        // HWND is not Send (it wraps *mut c_void). Pass raw isize and reconstruct inside thread.
        let hwnd_raw = hwnd.0 as isize;
        let join = thread::spawn(move || {
            unsafe {
                let _ = RoInitialize(RO_INIT_MULTITHREADED);
            }
            if let Err(e) = run_watcher(hwnd_raw, shutdown_t) {
                crate::log::write(&format!("BLE watcher error: {e:?}"));
            }
        });
        Self {
            shutdown,
            join: Some(join),
        }
    }

    pub fn stop(mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn run_watcher(hwnd_raw: isize, shutdown: Arc<AtomicBool>) -> Result<()> {
    let watcher = BluetoothLEAdvertisementWatcher::new()?;
    watcher.SetScanningMode(BluetoothLEScanningMode::Active)?;

    // Shared state across WinRT thread-pool callbacks: (left, right, last_posted_time).
    // Mutex protects against concurrent callbacks.
    let last_state: Arc<std::sync::Mutex<(BatteryPart, BatteryPart, SystemTime)>> =
        Arc::new(std::sync::Mutex::new((
            BatteryPart::EMPTY,
            BatteryPart::EMPTY,
            SystemTime::UNIX_EPOCH,
        )));
    let last_state_cb = last_state.clone();

    let handler = TypedEventHandler::new(
        move |_sender: &Option<BluetoothLEAdvertisementWatcher>,
              args: &Option<
            windows::Devices::Bluetooth::Advertisement::BluetoothLEAdvertisementReceivedEventArgs,
        >| {
            let Some(args) = args else {
                return Ok(());
            };
            let Ok(adv) = args.Advertisement() else {
                return Ok(());
            };
            let Ok(sections) = adv.DataSections() else {
                return Ok(());
            };
            let Ok(iter) = sections.First() else {
                return Ok(());
            };
            while iter.HasCurrent().unwrap_or(false) {
                let Ok(section) = iter.Current() else {
                    let _ = iter.MoveNext();
                    continue;
                };
                // 0x16 = Service Data (16-bit UUID) — this is where Fast Pair data lives.
                if section.DataType().unwrap_or(0) != 0x16 {
                    let _ = iter.MoveNext();
                    continue;
                }
                let Ok(buf) = section.Data() else {
                    let _ = iter.MoveNext();
                    continue;
                };
                let len = buf.Length().unwrap_or(0) as usize;
                let mut bytes = vec![0u8; len];
                if let Ok(reader) = DataReader::FromBuffer(&buf) {
                    let _ = reader.ReadBytes(&mut bytes);
                }
                // Only Fast Pair packets are interesting; log the raw bytes so
                // future-us can debug parser issues without rebuilding.
                if bytes.len() >= 2 && bytes[0] == 0x2C && bytes[1] == 0xFE {
                    let hex = crate::log::hex(&bytes);
                    crate::log::write(&format!("BLE Fast Pair packet ({} bytes): {hex}", bytes.len()));
                }
                if let Some((l, r)) = parse_fast_pair(&bytes) {
                    let now = SystemTime::now();
                    if let Ok(mut state) = last_state_cb.lock() {
                        let changed = state.0 != l || state.1 != r;
                        let keepalive = now
                            .duration_since(state.2)
                            .unwrap_or(Duration::ZERO)
                            >= Duration::from_secs(5);
                        if changed || keepalive {
                            *state = (l, r, now);
                            drop(state);
                            let snap = BatterySnapshot {
                                left: l,
                                right: r,
                                seen_at: now,
                                aggregate: false,
                            };
                            let boxed = Box::into_raw(Box::new(snap));
                            unsafe {
                                let _ = PostMessageW(
                                    HWND(hwnd_raw as *mut core::ffi::c_void),
                                    crate::platform::window::WM_APP_BLE,
                                    WPARAM(0),
                                    LPARAM(boxed as isize),
                                );
                            }
                        }
                    }
                    // Fast Pair TLV found — no need to check other sections.
                    return Ok(());
                }
                let _ = iter.MoveNext();
            }
            Ok(())
        },
    );

    watcher.Received(&handler)?;
    watcher.Start()?;
    crate::log::write("BLE watcher started");

    while !shutdown.load(Ordering::Relaxed) {
        thread::park_timeout(Duration::from_millis(500));
    }

    let _ = watcher.Stop();
    crate::log::write("BLE watcher stopped");
    Ok(())
}
