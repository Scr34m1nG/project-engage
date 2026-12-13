//! HP charge controller — EXPERIMENTAL, probe-only (FR-7.5).
//!
//! Detection probes the HP BIOS setting WMI interface read-only. The
//! charge-limit write path is not verified on real hardware, so every
//! mutating method refuses instead of performing an unverified BIOS/EC write.

use crate::traits::{CapabilityTier, ChargeController};
use crate::wmi_utils::WmiConnection;

pub struct HpController {
    model: String,
}

impl HpController {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
        }
    }
}

/// Read-only probe (FR-7.4): succeeds only when the HP BIOS setting WMI
/// class can be queried. Never writes.
pub fn probe() -> Result<(), String> {
    let conn = WmiConnection::connect_namespace(r"root\wmi")?;
    conn.query_class_exists("HPBIOSSettingInterface")
}

impl ChargeController for HpController {
    fn vendor_name(&self) -> &'static str {
        "HP"
    }

    fn model_name(&self) -> &str {
        &self.model
    }

    fn capability_tier(&self) -> CapabilityTier {
        CapabilityTier::Experimental
    }

    fn apply_limit(&self, _target_percent: u8) -> Result<(), String> {
        Err("experimental vendor: write path not verified".to_string())
    }

    fn set_charging_enabled(&self, _enabled: bool) -> Result<(), String> {
        Err("experimental vendor: write path not verified".to_string())
    }

    fn start_drain_to_threshold(&self) -> Result<(), String> {
        Err("experimental vendor: write path not verified".to_string())
    }

    fn stop_drain_to_threshold(&self) -> Result<(), String> {
        Err("experimental vendor: write path not verified".to_string())
    }

    fn supports_custom_limit(&self) -> bool {
        false
    }

    fn read_limit(&self) -> Option<u8> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::ChargeController;

    #[test]
    fn hp_is_experimental_and_refuses_every_write() {
        let c = HpController::new("HP ProBook 450 G10");
        assert_eq!(c.vendor_name(), "HP");
        assert_eq!(c.model_name(), "HP ProBook 450 G10");
        assert_eq!(c.capability_tier(), CapabilityTier::Experimental);
        assert!(!c.supports_custom_limit());
        assert_eq!(c.read_limit(), None);
        assert!(!c.supports_drain_to_threshold());
        let refused = Err("experimental vendor: write path not verified".to_string());
        assert_eq!(c.apply_limit(80), refused);
        assert_eq!(c.set_charging_enabled(true), refused);
        assert_eq!(c.start_drain_to_threshold(), refused);
        assert_eq!(c.stop_drain_to_threshold(), refused);
    }
}
