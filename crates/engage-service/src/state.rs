//! Service State and Persistent Configuration Management
//!
//! This module owns configuration and decisions only. It never talks to the
//! hardware: every `ChargeController` call happens on the single hardware
//! executor (`crate::hardware`).

use engage_hal::traits::{CapabilityTier, ChargeController};
use engage_ipc::{is_valid_limit, AppConfig, DRAIN_TRIGGER_MARGIN_PCT, DEFAULT_CONFIG_PATH};
use std::fs;
use std::sync::Arc;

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
}

impl ServiceState {
    /// Loads config only. Hardware is never touched here: the loaded config
    /// starts `limit_dirty`, so the executor's first Reconcile applies it.
    pub fn new(controller: Arc<dyn ChargeController>) -> Self {
        let config = Self::load_config();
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
        }
    }

    /// Load config from C:\ProgramData\ProjectEngage\config.json or create default
    pub fn load_config() -> AppConfig {
        if let Ok(data) = fs::read_to_string(config_path()) {
            if let Ok(cfg) = serde_json::from_str::<AppConfig>(&data) {
                return cfg;
            }
        }
        let default_cfg = AppConfig::default();
        let _ = Self::save_config_file(&default_cfg);
        default_cfg
    }

    pub fn save_config(&self) -> Result<(), String> {
        Self::save_config_file(&self.config)
    }

    fn save_config_file(cfg: &AppConfig) -> Result<(), String> {
        let path = config_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let json = serde_json::to_string_pretty(cfg)
            .map_err(|e| format!("Failed to serialize config: {e}"))?;
        fs::write(path, json).map_err(|e| format!("Failed to write config file: {e}"))?;
        Ok(())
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
    pub fn set_limit_config(&mut self, percent: u8) -> Result<(), String> {
        if !is_valid_limit(percent) {
            return Err(format!("Invalid limit: {percent}%. Must be 70, 80, 90, or 100."));
        }
        self.cancel_drain_intent();
        self.bypass_latch = false;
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
            println!(
                "[engage-service::state] One-Shot 100% activated (previous limit was {}%)",
                self.config.previous_limit
            );
        } else {
            self.config.active_limit = self.config.previous_limit;
            self.config.one_shot_active = false;
            println!(
                "[engage-service::state] One-Shot 100% disabled, reverted to {}%",
                self.config.active_limit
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
            println!(
                "[engage-service::state] One-Shot full condition satisfied (pct={}, plugged={}). Reverting to previous limit: {}%",
                pct, plugged_in, self.config.previous_limit
            );
            let prev = self.config.previous_limit;
            self.config.active_limit = prev;
            self.config.one_shot_active = false;
            self.limit_dirty = true;
            self.cancel_drain_intent();
            self.bypass_latch = false;
            let _ = self.save_config();
            return Some(PowerAction::ApplyLimit(prev));
        }

        // Rule FR-3 / FR-2: FixedToggleWithHysteresis — latch bypass at target,
        // and drain the battery back down when it sits above the limit.
        if self.controller.capability_tier() == CapabilityTier::FixedToggleWithHysteresis {
            if !plugged_in {
                self.bypass_latch = false;
                if self.drain_active {
                    self.drain_active = false;
                    return Some(PowerAction::StopDrain);
                }
                return None;
            }
            // One-Shot wants a full charge; a drain would fight it.
            if self.config.one_shot_active {
                if self.drain_active {
                    self.drain_active = false;
                    return Some(PowerAction::StopDrain);
                }
                return None;
            }
            let target = self.config.active_limit;
            if self.drain_active {
                if pct <= target {
                    self.bypass_latch = false;
                    self.drain_active = false;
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

/// Persistent config location. Tests never touch the real ProgramData file:
/// they read and write a temp path instead, so `cargo test` cannot clobber an
/// installed service's settings.
fn config_path() -> std::path::PathBuf {
    if cfg!(test) {
        std::env::temp_dir().join("engage-service-test-config.json")
    } else {
        std::path::PathBuf::from(DEFAULT_CONFIG_PATH)
    }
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
        }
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
        let s = ServiceState::new(controller.clone());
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
}
