#![windows_subsystem = "windows"]
//! Project Engage - Installer (v2.0.0).
//!
//! Single-file installer. UAC appears exactly once: the self-elevation at the
//! start. Everything after it is silent (every child process is spawned with
//! CREATE_NO_WINDOW):
//!   - migrates v1: kills the old UI processes, deletes the legacy
//!     `ProjectEngageUI` task, and force-removes the old service even when its
//!     stop handler is broken (kill by PID, `DeleteService`, poll until the
//!     SCM reports ERROR_SERVICE_DOES_NOT_EXIST),
//!   - extracts the payload to `%ProgramFiles%\ProjectEngage` (overwriting
//!     v1) and backs up `C:\ProgramData\ProjectEngage\config.json` once,
//!   - registers the service through the SCM API (idempotent create-or-update
//!     + start) with crash-restart failure actions,
//!   - autostarts the non-elevated UI through HKCU Run,
//!   - pre-creates the narrow highest-privilege repair task
//!     `ProjectEngageServiceRepair` (fixed action, onlogon + on demand,
//!     `/rl highest /it`); the UI triggers it with a hidden `schtasks /run`,
//!     so Repair never shows UAC,
//!   - writes the ARP entry, and launches the UI as the shell user through
//!     the non-elevated shell token (never elevated).

use std::ffi::c_void;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_MARKED_FOR_DELETE, HWND,
};
use windows::Win32::Security::{
    DuplicateTokenEx, SecurityImpersonation, TOKEN_ACCESS_MASK, TOKEN_DUPLICATE, TOKEN_QUERY,
    TokenPrimary,
};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, CloseServiceHandle, DeleteService, OpenSCManagerW, OpenServiceW,
    QueryServiceStatusEx, SC_ACTION, SC_ACTION_RESTART, SC_ACTION_TYPE, SC_HANDLE,
    SC_MANAGER_ALL_ACCESS, SC_STATUS_PROCESS_INFO, SERVICE_CONFIG_FAILURE_ACTIONS,
    SERVICE_FAILURE_ACTIONSW, SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_PROCESS,
    SERVICE_ALL_ACCESS, SERVICE_CHANGE_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
    SERVICE_STOPPED,
};
use windows::Win32::System::Threading::{
    CREATE_PROCESS_LOGON_FLAGS, PROCESS_CREATION_FLAGS, CreateProcessWithTokenW, OpenProcess,
    OpenProcessToken, PROCESS_INFORMATION, PROCESS_QUERY_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    GetShellWindow, GetWindowThreadProcessId, MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION,
    MB_ICONWARNING, MB_OK, SW_HIDE,
};
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use winreg::RegKey;

const SERVICE_NAME: &str = "ProjectEngage";
const LEGACY_TASK_NAME: &str = "ProjectEngageUI";
const REPAIR_TASK_NAME: &str = "ProjectEngageServiceRepair";
const ARP_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ProjectEngage";
const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "ProjectEngage";
const PROGRAMDATA_DIR: &str = r"C:\ProgramData\ProjectEngage";
const CONFIG_FILE: &str = "config.json";
const CONFIG_V1_BACKUP: &str = "config.v1.bak.json";
const STARTUP_SHORTCUT: &str = "ProjectEngage.lnk";

/// CREATE_NO_WINDOW: every child process of the installer is windowless.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Win32 MAXIMUM_ALLOWED (0x02000000): requested when duplicating the shell
/// token for the non-elevated post-install launch. The windows crate does not
/// export this constant.
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;

/// Bound for the v1 service removal and for the new service to reach RUNNING.
const SERVICE_TIMEOUT: Duration = Duration::from_secs(10);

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

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn fail(msg: &str) -> ! {
    log_install(msg);
    let text = wide(msg);
    unsafe {
        let _ = MessageBoxW(
            HWND::default(),
            PCWSTR(text.as_ptr()),
            w!("Project Engage Installer"),
            MB_OK | MB_ICONERROR,
        );
    }
    std::process::exit(1);
}

