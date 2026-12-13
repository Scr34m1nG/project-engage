//! Fast SMBIOS Registry Auto-Detector
//! Reads directly from HKLM\HARDWARE\DESCRIPTION\System\BIOS (< 0.1 ms execution)

use crate::traits::ChargeController;
use crate::vendors::{
    AcerController, AsusController, DellController, HpController, HuaweiController,
    LenovoController, MockController, MsiController, XiaomiController,
};
use engage_ipc::AppConfig;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use winreg::enums::HKEY_LOCAL_MACHINE;
use winreg::RegKey;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmbiosInfo {
    pub manufacturer: String,
    pub product_name: String,
}

/// FR-7.3: the longest a read-only vendor probe may stall detection. A probe
/// that outlives this is abandoned and detection falls back to the Mock
/// controller, so startup can never hang (FR-2).
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Experimental vendor candidates gated behind `AppConfig.experimental_vendors`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExperimentalVendor {
    Dell,
    Hp,
    Huawei,
    Xiaomi,
}

/// Runs `probe` on a spawned thread and waits at most `timeout` for the
/// result. A probe that outlives the timeout is abandoned; a panicking or
/// vanished thread is reported as a failure, never as success.
pub fn bounded_probe<F>(probe: F, timeout: Duration) -> Result<(), String>
where
    F: FnOnce() -> Result<(), String> + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(probe());
    });
    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // shortcut: the timed-out probe thread is abandoned, not killed —
            // a thread blocked in a WMI COM call cannot be cancelled. Upgrade
            // to a cancellable probe only if WMI ever exposes one.
            Err("probe timed out".to_string())
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Err("probe thread failed".to_string()),
    }
}

