//! Functional flyout built from native Win32 controls.
//!
//! The window owns child BUTTON / STATIC / msctls_progress32 controls and
//! paints only its background. It never performs IPC: the sampler thread owns
//! the pipe and posts `WM_APP_STATUS` / `WM_APP_ACTION_DONE`, and every control
//! update reads the sampler cache.

mod layout;
pub mod model;

use crate::autostart::{is_autostart_enabled, set_autostart_enabled};
use crate::sampler;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicIsize, AtomicPtr, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, DeleteObject, EndPaint, FillRect, GetSysColor, GetSysColorBrush,
    SetBkColor, SetTextColor, COLOR_WINDOW, COLOR_WINDOWTEXT, HBRUSH, HDC, HFONT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::{SS_CENTERIMAGE, SS_ENDELLIPSIS, SS_LEFT, SS_NOPREFIX};
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, BST_CHECKED, BST_UNCHECKED, ICC_BAR_CLASSES, ICC_PROGRESS_CLASS,
    INITCOMMONCONTROLSEX, INITCOMMONCONTROLSEX_ICC, PBM_SETPOS, PBM_SETRANGE32,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, IsWindowEnabled, SetFocus, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetForegroundWindow, IsChild,
    IsWindowVisible, LoadCursorW, MoveWindow, RegisterClassW, SendMessageW, SetForegroundWindow,
    SetWindowPos, SetWindowTextW, ShowWindow, SystemParametersInfoW, BM_SETCHECK, BN_CLICKED,
    BS_AUTOCHECKBOX, BS_AUTORADIOBUTTON, BS_PUSHBUTTON, HMENU, IDC_ARROW, SWP_NOACTIVATE,
    SWP_NOZORDER, SW_HIDE, SW_SHOW, WA_INACTIVE, WINDOW_STYLE, WM_ACTIVATE, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED, WM_KEYDOWN, WM_PAINT, WM_SETFONT, WNDCLASSW,
    WS_CHILD, WS_CLIPCHILDREN, WS_EX_CONTROLPARENT, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_GROUP,
    WS_POPUP, WS_TABSTOP, WS_VISIBLE,
};

const WINDOW_CLASS: PCWSTR = w!("EngageCyberFlyoutClass");
const WINDOW_TITLE: PCWSTR = w!("Project Engage");

const ID_LIMIT_70: usize = 1001;
const ID_LIMIT_80: usize = 1002;
const ID_LIMIT_90: usize = 1003;
const ID_ONE_SHOT: usize = 1004;
const ID_AUTOSTART: usize = 1005;
const ID_REPAIR: usize = 1006;
const IDCANCEL: usize = 2;

const BODY_POINT: i32 = 9;
const PERCENT_POINT: i32 = 20;
const REGULAR_WEIGHT: i32 = 400;
const SEMIBOLD_WEIGHT: i32 = 600;
const DEFAULT_CHARSET: u32 = 1;
const CLEARTYPE_QUALITY: u32 = 5;

/// A tray click that just closed the flyout through focus loss must not reopen
/// it; the activation change and the tray notification belong to one click.
const TRAY_CLICK_GUARD_MS: u64 = 400;

static FLYOUT_HWND: AtomicIsize = AtomicIsize::new(0);
static CONTROLS: AtomicPtr<Controls> = AtomicPtr::new(ptr::null_mut());
static CLOSED_BY_FOCUS_MS: AtomicU64 = AtomicU64::new(0);

struct Controls {
    percent: HWND,
    state: HWND,
    progress: HWND,
    radios: [HWND; 3],
    limit_static: HWND,
    one_shot: HWND,
    autostart: HWND,
    info: HWND,
    repair: HWND,
    font_body: HFONT,
    font_percent: HFONT,
}

