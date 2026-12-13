//! Service State and Persistent Configuration Management
//!
//! This module owns configuration and decisions only. It never talks to the
//! hardware: every `ChargeController` call happens on the single hardware
//! executor (`crate::hardware`).

use crate::schedule;
use engage_hal::traits::{CapabilityTier, ChargeController};
use engage_ipc::{
    is_valid_limit, AppConfig, CONFIG_VERSION, DRAIN_TRIGGER_MARGIN_PCT, DEFAULT_CONFIG_PATH,
};
use std::collections::VecDeque;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// What the executor must run on the hardware after a state decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    /// `true` = allow charging, `false` = hold (stop charging)
    SetCharging(bool),
    /// Begin discharging the battery toward the limit while AC stays attached
    StartDrain,
    /// End the discharge and return to normal charge limiting
    StopDrain,
    /// Write the carried charge limit (one-shot revert path)
    ApplyLimit(u8),
}

pub struct ServiceState {
    pub controller: Arc<dyn ChargeController>,
    pub config: AppConfig,
    /// Config file this state persists to. Production uses the ProgramData
    /// default; tests inject a unique per-test temp path (the old shared
    /// fixed `cfg!(test)` temp path was a parallel-test hazard).
    pub config_path: PathBuf,
    pub last_battery_pct: u8,
    pub is_plugged_in: bool,
    pub is_charging: bool,
    /// `is_plugged_in` as of the previous power update (one-shot revert rule).
    pub prev_plugged_in: bool,
    pub bypass_latch: bool,
    pub drain_active: bool,
    /// Config changes cancelled a physically running drain; the executor must
    /// call `stop_drain_to_threshold` this many times before writing the limit.
    pub drain_stop_pending: u32,
    /// Config changed since the last successful apply; the executor clears it
    /// only after the hardware accepted the limit.
    pub limit_dirty: bool,
    pub last_error: Option<String>,
    pub last_apply_unix: u64,
    /// Bounded protection event log (last `MAX_EVENTS`) for diagnostics:
    /// limit applied, one-shot on/off, drain start/stop, hardware errors,
    /// service start/stop, schedule transitions. Never the 1 Hz status reads.
    pub events: VecDeque<String>,
    /// Schedule window live (in-memory; recomputed from the clock on tick,
    /// restart, and resume — never persisted).
    pub schedule_window_active: bool,
    /// A manual SetLimit cancelled the current window; the next start
    /// re-arms. In-memory only (PRD 5.3: not persisted across restarts).
    pub schedule_manual_override: bool,
    /// Unix time of the next armed schedule event (status + timer re-arm).
    pub schedule_next_event_unix: u64,
}

impl ServiceState {
    /// Loads config only. Hardware is never touched here: the loaded config
    /// starts `limit_dirty`, so the executor's first Reconcile applies it.
    pub fn new(controller: Arc<dyn ChargeController>) -> Self {
        Self::with_config_path(controller, PathBuf::from(DEFAULT_CONFIG_PATH))
    }

    /// Pins the config location; production always uses `new` (ProgramData).
    fn with_config_path(controller: Arc<dyn ChargeController>, config_path: PathBuf) -> Self {
        let config = load_config_at(&config_path);
        // Fresh state: the override is never persisted (PRD 5.3), so the
        // initial arm always considers End candidates.
        let schedule_next_event_unix = schedule::next_event_unix_now(&config.schedule, false);
        println!(
            "[engage-service::state] Initialized for {} ({}) [{}] with active limit {}%",
            controller.vendor_name(),
            controller.model_name(),
            controller.capability_tier(),
            config.active_limit
        );

        Self {
            controller,
            config,
            config_path,
            last_battery_pct: 0,
            is_plugged_in: false,
            is_charging: false,
            prev_plugged_in: false,
            bypass_latch: false,
            drain_active: false,
            drain_stop_pending: 0,
            limit_dirty: true,
            last_error: None,
            last_apply_unix: 0,
            events: VecDeque::with_capacity(MAX_EVENTS),
            schedule_window_active: false,
            schedule_manual_override: false,
            schedule_next_event_unix,
        }
    }

    /// Load config from the default ProgramData path (production).
    pub fn load_config() -> AppConfig {
        load_config_at(&config_path())
    }

    pub fn save_config(&self) -> Result<(), String> {
        save_config_file_at(&self.config_path, &self.config)
    }

    /// Records a protection event in the bounded diagnostics buffer
    /// (last `MAX_EVENTS`). Meaningful transitions only.
    pub fn record_event(&mut self, message: impl Into<String>) {
        if self.events.len() >= MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(message.into());
    }

    /// A physically running drain was cancelled by a config change: the
    /// software view ends here, the executor stops the hardware drain.
    fn cancel_drain_intent(&mut self) {
        if self.drain_active {
            self.drain_active = false;
            self.drain_stop_pending += 1;
        }
    }

