//! Acer Battery Control WMI Controller
//! Uses Acer WMI Battery Health Mode combined with event-driven hysteresis

use crate::traits::{CapabilityTier, ChargeController};
use crate::wmi_utils::WmiConnection;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

pub struct AcerController {
    model: String,
    limit: AtomicU8,
    charging_enabled: AtomicBool,
}

impl AcerController {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            limit: AtomicU8::new(80),
            charging_enabled: AtomicBool::new(true),
        }
    }

    /// Toggle the 80% charge limit flag (uFunctionMask=1)
    fn set_health_mode(&self, enable_limit_80: bool) -> Result<(), String> {
        self.execute_battery_control(1, enable_limit_80)
    }

    /// Toggle the firmware calibration cycle (uFunctionMask=2) — the only EC
    /// mechanism that discharges the battery while the adapter stays attached.
    fn set_calibration(&self, enable: bool) -> Result<(), String> {
        self.execute_battery_control(2, enable)
    }

    fn execute_battery_control(&self, mask: u8, enable: bool) -> Result<(), String> {
        let conn = WmiConnection::connect_root_wmi()
            .map_err(|e| format!("Acer WMI connection failed: {e}"))?;
        // BatteryControl WMI method (uBatteryNo=1, uFunctionMask, uFunctionStatus=1/0)
        conn.execute_acer_battery_control(mask, enable).map(|_| ())
    }
}

impl ChargeController for AcerController {
    fn vendor_name(&self) -> &'static str {
        "Acer"
    }

    fn model_name(&self) -> &str {
        &self.model
    }

    fn capability_tier(&self) -> CapabilityTier {
        CapabilityTier::FixedToggleWithHysteresis
    }

    fn apply_limit(&self, target_percent: u8) -> Result<(), String> {
        self.limit.store(target_percent, Ordering::SeqCst);
        // Acer built-in hardware EC mode locks to 80% when enabled
        // If target < 100%, enable Health Mode (80% ceiling)
        // If target == 100% (One-Shot), disable Health Mode (full charge)
        let enable_care_mode = target_percent < 100;
        match self.set_health_mode(enable_care_mode) {
            Ok(_) => {
                println!(
                    "[engage-hal::acer] Set Acer Health Mode: {} (80% hardware limit) for target {}%",
                    enable_care_mode, target_percent
                );
                Ok(())
            }
            Err(e) => {
                eprintln!("[engage-hal::acer] WMI call error: {e}");
                Err(e)
            }
        }
    }

    /// Care-mode cap: anything below an explicit full charge is held at the
    /// 80% EC ceiling (effective 100 only for one-shot / 100 target).
    fn effective_limit_for(&self, requested: u8) -> u8 {
        if requested >= 100 {
            100
        } else {
            80
        }
    }

    fn set_charging_enabled(&self, enabled: bool) -> Result<(), String> {
        self.charging_enabled.store(enabled, Ordering::SeqCst);
        // F-05: resuming charge at a sub-100 target must KEEP care mode on
        // (the 80% EC ceiling); only an explicit full-charge target turns it
        // off. Uses the last applied limit, not the transient enabled flag.
        let limit = self.limit.load(Ordering::SeqCst);
        self.set_health_mode(care_mode_for(enabled, limit))
    }

    fn supports_drain_to_threshold(&self) -> bool {
        true
    }

    fn start_drain_to_threshold(&self) -> Result<(), String> {
        self.set_calibration(true)
    }

    fn stop_drain_to_threshold(&self) -> Result<(), String> {
        self.set_calibration(false)
    }
}

/// Whether Acer care mode (the 80% EC ceiling) must be ON for a charging
/// transition at the given target. F-05: resuming charge below an explicit
/// 100% target must KEEP care mode on — only a full-charge target
/// (one-shot / 100 limit) turns it off.
pub fn care_mode_for(charging_enabled: bool, limit: u8) -> bool {
    if !charging_enabled {
        true
    } else {
        limit < 100
    }
}

#[cfg(test)]
mod tests {
    use super::{care_mode_for, AcerController};
    use crate::traits::ChargeController;

    #[test]
    fn care_mode_mapping_keeps_the_80_ceiling_except_explicit_full_charge() {
        assert!(care_mode_for(false, 80), "hold/stop keeps care mode on");
        assert!(care_mode_for(true, 80), "F-05: resume at the 80 ceiling keeps care mode on");
        assert!(!care_mode_for(true, 100), "explicit full charge turns care mode off");
        assert!(care_mode_for(false, 100), "stop keeps care mode on");
    }

    #[test]
    fn acer_is_fixed_toggle_with_80_cap_effective_limit() {
        let c = AcerController::new("Nitro AN515-45");
        assert!(!c.supports_custom_limit());
        assert_eq!((c.min_limit(), c.max_limit(), c.step()), (70, 90, 10));
        // Care-mode cap: anything below an explicit full charge is 80.
        assert_eq!(c.effective_limit_for(70), 80);
        assert_eq!(c.effective_limit_for(80), 80);
        assert_eq!(c.effective_limit_for(85), 80);
        assert_eq!(c.effective_limit_for(90), 80);
        assert_eq!(c.effective_limit_for(100), 100);
        // No firmware read-back path; never fabricated.
        assert_eq!(c.read_limit(), None);
    }
}
