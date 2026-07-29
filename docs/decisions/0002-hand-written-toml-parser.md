---
status: accepted
date: 2026-05-16
deciders: [rodolfo]
---

# A hand-written TOML parser instead of a crate

## Context and Problem Statement

The widget needs a config file: audio patterns, device slots, thresholds, and on Linux the widget placement. TOML is the obvious format. `toml` + `serde` is the obvious dependency.

## Considered Options

- **`toml` + `serde`**
- **A minimal hand-written line parser**
- **No config file, constants in the binary**

## Decision Outcome

Chosen: **a hand-written line parser** — roughly 200 lines in `src/config.rs`, supporting `[section]`, `[[device]]`, `key = "string"`, `key = bool`, `key = int` and duration strings.

`serde` plus a TOML crate is a large amount of generated code and heap for a file that has four section types and never nests. The parser is small enough to read in one sitting, and its failure mode is chosen deliberately: an invalid line is ignored and the default stands, so a typo degrades one option instead of refusing to start.

### Consequences

* Good: no dependency, no derive machinery, and the parse path is directly testable — the config tests are the majority of the tests in that module.
* Bad: no schema validation and no error messages. A misspelled key is silently the default.
* Bad: the format is a subset. Inline tables, arrays and multi-line strings are not supported, and adding them means writing them.

## More Information

The same reasoning produced the rest of the dependency list: `tiny-skia` and `fontdue` for drawing (no C, both platforms), `zbus` for BlueZ, `libc` for `/dev/hidraw`, and the Wayland client crates. Everything else the program does — HID++, Fast Pair, audio switching — is spoken directly.