fn warn(msg: &str) {
    log_install(msg);
    let text = wide(msg);
    unsafe {
        let _ = MessageBoxW(
            HWND::default(),
            PCWSTR(text.as_ptr()),
            w!("Project Engage Installer"),
            MB_OK | MB_ICONWARNING,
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

fn kill_by_pid(pid: u32) {
    let _ = hidden("taskkill").args(["/F", "/PID", &pid.to_string()]).status();
}

fn delete_task(name: &str) {
    let _ = hidden("schtasks")
        .args(["/delete", "/tn", name, "/f"])
        .status();
}

/// Arguments for the hidden `schtasks /create` of the repair task. The action
/// is fixed (the installed UI with `--repair`); the UI never elevates.
fn repair_task_create_args(install_dir: &Path) -> Vec<String> {
    let action = format!("\"{}\" --repair", install_dir.join("ProjectEngage.exe").display());
    vec![
        "/create".to_string(),
        "/tn".to_string(),
        REPAIR_TASK_NAME.to_string(),
        "/tr".to_string(),
        action,
        "/sc".to_string(),
        "onlogon".to_string(),
        "/rl".to_string(),
        "highest".to_string(),
        "/it".to_string(),
        "/f".to_string(),
    ]
}

fn create_repair_task(install_dir: &Path) -> Result<(), String> {
    let status = hidden("schtasks")
        .args(repair_task_create_args(install_dir))
        .status()
        .map_err(|e| format!("failed to spawn schtasks: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "schtasks /create exited with code {}",
            status.code().unwrap_or(-1)
        ))
    }
}

fn autostart_run_value(install_dir: &Path) -> String {
    format!("\"{}\"", install_dir.join("ProjectEngage.exe").display())
}

fn set_autostart_run(install_dir: &Path) {
    if let Ok((run, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY_PATH) {
        let _ = run.set_value(RUN_VALUE_NAME, &autostart_run_value(install_dir));
    }
}

fn delete_legacy_startup_shortcut() {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let shortcut = PathBuf::from(appdata)
            .join(r"Microsoft\Windows\Start Menu\Programs\Startup")
            .join(STARTUP_SHORTCUT);
        let _ = fs::remove_file(shortcut);
    }
}

/// Whether the v1 config must be backed up: it exists and no backup yet.
fn should_backup_v1_config(config_exists: bool, backup_exists: bool) -> bool {
    config_exists && !backup_exists
}

fn backup_v1_config_once() {
    let dir = PathBuf::from(PROGRAMDATA_DIR);
    let config = dir.join(CONFIG_FILE);
    let backup = dir.join(CONFIG_V1_BACKUP);
    if should_backup_v1_config(config.exists(), backup.exists()) {
        match fs::copy(&config, &backup) {
            Ok(_) => log_install(&format!("backed up v1 config to {}", backup.display())),
            Err(e) => log_install(&format!("config backup failed: {e}")),
        }
    }
}

fn failure_actions_spec() -> (u32, Vec<(i32, u32)>) {
    (
        86_400,
        vec![
            (SC_ACTION_RESTART.0, 5_000),
            (SC_ACTION_RESTART.0, 10_000),
            (SC_ACTION_RESTART.0, 30_000),
        ],
    )
}

/// SCM failure actions: restart after 5 s / 10 s / 30 s, reset after 1 day.
/// The pre-created repair task remains the last resort.
unsafe fn configure_failure_actions() -> Result<(), String> {
    let manager = open_sc_manager()?;
    let service = match OpenServiceW(
        manager,
        PCWSTR(wide(SERVICE_NAME).as_ptr()),
        SERVICE_CHANGE_CONFIG,
    ) {
        Ok(service) => service,
        Err(e) => {
            let _ = CloseServiceHandle(manager);
            return Err(format!(
                "OpenServiceW failed (win32 {}): {e}",
                win32_code(&e)
            ));
        }
    };

    let (reset_period, actions) = failure_actions_spec();
    let mut sc_actions: Vec<SC_ACTION> = actions
        .into_iter()
        .map(|(kind, delay)| SC_ACTION {
            Type: SC_ACTION_TYPE(kind),
            Delay: delay,
        })
        .collect();
    let failure_actions = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: reset_period,
        lpRebootMsg: PWSTR(std::ptr::null_mut()),
        lpCommand: PWSTR(std::ptr::null_mut()),
        cActions: sc_actions.len() as u32,
        lpsaActions: sc_actions.as_mut_ptr(),
    };

    let result = ChangeServiceConfig2W(
        service,
        SERVICE_CONFIG_FAILURE_ACTIONS,
        Some(&failure_actions as *const _ as *const c_void),
    );
    let _ = CloseServiceHandle(service);
    let _ = CloseServiceHandle(manager);
    result.map_err(|e| {
        format!(
            "ChangeServiceConfig2W failed (win32 {}): {e}",
            win32_code(&e)
        )
    })
}

fn estimated_size_kb(paths: &[PathBuf]) -> u32 {
    let bytes: u64 = paths
        .iter()
        .filter_map(|path| fs::metadata(path).ok())
        .map(|metadata| metadata.len())
        .sum();
    ((bytes + 1023) / 1024) as u32
}

fn arp_values(install_dir: &Path, version: &str, estimated_size_kb: u32) -> Vec<(&'static str, String)> {
    vec![
        ("DisplayName", "Project Engage".to_string()),
        ("DisplayVersion", version.to_string()),
        ("Publisher", "Project Engage".to_string()),
        ("InstallLocation", install_dir.display().to_string()),
        ("EstimatedSize", estimated_size_kb.to_string()),
        (
            "UninstallString",
            format!("\"{}\"", install_dir.join("Uninstall.exe").display()),
        ),
        (
            "DisplayIcon",
            format!("\"{}\"", install_dir.join("ProjectEngage.exe").display()),
        ),
    ]
}

fn write_arp(install_dir: &Path) {
    let size_kb = estimated_size_kb(&[
        install_dir.join("ProjectEngage.exe"),
        install_dir.join("engage-service.exe"),
        install_dir.join("Uninstall.exe"),
    ]);
    if let Ok((arp, _)) = RegKey::predef(HKEY_LOCAL_MACHINE).create_subkey(ARP_KEY) {
        for (name, value) in arp_values(install_dir, env!("CARGO_PKG_VERSION"), size_kb) {
            let _ = arp.set_value(name, &value);
        }
        // ARP expects EstimatedSize as REG_DWORD; overwrite the string form.
        let _ = arp.set_value("EstimatedSize", &size_kb);
        let _ = arp.set_value("NoModify", &1u32);
        let _ = arp.set_value("NoRepair", &1u32);
    }
}

/// Extracts the payload to the install directory, overwriting v1 files.
fn extract_payload(install_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(install_dir)
        .map_err(|e| format!("cannot create {}: {e}", install_dir.display()))?;
    for (name, bytes) in [
        ("ProjectEngage.exe", UI_EXE),
        ("engage-service.exe", SERVICE_EXE),
        ("Uninstall.exe", UNINSTALL_EXE),
    ] {
        fs::write(install_dir.join(name), bytes)
            .map_err(|e| format!("cannot write {name}: {e}"))?;
    }
    Ok(())
}

/// Runs the extracted `engage-service.exe --install` hidden and retries until
/// the SCM reports RUNNING (covers a stale ERROR_SERVICE_MARKED_FOR_DELETE
/// registration, 1072). Fails with a MessageBox after 10 s.
fn install_and_start_service(install_dir: &Path) {
    let program = install_dir.join("engage-service.exe").to_string_lossy().into_owned();
    let deadline = Instant::now() + SERVICE_TIMEOUT;
    loop {
        let _ = hidden(&program).arg("--install").status();
        if let Some(state) = unsafe { service_state() } {
            log_install(&format!("service state after --install: {}", state.0));
            if state == SERVICE_RUNNING {
                return;
            }
        }
        if Instant::now() >= deadline {
            fail("The Project Engage service did not reach RUNNING within 10 s. See %TEMP%\\project_engage_installer.log.");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Launches the UI as the shell user with the non-elevated shell token.
/// A plain spawn from this elevated installer would make the tray UI admin.
unsafe fn launch_ui_as_shell_user(install_dir: &Path) -> Result<(), String> {
    let shell_window = GetShellWindow();
    if shell_window.0.is_null() {
        return Err("GetShellWindow returned no shell window".to_string());
    }
    let mut shell_pid = 0u32;
    GetWindowThreadProcessId(shell_window, Some(&mut shell_pid));
    if shell_pid == 0 {
        return Err("could not resolve the shell process id".to_string());
    }

    let shell_process = OpenProcess(PROCESS_QUERY_INFORMATION, false, shell_pid).map_err(|e| {
        format!(
            "OpenProcess(shell) failed (win32 {}): {e}",
            win32_code(&e)
        )
    })?;
    let mut shell_token = windows::Win32::Foundation::HANDLE::default();
    OpenProcessToken(shell_process, TOKEN_DUPLICATE | TOKEN_QUERY, &mut shell_token).map_err(
        |e| format!("OpenProcessToken failed (win32 {}): {e}", win32_code(&e)),
    )?;
    let mut primary_token = windows::Win32::Foundation::HANDLE::default();
    DuplicateTokenEx(
        shell_token,
        TOKEN_ACCESS_MASK(MAXIMUM_ALLOWED),
        None,
        SecurityImpersonation,
        TokenPrimary,
        &mut primary_token,
    )
    .map_err(|e| {
        format!(
            "DuplicateTokenEx failed (win32 {}): {e}",
            win32_code(&e)
        )
    })?;

    let exe = install_dir.join("ProjectEngage.exe");
    let mut command_line: Vec<u16> = format!("\"{}\"", exe.display())
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let wide_dir: Vec<u16> = install_dir
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let mut startup = STARTUPINFOW::default();
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut process_info = PROCESS_INFORMATION::default();

    let result = CreateProcessWithTokenW(
        primary_token,
        CREATE_PROCESS_LOGON_FLAGS(0),
        PCWSTR::null(),
        PWSTR(command_line.as_mut_ptr()),
        PROCESS_CREATION_FLAGS(CREATE_NO_WINDOW),
        None,
        PCWSTR(wide_dir.as_ptr()),
        &startup,
        &mut process_info,
    );

    let _ = CloseHandle(process_info.hProcess);
    let _ = CloseHandle(process_info.hThread);
    let _ = CloseHandle(primary_token);
    let _ = CloseHandle(shell_token);
    let _ = CloseHandle(shell_process);

    result.map_err(|e| {
        format!(
            "CreateProcessWithTokenW failed (win32 {}): {e}",
            win32_code(&e)
        )
    })
}

unsafe fn open_sc_manager() -> Result<SC_HANDLE, String> {
    OpenSCManagerW(None, None, SC_MANAGER_ALL_ACCESS).map_err(|e| {
        format!(
            "OpenSCManagerW failed (win32 {}): {e}",
            win32_code(&e)
        )
    })
}

/// Reads the service state through the SCM (no `sc.exe` parsing).
unsafe fn service_state() -> Option<SERVICE_STATUS_CURRENT_STATE> {
    let manager = match open_sc_manager() {
        Ok(manager) => manager,
        Err(_) => return None,
    };
    let service = match OpenServiceW(manager, PCWSTR(wide(SERVICE_NAME).as_ptr()), SERVICE_QUERY_STATUS) {
        Ok(service) => service,
        Err(_) => {
            let _ = CloseServiceHandle(manager);
            return None;
        }
    };
    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut bytes = std::slice::from_raw_parts_mut(
        &mut status as *mut _ as *mut u8,
        std::mem::size_of::<SERVICE_STATUS_PROCESS>(),
    );
    let mut needed = 0u32;
    let ok = QueryServiceStatusEx(
        service,
        SC_STATUS_PROCESS_INFO,
        Some(&mut bytes),
        &mut needed,
    )
    .is_ok();
    let _ = CloseServiceHandle(service);
    let _ = CloseServiceHandle(manager);
    ok.then(|| status.dwCurrentState)
}

/// Removes the ProjectEngage service even when the running binary ignores
/// STOP (the v1 stop handler never signals its loop): kill the service
/// process by PID and image name, delete the registration, and poll until the
/// SCM reports ERROR_SERVICE_DOES_NOT_EXIST so the payload can be
/// overwritten and re-registered without hitting ERROR_SERVICE_MARKED_FOR_DELETE.
unsafe fn force_remove_service() -> Result<(), String> {
    let manager = open_sc_manager()?;
    let service = match OpenServiceW(manager, PCWSTR(wide(SERVICE_NAME).as_ptr()), SERVICE_ALL_ACCESS) {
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
            kill_by_pid(status.dwProcessId);
        }
        kill_by_image("engage-service.exe");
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

fn main() {
    // 1. Self-elevate once: writing Program Files, the SCM, and scheduled
    //    tasks need admin. This is the only UAC prompt of the whole install.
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
                    return; // elevated child runs the install; this launcher exits
                }
            }
        }
        fail("Administrator rights are required to install Project Engage.");
    }

    log_install("installing...");
    let install_dir = install_dir();
    log_install(&format!("install dir: {}", install_dir.display()));

    // 2. Migration from v1: kill the old UI, delete the legacy elevated task.
    kill_by_image("ProjectEngage.exe");
    kill_by_image("engage-ui.exe");
    std::thread::sleep(Duration::from_millis(500));
    delete_task(LEGACY_TASK_NAME);

    // 2a. Try the new service binary's --uninstall first (hidden); its exit
    //     code is not trusted — the SCM check below is the source of truth.
    let temp_service = std::env::temp_dir().join("engage-service-install.exe");
    if let Err(e) = fs::write(&temp_service, SERVICE_EXE) {
        fail(&format!("Cannot extract service payload to temp: {e}"));
    }
    let temp_program = temp_service.to_string_lossy().into_owned();
    match hidden(&temp_program).arg("--uninstall").status() {
        Ok(_) => log_install("legacy --uninstall attempted (exit code ignored)"),
        Err(e) => log_install(&format!("legacy --uninstall skipped: {e}")),
    }
    let _ = fs::remove_file(&temp_service);

    // 2b. Force-remove the old registration even when the v1 service ignores
    //     STOP (the v1 stop handler never signals its loop).
    if let Err(e) = unsafe { force_remove_service() } {
        fail(&format!(
            "Cannot remove the previous Project Engage service: {e}"
        ));
    }

    // 3. Extract the payload, overwriting the v1 files. ProgramData config is
    //    never touched; back it up once for the migration record.
    if let Err(e) = extract_payload(&install_dir) {
        fail(&format!("Cannot extract payload to {}: {e}", install_dir.display()));
    }
    backup_v1_config_once();

    // 4. Register + start the service through the SCM API (idempotent),
    //    retrying while the SCM still reports a stale registration.
    install_and_start_service(&install_dir);

    // 5. Restart the service on crash (5 s / 10 s / 30 s, reset after 1 day).
    if let Err(e) = unsafe { configure_failure_actions() } {
        log_install(&format!("failure actions not configured: {e}"));
    }

    // 6. Autostart: HKCU Run launches the non-elevated tray UI with the
    //    user's own token (no UAC, no scheduled task).
    set_autostart_run(&install_dir);
    delete_legacy_startup_shortcut();

    // 7. Pre-create the narrow highest-privilege repair task. The UI triggers
    //    it with a hidden schtasks /run; Repair never elevates from the UI.
    if let Err(e) = create_repair_task(&install_dir) {
        log_install(&format!("repair task not created: {e}"));
        warn(&format!(
            "The silent repair task could not be created ({e}).\nThe app still installed, but Repair will report: reinstall Project Engage."
        ));
    }

    // 8. Add/Remove Programs.
    write_arp(&install_dir);

    // 9. Launch the UI as the shell user (non-elevated). If that is not
    //    feasible, skip the launch rather than start an elevated tray UI.
    match unsafe { launch_ui_as_shell_user(&install_dir) } {
        Ok(()) => log_install("UI launched as the shell user"),
        Err(e) => {
            log_install(&format!("shell-user launch skipped: {e}"));
            warn(
                "Project Engage installed.\n\nIt was not launched automatically because it must run non-elevated.\nLaunch it from the Start menu or at the next logon.",
            );
        }
    }

    log_install("install complete");

    // 10. Done. No further UAC: launch, logon, and repair are all silent.
    let final_text = format!(
        "Project Engage {} has been installed.\n\n\
         • The service is running as LocalSystem\n\
         • No UAC prompt during normal use, logon, or Repair\n\
         • Repair is silent (pre-created scheduled task)\n\
         • The app starts automatically at logon\n\n\
         The UAC prompt you approved was for this installer only.",
        env!("CARGO_PKG_VERSION")
    );
    let text = wide(&final_text);
    unsafe {
        let _ = MessageBoxW(
            HWND::default(),
            PCWSTR(text.as_ptr()),
            w!("Project Engage Installed"),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_dir_joins_program_files_with_the_product_folder() {
        assert_eq!(
            install_dir_from(r"C:\Program Files"),
            PathBuf::from(r"C:\Program Files\ProjectEngage")
        );
        assert_eq!(
            install_dir_from(r"D:\Program Files"),
            PathBuf::from(r"D:\Program Files\ProjectEngage")
        );
    }

    #[test]
    fn repair_task_create_args_quote_the_action_and_set_highest_interactive() {
        let args = repair_task_create_args(Path::new(r"C:\Program Files\ProjectEngage"));
        assert_eq!(
            args,
            vec![
                "/create".to_string(),
                "/tn".to_string(),
                "ProjectEngageServiceRepair".to_string(),
                "/tr".to_string(),
                r#""C:\Program Files\ProjectEngage\ProjectEngage.exe" --repair"#.to_string(),
                "/sc".to_string(),
                "onlogon".to_string(),
                "/rl".to_string(),
                "highest".to_string(),
                "/it".to_string(),
                "/f".to_string(),
            ]
        );
    }

    #[test]
    fn autostart_run_value_quotes_the_ui_exe() {
        assert_eq!(
            autostart_run_value(Path::new(r"C:\Program Files\ProjectEngage")),
            r#""C:\Program Files\ProjectEngage\ProjectEngage.exe""#
        );
    }

    #[test]
    fn failure_actions_restart_with_backoff_and_reset_after_one_day() {
        let (reset_period, actions) = failure_actions_spec();
        assert_eq!(reset_period, 86_400);
        assert_eq!(actions, vec![(1, 5_000), (1, 10_000), (1, 30_000)]);
    }

    #[test]
    fn v1_config_backup_happens_only_when_config_exists_and_no_backup_does() {
        assert!(should_backup_v1_config(true, false));
        assert!(!should_backup_v1_config(true, true));
        assert!(!should_backup_v1_config(false, false));
        assert!(!should_backup_v1_config(false, true));
    }

    #[test]
    fn estimated_size_kb_sums_file_sizes_rounded_up_to_kib() {
        let dir =
            std::env::temp_dir().join(format!("engage-installer-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let full_kib = dir.join("full.bin");
        let partial = dir.join("partial.bin");
        std::fs::write(&full_kib, vec![0u8; 1024]).unwrap();
        std::fs::write(&partial, vec![0u8; 1]).unwrap();

        assert_eq!(
            estimated_size_kb(&[full_kib.clone(), partial.clone(), dir.join("missing.bin")]),
            2
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn arp_values_carry_version_install_location_and_quoted_uninstall_string() {
        let values = arp_values(Path::new(r"C:\Program Files\ProjectEngage"), "2.0.0", 1234);
        let map: std::collections::HashMap<&str, String> = values.into_iter().collect();
        assert_eq!(map["DisplayName"], "Project Engage");
        assert_eq!(map["DisplayVersion"], "2.0.0");
        assert_eq!(map["Publisher"], "Project Engage");
        assert_eq!(map["InstallLocation"], r"C:\Program Files\ProjectEngage");
        assert_eq!(map["EstimatedSize"], "1234");
        assert_eq!(
            map["UninstallString"],
            r#""C:\Program Files\ProjectEngage\Uninstall.exe""#
        );
        assert_eq!(
            map["DisplayIcon"],
            r#""C:\Program Files\ProjectEngage\ProjectEngage.exe""#
        );
    }
}
