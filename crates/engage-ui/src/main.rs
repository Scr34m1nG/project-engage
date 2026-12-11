#![windows_subsystem = "windows"]
//! Project Engage - Tray UI.
//!
//! Non-elevated client of the engage-service Windows Service: tray icon,
//! flyout dashboard, and named-pipe IPC. The service is the only hardware
//! writer. Normal startup never elevates, never spawns a process, and never
//! talks to the service before the single-instance mutex is held.

mod autostart;
mod flyout;
mod ipc_client;
mod platform;

use autostart::{is_autostart_enabled, set_autostart_enabled};
use engage_ipc::{IpcRequest, IpcResponse};
use flyout::FlyoutWindow;
use ipc_client::send_ipc_request_once;
use platform::spawn::hidden_command;
use std::env;
use std::path::PathBuf;
use std::time::Duration;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, SetLastError, ERROR_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, POINT,
    WIN32_ERROR, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, LoadIconW, PostMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
    TrackPopupMenu, TranslateMessage, HICON, HMENU, IDI_APPLICATION, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, SW_HIDE, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, WINDOW_EX_STYLE, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
    WM_RBUTTONUP, WM_USER, WNDCLASSW, WS_OVERLAPPED,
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

/// Bounds the second-instance window search to 400 ms, under the 500 ms budget.
const SECOND_INSTANCE_ATTEMPTS: u32 = 10;
const SECOND_INSTANCE_RETRY_MS: u64 = 40;

static mut TRAY_HWND: HWND = HWND(std::ptr::null_mut());
static mut APP_INSTANCE: windows::Win32::Foundation::HMODULE = windows::Win32::Foundation::HMODULE(std::ptr::null_mut());