impl Controls {
    unsafe fn new(parent: HWND, instance: HINSTANCE, layout: &layout::Layout, dpi: u32) -> Self {
        let font_body = create_font(dpi, BODY_POINT, REGULAR_WEIGHT);
        let font_percent = create_font(dpi, PERCENT_POINT, SEMIBOLD_WEIGHT);
        let static_style =
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(SS_LEFT.0 | SS_NOPREFIX.0 | SS_CENTERIMAGE.0);

        let percent = child(parent, instance, w!("STATIC"), w!("--"), static_style, 0, &layout.percent);
        let state = child(parent, instance, w!("STATIC"), w!(""), static_style, 0, &layout.state);
        let progress = child(
            parent,
            instance,
            w!("msctls_progress32"),
            w!(""),
            WS_CHILD | WS_VISIBLE,
            0,
            &layout.progress,
        );
        SendMessageW(progress, PBM_SETRANGE32, WPARAM(0), LPARAM(100));

        let limit_labels = [w!("70%"), w!("80%"), w!("90%")];
        let limit_ids = [ID_LIMIT_70, ID_LIMIT_80, ID_LIMIT_90];
        let mut radios = [HWND::default(); 3];
        for (i, radio) in radios.iter_mut().enumerate() {
            let mut style = WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WINDOW_STYLE(BS_AUTORADIOBUTTON as u32);
            if i == 0 {
                style |= WS_GROUP;
            }
            *radio = child(
                parent,
                instance,
                w!("BUTTON"),
                limit_labels[i],
                style,
                limit_ids[i],
                &layout.radios[i],
            );
        }

        let limit_static = child(
            parent,
            instance,
            w!("STATIC"),
            w!(""),
            static_style,
            0,
            &layout.limit_row,
        );
        let one_shot = child(
            parent,
            instance,
            w!("BUTTON"),
            w!("One-shot to 100%"),
            checkbox_style(),
            ID_ONE_SHOT,
            &layout.one_shot,
        );
        let autostart = child(
            parent,
            instance,
            w!("BUTTON"),
            w!("Start at logon"),
            checkbox_style(),
            ID_AUTOSTART,
            &layout.autostart,
        );
        let info = child(
            parent,
            instance,
            w!("STATIC"),
            w!(""),
            static_style | WINDOW_STYLE(SS_ENDELLIPSIS.0),
            0,
            &layout.info,
        );
        let repair = child(
            parent,
            instance,
            w!("BUTTON"),
            w!("Repair service"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            ID_REPAIR,
            &layout.repair,
        );

        let controls = Self {
            percent,
            state,
            progress,
            radios,
            limit_static,
            one_shot,
            autostart,
            info,
            repair,
            font_body,
            font_percent,
        };
        apply_fonts(&controls);
        controls
    }
}

pub struct FlyoutWindow;

impl FlyoutWindow {
    pub fn is_open() -> bool {
        FLYOUT_HWND.load(Ordering::SeqCst) != 0
    }

    pub fn hwnd() -> Option<HWND> {
        let raw = FLYOUT_HWND.load(Ordering::SeqCst);
        (raw != 0).then(|| HWND(raw as *mut c_void))
    }

    pub fn show() {
        if let Some(hwnd) = Self::hwnd() {
            unsafe {
                let _ = SetForegroundWindow(hwnd);
            }
            return;
        }
        unsafe { create_window() };
    }

    pub fn close() {
        let raw = FLYOUT_HWND.swap(0, Ordering::SeqCst);
        if raw != 0 {
            unsafe {
                let _ = DestroyWindow(HWND(raw as *mut c_void));
            }
        }
    }

    /// Left tray click: one physical click must not close on focus loss and then
    /// immediately reopen through the tray notification.
    pub fn tray_left_click() {
        if Self::is_open() {
            Self::close();
            return;
        }
        let since_focus_close = now_ms().saturating_sub(CLOSED_BY_FOCUS_MS.load(Ordering::SeqCst));
        if since_focus_close < TRAY_CLICK_GUARD_MS {
            return;
        }
        Self::show();
    }
}

unsafe fn create_window() {
    let instance: HINSTANCE = match GetModuleHandleW(PCWSTR::null()) {
        Ok(module) => module.into(),
        Err(_) => return,
    };

    let class = WNDCLASSW {
        lpfnWndProc: Some(flyout_wnd_proc),
        hInstance: instance,
        lpszClassName: WINDOW_CLASS,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as *mut c_void),
        ..Default::default()
    };
    let _ = RegisterClassW(&class);

    let hwnd = match CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_CONTROLPARENT,
        WINDOW_CLASS,
        WINDOW_TITLE,
        WS_POPUP | WS_CLIPCHILDREN,
        0,
        0,
        layout::WINDOW_WIDTH,
        layout::WINDOW_HEIGHT,
        HWND::default(),
        HMENU::default(),
        instance,
        None,
    ) {
        Ok(hwnd) => hwnd,
        Err(_) => return,
    };

    FLYOUT_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

    let dpi = dpi_of(hwnd);
    let geometry = layout::compute(dpi);
    let (x, y) = anchor(geometry.width, geometry.height, geometry.margin);
    let _ = SetWindowPos(
        hwnd,
        HWND::default(),
        x,
        y,
        geometry.width,
        geometry.height,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );

    init_common_controls();
    let controls = Box::into_raw(Box::new(Controls::new(hwnd, instance, &geometry, dpi)));
    CONTROLS.store(controls, Ordering::SeqCst);

    refresh_controls();
    sampler::set_flyout_open(true);

    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetForegroundWindow(hwnd);
    let focus = initial_focus(&*controls);
    if !focus.0.is_null() {
        let _ = SetFocus(focus);
    }
    sampler::request_refresh();
}