    /// Record a user-requested limit in config only. The executor applies it.
    /// FR-4: presets are always valid; custom values only when the controller
    /// supports them (range/step checked against its capability).
    pub fn set_limit_config(&mut self, percent: u8) -> Result<(), String> {
        if !is_valid_limit_for(self.controller.as_ref(), percent) {
            return Err(limit_error_message(self.controller.as_ref(), percent));
        }
        self.cancel_drain_intent();
        self.bypass_latch = false;
        // PRD 5.3: a manual limit during a window wins it; the rest of the
        // window is cancelled and the next start re-arms. In-memory only.
        if self.schedule_window_active {
            self.schedule_manual_override = true;
            self.schedule_window_active = false;
            self.record_event("schedule window cancelled by manual limit".to_string());
            // M9f6: recompute now, not on the next tick — the status epoch
            // must stop pointing at the cancelled window's dead End the
            // moment the override lands (the next Start is armed instead).
            let (weekday, minutes, unix) = schedule::now_local();
            self.schedule_next_event_unix =
                self.next_event_unix_at(weekday, minutes, unix).unwrap_or(0);
        }
        self.config.active_limit = percent;
        self.config.previous_limit = percent;
        self.config.one_shot_active = false;
        self.limit_dirty = true;
        println!("[engage-service::state] Limit request recorded: {percent}%");
        self.save_config()
    }

    /// Record one-shot mode in config only. The executor applies it.
    pub fn set_one_shot_config(&mut self, enabled: bool) -> Result<(), String> {
        if enabled {
            if !self.config.one_shot_active {
                self.config.previous_limit = self.config.active_limit;
            }
            self.config.active_limit = 100;
            self.config.one_shot_active = true;
            self.record_event("one-shot 100% enabled".to_string());
            println!(
                "[engage-service::state] One-Shot 100% activated (previous limit was {}%)",
                self.config.previous_limit
            );
        } else {
            let revert_to = self.schedule_revert_limit();
            self.config.active_limit = revert_to;
            self.config.one_shot_active = false;
            self.record_event(format!("one-shot 100% disabled, reverted to {revert_to}%"));
            println!(
                "[engage-service::state] One-Shot 100% disabled, reverted to {revert_to}%"
            );
        }
        self.cancel_drain_intent();
        self.bypass_latch = false;
        self.limit_dirty = true;
        self.save_config()
    }

    /// Update observed power fields only. No decision, no hardware.
    pub fn update_power_fields(&mut self, pct: u8, plugged_in: bool, charging: bool) {
        self.prev_plugged_in = self.is_plugged_in;
        self.last_battery_pct = pct;
        self.is_plugged_in = plugged_in;
        self.is_charging = charging;
    }

    /// Pure decision from the current fields/config/controller tier. Mutates
    /// `bypass_latch`/`drain_active` and, on one-shot revert, the config (and
    /// saves it). The caller runs the returned action on the hardware.
    pub fn compute_action(&mut self) -> Option<PowerAction> {
        let pct = self.last_battery_pct;
        let plugged_in = self.is_plugged_in;
        let charging = self.is_charging;
        let prev_plugged = self.prev_plugged_in;

        // Rule FR-3: One-Shot 100% ends at full charge, or shortly after the
        // charger is removed. The revert records the config and hands the
        // limit write to the executor instead of calling hardware here.
        if self.config.one_shot_active && one_shot_should_revert(pct, prev_plugged, plugged_in) {
            // PRD 5.3: a live, un-overridden schedule window wins the
            // revert target; otherwise the pre-one-shot limit returns.
            let revert_to = self.schedule_revert_limit();
            println!(
                "[engage-service::state] One-Shot full condition satisfied (pct={}, plugged={}). Reverting to limit: {}%",
                pct, plugged_in, revert_to
            );
            self.config.active_limit = revert_to;
            self.config.one_shot_active = false;
            self.limit_dirty = true;
            self.cancel_drain_intent();
            self.bypass_latch = false;
            self.record_event(format!("one-shot 100% reverted to {revert_to}%"));
            let _ = self.save_config();
            return Some(PowerAction::ApplyLimit(revert_to));
        }

        // Rule FR-3 / FR-2: FixedToggleWithHysteresis — latch bypass at target,
        // and drain the battery back down when it sits above the limit.
        if self.controller.capability_tier() == CapabilityTier::FixedToggleWithHysteresis {
            if !plugged_in {
                self.bypass_latch = false;
                if self.drain_active {
                    self.drain_active = false;
                    self.record_event("drain to threshold stopped (unplugged)".to_string());
                    return Some(PowerAction::StopDrain);
                }
                return None;
            }
            // One-Shot wants a full charge; a drain would fight it.
            if self.config.one_shot_active {
                if self.drain_active {
                    self.drain_active = false;
                    self.record_event("drain to threshold stopped (one-shot 100%)".to_string());
                    return Some(PowerAction::StopDrain);
                }
                return None;
            }
            let target = self.config.active_limit;
            if self.drain_active {
                if pct <= target {
                    self.bypass_latch = false;
                    self.drain_active = false;
                    self.record_event(format!("drain to threshold stopped at {pct}%"));
                    println!(
                        "[engage-service::state] Drain reached threshold ({}%). Stopping, holding at limit.",
                        pct
                    );
                    return Some(PowerAction::StopDrain);
                }
                // Firmware owns the discharge pace; keep the charge limit held.
                return Some(PowerAction::SetCharging(false));
            }
            let can_drain = self.config.drain_to_threshold
                && self.controller.supports_drain_to_threshold()
                && target >= engage_ipc::EC_HOLD_CEILING_PCT;
            // Trigger only when the battery is idle (not charging) and clearly
            // above the limit: each drain costs a charge cycle, so a 1%
            // overshoot must never start one.
            if can_drain && !charging && pct > target + DRAIN_TRIGGER_MARGIN_PCT {
                self.drain_active = true;
                self.record_event(format!(
                    "drain to threshold started at {pct}% (limit {target}%)"
                ));
                println!(
                    "[engage-service::state] Battery ({}%) above limit ({}%) while plugged. Starting drain to threshold.",
                    pct, target
                );
                return Some(PowerAction::StartDrain);
            }
            let action = bypass_action(pct, charging, target, self.bypass_latch);
            if action == Some(false) {
                self.bypass_latch = true;
            }
            return action.map(PowerAction::SetCharging);
        }

        None
    }

