# Multi-device batteries

How the widget went from showing one headset to showing a stack of devices.
Condensed from the design; the phases and open questions of the original
document have been dropped, since they are settled.

## The rule everything else follows

**Never display a reading from a device that is not connected right now.**

Bluetooth stacks keep the last known battery of paired devices, so a headset
left in a drawer still reports a cheerful number. A widget that shows it is
worse than one that shows nothing, because you cannot tell the two apart. Every
source below is gated on a connection check, and a device that goes away takes
its cell with it.

## Model

The config declares one slot per device, and slots are the unit everything
else works in — polling, alerting and drawing:

```toml
[[device]]
match = "soundcore liberty 4 pro"  # case-insensitive substring of the name
kind = "headset"                   # headset | keyboard | mouse — picks the icon
alert_below = 30
```

```rust
pub struct DeviceSlot {
    pub pattern: String,
    pub kind: DeviceKind,   // Headset | Keyboard | Mouse
    pub alert_below: i8,
}
```

A reading carries where it came from and when, because both decide how it is
drawn — the source sets priority, the timestamp sets fading and expiry.

Thresholds differ by kind for a practical reason: earbuds drain in hours and
warrant 30%, while Logitech peripherals last weeks and only need 10%.

## Sources

Three, in priority order per slot:

1. **Fast Pair advertisement** — earbuds only, and the only source with L and R
   separately. Takes priority over the aggregate when fresh.
2. **OS device battery** — the Bluetooth stack's own value (`DEVPKEY` on
   Windows, `org.bluez.Battery1` on Linux) plus, on Linux,
   `/sys/class/power_supply/hidpp_battery_*`. One aggregate number per device.
3. **HID++ 2.0** — for devices on a proprietary receiver, which the Bluetooth
   stack cannot see at all. The only source that actively asks the device,
   hence its much longer poll interval.

Poll intervals follow how fast the number can actually move, not how fast we
could ask: seconds for advertisements that arrive on their own, tens of
seconds for the OS values, minutes for anything that has to wake a device up.

## Alerts

Per slot, not global. A slot alerts when its reading drops below its own
`alert_below` and rearms when it comes back above, or when the device
disconnects and returns. Charging suppresses the alert — a device on the
cable is not a problem to be told about.

## Drawing

The redesign that came with multiple devices replaced a screenful of
special cases with one repeated shape. Four rules:

**One cell, one pattern.** Every battery reading is the same cell: device icon,
number, micro-bar. No side rails, no text status codes, no special cases per
device.

**Clickable has a border; status does not.** Controls (LED, audio output) are
squares with a hairline — that outline is the only affordance of a button.
Battery cells have no border: they are readings, not buttons.

**Colour is level, opacity is freshness, absence is offline.** Green above 45,
amber 21–45, red at or below 20, blue while charging. A stale reading fades to
about 45% opacity rather than printing an age. A disconnected device removes
its cell and the stack shrinks; with nothing online only the controls remain.

**One column, one item per row.** The widget is 48 px wide and its height is
dynamic. Discounting padding, that column fits exactly one element per row,
which is what makes the layout the same whether there are three devices or
none.

Earbuds are the one cell with two values. When both sides are known the cell
shows both numbers, each over its half of the split bar and in its own
colour; with a single side it falls back to one large centred number. The
alert uses the worse of the two.
