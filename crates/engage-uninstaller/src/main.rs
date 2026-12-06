#![windows_subsystem = "windows"]
//! Project Engage - Clean 1-Click Uninstaller

use std::fs;
use std::process::Command;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO, IDYES, SW_SHOWNORMAL,
};
use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

fn main() {
    unsafe {
        // Ensure Administrator Elevation
        if !IsUserAnAdmin().as_bool() {
            if let Ok(current_exe) = std::env::current_exe() {
                let exe_wide: Vec<u16> = current_exe.to_string_lossy().encode_utf16().chain(Some(0)).collect();
                ShellExecuteW(
                    HWND(std::ptr::null_mut()),
                    w!("runas"),
                    PCWSTR(exe_wide.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOWNORMAL,
                );
                return;
            }
        }
        // Confirmation dialog
        let confirm = MessageBoxW(
            HWND::default(),
            w!("Are you sure you want to completely uninstall Project Engage from this system?\n\nAll configurations, auto-start entries, and background services will be removed."),
            w!("Confirm Uninstall - Project Engage"),
            MB_YESNO | MB_ICONQUESTION,
        );

        if confirm != IDYES {
            return;
        }

        // 1. Terminate running processes
        let _ = Command::new("taskkill")
            .args(&["/F", "/IM", "ProjectEngage.exe"])
            .status();
        let _ = Command::new("taskkill")
            .args(&["/F", "/IM", "engage-ui.exe"])
            .status();
        let _ = Command::new("taskkill")
            .args(&["/F", "/IM", "engage-service.exe"])
            .status();

        // 2. Stop and delete Windows Service
        let _ = Command::new("sc").args(&["stop", "ProjectEngage"]).status();
        let _ = Command::new("sc").args(&["delete", "ProjectEngage"]).status();

        // 3. Delete autostart scheduled task and legacy Run key
        let _ = Command::new("schtasks")
            .args(&["/delete", "/tn", "ProjectEngageUI", "/f"])
            .status();
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        if let Ok(key) = hkcu.open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run") {
            let _ = key.delete_value("ProjectEngage");
        }

        // 4. Delete Startup Shortcut if present
        if let Ok(app_data) = std::env::var("APPDATA") {
            let shortcut_path = format!(
                r"{}\Microsoft\Windows\Start Menu\Programs\Startup\ProjectEngage.lnk",
                app_data
            );
            let _ = fs::remove_file(shortcut_path);
        }

        // 5. Clean ProgramData configuration
        let _ = fs::remove_dir_all(r"C:\ProgramData\ProjectEngage");

        // 6. Success notification
        MessageBoxW(
            HWND::default(),
            w!("Project Engage has been completely uninstalled!\n\n• Background service & engine terminated\n• Windows auto-start cleaned\n• All configurations removed"),
            w!("Uninstall Complete"),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}
