//! Diagnostic mode (`battery-widget --probe`): print what every battery
//! source sees, then exit.
//!
//! It exists because failures in this app are almost always discovery, not
//! logic: a cell that fails to appear can be a hidraw permission, a config
//! pattern that does not match, or a device that simply does not report a
//! battery. Without this, diagnosis would mean reading the log with the UI
//! running.

use crate::config::Config;

pub fn run(cfg: &Config) {
    println!("battery-widget — diagnostics\n");

    println!("config:");
    println!("  audio primary   = {:?}", cfg.primary);
    println!("  audio secondary = {:?}", cfg.secondary);
    println!("  ble_disabled    = {}", cfg.ble_disabled);
    for (i, slot) in cfg.devices.iter().enumerate() {
        println!(
            "  slot {i}: match={:?} kind={:?} alert_below={}",
            slot.pattern, slot.kind, slot.alert_below
        );
    }
    println!();

    platform_sources(cfg);

    let patterns: Vec<String> = cfg.devices.iter().map(|d| d.pattern.clone()).collect();

    println!("system poll (what feeds the cells):");
    for (slot, poll) in crate::platform::devbatt::poll_all(&patterns).iter().enumerate() {
        println!(
            "  slot {slot} ({}): percent={:?} offline={}",
            cfg.devices[slot].pattern, poll.percent, poll.offline
        );
    }
    println!();

    println!("HID++ (receiver Logitech):");
    let hidpp = crate::platform::hidpp::poll(&cfg.devices);
    if hidpp.iter().all(Option::is_none) {
        println!("  no readings");
        #[cfg(target_os = "linux")]
        println!("  (if the keyboard is on, check access to /dev/hidraw — see packaging/)");
    }
    for (slot, reading) in hidpp.iter().enumerate() {
        if let Some((percent, charging)) = reading {
            println!(
                "  slot {slot} ({}): {percent}% charging={charging}",
                cfg.devices[slot].pattern
            );
        }
    }
    println!();

    #[cfg(target_os = "linux")]
    {
        println!("HID++ feature table (what the device actually has):");
        let dump = crate::platform::hidpp::dump_features();
        if dump.is_empty() {
            println!("  no device answered");
        }
        for (dev_idx, table) in dump {
            println!("  device {dev_idx}: {} features", table.len());
            for (idx, id, typ, ver) in table {
                let known = match id {
                    0x1000 => " (Battery Level Status)",
                    0x1001 => " (Battery Voltage)",
                    0x1004 => " (Unified Battery)",
                    0x1F20 => " (ADC Measurement)",
                    0x0005 => " (Device Type/Name)",
                    _ => "",
                };
                println!("    idx {idx:>2}  id {id:#06x}  tipo {typ:#04x} v{ver}{known}");
            }
        }
        println!();
    }

    println!("audio:");
    println!("  current output = {:?}", crate::platform::audio::get_current_output(cfg));
    for (name, state) in crate::platform::audio::list_all_endpoints() {
        println!("  [{state}] {name}");
    }
}

#[cfg(target_os = "linux")]
fn platform_sources(_cfg: &Config) {
    use crate::platform::{bluez::Bluez, devbatt::sysfs_batteries};

    println!("/sys/class/power_supply (scope=Device):");
    let batteries = sysfs_batteries();
    if batteries.is_empty() {
        println!("  no peripheral battery exposed by the kernel");
    }
    for b in &batteries {
        println!("  {:<28} {}% charging={}", b.name, b.percent, b.charging);
    }
    println!();

    println!("BlueZ:");
    match Bluez::connect() {
        None => println!("  unavailable"),
        Some(bluez) => {
            let devices = bluez.devices();
            if devices.is_empty() {
                println!("  no known devices");
            }
            for d in &devices {
                let fast_pair = match &d.fast_pair {
                    Some(p) => format!(
                        " fast_pair=[{}]",
                        crate::log::hex(p)
                    ),
                    None => String::new(),
                };
                println!(
                    "  {:<28} connected={:<5} battery={:?}{fast_pair}",
                    d.name, d.connected, d.battery
                );
            }
        }
    }
    println!();
}

#[cfg(windows)]
fn platform_sources(_cfg: &Config) {}
