//! Modern Cyber-Industrial Ephemeral Flyout UI (360x490 px)
//! Pure Native Win32 GDI Double-Buffered Software Rendering - 0% GPU, 0 VRAM
//! Ephemeral lifecycle: Destroys instance on focus loss, returning RAM to ~1 MB.

use crate::autostart::{is_autostart_enabled, set_autostart_enabled};
use crate::ipc_client::send_ipc_request_once;
use engage_ipc::{BatteryTelemetry, IpcRequest, IpcResponse};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::Mutex;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint,
    FillRect, InvalidateRect, RoundRect, SelectObject, SetBkMode, SetTextColor,
    DT_CENTER, DT_LEFT, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HBRUSH, HDC, HFONT, PAINTSTRUCT,
    PEN_STYLE, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, KillTimer, RegisterClassW,
    SetForegroundWindow, SetTimer, ShowWindow, SystemParametersInfoW, HMENU, SPI_GETWORKAREA,
    SW_SHOW, WM_ACTIVATE, WM_DESTROY, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_TIMER, WNDCLASSW, WS_BORDER, WS_EX_APPWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

pub const FLYOUT_WIDTH: i32 = 360;
pub const FLYOUT_HEIGHT: i32 = 490;

// Color Palette (BGR format for Win32 COLORREF)
const COLOR_VOID: COLORREF = COLORREF(0x00140F0B);       // Deep Obsidian Background (#0B0F14)
const COLOR_SURFACE: COLORREF = COLORREF(0x00241A14);    // Card Surface (#141A24)
const COLOR_BORDER: COLORREF = COLORREF(0x003A2B20);     // Subtle Border (#202B3A)
const COLOR_BORDER_HOVER: COLORREF = COLORREF(0x006E5038);// Hover Border (#38506E)

const COLOR_CYAN: COLORREF = COLORREF(0x00FFF000);       // Electric Cyan Pulse (#00F0FF)
const COLOR_CYAN_BG: COLORREF = COLORREF(0x0038280D);    // Deep Cyan Active Tint (#0D2838)
const COLOR_GREEN: COLORREF = COLORREF(0x0081B910);      // Safe Emerald (#10B981)
const COLOR_GREEN_BG: COLORREF = COLORREF(0x002B360E);   // Emerald Active Tint
const COLOR_AMBER: COLORREF = COLORREF(0x000B9EF5);      // Warning Amber (#F59E0B)
const COLOR_AMBER_BG: COLORREF = COLORREF(0x000F293D);   // Amber Tint

const COLOR_TEXT_HEAD: COLORREF = COLORREF(0x00FCF6F0);  // High contrast white (#F0F6FC)
const COLOR_TEXT_MUTED: COLORREF = COLORREF(0x009E948B); // Slate muted (#8B949E)
const COLOR_TRACK_BG: COLORREF = COLORREF(0x002B2118);   // Progress Bar track

static FLYOUT_HWND: AtomicIsize = AtomicIsize::new(0);
static HOVER_ID: AtomicI32 = AtomicI32::new(0);
static TELEMETRY_ON: AtomicBool = AtomicBool::new(false);
/// Last sample from the 1 Hz timer, so paints never touch WMI.
static LAST_TELEMETRY: Mutex<Option<BatteryTelemetry>> = Mutex::new(None);

const TIMER_TELEMETRY: usize = 1;

// Interactive Hit Areas
const HIT_70: i32 = 1;
const HIT_80: i32 = 2;
const HIT_90: i32 = 3;
const HIT_ONESHOT: i32 = 4;
const HIT_AUTOSTART: i32 = 5;
const HIT_CLOSE: i32 = 6;
const HIT_TELEMETRY: i32 = 7;

pub struct FlyoutWindow;

impl FlyoutWindow {
    pub fn is_open() -> bool {
        FLYOUT_HWND.load(Ordering::Relaxed) != 0
    }

    pub fn close() {
        let hwnd_raw = FLYOUT_HWND.swap(0, Ordering::SeqCst);
        if hwnd_raw != 0 {
            unsafe {
                let _ = DestroyWindow(HWND(hwnd_raw as _));
            }
        }
    }

