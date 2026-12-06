# SDD ledger — plan: docs/superpowers/plans/2026-11-16-battery-telemetry.md

No git repository in this workspace: no worktree, no commits, no sdd scripts. Ledger kept as this plain file.

Pre-flight: Task 1 produces `query_battery_status() -> Result<(u32,u32,u32)>`; Task 3 consumes it and maps to `rate_mw: i32` + `voltage_mv: u32` — compatible. Task 2 produces `BatteryTelemetry`/`GetTelemetry`; Tasks 3 and 4 consume them — compatible.

Task 1: Ruling: no unit test for the live WMI call — a hardware-dependent test would fail on desktops/virtual machines where the product intentionally runs the mock controller; verified instead with `crates/engage-hal/examples/test_telemetry.rs`. Cost if wrong: a regression in the WMI query shows up only when someone runs the example or the dashboard.
Task 1: complete (`cargo run -p engage-hal --example test_telemetry` → `charge=0 mW discharge=0 mW voltage=16628 mV`, matching `BatteryStatus` via PowerShell).
Task 2: complete (`cargo test -p engage-ipc` → 7 passed; telemetry conversions, zero-voltage guard, missing-key parse, roundtrip).
Task 3: complete (`cargo check --workspace` → clean; GetTelemetry returns `telemetry: None` when WMI fails rather than an IPC error).
Task 4: complete (`cargo check --workspace` clean after fixing two `unused_must_use` warnings on `KillTimer`; `cargo build --release` succeeds).

Final review: fresh reviewer subagent (general). 0 Critical, 2 Important, 5 Minor.
Final: fixed Important — WMI read moved before `state.lock()` in `dispatch_request`; UI now samples only in `WM_TIMER` (single-attempt `send_ipc_request_once`) into `LAST_TELEMETRY`, so paints never touch WMI and hover repaints cost nothing. Verified by `cargo check --workspace --all-targets` (clean) and `cargo test -p engage-ipc -p engage-hal` (3 + 7 pass); no automated test exists for Win32 timer/paint behavior in this binary — the plan's manual check covers it.
Final: fixed Important — a failed timer request now skips `InvalidateRect`, so an offline service cannot freeze the flyout for ~1.4 s per tick. Same verification as above.
Final: folded into the render fix — a sample with `voltage_mv == 0` now shows `--` for both amps and watts instead of a fabricated `0.0 W`.
Final: minor (deferred): sentinel rates (firmware `0xFFFFFFFF`) render as `-0.0 W`; add a plausibility bound (~200 000 mW) if a real battery shows it.
Final: minor (deferred): `CoInitializeEx` is re-called per sample and never balanced; harmless at 1 Hz while the flyout is open.
Final: minor (deferred): the ON pill has no hover highlight; OFF does.
Final: minor (deferred): pre-existing GDI brush leak in `FlyoutWindow::show` (`bg_brush` never deleted) — untouched, out of scope.

Deploy: `cargo build --release`, then an elevated script replaced `ProjectEngage.exe` (from `engage-ui.exe`), `engage-service.exe`, `Uninstall.exe` in the repo root and `dist/`, restarted the service, relaunched the tray UI. Verified: service Running/Automatic, UI process responding and IPC-connected. End-to-end pipe check: `{"type":"GetTelemetry"}` → `{"success":true,...,"telemetry":{"rate_mw":0,"voltage_mv":16630},"message":"Telemetry OK"}`.
Final: Ruling: keep `docs/superpowers/plans/2026-11-16-battery-telemetry*.md` instead of deleting the plan workspace — there is no git history to hold the record. Cost if wrong: two extra markdown files.
Final: Ruling: skipped `finishing-a-development-branch` — no git repository, so there is no branch to merge; deployment was done directly as above.
