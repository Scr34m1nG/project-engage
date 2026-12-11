//! Per-user boot autostart via HKCU\Software\Microsoft\Windows\CurrentVersion\Run.
//!
//! v2 runs the tray UI as the invoking user (no elevation), so the v1
//! highest-privilege scheduled task is gone: an HKCU Run entry starts the UI
//! silently at logon with the user's own token. No process spawns here.

use std::sync::atomic::{AtomicBool, Ordering};
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
use winreg::RegKey;

const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "ProjectEngage";

/// Cached autostart state: read once at first use, refreshed after each toggle.
static AUTOSTART_ENABLED: AtomicBool = AtomicBool::new(false);
static AUTOSTART_CACHED: AtomicBool = AtomicBool::new(false);

/// Compares a HKCU Run value (possibly quoted, either case) with the current
/// executable path. Pure on purpose so the comparison is unit-testable.
pub fn run_value_matches(value: &str, exe_path: &str) -> bool {
    let trimmed = value.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(trimmed);
    unquoted.trim().eq_ignore_ascii_case(exe_path.trim())
}

fn current_exe_string() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    exe.to_str()
        .map(str::to_string)
        .ok_or_else(|| "current exe path is not valid Unicode".to_string())
}

fn read_run_value() -> Result<Option<String>, String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let run = hkcu
        .open_subkey_with_flags(RUN_KEY_PATH, KEY_READ)
        .map_err(|e| format!("failed to open HKCU\\{RUN_KEY_PATH}: {e}"))?;
    Ok(run.get_value::<String, _>(RUN_VALUE_NAME).ok())
}

/// Checks if Project Engage is configured to run at Windows startup.
/// Reads the registry once and caches the result in an atomic.
pub fn is_autostart_enabled() -> bool {
    if !AUTOSTART_CACHED.swap(true, Ordering::SeqCst) {
        let enabled = read_run_value()
            .ok()
            .flatten()
            .and_then(|value| {
                current_exe_string()
                    .ok()
                    .map(|exe| run_value_matches(&value, &exe))
            })
            .unwrap_or(false);
        AUTOSTART_ENABLED.store(enabled, Ordering::SeqCst);
    }
    AUTOSTART_ENABLED.load(Ordering::SeqCst)
}

/// Enables or disables automatic start on Windows login.
pub fn set_autostart_enabled(enabled: bool) -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if enabled {
        let exe = current_exe_string()?;
        let (run, _) = hkcu
            .create_subkey(RUN_KEY_PATH)
            .map_err(|e| format!("failed to create HKCU\\{RUN_KEY_PATH}: {e}"))?;
        run.set_value(RUN_VALUE_NAME, &format!("\"{exe}\""))
            .map_err(|e| format!("failed to set Run value {RUN_VALUE_NAME}: {e}"))?;
    } else if let Ok(run) = hkcu.open_subkey_with_flags(RUN_KEY_PATH, KEY_WRITE) {
        let _ = run.delete_value(RUN_VALUE_NAME);
    }

    AUTOSTART_ENABLED.store(enabled, Ordering::SeqCst);
    AUTOSTART_CACHED.store(true, Ordering::SeqCst);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::run_value_matches;

    #[test]
    fn run_value_matches_plain_path() {
        assert!(run_value_matches(
            r"C:\Program Files\ProjectEngage\ProjectEngage.exe",
            r"C:\Program Files\ProjectEngage\ProjectEngage.exe"
        ));
    }

    #[test]
    fn run_value_matches_quoted_path() {
        assert!(run_value_matches(
            r#""C:\Program Files\ProjectEngage\ProjectEngage.exe""#,
            r"C:\Program Files\ProjectEngage\ProjectEngage.exe"
        ));
    }

    #[test]
    fn run_value_matches_is_case_insensitive() {
        assert!(run_value_matches(
            r#""c:\program files\projectengage\projectengage.exe""#,
            r"C:\Program Files\ProjectEngage\ProjectEngage.exe"
        ));
    }

    #[test]
    fn run_value_rejects_other_executable() {
        assert!(!run_value_matches(
            r"C:\Windows\explorer.exe",
            r"C:\Program Files\ProjectEngage\ProjectEngage.exe"
        ));
    }

    #[test]
    fn run_value_rejects_empty_value() {
        assert!(!run_value_matches("", r"C:\Program Files\ProjectEngage\ProjectEngage.exe"));
    }

    #[test]
    fn run_value_rejects_path_with_trailing_arguments() {
        assert!(!run_value_matches(
            r#""C:\Program Files\ProjectEngage\ProjectEngage.exe" --repair"#,
            r"C:\Program Files\ProjectEngage\ProjectEngage.exe"
        ));
    }
}
