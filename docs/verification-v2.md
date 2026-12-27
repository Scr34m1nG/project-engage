# Project Engage 2.0 — Final Verification Record

Date: 2026-12-13
Code: `0a7e903` (`develop`, *fix: rearm schedule immediately after a manual limit*)
Reference: `ProjectEngage v2.0 PRD` (AC-1..AC-17, NFR-1..NFR-12). The AC IDs in
this file are the PRD's; the M8 brief's IDs are obsolete and were replaced.

## Artifacts (`dist`, built from `0a7e903`)

| File | Bytes | SHA256 |
|---|---:|---|
| `ProjectEngage.exe` | 402,432 | `75F84B5C469D8C7B5401BD093B827C3A8A7F34F76B02EB51490F981D7721D4DF` |
| `engage-service.exe` | 379,904 | `AA036F49324AAD6564623EFA268CA57C0D2BEBE273169E13BB8E2D31C24815AE` |
| `Uninstall.exe` | 235,520 | `B769EA8DDAFDFB44C2698376E2078C28568A01E72C6B0734C6F1D408AB055D47` |
| `ProjectEngage-Setup.exe` | 1,315,840 | `39A072C77E3F0DBE29A69774A6F34DA401668400040D52AB37BBDE31987A8DDB` |

`dist` also holds the v1 rollback artifacts (`ProjectEngage-v1.0-installer.exe`,
`ProjectEngage-v1.0-portable-win-x64.zip`), which are not part of the v2 build.

## Environment

- Acer Nitro AN515-45; Microsoft Windows 11 Home Single Language, build
  26300, x64; session 96 DPI (100%).
- Installed at record time: `C:\Program Files\ProjectEngage`, UI/service hashes
  equal to `dist`; service `ProjectEngage` RUNNING, `LocalSystem`, `AUTO_START`;
  one UI process, `TokenElevation=0` (non-elevated).
- `C:\ProgramData\ProjectEngage\config.json` 326 B
  `48B14B5B4A6BF48E92ED6BB13F4ED4231301C1CFBC03CAE5D1E99B1FBD2F9304`
  (at the AC-10/install capture it was `D7CA0D44…`; the M9f6b schedule run
  persisted its test window, `start_minutes 774 / end_minutes 777`, disabled).
  `config.v1.bak.json` 89 B `9E864F66…` (byte-equal to the v1 config written by
  the AC-10 test).
- SCM failure actions: reset 86,400 s; restart 5,000 / 10,000 / 30,000 ms.
- UI source last changed in `cdc74a8`/`3c10dbe`/`ed7886c` (07:53–07:56); all UI
  measurements below were taken on artifacts built from that same UI source
  (`0F549BAB…` at 08:46, rebuilt bytes `75F84B5C…` from 11:22).

## Scope shipped

M0–M8 per the PRD, plus the M9 hardening pass: non-elevated tray UI on a
service-only architecture; service stop/crash correctness; serialized hardware
executor; config v2 with migration and atomic writes; battery health;
diagnostics; daily schedule; SCM failure actions and the silent repair task;
installer/uninstaller; FR-4 capability fields and limit UI; FR-7 experimental
vendor framework. Fixes landed in M9 are listed under *Defects found and fixed*.

## Static verification

- `cargo test --workspace` — **245 passed, 0 failed** (hal 30, ipc 28, service
  88, ui 97, uninstaller 2; doc-tests 0). Re-run on `0a7e903` at 13:01; log
  `%TEMP%\engage-m9-doc-tests.log`.
- TLC, re-run on `0a7e903` (13:03):

  | Spec | Generated / distinct | Depth | Result |
  |---|---|---|---|
  | `HardwareExecutor.tla` | 2,549 / 1,200 | 25 | `Model checking completed. No error has been found.` (property `StopEventually`) |
  | `Schedule.tla` | 10,489 / 1,440 | 15 | `Model checking completed. No error has been found.` (`EventuallyApplied`) |

- `pwsh -File tools\verify-silent-launch.ps1 -StaticCheck` — PASS (no
  `Command::new` outside `platform/spawn.rs`).
- `rg "Command::new" crates/engage-ui/src` — one hit,
  `platform/spawn.rs:18` (the hidden repair trigger).
- Installed UI manifest: `asInvoker` 1, `dpiAware` 4, no `requireAdministrator`,
  no `highestAvailable`.
- Installer/uninstaller are GUI-subsystem binaries that spawn every child with
  `CREATE_NO_WINDOW` (0x0800_0000); the UI spawns only through
  `platform/spawn.rs`.

## Install / stop / repair / crash / uninstall / reinstall

