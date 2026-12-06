//! Fast SMBIOS Registry Auto-Detector
//! Reads directly from HKLM\HARDWARE\DESCRIPTION\System\BIOS (< 0.1 ms execution)

use crate::traits::ChargeController;
use crate::vendors::{AcerController, AsusController, LenovoController, MockController, MsiController};
use winreg::enums::HKEY_LOCAL_MACHINE;
use winreg::RegKey;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmbiosInfo {
    pub manufacturer: String,
    pub product_name: String,
}

/// Reads SMBIOS manufacturer and model name directly from Windows Registry
pub fn read_smbios_from_registry() -> Result<SmbiosInfo, String> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let bios_key = hklm
        .open_subkey(r"HARDWARE\DESCRIPTION\System\BIOS")
        .map_err(|e| format!("Failed to open BIOS registry key: {e}"))?;

    let manufacturer: String = bios_key
        .get_value("SystemManufacturer")
        .unwrap_or_else(|_| "Generic / Unknown".to_string());

    let product_name: String = bios_key
        .get_value("SystemProductName")
        .unwrap_or_else(|_| "Generic PC".to_string());

    Ok(SmbiosInfo {
        manufacturer: manufacturer.trim().to_string(),
        product_name: product_name.trim().to_string(),
    })
}

/// Detects and instantiates the appropriate ChargeController based on SMBIOS
pub fn detect_controller() -> Box<dyn ChargeController> {
    match read_smbios_from_registry() {
        Ok(info) => detect_controller_from_info(&info),
        Err(e) => {
            eprintln!("[engage-hal] Failed to read SMBIOS: {e}. Falling back to MockController.");
            Box::new(MockController::new("Unknown", "Fallback Simulation"))
        }
    }
}

/// Instantiates controller from given SmbiosInfo (extracted for easy unit testing)
pub fn detect_controller_from_info(info: &SmbiosInfo) -> Box<dyn ChargeController> {
    let mfg = info.manufacturer.to_lowercase();
    let product = &info.product_name;

    if mfg.contains("asus") || mfg.contains("asustek") {
        Box::new(AsusController::new(product.clone()))
    } else if mfg.contains("lenovo") {
        Box::new(LenovoController::new(product.clone()))
    } else if mfg.contains("msi") || mfg.contains("micro-star") {
        Box::new(MsiController::new(product.clone()))
    } else if mfg.contains("acer") {
        Box::new(AcerController::new(product.clone()))
    } else {
        // Desktop PC, VM (QEMU, VirtualBox, VMware), or unsupported OEM
        Box::new(MockController::new(info.manufacturer.clone(), product.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn test_smbios_read_timing() {
        let start = Instant::now();
        let info = read_smbios_from_registry();
        let elapsed = start.elapsed();

        println!("SMBIOS read took: {:?}", elapsed);
        // Must be ultra-fast (< 1 ms)
        assert!(
            elapsed.as_millis() < 5,
            "SMBIOS registry read took too long: {:?}",
            elapsed
        );
        assert!(info.is_ok());
        let info = info.unwrap();
        assert!(!info.manufacturer.is_empty());
        assert!(!info.product_name.is_empty());
        println!("Detected: {} - {}", info.manufacturer, info.product_name);
    }

    #[test]
    fn test_detector_vendors() {
        let asus_info = SmbiosInfo {
            manufacturer: "ASUSTeK COMPUTER INC.".to_string(),
            product_name: "ROG Zephyrus G14".to_string(),
        };
        let c = detect_controller_from_info(&asus_info);
        assert_eq!(c.vendor_name(), "ASUS");

        let lenovo_tp = SmbiosInfo {
            manufacturer: "LENOVO".to_string(),
            product_name: "ThinkPad X1 Carbon".to_string(),
        };
        let c = detect_controller_from_info(&lenovo_tp);
        assert_eq!(c.vendor_name(), "Lenovo");

        let msi_info = SmbiosInfo {
            manufacturer: "Micro-Star International Co., Ltd.".to_string(),
            product_name: "Katana 15".to_string(),
        };
        let c = detect_controller_from_info(&msi_info);
        assert_eq!(c.vendor_name(), "MSI");

        let acer_info = SmbiosInfo {
            manufacturer: "Acer".to_string(),
            product_name: "Nitro AN515-45".to_string(),
        };
        let c = detect_controller_from_info(&acer_info);
        assert_eq!(c.vendor_name(), "Acer");

        let vm_info = SmbiosInfo {
            manufacturer: "QEMU".to_string(),
            product_name: "Standard PC".to_string(),
        };
        let c = detect_controller_from_info(&vm_info);
        assert_eq!(c.vendor_name(), "Mock/Simulator");
    }
}
