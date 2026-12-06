# Project Engage

Windows-only Rust workspace: a tray UI plus a `LocalSystem` service that caps laptop battery charging via vendor WMI/ACPI. Product constraint: **zero CPU polling** — everything is driven by Win32 power notifications. No CI, lint config, or build scripts exist.

## Commands (run from repo root, Windows only)

```powershell
cargo check --workspace
cargo test -p engage-ipc -p engage-hal     # only crates with tests
cargo run -p engage-service -- --console   # debug engine in a terminal
cargo run -p engage-ipc --example ipc_test # IPC smoke test; needs service running
cargo build --release
```

## Installer (single .exe)

The installer is built separately from the main workspace (excluded in Cargo.toml).

To build the installer (produces `target/release/engage-installer.exe`):

```powershell
cargo build --release --manifest-path crates/engage-installer/Cargo.toml
```

Build the project first (cargo build --release) so that the three binaries are available for embedding.

After the installer executable is built, it can be copied to another laptop and run as a self-contained installer.

## Layout

- `crates/engage-installer` — Embedded installer (single .exe) that extracts the three ProjectEngage binaries, installs the Windows service, configures boot autostart and Add/Remove Programs, then launches the UI.

- The HAL test reads the real `HKLM\HARDWARE\DESCRIPTION\System\BIOS` key and asserts <5 ms, so tests need Windows.
- `ipc_test` leaves the persisted limit at 80% and needs the service/pipe already running.
- `cargo run -p engage-hal --example test_acer` hits live Acer WMI; requires admin and Acer hardware.
- Release packaging is manual: rename `target/release/engage-ui.exe` → `ProjectEngage.exe`, keep `engage-service.exe`, rename `engage-uninstaller.exe` → `Uninstall.exe`. `dist/`, `build-out/`, `target/`, and the root `.exe` files are artifacts.

## Layout

- `crates/engage-ipc` — shared IPC types and constants (`PIPE_NAME`, `DEFAULT_CONFIG_PATH`, `VALID_LIMITS`). Change the protocol here first.
- `crates/engage-hal` — registry SMBIOS detection, `ChargeController` trait, vendor controllers, `root\WMI` helper.
- `crates/engage-service` — service entrypoint/install, persistent state, named-pipe server, power-event listener.
- `crates/engage-ui` — binary `ProjectEngage.exe`: tray, GDI flyout, IPC client, autostart. Also links `engage-service` and spawns the engine in-process when the service pipe is unreachable.
- `crates/engage-uninstaller` — binary `Uninstall.exe`.

## Constraints that change how you edit

- Windows x86_64 MSVC only (`windows` crate 0.58). Do not add portable/abstraction layers.
- Never replace power-event handling with a `loop { sleep() }` or polling thread.
- WMI calls to `root\WMI` fail with access denied unless elevated; the UI elevates via `ShellExecuteW("runas")`. `app.manifest` exists but is **not embedded** (all `build.rs` files are empty).
- Config lives at `C:\ProgramData\ProjectEngage\config.json`; `config/default_config.json` is reference only and never read by code.
- Tier `FixedToggleWithHysteresis`: `apply_limit` toggles the hardware mode, then `engage-service/src/state.rs` stops charging at the target and resumes at `target - 5`. Acer hardware is capped at 80% regardless of 70/90.
- Unknown/desktop/VM hardware intentionally falls back to `MockController` (`Simulated`).

## Gotchas

- `engage-ui` and `engage-uninstaller` use `#![windows_subsystem = "windows"]`: `println!`/`eprintln!` are invisible. UI debug log: `%TEMP%\project_engage_ui.log`. Root `err.log`/`out.log` are captured service output.
- IPC is one newline-delimited JSON request per pipe connection; the server reads once and disconnects. Clients retry ~10 times.
- Only one process can own `\\.\pipe\ProjectEngageIPC`; the UI's embedded-engine fallback competes with the installed service.
- Running `ProjectEngage.exe` installs/starts the service and self-elevates; `Uninstall.exe` kills processes and deletes `C:\ProgramData\ProjectEngage`. Don't launch either just to "check" a build.
- README and `project_engage_prd.md` are partly stale (e.g. flyout is 360x490 in `flyout.rs`, not 320x260). Trust source code over prose.
- This directory is not a git repository; there is no history to revert to.