    pub fn toggle() {
        if Self::is_open() {
            Self::close();
        } else {
            Self::show();
        }
    }

    pub fn show() {
        if Self::is_open() {
            let hwnd_raw = FLYOUT_HWND.load(Ordering::SeqCst);
            if hwnd_raw != 0 {
                unsafe {
                    let _ = SetForegroundWindow(HWND(hwnd_raw as _));
                }
            }
            return;
        }

        unsafe {
            let instance = match GetModuleHandleW(PCWSTR::null()) {
                Ok(inst) => inst,
                Err(_) => return,
            };

            let class_name = w!("EngageCyberFlyoutClass");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(flyout_wnd_proc),
                hInstance: instance.into(),
                lpszClassName: class_name,
                hbrBackground: HBRUSH::default(),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let mut work_area = RECT::default();
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work_area as *mut _ as *mut _),
                windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );

            let margin = 16;
            let x = work_area.right - FLYOUT_WIDTH - margin;
            let y = work_area.bottom - FLYOUT_HEIGHT - margin;

            let hwnd = match CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_APPWINDOW,
                class_name,
                w!("Project Engage"),
                WS_POPUP | WS_BORDER,
                x,
                y,
                FLYOUT_WIDTH,
                FLYOUT_HEIGHT,
                HWND::default(),
                HMENU::default(),
                instance,
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("Failed to create flyout window: {e}");
                    return;
                }
            };

            FLYOUT_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);

            // Re-arm the sampler only here, so timers never stack.
            if TELEMETRY_ON.load(Ordering::SeqCst) {
                if let Ok(mut slot) = LAST_TELEMETRY.lock() {
                    *slot = None; // drop the old sample instead of showing stale data
                }
                SetTimer(hwnd, TIMER_TELEMETRY, 1000, None);
            }
        }
    }
}

unsafe fn create_font(size_pt: i32, bold: bool) -> HFONT {
    let height = -((size_pt * 96) / 72);
    let weight = if bold { 700 } else { 400 };

    CreateFontW(
        height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        1, // DEFAULT_CHARSET
        0, // OUT_DEFAULT_PRECIS
        0, // CLIP_DEFAULT_PRECIS
        5, // CLEARTYPE_QUALITY
        0, // DEFAULT_PITCH
        w!("Segoe UI"),
    )
}

