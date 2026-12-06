//! Project Engage - Hardware Abstraction Layer & SMBIOS Detection

pub mod detector;
pub mod traits;
pub mod vendors;
pub mod wmi_utils;

pub use detector::{detect_controller, detect_controller_from_info, read_smbios_from_registry, SmbiosInfo};
pub use traits::{CapabilityTier, ChargeController};
pub use vendors::*;
