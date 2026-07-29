# Contributing to battery-widget

This repo is maintained conversationally by Rodolfo Câmara via Claude Code, with PRs from the agent. This file is the contract for anyone — human or agent — opening a PR.

## TL;DR

- Commits follow [Conventional Commits](https://www.conventionalcommits.org/).
- One topic per branch, one topic per commit.
- `cargo test` passes before every commit. CI runs it on Windows and Linux.
- AI-assisted edits welcome — the operating model lives in [`AGENTS.md`](AGENTS.md).
- The artifact is English, including commit messages. See [ADR 0008](docs/decisions/0008-english-canonical-language.md).

## Conventional Commits

Subject:

```
<type>(<scope>)?: <imperative summary>
```

- Subject ≤ 72 chars, no trailing period.
- Imperative mood (`Add X`, not `Added X`).
- Optional `<scope>` from the list below.

### Allowed types

| Type | Use for |
|---|---|
| `feat` | New user-visible behaviour |
| `fix` | Bug fix |
| `refactor` | Internal restructuring with no behaviour change |
| `perf` | Performance or footprint improvement |
| `docs` | Documentation only |
| `test` | Add or fix tests |
| `chore` | Tooling, deps, repo housekeeping |
| `build` | Build config (Cargo profile, resources) |
| `ci` | CI pipeline only |
| `i18n` | Language of the artifact |
| `revert` | Revert of a prior commit |

### Scopes in this repo

`render` · `ble` · `hidpp` · `audio` · `config` · `window` · `linux` · `windows` · `docs`

Omit the scope when the change is genuinely cross-cutting (a global rename, a language pass).

### Examples (from history)

```
feat(ble): scan only while a configured headset is connected
fix(windows): missing UpdateLayeredWindow import + xkbcommon in CI
feat(render): show both earbuds in the headset cell, not just the worse one
chore: rename the project to battery-widget
docs: rewrite in English and drop the session artefacts
```

### Body and footer

- **Body** (optional, blank line after subject): the *why*. State the measurement when there is one — this project's commit messages carry numbers because the decisions came from numbers.
- **Footer**:
  - `Closes #<n>` — issue linkage
  - `BREAKING CHANGE: <what changed>` — any time a public surface is renamed: a config key, an environment variable, a CLI flag, a file path the user is expected to know.

## Commit hygiene

- **One concern per commit.** A refactor and a feature in the same commit make review harder.
- **Tests pass before commit.** `cargo test` is fast (under a second) and hermetic — there is no excuse for skipping it.
- **A hardware fix comes with the payload that proved it.** Regression tests here are fixtures of real measured bytes, not mocks of an API. See the Fast Pair frames in `src/platform/linux/ble.rs`.
- **No real device addresses.** Fixtures use synthetic Bluetooth addresses; this repo is public. Hard rule 4 in [`AGENTS.md`](AGENTS.md).

## Verification

```bash
cargo test                  # everything, hermetic
cargo build --release
cargo clippy --all-targets  # informational; not gated yet
```

CI runs `cargo check --locked --all-targets` and `cargo test --locked` on `windows-latest` and `ubuntu-latest` for every push to `main` and every pull request. **The Windows job is not a formality** — it is the only place the Windows build is ever compiled, since the development machine is Linux. See [ADR 0007](docs/decisions/0007-ci-is-the-windows-proof.md).