    /// One-shot revert target (PRD 5.3 precedence): the schedule's target
    /// while its window is live and not overridden, else the pre-one-shot
    /// limit.
    fn schedule_revert_limit(&self) -> u8 {
        if self.schedule_window_active && !self.schedule_manual_override {
            self.config.schedule.target_limit
        } else {
            self.config.previous_limit
        }
    }

    /// The next armed schedule event's epoch for a fixed clock reading,
    /// honoring the manual override. Pure — production passes
    /// `schedule::now_local()`, tests pass a pinned reading — so the M9f6
    /// recompute is unit-testable without the wall clock.
    fn next_event_unix_at(&self, weekday: u8, minutes: u16, unix: u64) -> Option<u64> {
        schedule::next_event_unix(
            weekday,
            minutes,
            unix,
            &self.config.schedule,
            self.schedule_manual_override,
        )
    }

    /// Thin test/compat wrapper: update fields, then decide.
    pub fn handle_power_update(
        &mut self,
        pct: u8,
        plugged_in: bool,
        charging: bool,
    ) -> Option<PowerAction> {
        self.update_power_fields(pct, plugged_in, charging);
        self.compute_action()
    }
}

/// Validates a requested limit (FR-4): the 70/80/90/100 presets are always
/// valid; a custom value only when the controller supports it, within
/// min..=max at `step` increments.
pub fn is_valid_limit_for(controller: &dyn ChargeController, percent: u8) -> bool {
    if is_valid_limit(percent) {
        return true;
    }
    if !controller.supports_custom_limit() {
        return false;
    }
    let min = controller.min_limit();
    let max = controller.max_limit();
    let step = controller.step();
    percent >= min && percent <= max && (percent - min) % step == 0
}

/// The rejection message for an invalid limit, including the custom range
/// hint when the controller supports custom thresholds.
pub fn limit_error_message(controller: &dyn ChargeController, percent: u8) -> String {
    let hint = if controller.supports_custom_limit() {
        format!(
            ", or {}–{} step {}",
            controller.min_limit(),
            controller.max_limit(),
            controller.step()
        )
    } else {
        String::new()
    };
    format!("Invalid limit: {percent}%. Must be 70, 80, 90, or 100{hint}.")
}

/// Charging decision for FixedToggleWithHysteresis hardware.
/// Once the battery reaches `target` while plugged, charging latches off
/// until the adapter is removed or the limit changes. `plugged_in` is
/// handled by the caller, which resets the latch on unplug.
fn bypass_action(pct: u8, charging: bool, target: u8, latched: bool) -> Option<bool> {
    if target >= 100 || latched {
        return None;
    }
    if pct >= target {
        return if charging { Some(false) } else { None };
    }
    if !charging {
        Some(true)
    } else {
        None
    }
}

/// Production config location. Tests never touch the real ProgramData file:
/// they construct `ServiceState` with a unique per-test temp path or call
/// `load_config_at` / `save_config_file_at` directly.
fn config_path() -> PathBuf {
    PathBuf::from(DEFAULT_CONFIG_PATH)
}

/// Maximum protection events kept for diagnostics.
const MAX_EVENTS: usize = 100;

/// Serializes config saves so concurrent IPC SetLimit handlers never collide
/// on the shared temp file name.
static CONFIG_SAVE_LOCK: Mutex<()> = Mutex::new(());

/// Loads config from `path`, migrating a v1 file in place: the v1 file is
/// backed up once to `config.v1.bak.json` (never overwritten), then the
/// normalized v2 config is written atomically.
fn load_config_at(path: &Path) -> AppConfig {
    let raw = fs::read_to_string(path).ok();
    let file_is_v1 = raw
        .as_deref()
        .and_then(|data| serde_json::from_str::<serde_json::Value>(data).ok())
        .map(|value| value.get("config_version").is_none())
        .unwrap_or(false);
    let parsed = raw
        .as_deref()
        .and_then(|data| serde_json::from_str::<AppConfig>(data).ok());

    // No file (fresh install), corrupt file, or pre-v2 file: normalize on disk.
    let needs_rewrite = match (&raw, parsed.as_ref()) {
        (None, _) | (Some(_), None) => true,
        (Some(_), Some(cfg)) => file_is_v1 || cfg.config_version != CONFIG_VERSION,
    };
    let mut cfg = parsed.unwrap_or_default();
    if needs_rewrite {
        if file_is_v1 {
            backup_v1_config_once(path);
        }
        cfg.config_version = CONFIG_VERSION;
        let _ = save_config_file_at(path, &cfg);
    }
    cfg
}

