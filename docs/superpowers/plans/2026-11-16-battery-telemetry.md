# Battery Telemetry Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Optional live charge/discharge current readout in the dashboard flyout, sampled only while the flyout is open and the toggle is ON.

**Architecture:** Service (LocalSystem) reads `root\WMI` `BatteryStatus` on demand via a new IPC request `GetTelemetry`; the UI asks for it once per second only while its toggle is ON and its window exists. Toggle OFF or flyout closed removes the Win32 timer, so no polling, no WMI, no CPU.

**Tech Stack:** Rust, `windows` 0.58 (WMI COM + Win32 GDI/timers), serde_json, existing `wmi_utils` COM helper.

**Spec:** design approved in conversation 2026-11-16 (no separate spec file).

## Global Constraints

- Windows x86_64 MSVC only. No new dependencies, no cross-platform abstraction.
- Product rule: **zero CPU polling unless telemetry is explicitly ON.** No background thread, no `loop { sleep() }`.
- Only `engage-service` talks to hardware WMI; the UI never touches WMI.
- Config schema (`AppConfig` in `engage-ipc`) is **not** touched by this feature.
- No git repository exists in this workspace: there are no commit steps. Each task ends with a build/run check instead.
- Style: match the surrounding code (GDI `draw_card`/`DrawTextW` helpers, `Vec<u16>` strings, `IpcResponse` struct literals).

## Review Focus

- WMI read fails or `BatteryStatus` is missing (non-ACPI battery, locked-down provider) → dashboard must still render, showing `--`, never a panic or blank window.
- `Voltage` reported as 0 → amps division must not produce `inf`/`NaN`; the readout shows `--`.
- Toggle ON, then close the flyout (Dismiss / tray icon / `DestroyWindow`) → timer must be killed; no `GetTelemetry` traffic afterwards. Reopening must not stack timers.
- Service unreachable (pipe down, embedded-engine fallback starting) → existing `send_ipc_request` error path must still paint the dashboard.
- Older/newer IPC payloads: an `IpcResponse` JSON without a `telemetry` key must still parse (`serde(default)`).

---

### Task 1: HAL — read battery charge/discharge rate and voltage

**Files:**
- Modify: `crates/engage-hal/src/wmi_utils.rs` (add inherent method after `connect_root_wmi`)
- Create: `crates/engage-hal/examples/test_telemetry.rs`

**Interfaces:**
- Consumes: `WmiConnection::connect_root_wmi() -> Result<WmiConnection, String>`, `self.services()` (both already exist).
- Produces: `WmiConnection::query_battery_status(&self) -> Result<(u32, u32, u32), String>` returning `(charge_mw, discharge_mw, voltage_mv)`.

- [ ] **Step 1: Add `query_battery_status` to `WmiConnection`**

Signature and details that are not free choices:

```rust
pub fn query_battery_status(&self) -> Result<(u32, u32, u32), String>
```

- `self.services.ExecQuery(&BSTR::from("WQL"), &BSTR::from("SELECT ChargeRate, DischargeRate, Voltage FROM BatteryStatus"), WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY, None)`; import `WBEM_FLAG_FORWARD_ONLY`, `WBEM_FLAG_RETURN_IMMEDIATELY` from `windows::Win32::System::Wmi`.
- `enumerator.Next(2000, &mut [None], &mut returned)` with `returned == 0` → `Err("BatteryStatus instance not found".to_string())`.
- Read each property with `obj.Get(&BSTR::from("ChargeRate"), 0, &mut var, std::ptr::null_mut(), std::ptr::null_mut())` then `u32::try_from(&var).unwrap_or(0)` (works for VT_I4 and VT_UI4). 2000 ms is the WMI timeout the call below uses.
- Missing property → treat as `0` (documented with one line: some batteries do not report rates).
- Do not cache the connection; the caller opens one per sample.

- [ ] **Step 2: Add the hardware check example**

`crates/engage-hal/examples/test_telemetry.rs`:

```rust
use engage_hal::wmi_utils::WmiConnection;

fn main() {
    let conn = WmiConnection::connect_root_wmi().expect("connect root\\WMI");
    let (charge_mw, discharge_mw, voltage_mv) = conn
        .query_battery_status()
        .expect("query BatteryStatus");
    println!(
        "charge={charge_mw} mW discharge={discharge_mw} mW voltage={voltage_mv} mV"
    );
}
```

- [ ] **Step 3: Verify against live hardware**

Run: `cargo run -p engage-hal --example test_telemetry`
Expected: one line with three integers; `voltage` matches `(Get-CimInstance -Namespace root\wmi -ClassName BatteryStatus).Voltage` (16xxx mV on this machine). Charge/discharge may both be `0` while the battery is full on AC.

- [ ] **Step 4: Verify the workspace still builds**

Run: `cargo check --workspace`
Expected: no errors.

---

### Task 2: IPC — telemetry types, request variant, conversion helpers

**Files:**
- Modify: `crates/engage-ipc/src/lib.rs` (types, `IpcRequest`, `IpcResponse`, `error()`, tests)

