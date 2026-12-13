//! MSI EC WMI Controller
//! Uses MSI_WMI / EC Battery Threshold registers (0xEF / 0xD7) with bit 7 active (target_percent + 0x80)

use crate::traits::{CapabilityTier, ChargeController};
use crate::wmi_utils::WmiConnection;
use std::sync::atomic::{AtomicU8, Ordering};

pub struct MsiController {
    model: String,
    limit: AtomicU8,
}

impl MsiController {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            limit: AtomicU8::new(80),
        }
    }

    fn set_msi_ec_limit(&self, target_percent: u8) -> Result<(), String> {
        let conn = WmiConnection::connect_root_wmi()
            .map_err(|e| format!("MSI WMI connection failed: {e}"))?;

        // MSI uses bit 7 (0x80) + target percentage
        let encoded_val = (target_percent as u32) | 0x80;

        conn.execute_method_2_u32(
            "MSI_WMI",
            "SetBatteryThreshold",
            ("Register", 0xEF),
            ("Value", encoded_val),
        ).or_else(|_| {
            conn.execute_method_1_u32(
                "MSI_WMI",
                "SetBatteryStopThreshold",
                ("Threshold", encoded_val),
            )
        }).map(|_| ())
    }
}

impl ChargeController for MsiController {
    fn vendor_name(&self) -> &'static str {
        "MSI"
    }

    fn model_name(&self) -> &str {
        &self.model
    }

    fn capability_tier(&self) -> CapabilityTier {
        CapabilityTier::NativeVariableLimit
    }

    fn apply_limit(&self, target_percent: u8) -> Result<(), String> {
        self.limit.store(target_percent, Ordering::SeqCst);
        match self.set_msi_ec_limit(target_percent) {
            Ok(_) => {
                println!(
                    "[engage-hal::msi] Successfully applied limit {}% via MSI_WMI",
                    target_percent
                );
                Ok(())
            }
            Err(e) => Err(format!("MSI WMI apply_limit({target_percent}%) failed: {e}")),
        }
    }

    fn set_charging_enabled(&self, enabled: bool) -> Result<(), String> {
        if enabled {
            let last = self.limit.load(Ordering::Relaxed);
            self.apply_limit(last)
        } else {
            let _ = self.set_msi_ec_limit(50);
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
}

#[cfg(test)]
mod tests {
    use super::MsiController;
    use crate::traits::ChargeController;

    #[test]
    fn msi_supports_custom_50_to_100_step_5_with_passthrough_effective() {
        let c = MsiController::new("MSI");
        assert!(c.supports_custom_limit());
        assert_eq!((c.min_limit(), c.max_limit(), c.step()), (50, 100, 5));
        assert_eq!(c.effective_limit_for(55), 55);
        assert_eq!(c.effective_limit_for(85), 85);
        assert_eq!(c.read_limit(), None);
    }
}
