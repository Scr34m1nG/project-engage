//! Lenovo Controller
//! Supports ThinkPad (NativeVariableLimit) and Legion / IdeaPad / LOQ (FixedToggleWithHysteresis)

use crate::traits::{CapabilityTier, ChargeController};
use crate::wmi_utils::WmiConnection;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

pub struct LenovoController {
    model: String,
    is_thinkpad: bool,
    limit: AtomicU8,
    charging_enabled: AtomicBool,
}

impl LenovoController {
    pub fn new(model: impl Into<String>) -> Self {
        let model_str = model.into();
        let is_thinkpad = model_str.to_lowercase().contains("thinkpad");
        Self {
            model: model_str,
            is_thinkpad,
            limit: AtomicU8::new(80),
            charging_enabled: AtomicBool::new(true),
        }
    }

    /// Set Conservation Mode for IdeaPad / Legion / LOQ
    fn set_conservation_mode(&self, enabled: bool) -> Result<(), String> {
        let conn = WmiConnection::connect_root_wmi()
            .map_err(|e| format!("Lenovo WMI connection failed: {e}"))?;

        // Lenovo VPC / Gamezone ACPI WMI method
        conn.execute_method_1_bool(
            "Lenovo_VpcMethod",
            "SetConservationMode",
            ("Enable", enabled),
        ).or_else(|_| {
            // Alternative Lenovo WMI class
            conn.execute_method_1_u32(
                "LENOVO_GAMEZONE_DATA",
                "SetConservationMode",
                ("Data", if enabled { 1 } else { 0 }),
            ).map(|_| ())
        })
    }

    /// Set Start/Stop threshold for ThinkPad
    fn set_thinkpad_thresholds(&self, stop_pct: u8, start_pct: u8) -> Result<(), String> {
        let conn = WmiConnection::connect_root_wmi()
            .map_err(|e| format!("Lenovo WMI connection failed: {e}"))?;

        conn.execute_method_2_u32(
            "LENOVO_BATTERY",
            "SetChargeThreshold",
            ("StopThreshold", stop_pct as u32),
            ("StartThreshold", start_pct as u32),
        ).map(|_| ())
    }
}

impl ChargeController for LenovoController {
    fn vendor_name(&self) -> &'static str {
        "Lenovo"
    }

    fn model_name(&self) -> &str {
        &self.model
    }

    fn capability_tier(&self) -> CapabilityTier {
        if self.is_thinkpad {
            CapabilityTier::NativeVariableLimit
        } else {
            CapabilityTier::FixedToggleWithHysteresis
        }
    }

    fn apply_limit(&self, target_percent: u8) -> Result<(), String> {
        self.limit.store(target_percent, Ordering::SeqCst);

        if self.is_thinkpad {
            let start_percent = target_percent.saturating_sub(5);
            match self.set_thinkpad_thresholds(target_percent, start_percent) {
                Ok(_) => {
                    println!(
                        "[engage-hal::lenovo] Applied ThinkPad thresholds: Stop {}%, Start {}%",
                        target_percent, start_percent
                    );
                    Ok(())
                }
                Err(e) => Err(format!("ThinkPad threshold failed: {e}")),
            }
        } else {
            // For IdeaPad/Legion: If target is <= 80%, enable conservation mode. If 100%, disable it.
            let enable_conservation = target_percent < 100;
            match self.set_conservation_mode(enable_conservation) {
                Ok(_) => {
                    println!(
                        "[engage-hal::lenovo] IdeaPad/Legion conservation mode set to: {}",
                        enable_conservation
                    );
                    Ok(())
                }
                Err(e) => Err(format!("Lenovo Conservation Mode failed: {e}")),
            }
        }
    }

    fn set_charging_enabled(&self, enabled: bool) -> Result<(), String> {
        self.charging_enabled.store(enabled, Ordering::SeqCst);
        if self.is_thinkpad {
            let target = self.limit.load(Ordering::Relaxed);
            if enabled {
                self.apply_limit(target)
            } else {
                self.set_thinkpad_thresholds(50, 45)
            }
        } else {
            // Inverted: enabling conservation mode stops charging when near threshold
            let conservation_on = !enabled;
            self.set_conservation_mode(conservation_on)
        }
    }

    fn supports_custom_limit(&self) -> bool {
        self.is_thinkpad
    }

    fn min_limit(&self) -> u8 {
        if self.is_thinkpad {
            50
        } else {
            70
        }
    }

    fn max_limit(&self) -> u8 {
        if self.is_thinkpad {
            100
        } else {
            90
        }
    }

    fn step(&self) -> u8 {
        if self.is_thinkpad {
            5
        } else {
            10
        }
    }

    /// ThinkPad reports the requested threshold; Legion/IdeaPad conservation
    /// mode is a fixed 80% ceiling (100 only for an explicit full charge).
    fn effective_limit_for(&self, requested: u8) -> u8 {
        if self.is_thinkpad {
            requested
        } else if requested >= 100 {
            100
        } else {
            80
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LenovoController;
    use crate::traits::ChargeController;

    #[test]
    fn thinkpad_supports_custom_50_to_100_step_5() {
        let c = LenovoController::new("ThinkPad X1 Carbon");
        assert!(c.supports_custom_limit());
        assert_eq!((c.min_limit(), c.max_limit(), c.step()), (50, 100, 5));
        assert_eq!(c.effective_limit_for(85), 85);
        assert_eq!(c.read_limit(), None);
    }

    #[test]
    fn legion_ideapad_is_fixed_80_cap() {
        let c = LenovoController::new("Legion 5");
        assert!(!c.supports_custom_limit());
        assert_eq!((c.min_limit(), c.max_limit(), c.step()), (70, 90, 10));
        assert_eq!(c.effective_limit_for(70), 80);
        assert_eq!(c.effective_limit_for(85), 80);
        assert_eq!(c.effective_limit_for(100), 100);
        assert_eq!(c.read_limit(), None);
    }
}