unsafe fn refresh_controls() {
    let raw = CONTROLS.load(Ordering::SeqCst);
    if raw.is_null() {
        return;
    }
    let controls = &*raw;
    let status = sampler::cached_status();
    let action_error = sampler::last_action_error();
    let input = model::Input {
        status: status.as_ref(),
        autostart: is_autostart_enabled(),
        pending: sampler::pending(),
        action_error: action_error.as_deref(),
        telemetry: sampler::cached_telemetry(),
        telemetry_enabled: sampler::telemetry_enabled(),
    };
    apply_model(controls, &model::build(&input));
}

unsafe fn apply_model(controls: &Controls, vm: &model::ViewModel) {
    set_text(controls.percent, &vm.percent_text);
    set_text(controls.state, &vm.state_text);
    set_text(controls.info, &vm.info_text);
    set_visible(controls.info, !vm.info_text.is_empty());
    SendMessageW(controls.progress, PBM_SETPOS, WPARAM(vm.progress as usize), LPARAM(0));

    let radios = vm.limit_kind == model::LimitKind::Radios;
    for (i, radio) in controls.radios.iter().enumerate() {
        set_visible(*radio, radios);
        if radios {
            set_checked(*radio, vm.checked_limit == Some(model::RADIO_LIMITS[i]));
            let _ = EnableWindow(*radio, vm.limit_enabled);
        }
    }

    set_visible(controls.limit_static, vm.limit_kind == model::LimitKind::Static);
    if vm.limit_kind == model::LimitKind::Static {
        set_text(controls.limit_static, &vm.limit_text);
    }

    set_visible(controls.one_shot, vm.one_shot_visible);
    if vm.one_shot_visible {
        set_checked(controls.one_shot, vm.one_shot_checked);
        let _ = EnableWindow(controls.one_shot, vm.one_shot_enabled);
    }

    set_checked(controls.autostart, vm.autostart_checked);

    set_visible(controls.repair, vm.repair_visible);
}

unsafe fn relayout(hwnd: HWND) {
    let raw = CONTROLS.load(Ordering::SeqCst);
    if raw.is_null() {
        return;
    }
    let controls = &mut *raw;
    let dpi = dpi_of(hwnd);
    let geometry = layout::compute(dpi);

    let old_body = controls.font_body;
    let old_percent = controls.font_percent;
    controls.font_body = create_font(dpi, BODY_POINT, REGULAR_WEIGHT);
    controls.font_percent = create_font(dpi, PERCENT_POINT, SEMIBOLD_WEIGHT);
    apply_fonts(controls);

    let place = |hwnd: HWND, rect: &layout::Rect| {
        let _ = MoveWindow(hwnd, rect.x, rect.y, rect.w, rect.h, true);
    };
    place(controls.percent, &geometry.percent);
    place(controls.state, &geometry.state);
    place(controls.progress, &geometry.progress);
    place(controls.limit_static, &geometry.limit_row);
    place(controls.one_shot, &geometry.one_shot);
    place(controls.autostart, &geometry.autostart);
    place(controls.info, &geometry.info);
    place(controls.repair, &geometry.repair);
    for (radio, rect) in controls.radios.iter().zip(geometry.radios.iter()) {
        place(*radio, rect);
    }

    let _ = DeleteObject(old_body);
    let _ = DeleteObject(old_percent);
}

unsafe fn apply_fonts(controls: &Controls) {
    let body_targets = [
        controls.percent,
        controls.state,
        controls.progress,
        controls.limit_static,
        controls.one_shot,
        controls.autostart,
        controls.info,
        controls.repair,
    ];
    for hwnd in body_targets {
        set_font(hwnd, controls.font_body);
    }
    for radio in controls.radios {
        set_font(radio, controls.font_body);
    }
    set_font(controls.percent, controls.font_percent);
}

unsafe fn child(
    parent: HWND,
    instance: HINSTANCE,
    class: PCWSTR,
    text: PCWSTR,
    style: WINDOW_STYLE,
    id: usize,
    rect: &layout::Rect,
) -> HWND {
    CreateWindowExW(
        Default::default(),
        class,
        text,
        style,
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        parent,
        HMENU(id as isize as *mut c_void),
        instance,
        None,
    )
    .unwrap_or_default()
}

fn checkbox_style() -> WINDOW_STYLE {
    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32)
}

unsafe fn create_font(dpi: u32, point: i32, weight: i32) -> HFONT {
    let height = -((point * dpi as i32 + 36) / 72);
    CreateFontW(
        height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        0,
        0,
        CLEARTYPE_QUALITY,
        0,
        w!("Segoe UI"),
    )
}

unsafe fn set_font(hwnd: HWND, font: HFONT) {
    SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
}

unsafe fn set_text(hwnd: HWND, text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
}

unsafe fn set_visible(hwnd: HWND, visible: bool) {
    let _ = ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
}

