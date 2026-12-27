//! Project Engage - Shared IPC Protocol and Data Structures

use serde::{Deserialize, Serialize};

/// Named Pipe address for Session 0 (Service) <-> Session 1 (UI) communication
pub const PIPE_NAME: &str = r"\\.\pipe\ProjectEngageIPC";

/// Default configuration path in ProgramData
pub const DEFAULT_CONFIG_PATH: &str = r"C:\ProgramData\ProjectEngage\config.json";

/// Allowed charging limit percentage thresholds
pub const VALID_LIMITS: [u8; 4] = [70, 80, 90, 100];

/// Fixed hold ceiling of ECs that only expose an 80% cap (e.g. Acer).
/// Draining below this point can never be held while AC stays attached,
/// so a drain cycle is only worth it for limits at or above it.
pub const EC_HOLD_CEILING_PCT: u8 = 80;

/// Battery must exceed the limit by this margin before a drain cycle is worth
/// its cost (+1 charge cycle, passes 100%), so 1% overshoot never triggers it.
pub const DRAIN_TRIGGER_MARGIN_PCT: u8 = 2;

pub fn is_valid_limit(percent: u8) -> bool {
    VALID_LIMITS.contains(&percent)
}

/// Request commands sent from engage-ui to engage-service
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", content = "payload")]
pub enum IpcRequest {
    GetStatus,
    GetTelemetry,
    SetLimit { percent: u8 },
    SetOneShotFull { enabled: bool },
    GetHealth,
    GetDiagnostics,
    SetSchedule { config: ScheduleConfig },
    /// Q-10: runtime toggle of the experimental vendor gate. Persists the
    /// flag only; the controller is NOT re-detected or swapped at runtime
    /// (the executor owns the controller handle), so a service restart is
    /// required for the toggle to take effect.
    SetExperimentalVendors { enabled: bool },
}

impl IpcRequest {
    pub fn to_json_line(&self) -> Result<String, serde_json::Error> {
        let mut s = serde_json::to_string(self)?;
        s.push('\n');
        Ok(s)
    }

    pub fn from_json_line(line: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(line.trim())
    }
}

/// Live battery current sample. Positive rate = charging, negative = discharging.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct BatteryTelemetry {
    pub rate_mw: i32,
    pub voltage_mv: u32,
    #[serde(default)]
    pub charge_mw: Option<u32>,
    #[serde(default)]
    pub discharge_mw: Option<u32>,
}

impl BatteryTelemetry {
    /// Ampere = mW/mV. None when the battery reports no voltage.
    pub fn amps(&self) -> Option<f64> {
        if self.voltage_mv == 0 {
            None
        } else {
            Some(self.rate_mw as f64 / self.voltage_mv as f64)
        }
    }

    pub fn watts(&self) -> f64 {
        self.rate_mw as f64 / 1000.0
    }

    pub fn charge_watts(&self) -> Option<f64> {
        self.charge_mw.map(|mw| mw as f64 / 1000.0)
    }

    pub fn discharge_watts(&self) -> Option<f64> {
        self.discharge_mw.map(|mw| mw as f64 / 1000.0)
    }

    pub fn charge_amps(&self) -> Option<f64> {
        let watts = self.charge_watts()?;
        if self.voltage_mv == 0 {
            None
        } else {
            Some(watts / (self.voltage_mv as f64 / 1000.0))
        }
    }

    pub fn discharge_amps(&self) -> Option<f64> {
        let watts = self.discharge_watts()?;
        if self.voltage_mv == 0 {
            None
        } else {
            Some(watts / (self.voltage_mv as f64 / 1000.0))
        }
    }
}

