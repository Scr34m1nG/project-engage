#![windows_subsystem = "windows"]
//! Project Engage - Uninstaller (v2.0.0).
//!
//! Explicit admin action: beside the installer this is the only other place
//! UAC may appear. Everything runs hidden (CREATE_NO_WINDOW on every child
//! process). Removes the service (force: the v1 stop handler never signals
//! its loop, so the process is killed by PID and the registration polled
//! until the SCM reports it gone), the repair task and the legacy v1 task,
//! the HKCU Run entry, the Startup shortcut, the ARP key, and the install
//! directory. `Uninstall.exe` itself is marked for deletion at reboot through
//! `MoveFileExW`. Settings are kept unless the user chooses to remove them.

use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_MARKED_FOR_DELETE, HWND,
};
use windows::Win32::System::Services::{
    CloseServiceHandle, DeleteService, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx,
    SC_HANDLE, SC_MANAGER_ALL_ACCESS, SC_STATUS_PROCESS_INFO, SERVICE_ALL_ACCESS,
    SERVICE_QUERY_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOPPED,
};
use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
use windows::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK,
    MB_YESNO, SW_HIDE,
};
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WRITE};
use winreg::RegKey;

const SERVICE_NAME: &str = "ProjectEngage";
const LEGACY_TASK_NAME: &str = "ProjectEngageUI";
const REPAIR_TASK_NAME: &str = "ProjectEngageServiceRepair";
const ARP_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ProjectEngage";
const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "ProjectEngage";
const PROGRAMDATA_DIR: &str = r"C:\ProgramData\ProjectEngage";
const STARTUP_SHORTCUT: &str = "ProjectEngage.lnk";

