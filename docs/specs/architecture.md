# Architecture

Why the program is shaped the way it is. Condensed from the design that drove
the port from C#/WinForms to Rust, updated for the Linux port that followed.

## Goal

The predecessor was a WinForms widget showing the L/R battery of Bluetooth
earbuds, at 30–40 MB of working set. The port kept full feature parity and
aimed at **under 10 MB**. Everything below follows from that number.

The last measurement on Windows, against the C# version it replaced:

| | Rust | C# | Reduction |
|---|---|---|---|
| Working set | 15.5 MB | 241.8 MB | 93.6% |
| Private memory | 3.0 MB | 182.8 MB | 98.4% |
| Threads | 6 | 33 | 81% |
| Loaded modules | 39 | 154 | 75% |

Working set landed above the 10 MB target on Windows, and the reason is
structural rather than fixable: BLE advertisement scanning there requires
WinRT, and loading `Windows.Devices.Bluetooth.dll` plus the Bluetooth proxy
costs 4–6 MB on its own. There is no alternative route — the earbuds in
Classic mode refuse an active GATT connection, and the Win32
`bluetoothleapis.h` has no passive advertisement scan. On Linux, where the
same data comes from BlueZ over D-Bus, the process settles at 6.1 MB.

## Key decisions

| Area | Decision |
|---|---|
| Language | Rust 2021 |
| UI | No framework. Win32 layered window on Windows, `zwlr_layer_shell_v1` on Linux |
| Rendering | One BGRA buffer painted by shared code, presented per platform |
| Earbud battery | Fast Pair battery TLV from BLE advertisements |
| Peripheral battery | OS device properties, plus HID++ 2.0 for devices behind a proprietary receiver |
| Audio switching | `IPolicyConfig` (COM, undocumented) on Windows, `pactl` on Linux |
| Config | Minimal TOML, hand-written parser, no dependency |
| Logging | Off unless `BATTERY_WIDGET_LOG=1`, plain file, truncated at 1 MB |
| Build | `panic=abort`, `lto=fat`, `opt-level="z"`, symbols stripped |

The absence of a UI framework and of a TOML crate are the two decisions that
buy the most: both would pull in more memory than the whole widget uses.

## Layout

Everything OS-specific lives under `src/platform/{windows,linux}/`, and both
sides implement the same submodule names. The rest of the tree does not know
where it is running:

```
src/
├── main.rs          entry point, single instance, platform dispatch
├── battery.rs       BatteryPart/BatterySnapshot, Fast Pair TLV parser
├── config.rs        minimal TOML parser, device slots
├── alert.rs         audible alert, per-slot rearm
├── hidpp/           HID++ 2.0 protocol, transport-agnostic
├── render/          canvas, text atlas, icons, cell layout
└── platform/
    ├── windows/     layered window, WinRT watcher, SetupDi, Core Audio
    └── linux/       layer-shell surface, BlueZ, hidraw, pactl
```

`src/render/` paints into a BGRA buffer and knows nothing about the window
system; each platform presents that buffer its own way
(`UpdateLayeredWindow` / `wl_shm`). That is what keeps the two builds looking
identical rather than merely similar.

## Threading

The UI runs on one thread with a message loop (Win32 message pump, Calloop on
Linux). Anything that can block lives elsewhere and arrives as an event:

- **BLE/BlueZ watcher** — its own thread, posts parsed snapshots.
- **HID++ polls** — their own thread. A sleeping keyboard can take seconds to
  answer, which on Linux would stall frame delivery.

Cancellation is a shared `AtomicBool` checked on each wake.

## Constraints worth knowing

- **`IPolicyConfig` is undocumented.** It is the same interface `nircmd` and
  friends use, with hand-declared GUIDs. A failure is caught and reported as
  an error beep rather than a crash.
- **The keyboard percentage is an estimate.** Devices exposing only
  `0x1001 Battery Voltage` have no percentage to read; it comes from a Li-ion
  curve, with a correction for the inflation charging causes. See
  [linux.md](../linux.md) for the measurement.
- **Never show a reading from a device that is not connected right now.**
  Bluetooth stacks keep the last known value of paired-but-absent devices, and
  displaying it is worse than displaying nothing.
