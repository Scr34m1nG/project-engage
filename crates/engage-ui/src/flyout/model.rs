//! Pure flyout view model: `IpcResponse` plus cached UI state in, datasheet
//! fields and control states out. No Win32 calls, so every copy, field, and
//! gating rule is testable.

use engage_ipc::{BatteryHealth, BatteryTelemetry, IpcResponse, ScheduleConfig, ScheduleStatus};

pub const VARIABLE_CAPABILITY: &str = "NativeVariableLimit";
pub const FIXED_CAPABILITY: &str = "FixedToggleWithHysteresis";
pub const EXPERIMENTAL_CAPABILITY: &str = "Experimental";
pub const FIXED_CEILING_PCT: u8 = 80;
/// FR-4: a fixed-toggle controller has exactly two targets, the 80% care-mode
/// ceiling and an explicit full-charge top-up.
pub const FIXED_LIMITS: [u8; 2] = [80, 100];
pub const EXPERIMENTAL_NOTE: &str = "EXPERIMENTAL VENDOR — NOT VERIFIED";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitCapability {
    Variable,
    Fixed,
    Experimental,
    Unsupported,
}

pub fn limit_capability(capability: &str) -> LimitCapability {
    match capability {
        VARIABLE_CAPABILITY => LimitCapability::Variable,
        FIXED_CAPABILITY => LimitCapability::Fixed,
        EXPERIMENTAL_CAPABILITY => LimitCapability::Experimental,
        _ => LimitCapability::Unsupported,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitKind {
    Radios,
    Slider,
    Static,
    Hidden,
}

/// One step grid of the custom-threshold trackbar (FR-4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SliderRange {
    pub min: u8,
    pub max: u8,
    pub step: u8,
}

/// Grid an old service payload implies: the 70/80/90 presets in tens.
pub const FALLBACK_SLIDER: SliderRange = SliderRange { min: 70, max: 90, step: 10 };

impl SliderRange {
    /// The service-provided grid, or [`FALLBACK_SLIDER`] when the payload
    /// carries no usable range (old service sends zeros).
    pub fn from_status(status: &IpcResponse) -> Self {
        let candidate = Self {
            min: status.min_limit,
            max: status.max_limit,
            step: status.step,
        };
        if candidate.is_usable() {
            candidate
        } else {
            FALLBACK_SLIDER
        }
    }

    fn is_usable(self) -> bool {
        self.min > 0 && self.max > self.min && self.step > 0 && self.step <= self.max - self.min
    }

    /// Nearest grid boundary, clamped into `min..=max`.
    pub fn snap(self, percent: u8) -> u8 {
        snap_to_step(percent.clamp(self.min, self.max), self.min, self.step).min(self.max)
    }
}

/// Nearest `min + k * step` boundary (halves round up). Never clamps.
pub fn snap_to_step(value: u8, min: u8, step: u8) -> u8 {
    if step == 0 || value <= min {
        return value;
    }
    let offset = (value - min) as u16;
    let steps = (offset + step as u16 / 2) / step as u16;
    (min as u16 + steps * step as u16).min(u8::MAX as u16) as u8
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

pub const SCHEDULE_UNAVAILABLE: &str = "SCHEDULE UNAVAILABLE";
pub const ALL_DAYS_MASK: u8 = 0x7F;
pub const SCHEDULE_LIMITS: [u8; 4] = [70, 80, 90, 100];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleView {
    /// `SCHEDULE OFF` / `SCHEDULE ON` / `SCHEDULE ACTIVE` / `SCHEDULE UNAVAILABLE`.
    pub state_text: String,
    /// `TARGET 80% · NEXT 07:00` or the honest fallback.
    pub detail_text: String,
    pub available: bool,
}

/// Minutes after local midnight for a unix timestamp and UTC offset.
pub fn unix_to_minutes(unix: u64, offset_seconds: i32) -> u16 {
    let local = (unix as i64 + offset_seconds as i64).rem_euclid(86_400);
    ((local / 3_600) * 60 + (local % 3_600) / 60) as u16
}

/// `HH:MM` local clock from a unix timestamp.
pub fn format_clock(unix: u64, offset_seconds: i32) -> String {
    let minutes = unix_to_minutes(unix, offset_seconds);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// The status exposes only the target and the next event, not the window's
/// start/end/restore; the row shows exactly those two values, never fabricated
/// times.
pub fn schedule_view(schedule: Option<&ScheduleStatus>, offset_seconds: i32) -> ScheduleView {
    let Some(status) = schedule else {
        return ScheduleView {
            state_text: SCHEDULE_UNAVAILABLE.to_string(),
            detail_text: "SERVICE HAS NO SCHEDULE DATA".to_string(),
            available: false,
        };
    };
    if !status.enabled {
        return ScheduleView {
            state_text: "SCHEDULE OFF".to_string(),
            detail_text: "NO AUTO WINDOW".to_string(),
            available: true,
        };
    }
    let state_text = if status.active {
        "SCHEDULE ACTIVE"
    } else {
        "SCHEDULE ON"
    };
    let mut detail_text = format!("TARGET {}%", status.target_limit);
    if status.next_event_unix != 0 {
        detail_text.push_str(&format!(
            " · NEXT {}",
            format_clock(status.next_event_unix, offset_seconds)
        ));
    }
    ScheduleView {
        state_text: state_text.to_string(),
        detail_text,
        available: true,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduleDraft {
    pub enabled: bool,
    pub start_minutes: u16,
    pub end_minutes: u16,
    pub target_limit: u8,
    pub restore_limit: u8,
    pub days_mask: u8,
}

impl ScheduleDraft {
    pub fn from_config(config: ScheduleConfig) -> Self {
        Self {
            enabled: config.enabled,
            start_minutes: config.start_minutes,
            end_minutes: config.end_minutes,
            target_limit: config.target_limit,
            restore_limit: config.restore_limit,
            days_mask: config.days_mask,
        }
    }
}

/// Initial dialog draft: the saved config when the service reports one, the
/// disabled `ScheduleConfig::default()` otherwise (old service).
pub fn initial_schedule_draft(schedule: Option<&ScheduleStatus>) -> ScheduleDraft {
    match schedule {
        Some(status) => ScheduleDraft::from_config(status.config),
        None => ScheduleDraft::from_config(ScheduleConfig::default()),
    }
}

pub fn validate_schedule_draft(draft: &ScheduleDraft) -> Result<ScheduleConfig, String> {
    if draft.start_minutes > 1439 || draft.end_minutes > 1439 {
        return Err("INVALID TIME".to_string());
    }
    if !SCHEDULE_LIMITS.contains(&draft.target_limit)
        || !SCHEDULE_LIMITS.contains(&draft.restore_limit)
    {
        return Err("INVALID LIMIT".to_string());
    }
    if draft.days_mask == 0 || draft.days_mask & !ALL_DAYS_MASK != 0 {
        return Err("SELECT AT LEAST ONE DAY".to_string());
    }
    Ok(ScheduleConfig {
        enabled: draft.enabled,
        start_minutes: draft.start_minutes,
        end_minutes: draft.end_minutes,
        target_limit: draft.target_limit,
        restore_limit: draft.restore_limit,
        days_mask: draft.days_mask,
    })
}

/// Bit 0 = Monday ... bit 6 = Sunday.
pub fn days_mask_from_checks(checks: [bool; 7]) -> u8 {
    checks
        .iter()
        .enumerate()
        .fold(0, |mask, (i, on)| if *on { mask | (1 << i) } else { mask })
}

/// Bit 0 = Monday ... bit 6 = Sunday.
pub fn day_checks_from_mask(mask: u8) -> [bool; 7] {
    [0, 1, 2, 3, 4, 5, 6].map(|i| mask & (1 << i) != 0)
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
    pub schedule: ScheduleView,
    pub limit_kind: LimitKind,
    /// Caption of the limit row: the fixed legacy cap, the FR-4.4 snap /
    /// firmware note, or the experimental warning. Empty hides the row.
    pub limit_note: String,
    pub limit_enabled: bool,
    pub checked_limit: Option<u8>,
    pub slider_min: u8,
    pub slider_max: u8,
    pub slider_step: u8,
    pub slider_pos: u8,
    pub one_shot_visible: bool,
    pub one_shot_enabled: bool,
    pub one_shot_checked: bool,
    pub autostart_checked: bool,
    pub repair_visible: bool,
    pub info_text: String,
    pub telemetry: TelemetryStrip,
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
    pub local_offset_seconds: i32,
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
            telemetry_enabled: true,
            diagnostics_pending: false,
            diagnostics_notice: None,
            local_offset_seconds: 0,
            now_unix: 0,
        }
    }
}

pub const TELEMETRY_MISSING: &str = "—";
pub const POWER_NOT_REPORTED: &str = "NOT REPORTED";

/// Telemetry strip states derived from the cached sample and service version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TelemetryStrip {
    /// Telemetry OFF: all four strip text layers hidden, slot kept.
    Hidden,
    Normal { in_value: String, out_value: String },
    /// Both rates missing on a v2.1+ service.
    NotReported,
    /// v2.0 service: single `POWER` cell with the legacy net line.
    Legacy { value: String },
}

pub fn format_watts(watts: f64) -> String {
    format!("{:.1} W", watts)
}

fn legacy_net_line(sample: &BatteryTelemetry) -> Option<String> {
    let amps = sample.amps()?;
    Some(format!("{amps:.2} A / {:.1} W", sample.watts()))
}

/// Parses `major.minor` from a service version string; `None` when malformed.
pub fn service_minor_version(version: &str) -> Option<(u32, u32)> {
    let trimmed = version.trim();
    if trimmed.is_empty() {
        return None;
    }
    let trimmed = trimmed.strip_prefix('v').unwrap_or(trimmed);
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    for extra in parts {
        if extra.parse::<u32>().is_err() {
            return None;
        }
    }
    Some((major, minor))
}

/// Services older than 2.1 (or with an unparseable/empty version) lack the
/// optional IN/OUT rates and use the legacy net line.
pub fn is_legacy_service(version: &str) -> bool {
    match service_minor_version(version) {
        Some((major, minor)) => (major, minor) < (2, 1),
        None => true,
    }
}

pub fn telemetry_strip(
    status: Option<&IpcResponse>,
    enabled: bool,
    telemetry: Option<BatteryTelemetry>,
) -> TelemetryStrip {
    if !enabled {
        return TelemetryStrip::Hidden;
    }
    let Some(status) = status else {
        return TelemetryStrip::Normal {
            in_value: TELEMETRY_MISSING.to_string(),
            out_value: TELEMETRY_MISSING.to_string(),
        };
    };
    if !status.success {
        return TelemetryStrip::Normal {
            in_value: TELEMETRY_MISSING.to_string(),
            out_value: TELEMETRY_MISSING.to_string(),
        };
    }
    if is_legacy_service(&status.service_version) {
        return TelemetryStrip::Legacy {
            value: telemetry
                .as_ref()
                .and_then(legacy_net_line)
                .unwrap_or_else(|| TELEMETRY_MISSING.to_string()),
        };
    }
    let Some(sample) = telemetry else {
        return TelemetryStrip::Normal {
            in_value: TELEMETRY_MISSING.to_string(),
            out_value: TELEMETRY_MISSING.to_string(),
        };
    };
    match (sample.charge_watts(), sample.discharge_watts()) {
        (Some(charge), Some(discharge)) => TelemetryStrip::Normal {
            in_value: format_watts(charge),
            out_value: format_watts(discharge),
        },
        (Some(charge), None) => TelemetryStrip::Normal {
            in_value: format_watts(charge),
            out_value: TELEMETRY_MISSING.to_string(),
        },
        (None, Some(discharge)) => TelemetryStrip::Normal {
            in_value: TELEMETRY_MISSING.to_string(),
            out_value: format_watts(discharge),
        },
        (None, None) => TelemetryStrip::NotReported,
    }
}

/// Effective limit the hardware is actually holding. The service reports it
/// directly (PRD 5.2); old payloads without one fall back to the fixed-toggle
/// rule: an explicit 100 (schedule restore, legacy config) is full charge, any
/// lower target is capped at the 80% care-mode ceiling.
pub fn effective_limit(status: &IpcResponse) -> u8 {
    if status.effective_limit != 0 {
        return status.effective_limit;
    }
    if limit_capability(&status.capability) == LimitCapability::Fixed {
        if status.one_shot_active || status.active_limit >= 100 {
            100
        } else {
            FIXED_CEILING_PCT
        }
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
    String::new()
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
        LimitCapability::Experimental => "EXPERIMENTAL".to_string(),
        LimitCapability::Unsupported => {
            if capability.trim().is_empty() {
                "UNKNOWN".to_string()
            } else {
                capability.trim().to_ascii_uppercase()
            }
        }
    }
}

fn limit_field(capability: LimitCapability, effective: u8) -> String {
    match capability {
        LimitCapability::Unsupported => "NOT SUPPORTED".to_string(),
        LimitCapability::Experimental => "NOT ENFORCED".to_string(),
        LimitCapability::Fixed if effective >= 100 => format!("{effective}% (FULL CHARGE)"),
        LimitCapability::Fixed => format!("{effective}% (HARDWARE CAP)"),
        LimitCapability::Variable => format!("{effective}%"),
    }
}

/// FR-4.4: only statements the service actually reported. The firmware note
/// appears only for a real read-back, never as a claim about one.
fn variable_limit_note(status: &IpcResponse, requested: u8, effective: u8) -> String {
    let mut parts: Vec<String> = Vec::new();
    if requested != 0 && effective != 0 && requested != effective {
        parts.push(format!("HARDWARE SNAPS TO {effective}%"));
    }
    if let Some(reported) = status.hardware_limit {
        if reported != effective {
            parts.push(format!("FIRMWARE REPORTS {reported}%"));
        }
    }
    parts.join(" · ")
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
    if matches!(
        capability,
        LimitCapability::Unsupported | LimitCapability::Experimental
    ) {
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
        schedule: schedule_view(None, 0),
        limit_kind: LimitKind::Hidden,
        limit_note: String::new(),
        limit_enabled: false,
        checked_limit: None,
        slider_min: FALLBACK_SLIDER.min,
        slider_max: FALLBACK_SLIDER.max,
        slider_step: FALLBACK_SLIDER.step,
        slider_pos: FALLBACK_SLIDER.min,
        one_shot_visible: false,
        one_shot_enabled: false,
        one_shot_checked: false,
        autostart_checked: input.autostart,
        repair_visible: false,
        info_text: info_text(input),
        telemetry: telemetry_strip(input.status, input.telemetry_enabled, input.telemetry),
        window_title: "Project Engage — CONNECTING".to_string(),
    };

    let Some(status) = input.status else {
        return vm;
    };

    vm.version_text = version_text(&status.service_version);
    vm.one_shot_checked = status.one_shot_active;
    vm.health = health_view(status.health.as_ref());
    vm.schedule = schedule_view(status.schedule.as_ref(), input.local_offset_seconds);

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
        LimitCapability::Unsupported | LimitCapability::Experimental => "LIMIT N/A".to_string(),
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
            ("LIMIT", limit_field(capability, effective)),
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
            let range = SliderRange::from_status(status);
            let requested = if status.requested_limit != 0 {
                status.requested_limit
            } else {
                status.active_limit
            };
            vm.limit_kind = LimitKind::Slider;
            vm.slider_min = range.min;
            vm.slider_max = range.max;
            vm.slider_step = range.step;
            vm.slider_pos = range.snap(requested);
            vm.limit_note = variable_limit_note(status, requested, effective);
            vm.limit_enabled = !input.pending;
            vm.one_shot_visible = true;
            vm.one_shot_enabled = !input.pending;
        }
        LimitCapability::Fixed => {
            let checked = if status.one_shot_active || effective >= 100 {
                100
            } else {
                FIXED_CEILING_PCT
            };
            vm.limit_kind = LimitKind::Radios;
            vm.checked_limit = Some(checked);
            // No caption: the two radio labels and the grid's
            // `80% (HARDWARE CAP)` value carry the meaning, and the caption
            // band would sit on top of the radios.
            vm.limit_enabled = !input.pending;
            vm.one_shot_visible = true;
            vm.one_shot_enabled = !input.pending;
        }
        LimitCapability::Experimental => {
            vm.limit_kind = LimitKind::Static;
            vm.limit_note = EXPERIMENTAL_NOTE.to_string();
            vm.chip_tone = ChipTone::Unsupported;
            vm.chip_text = "EXPERIMENTAL".to_string();
            vm.window_title = "Project Engage — PROTECTION UNAVAILABLE".to_string();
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
            supports_custom_limit: false,
            min_limit: 70,
            max_limit: 90,
            step: 10,
            requested_limit: 80,
            effective_limit: 80,
            hardware_limit: None,
            experimental_vendors: false,
        }
    }

    fn new_service() -> IpcResponse {
        let mut s = status(VARIABLE_CAPABILITY);
        s.service_version = "2.1.0".to_string();
        s
    }

    /// Keeps the requested/effective pair coherent with the target under test.
    fn at(mut status: IpcResponse, requested: u8, effective: u8) -> IpcResponse {
        status.active_limit = requested;
        status.requested_limit = requested;
        status.effective_limit = effective;
        status
    }

    fn variable(min: u8, max: u8, step: u8, requested: u8, effective: u8) -> IpcResponse {
        let mut s = at(status(VARIABLE_CAPABILITY), requested, effective);
        s.supports_custom_limit = true;
        s.min_limit = min;
        s.max_limit = max;
        s.step = step;
        s
    }

    #[test]
    fn datasheet_online_variable() {
        let s = variable(50, 100, 5, 85, 80);
        let vm = build(&Input {
            status: Some(&s),
            autostart: true,
            now_unix: 1_000,
            ..Input::default()
        });

        assert_eq!(vm.chip_text, "PROTECTED");
        assert_eq!(vm.chip_tone, ChipTone::Protected);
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

        assert_eq!(vm.limit_kind, LimitKind::Slider);
        assert_eq!((vm.slider_min, vm.slider_max, vm.slider_step), (50, 100, 5));
        assert_eq!(vm.slider_pos, 85);
        assert_eq!(vm.limit_note, "HARDWARE SNAPS TO 80%");
        assert_eq!(vm.checked_limit, None);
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
        let mut s = variable(50, 100, 5, 100, 100);
        s.one_shot_active = true;
        s.previous_limit = 70;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.chip_text, "ONE-SHOT");
        assert_eq!(vm.chip_tone, ChipTone::OneShot);
        assert_eq!(vm.state_text, "ONE-SHOT TO 100%");
        assert_eq!(vm.limit_text, "LIMIT 100%");
        assert_eq!(vm.rows[2].left.value, "100%");
        assert_eq!(vm.rows[2].right.value, "ON");
        assert!(vm.one_shot_checked);
        assert_eq!(vm.limit_kind, LimitKind::Slider);
        assert_eq!(vm.slider_pos, 100);
        assert_eq!(vm.limit_note, "");
    }

    #[test]
    fn datasheet_fixed_hardware_cap() {
        let s = at(status(FIXED_CAPABILITY), 90, 80);
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.chip_text, "PROTECTED");
        assert_eq!(vm.limit_text, "LIMIT 80%");
        assert_eq!(vm.rows[1].right.value, "FIXED TOGGLE");
        assert_eq!(vm.rows[2].left.value, "80% (HARDWARE CAP)");
        assert_eq!(vm.state_text, "PROTECTED AT 80%");
        assert_eq!(vm.limit_kind, LimitKind::Radios);
        assert_eq!(vm.limit_note, "");
        assert_eq!(vm.checked_limit, Some(80));
        assert!(vm.limit_enabled);
        assert!(vm.one_shot_visible);
    }

    #[test]
    fn datasheet_unsupported() {
        let s = status("Simulated");
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.chip_text, "UNSUPPORTED");
        assert_eq!(vm.chip_tone, ChipTone::Unsupported);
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
        assert_eq!(vm.version_text, "v2.1.0");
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

    fn schedule_status(enabled: bool, active: bool, next_event_unix: u64) -> ScheduleStatus {
        ScheduleStatus {
            enabled,
            active,
            target_limit: 80,
            next_event_unix,
            config: ScheduleConfig::default(),
        }
    }

    #[test]
    fn schedule_off_when_disabled() {
        let status = schedule_status(false, false, 0);
        let view = schedule_view(Some(&status), 0);
        assert_eq!(view.state_text, "SCHEDULE OFF");
        assert_eq!(view.detail_text, "NO AUTO WINDOW");
        assert!(view.available);
    }

    #[test]
    fn schedule_on_shows_target_and_next_local_time() {
        let status = schedule_status(true, false, 1_000_000);
        let view = schedule_view(Some(&status), 0);
        assert_eq!(view.state_text, "SCHEDULE ON");
        assert_eq!(view.detail_text, "TARGET 80% · NEXT 13:46");
    }

    #[test]
    fn schedule_active_shows_next_event() {
        let status = schedule_status(true, true, 1_000_000);
        let view = schedule_view(Some(&status), 0);
        assert_eq!(view.state_text, "SCHEDULE ACTIVE");
        assert_eq!(view.detail_text, "TARGET 80% · NEXT 13:46");
    }

    #[test]
    fn schedule_unavailable_when_missing() {
        let view = schedule_view(None, 0);
        assert_eq!(view.state_text, "SCHEDULE UNAVAILABLE");
        assert!(!view.available);
    }

    #[test]
    fn next_event_uses_local_offset() {
        assert_eq!(format_clock(1_000_000, 0), "13:46");
        assert_eq!(format_clock(1_000_000, 3_600), "14:46");
        assert_eq!(format_clock(1_000_000, -7_200), "11:46");
        assert_eq!(unix_to_minutes(1_000_000, 3_600), 886);
    }

    #[test]
    fn next_event_epoch_renders_the_event_minute_local() {
        // The service reports a minute-aligned next-event epoch (local
        // midnight + 2117 min = next day 11:17). The UI must render 11:17
        // for any whole-hour offset — the M8e "NEXT 11:16" bug was a
        // service-side epoch drift, not a formatting bug.
        let base = 1_800_000_000 - (1_800_000_000 % 86_400); // midnight-aligned
        let epoch = base + 2117 * 60;
        assert_eq!(format_clock(epoch, 0), "11:17");
        assert_eq!(format_clock(epoch, 3_600), "12:17");
        assert_eq!(format_clock(epoch, -3_600), "10:17");
        // Sub-minute seconds never shift the rendered minute.
        assert_eq!(format_clock(epoch + 30, 0), "11:17");
    }

    #[test]
    fn validate_accepts_overnight_window() {
        let draft = ScheduleDraft {
            enabled: true,
            start_minutes: 1320,
            end_minutes: 420,
            target_limit: 80,
            restore_limit: 100,
            days_mask: 0x7F,
        };
        let config = validate_schedule_draft(&draft).expect("valid draft");
        assert!(config.enabled);
        assert_eq!(config.start_minutes, 1320);
        assert_eq!(config.end_minutes, 420);
        assert_eq!(config.target_limit, 80);
        assert_eq!(config.restore_limit, 100);
        assert_eq!(config.days_mask, 0x7F);
    }

    #[test]
    fn validate_rejects_out_of_range_times() {
        let draft = ScheduleDraft {
            enabled: true,
            start_minutes: 1440,
            end_minutes: 420,
            target_limit: 80,
            restore_limit: 100,
            days_mask: 0x7F,
        };
        assert_eq!(
            validate_schedule_draft(&draft),
            Err("INVALID TIME".to_string())
        );
    }

    #[test]
    fn validate_rejects_unknown_limit() {
        let draft = ScheduleDraft {
            enabled: true,
            start_minutes: 1320,
            end_minutes: 420,
            target_limit: 85,
            restore_limit: 100,
            days_mask: 0x7F,
        };
        assert_eq!(
            validate_schedule_draft(&draft),
            Err("INVALID LIMIT".to_string())
        );
    }

    #[test]
    fn validate_rejects_no_days() {
        let draft = ScheduleDraft {
            enabled: true,
            start_minutes: 1320,
            end_minutes: 420,
            target_limit: 80,
            restore_limit: 100,
            days_mask: 0,
        };
        assert_eq!(
            validate_schedule_draft(&draft),
            Err("SELECT AT LEAST ONE DAY".to_string())
        );
    }

    #[test]
    fn days_mask_tracks_day_checks() {
        assert_eq!(days_mask_from_checks([true; 7]), 0x7F);
        assert_eq!(
            days_mask_from_checks([true, false, false, false, false, false, false]),
            0x01
        );
        assert_eq!(days_mask_from_checks([false; 7]), 0);
    }

    #[test]
    fn draft_prefills_exact_saved_window() {
        let config = ScheduleConfig {
            enabled: true,
            start_minutes: 1350, // 22:30
            end_minutes: 375,    // 06:15
            target_limit: 90,
            restore_limit: 70,
            days_mask: 0x09, // Monday + Thursday
        };
        let draft = ScheduleDraft::from_config(config);
        assert!(draft.enabled);
        assert_eq!(draft.start_minutes, 1350);
        assert_eq!(draft.end_minutes, 375);
        assert_eq!(draft.target_limit, 90);
        assert_eq!(draft.restore_limit, 70);
        assert_eq!(draft.days_mask, 0x09);
        assert_eq!(
            day_checks_from_mask(draft.days_mask),
            [true, false, false, true, false, false, false]
        );
    }

    #[test]
    fn draft_prefills_every_day() {
        let config = ScheduleConfig {
            enabled: true,
            start_minutes: 1320,
            end_minutes: 420,
            target_limit: 80,
            restore_limit: 100,
            days_mask: ALL_DAYS_MASK,
        };
        let draft = ScheduleDraft::from_config(config);
        assert_eq!(draft.days_mask, ALL_DAYS_MASK);
        assert!(day_checks_from_mask(draft.days_mask).iter().all(|on| *on));
    }

    #[test]
    fn draft_prefills_disabled_fields() {
        let config = ScheduleConfig {
            enabled: false,
            start_minutes: 1350,
            end_minutes: 375,
            target_limit: 90,
            restore_limit: 70,
            days_mask: 0x09,
        };
        let draft = ScheduleDraft::from_config(config);
        assert!(!draft.enabled);
        assert_eq!(draft.start_minutes, 1350);
        assert_eq!(draft.end_minutes, 375);
        assert_eq!(draft.target_limit, 90);
        assert_eq!(draft.restore_limit, 70);
        assert_eq!(draft.days_mask, 0x09);
    }

    #[test]
    fn draft_config_roundtrip() {
        let draft = ScheduleDraft {
            enabled: true,
            start_minutes: 1350,
            end_minutes: 375,
            target_limit: 90,
            restore_limit: 70,
            days_mask: 0x09,
        };
        let config = validate_schedule_draft(&draft).expect("valid draft");
        assert_eq!(ScheduleDraft::from_config(config), draft);
    }

    #[test]
    fn initial_draft_uses_status_config() {
        let mut status = schedule_status(true, false, 0);
        status.config = ScheduleConfig {
            enabled: true,
            start_minutes: 1110, // 18:30
            end_minutes: 390,    // 06:30
            target_limit: 80,
            restore_limit: 90,
            days_mask: 0x41, // Monday + Sunday
        };
        let draft = initial_schedule_draft(Some(&status));
        assert!(draft.enabled);
        assert_eq!(draft.start_minutes, 1110);
        assert_eq!(draft.end_minutes, 390);
        assert_eq!(draft.target_limit, 80);
        assert_eq!(draft.restore_limit, 90);
        assert_eq!(draft.days_mask, 0x41);
    }

    #[test]
    fn initial_draft_defaults_when_schedule_missing() {
        let draft = initial_schedule_draft(None);
        assert!(!draft.enabled);
        assert_eq!(draft.start_minutes, 1320);
        assert_eq!(draft.end_minutes, 420);
        assert_eq!(draft.target_limit, 80);
        assert_eq!(draft.restore_limit, 100);
        assert_eq!(draft.days_mask, ALL_DAYS_MASK);
    }

    #[test]
    fn on_battery_chip_is_yellow() {
        let mut s = status(VARIABLE_CAPABILITY);
        s.is_plugged_in = false;
        s.battery_percent = 61;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.chip_text, "ON BATTERY");
        assert_eq!(vm.chip_tone, ChipTone::OnBattery);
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
    fn telemetry_strip_four_cells_format_watts() {
        let p = new_service();
        let sample = BatteryTelemetry {
            rate_mw: 45_000,
            voltage_mv: 16_034,
            charge_mw: Some(45_000),
            discharge_mw: Some(0),
        };
        assert_eq!(
            telemetry_strip(Some(&p), true, Some(sample)),
            TelemetryStrip::Normal {
                in_value: "45.0 W".to_string(),
                out_value: "0.0 W".to_string()
            }
        );

        let discharging = BatteryTelemetry {
            rate_mw: -12_000,
            voltage_mv: 0,
            charge_mw: Some(0),
            discharge_mw: Some(12_000),
        };
        assert_eq!(
            telemetry_strip(Some(&p), true, Some(discharging)),
            TelemetryStrip::Normal {
                in_value: "0.0 W".to_string(),
                out_value: "12.0 W".to_string()
            }
        );
    }

    #[test]
    fn telemetry_strip_one_rate_missing_is_dash() {
        let p = new_service();
        let no_charge = BatteryTelemetry {
            rate_mw: 0,
            voltage_mv: 16_034,
            charge_mw: None,
            discharge_mw: Some(0),
        };
        assert_eq!(
            telemetry_strip(Some(&p), true, Some(no_charge)),
            TelemetryStrip::Normal {
                in_value: "—".to_string(),
                out_value: "0.0 W".to_string()
            }
        );
        let no_discharge = BatteryTelemetry {
            rate_mw: 45_000,
            voltage_mv: 16_034,
            charge_mw: Some(45_000),
            discharge_mw: None,
        };
        assert_eq!(
            telemetry_strip(Some(&p), true, Some(no_discharge)),
            TelemetryStrip::Normal {
                in_value: "45.0 W".to_string(),
                out_value: "—".to_string()
            }
        );
    }

    #[test]
    fn telemetry_strip_both_rates_missing_is_not_reported() {
        let p = new_service();
        let missing_both = BatteryTelemetry {
            rate_mw: 0,
            voltage_mv: 16_034,
            charge_mw: None,
            discharge_mw: None,
        };
        assert_eq!(
            telemetry_strip(Some(&p), true, Some(missing_both)),
            TelemetryStrip::NotReported
        );
    }

    #[test]
    fn telemetry_strip_no_sample_or_offline_shows_dashes() {
        let p = new_service();
        assert_eq!(
            telemetry_strip(Some(&p), true, None),
            TelemetryStrip::Normal {
                in_value: "—".to_string(),
                out_value: "—".to_string()
            }
        );
        assert_eq!(
            telemetry_strip(None, true, None),
            TelemetryStrip::Normal {
                in_value: "—".to_string(),
                out_value: "—".to_string()
            }
        );
        let offline = IpcResponse::error("Service offline");
        let stale = BatteryTelemetry {
            rate_mw: 45_000,
            voltage_mv: 16_034,
            charge_mw: Some(45_000),
            discharge_mw: Some(0),
        };
        assert_eq!(
            telemetry_strip(Some(&offline), true, Some(stale)),
            TelemetryStrip::Normal {
                in_value: "—".to_string(),
                out_value: "—".to_string()
            }
        );
    }

    #[test]
    fn telemetry_strip_hidden_when_disabled() {
        let p = new_service();
        let sample = BatteryTelemetry {
            rate_mw: 45_000,
            voltage_mv: 16_034,
            charge_mw: Some(45_000),
            discharge_mw: Some(0),
        };
        assert_eq!(
            telemetry_strip(Some(&p), false, Some(sample)),
            TelemetryStrip::Hidden
        );
        assert_eq!(telemetry_strip(None, false, None), TelemetryStrip::Hidden);
    }

    #[test]
    fn telemetry_strip_legacy_service_shows_net_line() {
        let mut legacy = status(VARIABLE_CAPABILITY);
        legacy.service_version = "2.0.0".to_string();
        let sample = BatteryTelemetry {
            rate_mw: 23_600,
            voltage_mv: 16_629,
            charge_mw: None,
            discharge_mw: None,
        };
        assert_eq!(
            telemetry_strip(Some(&legacy), true, Some(sample)),
            TelemetryStrip::Legacy {
                value: "1.42 A / 23.6 W".to_string()
            }
        );
        let no_voltage = BatteryTelemetry {
            rate_mw: 23_600,
            voltage_mv: 0,
            charge_mw: None,
            discharge_mw: None,
        };
        assert_eq!(
            telemetry_strip(Some(&legacy), true, Some(no_voltage)),
            TelemetryStrip::Legacy {
                value: "—".to_string()
            }
        );
        assert_eq!(
            telemetry_strip(Some(&legacy), true, None),
            TelemetryStrip::Legacy {
                value: "—".to_string()
            }
        );
    }

    #[test]
    fn legacy_service_detection_covers_versions_and_malformed() {
        assert!(is_legacy_service("2.0.0"));
        assert!(is_legacy_service("1.9.0"));
        assert!(is_legacy_service(""));
        assert!(is_legacy_service("unknown"));
        assert!(is_legacy_service("2"));
        assert!(is_legacy_service("2.1.x"));
        assert!(!is_legacy_service("2.1.0"));
        assert!(!is_legacy_service("2.1"));
        assert!(!is_legacy_service("2.2.0"));
        assert!(!is_legacy_service("3.0.0"));
        assert_eq!(service_minor_version("2.1.0"), Some((2, 1)));
        assert_eq!(service_minor_version("bad"), None);
    }

    #[test]
    fn format_watts_uses_one_decimal() {
        assert_eq!(format_watts(45.0), "45.0 W");
        assert_eq!(format_watts(0.0), "0.0 W");
        assert_eq!(format_watts(23.456), "23.5 W");
    }

    #[test]
    fn info_line_stays_empty_with_telemetry_sample() {
        let mut s = new_service();
        s.is_charging = true;
        let sample = BatteryTelemetry {
            rate_mw: 45_000,
            voltage_mv: 16_034,
            charge_mw: Some(45_000),
            discharge_mw: Some(0),
        };
        let vm = build(&Input {
            status: Some(&s),
            telemetry: Some(sample),
            telemetry_enabled: true,
            ..Input::default()
        });
        assert_eq!(vm.info_text, "");
        assert_eq!(
            vm.telemetry,
            TelemetryStrip::Normal {
                in_value: "45.0 W".to_string(),
                out_value: "0.0 W".to_string()
            }
        );
    }

    #[test]
    fn view_model_carries_strip_state_for_each_status() {
        let mut s = new_service();
        s.is_charging = true;
        let charging = BatteryTelemetry {
            rate_mw: 45_000,
            voltage_mv: 16_034,
            charge_mw: Some(45_000),
            discharge_mw: Some(0),
        };
        let vm = build(&Input {
            status: Some(&s),
            telemetry: Some(charging),
            telemetry_enabled: true,
            ..Input::default()
        });
        assert_eq!(
            vm.telemetry,
            TelemetryStrip::Normal {
                in_value: "45.0 W".to_string(),
                out_value: "0.0 W".to_string()
            }
        );

        let vm = build(&Input {
            status: Some(&s),
            telemetry: Some(charging),
            telemetry_enabled: false,
            ..Input::default()
        });
        assert_eq!(vm.telemetry, TelemetryStrip::Hidden);

        let legacy = status(VARIABLE_CAPABILITY);
        let old_sample = BatteryTelemetry {
            rate_mw: 23_600,
            voltage_mv: 16_629,
            charge_mw: None,
            discharge_mw: None,
        };
        let vm = build(&Input {
            status: Some(&legacy),
            telemetry: Some(old_sample),
            telemetry_enabled: true,
            ..Input::default()
        });
        assert_eq!(
            vm.telemetry,
            TelemetryStrip::Legacy {
                value: "1.42 A / 23.6 W".to_string()
            }
        );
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
        let fixed = at(status(FIXED_CAPABILITY), 90, 80);
        assert_eq!(effective_limit(&fixed), 80);

        let fixed_full = at(status(FIXED_CAPABILITY), 100, 100);
        assert_eq!(effective_limit(&fixed_full), 100);

        let mut fixed_one_shot = at(status(FIXED_CAPABILITY), 100, 100);
        fixed_one_shot.one_shot_active = true;
        assert_eq!(effective_limit(&fixed_one_shot), 100);

        let variable = at(status(VARIABLE_CAPABILITY), 90, 90);
        assert_eq!(effective_limit(&variable), 90);
    }

    #[test]
    fn effective_limit_prefers_the_service_value() {
        // PRD 5.2: the service decides (ASUS snaps 85 to 80); the UI never
        // recomputes it from the fixed-toggle rule.
        let variable = variable(50, 100, 5, 85, 80);
        assert_eq!(effective_limit(&variable), 80);
    }

    #[test]
    fn effective_limit_falls_back_for_old_payloads_without_one() {
        let mut old_fixed = status(FIXED_CAPABILITY);
        old_fixed.active_limit = 90;
        old_fixed.requested_limit = 0;
        old_fixed.effective_limit = 0;
        assert_eq!(effective_limit(&old_fixed), 80);

        let mut old_full = status(FIXED_CAPABILITY);
        old_full.active_limit = 100;
        old_full.requested_limit = 0;
        old_full.effective_limit = 0;
        assert_eq!(effective_limit(&old_full), 100);

        let mut old_variable = status(VARIABLE_CAPABILITY);
        old_variable.active_limit = 90;
        old_variable.requested_limit = 0;
        old_variable.effective_limit = 0;
        assert_eq!(effective_limit(&old_variable), 90);
    }

    #[test]
    fn fixed_offers_exactly_the_two_presets() {
        assert_eq!(FIXED_LIMITS, [80, 100]);
        for (active, effective, checked) in [(80, 80, 80), (100, 100, 100), (70, 80, 80), (90, 80, 80)]
        {
            let s = at(status(FIXED_CAPABILITY), active, effective);
            let vm = build(&Input { status: Some(&s), ..Input::default() });
            assert_eq!(vm.limit_kind, LimitKind::Radios, "active {active}");
            assert_eq!(vm.checked_limit, Some(checked), "active {active}");
            assert!(FIXED_LIMITS.contains(&checked));
        }
    }

    #[test]
    fn legacy_fixed_70_selects_80_without_a_caption() {
        let s = at(status(FIXED_CAPABILITY), 70, 80);
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.checked_limit, Some(80));
        assert_eq!(vm.limit_note, "");
        assert_eq!(vm.rows[2].left.value, "80% (HARDWARE CAP)");
        assert_eq!(vm.limit_text, "LIMIT 80%");
    }

    #[test]
    fn legacy_fixed_90_selects_80_without_a_caption() {
        let s = at(status(FIXED_CAPABILITY), 90, 80);
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.checked_limit, Some(80));
        assert_eq!(vm.limit_note, "");
        assert_eq!(vm.limit_kind, LimitKind::Radios);
        assert_eq!(vm.rows[2].left.value, "80% (HARDWARE CAP)");
    }

    #[test]
    fn fixed_without_a_legacy_target_has_no_note() {
        for active in [80, 100] {
            let s = at(status(FIXED_CAPABILITY), active, active);
            let vm = build(&Input { status: Some(&s), ..Input::default() });
            assert_eq!(vm.limit_note, "", "active {active}");
        }
    }

    #[test]
    fn fixed_one_shot_selects_100() {
        let mut s = at(status(FIXED_CAPABILITY), 100, 100);
        s.one_shot_active = true;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.checked_limit, Some(100));
        assert!(vm.one_shot_checked);
    }

    #[test]
    fn fixed_controls_are_disabled_while_pending() {
        let s = at(status(FIXED_CAPABILITY), 80, 80);
        let vm = build(&Input {
            status: Some(&s),
            pending: true,
            ..Input::default()
        });

        assert!(!vm.limit_enabled);
        assert!(!vm.one_shot_enabled);
    }

    #[test]
    fn variable_slider_uses_the_service_range() {
        let s = variable(50, 100, 5, 85, 85);
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.limit_kind, LimitKind::Slider);
        assert_eq!((vm.slider_min, vm.slider_max, vm.slider_step), (50, 100, 5));
        assert_eq!(vm.slider_pos, 85);
        assert_eq!(vm.limit_note, "");
        assert_eq!(vm.checked_limit, None);
    }

    #[test]
    fn variable_slider_falls_back_to_the_preset_grid_for_old_payloads() {
        let mut s = status(VARIABLE_CAPABILITY);
        s.min_limit = 0;
        s.max_limit = 0;
        s.step = 0;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.limit_kind, LimitKind::Slider);
        assert_eq!((vm.slider_min, vm.slider_max, vm.slider_step), (70, 90, 10));
        assert_eq!(vm.slider_pos, 80);
    }

    #[test]
    fn variable_slider_rejects_an_unusable_range() {
        let mut zero_min = variable(0, 90, 10, 80, 80);
        zero_min.min_limit = 0;
        assert_eq!(SliderRange::from_status(&zero_min), FALLBACK_SLIDER);

        let mut inverted = variable(0, 90, 10, 80, 80);
        inverted.min_limit = 95;
        assert_eq!(SliderRange::from_status(&inverted), FALLBACK_SLIDER);

        let mut coarse = variable(0, 90, 10, 80, 80);
        coarse.step = 40;
        assert_eq!(SliderRange::from_status(&coarse), FALLBACK_SLIDER);
    }

    #[test]
    fn variable_slider_snaps_and_clamps_into_the_range() {
        let range = SliderRange {
            min: 50,
            max: 100,
            step: 5,
        };
        assert_eq!(range.snap(87), 85);
        assert_eq!(range.snap(88), 90);
        assert_eq!(range.snap(120), 100);
        assert_eq!(range.snap(12), 50);
        assert_eq!(range.snap(50), 50);
        assert_eq!(range.snap(100), 100);

        // A max off the step grid must still clamp inside the range.
        let ragged = SliderRange {
            min: 50,
            max: 56,
            step: 4,
        };
        assert_eq!(ragged.snap(56), 56);
    }

    #[test]
    fn snap_to_step_rounds_to_the_nearest_boundary() {
        assert_eq!(snap_to_step(84, 70, 10), 80);
        assert_eq!(snap_to_step(85, 70, 10), 90);
        assert_eq!(snap_to_step(70, 70, 10), 70);
        assert_eq!(snap_to_step(60, 70, 10), 60);
        assert_eq!(snap_to_step(87, 50, 5), 85);
        assert_eq!(snap_to_step(90, 70, 0), 90);
    }

    #[test]
    fn variable_slider_position_uses_the_requested_limit() {
        let mut s = variable(50, 100, 5, 85, 80);
        s.active_limit = 95;
        let vm = build(&Input { status: Some(&s), ..Input::default() });
        assert_eq!(vm.slider_pos, 85);

        // Old payload without a requested value: the applied limit stands in.
        let mut old = variable(50, 100, 5, 90, 90);
        old.requested_limit = 0;
        let vm = build(&Input { status: Some(&old), ..Input::default() });
        assert_eq!(vm.slider_pos, 90);
    }

    #[test]
    fn variable_note_reports_firmware_readback_only_when_present() {
        let mut s = variable(50, 100, 5, 80, 80);
        s.hardware_limit = Some(78);
        let vm = build(&Input { status: Some(&s), ..Input::default() });
        assert_eq!(vm.limit_note, "FIRMWARE REPORTS 78%");

        // A read-back that agrees with the effective limit says nothing.
        let mut agreeing = variable(50, 100, 5, 80, 80);
        agreeing.hardware_limit = Some(80);
        let vm = build(&Input {
            status: Some(&agreeing),
            ..Input::default()
        });
        assert_eq!(vm.limit_note, "");
    }

    #[test]
    fn variable_note_combines_snap_and_firmware_only_when_both_apply() {
        let mut s = variable(50, 100, 5, 85, 80);
        s.hardware_limit = Some(78);
        let vm = build(&Input { status: Some(&s), ..Input::default() });
        assert_eq!(vm.limit_note, "HARDWARE SNAPS TO 80% · FIRMWARE REPORTS 78%");
    }

    #[test]
    fn variable_note_is_silent_without_service_limits() {
        let mut old = status(VARIABLE_CAPABILITY);
        old.requested_limit = 0;
        old.effective_limit = 0;
        let vm = build(&Input { status: Some(&old), ..Input::default() });
        assert_eq!(vm.limit_note, "");
    }

    #[test]
    fn datasheet_experimental_vendor() {
        let mut s = status(EXPERIMENTAL_CAPABILITY);
        s.vendor = "Dell".to_string();
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.chip_text, "EXPERIMENTAL");
        assert_eq!(vm.chip_tone, ChipTone::Unsupported);
        assert_eq!(vm.limit_kind, LimitKind::Static);
        assert_eq!(vm.limit_note, EXPERIMENTAL_NOTE);
        assert_eq!(vm.limit_note, "EXPERIMENTAL VENDOR — NOT VERIFIED");
        assert_eq!(vm.rows[1].right.value, "EXPERIMENTAL");
        assert_eq!(vm.rows[2].left.value, "NOT ENFORCED");
        assert_eq!(vm.limit_text, "LIMIT N/A");
        assert_eq!(vm.state_text, "PROTECTION UNAVAILABLE");
        assert!(!vm.one_shot_visible);
        assert!(!vm.repair_visible);
        assert_eq!(vm.window_title, "Project Engage — PROTECTION UNAVAILABLE");
    }

    #[test]
    fn fixed_full_charge_at_100_has_no_hardware_cap() {
        let mut s = at(status(FIXED_CAPABILITY), 100, 100);
        s.battery_percent = 95;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.limit_text, "LIMIT 100%");
        assert_eq!(vm.limit_note, "");
        assert_eq!(vm.checked_limit, Some(100));
        assert_eq!(vm.rows[2].left.value, "100% (FULL CHARGE)");
        assert_eq!(vm.state_text, "PROTECTED AT 100%");
        assert_eq!(vm.chip_text, "PROTECTED");
    }

    #[test]
    fn fixed_full_charge_charging_at_100() {
        let mut s = at(status(FIXED_CAPABILITY), 100, 100);
        s.is_charging = true;
        s.battery_percent = 95;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.limit_text, "LIMIT 100%");
        assert_eq!(vm.state_text, "CHARGING TO 100%");
        assert_eq!(vm.chip_text, "CHARGING");
        assert_eq!(vm.rows[2].left.value, "100% (FULL CHARGE)");
    }

    #[test]
    fn fixed_one_shot_grid_says_full_charge() {
        let mut s = at(status(FIXED_CAPABILITY), 100, 100);
        s.one_shot_active = true;
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.state_text, "ONE-SHOT TO 100%");
        assert_eq!(vm.rows[2].left.value, "100% (FULL CHARGE)");
        assert_eq!(vm.limit_note, "");
        assert_eq!(vm.limit_kind, LimitKind::Radios);
        assert_eq!(vm.checked_limit, Some(100));
    }

    #[test]
    fn native_variable_limit_100_stays_plain() {
        let s = at(status(VARIABLE_CAPABILITY), 100, 100);
        let vm = build(&Input { status: Some(&s), ..Input::default() });

        assert_eq!(vm.limit_text, "LIMIT 100%");
        assert_eq!(vm.rows[2].left.value, "100%");
        assert_eq!(vm.state_text, "PROTECTED AT 100%");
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
