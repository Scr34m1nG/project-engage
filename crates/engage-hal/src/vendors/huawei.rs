//! Huawei / Honor charge controller — EXPERIMENTAL, detection-only (FR-7.5).
//!
//! No documented charge-limit WMI interface exists for Huawei/Honor, so the
//! probe always fails and detection falls back to the Mock controller whose
//! model names the vendor. The controller type exists so diagnostics and the
//! vendor matrix can name it if a documented interface ever appears.

use crate::traits::{CapabilityTier, ChargeController};

pub struct HuaweiController {
    model: String,
}

impl HuaweiController {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
        }
    }
}

/// Detection-only probe (FR-7.4): no documented charge-limit WMI interface,
/// so nothing is queried and no class name is invented.
pub fn probe() -> Result<(), String> {
    Err("no documented charge-limit WMI interface".to_string())
}

impl ChargeController for HuaweiController {
    fn vendor_name(&self) -> &'static str {
        "Huawei"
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
    fn huawei_probe_has_no_documented_interface() {
        assert_eq!(
            probe(),
            Err("no documented charge-limit WMI interface".to_string())
        );
    }

    #[test]
    fn huawei_is_experimental_and_refuses_every_write() {
        let c = HuaweiController::new("MateBook 14");
        assert_eq!(c.vendor_name(), "Huawei");
        assert_eq!(c.model_name(), "MateBook 14");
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
