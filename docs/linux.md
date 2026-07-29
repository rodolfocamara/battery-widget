# Battery Widget on Linux

The same binary runs on Windows and on Linux. What changes is the platform
layer (`src/platform/`); the drawing, the cell logic and the config parser are
single-source.

## Where each piece of data comes from

| Device | Windows | Linux |
|---|---|---|
| Earbuds (L/R) | WinRT `BluetoothLEAdvertisementWatcher` | BlueZ: LE discovery + `ServiceData` 0xFE2C |
| Headset (aggregate) | DEVPKEY from the BT stack | `org.bluez.Battery1` |
| Bluetooth mouse | DEVPKEY from the BT stack | `org.bluez.Battery1` and `/sys/class/power_supply/hidpp_battery_*` |
| Keyboard on a receiver | HID++ 2.0 over HID | HID++ 2.0 over `/dev/hidraw` |
| Audio output | `IMMDeviceEnumerator` + `IPolicyConfig` | `pactl` (PipeWire or PulseAudio) |
| Window | layered window + `UpdateLayeredWindow` | `zwlr_layer_shell_v1` + `wl_shm` |

The Fast Pair parser (`src/battery.rs`) is literally the same on both — BlueZ
splits the UUID out into the `ServiceData` map key, so the client puts those
two bytes back before calling the parser.

What differs is **how you work out whose advertisement it is**. The earbuds
broadcast Fast Pair from a random address, separate from the one they are
paired with: BlueZ creates a nameless `org.bluez.Device1` for that advertiser,
and the paired device is left with `ServiceData=None`. Matching by name, the
way Windows does, finds nothing — and the address is a static random one that
changes on every power cycle of the earbuds, so pinning it in the config would
not help either. `src/platform/linux/ble.rs` identifies the advertiser by
corroboration: it requires the headset slot to be connected, checks the values
against the `org.bluez.Battery1` aggregate, and breaks ties by RSSI.

LE discovery follows that connection. It is the only thing here that touches
the radio — active scanning makes advertisers answer scan requests and makes
the antenna share time with any A2DP link in progress — and with no configured
headset connected no advertisement would be accepted anyway, so the scan is
turned off in that state.

## Requirements

- A compositor with `zwlr_layer_shell_v1`. KWin (Plasma 6), Hyprland, Sway and
  wlroots in general have it. **GNOME/Mutter does not** — the widget will not
  come up there.
- BlueZ running (`systemctl status bluetooth`) for the headset and Bluetooth
  peripherals.
- `pactl` (the `libpulse` package) for the audio output button.
- A bold sans font. The binary looks for DejaVu, Noto and Liberation in that
  order; `BATTERY_WIDGET_FONT=/path/to.ttf` forces a different one.

Optional:

- `canberra-gtk-play` or `paplay` for the audible alert.
- `python-hidapi` (or `python-hid`) for the LED button, which delegates to
  `quicklight-static.windows.py` from the author's dotfiles.

## Installation

### 1. Access to HID devices

Without this, the keyboard battery on a Lightspeed receiver does not show up
(the Bluetooth stack cannot see devices behind a proprietary dongle) and the
LED button does not work:

```bash
sudo install -m 644 packaging/60-battery-widget.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger
```

Then unplug and replug the receiver — the rule only applies to devices
enumerated after the reload.

The rule uses `TAG+="uaccess"`, which grants access by ACL to the user of the
active local session only. `MODE="0666"` would work too, but a keyboard's
`hidraw` node is a keystroke channel: it is not worth handing it to every user
on the machine in order to display a percentage.

### 2. Build and install

```bash
cargo build --release && install -Dm755 target/release/battery-widget ~/.local/bin/battery-widget
```

### 3. Configure

The config is created at `~/.config/battery-widget/battery-widget.toml` on
first run. See `battery-widget.toml.example`. The `[widget]` section exists
only on Linux:

```toml
[widget]
corner = "top-right"   # top-left | top-right | bottom-left | bottom-right
output = "DP-4"        # connector name; without it the compositor picks
overlap_panel = true   # sit on top of the panel, like on Windows
margin = 12            # default gap from the edges
margin_top = 140       # overrides one side (also _right/_bottom/_left)
```

**`output`** is worth pinning in a multi-monitor setup. Without it the
compositor decides where to put the surface, and that decision changes when a
monitor is reconnected — the widget migrates to another screen on its own. The
names come from `wayland-info | grep name:` or `kscreen-doctor -o`.

**`overlap_panel`** translates the layer-shell exclusive zone: `true` becomes
`-1` ("do not push me away from other people's zones") and the widget sits *on
top of* the panel, which is the Windows behaviour — there it lives inside the
taskbar rectangle. `false` becomes `0` and the compositor parks it beside the
bar.

Two consequences of `overlap_panel = true` worth knowing: the widget moves up
to the `Overlay` layer, because the Plasma panel is drawn above the `Top`
layer and the widget would otherwise hide behind it; and, being on `Overlay`,
it also shows over fullscreen windows.

**Per-side margins** exist to dodge the panel's *content*. The exclusive zone
only describes the width of the bar; nothing in the protocol says where its
applets begin and end.

Two of them depend on the thickness of the bar, and both go stale when you
change it:

| Config | Where it comes from |
|---|---|
| `margin_right` | `(thickness − 48) / 2`, to centre the 48 px widget |
| `margin_top` | where the applet above ends, plus whatever gap you want |

The first is arithmetic. The second cannot be computed: applets grow together
with the bar, so an offset measured at one thickness does not hold at another.
But you can ask Plasma instead of guessing — the thickness of each bar:

