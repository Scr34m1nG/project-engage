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

    fn set_charging_enabled(&self, enabled: bool) -> Result<(), String> {
        self.charging_enabled.store(enabled, Ordering::SeqCst);
        let enable_limit = !enabled;
        self.set_health_mode(enable_limit)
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
