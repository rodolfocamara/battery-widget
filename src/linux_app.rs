//! Widget lifecycle on Linux.
//!
//! Windows has a message pump with `SetTimer`; the equivalent here is a
//! calloop loop over the Wayland socket, three timers and a channel from the
//! background threads.
//!
//! The architectural difference worth recording: on Windows the battery poll
//! runs inside `WndProc` (via `PostMessage`), and HID++ can block for seconds
//! waiting for a sleeping keyboard to wake. That goes unnoticed there because
//! the window is painted by `UpdateLayeredWindow` and does not depend on the
//! loop to stay visible. On Wayland, stalling the loop stalls frame delivery
//! and the widget freezes — so every blocking poll lives on its own thread and
//! arrives here as an event.

use std::os::fd::AsRawFd;
use std::time::Duration;

use smithay_client_toolkit::reexports::calloop::{
    channel, timer::TimeoutAction, timer::Timer, EventLoop,
};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use wayland_client::Connection;

use crate::config::Config;
use crate::platform::window::{AppEvent, Widget};
use crate::render::ANIM_INTERVAL;

/// Battery poll interval (system + HID++), the same as on Windows.
const BATTERY_INTERVAL: Duration = Duration::from_secs(30);
/// Re-check of the current audio output.
const AUDIO_INTERVAL: Duration = Duration::from_secs(10);
/// Maintenance tick: expires old cells and repaints what changed.
const STATUS_INTERVAL: Duration = Duration::from_secs(1);
/// LED auto-off check.
const LED_INTERVAL: Duration = Duration::from_secs(60);

pub fn run(cfg: Config) {
    let _instance = match acquire_single_instance() {
        Some(lock) => lock,
        None => {
            crate::log::write("another instance is already running — exiting");
            return;
        }
    };

    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("battery-widget: no Wayland connection ({e}).");
            return;
        }
    };

    let (mut widget, event_queue) = match Widget::new(&conn, cfg.clone()) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("battery-widget: {e}");
            return;
        }
    };
    let qh = event_queue.handle();

    let mut event_loop: EventLoop<'static, Widget> = match EventLoop::try_new() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("battery-widget: event loop: {e}");
            return;
        }
    };
    let handle = event_loop.handle();
    // The widget schedules the decay of the click flash on its own.
    widget.set_loop_handle(handle.clone());

    if let Err(e) = WaylandSource::new(conn.clone(), event_queue).insert(handle.clone()) {
        eprintln!("battery-widget: fonte Wayland: {e}");
        return;
    }

    // Channel from the background threads into the loop.
    let (tx, rx) = channel::channel::<AppEvent>();
    if let Err(e) = handle.insert_source(rx, {
        move |event, _, widget| {
            if let channel::Event::Msg(msg) = event {
                widget.apply(msg);
                widget.redraw_if_needed();
            }
        }
    }) {
        eprintln!("battery-widget: canal de eventos: {e}");
        return;
    }

    spawn_pollers(cfg.clone(), tx.clone());
    let watcher = (!cfg.ble_disabled).then(|| {
        let ble_tx = tx.clone();
        // Only headset slots use Fast Pair; the watcher needs them to know
        // which device has to be connected before it accepts anything.
        let patterns: Vec<String> = cfg
            .devices
            .iter()
            .filter(|d| d.kind == crate::config::DeviceKind::Headset)
            .map(|d| d.pattern.clone())
            .collect();
        crate::platform::ble::BleWatcher::start(patterns, move |snapshot| {
            let _ = ble_tx.send(AppEvent::Ble(snapshot));
        })
    });

    // Maintenance: expire stale readings and repaint if anything changed.
    let _ = handle.insert_source(Timer::from_duration(STATUS_INTERVAL), {
        let qh = qh.clone();
        move |_, _, widget| {
            widget.reattach_if_needed(&qh);
            widget.renderer.purge_expired();
            widget.redraw_if_needed();
            TimeoutAction::ToDuration(STATUS_INTERVAL)
        }
    });

    // Animation: only speeds up when something is animating, so the CPU is not
    // woken 15x/s for nothing in an app whose goal is a minimal footprint.
    let _ = handle.insert_source(Timer::from_duration(ANIM_INTERVAL), {
        move |_, _, widget| {
            // Charging animation only: the click flash has its own timer,
            // created on the click so it does not wait for this cadence.
            if widget.renderer.any_charging() {
                widget.renderer.tick_anim();
                widget.draw();
                return TimeoutAction::ToDuration(ANIM_INTERVAL);
            }
            TimeoutAction::ToDuration(Duration::from_secs(1))
        }
    });

    let _ = handle.insert_source(Timer::from_duration(LED_INTERVAL), {
        move |_, _, widget| {
            widget.run_led_auto_off();
            TimeoutAction::ToDuration(LED_INTERVAL)
        }
    });

    widget.draw();
    crate::log::write("widget no ar (layer-shell)");

    let signal = event_loop.get_signal();
    let run_result = event_loop.run(Some(Duration::from_millis(500)), &mut widget, |_widget| {
        // calloop does not know we committed to the surface inside the
        // callbacks; this flush is what actually delivers frames to the
        // compositor.
        if let Err(e) = conn.flush() {
            // Dead connection: without this the process would stay alive with
            // no window, writing the same error to the log every turn.
            crate::log::write(&format!("wayland: flush failed, shutting down: {e}"));
            signal.stop();
        }
    });
    if let Err(e) = run_result {
        crate::log::write(&format!("event loop ended with an error: {e}"));
    }
    // Stop BLE discovery explicitly: leaving it on burns radio and keeps the
    // adapter awake.
    if let Some(w) = watcher {
        w.stop();
    }
}