/// CREATE_NO_WINDOW: every child process of the uninstaller is windowless.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Bound for the service removal poll.
const SERVICE_TIMEOUT: Duration = Duration::from_secs(10);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn error_box(msg: &str) {
    let text = wide(msg);
    unsafe {
        let _ = MessageBoxW(
            HWND::default(),
            PCWSTR(text.as_ptr()),
            w!("Uninstall Project Engage"),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// Builds a Command that starts `program` with no console window.
fn hidden(program: &str) -> Command {
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

fn install_dir_from(program_files: &str) -> PathBuf {
    PathBuf::from(program_files).join("ProjectEngage")
}

fn install_dir() -> PathBuf {
    let program_files = std::env::var("ProgramW6432")
        .or_else(|_| std::env::var("ProgramFiles"))
        .unwrap_or_else(|_| r"C:\Program Files".to_string());
    install_dir_from(&program_files)
}

fn kill_by_image(image: &str) {
    let _ = hidden("taskkill").args(["/F", "/IM", image]).status();
}

fn delete_task(name: &str) {
    let _ = hidden("schtasks")
        .args(["/delete", "/tn", name, "/f"])
        .status();
}

/// Scheduled tasks the uninstaller must delete: the v2 silent repair task and
/// the legacy v1 elevated UI task.
fn tasks_to_delete() -> Vec<&'static str> {
    vec![REPAIR_TASK_NAME, LEGACY_TASK_NAME]
}

/// Per-user Startup shortcut the v1 installer left behind.
fn startup_shortcut_path(appdata: &str) -> PathBuf {
    PathBuf::from(appdata)
        .join(r"Microsoft\Windows\Start Menu\Programs\Startup")
        .join(STARTUP_SHORTCUT)
}

unsafe fn open_sc_manager() -> Result<SC_HANDLE, String> {
    OpenSCManagerW(None, None, SC_MANAGER_ALL_ACCESS).map_err(|e| {
        format!(
            "OpenSCManagerW failed (win32 {}): {e}",
            win32_code(&e)
        )
    })
}

/// Removes the ProjectEngage service even when the running binary ignores
/// STOP: kill the service process by PID and image name, delete the
/// registration, and poll until the SCM reports ERROR_SERVICE_DOES_NOT_EXIST.
unsafe fn force_remove_service() -> Result<(), String> {
    let manager = open_sc_manager()?;
    let service = match OpenServiceW(
        manager,
        PCWSTR(wide(SERVICE_NAME).as_ptr()),
        SERVICE_ALL_ACCESS,
    ) {
        Ok(service) => service,
        Err(e) if win32_code(&e) == ERROR_SERVICE_DOES_NOT_EXIST.0 => {
            let _ = CloseServiceHandle(manager);
            return Ok(());
        }
        Err(e) => {
            let _ = CloseServiceHandle(manager);
            return Err(format!(
                "OpenServiceW failed (win32 {}): {e}",
                win32_code(&e)
            ));
        }
    };

    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut bytes = std::slice::from_raw_parts_mut(
        &mut status as *mut _ as *mut u8,
        std::mem::size_of::<SERVICE_STATUS_PROCESS>(),
    );
    let mut needed = 0u32;
    let exists = QueryServiceStatusEx(
        service,
        SC_STATUS_PROCESS_INFO,
        Some(&mut bytes),
        &mut needed,
    )
    .is_ok();
    if exists && status.dwCurrentState != SERVICE_STOPPED {
        if status.dwProcessId != 0 {
            let _ = hidden("taskkill")
                .args(["/F", "/PID", &status.dwProcessId.to_string()])
                .status();
        }
        let _ = hidden("taskkill")
            .args(["/F", "/IM", "engage-service.exe"])
            .status();
        std::thread::sleep(Duration::from_millis(500));
    }

    match DeleteService(service) {
        Ok(()) => {}
        Err(e) if win32_code(&e) == ERROR_SERVICE_MARKED_FOR_DELETE.0 => {}
        Err(e) => {
            let _ = CloseServiceHandle(service);
            let _ = CloseServiceHandle(manager);
            return Err(format!(
                "DeleteService failed (win32 {}): {e}",
                win32_code(&e)
            ));
        }
    }
    let _ = CloseServiceHandle(service);
    let _ = CloseServiceHandle(manager);

    // Handles are closed now; poll until the SCM actually reports 1060.
    let deadline = Instant::now() + SERVICE_TIMEOUT;
    loop {
        let manager = match open_sc_manager() {
            Ok(manager) => manager,
            Err(e) => return Err(e),
        };
        let result =
            OpenServiceW(manager, PCWSTR(wide(SERVICE_NAME).as_ptr()), SERVICE_QUERY_STATUS);
        let _ = CloseServiceHandle(manager);
        match result {
            Ok(service) => {
                let _ = CloseServiceHandle(service);
            }
            Err(e) if win32_code(&e) == ERROR_SERVICE_DOES_NOT_EXIST.0 => return Ok(()),
            Err(e) => {
                return Err(format!(
                    "OpenServiceW failed while waiting for removal (win32 {}): {e}",
                    win32_code(&e)
                ))
            }
        }
        if Instant::now() >= deadline {
            return Err(
                "the service is still registered (marked for deletion) after 10 s".to_string(),
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn win32_code(err: &windows::core::Error) -> u32 {
    (err.code().0 as u32) & 0xFFFF
}

/// Deletes the install directory contents. The running `Uninstall.exe`
/// cannot delete itself, so it is marked for deletion at reboot and the
/// directory removal is best-effort.
fn remove_install_dir(install_dir: &Path) {
    if let Ok(entries) = fs::read_dir(install_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.file_name().map(|name| name.eq_ignore_ascii_case("Uninstall.exe")) == Some(true) {
                continue;
            }
            let _ = fs::remove_file(&path);
            let _ = fs::remove_dir_all(&path);
        }
    }

    if let Ok(self_exe) = install_dir.join("Uninstall.exe").canonicalize() {
        let wide_path: Vec<u16> = self_exe.to_string_lossy().encode_utf16().chain(Some(0)).collect();
        unsafe {
            let _ = MoveFileExW(
                PCWSTR(wide_path.as_ptr()),
                PCWSTR::null(),
                MOVEFILE_DELAY_UNTIL_REBOOT,
            );
        }
    }

    let _ = fs::remove_dir_all(install_dir);
}

fn main() {
    unsafe {
        // 1. Self-elevate once. Uninstall is an explicit admin action; this is
        //    the only UAC prompt of the uninstall flow.
        if !IsUserAnAdmin().as_bool() {
            if let Ok(exe) = std::env::current_exe() {
                let wide: Vec<u16> = exe.to_string_lossy().encode_utf16().chain(Some(0)).collect();
                ShellExecuteW(
                    HWND::default(),
                    w!("runas"),
                    PCWSTR(wide.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_HIDE,
                );
            }
            return;
        }

        // 2. Confirm, then ask about settings (default: keep).
        let confirm = MessageBoxW(
            HWND::default(),
            w!("Remove Project Engage from this system?\n\nThe background service, the tray app, and all autostart entries will be removed."),
            w!("Uninstall Project Engage"),
            MB_YESNO | MB_ICONQUESTION,
        );
        if confirm != IDYES {
            return;
        }

        let remove_settings = MessageBoxW(
            HWND::default(),
            w!("Also remove the saved settings in C:\\ProgramData\\ProjectEngage?"),
            w!("Remove settings"),
            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
        ) == IDYES;

        let install_dir = install_dir();

        // 3. Kill the UI processes.
        kill_by_image("ProjectEngage.exe");
        kill_by_image("engage-ui.exe");

        // 4. Remove the service: try the installed binary's --uninstall
        //    (hidden; exit code not trusted), then force-remove through the
        //    SCM and wait until the SCM reports the service gone.
        let service_exe = install_dir.join("engage-service.exe");
        if service_exe.is_file() {
            let program = service_exe.to_string_lossy().into_owned();
            let _ = hidden(&program).arg("--uninstall").status();
        }
        if let Err(e) = force_remove_service() {
            error_box(&format!(
                "The Project Engage service could not be removed:\n{e}\n\nUninstall incomplete."
            ));
            return;
        }

        // 5. Repair task, legacy v1 task, Run entry, Startup shortcut, ARP.
        for task in tasks_to_delete() {
            delete_task(task);
        }
        if let Ok(run) = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(RUN_KEY_PATH, KEY_WRITE)
        {
            let _ = run.delete_value(RUN_VALUE_NAME);
        }
        if let Some(shortcut) = std::env::var("APPDATA")
            .ok()
            .map(|appdata| startup_shortcut_path(&appdata))
        {
            let _ = fs::remove_file(shortcut);
        }
        let _ = RegKey::predef(HKEY_LOCAL_MACHINE).delete_subkey_all(ARP_KEY);

        // 6. Install directory; Uninstall.exe is scheduled for reboot deletion.
        remove_install_dir(&install_dir);

        // 7. Settings, only when the user chose to remove them.
        if remove_settings {
            let _ = fs::remove_dir_all(PROGRAMDATA_DIR);
        }

        // 8. Done.
        let settings_note = if remove_settings {
            "Settings were removed."
        } else {
            "Settings were kept in C:\\ProgramData\\ProjectEngage."
        };
        let final_text = format!(
            "Project Engage has been uninstalled.\n\n\
             • Service removed\n\
             • Repair and legacy tasks removed\n\
             • Autostart entries removed\n\
             • {settings_note}\n\n\
             Uninstall.exe finishes deleting at the next reboot if it was still in use."
        );
        let text = wide(&final_text);
        let _ = MessageBoxW(
            HWND::default(),
            PCWSTR(text.as_ptr()),
            w!("Uninstall Complete"),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_shortcut_path_uses_the_appdata_startup_folder() {
        assert_eq!(
            startup_shortcut_path(r"C:\Users\Demo\AppData\Roaming"),
            PathBuf::from(
                r"C:\Users\Demo\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup\ProjectEngage.lnk"
            )
        );
    }

    #[test]
    fn task_cleanup_covers_repair_and_legacy_tasks() {
        let names = tasks_to_delete();
        assert!(names.contains(&"ProjectEngageServiceRepair"));
        assert!(names.contains(&"ProjectEngageUI"));
    }
}
