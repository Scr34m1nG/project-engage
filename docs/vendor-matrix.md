# Vendor Matrix (Appendix C)

Charge-limit support per laptop vendor, as of the M9c experimental vendor
framework pass. Tiers: `NativeVariableLimit` (EC accepts any percentage),
`FixedToggleWithHysteresis` (EC exposes a fixed ceiling or on/off toggle; the
service adds event-driven hysteresis), `Experimental` (detection + read-only
probe only — every hardware write is refused), `Simulated` (Mock fallback).

| Vendor | Tier | WMI namespace / class / method | Tested model | Status | Notes |
|--------|------|-------------------------------|--------------|--------|-------|
| Acer | FixedToggleWithHysteresis | `root\WMI` · `BatteryControl.SetBatteryHealthControl(uBatteryNo=1, uFunctionMask=1\|2, uFunctionStatus=0/1)` | Nitro AN515-45 | Supported — hardware-verified | Installed reference machine. Mask 1 = 80% charge-limit flag (Battery Care Mode); mask 2 = calibration cycle (drain to threshold). Effective limit caps at 80 below an explicit 100 target. |
| ASUS | NativeVariableLimit | `root\WMI` · `AsusAtkWmi_WMNB.DEVS(0x00120057, ctrl_param)` | None this pass | Supported — existing implementation, not re-verified this pass | Custom limits 50–100 step 5; 70/80/90/100 request bands map to DEVS params. No firmware read-back; effective limit is derived from the request. |
| MSI | NativeVariableLimit | `root\WMI` · `MSI_WMI.SetBatteryThreshold(Register=0xEF, Value=limit\|0x80)`; fallback `MSI_WMI.SetBatteryStopThreshold(Threshold)` | None this pass | Supported — existing implementation, not re-verified this pass | EC register 0xEF with bit 7 active (value = limit + 0x80). Custom limits 50–100 step 5. |
| Lenovo ThinkPad | NativeVariableLimit | `root\WMI` · `LENOVO_BATTERY.SetChargeThreshold(StopThreshold, StartThreshold)` | None this pass | Supported — existing implementation, not re-verified this pass | Start threshold = stop − 5. Custom limits 50–100 step 5. |
| Lenovo Legion / IdeaPad / LOQ | FixedToggleWithHysteresis | `root\WMI` · `Lenovo_VpcMethod.SetConservationMode(Enable)`; fallback `LENOVO_GAMEZONE_DATA.SetConservationMode(Data)` | None this pass | Supported — existing implementation, not re-verified this pass | Conservation mode is an 80% ceiling (effective limit 80 below an explicit 100); software hysteresis holds/resumes charging. |
| Dell | Experimental | `root\dcim\sysman\biosattributes` · `BIOSAttributeInterface` — `SELECT *` probe only; no charge-limit write method verified | None | Experimental — probe only, write path not verified, no test hardware | Detection matches manufacturer `dell` (case-insensitive). Probe succeeds only if the class is queryable; on success the controller reports tier `Experimental`. All writes return `experimental vendor: write path not verified`. |
| HP | Experimental | `root\wmi` · `HPBIOSSettingInterface` — `SELECT *` probe only; no charge-limit write method verified | None | Experimental — probe only, write path not verified, no test hardware | Detection matches `hp` / `hewlett` (case-insensitive). Same probe-only contract as Dell. |
| Huawei / Honor | Experimental | None — no documented charge-limit WMI interface | None | Experimental — detection only, no documented WMI interface | Detection matches `huawei` / `honor`. Probe returns `no documented charge-limit WMI interface`; detection falls back to Mock with model `<product> (Huawei: <reason>)` so diagnostics name the vendor. No class names invented. |
| Xiaomi / Redmi | Experimental | None — no documented charge-limit WMI interface | None | Experimental — detection only, no documented WMI interface | Detection matches `xiaomi` / `redmi`. Same contract as Huawei/Honor; Mock fallback model names `Xiaomi`. |

## How to read the experimental rows

- **No hardware claim.** Except Acer (the installed reference machine), no row
  in this matrix was hardware-verified in this pass. "Supported" rows for
  ASUS, MSI, and Lenovo mean the code path exists and is unchanged, not that
  it was re-tested on hardware here.
- **Gate.** Dell/HP/Huawei/Xiaomi detection runs only with
  `experimental_vendors: true` in `C:\ProgramData\ProjectEngage\config.json`
  (default `false`; config schema stays v2). The IPC command
  `SetExperimentalVendors` toggles and persists the flag at runtime — it does
  **not** re-detect or swap the controller (the executor owns the controller
  handle), so a **service restart is required** for the flag to take effect.
- **Bounded probe (FR-7.3).** Vendor probes are read-only WMI queries wrapped
  in `bounded_probe` with a 2 s timeout (`PROBE_TIMEOUT`). A hung, failing, or
  panicking probe falls back to `MockController` with model
  `"<product> (<Vendor>: <reason>)"` — startup never hangs (FR-2).
- **Code + probe only (FR-7.5).** Experimental controllers refuse every write
  (`apply_limit`, `set_charging_enabled`, drain start/stop) with
  `experimental vendor: write path not verified`. There are no unverified
  BIOS/EC writes. `supports_custom_limit()` is false and `read_limit()` is
  `None` for all four.
- **UI rendering.** The flyout renders an `Experimental` controller with chip
  and `CAPABILITY` `EXPERIMENTAL`, `LIMIT` `NOT ENFORCED`, the note
  `EXPERIMENTAL VENDOR — NOT VERIFIED`, hero `PROTECTION UNAVAILABLE`, and no
  limit control or one-shot. No new IPC field was added for it (M9d scope).