unsafe fn render_dashboard(hdc: HDC, width: i32, height: i32, status: &IpcResponse, autostart_on: bool) {
    let hover = HOVER_ID.load(Ordering::Relaxed);

    // 1. Fill Solid Obsidian Void Background
    let bg_brush = CreateSolidBrush(COLOR_VOID);
    let client_rc = RECT { left: 0, top: 0, right: width, bottom: height };
    FillRect(hdc, &client_rc, bg_brush);
    let _ = DeleteObject(bg_brush);

    SetBkMode(hdc, TRANSPARENT);

    // Fonts
    let font_title = create_font(13, true);
    let font_meta = create_font(8, false);
    let font_hero = create_font(26, true);
    let font_card_head = create_font(14, true);
    let font_card_sub = create_font(8, false);
    let font_label = create_font(8, true);

    // 2. HEADER
    SelectObject(hdc, font_title);
    SetTextColor(hdc, COLOR_CYAN);
    let mut title_rc = RECT { left: 16, top: 12, right: 310, bottom: 32 };
    let mut title_w: Vec<u16> = "⚡ PROJECT ENGAGE".encode_utf16().collect();
    DrawTextW(hdc, &mut title_w, &mut title_rc, DT_LEFT | DT_SINGLELINE);

    // Close Button [ ✕ ] in Top Right
    let close_box_rc = RECT { left: 322, top: 10, right: 346, bottom: 32 };
    let is_close_hover = hover == HIT_CLOSE;
    draw_card(
        hdc,
        &close_box_rc,
        if is_close_hover { COLOR_SURFACE } else { COLOR_VOID },
        if is_close_hover { COLOR_CYAN } else { COLOR_BORDER },
        4,
    );
    SelectObject(hdc, font_title);
    SetTextColor(hdc, if is_close_hover { COLOR_CYAN } else { COLOR_TEXT_MUTED });
    let mut x_w: Vec<u16> = "✕".encode_utf16().collect();
    DrawTextW(hdc, &mut x_w, &mut close_box_rc.clone(), DT_CENTER | DT_VCENTER | DT_SINGLELINE);

    SelectObject(hdc, font_meta);
    SetTextColor(hdc, COLOR_TEXT_MUTED);
    let vendor = if status.vendor.is_empty() { "LAPTOP" } else { &status.vendor };
    let meta_str = format!("{} {}  •  ACPI EC ACTIVE", vendor.to_uppercase(), status.model.to_uppercase());
    let mut meta_rc = RECT { left: 16, top: 32, right: 344, bottom: 48 };
    let mut meta_w: Vec<u16> = meta_str.encode_utf16().collect();
    DrawTextW(hdc, &mut meta_w, &mut meta_rc, DT_LEFT | DT_SINGLELINE);

    // 3. HERO TELEMETRY CARD (Y: 54 to 154)
    let hero_rc = RECT { left: 14, top: 54, right: 346, bottom: 154 };
    draw_card(hdc, &hero_rc, COLOR_SURFACE, COLOR_BORDER, 8);

    if !status.success {
        // Service offline: state the failure plainly instead of rendering a
        // fake 0% hero and misleading limit cards. M3 redesigns this layout.
        SelectObject(hdc, font_hero);
        SetTextColor(hdc, COLOR_AMBER);
        let mut off_w: Vec<u16> = "SERVICE OFFLINE".encode_utf16().collect();
        let mut off_rc = RECT { left: 26, top: 66, right: 334, bottom: 106 };
        DrawTextW(hdc, &mut off_w, &mut off_rc, DT_LEFT | DT_SINGLELINE);

        SelectObject(hdc, font_card_sub);
        SetTextColor(hdc, COLOR_TEXT_MUTED);
        let mut msg_w: Vec<u16> = status.message.encode_utf16().collect();
        let mut msg_rc = RECT { left: 26, top: 108, right: 334, bottom: 126 };
        DrawTextW(hdc, &mut msg_w, &mut msg_rc, DT_LEFT | DT_SINGLELINE);

        SelectObject(hdc, font_label);
        SetTextColor(hdc, COLOR_TEXT_MUTED);
        let mut hint1_rc = RECT { left: 16, top: 180, right: 344, bottom: 196 };
        let mut hint1_w: Vec<u16> = "Limit not enforced while the service is offline.".encode_utf16().collect();
        DrawTextW(hdc, &mut hint1_w, &mut hint1_rc, DT_LEFT | DT_SINGLELINE);
        let mut hint2_rc = RECT { left: 16, top: 196, right: 344, bottom: 212 };
        let mut hint2_w: Vec<u16> = "Repair from the tray menu (admin) to start the service.".encode_utf16().collect();
        DrawTextW(hdc, &mut hint2_w, &mut hint2_rc, DT_LEFT | DT_SINGLELINE);

        // Same footer close target as the online layout.
        let close_rc = RECT { left: 14, top: 432, right: 346, bottom: 474 };
        draw_card(hdc, &close_rc, COLOR_SURFACE, COLOR_BORDER, 6);
        SelectObject(hdc, font_label);
        SetTextColor(hdc, COLOR_TEXT_MUTED);
        let mut close_w: Vec<u16> = "DISMISS".encode_utf16().collect();
        DrawTextW(hdc, &mut close_w, &mut close_rc.clone(), DT_CENTER | DT_VCENTER | DT_SINGLELINE);

        let _ = DeleteObject(font_title);
        let _ = DeleteObject(font_meta);
        let _ = DeleteObject(font_hero);
        let _ = DeleteObject(font_card_head);
        let _ = DeleteObject(font_card_sub);
        let _ = DeleteObject(font_label);
        return;
    }

    // Big Battery Percentage
    SelectObject(hdc, font_hero);
    SetTextColor(hdc, COLOR_TEXT_HEAD);
    let pct_str = format!("{}%", status.battery_percent);
    let mut pct_rc = RECT { left: 26, top: 62, right: 130, bottom: 104 };
    let mut pct_w: Vec<u16> = pct_str.encode_utf16().collect();
    DrawTextW(hdc, &mut pct_w, &mut pct_rc, DT_LEFT | DT_SINGLELINE);

    // Live telemetry (sampled only while the toggle is ON)
    let telemetry_on = TELEMETRY_ON.load(Ordering::Relaxed);
    let pill_rc = RECT { left: 288, top: 62, right: 338, bottom: 84 };
    let pill_border = if telemetry_on {
        COLOR_CYAN
    } else if hover == HIT_TELEMETRY {
        COLOR_BORDER_HOVER
    } else {
        COLOR_BORDER
    };
    draw_card(
        hdc,
        &pill_rc,
        if telemetry_on { COLOR_CYAN_BG } else { COLOR_VOID },
        pill_border,
        4,
    );
    SelectObject(hdc, font_label);
    SetTextColor(hdc, if telemetry_on { COLOR_CYAN } else { COLOR_TEXT_MUTED });
    let mut pill_w: Vec<u16> = (if telemetry_on { "ON" } else { "OFF" }).encode_utf16().collect();
    DrawTextW(hdc, &mut pill_w, &mut pill_rc.clone(), DT_CENTER | DT_VCENTER | DT_SINGLELINE);

    let mut readout_rc = RECT { left: 150, top: 60, right: 284, bottom: 84 };
    let mut watts_rc = RECT { left: 150, top: 84, right: 284, bottom: 100 };
    if !telemetry_on {
        SelectObject(hdc, font_card_sub);
        SetTextColor(hdc, COLOR_TEXT_MUTED);
        let mut off_w: Vec<u16> = "TELEMETRY OFF".encode_utf16().collect();
        DrawTextW(hdc, &mut off_w, &mut readout_rc, DT_RIGHT | DT_SINGLELINE);
    } else {
        let sample = LAST_TELEMETRY.lock().ok().and_then(|s| *s);
        let (line, line_color, watts) = match sample.and_then(|t| t.amps().map(|a| (t, a))) {
            Some((t, a)) if t.rate_mw > 0 => (
                format!("↑ {a:.2} A"),
                COLOR_CYAN,
                format!("{:.1} W", t.watts()),
            ),
            Some((t, a)) if t.rate_mw < 0 => (
                format!("↓ {:.2} A", a.abs()),
                COLOR_AMBER,
                format!("{:.1} W", t.watts()),
            ),
            Some((t, a)) => (
                format!("{a:.2} A"),
                COLOR_TEXT_MUTED,
                format!("{:.1} W", t.watts()),
            ),
            None => ("--".to_string(), COLOR_TEXT_MUTED, "-- W".to_string()),
        };
        SelectObject(hdc, font_card_head);
        SetTextColor(hdc, line_color);
        let mut line_w: Vec<u16> = line.encode_utf16().collect();
        DrawTextW(hdc, &mut line_w, &mut readout_rc, DT_RIGHT | DT_SINGLELINE);

        SelectObject(hdc, font_card_sub);
        SetTextColor(hdc, COLOR_TEXT_MUTED);
        let mut watts_w: Vec<u16> = watts.encode_utf16().collect();
        DrawTextW(hdc, &mut watts_w, &mut watts_rc, DT_RIGHT | DT_SINGLELINE);
    }

    // Battery Power Status Badge
    SelectObject(hdc, font_label);
    let (status_text, status_color) = if status.is_charging {
        ("⚡ CHARGING (AC ONLINE)", COLOR_CYAN)
    } else if status.is_plugged_in {
        ("🛡️ AC BYPASS (PROTECTED)", COLOR_GREEN)
    } else {
        ("🔋 DISCHARGING (BATTERY)", COLOR_TEXT_MUTED)
    };
    SetTextColor(hdc, status_color);
    let mut badge_rc = RECT { left: 26, top: 102, right: 334, bottom: 118 };
    let mut badge_w: Vec<u16> = status_text.encode_utf16().collect();
    DrawTextW(hdc, &mut badge_w, &mut badge_rc, DT_LEFT | DT_SINGLELINE);

    // Power Progress Bar Track (Y: 126, Height: 12)
    let bar_left = 26;
    let bar_right = 334;
    let bar_width = bar_right - bar_left;
    let bar_top = 126;
    let bar_bottom = 138;

    let track_rc = RECT { left: bar_left, top: bar_top, right: bar_right, bottom: bar_bottom };
    draw_card(hdc, &track_rc, COLOR_TRACK_BG, COLOR_BORDER, 4);

    // Filled progress
    let fill_pct = status.battery_percent.min(100) as i32;
    let fill_width = (bar_width * fill_pct) / 100;
    if fill_width > 0 {
        let fill_color = if status.is_charging { COLOR_CYAN } else { COLOR_GREEN };
        let fill_rc = RECT { left: bar_left, top: bar_top, right: bar_left + fill_width, bottom: bar_bottom };
        draw_card(hdc, &fill_rc, fill_color, fill_color, 4);
    }

    // Target Limit Marker Pip
    let target = status.active_limit.min(100) as i32;
    let marker_x = bar_left + (bar_width * target) / 100;
    let marker_pen = CreatePen(PEN_STYLE(0), 2, COLOR_TEXT_HEAD);
    let old_pen = SelectObject(hdc, marker_pen);
    let marker_brush = CreateSolidBrush(COLOR_TEXT_HEAD);
    let marker_rc = RECT { left: marker_x - 2, top: bar_top - 3, right: marker_x + 2, bottom: bar_bottom + 3 };
    FillRect(hdc, &marker_rc, marker_brush);
    let _ = DeleteObject(marker_brush);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(marker_pen);

    // 4. SECTION: CHARGE LIMIT (Y: 164)
    SelectObject(hdc, font_label);
    SetTextColor(hdc, COLOR_TEXT_MUTED);
    let mut sec_rc = RECT { left: 16, top: 164, right: 344, bottom: 178 };
    let mut sec_w: Vec<u16> = "CHARGE LIMIT THRESHOLD".encode_utf16().collect();
    DrawTextW(hdc, &mut sec_w, &mut sec_rc, DT_LEFT | DT_SINGLELINE);

    // 3 Segmented Limit Cards (Y: 182 to 266, Height: 84)
    draw_limit_card(hdc, 14, 182, 106, 84, "70%", "Max Lifespan", "Always Plugged", status.active_limit == 70 && !status.one_shot_active, hover == HIT_70, font_card_head, font_card_sub);
    draw_limit_card(hdc, 126, 182, 108, 84, "80%", "Balanced", "Daily Driver", status.active_limit == 80 && !status.one_shot_active, hover == HIT_80, font_card_head, font_card_sub);
    draw_limit_card(hdc, 240, 182, 106, 84, "90%", "High Capacity", "Travel Ready", status.active_limit == 90 && !status.one_shot_active, hover == HIT_90, font_card_head, font_card_sub);

    // 5. SECTION: ONE-SHOT 100% BURST CARD (Y: 278 to 344, Height: 66)
    let oneshot_active = status.one_shot_active;
    let oneshot_rc = RECT { left: 14, top: 278, right: 346, bottom: 344 };
    let oneshot_bg = if oneshot_active { COLOR_AMBER_BG } else { COLOR_SURFACE };
    let oneshot_border = if oneshot_active { COLOR_AMBER } else if hover == HIT_ONESHOT { COLOR_BORDER_HOVER } else { COLOR_BORDER };
    draw_card(hdc, &oneshot_rc, oneshot_bg, oneshot_border, 8);

    SelectObject(hdc, font_title);
    SetTextColor(hdc, if oneshot_active { COLOR_AMBER } else { COLOR_TEXT_HEAD });
    let mut oneshot_h_rc = RECT { left: 26, top: 288, right: 260, bottom: 308 };
    let mut oneshot_h_w: Vec<u16> = "⚡ 100% One-Shot Top-Up".encode_utf16().collect();
    DrawTextW(hdc, &mut oneshot_h_w, &mut oneshot_h_rc, DT_LEFT | DT_SINGLELINE);

    SelectObject(hdc, font_card_sub);
    SetTextColor(hdc, COLOR_TEXT_MUTED);
    let mut oneshot_sub_rc = RECT { left: 26, top: 310, right: 260, bottom: 334 };
    let mut oneshot_sub_w: Vec<u16> = "Charge to 100% once, auto-resets on unplug.".encode_utf16().collect();
    DrawTextW(hdc, &mut oneshot_sub_w, &mut oneshot_sub_rc, DT_LEFT | DT_SINGLELINE);

    let oneshot_pill_rc = RECT { left: 266, top: 294, right: 334, bottom: 326 };
    let pill_color = if oneshot_active { COLOR_AMBER } else { COLOR_BORDER };
    draw_card(hdc, &oneshot_pill_rc, if oneshot_active { COLOR_AMBER } else { COLOR_SURFACE }, pill_color, 4);
    SelectObject(hdc, font_label);
    SetTextColor(hdc, if oneshot_active { COLOR_VOID } else { COLOR_TEXT_MUTED });
    let mut pill_txt: Vec<u16> = (if oneshot_active { "ACTIVE" } else { "OFF" }).encode_utf16().collect();
    DrawTextW(hdc, &mut pill_txt, &mut oneshot_pill_rc.clone(), DT_CENTER | DT_VCENTER | DT_SINGLELINE);

    // 6. SECTION: AUTO-START ON BOOT CARD (Y: 354 to 420, Height: 66)
    let auto_rc = RECT { left: 14, top: 354, right: 346, bottom: 420 };
    let auto_bg = if autostart_on { COLOR_GREEN_BG } else { COLOR_SURFACE };
    let auto_border = if autostart_on { COLOR_GREEN } else if hover == HIT_AUTOSTART { COLOR_BORDER_HOVER } else { COLOR_BORDER };
    draw_card(hdc, &auto_rc, auto_bg, auto_border, 8);

    SelectObject(hdc, font_title);
    SetTextColor(hdc, if autostart_on { COLOR_GREEN } else { COLOR_TEXT_HEAD });
    let mut auto_h_rc = RECT { left: 26, top: 364, right: 260, bottom: 384 };
    let mut auto_h_w: Vec<u16> = "⚙️ Auto-Start on System Boot".encode_utf16().collect();
    DrawTextW(hdc, &mut auto_h_w, &mut auto_h_rc, DT_LEFT | DT_SINGLELINE);

    SelectObject(hdc, font_card_sub);
    SetTextColor(hdc, COLOR_TEXT_MUTED);
    let mut auto_sub_rc = RECT { left: 26, top: 386, right: 260, bottom: 410 };
    let mut auto_sub_w: Vec<u16> = "Launch silently on boot to maintain limits.".encode_utf16().collect();
    DrawTextW(hdc, &mut auto_sub_w, &mut auto_sub_rc, DT_LEFT | DT_SINGLELINE);

    let auto_pill_rc = RECT { left: 266, top: 370, right: 334, bottom: 402 };
    let auto_pill_color = if autostart_on { COLOR_GREEN } else { COLOR_BORDER };
    draw_card(hdc, &auto_pill_rc, if autostart_on { COLOR_GREEN } else { COLOR_SURFACE }, auto_pill_color, 4);
    SelectObject(hdc, font_label);
    SetTextColor(hdc, if autostart_on { COLOR_VOID } else { COLOR_TEXT_MUTED });
    let mut auto_pill_txt: Vec<u16> = (if autostart_on { "ON" } else { "OFF" }).encode_utf16().collect();
    DrawTextW(hdc, &mut auto_pill_txt, &mut auto_pill_rc.clone(), DT_CENTER | DT_VCENTER | DT_SINGLELINE);

    // 7. FOOTER ACTION BAR (Y: 432 to 474)
    let close_rc = RECT { left: 14, top: 432, right: 346, bottom: 474 };
    let close_border = if hover == HIT_CLOSE { COLOR_CYAN } else { COLOR_BORDER };
    draw_card(hdc, &close_rc, COLOR_SURFACE, close_border, 6);
    SelectObject(hdc, font_label);
    SetTextColor(hdc, if hover == HIT_CLOSE { COLOR_CYAN } else { COLOR_TEXT_MUTED });
    let mut close_w: Vec<u16> = "DISMISS (PROTECTION ACTIVE IN BACKGROUND)".encode_utf16().collect();
    DrawTextW(hdc, &mut close_w, &mut close_rc.clone(), DT_CENTER | DT_VCENTER | DT_SINGLELINE);

    // Clean up GDI fonts
    let _ = DeleteObject(font_title);
    let _ = DeleteObject(font_meta);
    let _ = DeleteObject(font_hero);
    let _ = DeleteObject(font_card_head);
    let _ = DeleteObject(font_card_sub);
    let _ = DeleteObject(font_label);
}

