# Pulse — Engineering & Collaboration Guide

## Architecture Boundaries

- `crates/pulse-core`: Windows system telemetry & process control (`NtQuerySystemInformation`, memory/CPU counters, process termination/suspension, later IP Helper / ETW / handles / startup). Pure backend, zero UI or Win32 window dependencies.
- `crates/pulse-state`: Lock-free / minimal-lock snapshot store, 60-second fixed-capacity ring buffers, Normal-mode app aggregation, Pro-mode PPID tree builder, filtering & sorting. Pure Rust state logic, no Win32 calls.
- `crates/pulse-win32`: Borderless rounded Win32 window, `WM_NCHITTEST`, Per-Monitor V2 DPI, Chinese IME candidate positioning, tray lifecycle, IFEO & on-demand UAC.
- `crates/pulse-ui`: `taffy` Flexbox layout + safe Direct2D/DirectWrite `Painter` (hardware-first with automatic software rasterization fallback for headless Server/RDP), monochrome light/dark theme tokens, virtualized list, charts.
- `crates/pulse-app`: Binary entry point wiring `pulse-win32`, `pulse-ui`, `pulse-state`, and `pulse-core`.

## Strict Coding Rules (Especially for Backend Crates)

1. **No Defensive Programming Bloat**:
   - Do NOT invent speculative fallback layers, duplicate retry loops, unused trait abstractions, or "just in case" wrapper structs.
   - Handle real Windows boundary conditions cleanly (`STATUS_INFO_LENGTH_MISMATCH` buffer growth, `ERROR_ACCESS_DENIED` on protected/system processes, exited PIDs) and nothing more.
2. **Zero Panics on Runtime Data**:
   - No `.unwrap()` or `.expect()` on Win32 / NTSTATUS / UTF-16 decoding / slice indexing of external kernel buffers. Use checked bounds and explicit `Result` or clean default values.
3. **Minimal, Focused Code & Comments**:
   - Keep `unsafe` blocks tight and localized, with a concise `// SAFETY:` comment explaining pointer validity, lifetime, buffer size, or Win32 FFI contract (enforced with `-W clippy::undocumented_unsafe_blocks`).
   - Provide concise `//!` module docs at crate/module entry points and `///` docs on key public APIs; no redundant comments that restate obvious private code, and no stale stage comments.
   - Keep allocations low: reuse the `NtQuerySystemInformation` scratch buffer across ticks.
4. **Target Constraints & Pre-Commit Checks**:
   - Rust edition 2024, `x86_64-pc-windows-msvc`, `windows = "0.62"`.
   - Zero unnecessary third-party crates; keep release binary `< 4 MB`.
   - Follow `.editorconfig`, `rustfmt.toml`, and `CONTRIBUTING.md`; verify `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -W clippy::undocumented_unsafe_blocks -D warnings`, and `cargo test --workspace` before committing.