**Interfaces:**
- Produces:
  - `pub struct BatteryTelemetry { pub rate_mw: i32, pub voltage_mv: u32 }` (positive = charging, negative = discharging), `Copy`.
  - `BatteryTelemetry::amps(&self) -> Option<f64>` (mW/mV = A by definition; `None` when `voltage_mv == 0`).
  - `BatteryTelemetry::watts(&self) -> f64` (`rate_mw / 1000.0`).
  - `IpcRequest::GetTelemetry`.
  - `IpcResponse.telemetry: Option<BatteryTelemetry>` (with `#[serde(default)]`).

- [ ] **Step 1: Write the failing tests**

Add to `mod tests` in `crates/engage-ipc/src/lib.rs`:

```rust
#[test]
fn test_telemetry_conversions() {
    let t = BatteryTelemetry { rate_mw: 23600, voltage_mv: 16629 };
    assert!((t.watts() - 23.6).abs() < 0.001);
    assert!((t.amps().unwrap() - 1.419).abs() < 0.002);
    let discharging = BatteryTelemetry { rate_mw: -12000, voltage_mv: 15000 };
    assert!(discharging.amps().unwrap() < 0.0);
}

#[test]
fn test_telemetry_zero_voltage_has_no_amps() {
    let t = BatteryTelemetry { rate_mw: 5000, voltage_mv: 0 };
    assert_eq!(t.amps(), None);
    assert!((t.watts() - 5.0).abs() < 0.001);
}

#[test]
fn test_response_without_telemetry_key_parses() {
    let json = r#"{"success":true,"vendor":"ACER","model":"X","capability":"Y","active_limit":80,"previous_limit":80,"one_shot_active":false,"battery_percent":79,"is_plugged_in":true,"is_charging":false,"message":"OK"}"#;
    let res = IpcResponse::from_json_line(json).unwrap();
    assert_eq!(res.telemetry, None);
}

#[test]
fn test_get_telemetry_request_roundtrip() {
    let req = IpcRequest::GetTelemetry;
    assert_eq!(IpcRequest::from_json_line(&req.to_json_line().unwrap()).unwrap(), req);
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p engage-ipc`
Expected: FAIL — `BatteryTelemetry` not found / unknown variant.

- [ ] **Step 3: Implement the types**