unsafe fn draw_card(hdc: HDC, rc: &RECT, bg_color: COLORREF, border_color: COLORREF, radius: i32) {
    let pen = CreatePen(PEN_STYLE(0), 1, border_color);
    let brush = CreateSolidBrush(bg_color);
    let old_pen = SelectObject(hdc, pen);
    let old_brush = SelectObject(hdc, brush);

    let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius * 2, radius * 2);

    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
    let _ = DeleteObject(pen);
    let _ = DeleteObject(brush);
}

unsafe fn draw_limit_card(
    hdc: HDC,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    percent_str: &str,
    title: &str,
    sub: &str,
    is_active: bool,
    is_hovered: bool,
    font_head: HFONT,
    font_sub: HFONT,
) {
    let rc = RECT { left: x, top: y, right: x + w, bottom: y + h };

    let bg_color = if is_active { COLOR_CYAN_BG } else { COLOR_SURFACE };
    let border_color = if is_active {
        COLOR_CYAN
    } else if is_hovered {
        COLOR_BORDER_HOVER
    } else {
        COLOR_BORDER
    };

    draw_card(hdc, &rc, bg_color, border_color, 8);

    // Percentage
    SelectObject(hdc, font_head);
    SetTextColor(hdc, if is_active { COLOR_CYAN } else { COLOR_TEXT_HEAD });
    let mut p_rc = RECT { left: x, top: y + 10, right: x + w, bottom: y + 36 };
    let mut p_w: Vec<u16> = percent_str.encode_utf16().collect();
    DrawTextW(hdc, &mut p_w, &mut p_rc, DT_CENTER | DT_SINGLELINE);

    // Title
    SelectObject(hdc, font_sub);
    SetTextColor(hdc, if is_active { COLOR_TEXT_HEAD } else { COLOR_TEXT_MUTED });
    let mut t_rc = RECT { left: x + 4, top: y + 40, right: x + w - 4, bottom: y + 54 };
    let mut t_w: Vec<u16> = title.encode_utf16().collect();
    DrawTextW(hdc, &mut t_w, &mut t_rc, DT_CENTER | DT_SINGLELINE);

    // Subtitle
    SetTextColor(hdc, COLOR_TEXT_MUTED);
    let mut s_rc = RECT { left: x + 4, top: y + 56, right: x + w - 4, bottom: y + 72 };
    let mut s_w: Vec<u16> = sub.encode_utf16().collect();
    DrawTextW(hdc, &mut s_w, &mut s_rc, DT_CENTER | DT_SINGLELINE);
}