```bash
busctl --user call org.kde.plasmashell /PlasmaShell org.kde.PlasmaShell evaluateScript s 'var o=[]; panels().forEach(function(p){ o.push("screen=" + p.screen + " " + p.location + " thickness=" + p.height) }); print(o.join(" | "))'
```

and the geometry of each applet, whose `y + h` is what `margin_top` has to
clear:

```bash
busctl --user call org.kde.plasmashell /PlasmaShell org.kde.PlasmaShell evaluateScript s 'var o=[]; panels()[0].widgets().forEach(function(w){ o.push(w.type + " y=" + w.geometry.y + " h=" + w.geometry.height) }); print(o.join(" | "))'
```

The `join` is not decoration: `print` does not break lines here, and without a
separator the output comes back as one run-on string. `panels()[0]` is Plasma's
index, which is not `kscreen-doctor`'s — check it against the `screen=` from
the first command.

On a 64 px panel with a memory monitor at the top ending at `y=132`,
`margin_top = 140` leaves the same 8 px Plasma uses between its own applets.

### 4. Autostart

```bash
install -Dm644 packaging/battery-widget.desktop ~/.config/autostart/battery-widget.desktop
```

## Matching the audio devices

`[audio].primary` and `secondary` are substrings looked for in **both** the
description and the name of the sink, and the names on Linux are not the ones
on Windows. Two cases that cost time here:

* **The monitor.** On Windows the HDMI endpoint inherits the monitor's name
  (`LG`); under PipeWire it inherits the GPU's audio controller name
  (`GA106 High Definition Audio Controller`). Matching on `"hdmi"` works on
  both, because the sink name is `alsa_output.pci-….hdmi-stereo`.
* **The headset.** Naming a specific model breaks the moment you use another
  one. Every Bluetooth sink is called `bluez_output.<address>`, so:

  ```toml
  [audio]
  primary = "bluez_output"   # whichever Bluetooth headset is connected
  secondary = "hdmi"
  ```

  With that the button toggles between the monitor and whatever headset is
  connected at the time, with no config edit per device.

The toggle tries the target opposite to the current one and, if that has no
sink (headset switched off), falls back to the other — the output never gets
stuck on a device that is neither.

## Diagnostics

```bash
battery-widget --probe
```

Prints what every source sees: batteries in sysfs, BlueZ devices (with the
Fast Pair payload in hex), the poll result per config slot, the HID++ readings
and the audio sinks. It is the first command to run when a cell fails to show
up — almost every failure here is discovery, not logic.

For the detailed log:

```bash
BATTERY_WIDGET_LOG=1 battery-widget
```

It is written to `~/.local/state/battery-widget/app.log`.

## Behaviour differences from Windows

- **Positioning.** On Wayland an application cannot position itself; the widget
  declares an anchor and the compositor decides. There is no equivalent of
  `FindWindow("Shell_TrayWnd")` — hence the `[widget]` section in the config.
- **Polls on their own thread.** HID++ blocks for seconds waiting for a
  sleeping keyboard to answer. On Windows that runs on the message pump with no
  visible consequence; here it would stall frame delivery, so the poll lives on
  a thread and reaches the loop as an event.
- **The audio toggle moves streams.** Changing the default sink under PipeWire
  only affects future streams, whereas Windows drags the ones already playing.
  The toggle moves existing `sink-inputs` to reproduce that behaviour.
- **Icons.** The Segoe Fluent Icons glyphs do not exist outside Windows; the
  six shapes became vector paths (`src/render/icons.rs`) used on both
  platforms, so the look does not diverge.

## Keyboard battery: why the number is an estimate

The G915 TKL has no battery percentage. This was verified by enumerating the
device's full HID++ feature table (`--probe` prints it): of the 37 features it
exposes, the only battery one is `0x1001 Battery Voltage`. There is no
`0x1000`, no `0x1004`, no `0x1F20`. The four functions of `0x1001` were probed
too: only `fn 0` returns data (voltage + flags), `fn 1` answers zeros and the
others do not exist.

Which means any software — G Hub included — converts voltage into a percentage
through a curve. The one here is Solaar's Li-ion table.

The larger error did not come from the curve but from charging: under load the
reading is `real_voltage + current × internal_resistance`, which pushed the
number a whole band up the moment the cable went in. Measured on this device:

```
3952 mV  with the cable  (stable for 3.5 min)
3884 mV  the instant after unplugging
```

68 mV of inflation, applied as `CHARGING_OFFSET_MV` in `src/hidpp/mod.rs`.
With the correction, plugging the cable no longer changes the reading.

The constant is calibrated at around 60% charge and **underestimates on an
empty battery**, when the charger pulls more current. Closing that gap needs a
second point: measuring the same step with the battery low and interpolating
between the two regimes.

The mouse has none of this: the MX Master exposes `0x1004 Unified Battery`, and
the kernel hands over the percentage ready-made in `capacity` (with no
`voltage_now`, which confirms no estimation happened along the way).

## Footprint

Measured on this machine (Plasma 6 / KWin, release build):

| | |
|---|---|
| Binary | 1.9 MB |
| RSS | 6.1 MB |
| Anonymous RSS | 2.3 MB |
| CPU at rest | ~0.2% |

The original goal of the Rust port was < 10 MB of working set. The point that
nearly cost it: loading the whole font with fontdue reserved ~18 MB of heap to
draw eleven characters. `src/render/text.rs` rasterises only the charset's
glyphs and drops the font object, which took RSS from 23.8 MB down to 6.1 MB.
