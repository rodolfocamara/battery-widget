#![cfg_attr(windows, windows_subsystem = "windows")]

mod alert;
mod audio;
mod battery;
mod config;
mod hidpp;
mod log;
mod platform;
mod probe;
mod quicklight;
mod render;

#[cfg(windows)]
mod win_app;

#[cfg(target_os = "linux")]
mod linux_app;

fn main() {
    crate::log::init();
    let cfg = config::Config::load();

    // Diagnostic mode: print everything the battery sources can see, then
    // exit. It is how you check hardware without bringing the UI up — and the
    // first command to run when a cell fails to appear.
    if std::env::args().skip(1).any(|a| a == "--probe") {
        probe::run(&cfg);
        return;
    }

    crate::log::write(&format!(
        "config: primary='{}' secondary='{}' ble_disabled={} devices={:?}",
        cfg.primary, cfg.secondary, cfg.ble_disabled, cfg.devices
    ));

    #[cfg(windows)]
    win_app::run(cfg);

    #[cfg(target_os = "linux")]
    linux_app::run(cfg);
}
