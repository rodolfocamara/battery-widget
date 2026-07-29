# AGENTS.md — instructions for AI coding agents

This repo is maintained **conversationally** by Rodolfo Câmara via Claude Code. He doesn't edit files by hand — he asks for changes in chat; you edit, validate, commit.

Rodolfo speaks Portuguese (Brazil) in chat; the artifact (code, comments, docs, commit messages) is English. Don't mix them. See [ADR 0008](docs/decisions/0008-english-canonical-language.md).

## Architecture

One Rust binary that runs on Windows and Linux with the same look. Everything OS-specific lives under `src/platform/`; both sides implement the same submodule names, and the rest of the code never learns where it is running.

| Layer | What it does | Source |
|---|---|---|
| Entry | Single instance, `--probe`, platform dispatch | `src/main.rs`, `src/{win,linux}_app.rs` |
| Domain | Cell state, alert rules, Fast Pair parsing, config | `src/render/mod.rs`, `src/alert.rs`, `src/battery.rs`, `src/config.rs` |
| Rendering | BGRA buffer, glyph atlas, vector icons | `src/render/` |
| Protocol | HID++ 2.0, transport-agnostic | `src/hidpp/` |
| Platform | Window, battery sources, audio, sound, time | `src/platform/{windows,linux}/` |

The renderer paints into a premultiplied BGRA buffer and knows nothing about windows; each platform presents that same buffer its own way (`UpdateLayeredWindow` / `wl_shm`). That split is what keeps the two builds identical rather than merely similar.

**For the full picture:**

- [`docs/specs/architecture.md`](docs/specs/architecture.md) — why the program is shaped the way it is, with the measurements
- [`docs/specs/multi-device.md`](docs/specs/multi-device.md) — how the device stack works
- [`docs/linux.md`](docs/linux.md) — the Linux platform layer, installation, and the panel-margin arithmetic
- [`docs/decisions/`](docs/decisions/) — ADRs in MADR format (why each shape exists)
- [`docs/lessons.md`](docs/lessons.md) — non-obvious knowledge that would be expensive to re-derive

## Hard rules

1. **Never display a reading from a device that is not connected right now.** Bluetooth stacks keep the last known battery of paired-but-absent devices; showing it is worse than showing nothing, because the user cannot tell the two apart. Only an active confirmation of disconnection removes a cell. See [ADR 0005](docs/decisions/0005-never-show-disconnected-readings.md).
2. **The Windows build cannot be verified on the development machine** (Linux, no cross toolchain). CI is the only proof. Never claim the Windows side works because it compiles here — it doesn't compile here at all. See [ADR 0007](docs/decisions/0007-ci-is-the-windows-proof.md).
3. **Every dependency is a footprint decision.** The whole point of this program is staying small; a UI framework or a TOML crate would cost more than the widget uses. Before adding a crate, state what it buys and what it costs in RSS. See [ADR 0001](docs/decisions/0001-no-ui-framework.md) and [ADR 0002](docs/decisions/0002-hand-written-toml-parser.md).
4. **Real device addresses never enter the tree.** Bluetooth addresses of actual hardware are stable identifiers of the owner's devices. Test fixtures and doc comments use obviously synthetic ones. This repo is public.
5. **Comments explain *why*, not *what*.** The code says what it does. A comment earns its place by recording a measurement, a failed alternative, or a constraint that is invisible from the code — that is why this tree has one comment line per seven of code.
6. **Commits follow [Conventional Commits](https://www.conventionalcommits.org/)** — see [`CONTRIBUTING.md`](CONTRIBUTING.md) for types, scopes and hygiene.

## Working on this

```bash
cargo build --release
cargo test                 # 126 tests, all hermetic — no hardware needed
cargo clippy --all-targets # 10 warnings today; not gated in CI yet

battery-widget --probe     # what every battery source sees, then exit
BATTERY_WIDGET_LOG=1 battery-widget   # detailed log to ~/.local/state/battery-widget/app.log
```

`--probe` is the first command to run when a cell fails to appear. Almost every failure in this program is discovery — a permission, a config pattern that does not match, a device that does not report — not logic.

Tests are hermetic: the platform sources are behind pure functions that take snapshots (`poll_all_from`, `pick_fast_pair`, `apply_battery_polls`), so device behaviour is exercised from fixtures. When you fix a hardware bug, the regression test is a fixture of the payload you measured, not a mock of the API.

## When to suggest an ADR

A decision earns an ADR when reversing it would mean touching several modules, or when the obvious choice was rejected for a reason a future reader would not guess: a new dependency, a change to the platform boundary, a protocol or data source, a rule about what the widget refuses to show.

New ADRs go in [`docs/decisions/`](docs/decisions/) in MADR format, next number in sequence. Superseded ones stay and get a pointer to the replacement — the record of a decision is worth more than its current truth value.

## Platform notes

- **Linux needs a compositor with `zwlr_layer_shell_v1`.** KWin, Hyprland, Sway and wlroots have it; GNOME/Mutter does not, and the widget will not come up there.
- **The keyboard percentage is an estimate.** Devices exposing only `0x1001 Battery Voltage` have no percentage to read; it comes from a Li-ion curve with a measured correction for charging inflation. Don't "fix" the number without redoing the measurement — [`docs/linux.md`](docs/linux.md) has it.
- **`build.rs` `#[cfg(windows)]` is the host, not the target.** Resource embedding is skipped on any cross-compile, by construction.

## Commit authorship

Git uses the GitHub noreply email (`1766356+rodolfocamara@users.noreply.github.com`); don't change it. Commits made by an agent carry a `Co-Authored-By:` footer — this repo is public and the collaboration is part of what it demonstrates.