fn hit_test(x: i32, y: i32) -> i32 {
    if x >= 288 && x <= 338 && y >= 62 && y <= 84 {
        return HIT_TELEMETRY;
    }
    if x >= 320 && x <= 348 && y >= 8 && y <= 34 {
        return HIT_CLOSE;
    }
    if y >= 182 && y <= 266 {
        if x >= 14 && x <= 120 { return HIT_70; }
        if x >= 126 && x <= 234 { return HIT_80; }
        if x >= 240 && x <= 346 { return HIT_90; }
    } else if y >= 278 && y <= 344 && x >= 14 && x <= 346 {
        return HIT_ONESHOT;
    } else if y >= 354 && y <= 420 && x >= 14 && x <= 346 {
        return HIT_AUTOSTART;
    } else if y >= 432 && y <= 474 && x >= 14 && x <= 346 {
        return HIT_CLOSE;
    }
    0
}

unsafe extern "system" fn flyout_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            // Keep window active on desktop so it never disappears unexpectedly
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i32;
            let hit = hit_test(x, y);

            let old_hover = HOVER_ID.swap(hit, Ordering::Relaxed);
            if old_hover != hit {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i32;
            let hit = hit_test(x, y);

            match hit {
                HIT_70 => {
                    let _ = send_ipc_request_once(&IpcRequest::SetLimit { percent: 70 });
                    crate::update_tray_tooltip_global();
                    let _ = InvalidateRect(hwnd, None, false);
                }
                HIT_80 => {
                    let _ = send_ipc_request_once(&IpcRequest::SetLimit { percent: 80 });
                    crate::update_tray_tooltip_global();
                    let _ = InvalidateRect(hwnd, None, false);
                }
                HIT_90 => {
                    let _ = send_ipc_request_once(&IpcRequest::SetLimit { percent: 90 });
                    crate::update_tray_tooltip_global();
                    let _ = InvalidateRect(hwnd, None, false);
                }
                HIT_ONESHOT => {
                    if let Ok(st) = send_ipc_request_once(&IpcRequest::GetStatus) {
                        let new_state = !st.one_shot_active;
                        let _ = send_ipc_request_once(&IpcRequest::SetOneShotFull { enabled: new_state });
                        crate::update_tray_tooltip_global();
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                HIT_AUTOSTART => {
                    let current = is_autostart_enabled();
                    let _ = set_autostart_enabled(!current);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                HIT_TELEMETRY => {
                    let now_on = !TELEMETRY_ON.load(Ordering::SeqCst);
                    TELEMETRY_ON.store(now_on, Ordering::SeqCst);
                    if now_on {
                        if let Ok(st) = send_ipc_request_once(&IpcRequest::GetTelemetry) {
                            if let Ok(mut slot) = LAST_TELEMETRY.lock() {
                                *slot = st.telemetry;
                            }
                        }
                        SetTimer(hwnd, TIMER_TELEMETRY, 1000, None);
                    } else {
                        let _ = KillTimer(hwnd, TIMER_TELEMETRY);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                HIT_CLOSE => {
                    FlyoutWindow::close();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);

            let mut client_rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut client_rc);
            let width = client_rc.right - client_rc.left;
            let height = client_rc.bottom - client_rc.top;

            // Double buffering to eliminate flicker completely
            let mem_dc = CreateCompatibleDC(hdc);
            let mem_bitmap = CreateCompatibleBitmap(hdc, width, height);
            let old_bmp = SelectObject(mem_dc, mem_bitmap);

            let status = send_ipc_request_once(&IpcRequest::GetStatus).unwrap_or_else(|_| IpcResponse::error("Service offline"));
            let autostart_on = is_autostart_enabled();

            render_dashboard(mem_dc, width, height, &status, autostart_on);

            let _ = BitBlt(hdc, 0, 0, width, height, mem_dc, 0, 0, SRCCOPY);

            SelectObject(mem_dc, old_bmp);
            let _ = DeleteObject(mem_bitmap);
            let _ = DeleteDC(mem_dc);

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_TIMER => {
            // One attempt, no retry loop; a failed sample keeps the old value and
            // skips the repaint so an offline service cannot stall the UI thread.
            if let Ok(st) = send_ipc_request_once(&IpcRequest::GetTelemetry) {
                if let Ok(mut slot) = LAST_TELEMETRY.lock() {
                    *slot = st.telemetry;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_TELEMETRY);
            FLYOUT_HWND.store(0, Ordering::SeqCst);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