| Phase | Result | Measured evidence |
|---|---|---|
| Install / update (`ProjectEngage-Setup.exe`, elevated once) | PASS | exit 0 (4.9 s, `engage-m9f4a-elevated.log`; 2.9 s, `engage-m9f5-elevated.log`); installed UI/service hashes equal `dist`; service RUNNING; ARP `2.0.0`; `ProjectEngageServiceRepair` ready/interactive-only; HKCU Run present; failure actions unchanged; installer modal dismissed programmatically |
| Service stop | PASS on build `AA12A817` | `sc stop` → `STATE: 1 STOPPED` in **82 ms**; 0 `engage-service.exe` after; still STOPPED 500 ms later; later stops on the same build 14 ms and 13 ms. **Not re-run on `AA036F49`** (diff `0a7e903` touches SetLimit rearm only, not the control handler) |
| Silent repair | PASS | run with the service stopped; flyout `SERVICE OFFLINE / LIMIT NOT ENFORCED` in 3 ms, exactly one `REPAIR`; `BM_CLICK` → RUNNING in **327 ms**; `consent.exe` 0→0; UI `TokenElevation=0` before/after; normal state back in 213 ms |
| Service crash recovery | PASS | `Stop-Process -Force` on the service PID: SCM restarted it in **5,226 ms** (PID 4008 → 30256), status healthy afterwards (`engage-m9f4b-elevated.log`) |
| Uninstall | PASS | exit 0 (2.8 s); service, repair task, legacy task, HKCU Run, ARP key and install directory all absent; answering **No** to “Remove settings” kept `config.json` (`D7CA0D44…`, 326 B) and `config.v1.bak.json` (`9E864F66…`, 89 B) byte-identical; three modals (uninstall, remove-settings, complete) |
| Reinstall | PASS | exit 0 (2.9 s); hashes equal `dist`; service RUNNING PID 28124; ARP `2.0.0`; repair task + HKCU Run present; failure actions 86400 + 5000/10000/30000; both config files byte-identical to before |

## Acceptance criteria (PRD AC-1..AC-17)

