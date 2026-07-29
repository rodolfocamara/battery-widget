---
status: accepted
date: 2026-07-25
deciders: [rodolfo]
---

# Build a glyph atlas, then drop the font

## Context and Problem Statement

Replacing `DrawTextW` meant rasterising text in-process. The straightforward shape — load the font with `fontdue`, keep it, draw strings on demand — took RSS from 6 MB to **23.8 MB**. The program's entire reason for existing is not doing that.

The cost is not the file. It is that loading a full font processes thousands of glyphs into heap, and this widget draws eleven characters: the digits and `-`.

## Considered Options

- **Keep the font object** and draw on demand
- **Embed a subset font** in the binary
- **Rasterise the charset once into an atlas and drop the font**

## Decision Outcome

Chosen: **rasterise the charset, drop the font**. `TextRenderer::load(px)` builds bitmaps for `CHARSET`, drops the `fontdue::Font`, and calls `malloc_trim(0)` on Linux so glibc returns the freed arena to the OS instead of keeping it for reuse.

RSS went from 23.8 MB back to 6.1 MB. What survives is a handful of 15×15 px coverage masks.

### Consequences

* Good: the footprint goal survives text rendering, which was the single largest threat to it.
* Bad: the charset is closed. Any character the widget might print has to be in `CHARSET`, or it silently does not appear — there is a test that asserts exactly this, because the failure is invisible.
* Bad: a DPI change means rebuilding the atlas (`rescale()`), since the bitmaps are size-specific.

## More Information

The font is not embedded in the binary either: both target systems ship a usable bold sans, and loading from disk keeps ~700 KB of blob out of the repository. `BATTERY_WIDGET_FONT` overrides the search.