/// Response sent from engage-service back to engage-ui
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct IpcResponse {
    pub success: bool,
    pub vendor: String,
    pub model: String,
    pub capability: String,
    pub active_limit: u8,
    pub previous_limit: u8,
    pub one_shot_active: bool,
    pub battery_percent: u8,
    pub is_plugged_in: bool,
    pub is_charging: bool,
    #[serde(default)]
    pub telemetry: Option<BatteryTelemetry>,
    pub message: String,
    #[serde(default)]
    pub service_version: String,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub last_apply_unix: u64,
    /// Cached battery health; `None` until the worker's first WMI sample.
    #[serde(default)]
    pub health: Option<BatteryHealth>,
    /// Present only on `GetDiagnostics` replies.
    #[serde(default)]
    pub diagnostics: Option<DiagnosticsSnapshot>,
    /// Daily schedule status; `None` only on error replies.
    #[serde(default)]
    pub schedule: Option<ScheduleStatus>,
    /// FR-4 custom threshold capability block. `active_limit` stays the
    /// requested limit for older clients; `requested_limit`/`effective_limit`
    /// expose the PRD 5.2 distinction, and `hardware_limit` is the firmware
    /// read-back (`None` when the hardware has none — never fabricated).
    #[serde(default)]
    pub supports_custom_limit: bool,
    #[serde(default = "default_min_limit")]
    pub min_limit: u8,
    #[serde(default = "default_max_limit")]
    pub max_limit: u8,
    #[serde(default = "default_step")]
    pub step: u8,
    #[serde(default)]
    pub requested_limit: u8,
    #[serde(default)]
    pub effective_limit: u8,
    #[serde(default)]
    pub hardware_limit: Option<u8>,
    /// Whether the experimental vendor gate is enabled in the saved config.
    /// `#[serde(default)]` keeps old payloads parsing as `false`.
    #[serde(default)]
    pub experimental_vendors: bool,
}

impl IpcResponse {
    pub fn to_json_line(&self) -> Result<String, serde_json::Error> {
        let mut s = serde_json::to_string(self)?;
        s.push('\n');
        Ok(s)
    }

    pub fn from_json_line(line: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(line.trim())
    }

    /// Reply for cases with no known state at all (bad JSON, poisoned mutex).
    /// Every state field is left empty rather than claiming a default limit.
    pub fn error(msg: impl Into<String>) -> Self {
        Self {
            success: false,
            vendor: String::new(),
            model: String::new(),
            capability: String::new(),
            active_limit: 0,
            previous_limit: 0,
            one_shot_active: false,
            battery_percent: 0,
            is_plugged_in: false,
            is_charging: false,
            telemetry: None,
            message: msg.into(),
            service_version: String::new(),
            last_error: None,
            last_apply_unix: 0,
            health: None,
            diagnostics: None,
            schedule: None,
            supports_custom_limit: false,
            min_limit: 70,
            max_limit: 90,
            step: 10,
            requested_limit: 0,
            effective_limit: 0,
            hardware_limit: None,
            experimental_vendors: false,
        }
    }
}

/// Daily charge schedule (PRD 5.3). Local minute precision; an overnight
/// window has `end_minutes < start_minutes`. `days_mask` bit 0 = Monday.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct ScheduleConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub start_minutes: u16,
    #[serde(default)]
    pub end_minutes: u16,
    #[serde(default = "default_schedule_target")]
    pub target_limit: u8,
    #[serde(default = "default_schedule_restore")]
    pub restore_limit: u8,
    #[serde(default = "default_days_mask")]
    pub days_mask: u8,
}

fn default_schedule_target() -> u8 {
    80
}

fn default_schedule_restore() -> u8 {
    100
}

fn default_days_mask() -> u8 {
    0x7F
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            start_minutes: 1320, // 22:00
            end_minutes: 420,    // 07:00
            target_limit: 80,
            restore_limit: 100,
            days_mask: 0x7F,
        }
    }
}

/// Schedule status for the UI: whether a window is live, when the next event
/// fires (unix seconds; 0 when the schedule is off), and the full saved
/// config so a settings dialog can prefill exactly what is stored.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct ScheduleStatus {
    pub enabled: bool,
    pub active: bool,
    pub target_limit: u8,
    pub next_event_unix: u64,
    /// The saved schedule itself. `#[serde(default)]` keeps old payloads
    /// (written before this field existed) parsing as the disabled default.
    #[serde(default)]
    pub config: ScheduleConfig,
}

/// Persistent user configuration stored on disk
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AppConfig {
    /// Config schema version. v1 files have no `config_version` key; they
    /// parse with this default and are migrated (backup + atomic rewrite).
    #[serde(default = "default_config_version")]
    pub config_version: u32,
    pub active_limit: u8,
    pub previous_limit: u8,
    pub one_shot_active: bool,
    /// Drain the battery back to the limit while AC stays attached.
    #[serde(default = "default_true")]
    pub drain_to_threshold: bool,
    /// Daily charge schedule (v2 schema; older v2 files parse with the
    /// disabled default).
    #[serde(default)]
    pub schedule: ScheduleConfig,
    /// FR-7 / Q-10: enable experimental vendor candidates (Dell, HP,
    /// Huawei/Honor, Xiaomi/Redmi). Code + read-only probe only — their
    /// write paths are not verified and every write is refused. Default off;
    /// a restart is required because the controller is detected at startup.
    #[serde(default)]
    pub experimental_vendors: bool,
}