| AC | Criterion (abridged) | Status | Measured evidence |
|---|---|---|---|
| AC-1 | Installed launch: no UAC, no console, tray ≤ 1.0 s, dashboard status ≤ 300 ms | **PASS** | 3 launches, tray window **121 ms** (cold) then **30 / 29 ms**, median 30 ms; 4.0 s process-tree sample (13 snapshots) = **0** descendants (`conhost`/`sc`/`schtasks`/`cmd`); `consent.exe` 0 before / 0 after; flyout title carried live state and battery **7 ms** after show (populated while hidden) |
| AC-2 | Sign-out/in with autostart: no UAC, no console, tray within 5 s | **NOT VERIFIED** | Real sign-out/sign-in not performed (would end the session running the verification). HKCU Run is `"C:\Program Files\ProjectEngage\ProjectEngage.exe"` and the UI is `asInvoker` |
| AC-3 | 60 s hover + 5× each limit + 5× one-shot + 5× autostart + 10× open/close: no `conhost`/`sc`/`schtasks`/`cmd` child, no paint > 16 ms | **PASS** | 60.1 s `SendInput` sweep (481 moves, ≤ 0.5 px deviation) plus the click phases; paint max **1,759 µs** across 26 one-second maxima (p99 1,464 µs, min 366 µs, mean 833.6 µs, **0** samples > 16 ms); 2,760 descendant samples, **0** deny-list hits |
| AC-4 | `sc stop` → STOPPED ≤ 5 s, no process left | **PASS** | 82 ms to STOPPED, zero `engage-service.exe` remaining, on build `AA12A817`. Final `AA036F49` not re-stopped (see table above) |
| AC-5 | Second launch: one tray, second exits < 500 ms, no UAC/console | **PASS** | second instance exited in **113 ms** (`<500` true), one UI PID before/after, no UAC. Timed on UI `0F549BAB…`; the single-instance path is unchanged in `75F84B5C…` |
| AC-6 | Service stopped: `Service offline` + one `Repair`, no embedded engine, silent repair, UI stays non-elevated | **PASS** | `SERVICE OFFLINE / LIMIT NOT ENFORCED` in **3 ms**; repair affordance count **1**; limit radios, one-shot and slider hidden; autostart + `SET SCHEDULE` kept; repair **327 ms**, `consent.exe` 0→0, UI still non-elevated, service RUNNING |
| AC-7 | Native variable: 55% and 85% apply and are shown; Acer: no slider, only `80% CEILING`/`100% TOP-UP`; legacy 90% shows the cap | **PARTIAL** | Acer: slider present but hidden (id 1008), radios `80% CEILING` (checked) and `100% TOP-UP`; a legacy `set-limit 90` returns `requested_limit 90 / effective_limit 80`, grid `80% (HARDWARE CAP)`. Native-variable 55/85 **not hardware-tested** (no such device); range/step are unit-tested (service test asserts ASUS `min 50 / max 100 / step 5`), UI slider path untested live |
| AC-8 | 22:00→80 / 07:00→100 applies both transitions ±1 min; manual change cancels the window; no duplicate timers on replug; resume applies a missed event once | **PASS** | Two-minute window substituted for 22:00→07:00 (same code path): start observed at **+0.0 min** (`active_limit` 90 → 80), end at **+0.1 min** (80 → 100), `next_event_unix` re-armed to the next day's start. Manual override at 12:54:15 cancelled the window and immediately re-armed `NEXT` to **2026-12-14 12:54** (`1797227640`), not the cancelled end (`1797141420`); limit stayed 90 through 12:58 (no 100% write at the dead end). **Not covered:** unplug/replug and sleep/resume (unit + TLA only) |
| AC-9 | Health strip shows HEALTH/FULL/CYCLES and DESIGN when reported; missing = `NOT REPORTED` / `—` | **PASS** | Live strip `HEALTH 73% / FULL 42.0 Wh / CYCLES 0 / DESIGN 57.5 Wh`; IPC `57488 / 42027 / 0 / 73`; `powercfg /batteryreport` DESIGN 57,488 mWh, FULL CHARGE 42,027 mWh (CYCLE COUNT prints `-`, WMI `BatteryCycleCount` returns 0). `42027/57488 = 73.09%`. Missing-value paths (`NOT REPORTED`, `—`) are unit-tested only; every value was present at runtime |
| AC-10 | v1 config loads, is backed up as `config.v1.bak.json`, is rewritten `config_version: 2`; a crash during write keeps the previous config | **PASS** | v1 89 B written while stopped → service start 14 ms → backup **byte-equal** (`9E864F66…`) → active config `config_version 2`, `active_limit 80`, schedule disabled; a garbage `config.json.tmp` (62 B) left before start was ignored (active config byte-identical) and did not block startup. Atomic-write/rename behaviour is covered by unit tests |
| AC-11 | 125% and 150%: sharp text, no clipped control, hit targets work | **NOT VERIFIED** | Session is 96 DPI. Layout unit tests cover 96/120/144/192; no 125%/150% screenshot (requires a session DPI change and sign-out) |
| AC-12 | Keyboard only: Tab reaches every control, Space/Enter activates, Esc closes, focus ring visible | **PASS** | Tab cycle `1002 → 1004 → 1005 → 1007` (10 Tabs, wraps); Shift+Tab exact reverse; Space toggled autostart and the HKCU Run value off/on; `Esc` destroyed the flyout (only the tray window remained); focus ring verified by pixel diff (352 px ownerdraw, 258 px native) |
| AC-13 | UI ≤ 600 KB, service ≤ 500 KB; UI contains `dpiAware` and `asInvoker` | **PASS** | 402,432 B and 379,904 B; installed UI contains `asInvoker` (1) and `dpiAware` (4), no `requireAdministrator`/`highestAvailable` |
| AC-14 | Install, v1 upgrade and uninstall show zero console windows; uninstall removes everything; settings preserved on keep | **PASS** | Install/update/uninstall completed with no console window: both binaries are GUI-subsystem and spawn every child with `CREATE_NO_WINDOW` (static), and no console window appeared in any phase; all removal checks PASS; settings kept byte-identical; reinstall preserved both config files. **Not covered:** upgrade from a v1 *binary* install — only v1 *config* migration was exercised |
| AC-15 | `cargo test --workspace` passes with migration, capability, schedule and executor tests | **PASS** | 245 passed / 0 failed (30/28/88/97/2) |
| AC-16 | TLC for `spec/Schedule.tla`: no error, every invariant holds | **PASS** | Both specs complete with `Model checking completed. No error has been found.` (table above) |
| AC-17 | Visual review: 412 × 584, datasheet styling, header chip, hero, 8-field grid, health strip, schedule row; one limit control, two checkboxes, `REPAIR` only offline; no close/footer/cards/gauges/progress/emoji; 44 px targets; screenshots at 100% and 150% | **PASS** (100%) | `engage-v2-final-100.png` 412 × 584, `WS_POPUP` (no caption/thickframe/scrollbars); header chip `PROJECT ENGAGE` + state + `v2.0.0`; hero `81% / LIMIT 80% / HOLDING ABOVE LIMIT: 80%`; 8-field grid; 4-cell health strip; `SCHEDULE OFF / NO AUTO WINDOW` + `SET SCHEDULE`; two radios + two checkboxes visible, `REPAIR` hidden, slider hidden; no `msctls_progress32`, no emoji, no clipped content (last control ends at rel y 535). **150% screenshot not possible** in this session |

**AC counts: 14 PASS, 1 PARTIAL (AC-7), 2 NOT VERIFIED (AC-2, AC-11).**

## Non-functional requirements (NFR-1..NFR-12)

