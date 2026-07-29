# Lessons — what carries between sessions

Compact, *non-obvious* knowledge accumulated while building this. If a future session needs to re-derive one of these, we've failed. Only things that would be expensive to learn again.

Decisions live in [`decisions/`](decisions/); this file is for the findings that informed them and for traps that no decision resolves.

## Hardware findings

- **Earbuds advertise Fast Pair from a random address, not from the address they are paired with.** BlueZ builds a nameless `Device1` for the advertiser and leaves the paired device with `ServiceData=None`. Matching by name — the shape that works on Windows — finds nothing, and the address is static random, regenerated on every power cycle. See [ADR 0006](decisions/0006-fast-pair-by-corroboration.md). The way to prove an advertiser is yours: close the case and watch it disappear within 8 seconds.
- **A Fast Pair battery byte of `0x7f` means unknown, not 127%.** One earbud in the case reports its side that way; both in the case can produce a frame with a battery TLV where neither side is data. Treating that frame as a reading blanks a cell that should have stayed.
- **The G915 TKL has no battery percentage at all.** Of the 37 HID++ features it exposes, the only battery one is `0x1001 Battery Voltage` — no `0x1000`, no `0x1004`, no `0x1F20`. Every percentage anywhere, G Hub included, is a curve over voltage. `--probe` prints the whole feature table, which is how this was settled rather than assumed.
- **Charging inflates the voltage reading, and the error is bigger than the curve's.** Under load the terminals read `real + current × internal_resistance`. Measured: 3952 mV with the cable, stable for 3.5 minutes; 3884 mV the instant it came out. 68 mV, which is a whole band of the curve — plugging in used to visibly change the number. `CHARGING_OFFSET_MV` corrects it, calibrated at ~60% charge, and it underestimates on an empty battery when the charger pulls more current.
- **Receiver device indexes wake lazily.** The first HID++ request to a sleeping device times out without reaching it; it only starts the link wake-up. Sleep and ping again before concluding the index is empty.
- **A HID interface number is not a stable way to find HID++.** It was MI_01 on Windows and interface 02 for the same protocol on Linux. Read the report descriptor and look for a vendor collection declaring report `0x11` — and walk the items properly, because the bytes `85 11` also occur as *data* inside other items.

## Platform traps

- **`#[cfg(windows)]` inside `build.rs` is the host, not the target.** Resource embedding is silently skipped on any cross-compile. It reads like a target check and is not one.
- **GNOME/Mutter has no `zwlr_layer_shell_v1`.** The widget cannot come up there at all. KWin, Hyprland, Sway and wlroots do.
- **Wayland negotiates surface size; attaching a buffer of the wrong height is a protocol error.** When the number of cells changes, ask for the new size, commit without a buffer, and draw when the configure arrives. A compositor that answers with a different size than requested will loop forever if you simply ask again.
- **PipeWire's `set-default-sink` only affects future streams**, where Windows drags the ones already playing. Reproducing the Windows behaviour means moving the existing `sink-inputs` explicitly.
- **BlueZ discovery needs `DuplicateData`.** Without it the daemon delivers only the first appearance of each payload, and battery updates never arrive — the data looks static rather than absent, which is worse.
- **Two Plasma panel values drift when the bar's thickness changes**: `margin_right` (arithmetic: `(thickness − 48) / 2`) and `margin_top` (where the applet above ends). Applets grow with the bar, so an offset measured at one thickness is wrong at another. [`linux.md`](linux.md) has the `busctl` commands that answer both instead of guessing.

## Working style

- **`--probe` before anything else.** Almost every failure in this program is discovery — a hidraw permission, a config pattern that does not match, a device that does not report battery — not logic. Reading the log with the UI running is the slow path to the same answer.
- **Regression tests are fixtures of measured bytes.** The Fast Pair frames in `ble.rs` and the report descriptors in `platform/linux/hidpp.rs` are real captures with the values parameterised. A mock of the API would not have caught any of the bugs those tests now hold shut.
- **The comments are the artifact.** Roughly one comment line per seven of code, and they exist to record measurements and rejected alternatives — not to restate the code. When something surprising is discovered, the comment goes in next to the code that had to handle it.

## History

- **The pre-publication history was rebuilt, not translated.** The repository was Portuguese and carried the owner's real Bluetooth addresses in test fixtures and in a spec table. Two lessons from that clean-up, both learned the expensive way:
  - a scrub has to search **every notation** of what it is removing. The pass replaced the colon-separated form of each address and missed the Windows devnode spelling of the same bytes — no separators, uppercase — sitting in a spec table. It reached the public repository that way.
  - **GitHub keeps `refs/pull/<n>/head` forever.** A pull request cannot be deleted, only closed, so rewriting history and force-pushing does not remove commits that a PR ever pointed at. Deleting and recreating the repository is the only way back.
