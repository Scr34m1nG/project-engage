//! In-App Windows Auto-Start Management (Registry & Startup Folder)

use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP_REG_NAME: &str = "ProjectEngage";

/// Checks if Project Engage is configured to run at Windows startup
pub fn is_autostart_enabled() -> bool {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(run_key) = hkcu.open_subkey(RUN_KEY_PATH) {
        run_key.get_value::<String, _>(APP_REG_NAME).is_ok()
    } else {
        false
    }
}

/// Enables or disables automatic start on Windows login
pub fn set_autostart_enabled(enabled: bool) -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (run_key, _) = hkcu
        .create_subkey(RUN_KEY_PATH)
        .map_err(|e| format!("Failed to access HKCU\\{RUN_KEY_PATH}: {e}"))?;

    if enabled {
        let exe_path = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe_str = exe_path.to_str().ok_or("Invalid executable path")?;
        let reg_value = format!("\"{exe_str}\"");
        run_key
            .set_value(APP_REG_NAME, &reg_value)
            .map_err(|e| format!("Failed to set Run registry value: {e}"))?;
        println!("[engage-ui::autostart] Auto-start enabled in Registry: {reg_value}");
    } else {
        let _ = run_key.delete_value(APP_REG_NAME);
        println!("[engage-ui::autostart] Auto-start disabled in Registry");
    }

    Ok(())
}