/// Copies a v1 config to `config.v1.bak.json` exactly once.
fn backup_v1_config_once(path: &Path) {
    let backup = path.with_file_name("config.v1.bak.json");
    if backup.exists() {
        return;
    }
    if let Err(e) = fs::copy(path, &backup) {
        println!("[engage-service::state] v1 config backup failed: {e}");
    }
}

/// Atomic write: `config.json.tmp` in the same directory, flushed and synced,
/// then renamed over `config.json`. A failure before the rename leaves the
/// previous file byte-identical; a crash can never truncate the active config.
fn save_config_file_at(path: &Path, cfg: &AppConfig) -> Result<(), String> {
    let _guard = CONFIG_SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("Failed to serialize config: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    let mut file = fs::File::create(&tmp)
        .map_err(|e| format!("Failed to create {}: {e}", tmp.display()))?;
    file.write_all(json.as_bytes())
        .map_err(|e| format!("Failed to write {}: {e}", tmp.display()))?;
    file.sync_all()
        .map_err(|e| format!("Failed to sync {}: {e}", tmp.display()))?;
    drop(file);
    fs::rename(&tmp, path).map_err(|e| format!("Failed to replace {}: {e}", path.display()))?;
    Ok(())
}

/// One-Shot 100% ends at full charge, or shortly after the charger is removed.
fn one_shot_should_revert(pct: u8, prev_plugged: bool, plugged_in: bool) -> bool {
    pct >= 100 || (prev_plugged && !plugged_in && pct >= 95)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};


    fn test_state() -> ServiceState {
        ServiceState {
            controller: std::sync::Arc::new(
                engage_hal::vendors::acer::AcerController::new("Nitro AN515-45"),
            ),
            config: AppConfig::default(),
            config_path: unique_test_dir("state").join("config.json"),
            last_battery_pct: 0,
            is_plugged_in: false,
            is_charging: false,
            prev_plugged_in: false,
            bypass_latch: false,
            drain_active: false,
            drain_stop_pending: 0,
            limit_dirty: false,
            last_error: None,
            last_apply_unix: 0,
            events: VecDeque::new(),
            schedule_window_active: false,
            schedule_manual_override: false,
            schedule_next_event_unix: 0,
        }
    }

    /// Per-test unique temp directory: parallel tests must never share one
    /// config path (the old fixed `cfg!(test)` temp path did).
    fn unique_test_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir()
            .join(format!("engage-m4a-{}-{}-{}", std::process::id(), n, tag));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Overnight 22:00 -> 07:00 daily, target 80, restore 100.
    fn overnight_schedule() -> engage_ipc::ScheduleConfig {
        engage_ipc::ScheduleConfig {
            enabled: true,
            start_minutes: 1320,
            end_minutes: 420,
            target_limit: 80,
            restore_limit: 100,
            days_mask: 0x7F,
        }
    }

    const V1_CONFIG_JSON: &str =
        r#"{"active_limit":70,"previous_limit":70,"one_shot_active":false,"drain_to_threshold":true}"#;

    #[test]
    fn v1_config_loads_with_defaults_backs_up_once_and_rewrites_v2() {
        let dir = unique_test_dir("v1");
        let path = dir.join("config.json");
        std::fs::write(&path, V1_CONFIG_JSON).unwrap();

        let cfg = load_config_at(&path);
        assert_eq!(cfg.config_version, 2);
        assert_eq!(cfg.active_limit, 70);
        assert_eq!(cfg.previous_limit, 70);
        assert!(!cfg.one_shot_active);
        assert!(cfg.drain_to_threshold);

        let backup = dir.join("config.v1.bak.json");
        assert!(backup.exists());
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), V1_CONFIG_JSON);

        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(
            on_disk.contains("\"config_version\": 2"),
            "normalized v2 on disk: {on_disk}"
        );
        assert!(on_disk.contains("\"active_limit\": 70"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v1_backup_happens_only_once() {
        let dir = unique_test_dir("backup-once");
        let path = dir.join("config.json");
        std::fs::write(&path, V1_CONFIG_JSON).unwrap();
        let _ = load_config_at(&path);

        // A later v1-shaped file must not overwrite the first backup.
        std::fs::write(
            &path,
            r#"{"active_limit":90,"previous_limit":90,"one_shot_active":false,"drain_to_threshold":false}"#,
        )
        .unwrap();
        let cfg = load_config_at(&path);
        assert_eq!(cfg.active_limit, 90);
        assert_eq!(
            std::fs::read_to_string(dir.join("config.v1.bak.json")).unwrap(),
            V1_CONFIG_JSON
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v2_config_loads_without_rewrite_or_backup() {
        let dir = unique_test_dir("v2");
        let path = dir.join("config.json");
        let v2 = r#"{"config_version":2,"active_limit":80,"previous_limit":80,"one_shot_active":false,"drain_to_threshold":true}"#;
        std::fs::write(&path, v2).unwrap();

        let cfg = load_config_at(&path);
        assert_eq!(cfg.config_version, 2);
        assert_eq!(cfg.active_limit, 80);
        assert!(!dir.join("config.v1.bak.json").exists());
        // No rewrite: the bytes on disk are untouched.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), v2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_config_creates_the_v2_default() {
        let dir = unique_test_dir("missing");
        let path = dir.join("config.json");

        let cfg = load_config_at(&path);
        assert_eq!(cfg, AppConfig::default());
        assert_eq!(cfg.config_version, 2);
        assert!(path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_failure_leaves_the_previous_config_intact() {
        let dir = unique_test_dir("atomic");
        let path = dir.join("config.json");
        let original = r#"{"config_version":2,"active_limit":80,"previous_limit":80,"one_shot_active":false,"drain_to_threshold":true}"#;
        std::fs::write(&path, original).unwrap();
        // A directory squatting on the temp path makes the temp write fail.
        std::fs::create_dir(dir.join("config.json.tmp")).unwrap();

        let cfg = AppConfig {
            config_version: 2,
            active_limit: 90,
            previous_limit: 90,
            one_shot_active: false,
            drain_to_threshold: false,
            schedule: Default::default(),
            experimental_vendors: false,
        };
        assert!(save_config_file_at(&path, &cfg).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_event_caps_at_100_and_keeps_order() {
        let mut s = test_state();
        for i in 0..120 {
            s.record_event(format!("event {i}"));
        }
        assert_eq!(s.events.len(), 100);
        assert_eq!(s.events.front().map(|e| e.as_str()), Some("event 20"));
        assert_eq!(s.events.back().map(|e| e.as_str()), Some("event 119"));
    }

    /// Controller fake that counts hardware calls; state tests assert that
    /// config-only APIs never reach it.
    struct CountingController {
        apply_calls: AtomicU32,
    }

    impl CountingController {
        fn new() -> Self {
            Self {
                apply_calls: AtomicU32::new(0),
            }
        }
    }

    impl ChargeController for CountingController {
        fn vendor_name(&self) -> &'static str {
            "Fake"
        }
        fn model_name(&self) -> &str {
            "TestModel"
        }
        fn capability_tier(&self) -> CapabilityTier {
            CapabilityTier::FixedToggleWithHysteresis
        }
        fn apply_limit(&self, _target_percent: u8) -> Result<(), String> {
            self.apply_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn set_charging_enabled(&self, _enabled: bool) -> Result<(), String> {
            Ok(())
        }
    }

    fn counting_state() -> (ServiceState, Arc<CountingController>) {
        let controller = Arc::new(CountingController::new());
        let mut s = test_state();
        s.controller = controller.clone();
        (s, controller)
    }

    #[test]
    fn set_limit_config_marks_dirty_without_hardware() {
        let (mut s, controller) = counting_state();
        s.bypass_latch = true;
        s.drain_active = true;

        let _ = s.set_limit_config(90);

        assert_eq!(controller.apply_calls.load(Ordering::SeqCst), 0);
        assert!(s.limit_dirty);
        assert_eq!(s.config.active_limit, 90);
        assert_eq!(s.config.previous_limit, 90);
        assert!(!s.config.one_shot_active);
        assert!(!s.bypass_latch);
        assert!(!s.drain_active);
        assert_eq!(s.drain_stop_pending, 1);
    }

    #[test]
    fn set_limit_config_rejects_invalid_percent() {
        let (mut s, controller) = counting_state();
        assert!(s.set_limit_config(85).is_err());
        assert_eq!(controller.apply_calls.load(Ordering::SeqCst), 0);
        assert!(!s.limit_dirty);
        assert_eq!(s.config.active_limit, AppConfig::default().active_limit);
    }

    #[test]
    fn set_one_shot_config_marks_dirty_without_hardware() {
        let (mut s, controller) = counting_state();
        s.bypass_latch = true;

        let _ = s.set_one_shot_config(true);

        assert_eq!(controller.apply_calls.load(Ordering::SeqCst), 0);
        assert!(s.limit_dirty);
        assert_eq!(s.config.active_limit, 100);
        assert!(s.config.one_shot_active);
        assert!(!s.bypass_latch);
    }

    #[test]
    fn one_shot_revert_returns_apply_limit_not_hardware_call() {
        let (mut s, controller) = counting_state();
        s.config.active_limit = 100;
        s.config.previous_limit = 80;
        s.config.one_shot_active = true;

        let action = s.handle_power_update(100, true, true);

        assert_eq!(action, Some(PowerAction::ApplyLimit(80)));
        assert_eq!(controller.apply_calls.load(Ordering::SeqCst), 0);
        assert_eq!(s.config.active_limit, 80);
        assert!(!s.config.one_shot_active);
        assert!(s.limit_dirty);
    }

    #[test]
    fn new_marks_limit_dirty_without_touching_hardware() {
        let (_initial, controller) = counting_state();
        // Never the real ProgramData path: inject a unique per-test temp path.
        let s = ServiceState::with_config_path(
            controller.clone(),
            unique_test_dir("new").join("config.json"),
        );
        assert!(s.limit_dirty);
        assert_eq!(controller.apply_calls.load(Ordering::SeqCst), 0);
        assert_eq!(s.last_apply_unix, 0);
        assert_eq!(s.last_error, None);
    }

    #[test]
    fn set_limit_resets_bypass_latch() {
        let mut s = test_state();
        s.bypass_latch = true;
        let _ = s.set_limit_config(90);
        assert!(!s.bypass_latch);
    }

    #[test]
    fn set_one_shot_full_resets_bypass_latch() {
        let mut s = test_state();
        s.bypass_latch = true;
        let _ = s.set_one_shot_config(true);
        assert!(!s.bypass_latch);
    }

    #[test]
    fn bypass_latch_lifecycle_via_handle_power_update() {
        let mut s = test_state();
        // Hit target while charging -> latch engages, charging off
        assert_eq!(
            s.handle_power_update(80, true, true),
            Some(PowerAction::SetCharging(false))
        );
        assert!(s.bypass_latch);
        // Battery drains below target while still plugged -> stays off
        assert_eq!(s.handle_power_update(70, true, false), None);
        assert!(s.bypass_latch);
        // Unplug resets the latch
        assert_eq!(s.handle_power_update(70, false, false), None);
        assert!(!s.bypass_latch);
        // Replug below target -> fill again
        assert_eq!(
            s.handle_power_update(70, true, false),
            Some(PowerAction::SetCharging(true))
        );
    }

    #[test]
    fn drain_triggers_when_idle_above_limit() {
        let mut s = test_state();
        // 84% idle while plugged, limit 80 -> margin satisfied, drain starts
        assert_eq!(
            s.handle_power_update(84, true, false),
            Some(PowerAction::StartDrain)
        );
        assert!(s.drain_active);
        // While draining: keep the charge limit held
        assert_eq!(
            s.handle_power_update(90, true, true),
            Some(PowerAction::SetCharging(false))
        );
        assert!(s.drain_active);
        // Reaches the threshold -> stop drain
        assert_eq!(
            s.handle_power_update(80, true, false),
            Some(PowerAction::StopDrain)
        );
        assert!(!s.drain_active);
        // Settles at the limit without re-triggering a drain
        assert_eq!(s.handle_power_update(80, true, false), None);
        assert!(!s.drain_active);
    }

    #[test]
    fn drain_never_triggers_from_one_percent_overshoot() {
        let mut s = test_state();
        assert_eq!(s.handle_power_update(81, true, false), None);
        assert!(!s.drain_active);
        assert_eq!(s.handle_power_update(81, true, false), None);
        assert!(!s.drain_active);
    }

    #[test]
    fn drain_does_not_trigger_while_charging() {
        let mut s = test_state();
        // 95% and still charging: stop charging first, never drain mid-charge
        assert_eq!(
            s.handle_power_update(95, true, true),
            Some(PowerAction::SetCharging(false))
        );
        assert!(!s.drain_active);
    }

    #[test]
    fn drain_cancels_on_unplug() {
        let mut s = test_state();
        assert_eq!(
            s.handle_power_update(90, true, false),
            Some(PowerAction::StartDrain)
        );
        assert!(s.drain_active);
        assert_eq!(
            s.handle_power_update(88, false, false),
            Some(PowerAction::StopDrain)
        );
        assert!(!s.drain_active);
    }

    #[test]
    fn drain_skipped_when_disabled_in_config() {
        let mut s = test_state();
        s.config.drain_to_threshold = false;
        // 95% idle while plugged with the limit held: old hold behavior, no drain
        assert_eq!(s.handle_power_update(95, true, false), None);
        assert!(!s.drain_active);
    }

    #[test]
    fn drain_skipped_for_target_below_ec_ceiling() {
        let mut s = test_state();
        s.config.active_limit = 70;
        // 80% is the EC hold ceiling; draining to 70 would loop through 100%
        assert_eq!(s.handle_power_update(80, true, false), None);
        assert!(!s.drain_active);
        assert_eq!(s.handle_power_update(95, true, false), None);
        assert!(!s.drain_active);
    }

    #[test]
    fn one_shot_cancels_drain() {
        let mut s = test_state();
        assert_eq!(
            s.handle_power_update(90, true, false),
            Some(PowerAction::StartDrain)
        );
        assert!(s.drain_active);
        let _ = s.set_one_shot_config(true);
        assert!(!s.drain_active);
    }

    #[test]
    fn bypass_action_stops_charging_at_target() {
        assert_eq!(bypass_action(80, true, 80, false), Some(false));
        assert_eq!(bypass_action(90, true, 80, false), Some(false));
    }

    #[test]
    fn bypass_action_does_not_enable_at_target_when_already_off() {
        assert_eq!(bypass_action(80, false, 80, false), None);
    }

    #[test]
    fn bypass_action_fills_below_target_when_not_charging() {
        assert_eq!(bypass_action(76, false, 80, false), Some(true));
        assert_eq!(bypass_action(76, true, 80, false), None);
    }

    #[test]
    fn bypass_action_stays_off_once_latched() {
        assert_eq!(bypass_action(70, false, 80, true), None);
        assert_eq!(bypass_action(70, true, 80, true), None);
    }

    #[test]
    fn bypass_action_ignores_target_100() {
        assert_eq!(bypass_action(100, true, 100, false), None);
        assert_eq!(bypass_action(99, true, 100, false), None);
    }

    #[test]
    fn one_shot_reverts_at_full_charge() {
        assert!(one_shot_should_revert(100, true, true));
    }

    #[test]
    fn one_shot_reverts_when_unplugged_after_full_charge() {
        assert!(one_shot_should_revert(96, true, false));
    }

    #[test]
    fn one_shot_does_not_revert_below_unplug_threshold() {
        assert!(!one_shot_should_revert(94, true, false));
    }

    #[test]
    fn one_shot_revert_during_schedule_window_applies_the_target() {
        let mut s = test_state();
        s.config.schedule.enabled = true;
        s.config.schedule.target_limit = 80;
        s.schedule_window_active = true;
        s.config.active_limit = 100;
        s.config.previous_limit = 70;
        s.config.one_shot_active = true;

        let action = s.handle_power_update(100, true, true);

        assert_eq!(action, Some(PowerAction::ApplyLimit(80)));
        assert_eq!(s.config.active_limit, 80);
        assert!(!s.config.one_shot_active);
        assert!(s.limit_dirty);
    }

    #[test]
    fn one_shot_revert_outside_window_applies_previous_limit() {
        let mut s = test_state();
        s.config.active_limit = 100;
        s.config.previous_limit = 70;
        s.config.one_shot_active = true;

        let action = s.handle_power_update(100, true, true);

        assert_eq!(action, Some(PowerAction::ApplyLimit(70)));
    }

    #[test]
    fn manual_limit_during_window_cancels_it_with_in_memory_override() {
        let mut s = test_state();
        s.config.schedule.enabled = true;
        s.schedule_window_active = true;

        let _ = s.set_limit_config(70);

        assert!(!s.schedule_window_active);
        assert!(s.schedule_manual_override);
        assert_eq!(s.config.active_limit, 70);
        assert!(s
            .events
            .iter()
            .any(|e| e.contains("schedule window cancelled")));
    }

    #[test]
    fn manual_limit_outside_window_does_not_touch_schedule_state() {
        let mut s = test_state();
        s.config.schedule.enabled = true;

        let _ = s.set_limit_config(90);

        assert!(!s.schedule_window_active);
        assert!(!s.schedule_manual_override);
    }

    #[test]
    fn next_event_unix_at_under_override_arms_the_next_start_not_the_dead_end() {
        // M9f6: Monday 22:30, a manual SetLimit just cancelled the running
        // 22:00->07:00 window. The armed epoch must be Tuesday 22:00 (the
        // next Start), never Tuesday 07:00 (the cancelled window's End).
        let mut s = test_state();
        s.config.schedule = overnight_schedule();
        s.schedule_manual_override = true;

        // Monday 22:30:30 local; local midnight modeled as unix 0.
        assert_eq!(
            s.next_event_unix_at(0, 1350, 1350 * 60 + 30),
            Some((1440 + 1320) * 60)
        );

        // Same reading without the override arms the window's End — the
        // stale value the status used to report for the rest of the window.
        s.schedule_manual_override = false;
        assert_eq!(
            s.next_event_unix_at(0, 1350, 1350 * 60 + 30),
            Some((1440 + 420) * 60)
        );
    }

    #[test]
    fn set_limit_config_rearms_the_next_event_epoch_when_it_cancels_a_window() {
        let mut s = test_state();
        s.config.schedule = overnight_schedule();
        s.schedule_window_active = true;
        s.schedule_next_event_unix = 1; // stale epoch: the M9f6 symptom

        let _ = s.set_limit_config(90);

        assert!(s.schedule_manual_override);
        assert!(!s.schedule_window_active);
        assert_ne!(
            s.schedule_next_event_unix, 1,
            "the cancel branch must recompute the epoch"
        );
        // The status epoch is already corrected — equal to an override-aware
        // computation from the same wall-clock minute, before any tick runs.
        let (weekday, minutes, unix) = schedule::now_local();
        assert_eq!(
            s.schedule_next_event_unix,
            schedule::next_event_unix(weekday, minutes, unix, &s.config.schedule, true)
                .unwrap_or(0)
        );
    }

    #[test]
    fn acer_resume_charging_below_target_keeps_care_mode_enabled() {
        // F-05: a SetCharging(true) action on Acer with target 80 must map to
        // care mode ON in the HAL — resume-charging must never disable the 80%
        // ceiling. (compute_action is pure; the WMI write itself is not tested.)
        let mut s = test_state();
        s.config.active_limit = 80;
        s.update_power_fields(75, true, false); // 75%, plugged, not charging

        assert_eq!(s.compute_action(), Some(PowerAction::SetCharging(true)));
        assert!(engage_hal::vendors::acer::care_mode_for(true, 80));
    }

    #[test]
    fn custom_limit_validation_follows_the_controller_capability() {
        let acer = engage_hal::vendors::acer::AcerController::new("Nitro AN515-45");
        let asus = engage_hal::vendors::asus::AsusController::new("ROG Zephyrus G14");
        let msi = engage_hal::vendors::msi::MsiController::new("MSI");
        let thinkpad = engage_hal::vendors::lenovo::LenovoController::new("ThinkPad X1 Carbon");
        let legion = engage_hal::vendors::lenovo::LenovoController::new("Legion 5");
        let mock = engage_hal::vendors::mock::MockController::default();

        // Presets are valid everywhere.
        for p in [70u8, 80, 90, 100] {
            assert!(is_valid_limit_for(&acer, p));
            assert!(is_valid_limit_for(&asus, p));
            assert!(is_valid_limit_for(&msi, p));
            assert!(is_valid_limit_for(&thinkpad, p));
            assert!(is_valid_limit_for(&legion, p));
            assert!(is_valid_limit_for(&mock, p));
        }

        // Fixed controllers: presets only.
        assert!(!is_valid_limit_for(&acer, 85));
        assert!(!is_valid_limit_for(&legion, 85));
        assert!(!is_valid_limit_for(&mock, 85));

        // Custom-capable: in range at step increments.
        assert!(is_valid_limit_for(&asus, 55));
        assert!(is_valid_limit_for(&asus, 85));
        assert!(is_valid_limit_for(&msi, 85));
        assert!(is_valid_limit_for(&thinkpad, 85));
        // Out of range, wrong step, below min.
        assert!(!is_valid_limit_for(&asus, 51));
        assert!(!is_valid_limit_for(&asus, 101));
        assert!(!is_valid_limit_for(&asus, 57));
        assert!(!is_valid_limit_for(&thinkpad, 49));
    }

    #[test]
    fn limit_error_message_includes_the_custom_range_only_for_capable_controllers() {
        let asus = engage_hal::vendors::asus::AsusController::new("ROG");
        assert!(limit_error_message(&asus, 51).contains("50–100 step 5"));
        let acer = engage_hal::vendors::acer::AcerController::new("Nitro");
        let msg = limit_error_message(&acer, 85);
        assert!(msg.contains("70, 80, 90, or 100"), "message: {msg}");
        assert!(!msg.contains("step"), "fixed controllers get no custom hint: {msg}");
    }

    #[test]
    fn set_limit_config_accepts_custom_55_for_capable_controller_and_persists() {
        let dir = unique_test_dir("custom-limit");
        let path = dir.join("config.json");
        let mut s = ServiceState::with_config_path(
            std::sync::Arc::new(engage_hal::vendors::asus::AsusController::new(
                "ROG Zephyrus G14",
            )),
            path.clone(),
        );

        // 55 is not a preset but is a valid ASUS custom (50..=100 step 5).
        assert!(s.set_limit_config(55).is_ok());
        assert_eq!(s.config.active_limit, 55);
        assert_eq!(s.config.previous_limit, 55);
        assert!(s.limit_dirty);
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(on_disk.contains("\"active_limit\": 55"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_limit_config_rejects_custom_for_fixed_controller() {
        let mut s = test_state(); // Acer
        let err = s.set_limit_config(85).unwrap_err();
        assert!(err.contains("Invalid limit: 85%"), "message: {err}");
        assert_eq!(s.config.active_limit, AppConfig::default().active_limit);
    }

    /// FR-7 tier: an Experimental controller behaves like a non-hysteresis
    /// controller — no drain, no bypass latch, no charging toggles, even when
    /// the battery sits above the limit while plugged.
    struct ExperimentalController {
        hardware_calls: AtomicU32,
    }

    impl ChargeController for ExperimentalController {
        fn vendor_name(&self) -> &'static str {
            "Dell"
        }
        fn model_name(&self) -> &str {
            "XPS 15 9530"
        }
        fn capability_tier(&self) -> CapabilityTier {
            CapabilityTier::Experimental
        }
        fn apply_limit(&self, _target_percent: u8) -> Result<(), String> {
            self.hardware_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn set_charging_enabled(&self, _enabled: bool) -> Result<(), String> {
            self.hardware_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn supports_drain_to_threshold(&self) -> bool {
            // Even a controller that could drain must not enter drain logic.
            true
        }
        fn start_drain_to_threshold(&self) -> Result<(), String> {
            self.hardware_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn stop_drain_to_threshold(&self) -> Result<(), String> {
            self.hardware_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn experimental_tier_never_enters_hysteresis_or_drain_logic() {
        let controller = Arc::new(ExperimentalController {
            hardware_calls: AtomicU32::new(0),
        });
        let mut s = ServiceState {
            controller: controller.clone(),
            config: AppConfig::default(),
            config_path: unique_test_dir("experimental").join("config.json"),
            last_battery_pct: 0,
            is_plugged_in: false,
            is_charging: false,
            prev_plugged_in: false,
            bypass_latch: false,
            drain_active: false,
            drain_stop_pending: 0,
            limit_dirty: false,
            last_error: None,
            last_apply_unix: 0,
            events: VecDeque::new(),
            schedule_window_active: false,
            schedule_manual_override: false,
            schedule_next_event_unix: 0,
        };

        // 95% idle above the 80% limit while plugged: a FixedToggle controller
        // would latch bypass or start a drain here. Experimental must not.
        s.config.active_limit = 80;
        s.update_power_fields(95, true, false);
        assert_eq!(s.compute_action(), None);
        assert!(!s.drain_active);
        assert_eq!(s.drain_stop_pending, 0);
        assert!(!s.bypass_latch);
        assert_eq!(controller.hardware_calls.load(Ordering::SeqCst), 0);

        // Still no hardware on later updates while above the limit.
        s.update_power_fields(96, true, false);
        assert_eq!(s.compute_action(), None);
        assert_eq!(controller.hardware_calls.load(Ordering::SeqCst), 0);

        // Presets remain valid; custom limits are refused (no custom limit).
        assert!(is_valid_limit_for(controller.as_ref(), 80));
        assert!(!is_valid_limit_for(controller.as_ref(), 85));
    }
}