- `BatteryTelemetry` struct with the derives listed in Interfaces; `amps()` uses `if self.voltage_mv == 0 { None } else { Some(self.rate_mw as f64 / self.voltage_mv as f64) }`.
- `IpcRequest::GetTelemetry` added to the enum (no payload).
- `IpcResponse` gains `#[serde(default)] pub telemetry: Option<BatteryTelemetry>`; add `telemetry: None` to `IpcResponse::error` and to the existing `test_ipc_response_roundtrip` literal, and give that literal `telemetry: Some(BatteryTelemetry { rate_mw: -12000, voltage_mv: 16629 })` so the roundtrip covers it.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p engage-ipc`
Expected: all tests PASS, including the pre-existing ones.

---

### Task 3: Service — dispatch `GetTelemetry`

**Files:**
- Modify: `crates/engage-service/src/ipc_server.rs` (`dispatch_request` match, plus `telemetry: None` in the three existing response literals)

**Interfaces:**
- Consumes: `engage_hal::wmi_utils::WmiConnection::query_battery_status()`, `engage_ipc::{BatteryTelemetry, IpcRequest::GetTelemetry}`.
- Produces: `IpcResponse` with `telemetry: Option<BatteryTelemetry>` populated only for `GetTelemetry`.

- [ ] **Step 1: Add the match arm**

```rust
IpcRequest::GetTelemetry => {
    let telemetry = engage_hal::wmi_utils::WmiConnection::connect_root_wmi()
        .and_then(|c| c.query_battery_status())
        .ok()
        .map(|(charge_mw, discharge_mw, voltage_mv)| BatteryTelemetry {
            rate_mw: charge_mw as i32 - discharge_mw as i32,
            voltage_mv,
        });
    IpcResponse { /* same fields as the GetStatus arm */ telemetry, message: "Telemetry OK".to_string() }
}
```

Failure of the WMI call must yield `telemetry: None` and `success: true` (the dashboard shows `--`; a failed sample is not an IPC error). Add `telemetry: None` to the `GetStatus`, `SetLimit`, `SetOneShotFull` arms.

- [ ] **Step 2: Build**

Run: `cargo check --workspace`
Expected: no errors, no unused-import warnings in `ipc_server.rs`.

---

### Task 4: UI — toggle pill, readout, and 1 s timer

**Files:**
- Modify: `crates/engage-ui/src/flyout.rs`

**Interfaces:**
- Consumes: `IpcRequest::GetTelemetry`, `IpcResponse.telemetry`, `BatteryTelemetry::{amps,watts}`.
- Produces: nothing other crates use.

- [ ] **Step 1: Add state, constants, imports**

- Imports: add `DT_RIGHT` to the `Gdi` list; add `KillTimer, SetTimer, WM_TIMER` to the `WindowsAndMessaging` list.
- `static TELEMETRY_ON: AtomicBool = AtomicBool::new(false);`
- `const HIT_TELEMETRY: i32 = 7;`
- `const TIMER_TELEMETRY: usize = 1;` (ms interval `1000` at the call site)
- Toggle pill rect: `RECT { left: 288, top: 62, right: 338, bottom: 84 }`.
- Readout rects (right-aligned, `DT_RIGHT`): line 1 `RECT { left: 150, top: 60, right: 284, bottom: 84 }` with `font_card_head`; line 2 `RECT { left: 150, top: 84, right: 284, bottom: 100 }` with `font_card_sub`.

- [ ] **Step 2: Render the block inside `render_dashboard`, right after the hero percentage text**

- Pill: `draw_card` with bg `COLOR_CYAN_BG`/`COLOR_VOID`, border `COLOR_CYAN`/`COLOR_BORDER`, radius 4; label `"ON"`/`"OFF"` in `font_label`, text colour `COLOR_CYAN`/`COLOR_TEXT_MUTED`, `DT_CENTER | DT_VCENTER | DT_SINGLELINE`.
- ON + `status.telemetry` is `Some(t)`:
  - `let rate = t.rate_mw;`
  - line 1 text: `format!("↑ {:.2} A", amps)` when `rate > 0`, `format!("↓ {:.2} A", amps.abs())` when `rate < 0`, `"0.00 A"` when `rate == 0`; when `t.amps()` is `None` the text is `"--"`. Colour `COLOR_CYAN` when `rate > 0`, `COLOR_AMBER` when `rate < 0`, `COLOR_TEXT_MUTED` when `rate == 0` or no amps.
  - line 2 text: `format!("{:.1} W", t.watts())`, colour `COLOR_TEXT_MUTED`.
- ON but `status.telemetry` is `None`: line 1 `"--"`, line 2 `"-- W"`, muted.
- OFF: line 1 `"TELEMETRY OFF"` in `font_card_sub`, colour `COLOR_TEXT_MUTED`, and line 2 is not drawn.

- [ ] **Step 3: Hit-test and click**

In `hit_test`, before the `HIT_CLOSE` top-right check, return `HIT_TELEMETRY` when `x >= 288 && x <= 338 && y >= 62 && y <= 84`.

In `WM_LBUTTONUP`, `HIT_TELEMETRY` arm:

```rust
let now_on = !TELEMETRY_ON.load(Ordering::SeqCst);
TELEMETRY_ON.store(now_on, Ordering::SeqCst);
if now_on {
    SetTimer(hwnd, TIMER_TELEMETRY, 1000, None);
} else {
    KillTimer(hwnd, TIMER_TELEMETRY);
}
let _ = InvalidateRect(hwnd, None, false);
```

The immediate `InvalidateRect` makes the first reading appear without waiting one second.

- [ ] **Step 4: Request telemetry only when enabled, and repaint on tick**

In `WM_PAINT`, replace the request line with:

```rust
let request = if TELEMETRY_ON.load(Ordering::SeqCst) { IpcRequest::GetTelemetry } else { IpcRequest::GetStatus };
let status = send_ipc_request(&request).unwrap_or_else(|_| IpcResponse::error("Offline"));
```

Add arms:

```rust
WM_TIMER => { let _ = InvalidateRect(hwnd, None, false); LRESULT(0) }
```

and in `WM_DESTROY`, before storing `0` in `FLYOUT_HWND`, call `KillTimer(hwnd, TIMER_TELEMETRY);` and leave `TELEMETRY_ON` as the user set it (the next flyout reopen restarts the timer only if it is ON — see next step).

- [ ] **Step 5: Restart the timer when the flyout is re-created with telemetry ON**

In `FlyoutWindow::show`, after `FLYOUT_HWND.store(...)` and `ShowWindow`, add: `if TELEMETRY_ON.load(Ordering::SeqCst) { SetTimer(hwnd, TIMER_TELEMETRY, 1000, None); }`. This is the only path that re-arms the timer, so timers never stack.

- [ ] **Step 6: Build**

Run: `cargo check --workspace && cargo build --release -p engage-ui -p engage-service`
Expected: success. Do not launch `ProjectEngage.exe`/`Uninstall.exe` from the build directory as part of verification.

- [ ] **Step 7: Manual verification by the user**

Ask the user to open the tray flyout: pill shows `OFF` and the right side of the hero card shows `TELEMETRY OFF`; clicking the pill shows `ON` and within one second an `A`/`W` reading; unplugging the charger flips the arrow to `↓` and the number changes every second; clicking `DISMISS` stops all traffic (verify the tray icon still works and the value freezes because the window is gone).

---

## Self-Review Notes

- Spec coverage: source/auth (Task 1), IPC (Task 2), service read (Task 3), toggle + 1 s sampling + layout + zero cost when closed (Task 4). Non-goals from the design (history, disk log, tooltip, persisted toggle) are deliberately absent.
- Known limit to document in code: Acer ECs may report `0` for both rates; the UI shows `0.00 A` rather than inventing a value. If this machine turns out to report 0 while discharging, the follow-up is the ACPI `IOCTL_BATTERY_QUERY_STATUS` path — not part of this plan.