/// Current config schema version (v2.0).
pub const CONFIG_VERSION: u32 = 2;

fn default_true() -> bool {
    true
}

fn default_config_version() -> u32 {
    CONFIG_VERSION
}

fn default_min_limit() -> u8 {
    70
}

fn default_max_limit() -> u8 {
    90
}

fn default_step() -> u8 {
    10
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            config_version: CONFIG_VERSION,
            active_limit: 80,
            previous_limit: 80,
            one_shot_active: false,
            drain_to_threshold: true,
            schedule: ScheduleConfig::default(),
            experimental_vendors: false,
        }
    }
}

/// Standard ACPI battery health read from WMI. Every field is optional: a
/// missing class or property is `None`, never an error and never fabricated.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct BatteryHealth {
    #[serde(default)]
    pub design_mwh: Option<u32>,
    #[serde(default)]
    pub full_mwh: Option<u32>,
    #[serde(default)]
    pub cycle_count: Option<u32>,
    /// full / design * 100, clamped 0-100; `None` when either is missing.
    #[serde(default)]
    pub health_pct: Option<u8>,
}

/// Structured diagnostics snapshot returned by `GetDiagnostics`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct DiagnosticsSnapshot {
    pub app_version: String,
    pub service_version: String,
    /// OS caption + build, e.g. "Microsoft Windows 11 Home ... (build 26300)".
    pub os: String,
    pub vendor: String,
    pub model: String,
    pub capability: String,
    /// Config serialized as JSON.
    pub config_json: String,
    /// Bounded protection event log (last 100).
    pub events: Vec<String>,
    /// Last lines of the service log (last 50).
    pub service_log: Vec<String>,
    #[serde(default)]
    pub telemetry: Option<BatteryTelemetry>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ipc_request_roundtrip() {
        let req = IpcRequest::SetLimit { percent: 80 };
        let json_line = req.to_json_line().unwrap();
        assert!(json_line.ends_with('\n'));
        let parsed = IpcRequest::from_json_line(&json_line).unwrap();
        assert_eq!(req, parsed);
    }

    #[test]
    fn test_ipc_response_roundtrip() {
        let res = IpcResponse {
            success: true,
            vendor: "ASUS".to_string(),
            model: "Zephyrus G14".to_string(),
            capability: "NativeVariableLimit".to_string(),
            active_limit: 80,
            previous_limit: 80,
            one_shot_active: false,
            battery_percent: 79,
            is_plugged_in: true,
            is_charging: false,
            telemetry: Some(BatteryTelemetry {
                rate_mw: -12000,
                voltage_mv: 16629,
                charge_mw: Some(0),
                discharge_mw: Some(12000),
            }),
            message: "OK".to_string(),
            service_version: "2.0.0".to_string(),
            last_error: None,
            last_apply_unix: 1_700_000_000,
            health: None,
            diagnostics: None,
            schedule: None,
            supports_custom_limit: false,
            min_limit: 70,
            max_limit: 90,
            step: 10,
            requested_limit: 80,
            effective_limit: 80,
            hardware_limit: None,
            experimental_vendors: false,
        };
        let json_line = res.to_json_line().unwrap();
        assert!(json_line.ends_with('\n'));
        let parsed = IpcResponse::from_json_line(&json_line).unwrap();
        assert_eq!(res, parsed);
    }

    #[test]
    fn test_response_without_capability_fields_parses_with_defaults() {
        // Old payload (v1 or pre-FR-4 v2): the capability block defaults.
        let json = r#"{"success":true,"vendor":"ACER","model":"X","capability":"Y","active_limit":80,"previous_limit":80,"one_shot_active":false,"battery_percent":79,"is_plugged_in":true,"is_charging":false,"message":"OK"}"#;
        let res = IpcResponse::from_json_line(json).unwrap();
        assert!(!res.supports_custom_limit);
        assert_eq!(res.min_limit, 70);
        assert_eq!(res.max_limit, 90);
        assert_eq!(res.step, 10);
        assert_eq!(res.requested_limit, 0);
        assert_eq!(res.effective_limit, 0);
        assert_eq!(res.hardware_limit, None);
    }

    #[test]
    fn test_response_without_health_fields_parses_with_defaults() {
        let json = r#"{"success":true,"vendor":"ACER","model":"X","capability":"Y","active_limit":80,"previous_limit":80,"one_shot_active":false,"battery_percent":79,"is_plugged_in":true,"is_charging":false,"message":"OK"}"#;
        let res = IpcResponse::from_json_line(json).unwrap();
        assert_eq!(res.telemetry, None);
        assert_eq!(res.service_version, "");
        assert_eq!(res.last_error, None);
        assert_eq!(res.last_apply_unix, 0);
        assert_eq!(res.health, None);
        assert_eq!(res.diagnostics, None);
    }

    #[test]
    fn test_battery_health_roundtrip() {
        let health = BatteryHealth {
            design_mwh: Some(50_000),
            full_mwh: Some(41_780),
            cycle_count: Some(12),
            health_pct: Some(83),
        };
        let json = serde_json::to_string(&health).unwrap();
        let parsed: BatteryHealth = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, health);
    }

    #[test]
    fn test_get_health_request_roundtrip() {
        let req = IpcRequest::GetHealth;
        assert_eq!(
            IpcRequest::from_json_line(&req.to_json_line().unwrap()).unwrap(),
            req
        );
    }

    #[test]
    fn test_get_diagnostics_request_roundtrip() {
        let req = IpcRequest::GetDiagnostics;
        assert_eq!(
            IpcRequest::from_json_line(&req.to_json_line().unwrap()).unwrap(),
            req
        );
    }

    #[test]
    fn test_diagnostics_snapshot_roundtrip() {
        let snap = DiagnosticsSnapshot {
            app_version: "2.0.0".to_string(),
            service_version: "2.0.0".to_string(),
            os: "Microsoft Windows 11 (build 26300)".to_string(),
            vendor: "Acer".to_string(),
            model: "Nitro AN515-45".to_string(),
            capability: "FixedToggleWithHysteresis".to_string(),
            config_json: r#"{"config_version":2}"#.to_string(),
            events: vec!["limit applied 80%".to_string()],
            service_log: vec!["[engage-service] Entering Win32 Event Loop".to_string()],
            telemetry: Some(BatteryTelemetry {
                rate_mw: 0,
                voltage_mv: 16034,
                charge_mw: Some(0),
                discharge_mw: Some(0),
            }),
        };
        let json = serde_json::to_string(&snap).unwrap();
        assert!(json.contains("\"telemetry\":{\"rate_mw\":0,\"voltage_mv\":16034,\"charge_mw\":0,\"discharge_mw\":0}"));
        let parsed: DiagnosticsSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, snap);
    }

    #[test]
    fn test_diagnostics_snapshot_without_telemetry_parses_none() {
        let json = r#"{"app_version":"2.0.0","service_version":"2.0.0","os":"Windows","vendor":"Acer","model":"Nitro","capability":"Fixed","config_json":"{}","events":[],"service_log":[]}"#;
        let snap: DiagnosticsSnapshot = serde_json::from_str(json).unwrap();
        assert_eq!(snap.telemetry, None);
    }

    #[test]
    fn test_v1_config_without_version_loads_as_version_2() {
        let v1_json = r#"{"active_limit":70,"previous_limit":70,"one_shot_active":false,"drain_to_threshold":true}"#;
        let cfg: AppConfig = serde_json::from_str(v1_json).unwrap();
        assert_eq!(cfg.config_version, CONFIG_VERSION);
        assert_eq!(cfg.active_limit, 70);
        assert_eq!(cfg.drain_to_threshold, true);
    }

    #[test]
    fn test_config_v2_roundtrip() {
        let cfg = AppConfig {
            config_version: CONFIG_VERSION,
            active_limit: 90,
            previous_limit: 80,
            one_shot_active: true,
            drain_to_threshold: false,
            schedule: ScheduleConfig::default(),
            experimental_vendors: false,
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let parsed: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, cfg);
    }

    #[test]
    fn test_telemetry_conversions() {
        let t = BatteryTelemetry {
            rate_mw: 23600,
            voltage_mv: 16629,
            charge_mw: Some(23600),
            discharge_mw: Some(0),
        };
        assert!((t.watts() - 23.6).abs() < 0.001);
        assert!((t.amps().unwrap() - 1.419).abs() < 0.002);
        assert!((t.charge_watts().unwrap() - 23.6).abs() < 0.001);
        assert_eq!(t.discharge_watts(), Some(0.0));
        assert!((t.charge_amps().unwrap() - 1.419).abs() < 0.002);
        assert_eq!(t.discharge_amps(), Some(0.0));
        let discharging = BatteryTelemetry {
            rate_mw: -12000,
            voltage_mv: 15000,
            charge_mw: None,
            discharge_mw: Some(12000),
        };
        assert!(discharging.amps().unwrap() < 0.0);
        assert_eq!(discharging.charge_watts(), None);
        assert_eq!(discharging.charge_amps(), None);
        assert!((discharging.discharge_watts().unwrap() - 12.0).abs() < 0.001);
        assert!((discharging.discharge_amps().unwrap() - 0.8).abs() < 0.001);
    }

    #[test]
    fn test_telemetry_zero_voltage_has_no_amps() {
        let t = BatteryTelemetry {
            rate_mw: 5000,
            voltage_mv: 0,
            charge_mw: Some(5000),
            discharge_mw: Some(0),
        };
        assert_eq!(t.amps(), None);
        assert_eq!(t.charge_amps(), None);
        assert_eq!(t.discharge_amps(), None);
        assert!((t.watts() - 5.0).abs() < 0.001);
        assert_eq!(t.charge_watts(), Some(5.0));
    }

    #[test]
    fn test_telemetry_optional_fields_absent_in_old_payload() {
        let json = r#"{"rate_mw":23600,"voltage_mv":16629}"#;
        let t: BatteryTelemetry = serde_json::from_str(json).unwrap();
        assert_eq!(t.rate_mw, 23600);
        assert_eq!(t.voltage_mv, 16629);
        assert_eq!(t.charge_mw, None);
        assert_eq!(t.discharge_mw, None);
        assert_eq!(t.charge_watts(), None);
        assert_eq!(t.discharge_watts(), None);
    }

    #[test]
    fn test_telemetry_reported_zero_stays_some_zero() {
        let json = r#"{"rate_mw":0,"voltage_mv":16034,"charge_mw":0,"discharge_mw":0}"#;
        let t: BatteryTelemetry = serde_json::from_str(json).unwrap();
        assert_eq!(t.charge_mw, Some(0));
        assert_eq!(t.discharge_mw, Some(0));
        assert_eq!(t.charge_watts(), Some(0.0));
        assert_eq!(t.discharge_watts(), Some(0.0));
    }

    #[test]
    fn test_telemetry_roundtrip_includes_optional_fields() {
        let t = BatteryTelemetry {
            rate_mw: 23000,
            voltage_mv: 16000,
            charge_mw: Some(23000),
            discharge_mw: None,
        };
        let json = serde_json::to_string(&t).unwrap();
        assert!(json.contains("\"charge_mw\":23000"));
        assert!(json.contains("\"discharge_mw\":null"));
        let parsed: BatteryTelemetry = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, t);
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
        assert_eq!(
            IpcRequest::from_json_line(&req.to_json_line().unwrap()).unwrap(),
            req
        );
    }

    #[test]
    fn test_error_response_claims_no_state() {
        let res = IpcResponse::error("boom");
        assert!(!res.success);
        assert_eq!(res.active_limit, 0);
        assert!(res.telemetry.is_none());
        assert_eq!(res.message, "boom");
        assert_eq!(res.service_version, "");
        assert_eq!(res.last_error, None);
        assert_eq!(res.last_apply_unix, 0);
        assert!(res.health.is_none());
        assert!(res.diagnostics.is_none());
        assert!(!res.supports_custom_limit);
        assert_eq!((res.min_limit, res.max_limit, res.step), (70, 90, 10));
        assert_eq!((res.requested_limit, res.effective_limit), (0, 0));
        assert_eq!(res.hardware_limit, None);
    }

    #[test]
    fn test_valid_limits() {
        assert!(is_valid_limit(70));
        assert!(is_valid_limit(80));
        assert!(is_valid_limit(90));
        assert!(is_valid_limit(100));
        assert!(!is_valid_limit(60));
        assert!(!is_valid_limit(85));
    }

    #[test]
    fn test_set_schedule_request_roundtrip() {
        let req = IpcRequest::SetSchedule {
            config: ScheduleConfig::default(),
        };
        assert_eq!(
            IpcRequest::from_json_line(&req.to_json_line().unwrap()).unwrap(),
            req
        );
    }

    #[test]
    fn test_schedule_config_defaults_disabled_overnight_22_07() {
        let c = ScheduleConfig::default();
        assert!(!c.enabled);
        assert_eq!(c.start_minutes, 1320);
        assert_eq!(c.end_minutes, 420);
        assert_eq!(c.target_limit, 80);
        assert_eq!(c.restore_limit, 100);
        assert_eq!(c.days_mask, 0x7F);
    }

    #[test]
    fn test_config_without_schedule_key_parses_with_default() {
        // v2 file written before the schedule existed (M4a/M4b).
        let json = r#"{"config_version":2,"active_limit":80,"previous_limit":80,"one_shot_active":false,"drain_to_threshold":true}"#;
        let cfg: AppConfig = serde_json::from_str(json).unwrap();
        assert!(!cfg.schedule.enabled);
        assert_eq!(cfg.schedule.start_minutes, 1320);
        assert_eq!(cfg.schedule.target_limit, 80);
    }

    #[test]
    fn test_response_schedule_status_none_by_default() {
        let res = IpcResponse::error("x");
        assert!(res.schedule.is_none());
    }

    #[test]
    fn test_schedule_status_roundtrip_includes_config() {
        let status = ScheduleStatus {
            enabled: true,
            active: false,
            target_limit: 80,
            next_event_unix: 1_700_000_000,
            config: ScheduleConfig {
                enabled: true,
                start_minutes: 1320,
                end_minutes: 420,
                target_limit: 80,
                restore_limit: 100,
                days_mask: 0x09,
            },
        };
        let json = serde_json::to_string(&status).unwrap();
        let parsed: ScheduleStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, status);
        assert_eq!(parsed.config.start_minutes, 1320);
        assert_eq!(parsed.config.end_minutes, 420);
        assert_eq!(parsed.config.days_mask, 0x09);
    }

    #[test]
    fn test_schedule_status_without_config_parses_with_default() {
        // Old payload written before the config was exposed.
        let json = r#"{"enabled":true,"active":false,"target_limit":80,"next_event_unix":1700000000}"#;
        let status: ScheduleStatus = serde_json::from_str(json).unwrap();
        assert!(status.enabled);
        assert!(!status.active);
        assert!(!status.config.enabled);
        assert_eq!(status.config.start_minutes, 1320);
        assert_eq!(status.config.end_minutes, 420);
        assert_eq!(status.config.target_limit, 80);
        assert_eq!(status.config.restore_limit, 100);
        assert_eq!(status.config.days_mask, 0x7F);
    }

    #[test]
    fn test_config_default_experimental_vendors_off() {
        assert!(!AppConfig::default().experimental_vendors);
    }

    #[test]
    fn test_config_experimental_vendors_roundtrip_when_present() {
        let mut cfg = AppConfig::default();
        cfg.experimental_vendors = true;
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(json.contains("\"experimental_vendors\":true"));
        let parsed: AppConfig = serde_json::from_str(&json).unwrap();
        assert!(parsed.experimental_vendors);
    }

    #[test]
    fn test_config_without_experimental_vendors_key_parses_false() {
        // v2 file written before the experimental flag existed.
        let json = r#"{"config_version":2,"active_limit":80,"previous_limit":80,"one_shot_active":false,"drain_to_threshold":true}"#;
        let cfg: AppConfig = serde_json::from_str(json).unwrap();
        assert!(!cfg.experimental_vendors);
    }

    #[test]
    fn test_response_without_experimental_vendors_parses_default_false() {
        // Old payload (written before the flag was added to IpcResponse).
        let json = r#"{"success":true,"vendor":"ACER","model":"X","capability":"Y","active_limit":80,"previous_limit":80,"one_shot_active":false,"battery_percent":79,"is_plugged_in":true,"is_charging":false,"message":"OK"}"#;
        let res = IpcResponse::from_json_line(json).unwrap();
        assert!(!res.experimental_vendors);
    }

    #[test]
    fn test_error_response_experimental_vendors_defaults_false() {
        assert!(!IpcResponse::error("boom").experimental_vendors);
    }

    #[test]
    fn test_set_experimental_vendors_request_roundtrip() {
        for enabled in [false, true] {
            let req = IpcRequest::SetExperimentalVendors { enabled };
            let json = req.to_json_line().unwrap();
            assert!(json.contains("\"type\":\"SetExperimentalVendors\""));
            let parsed = IpcRequest::from_json_line(&json).unwrap();
            assert_eq!(parsed, req);
        }
    }
}
