//! Pure flyout view model: `IpcResponse` plus cached UI state in, control
//! states out. No Win32 calls, so every copy and gating rule is testable.

use engage_ipc::{BatteryTelemetry, IpcResponse};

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

#[derive(Clone, Debug, PartialEq)]
pub struct ViewModel {
    pub percent_text: String,
    pub state_text: String,
    pub progress: u8,
    pub limit_kind: LimitKind,
    pub limit_text: String,
    pub limit_enabled: bool,
    pub checked_limit: Option<u8>,
    pub one_shot_visible: bool,
    pub one_shot_enabled: bool,
    pub one_shot_checked: bool,
    pub autostart_checked: bool,
    pub repair_visible: bool,
    pub info_text: String,
}

pub struct Input<'a> {
    pub status: Option<&'a IpcResponse>,
    pub autostart: bool,
    pub pending: bool,
    pub action_error: Option<&'a str>,
    pub telemetry: Option<BatteryTelemetry>,
    pub telemetry_enabled: bool,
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
    Some(format!("{amps:.2} A, {:.1} W", sample.watts()))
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

fn info_text(input: &Input) -> String {
    if input.pending {
        return "Applying...".to_string();
    }
    if let Some(error) = input.action_error {
        return error.to_string();
    }
    telemetry_line(input.telemetry_enabled, input.telemetry).unwrap_or_default()
}

