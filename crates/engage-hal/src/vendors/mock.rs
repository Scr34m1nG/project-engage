//! Mock / Fallback Controller for Testing and VM/Desktop Environments

use crate::traits::{CapabilityTier, ChargeController};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

pub struct MockController {
    vendor: String,
    model: String,
    limit: AtomicU8,
    charging_enabled: AtomicBool,
}

impl MockController {
    pub fn new(vendor: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            vendor: vendor.into(),
            model: model.into(),
            limit: AtomicU8::new(80),
            charging_enabled: AtomicBool::new(true),
        }
    }

    pub fn current_limit(&self) -> u8 {
        self.limit.load(Ordering::Relaxed)
    }

    pub fn is_charging_enabled(&self) -> bool {
        self.charging_enabled.load(Ordering::Relaxed)
    }
}

impl Default for MockController {
    fn default() -> Self {
        Self::new("Generic / Desktop PC", "Simulation Mode")
    }
}

impl ChargeController for MockController {
    fn vendor_name(&self) -> &'static str {
        "Mock/Simulator"
    }

    fn model_name(&self) -> &str {
        &self.model
    }

    fn capability_tier(&self) -> CapabilityTier {
        CapabilityTier::Simulated
    }

    fn apply_limit(&self, target_percent: u8) -> Result<(), String> {
        self.limit.store(target_percent, Ordering::SeqCst);
        println!(
            "[engage-hal::mock] Applied charging limit: {}% on {} ({})",
            target_percent, self.vendor, self.model
        );
        Ok(())
    }

    fn set_charging_enabled(&self, enabled: bool) -> Result<(), String> {
        self.charging_enabled.store(enabled, Ordering::SeqCst);
        println!(
            "[engage-hal::mock] Set charging enabled: {} on {} ({})",
            enabled, self.vendor, self.model
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mock_controller() {
        let mock = MockController::new("TestVendor", "TestModel");
        assert_eq!(mock.capability_tier(), CapabilityTier::Simulated);
        assert_eq!(mock.current_limit(), 80);

        mock.apply_limit(70).unwrap();
        assert_eq!(mock.current_limit(), 70);

        mock.set_charging_enabled(false).unwrap();
        assert!(!mock.is_charging_enabled());
    }

    #[test]
    fn mock_is_fixed_toggle_with_passthrough_effective() {
        let mock = MockController::default();
        assert!(!mock.supports_custom_limit());
        assert_eq!((mock.min_limit(), mock.max_limit(), mock.step()), (70, 90, 10));
        assert_eq!(mock.effective_limit_for(55), 55);
        assert_eq!(mock.effective_limit_for(100), 100);
        assert_eq!(mock.read_limit(), None);
    }
}