| NFR | Requirement (abridged) | Status | Measured evidence |
|---|---|---|---|
| NFR-1 | Tray ≤ 1.0 s p50 / 2.0 s p95 | **PASS** | p50 **30 ms**; samples 121 (cold) / 30 / 29 ms; worst sample 121 ms |
| NFR-2 | Zero console windows in normal flows | **PASS** | 0 descendants over 13 snapshots (launch) and 2,760 samples (interaction); repair path spawns hidden; installer/uninstaller children all `CREATE_NO_WINDOW` |
| NFR-3 | Paint ≤ 16 ms, no IPC/spawn/registry in `WM_PAINT` | **PASS** | max **1,759 µs**; `WM_PAINT` reads cached state only. The opt-in paint log writes one atomic per second from the sampler thread, not from `WM_PAINT` |
| NFR-4 | Service idle CPU 0%; UI idle CPU 0% when closed | **PASS** | UI **0.052%** of one core closed (31.2 ms / 60 s), **0.391%** with the flyout open (234.4 ms / 60 s); service **0.000%** (0.0 ms / 60 s) — the 1 Hz `GetStatus` is the FR-3.2 design |
| NFR-5 | UI ≤ 15 MB; service ≤ 10 MB | **FAIL** | UI **13.16 MB** (13.16–13.83 MB across samples) — within bound. Service **11.57 MB** vs ≤ 10 MB (samples 11.57 / 12.19 / 11.59 / 11.59 / 11.59; private working set 2.21 MB, handles 147, threads 10). The overage is shared DLL pages, not private allocation. Not adjusted or redefined |
| NFR-6 | UI ≤ 600 KB; service ≤ 500 KB | **PASS** | 402,432 B / 614,400 B; 379,904 B / 512,000 B |
| NFR-7 | Pipe ACL documented as a trust boundary; no arbitrary execution | **PASS** | ACL `D:(A;;GRGW;;;SY)(A;;GRGW;;;BA)(A;;GRGW;;;IU)` documented in `README.md`; protocol is a closed `IpcRequest` enum; no shell/exec variant |
| NFR-8 | Every control Tab-reachable, Space/Enter activates, Esc closes | **PASS** | AC-12 evidence (cycle, reverse cycle, Space → HKCU Run, Esc → destroy, focus ring pixel diff) |
| NFR-9 | Correct at 100/125/150/200%, no blur, no clipping | **PARTIAL** | 100% verified live (AC-17). 120/144/192 layout unit tests pass; no live 125/150/200% session |
| NFR-10 | High contrast: system colors + visible focus ring when `SPI_GETHIGHCONTRAST` is on | **NOT VERIFIED** | High-contrast path exists and requests system window/text colors; the setting was not toggled during verification |
| NFR-11 | Service survives WMI `Access denied`: logs, reports, retries on next power event | **NOT VERIFIED** | Path is code-reviewed and unit-tested; not induced live (would require a fault-injected build or a real WMI ACL denial) |
| NFR-12 | Config writes atomic, migration lossless | **PASS** | AC-10 evidence (byte-equal backup, v2 rewrite, stale tmp ignored) plus unit tests for the temp+rename path |

**NFR counts: 8 PASS, 1 FAIL (NFR-5 service memory), 1 PARTIAL (NFR-9), 2 NOT VERIFIED (NFR-10, NFR-11).**

## Deferred / not verified

| Item | Why | What would verify it |
|---|---|---|
| Q-1 code signing | No code-signing certificate is installed (the `My` stores hold only Adobe content and `localhost`/self-signed development certificates); `Get-AuthenticodeSignature` reports `NotSigned` on all four artifacts, so SmartScreen may warn | Sign `dist` with a real certificate and re-check SmartScreen |
| Q-3 Windows 10 1903+ | Only Windows 11 build 26300 is available | Run the install/launch/paint checks on a Windows 10 1903+ machine |
| AC-2 real logon | Sign-out would end the verification session | Sign out/in with autostart enabled; check tray within 5 s, no UAC/console |
| AC-8 unplug/replug, sleep/resume | Physical power-cycle of the session; unit + TLA coverage only | Unplug/replug the adapter and sleep/resume with a window armed; confirm no duplicate timers and one missed-event apply |
| AC-11 / NFR-9 live 125/150% | Session is 96 DPI; changing it needs sign-out | Screenshots and hit-test at 125/150/200% |
| AC-7 native-variable hardware | No ThinkPad/ASUS/MSI device available | Set 55% and 85% on such a device and read the effective value |
| FR-4 slider live | Same reason: the reference Acer renders fixed radios | Same as above |
| FR-7 Dell/HP/Huawei/Xiaomi probes | No such hardware; framework is detection + read-only probe only | Enable the flag on a Dell/HP/Huawei/Xiaomi unit; confirm probe result, `EXPERIMENTAL` label and every write refused |
| AC-14 v1 *binary* upgrade | Only v1 config migration was exercised; the v1 installer artifact was not run in this pass | Install `ProjectEngage-v1.0-installer.exe`, then run the v2 installer and check service task/path migration |
| NFR-10 high contrast | Setting not toggled | Enable high contrast and re-capture the flyout |
| NFR-11 WMI access denied | Not induced | Run the service under a restricted WMI ACL / fault-injected build |
| Uninstaller reboot self-delete | The uninstaller ran from `dist`, so the install directory was fully removed and no pending-delete existed | Run `Uninstall.exe` from the install directory and check `PendingFileRenameOperations` / post-reboot absence |
| NFR-5 service memory | Measured 11.57 MB vs ≤ 10 MB — the bound is missed | Reduce loaded DLL footprint or raise the bound in the PRD; re-measure both |

