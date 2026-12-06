#![windows_subsystem = "windows"]
//! Project Engage - Single-File Installer
//! Extracts the embedded binaries to C:\Program Files\ProjectEngage, installs and
//! starts the Windows Service, enables boot autostart, and registers the app in
//! Add/Remove Programs. Must run elevated; self-elevates via UAC when not.

use std::fs;
use std::process::Command;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, SW_SHOWNORMAL,
};
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use winreg::RegKey;

const SERVICE_NAME: &str = "ProjectEngage";
const INSTALL_DIR: &str = r"C:\Program Files\ProjectEngage";
const ARP_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ProjectEngage";

const UI_EXE: &[u8] = include_bytes!("../../../target/release/engage-ui.exe");
const SERVICE_EXE: &[u8] = include_bytes!("../../../target/release/engage-service.exe");
const UNINSTALL_EXE: &[u8] = include_bytes!("../../../target/release/engage-uninstaller.exe");

fn log_install(msg: &str) {
    use std::io::Write;
    let temp_log = std::env::temp_dir().join("project_engage_installer.log");
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(temp_log)
    {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let _ = writeln!(f, "[{ts}] {msg}");
    }
}

fn fail(msg: &str) -> ! {
    log_install(msg);
    unsafe {
        let _ = MessageBoxW(
            HWND::default(),
            PCWSTR::from_raw(msg.encode_utf16().chain(Some(0)).collect::<Vec<_>>().as_ptr()),
            w!("Project Engage Installer"),
            MB_OK | MB_ICONERROR,
        );
    }
    std::process::exit(1);
}

fn main() {
    // 1. Self-elevate (writing Program Files + creating a service needs admin)
    if !unsafe { IsUserAnAdmin().as_bool() } {
        if let Ok(exe) = std::env::current_exe() {
            let wide: Vec<u16> = exe.to_string_lossy().encode_utf16().chain(Some(0)).collect();
            unsafe {
                let res = ShellExecuteW(
                    HWND::default(),
                    w!("runas"),
                    PCWSTR(wide.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOWNORMAL,
                );
                if res.0 as usize > 32 {
                    return; // elevated child takes over; this launcher exits
                }
            }
        }
        fail("Administrator rights are required to install Project Engage.");
    }

    log_install("installing...");

    // 2. Clear any previous installation so the new binaries can take over
    let _ = Command::new("taskkill")
        .args(["/F", "/IM", "ProjectEngage.exe"])
        .status();
    let _ = Command::new("taskkill")
        .args(["/F", "/IM", "engage-service.exe"])
        .status();
    let _ = Command::new("sc").args(["stop", SERVICE_NAME]).status();
    let _ = Command::new("sc").args(["delete", SERVICE_NAME]).status();
    std::thread::sleep(std::time::Duration::from_millis(700));

    // 3. Extract embedded payload
    fs::create_dir_all(INSTALL_DIR)
        .unwrap_or_else(|e| fail(&format!("Cannot create {INSTALL_DIR}: {e}")));
    fs::write(format!("{INSTALL_DIR}\\ProjectEngage.exe"), UI_EXE)
        .unwrap_or_else(|e| fail(&format!("Cannot write ProjectEngage.exe: {e}")));
    fs::write(format!("{INSTALL_DIR}\\engage-service.exe"), SERVICE_EXE)
        .unwrap_or_else(|e| fail(&format!("Cannot write engage-service.exe: {e}")));
    fs::write(format!("{INSTALL_DIR}\\Uninstall.exe"), UNINSTALL_EXE)
        .unwrap_or_else(|e| fail(&format!("Cannot write Uninstall.exe: {e}")));

    // 4. Install + start the Windows Service (auto-start)
    let bin_path = format!("\"{INSTALL_DIR}\\engage-service.exe\" --service");
    let out = Command::new("sc")
        .args([
            "create",
            SERVICE_NAME,
            "binPath=",
            &bin_path,
            "DisplayName=",
            "Project Engage Charge Limiter Service",
            "start=",
            "auto",
        ])
        .output()
        .unwrap_or_else(|e| fail(&format!("Cannot run sc create: {e}")));
    if !out.status.success() {
        let msg = format!(
            "sc create failed: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        fail(msg.trim());
    }
    let _ = Command::new("sc").args(["start", SERVICE_NAME]).status();

    // 5. Boot autostart as a highest-privilege scheduled task: the tray UI
    // starts elevated at logon with no UAC prompt. A HKCU Run entry would
    // prompt for UAC on every boot because the UI needs admin rights.
    let _ = Command::new("schtasks")
        .args([
            "/create",
            "/tn",
            "ProjectEngageUI",
            "/tr",
            &format!("\"{INSTALL_DIR}\\ProjectEngage.exe\""),
            "/sc",
            "onlogon",
            "/rl",
            "highest",
            "/it",
            "/f",
        ])
        .status();
    // Remove the legacy Run entry so the UI is not started twice at logon.
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok((run, _)) = hkcu.create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run") {
        let _ = run.delete_value("ProjectEngage");
    }

    // 6. Add/Remove Programs entry
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    if let Ok((arp, _)) = hklm.create_subkey(ARP_KEY) {
        let _ = arp.set_value("DisplayName", &"Project Engage");
        let _ = arp.set_value("DisplayVersion", &"1.0.0");
        let _ = arp.set_value("Publisher", &"Project Engage");
        let _ = arp.set_value("UninstallString", &format!("\"{INSTALL_DIR}\\Uninstall.exe\""));
        let _ = arp.set_value("DisplayIcon", &format!("\"{INSTALL_DIR}\\ProjectEngage.exe\""));
        let _ = arp.set_value("NoModify", &1u32);
    }

    log_install("install complete");

    // 7. Launch the app so the user sees it working immediately
    let _ = Command::new(format!("{INSTALL_DIR}\\ProjectEngage.exe")).spawn();

    unsafe {
        let _ = MessageBoxW(
            HWND::default(),
            w!("Project Engage has been installed.\n\n• Service running as LocalSystem\n• Battery limit active at 80%\n• Starts automatically on boot"),
            w!("Project Engage Installed"),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}
