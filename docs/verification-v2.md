# Project Engage 2.0 — Release Verification (M8)

Date: 2026-12-13  
Commit: `9707eb6` (`develop`)  
Installer: `dist\ProjectEngage-Setup.exe`, 1,287,168 bytes, SHA256
`0DD0D7010D051A009E13B2C97590789F3A0E5E5DB7148FD945884987CB2FF021`
(built 2026-12-12 06:39:39; embeds UI `9FE43E85…` and service `F1735DAC…`).

## Environment

- Acer Nitro AN515-45, Microsoft Windows 11 Home Single Language, build 26300, x64.
- Service `ProjectEngage`: LocalSystem, auto-start, only hardware writer.
- UI: `asInvoker` manifest, non-elevated, tray + native-control flyout.
- Live battery health at final capture: designed 57,488 mWh, full 48.9 Wh,
  cycles 0, health 85% (the same battery reported 41,780 mWh / 72% earlier in
  the day; values move with charge and calibration). `BatteryStaticData.DesignedCapacity`
  is real firmware data on this unit (PowerShell's CIM cmdlet fails, the
  service's WMI COM query succeeds).

## Scope shipped

M0–M5 and M7 packaging: service v2, non-elevated tray UI, config v2, battery
health, diagnostics, daily schedule, SCM failure actions, silent repair task,
installer/uninstaller.

Deferred by decision: M6 vendor expansion and FR-4 custom slider. No vendor
test hardware is available, and no speculative WMI or unverifiable slider was
implemented — the UI keeps the 70/80/90/100 presets.

## Static verification

`cargo test --workspace` — **170 passed, 0 failed** (3 + 21 + 69 + 75 + 2;
doc-tests 0). Log: `%TEMP%\engage-tests-m8.log`.

TLC from `spec/` (both **“Model checking completed. No error has been found.”**):

| Spec | States generated / distinct | Depth | Invariants | Property |
|---|---|---|---|---|
| `HardwareExecutor.tla` | 2,549 / 1,200 | 25 | TypeOK, NoConcurrentHardwareWrite, NoStateLockHeldDuringHardware, NoHardwareAfterStop, QueueDrainsToLatest | StopEventually |
| `Schedule.tla` | 10,489 / 1,440 | 15 | TypeOK, NoChargeAboveTarget, NoChargeAboveTargetSteady, OneShotWins, SingleActiveSchedule, NoStaleHardwareWrite, WindowTargetBound | EventuallyApplied |

Logs: `%TEMP%\engage-tlc-hardware.log`, `%TEMP%\engage-tlc-schedule.log`.

- `pwsh -File tools\verify-silent-launch.ps1 -StaticCheck` — **PASS** (no
  `Command::new` outside `platform/spawn.rs`).
- `rg "runas|ShellExecuteW" crates/engage-ui/src` — no matches.
- UI manifest: `asInvoker` and `dpiAware` present; `requireAdministrator` and
  `runas` absent. Installed UI SHA256 equals the release build.

## Install / stop / repair / uninstall / reinstall

| Phase | Result | Evidence |
|---|---|---|
| Install/update via `ProjectEngage-Setup.exe` (elevated once) | PASS | installer exit 0; service RUNNING; bin path `"C:\Program Files\ProjectEngage\engage-service.exe" --service`; legacy `ProjectEngageUI` absent; repair task highest/interactive; HKCU Run; ARP 2.0.0; config intact |
| `sc stop ProjectEngage` (elevated once) | PASS | stopped within the harness's 5 s bound; no orphan `engage-service.exe` |
| Silent repair | PASS | `schtasks /run /tn ProjectEngageServiceRepair` non-elevated; service back to RUNNING; `consent.exe` count unchanged |
| Uninstall | PASS (with one operator choice) | service, repair task, legacy task, HKCU Run and ARP removed; install dir left only `Uninstall.exe` (self-delete at reboot). The “Also remove settings?” dialog was answered **Yes**, so `C:\ProgramData\ProjectEngage` (config + v1 backup) was removed. The keep-settings path was therefore not exercised at runtime |
| Reinstall | PASS | installer exit 0; service RUNNING PID 23896; UI non-elevated PID 15372; tray window present; flyout shows live data; diagnostics saved; config recreated as v2 defaults (active_limit 80, schedule disabled) |

Installer/uninstaller and UI/repair spawn no console windows: `CREATE_NO_WINDOW`
on every child; installed UI sampled 4 s with zero descendants and zero
deny-list hits.

## Acceptance criteria (status)

The PRD is not checked into this repository. AC IDs below are the ones scoped
in the M8 brief; each row states the check actually executed under that ID.
Cross-check the wording against the PRD before an external release.

| AC | Check performed | Status | Evidence |
|---|---|---|---|
| AC-1 | v2 install/update completes with the installer UAC; service registered and RUNNING | PASS | installer log, `sc query/qc`, ARP 2.0.0 |
| AC-2 | Service bin path, auto-start, single hardware writer | PASS | `sc qc`, TLA+ model, `-StaticCheck` |
| AC-3 | Repair from the pre-created task needs no UAC and restores RUNNING | PASS | `schtasks /run`, consent count unchanged |
| AC-4 | Service stop ≤ 5 s (verified) and live crash recovery (not induced) | PARTIAL — stop PASS; crash recovery DEFERRED | stop/repair harness; failure actions query |
| AC-5 | Uninstall removes service/tasks/Run/ARP/payload; settings keep path | PASS cleanup; keep-settings NOT VERIFIED | manual post-uninstall state; dialog answered remove |
| AC-6 | UI launches non-elevated, tray/flyout, no console | PASS | token `TokenElevation=0`, windows found, 0 children |
| AC-7 | Single-instance UI; launch/logon/repair produce no console or UAC | PASS | UI log, consent count, 4 s sampling |
| AC-8 | SCM failure actions configured | PASS | `sc qfailure`: reset 86400, restarts 5000/10000/30000 |
| AC-9 | Battery health strip shows real firmware data, never fabricated | PASS | final UI 85% / 48.9 Wh / 0 / 57.5 Wh; WMI COM confirms design 57,488 |
| AC-10 | Diagnostics from the tray writes a complete file | PASS | `diagnostics-20261213-001622.txt` (sections App/Service, OS, Controller, Config, Events, Service log) |
| AC-11 | 150% DPI visual check | DEFERRED | layout unit tests cover 96/120/144/192 DPI; screenshots captured at 100% |
| AC-13 | Daily schedule set, start 80%, end 100% | PASS (M8e) | start 11:17:24 active_limit 80; end 11:19:24 active_limit 100; UI SCHEDULE ACTIVE / full-charge state |
| AC-14 | Full charge at 100 has no hardware cap and shows the honest state | PASS (M8e) | UI `CHARGING TO 100`, `LIMIT 100% (FULL CHARGE)`, `FULL CHARGE (NO HARDWARE CAP)` |
| AC-15 | ARP entry with version, location, uninstall string | PASS | `DisplayVersion 2.0.0`, `InstallLocation`, `UninstallString` |
| AC-16 | Autostart at logon without elevation | PASS for the Run entry; logon reboot not exercised | HKCU Run points at the non-elevated UI |
| AC-17 | 150% DPI visual check (accessibility/visual) | DEFERRED | same layout tests/screenshots as AC-11 |

## Deferred / not verified

- **AC-4 crash recovery live**: failure actions are configured (reset 86400;
  restart 5/10/30 s) and `sc stop` is ≤5 s, but a service crash was not induced
  (destructive). Recovery behaviour is unexercised.
- **AC-11 / AC-17 150% DPI visual**: layout is unit-tested at 96/120/144/192
  DPI; all screenshots were taken at the current 100% scaling.
- **M6 vendor expansion**: no vendor test hardware; no speculative WMI added.
- **FR-4 custom slider**: presets 70/80/90/100 were chosen; no hardware
  read-back exists, so a slider would be unverifiable.
- **Uninstaller self-delete**: `Uninstall.exe` remains in the install
  directory until the next reboot, as designed.
- **Uninstall keep-settings path**: the operator answered “Yes” to “Also
  remove the saved settings?”, so config and `config.v1.bak.json` were removed
  and the reinstall created a fresh v2 config. The default (No/keep) path is
  implemented but was not exercised in this run.
- **Logon autostart**: HKCU Run is present; a real sign-out/sign-in was not
  performed.
- **Schedule in the final state**: disabled by the user after the M8e live
  test. Schedule behaviour itself was verified end-to-end (start/end,
  HOLDING, full charge).

## Verification incidents

- **M8e UI crash (automation artifact)**: the installed UI crashed in
  `comctl32.dll` when the verification automation sent cross-process
  `DTM_GETSYSTEMTIME` / `CB_GETLBTEXT` with pointers (those messages are not
  marshalled across processes). This is not a user flow. The service kept
  running and its schedule fired on time; the UI was relaunched and all
  subsequent checks were done screenshot-only.
- **Harness fixes (tools only, not product code)**: `"$Name:"` parse error;
  token elevation read used `TokenElevationType` (class 18) instead of
  `TokenElevation` (class 20); `Start-Process -Wait` followed the
  installer-launched UI instead of only the installer; quoted scheduled-task
  action compared without stripping quotes; `$RunValue`/`$runValue`
  case-insensitive collision; tray check ran after starting a second
  single-instance UI. Fixed in `tools/verify-install.ps1`.
- **UAC/dialog count**: the successful sequence used one installer UAC, one
  `sc stop` UAC, one uninstaller UAC, and one reinstall UAC. An earlier
  aborted harness run also approved one installer UAC and had its stop UAC
  canceled, so actual elevations exceeded the intended four due to harness
  reruns. No UAC occurred for UI launch, logon, repair, or diagnostics.

## Evidence paths

- `%TEMP%\engage-tests-m8.log`
- `%TEMP%\engage-tlc-hardware.log`, `%TEMP%\engage-tlc-schedule.log`
- `%TEMP%\engage-verify-install.log`
- Final UI screenshot: `%TEMP%\engage-final-installed.png`
- Schedule evidence: `%TEMP%\engage-schedule-on2.png`,
  `%TEMP%\engage-schedule-active.png`, `%TEMP%\engage-schedule-end2.png`,
  `%TEMP%\engage-schedule-prefill.png`, `%TEMP%\engage-fullcharge-after-end.png`
- Diagnostics: `%USERPROFILE%\Documents\ProjectEngage\diagnostics-20261213-001622.txt`
  (fresh install) and `diagnostics-20261212-111927.txt` (schedule run)
- Installed binaries: `C:\Program Files\ProjectEngage\ProjectEngage.exe`
  (392,704 bytes, SHA256 `9FE43E85…`), `engage-service.exe` (360,960 bytes,
  SHA256 `F1735DAC…`).
