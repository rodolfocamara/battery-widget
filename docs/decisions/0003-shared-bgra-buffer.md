---
status: accepted
date: 2026-07-25
deciders: [rodolfo]
---

# One BGRA buffer, presented per platform

## Context and Problem Statement

The Linux port had to keep the widget looking exactly like the Windows one. The original renderer drew with GDI: `DrawTextW` for numbers, Segoe Fluent Icons glyphs for icons, GDI primitives for the panel. None of that exists outside Windows, and a second renderer would have drifted from the first within weeks.

## Considered Options

- **A second renderer for Linux**, matching by eye
- **One renderer producing a platform-neutral buffer**, presented differently

## Decision Outcome

Chosen: **one renderer, one buffer**. `src/render/` paints premultiplied BGRA into `canvas::Canvas` and knows nothing about windows. Windows copies it into a DIB section for `UpdateLayeredWindow`; Linux copies it into a `wl_shm` buffer in `Argb8888` — which on little-endian is byte-for-byte the same layout, so neither side converts anything.

The two Windows-only dependencies were replaced rather than duplicated: text became a glyph atlas from `fontdue` ([ADR 0004](0004-drop-the-font-after-atlas.md)), and the six icons became `tiny-skia` paths on a 24×24 grid.

### Consequences

* Good: the platforms cannot drift. A layout change lands on both at once, and the visual snapshot tests cover both by covering the buffer.
* Good: the anti-aliasing formulas came over from the GDI renderer unchanged — signed distance to the outline — so the port did not change how the widget looks.
* Bad: presentation quirks stay platform-side and have to be discovered twice. Wayland negotiates surface size (attaching a buffer of the wrong height is a protocol error); Windows just resizes.

## More Information

`docs/specs/architecture.md` has the layer map. The visual states are dumped as PNGs by the `dump_visual_snapshots` test into `target/snapshots/` — useful when judging a layout change by eye.
