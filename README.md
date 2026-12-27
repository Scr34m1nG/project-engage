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
  Battery Care Mode. The flyout shows two fixed choices, `80% CEILING` and
  `100% TOP-UP`, and no slider. A legacy 70/90 request is accepted, applied at
  the 80% cap, and shown as `80% (HARDWARE CAP)` in the grid.
- ThinkPad / ASUS / MSI: native variable limits where the EC supports them.
  These render a slider over the service's `min_limit`–`max_limit` grid
  (50–100 step 5 in the shipped mappings). There is **no firmware read-back**
  (`hardware_limit` is null on every shipped controller): the flyout shows the
  requested value on the slider and the effective value in the status, with
  `HARDWARE SNAPS TO n%` when they differ. It never claims a read-back.
- Dell, HP, Huawei, Xiaomi: experimental behind the tray item
  `Experimental vendors (restart)`; detection and a read-only probe only, all
  hardware writes are refused, and they are never reported as supported. The
  flag is persisted by the service and takes effect on the next **service
  restart**.

## Daily schedule

One optional charging window per day (start/end minute precision, local time,
overnight windows like 22:00 → 07:00, per-weekday mask). The service arms a
single one-shot Win32 timer to the next start/end event on the existing
power-event window — no polling thread; unplug/replug never stacks timers,
resume recomputes and applies a missed event exactly once. Precedence:
one-shot > manual limit (cancels the window's remainder) > schedule window >
base limit. The state machine is TLA+-modeled and TLC-checked
(`spec/Schedule.tla`).

## Battery health

Design capacity, full-charge capacity, and cycle count are read from the
standard ACPI WMI classes (`BatteryStaticData`, `BatteryFullChargedCapacity`,
`BatteryCycleCount`) on a 60 s background cache — never on the status path.
On the reference Acer these report through the service's WMI COM query
(DesignedCapacity 57,488 mWh, CycleCount 0; FullChargedCapacity moves with
charge and calibration — 41.8–48.9 Wh and 72–85% observed); PowerShell's CIM
cmdlet may fail where the COM query succeeds.
Firmware that omits a value shows `NOT REPORTED` for health and `—` for the raw
value — nothing is fabricated.

## Telemetry and theme (v2.1.0)

- **Telemetry strip.** While the flyout is open it shows `POWER IN`
  (charger → battery) and `POWER OUT` (battery → computer), read from ACPI
  `root\WMI` `BatteryStatus` (`ChargeRate` / `DischargeRate`) and formatted
  as `x.x W`. A missing rate shows `—`; when both are missing the strip shows
  `POWER NOT REPORTED`. These are battery-port rates: adapter-total input and
  AC-system draw are not measured or estimated, and `POWER OUT` while on AC
  is the battery's reported `0.0 W`, not total computer consumption.
- **On by default, sampled only while open.** The tray check item
  `Power telemetry` toggles the strip; it is on by default. Sampling runs only
  while the flyout is open and telemetry is on; closing clears the sample.
  Turning telemetry off hides the strip labels and values and keeps the 28 px
  ruled slot, so the window stays 412 × 612 at 96 DPI.
- **Theme.** The tray `Theme` submenu offers `Follow Windows` (default),
  `Light`, and `Dark`; the choice is persisted in
  `HKCU\Software\ProjectEngage\Theme` (`system`, `light`, `dark`) and applies
  live without a restart. `Follow Windows` follows the Windows app theme
  (`AppsUseLightTheme`) live; Windows High Contrast overrides either
  preference. The palette is neutral/monochrome with one accent (`#C2410C`),
  and theme changes do not resize the flyout.
- **Diagnostics.** `Save diagnostics` adds a `Telemetry:` line with the last
  sample (`IN`, `OUT`, `VOLT`).

## Build

```
pwsh -File build.ps1
```

Builds the workspace release binaries, then the excluded installer crate
(which embeds them), asserts every crate version is `2.1.0`, and copies:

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
asks once whether to remove `C:\ProgramData\ProjectEngage` — answering **Yes**
to “Also remove settings?” deletes the config and the v1 backup.

## Configuration

`C:\ProgramData\ProjectEngage\config.json` — atomic writes (temp file +
rename), schema version, v1 configs load with defaults. A simulated crash
during write cannot truncate the active config.

## Development

```
cargo test --workspace                                   # unit tests
pwsh -File tools\verify-silent-launch.ps1 -StaticCheck   # no Command::new outside platform/spawn.rs
pwsh -File tools\verify-silent-launch.ps1 -Exe .\target\release\engage-ui.exe -Seconds 4 -ExpectNoConsole -RequireWindow -WindowClass EngageCyberFlyoutClass -StopAfter
pwsh -File tools\verify-install.ps1                      # M8: interactive install/stop/repair/uninstall E2E (-SkipUninstall to stop after repair)
pwsh -File tools\ipc-probe.ps1 -Command status           # non-elevated named-pipe probe (no UI needed)
```

`verify-install.ps1` is interactive: it needs the installer, `sc stop`, and
the uninstaller UAC prompts plus the uninstaller dialogs, and it uninstalls at
the end unless `-SkipUninstall` is used.

`ipc-probe.ps1` (PowerShell 7) talks to the service over the named pipe as the
invoking user and needs no elevation. Verbs: `status`, `telemetry`,
`set-limit <n>`, `one-shot <on|off>`,
`schedule-set <start HH:mm> <end HH:mm> <target> <restore>`,
`schedule-disable`, `diagnostics`, `experimental <on|off>`. Read-only verbs
retry; mutations are sent once and the tool says so if no reply arrives.

## Verification

v2.0 and v2.1.0 release verification (static tests, TLC, AC matrices,
deviations, deferred items):
[`docs/verification-v2.md`](docs/verification-v2.md).

Reference: `spec/Schedule.tla` models the charge schedule state machine
(TLC-checked before the schedule code shipped).