/// Starts the thread that runs the blocking polls.
fn spawn_pollers(cfg: Config, tx: channel::Sender<AppEvent>) {
    std::thread::spawn(move || {
        let patterns: Vec<String> = cfg.devices.iter().map(|d| d.pattern.clone()).collect();
        let mut last_battery = std::time::Instant::now() - BATTERY_INTERVAL;
        let mut last_audio = std::time::Instant::now() - AUDIO_INTERVAL;
        loop {
            if last_battery.elapsed() >= BATTERY_INTERVAL {
                last_battery = std::time::Instant::now();
                let polls = crate::platform::devbatt::poll_all(&patterns);
                // Peripherals on a Logitech receiver are invisible to the
                // Bluetooth stack — HID++ covers that case and takes priority.
                let hidpp = crate::platform::hidpp::poll(&cfg.devices);
                if tx.send(AppEvent::Battery { polls, hidpp }).is_err() {
                    return;
                }
            }
            if last_audio.elapsed() >= AUDIO_INTERVAL {
                last_audio = std::time::Instant::now();
                let kind = crate::platform::audio::get_current_output(&cfg);
                if tx.send(AppEvent::Audio(kind)).is_err() {
                    return;
                }
            }
            // Sleep until the next deadline instead of waking every 500 ms just
            // to re-evaluate: the real work happens 8 times a minute.
            let next = (BATTERY_INTERVAL.saturating_sub(last_battery.elapsed()))
                .min(AUDIO_INTERVAL.saturating_sub(last_audio.elapsed()));
            std::thread::sleep(next.max(Duration::from_millis(50)));
        }
    });
}

/// Single instance through a file lock in `$XDG_RUNTIME_DIR`. It is the
/// equivalent of the Windows named mutex: the lock dies with the process, even
/// if it is killed, so there is no stale state to clean up.
fn acquire_single_instance() -> Option<std::fs::File> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join("battery-widget.lock"))
        .ok()?;
    // SAFETY: the fd is valid as long as `file` lives; LOCK_NB does not block.
    let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    locked.then_some(file)
}