## Defects found and fixed during M9

| Commit | Fix |
|---|---|
| `678976f` | F-05: a resume request at target < 100 no longer disables Acer care mode; schedule `NEXT` off-by-one (service epoch was now-based); log rotation for UI and service; deleted the unreferenced `config/default_config.json` |
| `8c61e11` | FR-4 capability fields (`supports_custom_limit`, `min/max/step`, `requested_limit`, `effective_limit`, `hardware_limit`), validation and clamping, no fabricated read-back |
| `a58622f` | FR-7 experimental framework: runtime flag, bounded probe with fallback, Dell/HP/Huawei/Xiaomi candidates, every write refused, `docs/vendor-matrix.md` |
| `cdc74a8` | UI: native-variable slider, Acer/Legion two fixed choices, experimental label, tray parity and the experimental toggle |
| `3c10dbe` | Opt-in paint timing log (`PROJECTENGAGE_PAINT_LOG=1`) |
| `ed7886c` | F-15: tray icon handle cached; no per-`TaskbarCreated` leak |
| `35c7765` | IPC connect race: clients that connected before `ConnectNamedPipe` were dropped with no reply (measured 3/5 lost); after the fix **50/50** sequential requests replied |
| `76dd5c9` | Schedule rearm after a manual override (skip the cancelled end); atomic service-log append (torn lines fixed) |
| `0a7e903` | Immediate rearm on `SetLimit` — the M9f6 defect where `NEXT` stayed on the cancelled end until its timer fired |

## PRD interpretation notes

The PRD contradicts itself in two places. The implemented behaviour follows the
requirements and acceptance criteria, not the contradicting prose:

1. **Acer / native-variable controls.** §4.3 and §4.7 describe a static cap on
   Acer (one-shot is the only route to 100) and 70/80/90 radios for
   native-variable controllers; FR-4.2, FR-4.5, §5.2 and AC-7 require two fixed
   choices on Acer and a 55/85-capable control on native-variable. Implemented
   per the latter: Acer renders `80% CEILING` / `100% TOP-UP` radios, and
   native-variable controllers render a slider (service grid 50–100 step 5).
2. **Window size.** §8's visual row says “360 × 360”; §4.2 and AC-17 specify
   412 × 584 (400 × 572 content + 3 px border + 6 px shadow). Implemented and
   verified at 412 × 584.

## Verification incidents / automation notes

- **M8e UI crash** was caused by cross-process `DTM_GETSYSTEMTIME`/`CB_GETLBTEXT`
  pointer messages (automation artifact, not a user flow).
- **Installer modal.** The installer shows a modal “Project Engage Installed”;
  unattended runs must dismiss it (elevated scripts sent `WM_COMMAND IDOK`).
  UAC prompts on the secure desktop expired when nobody clicked (error 1223);
  every privileged step recorded here was re-run with the prompt approved.
- **Pre-existing backup.** The `config.v1.bak.json` found on the machine
  contained a v2 document (historical artifact). The AC-10 test moved it aside
  and proved a fresh byte-equal v1 backup.
- **Stale service log.** `C:\ProgramData\ProjectEngage\service.log` contains
  `fake hardware failure` / `fake charging failure` / `fake drain stop failure`
  lines. These are **not** firmware errors: the strings exist in HEAD as the
  test fake controller (`crates/engage-service/src/hardware.rs`), and
  `log_hardware_error` appends to the fixed ProgramData path, so every
  `cargo test --workspace` run adds them (timestamps 13:02:26/13:02:47 match the
  run made for this record). Running the test suite therefore pollutes the live
  service log and any diagnostics export taken afterwards.
- **Launch sampler correction.** The first AC-1 sampler counted host processes
  (`conhost`/`cmd` started at 06:06–09:54 by the tooling) as “noise”. The
  authoritative check is the process-tree walk of the UI PID: 0 descendants.
  The `?` seen in some captured titles is a child-pwsh code-page artifact; the
  in-process title contains U+2014.