unsafe fn set_checked(hwnd: HWND, checked: bool) {
    let state = if checked { BST_CHECKED.0 } else { BST_UNCHECKED.0 };
    SendMessageW(hwnd, BM_SETCHECK, WPARAM(state as usize), LPARAM(0));
}

unsafe fn initial_focus(controls: &Controls) -> HWND {
    for hwnd in [controls.radios[0], controls.one_shot, controls.autostart, controls.repair] {
        if !hwnd.0.is_null() && IsWindowVisible(hwnd).as_bool() && IsWindowEnabled(hwnd).as_bool() {
            return hwnd;
        }
    }
    HWND::default()
}

fn dpi_of(hwnd: HWND) -> u32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        96
    } else {
        dpi
    }
}

fn anchor(width: i32, height: i32, margin: i32) -> (i32, i32) {
    let mut work_area = RECT::default();
    let ok = unsafe {
        SystemParametersInfoW(
            windows::Win32::UI::WindowsAndMessaging::SPI_GETWORKAREA,
            0,
            Some(&mut work_area as *mut _ as *mut c_void),
            Default::default(),
        )
    };
    if ok.is_err() {
        return (0, 0);
    }
    (
        (work_area.right - width - margin).max(0),
        (work_area.bottom - height - margin).max(0),
    )
}

fn init_common_controls() {
    let icc = INITCOMMONCONTROLSEX {
        dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: INITCOMMONCONTROLSEX_ICC(ICC_PROGRESS_CLASS.0 | ICC_BAR_CLASSES.0),
    };
    let _ = unsafe { InitCommonControlsEx(&icc) };
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

unsafe extern "system" fn flyout_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            let event = (wparam.0 & 0xFFFF) as u32;
            if event == WA_INACTIVE {
                // GetFocus can still report a child after another window takes
                // the foreground; only the foreground owner proves the click
                // landed inside this flyout.
                if GetForegroundWindow().0 != hwnd.0 {
                    CLOSED_BY_FOCUS_MS.store(now_ms(), Ordering::SeqCst);
                    FlyoutWindow::close();
                }
            } else {
                // Activation can land on the popup itself (first show, tray
                // reactivation); keyboard input must start on a real control.
                let focus = GetFocus();
                if focus.0.is_null() || !IsChild(hwnd, focus).as_bool() {
                    let raw = CONTROLS.load(Ordering::SeqCst);
                    if !raw.is_null() {
                        let target = initial_focus(&*raw);
                        if !target.0.is_null() {
                            let _ = SetFocus(target);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                FlyoutWindow::close();
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as usize;
            let notification = ((wparam.0 >> 16) & 0xFFFF) as u32;
            match id {
                IDCANCEL => FlyoutWindow::close(),
                ID_REPAIR => crate::request_service_repair(),
                ID_AUTOSTART => {
                    if let Err(e) = set_autostart_enabled(!is_autostart_enabled()) {
                        sampler::note_error(format!("Autostart failed: {e}"));
                    }
                    refresh_controls();
                }
                _ if notification == BN_CLICKED => match id {
                    ID_LIMIT_70 => {
                        sampler::set_limit(70);
                        refresh_controls();
                    }
                    ID_LIMIT_80 => {
                        sampler::set_limit(80);
                        refresh_controls();
                    }
                    ID_LIMIT_90 => {
                        sampler::set_limit(90);
                        refresh_controls();
                    }
                    ID_ONE_SHOT => {
                        if let Some(status) = sampler::cached_status() {
                            sampler::set_one_shot(!status.one_shot_active);
                            refresh_controls();
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut c_void);
            SetTextColor(hdc, windows::Win32::Foundation::COLORREF(GetSysColor(COLOR_WINDOWTEXT)));
            SetBkColor(hdc, windows::Win32::Foundation::COLORREF(GetSysColor(COLOR_WINDOW)));
            LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize)
        }
        WM_DPICHANGED => {
            let suggested = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            relayout(hwnd);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = Default::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            FillRect(hdc, &client, GetSysColorBrush(COLOR_WINDOW));
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_CLOSE => {
            FlyoutWindow::close();
            LRESULT(0)
        }
        WM_DESTROY => {
            let raw = CONTROLS.swap(ptr::null_mut(), Ordering::SeqCst);
            if !raw.is_null() {
                let controls = Box::from_raw(raw);
                let _ = DeleteObject(controls.font_body);
                let _ = DeleteObject(controls.font_percent);
            }
            FLYOUT_HWND.store(0, Ordering::SeqCst);
            sampler::set_flyout_open(false);
            LRESULT(0)
        }
        msg if msg == sampler::WM_APP_STATUS => {
            refresh_controls();
            LRESULT(0)
        }
        msg if msg == sampler::WM_APP_ACTION_DONE => {
            refresh_controls();
            sampler::request_refresh();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
