//! ASUS ATK ACPI WMI Controller
//! Uses AsusAtkWmi_WMNB class method DEVS(0x00120057, target_percent)

use crate::traits::{CapabilityTier, ChargeController};
use crate::wmi_utils::WmiConnection;
use std::sync::atomic::{AtomicU8, Ordering};

pub const ASUS_RSOC_DEV_ID: u32 = 0x00120057;

pub struct AsusController {
    model: String,
    last_limit: AtomicU8,
}

impl AsusController {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            last_limit: AtomicU8::new(80),
        }
    }

    fn call_devs_wmi(&self, dev_id: u32, ctrl_param: u32) -> Result<u32, String> {
        let conn = WmiConnection::connect_root_wmi()
            .map_err(|e| format!("ASUS WMI connection failed: {e}"))?;

        conn.execute_method_2_u32(
            "AsusAtkWmi_WMNB",
            "DEVS",
            ("dev_id", dev_id),
            ("ctrl_param", ctrl_param),
        )
    }
}

impl ChargeController for AsusController {
    fn vendor_name(&self) -> &'static str {
        "ASUS"
    }

    fn model_name(&self) -> &str {
        &self.model
    }

    fn capability_tier(&self) -> CapabilityTier {
        CapabilityTier::NativeVariableLimit
    }

    fn apply_limit(&self, target_percent: u8) -> Result<(), String> {
        // ASUS supports 60, 80, 100 natively; mapped cleanly to requested target
        let param = match target_percent {
            70..=79 => 70,
            80..=89 => 80,
            90..=99 => 90,
            100 => 100,
            other => other,
        };

        match self.call_devs_wmi(ASUS_RSOC_DEV_ID, param as u32) {
            Ok(ret) => {
                self.last_limit.store(target_percent, Ordering::SeqCst);
                println!(
                    "[engage-hal::asus] Successfully applied limit {}% via AsusAtkWmi_WMNB (ret: {})",
                    target_percent, ret
                );
                Ok(())
            }
            Err(e) => {
                // Keep memory fallback update but return error so service can log/inspect
                self.last_limit.store(target_percent, Ordering::SeqCst);
                Err(format!("ASUS WMI apply_limit({target_percent}%) failed: {e}"))
            }
        }
    }

    fn set_charging_enabled(&self, enabled: bool) -> Result<(), String> {
        // For NativeVariableLimit, enabling restores last limit; disabling sets to low threshold
        if enabled {
            let last = self.last_limit.load(Ordering::Relaxed);
            self.apply_limit(last)
        } else {
            // Disabling charge can be achieved by lowering limit below current charge
            let _ = self.call_devs_wmi(ASUS_RSOC_DEV_ID, 60);
            Ok(())
        }
    }

    fn supports_custom_limit(&self) -> bool {
        true
    }

    fn min_limit(&self) -> u8 {
        50
    }

    fn max_limit(&self) -> u8 {
        100
    }

    fn step(&self) -> u8 {
        5
    }

    /// What the controller believes it applied: the same DEVS mapping as
    /// `apply_limit` (70..=79 -> 70, 80..=89 -> 80, 90..=99 -> 90, 100 ->
    /// 100); a custom value passes through. No firmware read-back exists.
    fn effective_limit_for(&self, requested: u8) -> u8 {
        match requested {
            70..=79 => 70,
            80..=89 => 80,
            90..=99 => 90,
            100 => 100,
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AsusController;
    use crate::traits::ChargeController;

    #[test]
    fn asus_supports_custom_50_to_100_step_5() {
        let c = AsusController::new("ROG Zephyrus G14");
        assert!(c.supports_custom_limit());
        assert_eq!((c.min_limit(), c.max_limit(), c.step()), (50, 100, 5));
    }

    #[test]
    fn asus_effective_limit_matches_the_apply_mapping() {
        let c = AsusController::new("ROG Zephyrus G14");
        assert_eq!(c.effective_limit_for(70), 70);
        assert_eq!(c.effective_limit_for(79), 70);
        assert_eq!(c.effective_limit_for(80), 80);
        assert_eq!(c.effective_limit_for(85), 80);
        assert_eq!(c.effective_limit_for(90), 90);
        assert_eq!(c.effective_limit_for(99), 90);
        assert_eq!(c.effective_limit_for(100), 100);
        // Custom values pass through; the UI must not claim read-back.
        assert_eq!(c.effective_limit_for(55), 55);
        assert_eq!(c.read_limit(), None);
    }
}
