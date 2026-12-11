//! Pure flyout view model: `IpcResponse` plus cached UI state in, datasheet
//! fields and control states out. No Win32 calls, so every copy, field, and
//! gating rule is testable.

use engage_ipc::{BatteryHealth, BatteryTelemetry, IpcResponse};

pub const VARIABLE_CAPABILITY: &str = "NativeVariableLimit";
pub const FIXED_CAPABILITY: &str = "FixedToggleWithHysteresis";
pub const FIXED_CEILING_PCT: u8 = 80;
pub const RADIO_LIMITS: [u8; 3] = [70, 80, 90];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitCapability {
    Variable,
    Fixed,
    Unsupported,
}

pub fn limit_capability(capability: &str) -> LimitCapability {
    match capability {
        VARIABLE_CAPABILITY => LimitCapability::Variable,
        FIXED_CAPABILITY => LimitCapability::Fixed,
        _ => LimitCapability::Unsupported,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitKind {
    Radios,
    Static,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipTone {
    Protected,
    Charging,
    OneShot,
    OnBattery,
    Offline,
    Unsupported,
}

impl ChipTone {
    /// Yellow and gray chips take ink text; the rest take paper text.
    pub fn dark_text(self) -> bool {
        matches!(self, ChipTone::OnBattery | ChipTone::Unsupported)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataField {
    pub label: &'static str,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataRow {
    pub left: DataField,
    pub right: DataField,
}

pub const HEALTH_NOT_REPORTED: &str = "NOT REPORTED";
pub const HEALTH_MISSING: &str = "—";

/// Honest health strip values. Missing fields are never fabricated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HealthView {
    pub health: String,
    pub full: String,
    pub cycles: String,
    pub design: Option<String>,
}

fn watt_hours(mwh: u32) -> String {
    format!("{:.1} Wh", mwh as f64 / 1000.0)
}

pub fn health_view(health: Option<&BatteryHealth>) -> HealthView {
    let Some(value) = health else {
        return HealthView {
            health: HEALTH_NOT_REPORTED.to_string(),
            full: HEALTH_MISSING.to_string(),
            cycles: HEALTH_MISSING.to_string(),
            design: None,
        };
    };
    HealthView {
        health: value
            .health_pct
            .map(|pct| format!("{}%", pct.min(100)))
            .unwrap_or_else(|| HEALTH_NOT_REPORTED.to_string()),
        full: value
            .full_mwh
            .map(watt_hours)
            .unwrap_or_else(|| HEALTH_MISSING.to_string()),
        cycles: value
            .cycle_count
            .map(|count| count.to_string())
            .unwrap_or_else(|| HEALTH_MISSING.to_string()),
        design: value.design_mwh.map(watt_hours),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewModel {
    pub percent_text: String,
    /// `LIMIT 80%` under the hero percentage.
    pub limit_text: String,
    /// `PROTECTED AT 80%`.
    pub state_text: String,
    /// `AC CONNECTED / NOT CHARGING`.
    pub power_text: String,
    pub chip_text: String,
    pub chip_tone: ChipTone,
    pub version_text: String,
    pub rows: [DataRow; 4],
    pub health: HealthView,
    pub limit_kind: LimitKind,
    /// Static copy shown in the limit control row (fixed / unsupported).
    pub limit_note: String,
    pub limit_enabled: bool,
    pub checked_limit: Option<u8>,
    pub one_shot_visible: bool,
    pub one_shot_enabled: bool,
    pub one_shot_checked: bool,
    pub autostart_checked: bool,
    pub repair_visible: bool,
    pub info_text: String,
    pub window_title: String,
}

pub struct Input<'a> {
    pub status: Option<&'a IpcResponse>,
    pub autostart: bool,
    pub pending: bool,
    pub action_error: Option<&'a str>,
    pub telemetry: Option<BatteryTelemetry>,
    pub telemetry_enabled: bool,
    pub diagnostics_pending: bool,
    pub diagnostics_notice: Option<&'a str>,
    pub now_unix: u64,
}

impl Default for Input<'_> {
    fn default() -> Self {
        Self {
            status: None,
            autostart: false,
            pending: false,
            action_error: None,
            telemetry: None,
            telemetry_enabled: false,
            diagnostics_pending: false,
            diagnostics_notice: None,
            now_unix: 0,
        }
    }
}

/// `None` when the line has nothing honest to show: sampling is off, no
/// sample was received, or the battery reports no voltage (no amp value).
pub fn telemetry_line(enabled: bool, telemetry: Option<BatteryTelemetry>) -> Option<String> {
    if !enabled {
        return None;
    }
    let sample = telemetry?;
    let amps = sample.amps()?;
    Some(format!("{amps:.2} A / {:.1} W", sample.watts()))
}

/// Effective limit the hardware is actually holding. Fixed-toggle controllers
/// cap every non-100% target at their EC ceiling, so a legacy 70/90 config must
/// never be reported as applied.
pub fn effective_limit(status: &IpcResponse) -> u8 {
    if !status.one_shot_active && limit_capability(&status.capability) == LimitCapability::Fixed {
        FIXED_CEILING_PCT
    } else {
        status.active_limit
    }
}

pub fn version_text(service_version: &str) -> String {
    if service_version.trim().is_empty() {
        format!("v{}", env!("CARGO_PKG_VERSION"))
    } else {
        format!("v{}", service_version.trim())
    }
}

pub fn format_last_apply(last_apply_unix: u64, now_unix: u64) -> String {
    if last_apply_unix == 0 {
        return "NEVER".to_string();
    }
    let age = now_unix.saturating_sub(last_apply_unix);
    match age {
        0..=59 => "JUST NOW".to_string(),
        60..=3599 => format!("{}m AGO", age / 60),
        _ => format!("{}h AGO", age / 3600),
    }
}

fn info_text(input: &Input) -> String {
    if input.pending {
        return "APPLYING...".to_string();
    }
    if input.diagnostics_pending {
        return "SAVING DIAGNOSTICS...".to_string();
    }
    if let Some(error) = input.action_error {
        return error.to_string();
    }
    if let Some(notice) = input.diagnostics_notice {
        return notice.to_string();
    }
    telemetry_line(input.telemetry_enabled, input.telemetry).unwrap_or_default()
}

fn field(label: &'static str, value: impl Into<String>) -> DataField {
    DataField { label, value: value.into() }
}

fn row(
    left: (&'static str, impl Into<String>),
    right: (&'static str, impl Into<String>),
) -> DataRow {
    DataRow {
        left: field(left.0, left.1),
        right: field(right.0, right.1),
    }
}

fn placeholder_rows() -> [DataRow; 4] {
    [
        row(("POWER", "UNKNOWN"), ("CHARGING", "UNKNOWN")),
        row(("CONTROLLER", "UNKNOWN"), ("CAPABILITY", "UNKNOWN")),
        row(("LIMIT", "UNKNOWN"), ("ONE-SHOT", "OFF")),
        row(("LAST APPLY", "NEVER"), ("LAST ERROR", "NONE")),
    ]
}

fn controller_value(status: &IpcResponse) -> String {
    match (status.vendor.trim(), status.model.trim()) {
        ("", "") => "UNKNOWN".to_string(),
        ("", model) => model.to_string(),
        (vendor, "") => vendor.to_string(),
        (vendor, model) => format!("{vendor} / {model}"),
    }
}

fn capability_value(capability: &str) -> String {
    match limit_capability(capability) {
        LimitCapability::Variable => "NATIVE VARIABLE".to_string(),
        LimitCapability::Fixed => "FIXED TOGGLE".to_string(),
        LimitCapability::Unsupported => {
            if capability.trim().is_empty() {
                "UNKNOWN".to_string()
            } else {
                capability.trim().to_ascii_uppercase()
            }
        }
    }
}

fn limit_field(capability: LimitCapability, effective: u8, one_shot: bool) -> String {
    match capability {
        LimitCapability::Unsupported => "NOT SUPPORTED".to_string(),
        LimitCapability::Fixed if !one_shot => format!("{effective}% (HARDWARE CAP)"),
        _ => format!("{effective}%"),
    }
}

fn hero_power(plugged: bool, charging: bool) -> &'static str {
    if !plugged {
        "ON BATTERY"
    } else if charging {
        "AC CONNECTED / CHARGING"
    } else {
        "AC CONNECTED / NOT CHARGING"
    }
}

fn hero_state(capability: LimitCapability, effective: u8, status: &IpcResponse) -> String {
    if status.one_shot_active {
        return "ONE-SHOT TO 100%".to_string();
    }
    if capability == LimitCapability::Unsupported {
        return "PROTECTION UNAVAILABLE".to_string();
    }
    let above_limit = status.is_plugged_in && status.battery_percent > effective;
    if above_limit {
        return if status.is_charging {
            format!("CHARGING ABOVE LIMIT: {effective}%")
        } else {
            format!("HOLDING ABOVE LIMIT: {effective}%")
        };
    }
    if status.is_charging {
        format!("CHARGING TO {effective}%")
    } else if status.is_plugged_in {
        format!("PROTECTED AT {effective}%")
    } else {
        format!("ON BATTERY / LIMIT {effective}%")
    }
}

pub fn build(input: &Input) -> ViewModel {
    let mut vm = ViewModel {
        percent_text: "--".to_string(),
        limit_text: "LIMIT --".to_string(),
        state_text: "CONNECTING TO SERVICE".to_string(),
        power_text: "WAITING FOR SERVICE".to_string(),
        chip_text: "CONNECTING".to_string(),
        chip_tone: ChipTone::Unsupported,
        version_text: version_text(""),
        rows: placeholder_rows(),
        health: health_view(None),
        limit_kind: LimitKind::Hidden,
        limit_note: String::new(),
        limit_enabled: false,
        checked_limit: None,
        one_shot_visible: false,
        one_shot_enabled: false,
        one_shot_checked: false,
        autostart_checked: input.autostart,
        repair_visible: false,
        info_text: info_text(input),
        window_title: "Project Engage — CONNECTING".to_string(),
    };

    let Some(status) = input.status else {
        return vm;
    };

    vm.version_text = version_text(&status.service_version);
    vm.one_shot_checked = status.one_shot_active;
    vm.health = health_view(status.health.as_ref());

    if !status.success {
        vm.chip_text = "OFFLINE".to_string();
        vm.chip_tone = ChipTone::Offline;
        vm.state_text = "SERVICE OFFLINE / LIMIT NOT ENFORCED".to_string();
        vm.power_text = "NO SERVICE".to_string();
        vm.rows = [
            row(("POWER", "UNKNOWN"), ("CHARGING", "UNKNOWN")),
            row(("CONTROLLER", "UNKNOWN"), ("CAPABILITY", "UNKNOWN")),
            row(("LIMIT", "NOT ENFORCED"), ("ONE-SHOT", "OFF")),
            row(
                ("LAST APPLY", "NEVER"),
                ("LAST ERROR", status.message.clone()),
            ),
        ];
        vm.repair_visible = true;
        vm.window_title = "Project Engage — SERVICE OFFLINE".to_string();
        return vm;
    }

    let capability = limit_capability(&status.capability);
    let effective = effective_limit(status);
    let power = if status.is_plugged_in {
        "AC CONNECTED"
    } else {
        "ON BATTERY"
    };

    vm.percent_text = format!("{}%", status.battery_percent);
    vm.limit_text = match capability {
        LimitCapability::Unsupported => "LIMIT N/A".to_string(),
        _ => format!("LIMIT {effective}%"),
    };
    vm.state_text = hero_state(capability, effective, status);
    vm.power_text = hero_power(status.is_plugged_in, status.is_charging).to_string();

    let (tone, chip) = if status.one_shot_active {
        (ChipTone::OneShot, "ONE-SHOT")
    } else if status.is_plugged_in && status.battery_percent > effective {
        if status.is_charging {
            (ChipTone::OneShot, "ABOVE LIMIT")
        } else {
            (ChipTone::Protected, "HOLDING")
        }
    } else if status.is_charging {
        (ChipTone::Charging, "CHARGING")
    } else if status.is_plugged_in {
        (ChipTone::Protected, "PROTECTED")
    } else {
        (ChipTone::OnBattery, "ON BATTERY")
    };
    vm.chip_tone = tone;
    vm.chip_text = chip.to_string();

    vm.rows = [
        row(
            ("POWER", power),
            ("CHARGING", if status.is_charging { "YES" } else { "NO" }),
        ),
        row(
            ("CONTROLLER", controller_value(status)),
            ("CAPABILITY", capability_value(&status.capability)),
        ),
        row(
            ("LIMIT", limit_field(capability, effective, status.one_shot_active)),
            ("ONE-SHOT", if status.one_shot_active { "ON" } else { "OFF" }),
        ),
        row(
            ("LAST APPLY", format_last_apply(status.last_apply_unix, input.now_unix)),
            ("LAST ERROR", status.last_error.clone().unwrap_or_else(|| "NONE".to_string())),
        ),
    ];

    vm.window_title = format!(
        "Project Engage — {}, battery {}%",
        vm.state_text, status.battery_percent
    );

    match capability {
        LimitCapability::Variable => {
            vm.limit_kind = LimitKind::Radios;
            vm.limit_enabled = !input.pending;
            let selected = if status.one_shot_active {
                status.previous_limit
            } else {
                status.active_limit
            };
            vm.checked_limit = RADIO_LIMITS.contains(&selected).then_some(selected);
            vm.one_shot_visible = true;
            vm.one_shot_enabled = !input.pending;
        }
        LimitCapability::Fixed => {
            vm.limit_kind = LimitKind::Static;
            vm.limit_note = format!("HARDWARE CAP: {FIXED_CEILING_PCT}%");
            vm.one_shot_visible = true;
            vm.one_shot_enabled = !input.pending;
        }
        LimitCapability::Unsupported => {
            vm.limit_kind = LimitKind::Static;
            vm.limit_note = format!(
                "LIMIT NOT SUPPORTED: {}",
                capability_value(&status.capability)
            );
            vm.chip_tone = ChipTone::Unsupported;
            vm.chip_text = "UNSUPPORTED".to_string();
            vm.window_title = "Project Engage — PROTECTION UNAVAILABLE".to_string();
        }
    }

    vm
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(capability: &str) -> IpcResponse {
        IpcResponse {
            success: true,
            vendor: "Acer".to_string(),
            model: "Nitro AN515-45".to_string(),
            capability: capability.to_string(),
            active_limit: 80,
            previous_limit: 80,
            one_shot_active: false,
            battery_percent: 78,
            is_plugged_in: true,
            is_charging: false,
            telemetry: None,
            message: "OK".to_string(),
            service_version: "2.0.0".to_string(),
            last_error: None,
            last_apply_unix: 0,
            health: None,
            diagnostics: None,
            schedule: None,
        }
    }

    #[test]
    fn datasheet_online_variable() {
        let s = status(VARIABLE_CAPABILITY);
        let vm = build(&Input {
            status: Some(&s),
            autostart: true,
            now_unix: 1_000,
            ..Input::default()
        });

        assert_eq!(vm.chip_text, "PROTECTED");
        assert_eq!(vm.chip_tone, ChipTone::Protected);
        assert!(!vm.chip_tone.dark_text());
        assert_eq!(vm.percent_text, "78%");
        assert_eq!(vm.limit_text, "LIMIT 80%");
        assert_eq!(vm.state_text, "PROTECTED AT 80%");
        assert_eq!(vm.power_text, "AC CONNECTED / NOT CHARGING");
        assert_eq!(vm.version_text, "v2.0.0");
        assert_eq!(
            vm.window_title,
            "Project Engage — PROTECTED AT 80%, battery 78%"
        );

        assert_eq!(vm.rows[0].left.label, "POWER");
        assert_eq!(vm.rows[0].left.value, "AC CONNECTED");
        assert_eq!(vm.rows[0].right.label, "CHARGING");
        assert_eq!(vm.rows[0].right.value, "NO");
        assert_eq!(vm.rows[1].left.value, "Acer / Nitro AN515-45");
        assert_eq!(vm.rows[1].right.value, "NATIVE VARIABLE");
        assert_eq!(vm.rows[2].left.value, "80%");
        assert_eq!(vm.rows[2].right.value, "OFF");
        assert_eq!(vm.rows[3].left.value, "NEVER");
        assert_eq!(vm.rows[3].right.value, "NONE");

        assert_eq!(vm.limit_kind, LimitKind::Radios);
        assert_eq!(vm.checked_limit, Some(80));
        assert!(vm.limit_enabled);
        assert!(vm.one_shot_visible && vm.one_shot_enabled);
        assert!(!vm.one_shot_checked);
        assert!(vm.autostart_checked);
        assert!(!vm.repair_visible);
        assert_eq!(vm.info_text, "");
    }

    #[test]
    fn datasheet_charging() {
        let mut s = status(VARIABLE_CAPABILITY);
        s.is_charging = true;
        s.battery_percent = 42;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.chip_text, "CHARGING");
        assert_eq!(vm.chip_tone, ChipTone::Charging);
        assert_eq!(vm.state_text, "CHARGING TO 80%");
        assert_eq!(vm.power_text, "AC CONNECTED / CHARGING");
        assert_eq!(vm.rows[0].right.value, "YES");
        assert_eq!(vm.percent_text, "42%");
    }

    #[test]
    fn holding_above_limit_on_fixed_hardware() {
        let mut s = status(FIXED_CAPABILITY);
        s.battery_percent = 81;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.chip_text, "HOLDING");
        assert_eq!(vm.chip_tone, ChipTone::Protected);
        assert_eq!(vm.state_text, "HOLDING ABOVE LIMIT: 80%");
        assert!(vm.state_text.contains("80"));
        assert_eq!(vm.percent_text, "81%");
        assert_eq!(vm.rows[2].left.value, "80% (HARDWARE CAP)");
    }

    #[test]
    fn holding_above_limit_on_native_variable() {
        let mut s = status(VARIABLE_CAPABILITY);
        s.battery_percent = 91;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.chip_text, "HOLDING");
        assert_eq!(vm.chip_tone, ChipTone::Protected);
        assert_eq!(vm.state_text, "HOLDING ABOVE LIMIT: 80%");
        assert_eq!(vm.percent_text, "91%");
    }

    #[test]
    fn at_limit_is_protected_not_holding() {
        let mut s = status(FIXED_CAPABILITY);
        s.battery_percent = 80;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.chip_text, "PROTECTED");
        assert_eq!(vm.chip_tone, ChipTone::Protected);
        assert_eq!(vm.state_text, "PROTECTED AT 80%");
    }

    #[test]
    fn charging_above_limit_shows_above_limit() {
        let mut s = status(VARIABLE_CAPABILITY);
        s.battery_percent = 81;
        s.is_charging = true;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.chip_text, "ABOVE LIMIT");
        assert_eq!(vm.chip_tone, ChipTone::OneShot);
        assert_eq!(vm.state_text, "CHARGING ABOVE LIMIT: 80%");
    }

    #[test]
    fn one_shot_wins_over_above_limit() {
        let mut s = status(FIXED_CAPABILITY);
        s.one_shot_active = true;
        s.active_limit = 100;
        s.battery_percent = 81;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.chip_text, "ONE-SHOT");
        assert_eq!(vm.chip_tone, ChipTone::OneShot);
        assert_eq!(vm.state_text, "ONE-SHOT TO 100%");
    }

    #[test]
    fn datasheet_one_shot() {
        let mut s = status(VARIABLE_CAPABILITY);
        s.one_shot_active = true;
        s.previous_limit = 70;
        s.active_limit = 100;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.chip_text, "ONE-SHOT");
        assert_eq!(vm.chip_tone, ChipTone::OneShot);
        assert_eq!(vm.state_text, "ONE-SHOT TO 100%");
        assert_eq!(vm.limit_text, "LIMIT 100%");
        assert_eq!(vm.rows[2].left.value, "100%");
        assert_eq!(vm.rows[2].right.value, "ON");
        assert!(vm.one_shot_checked);
        assert_eq!(vm.checked_limit, Some(70));
    }

    #[test]
    fn datasheet_fixed_hardware_cap() {
        let mut s = status(FIXED_CAPABILITY);
        s.active_limit = 90;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.chip_text, "PROTECTED");
        assert_eq!(vm.limit_text, "LIMIT 80%");
        assert_eq!(vm.rows[1].right.value, "FIXED TOGGLE");
        assert_eq!(vm.rows[2].left.value, "80% (HARDWARE CAP)");
        assert_eq!(vm.state_text, "PROTECTED AT 80%");
        assert_eq!(vm.limit_kind, LimitKind::Static);
        assert_eq!(vm.limit_note, "HARDWARE CAP: 80%");
        assert_eq!(vm.checked_limit, None);
        assert!(vm.one_shot_visible);
    }

    #[test]
    fn datasheet_unsupported() {
        let s = status("Simulated");
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.chip_text, "UNSUPPORTED");
        assert_eq!(vm.chip_tone, ChipTone::Unsupported);
        assert!(vm.chip_tone.dark_text());
        assert_eq!(vm.rows[1].right.value, "SIMULATED");
        assert_eq!(vm.rows[2].left.value, "NOT SUPPORTED");
        assert_eq!(vm.limit_text, "LIMIT N/A");
        assert_eq!(vm.state_text, "PROTECTION UNAVAILABLE");
        assert_eq!(vm.limit_note, "LIMIT NOT SUPPORTED: SIMULATED");
        assert_eq!(vm.limit_kind, LimitKind::Static);
        assert!(!vm.one_shot_visible);
        assert!(!vm.repair_visible);
        assert_eq!(vm.window_title, "Project Engage — PROTECTION UNAVAILABLE");
    }

    #[test]
    fn datasheet_offline() {
        let s = IpcResponse::error("Service offline");
        let vm = build(&Input {
            status: Some(&s),
            autostart: true,
            ..Input::default()
        });

        assert_eq!(vm.chip_text, "OFFLINE");
        assert_eq!(vm.chip_tone, ChipTone::Offline);
        assert_eq!(vm.percent_text, "--");
        assert_eq!(vm.limit_text, "LIMIT --");
        assert_eq!(vm.state_text, "SERVICE OFFLINE / LIMIT NOT ENFORCED");
        assert_eq!(vm.power_text, "NO SERVICE");
        assert_eq!(vm.rows[0].left.value, "UNKNOWN");
        assert_eq!(vm.rows[2].left.value, "NOT ENFORCED");
        assert_eq!(vm.rows[3].right.value, "Service offline");
        assert_eq!(vm.limit_kind, LimitKind::Hidden);
        assert!(!vm.one_shot_visible);
        assert!(vm.repair_visible);
        assert!(vm.autostart_checked);
        assert_eq!(vm.version_text, "v2.0.0");
        assert_eq!(vm.window_title, "Project Engage — SERVICE OFFLINE");
    }

    #[test]
    fn health_all_fields() {
        let health = BatteryHealth {
            design_mwh: Some(51_200),
            full_mwh: Some(41_800),
            cycle_count: Some(412),
            health_pct: Some(92),
        };
        let view = health_view(Some(&health));
        assert_eq!(view.health, "92%");
        assert_eq!(view.full, "41.8 Wh");
        assert_eq!(view.cycles, "412");
        assert_eq!(view.design.as_deref(), Some("51.2 Wh"));
    }

    #[test]
    fn health_partial_full_and_cycles_only() {
        let health = BatteryHealth {
            design_mwh: None,
            full_mwh: Some(41_800),
            cycle_count: Some(0),
            health_pct: None,
        };
        let view = health_view(Some(&health));
        assert_eq!(view.health, "NOT REPORTED");
        assert_eq!(view.full, "41.8 Wh");
        assert_eq!(view.cycles, "0");
        assert_eq!(view.design, None);
    }

    #[test]
    fn health_all_none_is_not_fabricated() {
        let health = BatteryHealth {
            design_mwh: None,
            full_mwh: None,
            cycle_count: None,
            health_pct: None,
        };
        let view = health_view(Some(&health));
        assert_eq!(view.health, "NOT REPORTED");
        assert_eq!(view.full, "—");
        assert_eq!(view.cycles, "—");
        assert_eq!(view.design, None);
        assert_eq!(health_view(None), view);
    }

    #[test]
    fn health_pct_is_clamped() {
        let mut health = BatteryHealth {
            design_mwh: None,
            full_mwh: None,
            cycle_count: None,
            health_pct: Some(150),
        };
        assert_eq!(health_view(Some(&health)).health, "100%");
        health.health_pct = Some(0);
        assert_eq!(health_view(Some(&health)).health, "0%");
    }

    #[test]
    fn health_is_surfaced_in_the_view_model() {
        let mut s = status(FIXED_CAPABILITY);
        s.health = Some(BatteryHealth {
            design_mwh: None,
            full_mwh: Some(41_800),
            cycle_count: Some(0),
            health_pct: None,
        });
        let vm = build(&Input { status: Some(&s), ..Input::default() });
        assert_eq!(vm.health.health, "NOT REPORTED");
        assert_eq!(vm.health.full, "41.8 Wh");
        assert_eq!(vm.health.cycles, "0");
        assert_eq!(vm.health.design, None);
        assert_eq!(vm.rows.len(), 4);
    }

    #[test]
    fn diagnostics_notice_shows_in_the_info_line() {
        let s = status(VARIABLE_CAPABILITY);
        let vm = build(&Input {
            status: Some(&s),
            diagnostics_notice: Some("DIAGNOSTICS SAVED: C:\\Temp\\diagnostics.txt"),
            ..Input::default()
        });
        assert_eq!(vm.info_text, "DIAGNOSTICS SAVED: C:\\Temp\\diagnostics.txt");
    }

    #[test]
    fn diagnostics_pending_shows_saving() {
        let s = status(VARIABLE_CAPABILITY);
        let vm = build(&Input {
            status: Some(&s),
            diagnostics_pending: true,
            ..Input::default()
        });
        assert_eq!(vm.info_text, "SAVING DIAGNOSTICS...");
    }

    #[test]
    fn on_battery_chip_is_yellow() {
        let mut s = status(VARIABLE_CAPABILITY);
        s.is_plugged_in = false;
        s.battery_percent = 61;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.chip_text, "ON BATTERY");
        assert_eq!(vm.chip_tone, ChipTone::OnBattery);
        assert!(vm.chip_tone.dark_text());
        assert_eq!(vm.state_text, "ON BATTERY / LIMIT 80%");
        assert_eq!(vm.power_text, "ON BATTERY");
        assert_eq!(vm.rows[0].left.value, "ON BATTERY");
        assert_eq!(vm.rows[0].right.value, "NO");
    }

    #[test]
    fn last_apply_formatting() {
        assert_eq!(format_last_apply(0, 1_000), "NEVER");
        assert_eq!(format_last_apply(970, 1_000), "JUST NOW");
        assert_eq!(format_last_apply(880, 1_000), "2m AGO");
        assert_eq!(format_last_apply(2_700, 10_000), "2h AGO");
    }

    #[test]
    fn last_error_field_shows_service_error() {
        let mut s = status(VARIABLE_CAPABILITY);
        s.last_error = Some("WMI access denied".to_string());
        let vm = build(&Input { status: Some(&s), ..Input::default() });
        assert_eq!(vm.rows[3].right.label, "LAST ERROR");
        assert_eq!(vm.rows[3].right.value, "WMI access denied");

        s.last_error = None;
        let vm = build(&Input { status: Some(&s), ..Input::default() });
        assert_eq!(vm.rows[3].right.value, "NONE");
    }

    #[test]
    fn telemetry_info_line_uses_slash() {
        let sample = BatteryTelemetry { rate_mw: 23_600, voltage_mv: 16_629 };
        assert_eq!(
            telemetry_line(true, Some(sample)).as_deref(),
            Some("1.42 A / 23.6 W")
        );
        let no_voltage = BatteryTelemetry { rate_mw: 23_600, voltage_mv: 0 };
        assert_eq!(telemetry_line(true, Some(no_voltage)), None);
        assert_eq!(telemetry_line(true, None), None);
        assert_eq!(telemetry_line(false, Some(sample)), None);
    }

    #[test]
    fn telemetry_line_used_when_nothing_else_is_pending() {
        let sample = BatteryTelemetry { rate_mw: 23_600, voltage_mv: 16_629 };
        let vm = build(&Input {
            telemetry: Some(sample),
            telemetry_enabled: true,
            ..Input::default()
        });
        assert_eq!(vm.info_text, "1.42 A / 23.6 W");
    }

    #[test]
    fn pending_shows_applying_and_disables_controls() {
        let s = status(VARIABLE_CAPABILITY);
        let vm = build(&Input {
            status: Some(&s),
            pending: true,
            ..Input::default()
        });
        assert_eq!(vm.info_text, "APPLYING...");
        assert!(!vm.limit_enabled);
        assert!(!vm.one_shot_enabled);
    }

    #[test]
    fn action_error_is_shown() {
        let s = status(VARIABLE_CAPABILITY);
        let vm = build(&Input {
            status: Some(&s),
            action_error: Some("Failed to set limit"),
            ..Input::default()
        });
        assert_eq!(vm.info_text, "Failed to set limit");
    }

    #[test]
    fn effective_limit_accounts_for_fixed_capability() {
        let mut fixed = status(FIXED_CAPABILITY);
        fixed.active_limit = 90;
        assert_eq!(effective_limit(&fixed), 80);

        let mut fixed_one_shot = status(FIXED_CAPABILITY);
        fixed_one_shot.one_shot_active = true;
        fixed_one_shot.active_limit = 100;
        assert_eq!(effective_limit(&fixed_one_shot), 100);

        let mut variable = status(VARIABLE_CAPABILITY);
        variable.active_limit = 90;
        assert_eq!(effective_limit(&variable), 90);
    }

    #[test]
    fn connecting_state_when_no_sample_yet() {
        let vm = build(&Input::default());
        assert_eq!(vm.chip_text, "CONNECTING");
        assert_eq!(vm.chip_tone, ChipTone::Unsupported);
        assert_eq!(vm.state_text, "CONNECTING TO SERVICE");
        assert_eq!(vm.rows[0].left.value, "UNKNOWN");
        assert_eq!(vm.rows[3].left.value, "NEVER");
        assert_eq!(vm.limit_kind, LimitKind::Hidden);
        assert!(!vm.repair_visible);
        assert_eq!(vm.window_title, "Project Engage — CONNECTING");
    }
}