fn log_debug(msg: &str) {
    use std::io::Write;
    let temp_log = std::env::temp_dir().join("project_engage_ui.log");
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

/// Elevated repair path (tray menu -> "Repair service (admin)").
/// Runs with admin rights, installs or repairs the Windows Service through the
/// service binary (SCM API, idempotent), and exits. No tray window, no mutex,
/// no console: the service child is spawned with CREATE_NO_WINDOW.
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

/// Second instance: locate the first instance's tray window and ask it to open
/// the panel, then exit. Bounded to 400 ms so this never hangs the launcher.
fn signal_existing_tray_window() {
    for _ in 0..SECOND_INSTANCE_ATTEMPTS {
        // Class-only search: a NULL window name matches any title, so this finds
        // the first instance's tray window regardless of its text.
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

    // --repair: elevated helper mode. No tray window, no single-instance mutex.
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

    // Warm the autostart cache once at startup: WM_PAINT and the tray menu
    // then read only the atomic, never the registry.
    let _ = is_autostart_enabled();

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

        // Use NULL parent (HWND::default()), NOT HWND_MESSAGE, so Explorer and FindWindowW can find it.
        // Title stays empty: the hidden message window is identified by its class,
        // and an untitled window is what FindWindowW(class, "")-style discovery expects.
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class_name,
            w!(""),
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
        TRAY_HWND = hwnd;

        // Initialize System Tray Icon
        if let Err(e) = add_tray_icon(hwnd) {
            log_debug(&format!("add_tray_icon FAILED: {e}"));
        } else {
            log_debug("add_tray_icon succeeded.");
        }

        // Update tooltip with initial status
        update_tray_tooltip(hwnd);

        // Show the flyout dashboard immediately on launch
        FlyoutWindow::show();

        log_debug("System Tray & Flyout initialized. Entering Win32 Message Loop.");

        // Win32 Message Loop
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        log_debug("Message loop exited. Cleaning up tray icon.");

        // Cleanup tray icon on exit
        remove_tray_icon(hwnd);
    }

    Ok(())
}

unsafe fn create_tray_icon(instance: windows::Win32::Foundation::HMODULE) -> HICON {
    let mut and_mask = [0xFFu8; 32]; // 16x16 1-bit mask (1 = transparent, 0 = draw pixel)
    let mut xor_mask = [0u8; 16 * 16 * 4]; // 16x16 BGRA

    // Draw an electric cyan battery icon with a lightning bolt
    for y in 0..16 {
        for x in 0..16 {
            let idx = (y * 16 + x) * 4;
            // Battery outer casing (x: 2..12, y: 3..12) and terminal (x: 13..14, y: 6..9)
            let is_casing = ((x == 2 || x == 12) && (y >= 3 && y <= 12))
                || ((y == 3 || y == 12) && (x >= 2 && x <= 12))
                || ((x >= 13 && x <= 14) && (y >= 6 && y <= 9));

            // Central electric lightning bolt
            let is_bolt = (x == 7 && y >= 5 && y <= 7)
                || (x == 6 && y == 7)
                || (x == 8 && y == 7)
                || (x == 7 && y >= 7 && y <= 10)
                || (x == 6 && y == 9);

            if is_casing {
                xor_mask[idx] = 0xFF;     // B
                xor_mask[idx + 1] = 0xF0; // G
                xor_mask[idx + 2] = 0x00; // R (Electric Cyan #00F0FF)
                xor_mask[idx + 3] = 0xFF; // Alpha
                let bit_idx = (y * 16 + x) as usize;
                and_mask[bit_idx / 8] &= !(1 << (7 - (bit_idx % 8)));
            } else if is_bolt {
                xor_mask[idx] = 0x00;     // B
                xor_mask[idx + 1] = 0xE0; // G
                xor_mask[idx + 2] = 0xFF; // R (Bright Amber/Yellow Bolt)
                xor_mask[idx + 3] = 0xFF; // Alpha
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

unsafe fn add_tray_icon(hwnd: HWND) -> Result<(), windows::core::Error> {
    let icon = create_tray_icon(APP_INSTANCE);

    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_UID;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAYICON;
    nid.hIcon = icon;

    let tip = "Project Engage: Hardware Limiter Active";
    for (i, c) in tip.encode_utf16().enumerate().take(127) {
        nid.szTip[i] = c;
    }

    // No NIF_INFO balloon: launching or re-adding the icon after
    // TaskbarCreated must never toast.

    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    Ok(())
}

unsafe fn update_tray_tooltip(hwnd: HWND) {
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_UID;
    nid.uFlags = NIF_TIP;

    let status = send_ipc_request_once(&IpcRequest::GetStatus)
        .unwrap_or_else(|_| IpcResponse::error("Service offline"));

    let tip_text = if status.success {
        let pwr = if status.is_charging {
            "Charging"
        } else if status.is_plugged_in {
            "AC Bypass"
        } else {
            "Battery"
        };
        format!(
            "Project Engage: Limit {}% | Battery {}% ({})",
            if status.one_shot_active { 100 } else { status.active_limit },
            status.battery_percent,
            pwr
        )
    } else {
        "Project Engage: Service offline (Repair from tray menu)".to_string()
    };

    for (i, c) in tip_text.encode_utf16().enumerate().take(127) {
        nid.szTip[i] = c;
    }

    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

/// Flyout clicks refresh the tray tooltip through this crate-level shim.
pub fn update_tray_tooltip_global() {
    unsafe { update_tray_tooltip(TRAY_HWND) };
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_UID;
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn show_context_menu(hwnd: HWND) {
    let menu = match CreatePopupMenu() {
        Ok(m) => m,
        Err(_) => return,
    };

    let status = send_ipc_request_once(&IpcRequest::GetStatus)
        .unwrap_or_else(|_| IpcResponse::error("Service offline"));
    let active_limit = status.active_limit;
    let is_one_shot = status.one_shot_active;
    let autostart_on = is_autostart_enabled();

    let flag_70 = if active_limit == 70 && !is_one_shot { MF_CHECKED } else { MF_UNCHECKED };
    let flag_80 = if active_limit == 80 && !is_one_shot { MF_CHECKED } else { MF_UNCHECKED };
    let flag_90 = if active_limit == 90 && !is_one_shot { MF_CHECKED } else { MF_UNCHECKED };
    let flag_100 = if is_one_shot { MF_CHECKED } else { MF_UNCHECKED };
    let flag_auto = if autostart_on { MF_CHECKED } else { MF_UNCHECKED };

    let _ = AppendMenuW(menu, flag_70 | MF_STRING, ID_TRAY_LIMIT_70, w!("Limit 70% (Maximum Lifespan)"));
    let _ = AppendMenuW(menu, flag_80 | MF_STRING, ID_TRAY_LIMIT_80, w!("Limit 80% (Daily Balanced - Recommended)"));
    let _ = AppendMenuW(menu, flag_90 | MF_STRING, ID_TRAY_LIMIT_90, w!("Limit 90% (High Capacity - Travel)"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, flag_100 | MF_STRING, ID_TRAY_ONE_SHOT, w!("100% One-Shot Top-Up"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, flag_auto | MF_STRING, ID_TRAY_AUTOSTART, w!("Auto-Start on System Boot"));
    let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_OPEN_PANEL, w!("Open Project Engage Dashboard"));

    if !status.success {
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_REPAIR_SERVICE, w!("Repair service (admin)"));
    }

    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_EXIT_UI, w!("Exit Project Engage"));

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

/// One elevated ShellExecuteW(runas) of this same exe with --repair, hidden.
/// Only the explicit tray-menu Repair action uses it; normal startup never elevates.
unsafe fn launch_repair_elevated() {
    if let Ok(current_exe) = env::current_exe() {
        let exe_wide: Vec<u16> = current_exe.to_string_lossy().encode_utf16().chain(Some(0)).collect();
        let args_wide: Vec<u16> = "--repair".encode_utf16().chain(Some(0)).collect();
        let res = ShellExecuteW(
            HWND(std::ptr::null_mut()),
            w!("runas"),
            PCWSTR(exe_wide.as_ptr()),
            PCWSTR(args_wide.as_ptr()),
            PCWSTR::null(),
            SW_HIDE,
        );
        log_debug(&format!("repair ShellExecuteW(runas --repair) returned: {res:?}"));
    }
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
                    // Left click: Toggle Flyout Window
                    FlyoutWindow::toggle();
                    update_tray_tooltip(hwnd);
                }
                WM_RBUTTONUP => {
                    // Right click: Show Native Win32 Context Menu
                    show_context_menu(hwnd);
                }
                WM_LBUTTONDBLCLK => {
                    FlyoutWindow::show();
                    update_tray_tooltip(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as usize;
            match id {
                ID_TRAY_LIMIT_70 => {
                    let _ = send_ipc_request_once(&IpcRequest::SetLimit { percent: 70 });
                    update_tray_tooltip(hwnd);
                }
                ID_TRAY_LIMIT_80 => {
                    let _ = send_ipc_request_once(&IpcRequest::SetLimit { percent: 80 });
                    update_tray_tooltip(hwnd);
                }
                ID_TRAY_LIMIT_90 => {
                    let _ = send_ipc_request_once(&IpcRequest::SetLimit { percent: 90 });
                    update_tray_tooltip(hwnd);
                }
                ID_TRAY_ONE_SHOT => {
                    if let Ok(st) = send_ipc_request_once(&IpcRequest::GetStatus) {
                        let _ = send_ipc_request_once(&IpcRequest::SetOneShotFull {
                            enabled: !st.one_shot_active,
                        });
                    }
                    update_tray_tooltip(hwnd);
                }
                ID_TRAY_AUTOSTART => {
                    let current = is_autostart_enabled();
                    let _ = set_autostart_enabled(!current);
                }
                ID_TRAY_OPEN_PANEL => {
                    FlyoutWindow::show();
                    update_tray_tooltip(hwnd);
                }
                ID_TRAY_REPAIR_SERVICE => {
                    launch_repair_elevated();
                }
                ID_TRAY_EXIT_UI => {
                    remove_tray_icon(hwnd);
                    PostQuitMessage(0);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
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
