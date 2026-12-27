#![windows_subsystem = "windows"]
//! Project Engage - Tray UI.
//!
//! Non-elevated client of the engage-service Windows Service: tray icon,
//! native-control flyout, and named-pipe IPC through the sampler thread. The
//! service is the only hardware writer. Normal startup never elevates, never
//! spawns a process, and never talks to the service before the single-instance
//! mutex is held.

mod autostart;
mod flyout;
mod ipc_client;
mod platform;
mod sampler;
mod theme;

use autostart::{is_autostart_enabled, set_autostart_enabled};
use flyout::model;
use flyout::{schedule_dialog_hwnd, FlyoutWindow};
use platform::spawn::hidden_command;
use std::env;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Duration;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, SetLastError, ERROR_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, POINT,
    WIN32_ERROR, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CheckMenuRadioItem, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, IsChild,
    IsDialogMessageW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SendMessageW, SetForegroundWindow, TrackPopupMenu, TranslateMessage,
    BM_CLICK, HICON, HMENU, IDI_APPLICATION, MF_BYCOMMAND, MF_CHECKED, MF_POPUP, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WINDOW_EX_STYLE, WM_COMMAND,
    WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WM_SETTINGCHANGE,
    WM_USER, WNDCLASSW, WS_OVERLAPPED,
};

const WM_TRAYICON: u32 = WM_USER + 100;
const TRAY_ICON_UID: u32 = 1001;
static mut WM_TASKBAR_CREATED: u32 = 0;

const ID_TRAY_LIMIT_70: usize = 2001;
const ID_TRAY_LIMIT_80: usize = 2002;
const ID_TRAY_LIMIT_90: usize = 2003;
const ID_TRAY_ONE_SHOT: usize = 2004;
const ID_TRAY_AUTOSTART: usize = 2005;
const ID_TRAY_OPEN_PANEL: usize = 2006;
const ID_TRAY_EXIT_UI: usize = 2007;
const ID_TRAY_REPAIR_SERVICE: usize = 2008;
const ID_TRAY_POWER_TELEMETRY: usize = 2009;
const ID_TRAY_SAVE_DIAGNOSTICS: usize = 2010;
const ID_TRAY_LIMIT_100: usize = 2011;
const ID_TRAY_EXPERIMENTAL: usize = 2012;
const ID_TRAY_THEME_FOLLOW: usize = 2013;
const ID_TRAY_THEME_LIGHT: usize = 2014;
const ID_TRAY_THEME_DARK: usize = 2015;

/// Bounds the second-instance window search to 400 ms, under the 500 ms budget.
const SECOND_INSTANCE_ATTEMPTS: u32 = 10;
const SECOND_INSTANCE_RETRY_MS: u64 = 40;

static mut APP_INSTANCE: windows::Win32::Foundation::HMODULE =
    windows::Win32::Foundation::HMODULE(std::ptr::null_mut());

/// The one HICON this process owns, created on the first add and reused for
/// every `TaskbarCreated` re-add, so Explorer restarts cannot leak handles.
static TRAY_ICON_HANDLE: AtomicIsize = AtomicIsize::new(0);

/// Rotate an oversized log to `<name>.1` (overwriting the old backup; max
/// one backup) before appending. Bounded growth, no new crate.
const LOG_ROTATE_BYTES: u64 = 1_048_576; // 1 MB

fn rotate_log_if_oversized(log: &Path, max_bytes: u64) {
    let oversized = std::fs::metadata(log).map_or(false, |m| m.len() > max_bytes);
    if !oversized {
        return;
    }
    let backup = log.with_extension("log.1");
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::rename(log, &backup);
}

fn log_debug(msg: &str) {
    use std::io::Write;
    let temp_log = std::env::temp_dir().join("project_engage_ui.log");
    rotate_log_if_oversized(&temp_log, LOG_ROTATE_BYTES);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(temp_log)
    {
        let _ = writeln!(f, "[{}] {}", chrono_lite(), msg);
        let _ = f.flush();
    }
}

