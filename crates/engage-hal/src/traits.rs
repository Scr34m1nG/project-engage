//! ChargeController Trait and Capability Tiers

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityTier {
    /// Hardware EC supports direct variable percentage limit (e.g. 70%, 80%, 90%, 100%)
    NativeVariableLimit,
    /// Hardware EC only supports fixed threshold or on/off toggle;
    /// requires dynamic event-driven hysteresis (e.g. stop at target %, resume at target - 5%)
    FixedToggleWithHysteresis,
    /// Simulation mode when running on unsupported hardware, desktop PC, or in tests/VMs
    Simulated,
}

impl std::fmt::Display for CapabilityTier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CapabilityTier::NativeVariableLimit => write!(f, "NativeVariableLimit"),
            CapabilityTier::FixedToggleWithHysteresis => write!(f, "FixedToggleWithHysteresis"),
            CapabilityTier::Simulated => write!(f, "Simulated"),
        }
    }
}

/// Common trait for all laptop vendor charge controllers
pub trait ChargeController: Send + Sync {
    /// Vendor identification (e.g. "ASUS", "Lenovo", "MSI", "Acer", "Mock")
    fn vendor_name(&self) -> &'static str;

    /// Specific model name detected via SMBIOS (e.g. "ROG Zephyrus G14", "Nitro AN515-45")
    fn model_name(&self) -> &str;

    /// Capability tier of the hardware controller
    fn capability_tier(&self) -> CapabilityTier;

    /// Apply battery charge threshold limit (70, 80, 90, or 100)
    fn apply_limit(&self, target_percent: u8) -> Result<(), String>;

    /// Enable or disable charging (used for hysteresis in FixedToggleWithHysteresis)
    fn set_charging_enabled(&self, enabled: bool) -> Result<(), String>;

    /// Whether this controller can force the battery to discharge while the
    /// adapter stays attached (drain to threshold). Default: not supported.
    fn supports_drain_to_threshold(&self) -> bool {
        false
    }

    /// Start discharging the battery while AC is attached. Only valid when
    /// `supports_drain_to_threshold()` is true.
    fn start_drain_to_threshold(&self) -> Result<(), String> {
        Err("drain to threshold not supported by this controller".to_string())
    }

    /// Stop the discharge and return the hardware to normal charge limiting.
    fn stop_drain_to_threshold(&self) -> Result<(), String> {
        Err("drain to threshold not supported by this controller".to_string())
    }
}
