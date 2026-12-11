# Project Engage — laptop charge limiter

Caps the battery charge limit through the vendor's native ACPI/WMI interface.
The service is the only hardware writer; the tray UI never elevates.

## Architecture

| Component | Runs as | Role |
|-----------|---------|------|
| `engage-service.exe` | Windows Service, `LocalSystem`, auto-start | Sole hardware (EC) writer. Event-driven (no polling). Registered through the SCM API. |
| `ProjectEngage.exe` | Invoking user, **non-elevated** (`asInvoker` manifest embedded) | Tray icon + native-control flyout. Reads status and sends limit changes to the service over a named pipe. Autostarts at logon via `HKCU\...\Run`. |

- Exactly one hardware writer: the service. The UI has no fallback engine; if
  the service is offline the flyout shows `Service offline` and a Repair action.
- The pipe ACL grants Interactive Users read/write alongside SYSTEM and
  Administrators, so a non-elevated UI can talk to the service. The IPC
  protocol is a closed enum — no arbitrary command execution.
- The service is configured with SCM failure actions (restart after 5 s / 10 s
  / 30 s, reset after 1 day). The repair task below is the last resort.

## UAC model

- **Install:** one UAC prompt (the installer self-elevates once). This is the
  only UAC in the app's life.
- **Normal use:** zero UAC — launch, logon autostart, flyout, tray.
- **Repair:** zero UAC. The installer pre-creates one narrow
  highest-privilege scheduled task `ProjectEngageServiceRepair`
  (fixed action: `"<install>\ProjectEngage.exe" --repair`, onlogon trigger +
  on demand, `/rl highest /it`). The UI's Repair button only runs a hidden
  `schtasks /run /tn ProjectEngageServiceRepair`; the elevated task runs the
  UI headless, which re-installs the service through the SCM API and exits.
  The task has a fixed action (no arbitrary arguments), is interactive-only,
  and is deleted by the uninstaller.
- **Uninstall:** a separate, explicit admin action (`Uninstall.exe`); it may
  show UAC once. Normal use never does.

## Silent behavior

No visible console windows anywhere: every child process of the installer,
uninstaller, and repair path is spawned with `CREATE_NO_WINDOW`, and the UI
spawns nothing at startup (the only spawn in the UI crate is the hidden repair
trigger in `platform/spawn.rs`).

## Hardware support

- Acer (Nitro AN515-45, reference): the EC enforces an **80% ceiling** through
  Battery Care Mode. The UI offers `80% ceiling` and `100% top-up` only; a
  legacy 70/90 config displays `Hardware caps at 80%`.
- ThinkPad / ASUS / MSI: native variable limits where the EC supports them,
  with read-back of the effective value.
- Dell, HP, Huawei, Xiaomi: experimental behind a flag; never reported as
  supported without a hardware test.

## Build

```
pwsh -File build.ps1
```

Builds the workspace release binaries, then the excluded installer crate
(which embeds them), asserts every crate version is `2.0.0`, and copies:

- `dist\ProjectEngage.exe` — tray UI
- `dist\engage-service.exe` — service
- `dist\Uninstall.exe` — uninstaller
- `dist\ProjectEngage-Setup.exe` — single-file installer

## Install / upgrade from v1

Run `ProjectEngage-Setup.exe` and approve the one UAC prompt. On upgrade the
installer kills the old UI processes, deletes the legacy elevated
`ProjectEngageUI` task and the Startup shortcut, force-removes the old
service (killing its process — the v1 service ignores STOP), overwrites the
binaries in `%ProgramFiles%\ProjectEngage`, re-registers and starts the
service, creates the repair task, and writes the HKCU Run entry.

Configuration is preserved: `C:\ProgramData\ProjectEngage\config.json` is
never touched; on the first v2 install it is backed up once as
`config.v1.bak.json`.

## Uninstall

Run `Uninstall.exe` (admin) and confirm. It removes the service, the repair
task, the legacy task, the HKCU Run entry, the Startup shortcut, the ARP
entry, and the install directory. `Uninstall.exe` deletes itself at the next
reboot if it was still running. Settings are kept by default; the uninstaller
asks once whether to remove `C:\ProgramData\ProjectEngage`.

## Configuration

`C:\ProgramData\ProjectEngage\config.json` — atomic writes (temp file +
rename), schema version, v1 configs load with defaults. A simulated crash
during write cannot truncate the active config.

## Development

```
cargo test --workspace                                   # unit tests
pwsh -File tools\verify-silent-launch.ps1 -StaticCheck   # no Command::new outside platform/spawn.rs
pwsh -File tools\verify-silent-launch.ps1 -Exe .\target\release\engage-ui.exe -Seconds 4 -ExpectNoConsole -RequireWindow -WindowClass EngageCyberFlyoutClass -StopAfter
pwsh -File tools\verify-install.ps1                      # M8: full install E2E (run with user confirmation)
```

Reference: `spec/Schedule.tla` models the charge schedule state machine
(TLC-checked before the schedule code shipped).