pub fn build(input: &Input) -> ViewModel {
    let mut vm = ViewModel {
        percent_text: "--".to_string(),
        state_text: "Connecting to the service...".to_string(),
        progress: 0,
        limit_kind: LimitKind::Hidden,
        limit_text: String::new(),
        limit_enabled: false,
        checked_limit: None,
        one_shot_visible: false,
        one_shot_enabled: false,
        one_shot_checked: false,
        autostart_checked: input.autostart,
        repair_visible: false,
        info_text: info_text(input),
    };

    let Some(status) = input.status else {
        return vm;
    };

    vm.one_shot_checked = status.one_shot_active;

    if !status.success {
        vm.state_text = "Service offline. Limit not enforced.".to_string();
        vm.repair_visible = true;
        return vm;
    }

    vm.percent_text = format!("{}%", status.battery_percent);
    vm.progress = status.battery_percent.min(100);

    match limit_capability(&status.capability) {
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
            vm.limit_text = format!("Hardware caps at {FIXED_CEILING_PCT}%");
            vm.one_shot_visible = true;
            vm.one_shot_enabled = !input.pending;
        }
        LimitCapability::Unsupported => {
            let reason = if status.capability.is_empty() {
                "unknown"
            } else {
                status.capability.as_str()
            };
            vm.limit_kind = LimitKind::Static;
            vm.limit_text = format!("Limit not supported: {reason}");
            vm.state_text = "Protection unavailable.".to_string();
            return vm;
        }
    }

    let effective = effective_limit(status);

    vm.state_text = if status.one_shot_active {
        "One-shot to 100%.".to_string()
    } else if status.is_charging {
        format!("Charging to {effective}%.")
    } else if status.is_plugged_in {
        format!("Protected at {effective}%.")
    } else {
        format!("On battery. Limit {effective}%.")
    };

    vm
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACER_CAP: &str = FIXED_CAPABILITY;

    fn status(capability: &str) -> IpcResponse {
        IpcResponse {
            success: true,
            vendor: "Test".to_string(),
            model: "Test".to_string(),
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
        }
    }

    #[test]
    fn native_variable_protected() {
        let s = status(VARIABLE_CAPABILITY);
        let vm = build(&Input { status: Some(&s), autostart: true, ..Input::default() });
        assert_eq!(vm.percent_text, "78%");
        assert_eq!(vm.state_text, "Protected at 80%.");
        assert_eq!(vm.progress, 78);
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
    fn native_variable_charging() {
        let mut s = status(VARIABLE_CAPABILITY);
        s.is_charging = true;
        s.battery_percent = 42;
        let vm = build(&Input { status: Some(&s), ..Input::default() });
        assert_eq!(vm.state_text, "Charging to 80%.");
        assert_eq!(vm.percent_text, "42%");
        assert_eq!(vm.progress, 42);
    }

    #[test]
    fn native_variable_one_shot_uses_previous_limit() {
        let mut s = status(VARIABLE_CAPABILITY);
        s.one_shot_active = true;
        s.previous_limit = 70;
        s.active_limit = 100;
        let vm = build(&Input { status: Some(&s), ..Input::default() });
        assert_eq!(vm.state_text, "One-shot to 100%.");
        assert!(vm.one_shot_checked);
        assert_eq!(vm.checked_limit, Some(70));
    }

    #[test]
    fn fixed_toggle_acer_reports_hardware_cap_only() {
        let mut s = status(ACER_CAP);
        s.active_limit = 90;
        let vm = build(&Input { status: Some(&s), ..Input::default() });
        assert_eq!(vm.limit_kind, LimitKind::Static);
        assert_eq!(vm.limit_text, "Hardware caps at 80%");
        assert_eq!(vm.checked_limit, None);
        assert!(!vm.limit_enabled);
        assert_eq!(vm.state_text, "Protected at 80%.");
        assert!(vm.one_shot_visible && vm.one_shot_enabled);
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
    fn offline_disables_limit_and_one_shot_and_shows_repair() {
        let s = IpcResponse::error("Service offline");
        let vm = build(&Input { status: Some(&s), ..Input::default() });
        assert_eq!(vm.state_text, "Service offline. Limit not enforced.");
        assert_eq!(vm.percent_text, "--");
        assert_eq!(vm.progress, 0);
        assert_eq!(vm.limit_kind, LimitKind::Hidden);
        assert!(!vm.limit_enabled);
        assert!(!vm.one_shot_visible);
        assert!(vm.repair_visible);
        assert_eq!(vm.checked_limit, None);
    }

    #[test]
    fn autostart_stays_available_while_offline() {
        let s = IpcResponse::error("Service offline");
        let vm = build(&Input { status: Some(&s), autostart: true, ..Input::default() });
        assert!(vm.autostart_checked);
        assert!(vm.repair_visible);
    }

    #[test]
    fn unsupported_capability_reports_reason() {
        let s = status("Simulated");
        let vm = build(&Input { status: Some(&s), ..Input::default() });
        assert_eq!(vm.limit_kind, LimitKind::Static);
        assert_eq!(vm.limit_text, "Limit not supported: Simulated");
        assert_eq!(vm.state_text, "Protection unavailable.");
        assert!(!vm.one_shot_visible);
        assert!(!vm.repair_visible);
    }

    #[test]
    fn empty_capability_is_reported_as_unknown() {
        let s = status("");
        let vm = build(&Input { status: Some(&s), ..Input::default() });
        assert_eq!(vm.limit_text, "Limit not supported: unknown");
    }

    #[test]
    fn telemetry_line_formats_amps_and_watts() {
        let sample = BatteryTelemetry { rate_mw: 23_600, voltage_mv: 16_629 };
        assert_eq!(
            telemetry_line(true, Some(sample)).as_deref(),
            Some("1.42 A, 23.6 W")
        );
    }

    #[test]
    fn telemetry_line_missing_amps_is_hidden() {
        let no_voltage = BatteryTelemetry { rate_mw: 23_600, voltage_mv: 0 };
        assert_eq!(telemetry_line(true, Some(no_voltage)), None);
        assert_eq!(telemetry_line(true, None), None);
        assert_eq!(
            telemetry_line(false, Some(BatteryTelemetry { rate_mw: 1, voltage_mv: 1 })),
            None
        );
    }

    #[test]
    fn pending_shows_applying_and_disables_controls() {
        let s = status(VARIABLE_CAPABILITY);
        let vm = build(&Input { status: Some(&s), pending: true, ..Input::default() });
        assert_eq!(vm.info_text, "Applying...");
        assert!(!vm.limit_enabled);
        assert!(!vm.one_shot_enabled);
        assert!(!vm.autostart_checked);
    }

    #[test]
    fn action_error_is_shown_over_telemetry() {
        let sample = BatteryTelemetry { rate_mw: 23_600, voltage_mv: 16_629 };
        let vm = build(&Input {
            telemetry: Some(sample),
            telemetry_enabled: true,
            action_error: Some("Failed to set limit"),
            ..Input::default()
        });
        assert_eq!(vm.info_text, "Failed to set limit");
    }

    #[test]
    fn telemetry_line_is_used_when_nothing_else_is_pending() {
        let sample = BatteryTelemetry { rate_mw: 23_600, voltage_mv: 16_629 };
        let vm = build(&Input {
            telemetry: Some(sample),
            telemetry_enabled: true,
            ..Input::default()
        });
        assert_eq!(vm.info_text, "1.42 A, 23.6 W");
    }

    #[test]
    fn connecting_state_when_no_sample_yet() {
        let vm = build(&Input::default());
        assert_eq!(vm.state_text, "Connecting to the service...");
        assert_eq!(vm.limit_kind, LimitKind::Hidden);
        assert!(!vm.repair_visible);
    }
}
