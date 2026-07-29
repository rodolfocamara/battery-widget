---
status: accepted
date: 2026-07-28
deciders: [rodolfo]
---

# CI is the only proof of the Windows build

## Context and Problem Statement

This program's primary target is Windows. The machine it is developed on runs Linux, with the distribution's Rust package — no `rustup`, no Windows target standard library, not even `cargo check --target x86_64-pc-windows-msvc`.

The consequence was discovered rather than predicted: the Linux port left `UpdateLayeredWindow` and `ULW_ALPHA` behind when it moved code from `window.rs` into `present.rs`, and **the Windows build stayed broken for two days** while every local check passed.

## Considered Options

- **Install `rustup` and a Windows target** on the development machine
- **Cross-build with mingw**
- **Run the real build on CI**

## Decision Outcome

Chosen: **CI**. A GitHub Actions workflow runs `cargo check --locked --all-targets` and `cargo test --locked` on `windows-latest` and `ubuntu-latest`, for every push to `main` and every pull request.

Its first run found the broken import.

Installing `rustup` locally would replace the distribution toolchain and buy only a type-check — no linking, no resource embedding, no tests on the real platform. Cross-building with mingw produces an executable that still needs a Windows machine to be worth anything, since the program is Win32 plus WinRT and does not run under Wine.

### Consequences

* Good: the primary target is compiled and tested on every change, on a real Windows runner, including the manifest and icon resources that only exist there.
* Good: it is honest. No one has to remember that "it builds" means "it builds on Linux".
* Bad: the loop is slow. A Windows-only mistake is caught in about ninety seconds instead of instantly.
* Bad: nothing verifies Windows *runtime* behaviour. The tests that run there are the hermetic ones; the window, WinRT and COM paths are still only exercised by hand.

## More Information

`cargo clippy` is deliberately not gated: the tree has ten warnings today, and a pipeline that is red on arrival trains people to ignore it. Clean them first, then gate.
