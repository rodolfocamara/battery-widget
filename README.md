# Battery Widget

A floating widget showing the battery of your headset, keyboard and mouse,
with an audible alert when a device drops below its threshold, a button to
switch the audio output, and a button for an LED strip.

Runs on **Windows** and **Linux** (Wayland) from the same binary, with the
same look.

![Widget](docs/widget.png)

## How it is organised

Everything OS-specific lives under `src/platform/`. Each side implements the
same submodules, and the rest of the code does not know where it is running:

| | Windows | Linux |
|---|---|---|
| Window | layered window + `UpdateLayeredWindow` | `zwlr_layer_shell_v1` + `wl_shm` |
| Earbuds (L/R) | WinRT `AdvertisementWatcher` | BlueZ: LE discovery + `ServiceData` |
| System battery | SetupDi + DEVPKEY | `org.bluez.Battery1` + `power_supply` |
| Keyboard on a receiver | HID++ 2.0 over HID | HID++ 2.0 over `/dev/hidraw` |
| Audio output | `IPolicyConfig` (COM) | `pactl` |

Shared, and therefore identical on both: the renderer (`src/render/`, which
paints into a BGRA buffer that each platform presents its own way), the HID++
protocol (`src/hidpp/`), the Fast Pair parser (`src/battery.rs`), the cell and
alert logic, and the config parser.

## Documentation

| | |
|---|---|
| [`docs/linux.md`](docs/linux.md) | Installation, configuration and behaviour on Linux |
| [`docs/specs/`](docs/specs/) | What the program is: architecture, the multi-device model |
| [`docs/decisions/`](docs/decisions/) | Why it is shaped that way — ADRs in MADR format |
| [`docs/lessons.md`](docs/lessons.md) | Hardware findings and platform traps worth keeping |
| [`AGENTS.md`](AGENTS.md) | How this repo is maintained, and the rules an AI agent works under |
| [`CONTRIBUTING.md`](CONTRIBUTING.md) | Commit conventions and what has to pass before a commit |

## Build

```bash
cargo build --release
```

On Linux see [docs/linux.md](docs/linux.md) — a udev rule is required to read
the keyboard battery on a Logitech receiver and to drive the LED button.

## Configure

The file is created on first run: next to the executable on Windows, at
`~/.config/battery-widget/battery-widget.toml` on Linux.
[battery-widget.toml.example](battery-widget.toml.example) documents every
option.

## Diagnostics

```bash
battery-widget --probe
```

Prints what every source sees — devices, available HID++ features, the poll
result per config slot, and the audio sinks. It is the first command to run
when a cell fails to show up: almost every failure here is discovery, not
logic.

For a detailed log, `BATTERY_WIDGET_LOG=1`.

## Footprint

The goal behind porting this from C#/WinForms to Rust was staying under 10 MB
of working set. Measured on Linux, with the widget up for 11 hours:

| | |
|---|---|
| Binary | 1.9 MB |
| RSS | 6.4 MB |
| CPU | 19 s over 11 h (~0.05%) |

## License

[MIT](LICENSE).
