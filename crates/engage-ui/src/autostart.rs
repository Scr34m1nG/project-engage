//! In-App Windows Auto-Start Management (Scheduled Task)
//!
//! The tray UI needs administrator rights (its fallback engine talks to
//! root\WMI directly), so autostart must launch it elevated. A scheduled task
//! with highest privileges starts without a UAC prompt; an HKCU Run entry
//! would ask for UAC at every logon.

use std::process::Command;

const TASK_NAME: &str = "ProjectEngageUI";

fn task_exists() -> bool {
    Command::new("schtasks")
        .args(["/query", "/tn", TASK_NAME])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Checks if Project Engage is configured to run at Windows startup
pub fn is_autostart_enabled() -> bool {
    task_exists()
}

/// Enables or disables automatic start on Windows login
pub fn set_autostart_enabled(enabled: bool) -> Result<(), String> {
    if enabled {
        let exe_path = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe_str = exe_path.to_str().ok_or("Invalid executable path")?;
        let out = Command::new("schtasks")
            .args([
                "/create",
                "/tn",
                TASK_NAME,
                "/tr",
                &format!("\"{exe_str}\""),
                "/sc",
                "onlogon",
                "/rl",
                "highest",
                "/it",
                "/f",
            ])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!(
                "schtasks create failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        println!("[engage-ui::autostart] Auto-start task created (highest privileges, no UAC at logon)");
    } else {
        let _ = Command::new("schtasks")
            .args(["/delete", "/tn", TASK_NAME, "/f"])
            .status();
        println!("[engage-ui::autostart] Auto-start task deleted");
    }

    Ok(())
}