fn chrono_lite() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Headless repair mode. The installer pre-creates the highest-privilege
/// interactive task `ProjectEngageServiceRepair` that runs this exe with
/// `--repair`; the UI only triggers that task with a hidden `schtasks /run`
/// and never elevates itself. This mode has no tray window, no mutex, no
/// console; it installs/repairs the service through the service binary
/// (SCM API, idempotent) and exits.
fn run_repair() -> Result<(), String> {
    log_debug("repair mode: elevated --repair started");

    let exe = env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    let service_exe: PathBuf = exe
        .parent()
        .map(|parent| parent.join("engage-service.exe"))
        .ok_or_else(|| "current exe has no parent directory".to_string())?;

    if !service_exe.is_file() {
        log_debug(&format!(
            "repair: engage-service.exe not found next to the UI at {}",
            service_exe.display()
        ));
        return Ok(());
    }

    let output = hidden_command(&service_exe).arg("--install").output();
    match output {
        Ok(output) => {
            let code = output.status.code().unwrap_or(-1);
            log_debug(&format!(
                "repair: engage-service.exe --install exit code {code}; stdout: {}; stderr: {}",
                String::from_utf8_lossy(&output.stdout).trim(),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Err(e) => log_debug(&format!(
            "repair: failed to spawn engage-service.exe --install: {e}"
        )),
    }

    Ok(())
}

/// The narrow highest-privilege scheduled task the installer pre-creates so
/// Repair never elevates from the UI: fixed action, interactive token only,
/// no arbitrary arguments.
pub(crate) const REPAIR_TASK_NAME: &str = "ProjectEngageServiceRepair";

/// Arguments for the hidden `schtasks /run` that triggers the repair task.
pub(crate) fn repair_task_run_args() -> Vec<&'static str> {
    vec!["/run", "/tn", REPAIR_TASK_NAME]
}

/// Recorded when the repair task cannot be triggered (missing or failed).
pub(crate) const REPAIR_TASK_MISSING_MESSAGE: &str =
    "Repair task missing; reinstall Project Engage.";

/// Triggers the pre-created repair task through a hidden `schtasks /run`:
/// no UAC, no console window, no elevation in this process. The elevated task
/// runs this same exe headless with `--repair`; the sampler then polls the
/// service status at 1 Hz until it is back. There is no elevated fallback.
pub(crate) fn request_service_repair() {
    log_debug("repair: triggering scheduled task via hidden schtasks /run");
    let result = hidden_command(Path::new("schtasks"))
        .args(repair_task_run_args())
        .output();
    match result {
        Ok(output) if output.status.success() => {
            log_debug("repair: schtasks /run accepted; sampler polls until the service is back");
        }
        Ok(output) => {
            log_debug(&format!(
                "repair: schtasks /run failed (exit {}): {}",
                output.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
            sampler::note_error(REPAIR_TASK_MISSING_MESSAGE.to_string());
        }
        Err(e) => {
            log_debug(&format!("repair: failed to spawn schtasks: {e}"));
            sampler::note_error(REPAIR_TASK_MISSING_MESSAGE.to_string());
        }
    }
}

/// Second instance: locate the first instance's tray window and ask it to open
/// the panel, then exit. Bounded to 400 ms so this never hangs the launcher.
fn signal_existing_tray_window() {
    for _ in 0..SECOND_INSTANCE_ATTEMPTS {
        // Class-only search: the tray window keeps its product title, so
        // discovery must not depend on the window name.
        let found = unsafe { FindWindowW(w!("EngageTrayWindowClass"), PCWSTR::null()) };
        if let Ok(hwnd) = found {
            if hwnd.0 as usize != 0 {
                unsafe {
                    let _ = PostMessageW(
                        hwnd,
                        WM_COMMAND,
                        WPARAM(ID_TRAY_OPEN_PANEL),
                        LPARAM(0),
                    );
                    let _ = SetForegroundWindow(hwnd);
                }
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(SECOND_INSTANCE_RETRY_MS));
    }
    log_debug("signal_existing_tray_window: no tray window found");
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    std::panic::set_hook(Box::new(|info| {
        log_debug(&format!("FATAL PANIC: {:?}", info));
    }));

    let args: Vec<String> = env::args().collect();
    log_debug(&format!("ProjectEngage started with args: {:?}", args));

    // --repair: headless helper mode run by the pre-created repair task.
    // No tray window, no single-instance mutex.
    if args.iter().any(|arg| arg == "--repair") {
        if let Err(e) = run_repair() {
            log_debug(&format!("repair failed: {e}"));
        }
        return Ok(());
    }

    // Single-instance mutex FIRST: before any autostart, IPC, or repair work.
    unsafe {
        SetLastError(WIN32_ERROR(0));
        let _mutex = CreateMutexW(None, true, w!("ProjectEngageMasterMutex"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            log_debug("Existing ProjectEngage process running. Signaling to open panel...");
            signal_existing_tray_window();
            return Ok(());
        }
    }

    log_debug("Single instance lock acquired. Proceeding to launch UI...");

    // Warm the autostart cache once at startup: the flyout, menu, and tooltip
    // then read only the atomic, never the registry.
    let _ = is_autostart_enabled();
    theme::init();

    unsafe {
        let module = GetModuleHandleW(PCWSTR::null())?;
        let instance: HINSTANCE = module.into();

        let class_name = w!("EngageTrayWindowClass");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: instance,
            lpszClassName: class_name,
            ..Default::default()
        };
        let reg = RegisterClassW(&wc);
        log_debug(&format!("RegisterClassW returned atom: {}", reg));

        WM_TASKBAR_CREATED = RegisterWindowMessageW(w!("TaskbarCreated"));

        // NULL parent (HWND::default()), not HWND_MESSAGE, so Explorer and
        // FindWindowW(class, nullptr) can find it.
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class_name,
            w!("EngageTrayHiddenWindow"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            HWND::default(),
            HMENU::default(),
            instance,
            None,
        ) {
            Ok(h) => {
                log_debug(&format!("CreateWindowExW success: HWND({:?})", h.0));
                h
            }
            Err(e) => {
                log_debug(&format!("CreateWindowExW FAILED: {e}"));
                return Err(Box::new(e));
            }
        };

        APP_INSTANCE = module;

        sampler::start(hwnd);

        // Initialize System Tray Icon
        if let Err(e) = add_tray_icon(hwnd) {
            log_debug(&format!("add_tray_icon FAILED: {e}"));
        } else {
            log_debug("add_tray_icon succeeded.");
        }

        update_tray_tooltip(hwnd);

        // Show the panel on launch; its first paint reads the sampler cache.
        FlyoutWindow::show();

        log_debug("System Tray & Flyout initialized. Entering Win32 Message Loop.");

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            if let Some(flyout) = FlyoutWindow::hwnd() {
                let belongs = msg.hwnd.0 == flyout.0 || IsChild(flyout, msg.hwnd).as_bool();
                if belongs && msg.message == WM_KEYDOWN && msg.wParam.0 as u16 == VK_RETURN.0 {
                    // Native buttons activate on Space; Enter reaches them only
                    // through a dialog default button, which this panel has none of.
                    SendMessageW(msg.hwnd, BM_CLICK, WPARAM(0), LPARAM(0));
                    continue;
                }
                if belongs && IsDialogMessageW(flyout, &msg).as_bool() {
                    continue;
                }
            }
            if let Some(dialog) = schedule_dialog_hwnd() {
                let belongs = msg.hwnd.0 == dialog.0 || IsChild(dialog, msg.hwnd).as_bool();
                if belongs && msg.message == WM_KEYDOWN && msg.wParam.0 as u16 == VK_RETURN.0 {
                    SendMessageW(msg.hwnd, BM_CLICK, WPARAM(0), LPARAM(0));
                    continue;
                }
                if belongs && IsDialogMessageW(dialog, &msg).as_bool() {
                    continue;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        log_debug("Message loop exited. Cleaning up tray icon.");
        remove_tray_icon(hwnd);
    }

    Ok(())
}

unsafe fn create_tray_icon(instance: windows::Win32::Foundation::HMODULE) -> HICON {
    let mut and_mask = [0xFFu8; 32]; // 16x16 1-bit mask (1 = transparent, 0 = draw pixel)
    let mut xor_mask = [0u8; 16 * 16 * 4]; // 16x16 BGRA

    for y in 0..16 {
        for x in 0..16 {
            let idx = (y * 16 + x) * 4;
            let is_casing = ((x == 2 || x == 12) && (y >= 3 && y <= 12))
                || ((y == 3 || y == 12) && (x >= 2 && x <= 12))
                || ((x >= 13 && x <= 14) && (y >= 6 && y <= 9));

            let is_bolt = (x == 7 && y >= 5 && y <= 7)
                || (x == 6 && y == 7)
                || (x == 8 && y == 7)
                || (x == 7 && y >= 7 && y <= 10)
                || (x == 6 && y == 9);

            if is_casing {
                xor_mask[idx] = 0xFF;
                xor_mask[idx + 1] = 0xF0;
                xor_mask[idx + 2] = 0x00;
                xor_mask[idx + 3] = 0xFF;
                let bit_idx = (y * 16 + x) as usize;
                and_mask[bit_idx / 8] &= !(1 << (7 - (bit_idx % 8)));
            } else if is_bolt {
                xor_mask[idx] = 0x00;
                xor_mask[idx + 1] = 0xE0;
                xor_mask[idx + 2] = 0xFF;
                xor_mask[idx + 3] = 0xFF;
                let bit_idx = (y * 16 + x) as usize;
                and_mask[bit_idx / 8] &= !(1 << (7 - (bit_idx % 8)));
            }
        }
    }

    match CreateIcon(
        instance,
        16,
        16,
        1,
        32,
        and_mask.as_ptr(),
        xor_mask.as_ptr(),
    ) {
        Ok(icon) => icon,
        Err(_) => LoadIconW(None, IDI_APPLICATION).unwrap_or(HICON(std::ptr::null_mut())),
    }
}

/// The tray icon, created at most once per process. Deliberately never
/// destroyed: the `IDI_APPLICATION` fallback is a shared system icon, and the
/// icon outlives every tray re-add anyway.
unsafe fn tray_icon() -> HICON {
    let cached = TRAY_ICON_HANDLE.load(Ordering::Acquire);
    if cached != 0 {
        return HICON(cached as *mut c_void);
    }
    let icon = create_tray_icon(APP_INSTANCE);
    TRAY_ICON_HANDLE.store(icon.0 as isize, Ordering::Release);
    icon
}

unsafe fn add_tray_icon(hwnd: HWND) -> Result<(), windows::core::Error> {
    let icon = tray_icon();

    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_UID;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAYICON;
    nid.hIcon = icon;

    // No NIF_INFO balloon: launching or re-adding the icon after
    // TaskbarCreated must never toast.
    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    Ok(())
}

fn tray_tooltip_text() -> String {
    match sampler::cached_status() {
        None => "Project Engage: Initializing...".to_string(),
        Some(status) if !status.success => {
            "Project Engage: Service offline (repair from the tray menu)".to_string()
        }
        Some(status) => {
            let limit = model::effective_limit(&status);
            let mode = if status.is_charging {
                "charging"
            } else if status.is_plugged_in {
                "protected"
            } else {
                "on battery"
            };
            format!(
                "Project Engage: limit {limit}%, battery {}% ({mode})",
                status.battery_percent
            )
        }
    }
}

unsafe fn update_tray_tooltip(hwnd: HWND) {
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_UID;
    nid.uFlags = NIF_TIP;

    let text = tray_tooltip_text();
    for (i, c) in text.encode_utf16().enumerate().take(127) {
        nid.szTip[i] = c;
    }

    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_UID;
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn add_menu_item(menu: HMENU, id: usize, text: PCWSTR, checked: bool) {
    let flags = if checked {
        MF_STRING | MF_CHECKED
    } else {
        MF_STRING | MF_UNCHECKED
    };
    let _ = AppendMenuW(menu, flags, id, text);
}

unsafe fn add_menu_separator(menu: HMENU) {
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
}

unsafe fn append_theme_menu(menu: HMENU) {
    let submenu = match CreatePopupMenu() {
        Ok(m) => m,
        Err(_) => return,
    };
    add_menu_item(submenu, ID_TRAY_THEME_FOLLOW, w!("Follow Windows"), false);
    add_menu_item(submenu, ID_TRAY_THEME_LIGHT, w!("Light"), false);
    add_menu_item(submenu, ID_TRAY_THEME_DARK, w!("Dark"), false);
    let checked = match theme::preference() {
        theme::ThemePreference::System => ID_TRAY_THEME_FOLLOW,
        theme::ThemePreference::Light => ID_TRAY_THEME_LIGHT,
        theme::ThemePreference::Dark => ID_TRAY_THEME_DARK,
    };
    let _ = CheckMenuRadioItem(
        submenu,
        ID_TRAY_THEME_FOLLOW as u32,
        ID_TRAY_THEME_DARK as u32,
        checked as u32,
        MF_BYCOMMAND.0,
    );
    let _ = AppendMenuW(menu, MF_POPUP, submenu.0 as usize, w!("Theme"));
}

fn apply_theme_preference(preference: theme::ThemePreference) {
    if let Err(error) = theme::set_preference(preference) {
        log_debug(&format!("theme preference failed: {error}"));
    }
    flyout::notify_theme_changed();
}

unsafe fn append_limit_items(menu: HMENU, status: &engage_ipc::IpcResponse) {
    let effective = model::effective_limit(status);
    match model::limit_capability(&status.capability) {
        model::LimitCapability::Variable => {
            for (id, percent) in [
                (ID_TRAY_LIMIT_70, 70),
                (ID_TRAY_LIMIT_80, 80),
                (ID_TRAY_LIMIT_90, 90),
                (ID_TRAY_LIMIT_100, 100),
            ] {
                let checked = status.active_limit == percent && !status.one_shot_active;
                let label = match percent {
                    70 => w!("Limit 70%"),
                    80 => w!("Limit 80%"),
                    90 => w!("Limit 90%"),
                    _ => w!("Limit 100%"),
                };
                add_menu_item(menu, id, label, checked);
            }
        }
        model::LimitCapability::Fixed => {
            // FR-4: the two presets, checked against what the hardware holds.
            let idle = !status.one_shot_active;
            add_menu_item(
                menu,
                ID_TRAY_LIMIT_80,
                w!("Hold at 80%"),
                idle && effective == 80,
            );
            add_menu_item(
                menu,
                ID_TRAY_LIMIT_100,
                w!("Full charge (100%)"),
                idle && effective >= 100,
            );
        }
        model::LimitCapability::Experimental | model::LimitCapability::Unsupported => {}
    }
}

unsafe fn show_context_menu(hwnd: HWND) {
    let menu = match CreatePopupMenu() {
        Ok(m) => m,
        Err(_) => return,
    };

    let status = sampler::cached_status();
    match status.as_ref() {
        // Before the first sample the tray cannot know the capabilities.
        None => {
            add_menu_item(menu, ID_TRAY_OPEN_PANEL, w!("Open Project Engage"), false);
            add_menu_separator(menu);
            add_menu_item(menu, ID_TRAY_REPAIR_SERVICE, w!("Repair service"), false);
            add_menu_separator(menu);
            append_theme_menu(menu);
            add_menu_separator(menu);
            add_menu_item(menu, ID_TRAY_EXIT_UI, w!("Exit Project Engage"), false);
        }
        Some(status) if !status.success => {
            add_menu_item(
                menu,
                ID_TRAY_AUTOSTART,
                w!("Start at logon"),
                is_autostart_enabled(),
            );
            add_menu_item(
                menu,
                ID_TRAY_POWER_TELEMETRY,
                w!("Power telemetry"),
                sampler::telemetry_enabled(),
            );
            add_menu_separator(menu);
            append_theme_menu(menu);
            add_menu_separator(menu);
            add_menu_item(menu, ID_TRAY_OPEN_PANEL, w!("Open Project Engage"), false);
            add_menu_item(menu, ID_TRAY_REPAIR_SERVICE, w!("Repair service"), false);
            add_menu_separator(menu);
            add_menu_item(menu, ID_TRAY_EXIT_UI, w!("Exit Project Engage"), false);
        }
        Some(status) => {
            append_limit_items(menu, status);
            if matches!(
                model::limit_capability(&status.capability),
                model::LimitCapability::Variable | model::LimitCapability::Fixed
            ) {
                add_menu_separator(menu);
                add_menu_item(
                    menu,
                    ID_TRAY_ONE_SHOT,
                    w!("One-shot to 100%"),
                    status.one_shot_active,
                );
            }
            add_menu_separator(menu);
            add_menu_item(
                menu,
                ID_TRAY_AUTOSTART,
                w!("Start at logon"),
                is_autostart_enabled(),
            );
            add_menu_item(
                menu,
                ID_TRAY_POWER_TELEMETRY,
                w!("Power telemetry"),
                sampler::telemetry_enabled(),
            );
            add_menu_item(menu, ID_TRAY_SAVE_DIAGNOSTICS, w!("Save diagnostics"), false);
            // Q-10: available for every controller, including Unsupported.
            add_menu_item(
                menu,
                ID_TRAY_EXPERIMENTAL,
                w!("Experimental vendors (restart)"),
                status.experimental_vendors,
            );
            add_menu_separator(menu);
            append_theme_menu(menu);
            add_menu_separator(menu);
            add_menu_item(menu, ID_TRAY_OPEN_PANEL, w!("Open Project Engage"), false);
            add_menu_separator(menu);
            add_menu_item(menu, ID_TRAY_EXIT_UI, w!("Exit Project Engage"), false);
        }
    }

    let mut cursor_pos = POINT::default();
    let _ = GetCursorPos(&mut cursor_pos);

    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN,
        cursor_pos.x,
        cursor_pos.y,
        0,
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAYICON => {
            let event = lparam.0 as u32;
            match event {
                WM_LBUTTONUP => {
                    FlyoutWindow::tray_left_click();
                    update_tray_tooltip(hwnd);
                }
                WM_LBUTTONDBLCLK => {
                    FlyoutWindow::show();
                    update_tray_tooltip(hwnd);
                }
                WM_RBUTTONUP => {
                    show_context_menu(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as usize;
            match id {
                ID_TRAY_LIMIT_70 => sampler::set_limit(70),
                ID_TRAY_LIMIT_80 => sampler::set_limit(80),
                ID_TRAY_LIMIT_90 => sampler::set_limit(90),
                ID_TRAY_LIMIT_100 => sampler::set_limit(100),
                ID_TRAY_EXPERIMENTAL => {
                    if let Some(status) = sampler::cached_status() {
                        sampler::set_experimental_vendors(!status.experimental_vendors);
                    }
                }
                ID_TRAY_ONE_SHOT => {
                    if let Some(status) = sampler::cached_status() {
                        sampler::set_one_shot(!status.one_shot_active);
                    }
                }
                ID_TRAY_AUTOSTART => {
                    if let Err(e) = set_autostart_enabled(!is_autostart_enabled()) {
                        log_debug(&format!("autostart toggle failed: {e}"));
                    }
                }
                ID_TRAY_POWER_TELEMETRY => {
                    sampler::set_telemetry_enabled(!sampler::telemetry_enabled());
                }
                ID_TRAY_THEME_FOLLOW => apply_theme_preference(theme::ThemePreference::System),
                ID_TRAY_THEME_LIGHT => apply_theme_preference(theme::ThemePreference::Light),
                ID_TRAY_THEME_DARK => apply_theme_preference(theme::ThemePreference::Dark),
                ID_TRAY_SAVE_DIAGNOSTICS => sampler::save_diagnostics(),
                ID_TRAY_OPEN_PANEL => FlyoutWindow::show(),
                ID_TRAY_REPAIR_SERVICE => request_service_repair(),
                ID_TRAY_EXIT_UI => {
                    remove_tray_icon(hwnd);
                    PostQuitMessage(0);
                    return LRESULT(0);
                }
                _ => {}
            }
            update_tray_tooltip(hwnd);
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if theme::on_setting_change(wparam.0, lparam.0) {
                flyout::notify_theme_changed();
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        msg if msg == sampler::WM_APP_STATUS => {
            update_tray_tooltip(hwnd);
            LRESULT(0)
        }
        msg if msg == sampler::WM_APP_DIAGNOSTICS => {
            update_tray_tooltip(hwnd);
            LRESULT(0)
        }
        _ if msg == unsafe { WM_TASKBAR_CREATED } && msg != 0 => {
            log_debug("TaskbarCreated message received. Re-adding tray icon.");
            let _ = add_tray_icon(hwnd);
            update_tray_tooltip(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repair_trigger_runs_the_precreated_task() {
        assert_eq!(REPAIR_TASK_NAME, "ProjectEngageServiceRepair");
        assert_eq!(repair_task_run_args(), vec!["/run", "/tn", REPAIR_TASK_NAME]);
    }

    #[test]
    fn repair_missing_message_tells_the_user_to_reinstall() {
        assert_eq!(
            REPAIR_TASK_MISSING_MESSAGE,
            "Repair task missing; reinstall Project Engage."
        );
    }

    #[test]
    fn rotate_log_if_oversized_renames_to_dot_one_once() {
        let dir = std::env::temp_dir().join(format!("engage-ui-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("project_engage_ui.log");
        let backup = dir.join("project_engage_ui.log.1");

        // Under the limit: no-op.
        std::fs::write(&log, vec![b'x'; 1024]).unwrap();
        rotate_log_if_oversized(&log, LOG_ROTATE_BYTES);
        assert!(log.exists());
        assert!(!backup.exists());

        // Over the limit: renamed to .1, old .1 overwritten, one backup max.
        std::fs::write(&log, vec![b'y'; 2 * 1024 * 1024]).unwrap();
        std::fs::write(&backup, b"stale").unwrap();
        rotate_log_if_oversized(&log, LOG_ROTATE_BYTES);
        assert!(!log.exists());
        assert_eq!(std::fs::read(&backup).unwrap().len(), 2 * 1024 * 1024);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