- **Harness notes (tools only).** `FindWindowW` needs `[NullString]::Value` in
  PowerShell; `Start-Process -Wait` followed the installer-spawned UI instead of
  the installer; the first paint sweep moved 0 px because nested `INPUT` field
  writes do not propagate (rebuilt in C# and repeated); the control-ID map in
  the M9e brief was shifted vs the installed binary (measured map:
  1002/1003 radios, 1004 one-shot, 1005 autostart, 1006 `REPAIR`, 1007
  `SET SCHEDULE`, 1008 slider).

## Evidence paths

Automation logs:

- `%TEMP%\engage-m9f1.log` (install/hash baseline, probe smoke, 50× IPC)
- `%TEMP%\engage-m9f2.log` (AC-1/3/8/9/17, NFR-1/4/5)
- `%TEMP%\engage-m9f3.log` (paint timing, keyboard, focus ring)
- `%TEMP%\engage-m9f4a.log` + `-elevated.log` (AC-4 stop, AC-6 repair)
- `%TEMP%\engage-m9f4b.log` + `-elevated.log` (crash recovery, AC-10, FR-7 gate)
- `%TEMP%\engage-m9f5.log` + `-elevated.log` (uninstall/reinstall, hashes)
- `%TEMP%\engage-m9f6.log` (AC-8 start/end, override defect), `engage-m9f6b.log` (override rearm after `0a7e903`)
- `%TEMP%\engage-m9-doc-tests.log` (245-test re-run for this record)

Screenshots:

- `%TEMP%\engage-v2-final-100.png` (412 × 584, final flyout)
- `%TEMP%\engage-focus-ring.png` (focus ring)
- `%TEMP%\m9f6\ui-schedule-on.png`, `%TEMP%\m9f6\ui-schedule-off.png`

Diagnostics and TLC:

- `%USERPROFILE%\Documents\ProjectEngage\diagnostics-20261213-103053.txt`
  (3,725 B; the service-log section predates the `76dd5c9` atomic-append fix and
  shows torn lines — export again before using it for support)
- `%TEMP%\tlc-m9-hw`, `%TEMP%\tlc-m9-sched` (state stores, 12:51 runs);
  `%TEMP%\tlc-doc-hw`, `%TEMP%\tlc-doc-sched` (13:03 re-run for this record)

Installed binaries: `C:\Program Files\ProjectEngage\` — `ProjectEngage.exe`
(402,432 B, `75F84B5C…`), `engage-service.exe` (379,904 B, `AA036F49…`),
`Uninstall.exe` (235,520 B, `B769EA8D…`).

---

# Project Engage 2.1.0 — Telemetry and Theme Verification Record

Date: 2026-12-27
Code: `9e3d513` (`feature/v2.1.0-telemetry`, branched from `develop` @ `8617258`)
Reference: v2.1.0 telemetry PRD (AC-T1..AC-T13) and the approved FigCraft
handoff (Option B — Telemetry Strip, 412×612 at 96 DPI).

## Branch and commits

| Commit | Summary |
|---|---|
| `33c76b2` | feat(tools): add read-only telemetry verb to ipc probe |
| `0f41812` | feat(ipc): add optional charge and discharge battery rates |
| `4f88863` | feat(service): report optional telemetry rates and diagnostics sample |
| `c0aba13` | feat(ui): add neutral palette and Follow Windows theme preference |
| `1b4ff52` | feat(ui): add telemetry strip layout and view model |
| `92f121e` | feat(ui): add tray Power telemetry and Theme menu with diagnostics sample |
| `0979cf7` | chore(release): bump version to 2.1.0 |
| `9e3d513` | fix(tools): read full ipc-probe diagnostics reply |

## Artifacts (`dist`, built from `0979cf7`)

Built at `0979cf7`; `9e3d513` changes only `tools/ipc-probe.ps1`, so the
artifacts contain the same crate sources.

| File | Bytes | SHA256 |
|---|---:|---|
| `ProjectEngage.exe` | 411,136 | `2592D216A4166FAD910FADA2623ACF55D6E26E9BDC19389654724786FE5590A6` |
| `engage-service.exe` | 380,928 | `9ED74C08ADDD8BB483392825F9CD94BA61B651CD40651C7F4C59AFD69EF23DF0` |
| `Uninstall.exe` | 235,520 | `D55ABB74C52B34BED0D51B949EA036BC8722BECAB0830AE76F65592480C01C4A` |
| `ProjectEngage-Setup.exe` | 1,325,568 | `EE03C1B1C5A50151EDD92B2F6E9D7DA2D5A85BF3C1B79D4C29032CC69780FFB8` |

## Baseline and scope

The v2.0 AC matrix above remains the baseline for model and layout behavior.
v2.1.0 changes the flyout height 412×584 → 412×612 (telemetry strip) and
replaces the palette with the neutral/monochrome Light/Dark pair; the v2.0
AC-17 visual review is superseded by the v2.1.0 design (FigCraft handoff,
Option B — Telemetry Strip, 412×612 at 96 DPI). The schedule/executor protocol
is untouched since v2.0, so the TLC models and results above are unchanged.

## Static verification

- `cargo test --workspace` — **271 passed, 0 failed** (hal 30, ipc 32, service
  91, ui 116, uninstaller 2).
- Installer crate tests — **6 passed**.
- `cargo build --release` — zero warnings.
- TLC not changed (schedule/executor protocol untouched since v2.0).

## Clean uninstall and clean install

Elevated run; evidence `%TEMP%\engage-v2.1-clean-install.log`.

| Phase | Result | Measured evidence |
|---|---|---|
| Uninstall (installed 2.1.0) | PASS | exit 0; dialogs Yes / Yes (remove settings) / OK; after uninstall: service absent, `ProjectEngageServiceRepair` and legacy task absent, HKCU Run absent, ARP absent, `C:\ProgramData\ProjectEngage` absent, install dir only `Uninstall.exe` (pending delete at reboot) |
| Clean install (`ProjectEngage-Setup.exe`) | PASS | exit 0, modal dismissed; installed files hashes equal `dist`; service RUNNING; ARP `DisplayVersion` 2.1.0; HKCU Run `"C:\Program Files\ProjectEngage\ProjectEngage.exe"`; repair task present; ProgramData fresh with only `config.json` (327 B) and defaults (`config_version 2`, `active_limit 80`, `previous_limit 80`, `one_shot false`, `drain true`, schedule disabled with default times 1320/420, `experimental_vendors false`) |

The first attempt's uninstall was skipped because the v2.0 installed
`Uninstall.exe` had been removed at reboot (pending delete-at-reboot from an
older uninstall); no product action failed. The second run with the 2.1.0
uninstaller did the clean uninstall.

## Acceptance criteria (AC-T1..AC-T13)

| AC | Criterion (abridged) | Status | Measured evidence |
|---|---|---|---|
| AC-T1 | Charging from the charger: `POWER IN` equals `ChargeRate / 1000` within 0.1 W; `POWER OUT` shows the reported value | **PASS** | `one-shot on` → `charge_mw=16024` at 7 s → strip `POWER IN 16.0 W`, `POWER OUT 0.0 W`; second burst `charge_mw=25367` == WMI `BatteryStatus.ChargeRate 25367` → strip `POWER IN 25.4 W` (Δ0.033 W); `one-shot off` → `active_limit 80`, `one_shot false`, `POWER IN 0.0 W` |
| AC-T2 | On battery (unplugged, discharging): `POWER OUT` equals `DischargeRate / 1000` within 0.1 W; `POWER IN` shows the reported value | **NOT MEASURED** | No unplug / discharging run was performed; live measurements cover charging and holding only |
| AC-T3 | Plugged and holding at the limit: both cells show reported `0.0 W`, not `—` / `NOT REPORTED`; no claim of total computer consumption or adapter/AC-system wattage | **PASS** | Probe `charge_mw=0, discharge_mw=0, rate_mw=0, voltage_mv=16030`; strip `POWER IN 0.0 W`, `POWER OUT 0.0 W`; hero `HOLDING ABOVE LIMIT: 80%`, grid `POWER` = `AC CONNECTED`, `CHARGING` = `NO`; no adapter or AC-system wattage shown |
| AC-T4 | Missing-rate case: missing cell `—`, other shows its value; missing class/instance `POWER NOT REPORTED`; no fabricated `0.0 W` | **NOT MEASURED** (unit-tested only) | Unit tests cover missing-rate and both-missing paths; no missing-property battery was available for a live run |
| AC-T5 | Fresh install, tray untouched: opening the flyout shows the readout | **PASS** | Clean install defaults; first flyout open showed the strip (`POWER IN 0.0 W`, `POWER OUT 0.0 W`) with telemetry default ON and no tray `Power telemetry` toggle |
| AC-T6 | With the flyout closed, zero `GetTelemetry` requests and zero telemetry WMI reads; opening resumes; closing clears the readout | **NOT MEASURED** | `GetTelemetry` call count cannot be observed from outside the app; the code path is unchanged from v2.0 (sampling gated on `FLYOUT_OPEN && TELEMETRY_ENABLED`, cache cleared on close) |
| AC-T7 | Tray `Power telemetry` OFF hides the four strip text layers (28 px slot and 412×612 window kept) and stops `GetTelemetry`; ON resumes | **PASS** (visual toggle) | Tray 2009 OFF → four strip statics hidden (`vis=False`, text cleared), rect still 412×612, 28 px ruled slot kept; ON restores. Stopping `GetTelemetry` is not externally observable (same limit as AC-T6) |
| AC-T8 | Mixed versions: v2.1 UI with a v2.0 payload shows the legacy net line; a v2.0 UI still parses the v2.1 payload | **NOT MEASURED** (unit-tested only) | Mixed-version fallback is unit-tested only; no mixed install was exercised live |
| AC-T9 | `Save diagnostics` output contains the telemetry sample (or `not reported`), matching the probe | **PASS** | Tray save → `Documents\ProjectEngage\diagnostics-20261227-123303.txt` contains `Telemetry: IN 0.0 W  OUT 0.0 W  VOLT 16.03 V` and `App: 2.1.0  Service: 2.1.0`; probe `diagnostics` JSON has `diagnostics.telemetry` after D2 fix |
| AC-T10 | Visual review against the approved FigCraft design: F-T3/F-T4 fixed, no new controls, no clipping at 96/120/144/192 DPI, window 412×612, strip present in all telemetry states, no gauges/charts/emoji | **PASS** (96 DPI; D1 documented) | 412×612 at 96 DPI; title `Project Engage — HOLDING ABOVE LIMIT: 80%, battery 82%`; header `v2.1.0`; strip statics `POWER IN` (9,319,86,28), `0.0 W` (105,319,78,28), `POWER OUT` (193,319,102,28), `0.0 W` (305,319,94,28); Dark palette `#1F201E` 196,313 px, `#DCDAD2` 31,014, `#C2410C` 2,118, `#30312D` 2,671; Light `#F2F2EF` 201,394, `#141412` 30,394, `#DFDFD9` 2,671, `#C2410C` 2,118. Live review at 96 DPI only; 120/144/192 DPI and missing-rate states were not live. D1 below |
| AC-T11 | `cargo test --workspace` passes with new optional-mapping, formatting and theme mapping tests; release build zero warnings; installed hashes equal `dist` | **PASS** | 271 passed / 0 failed; installer crate 6 passed; `cargo build --release` zero warnings; clean-install hashes equal `dist`; TLC unchanged |
| AC-T12 | `Follow Windows` (default): `AppsUseLightTheme=0` opens dark; toggling the Windows app theme while running switches live; `1` is light | **PASS** | `AppsUseLightTheme` 0 → 1 + broadcast `WM_SETTINGCHANGE` (`ImmersiveColorSet`) → Light (`#F2F2EF`) in ~1.4 s; restored 0 + broadcast → Dark (`#1F201E`); default with 0 was dark |
| AC-T13 | Manual theme: tray `Dark` forces dark on light system, `Light` forces light on dark system, `Follow Windows` restores; survives UI restart; High Contrast overrides; text pairs pass AA | **PASS** (live switch + registry); **NOT MEASURED** (UI restart, live High Contrast) | Tray 2013 / 2014 / 2015 applied live to the open flyout with same PID/hwnd, rect stayed 412×612; `HKCU\Software\ProjectEngage\Theme` = `system` / `light` / `dark` (palettes above). UI-restart persistence, live High Contrast, and runtime contrast were not separately measured; AA contrast is documented in the handoff |

## Non-functional statements

- **No new poller; sampling only while the flyout is open.** The UI sampling
  rule is unchanged from v2.0: `FLYOUT_OPEN && TELEMETRY_ENABLED`, cache
  cleared on close. No service poller or background thread was added;
  `GetTelemetry` reuses the existing request path. The closed-flyout request
  count was not observable from outside (AC-T6).
- **`WM_PAINT` reads cached state only.** Theme and system preferences are read
  at startup and on theme changes; paint reads the cached view model and cached
  palette, with no IPC, file or registry I/O in paint.
- **No new dependency, service or config schema.** No crate dependency was
  added; the single existing `ProjectEngage` service is unchanged;
  `config.json` stays `config_version 2` with no new field; the theme
  preference is stored in `HKCU\Software\ProjectEngage\Theme`.
- **Process and privilege state.** One non-elevated UI process
  (`TokenElevation=0`), service `ProjectEngage` Running/Automatic, 0 child
  processes over 4 s sampling, single-instance behavior unchanged.
- **TLC.** Not changed; the schedule/executor protocol is untouched since v2.0.
- Timing, CPU and memory NFR numbers were not re-measured in this pass; the
  v2.0 NFR table above remains the baseline.

## Deviations and informational notes

- **D1 — documented visual deviation (Dark theme controls).** In Dark theme the
  two radios and two checkboxes (and schedule-dialog checkboxes) still render as
  Windows' light classic widgets (white `#FFFFFF` well, gray border, black
  tick) instead of the handoff's paper-well/ink-tick tokens; everything else
  matches the tokens. The `uxtheme` dark-mode opt-in (`SetPreferredAppMode` /
  `AllowDarkModeForWindow` + manifest common-controls v6) was attempted: without
  v6 controls stay light; with v6 the dark controls work but radio labels
  degrade to black-on-dark (contrast regression) and the system accent dot is
  used. The experiment was reverted; no code was kept. A fix would need
  custom-drawn controls or a different approved token mapping.
- **D2 — fixed (`9e3d513`).** `tools/ipc-probe.ps1 diagnostics` truncated
  replies at 1024 chars; fixed with a 65,536-byte reader buffer. `diagnostics`
  now returns the full 1,738-byte valid JSON with `diagnostics.telemetry`.
- **Informational.** WMI `ChargeRate` is bursty (0 ↔ 16–25 W); the strip
  follows the reported value. The `DIAGNOSTICS SAVED:` info line persists across
  flyout close/reopen (cosmetic, v2.0 behaviour).

## Evidence paths

- Live verification log: `%TEMP%\engage-m5v21.log`
- Live screenshots: `%TEMP%\engage-v2.1\`
- Clean uninstall / clean install log: `%TEMP%\engage-v2.1-clean-install.log`
- Diagnostics export:
  `%USERPROFILE%\Documents\ProjectEngage\diagnostics-20261227-123303.txt`
- FigCraft handoff:
  `C:\Users\Adyatma Ruliff B\Documents\Archive\D\Design\project-engage-v2.1.0-telemetry\handoff\handoff.md`
