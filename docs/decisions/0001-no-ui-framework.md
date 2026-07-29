---
status: accepted
date: 2026-05-16
deciders: [rodolfo]
---

# No UI framework: raw Win32 and layer-shell

## Context and Problem Statement

The predecessor was a C#/WinForms widget showing earbud battery, at 30–40 MB of working set for a panel of a few numbers. The port to Rust existed to fix that number, with full feature parity. The question was what to draw with.

## Considered Options

- **A cross-platform UI toolkit** (egui, iced, GTK, Qt)
- **A web view**
- **Raw platform windowing, one drawing layer shared between both**

## Decision Outcome

Chosen: **raw platform windowing** — a Win32 layered window presenting a DIB section, a `zwlr_layer_shell_v1` surface presenting a `wl_shm` buffer, and one renderer writing premultiplied BGRA for both.

Any toolkit would have cost more resident memory than the entire widget uses, and none of them do what this program actually needs: a click-through-ish always-on-top surface that lives inside the taskbar rectangle and resizes as devices come and go.

### Consequences

* Good: 6.1 MB RSS on Linux, 15.5 MB working set on Windows — against 241 MB for the C# version it replaced. The look is identical on both systems because the pixels come from the same code.
* Bad: everything is hand-rolled — text ([ADR 0004](0004-drop-the-font-after-atlas.md)), icons, rounded corners, hit-testing. Each of those is a small amount of code that a toolkit would have provided for free.
* Bad: no accessibility layer, no theming, no scaling beyond the DPI factor the layout already applies.

## More Information

The Windows working set stays above the original 10 MB goal for a structural reason: BLE advertisement scanning there requires WinRT, and loading `Windows.Devices.Bluetooth.dll` plus the Bluetooth proxy costs 4–6 MB on its own. On Linux, where the same data arrives from BlueZ over D-Bus, the process settles at 6.1 MB.
