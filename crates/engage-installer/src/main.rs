#![windows_subsystem = "windows"]
//! Project Engage - Single-File Installer (v2 silent lifecycle)
//!
//! Extracts the embedded binaries to C:\Program Files\ProjectEngage, repairs
//! the Windows Service through the service binary itself (SCM API, idempotent
//! - no sc.exe), registers the non-elevated tray UI for boot autostart via
//! HKCU Run, deletes the legacy v1 scheduled task, and registers the app in
//! Add/Remove Programs. Must run elevated; self-elevates via UAC when not.

use std::fs;
use std::os::windows::process::CommandExt;
use std::process::Command;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, SW_HIDE,
};
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use winreg::RegKey;

const INSTALL_DIR: &str = r"C:\Program Files\ProjectEngage";
const ARP_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ProjectEngage";
const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "ProjectEngage";
const LEGACY_TASK_NAME: &str = "ProjectEngageUI";

/// CREATE_NO_WINDOW: every child process of the installer is windowless.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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

/// Builds a Command that starts `program` with no console window.
fn hidden(program: &str) -> Command {
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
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
                    SW_HIDE,
                );
                if res.0 as usize > 32 {
                    return; // elevated child takes over; this launcher exits
                }
            }
        }
        fail("Administrator rights are required to install Project Engage.");
    }

    log_install("installing...");

    // 2. Stop + delete any previous service registration through the NEW
    //    service binary (SCM API, idempotent): extract payload to temp and
    //    run --uninstall hidden. Failure is fine on a fresh machine.
    let temp_service = std::env::temp_dir().join("engage-service-install.exe");
    if let Err(e) = fs::write(&temp_service, SERVICE_EXE) {
        fail(&format!("Cannot extract service payload to temp: {e}"));
    }
    match hidden(temp_service.to_str().unwrap()).arg("--uninstall").status() {
        Ok(status) if status.success() => {}
        Ok(_) => log_install("legacy --uninstall reported failure (fresh install?)"),
        Err(e) => log_install(&format!("legacy --uninstall skipped: {e}")),
    }
    let _ = fs::remove_file(&temp_service);

    // 3. Kill running v1 UI/service processes so the files can be replaced.
    let _ = hidden("taskkill").args(["/F", "/IM", "ProjectEngage.exe"]).status();
    let _ = hidden("taskkill").args(["/F", "/IM", "engage-service.exe"]).status();
    std::thread::sleep(std::time::Duration::from_millis(700));

    // 4. Extract embedded payload. C:\ProgramData\ProjectEngage (config.json)
    //    is never touched, so user limits survive upgrades.
    fs::create_dir_all(INSTALL_DIR)
        .unwrap_or_else(|e| fail(&format!("Cannot create {INSTALL_DIR}: {e}")));
    fs::write(format!("{INSTALL_DIR}\\ProjectEngage.exe"), UI_EXE)
        .unwrap_or_else(|e| fail(&format!("Cannot write ProjectEngage.exe: {e}")));
    fs::write(format!("{INSTALL_DIR}\\engage-service.exe"), SERVICE_EXE)
        .unwrap_or_else(|e| fail(&format!("Cannot write engage-service.exe: {e}")));
    fs::write(format!("{INSTALL_DIR}\\Uninstall.exe"), UNINSTALL_EXE)
        .unwrap_or_else(|e| fail(&format!("Cannot write Uninstall.exe: {e}")));

    // 5. Install + start the Windows Service via SCM API (explicit exe path,
    //    create-or-update, auto-start). Hidden, idempotent.
    let service_exe = format!("{INSTALL_DIR}\\engage-service.exe");
    let out = hidden(&service_exe)
        .arg("--install")
        .output()
        .unwrap_or_else(|e| fail(&format!("Cannot run engage-service.exe --install: {e}")));
    if !out.status.success() {
        let msg = format!(
            "engage-service.exe --install failed ({}): {}",
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stderr).trim()
        );
        fail(&msg);
    }

    // 6. Boot autostart: HKCU Run entry launches the non-elevated tray UI at
    //    logon with the user's own token (no UAC, no scheduled task).
    let ui_exe_quoted = format!("\"{INSTALL_DIR}\\ProjectEngage.exe\"");
    if let Ok((run, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY_PATH) {
        let _ = run.set_value(RUN_VALUE_NAME, &ui_exe_quoted);
    }
    // Delete the legacy v1 highest-privilege scheduled task.
    let _ = hidden("schtasks")
        .args(["/delete", "/tn", LEGACY_TASK_NAME, "/f"])
        .status();

    // 7. Add/Remove Programs entry
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    if let Ok((arp, _)) = hklm.create_subkey(ARP_KEY) {
        let _ = arp.set_value("DisplayName", &"Project Engage");
        let _ = arp.set_value("DisplayVersion", &"2.0.0");
        let _ = arp.set_value("Publisher", &"Project Engage");
        let _ = arp.set_value("UninstallString", &format!("\"{INSTALL_DIR}\\Uninstall.exe\""));
        let _ = arp.set_value("DisplayIcon", &format!("\"{INSTALL_DIR}\\ProjectEngage.exe\""));
        let _ = arp.set_value("NoModify", &1u32);
    }

    log_install("install complete");

    // 8. Launch the tray UI so the user sees it working immediately
    let _ = hidden(&format!("{INSTALL_DIR}\\ProjectEngage.exe")).spawn();

    unsafe {
        let _ = MessageBoxW(
            HWND::default(),
            w!("Project Engage has been installed.\n\n• Service running as LocalSystem\n• Battery limit active at 80%\n• Starts automatically on boot"),
            w!("Project Engage Installed"),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}