/// FR-7.1 gate: the experimental-vendor flag from the same config file and
/// schema version the service uses. A missing or unparsable file is the
/// default (off) — detection must never fail or hang on config state.
fn experimental_vendors_enabled() -> bool {
    std::fs::read_to_string(engage_ipc::DEFAULT_CONFIG_PATH)
        .ok()
        .and_then(|raw| serde_json::from_str::<AppConfig>(&raw).ok())
        .map(|cfg| cfg.experimental_vendors)
        .unwrap_or(false)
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

/// Detects and instantiates the appropriate ChargeController based on SMBIOS.
/// Production entry point: loads the experimental-vendor gate from the config
/// and runs the vendor probes bounded by PROBE_TIMEOUT.
pub fn detect_controller() -> Box<dyn ChargeController> {
    detect_controller_with_flag(experimental_vendors_enabled())
}

/// Detection with the gate already loaded. The service loads its config once
/// at startup and passes the flag here (same path/schema as
/// `experimental_vendors_enabled`); every other caller goes through
/// `detect_controller`, which loads the flag itself.
pub fn detect_controller_with_flag(experimental: bool) -> Box<dyn ChargeController> {
    match read_smbios_from_registry() {
        Ok(info) => detect_controller_from_info_experimental(&info, experimental, &production_probe),
        Err(e) => {
            eprintln!("[engage-hal] Failed to read SMBIOS: {e}. Falling back to MockController.");
            Box::new(MockController::new("Unknown", "Fallback Simulation"))
        }
    }
}

/// The production probe: dispatches to the vendor module's read-only probe,
/// bounded by PROBE_TIMEOUT (FR-7.3). Tests inject fakes instead — no WMI.
fn production_probe(vendor: ExperimentalVendor) -> Result<(), String> {
    match vendor {
        ExperimentalVendor::Dell => bounded_probe(crate::vendors::dell::probe, PROBE_TIMEOUT),
        ExperimentalVendor::Hp => bounded_probe(crate::vendors::hp::probe, PROBE_TIMEOUT),
        ExperimentalVendor::Huawei => bounded_probe(crate::vendors::huawei::probe, PROBE_TIMEOUT),
        ExperimentalVendor::Xiaomi => bounded_probe(crate::vendors::xiaomi::probe, PROBE_TIMEOUT),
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

/// Flag-aware detection (FR-7). Flag off: exactly `detect_controller_from_info`.
/// Flag on: Dell, HP, Huawei/Honor, and Xiaomi/Redmi manufacturers (matched
/// case-insensitively) run the injected read-only probe — `Ok` builds that
/// vendor's Experimental controller, `Err` falls back to a MockController
/// whose model names the vendor and the reason
/// (`"<product> (<Vendor>: <reason>)"`). Legacy vendors (Acer, ASUS, Lenovo,
/// MSI) and unknown manufacturers keep today's behavior.
pub fn detect_controller_from_info_experimental(
    info: &SmbiosInfo,
    experimental: bool,
    probe: &dyn Fn(ExperimentalVendor) -> Result<(), String>,
) -> Box<dyn ChargeController> {
    if !experimental {
        return detect_controller_from_info(info);
    }

    let mfg = info.manufacturer.to_lowercase();
    let product = &info.product_name;

    if mfg.contains("dell") {
        match probe(ExperimentalVendor::Dell) {
            Ok(()) => Box::new(DellController::new(product.clone())),
            Err(reason) => experimental_fallback(info, "Dell", &reason),
        }
    } else if mfg.contains("hp") || mfg.contains("hewlett") {
        match probe(ExperimentalVendor::Hp) {
            Ok(()) => Box::new(HpController::new(product.clone())),
            Err(reason) => experimental_fallback(info, "HP", &reason),
        }
    } else if mfg.contains("huawei") || mfg.contains("honor") {
        match probe(ExperimentalVendor::Huawei) {
            Ok(()) => Box::new(HuaweiController::new(product.clone())),
            Err(reason) => experimental_fallback(info, "Huawei", &reason),
        }
    } else if mfg.contains("xiaomi") || mfg.contains("redmi") {
        match probe(ExperimentalVendor::Xiaomi) {
            Ok(()) => Box::new(XiaomiController::new(product.clone())),
            Err(reason) => experimental_fallback(info, "Xiaomi", &reason),
        }
    } else {
        detect_controller_from_info(info)
    }
}

/// Flag-on probe failure: a MockController whose model names the vendor and
/// the probe reason, so the UI and diagnostics stay honest about why the
/// hardware is simulated.
fn experimental_fallback(
    info: &SmbiosInfo,
    vendor: &str,
    reason: &str,
) -> Box<dyn ChargeController> {
    Box::new(MockController::new(
        info.manufacturer.clone(),
        format!("{} ({}: {})", info.product_name, vendor, reason),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::CapabilityTier;
    use crate::vendors::huawei;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    use std::time::Instant;

    fn dell_info() -> SmbiosInfo {
        SmbiosInfo {
            manufacturer: "Dell Inc.".to_string(),
            product_name: "XPS 15 9530".to_string(),
        }
    }

    fn hp_info() -> SmbiosInfo {
        SmbiosInfo {
            manufacturer: "HP Inc.".to_string(),
            product_name: "HP ProBook 450 G10".to_string(),
        }
    }

    fn huawei_info() -> SmbiosInfo {
        SmbiosInfo {
            manufacturer: "HUAWEI".to_string(),
            product_name: "MateBook 14".to_string(),
        }
    }

    fn xiaomi_info() -> SmbiosInfo {
        SmbiosInfo {
            manufacturer: "Xiaomi".to_string(),
            product_name: "Redmi Book Pro 15".to_string(),
        }
    }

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

    // ---- FR-7 experimental vendor framework ----

    #[test]
    fn flag_off_dell_smbios_stays_mock_unchanged() {
        let c = detect_controller_from_info(&dell_info());
        assert_eq!(c.vendor_name(), "Mock/Simulator");
        assert_eq!(c.model_name(), "XPS 15 9530");

        // The experimental entry point with the flag off is identical.
        let c = detect_controller_from_info_experimental(
            &dell_info(),
            false,
            &|_: ExperimentalVendor| Err("must not be probed".to_string()),
        );
        assert_eq!(c.vendor_name(), "Mock/Simulator");
        assert_eq!(c.model_name(), "XPS 15 9530");
    }

    #[test]
    fn flag_on_dell_probe_ok_builds_the_dell_controller() {
        let c = detect_controller_from_info_experimental(
            &dell_info(),
            true,
            &|_: ExperimentalVendor| Ok::<(), String>(()),
        );
        assert_eq!(c.vendor_name(), "Dell");
        assert_eq!(c.model_name(), "XPS 15 9530");
        assert_eq!(c.capability_tier(), CapabilityTier::Experimental);
    }

    #[test]
    fn flag_on_dell_probe_err_falls_back_to_mock_naming_vendor_and_reason() {
        let c = detect_controller_from_info_experimental(
            &dell_info(),
            true,
            &|_: ExperimentalVendor| Err("BIOSAttributeInterface not queryable".to_string()),
        );
        assert_eq!(c.vendor_name(), "Mock/Simulator");
        assert_eq!(
            c.model_name(),
            "XPS 15 9530 (Dell: BIOSAttributeInterface not queryable)"
        );
    }

    #[test]
    fn flag_on_dell_probe_hang_falls_back_without_hanging_the_test() {
        // The fake probe sleeps far beyond the injected 50 ms timeout.
        let probe = |_: ExperimentalVendor| {
            bounded_probe(
                || {
                    std::thread::sleep(Duration::from_millis(2_000));
                    Ok::<(), String>(())
                },
                Duration::from_millis(50),
            )
        };
        let start = Instant::now();
        let c = detect_controller_from_info_experimental(&dell_info(), true, &probe);
        assert_eq!(c.vendor_name(), "Mock/Simulator");
        assert!(
            c.model_name().contains("(Dell: probe timed out)"),
            "model: {}",
            c.model_name()
        );
        assert!(
            start.elapsed() < Duration::from_millis(1_500),
            "detection returned promptly, did not wait for the abandoned probe"
        );
    }

    #[test]
    fn flag_on_hp_probe_ok_builds_the_hp_controller() {
        let c = detect_controller_from_info_experimental(
            &hp_info(),
            true,
            &|_: ExperimentalVendor| Ok::<(), String>(()),
        );
        assert_eq!(c.vendor_name(), "HP");
        assert_eq!(c.capability_tier(), CapabilityTier::Experimental);
        assert_eq!(c.model_name(), "HP ProBook 450 G10");
    }

    #[test]
    fn flag_on_huawei_always_err_probe_falls_back_with_the_reason() {
        let c = detect_controller_from_info_experimental(
            &huawei_info(),
            true,
            &|_: ExperimentalVendor| huawei::probe(),
        );
        assert_eq!(c.vendor_name(), "Mock/Simulator");
        assert!(
            c.model_name().contains("(Huawei: no documented charge-limit WMI interface)"),
            "model: {}",
            c.model_name()
        );
    }

    #[test]
    fn flag_on_xiaomi_always_err_probe_falls_back_with_the_reason() {
        let c = detect_controller_from_info_experimental(&xiaomi_info(), true, &xiaomi_probe_err);
        assert_eq!(c.vendor_name(), "Mock/Simulator");
        assert!(
            c.model_name().contains("(Xiaomi: no documented charge-limit WMI interface)"),
            "model: {}",
            c.model_name()
        );
    }

    fn xiaomi_probe_err(_vendor: ExperimentalVendor) -> Result<(), String> {
        Err("no documented charge-limit WMI interface".to_string())
    }

    #[test]
    fn flag_on_legacy_vendors_are_unchanged_and_never_probed() {
        let probed = AtomicBool::new(false);
        let probe = |_: ExperimentalVendor| {
            probed.store(true, Ordering::SeqCst);
            Err("must not be probed".to_string())
        };
        let cases = [
            (
                SmbiosInfo {
                    manufacturer: "ASUSTeK COMPUTER INC.".to_string(),
                    product_name: "ROG Zephyrus G14".to_string(),
                },
                "ASUS",
            ),
            (
                SmbiosInfo {
                    manufacturer: "LENOVO".to_string(),
                    product_name: "ThinkPad X1 Carbon".to_string(),
                },
                "Lenovo",
            ),
            (
                SmbiosInfo {
                    manufacturer: "Micro-Star International Co., Ltd.".to_string(),
                    product_name: "Katana 15".to_string(),
                },
                "MSI",
            ),
            (
                SmbiosInfo {
                    manufacturer: "Acer".to_string(),
                    product_name: "Nitro AN515-45".to_string(),
                },
                "Acer",
            ),
        ];
        for (info, expected_vendor) in cases {
            let c = detect_controller_from_info_experimental(&info, true, &probe);
            assert_eq!(c.vendor_name(), expected_vendor);
        }
        assert!(!probed.load(Ordering::SeqCst), "legacy vendors are never probed");
    }

    #[test]
    fn experimental_manufacturer_matching_is_case_insensitive() {
        let c = detect_controller_from_info_experimental(
            &SmbiosInfo {
                manufacturer: "DELL inc.".to_string(),
                product_name: "Latitude 7420".to_string(),
            },
            true,
            &|_: ExperimentalVendor| Ok::<(), String>(()),
        );
        assert_eq!(c.vendor_name(), "Dell");

        let c = detect_controller_from_info_experimental(
            &SmbiosInfo {
                manufacturer: "hewlett-packard company".to_string(),
                product_name: "EliteBook 840".to_string(),
            },
            true,
            &|_: ExperimentalVendor| Ok::<(), String>(()),
        );
        assert_eq!(c.vendor_name(), "HP");

        let c = detect_controller_from_info_experimental(
            &SmbiosInfo {
                manufacturer: "Honor".to_string(),
                product_name: "MagicBook 14".to_string(),
            },
            true,
            &|_: ExperimentalVendor| Ok::<(), String>(()),
        );
        assert_eq!(c.vendor_name(), "Huawei");

        let c = detect_controller_from_info_experimental(
            &SmbiosInfo {
                manufacturer: "REDMI".to_string(),
                product_name: "Redmi Book 15".to_string(),
            },
            true,
            &|_: ExperimentalVendor| Ok::<(), String>(()),
        );
        assert_eq!(c.vendor_name(), "Xiaomi");
    }

    #[test]
    fn bounded_probe_returns_ok_and_err_results() {
        assert_eq!(
            bounded_probe(|| Ok::<(), String>(()), Duration::from_secs(1)),
            Ok(())
        );
        assert_eq!(
            bounded_probe(|| Err::<(), String>("boom".to_string()), Duration::from_secs(1)),
            Err("boom".to_string())
        );
    }

    #[test]
    fn bounded_probe_reports_timeout() {
        let start = Instant::now();
        let result = bounded_probe(
            || {
                std::thread::sleep(Duration::from_secs(2));
                Ok::<(), String>(())
            },
            Duration::from_millis(50),
        );
        assert_eq!(result, Err("probe timed out".to_string()));
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn bounded_probe_reports_a_panicking_probe_as_thread_failed() {
        let result = bounded_probe(
            || panic!("probe panicked"),
            Duration::from_secs(1),
        );
        assert_eq!(result, Err("probe thread failed".to_string()));
    }
}
