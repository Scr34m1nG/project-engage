//! Neo-brutalist datasheet flyout built from native Win32 controls.
//!
//! The parent paints the paper, hard shadow, card border, section rules, grid
//! lines, header blocks, and chip. Every text value and control is a real
//! child HWND, so keyboard and UI Automation keep working. It never performs
//! IPC: the sampler thread owns the pipe and posts `WM_APP_STATUS` /
//! `WM_APP_ACTION_DONE`.

mod layout;
pub mod model;
mod schedule;

use crate::autostart::{is_autostart_enabled, set_autostart_enabled};
use crate::sampler;
use crate::theme;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicPtr, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawFocusRect, DrawTextW, EndPaint,
    FillRect, GetSysColorBrush, InvalidateRect, RedrawWindow, SelectObject, SetBkColor, SetBkMode,
    SetTextColor, COLOR_WINDOW, DRAW_TEXT_FORMAT, DT_CENTER, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    HBRUSH, HDC, HFONT, RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::{
    SS_CENTERIMAGE, SS_ENDELLIPSIS, SS_LEFT, SS_NOPREFIX, SS_RIGHT, TIME_ZONE_ID_DAYLIGHT,
};
use windows::Win32::System::Time::{
    GetTimeZoneInformation, TIME_ZONE_ID_INVALID, TIME_ZONE_INFORMATION,
};
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, ICC_BAR_CLASSES, INITCOMMONCONTROLSEX, TBS_AUTOTICKS, TBS_HORZ,
    TBM_SETLINESIZE, TBM_SETPAGESIZE, TBM_SETPOS, TBM_SETRANGE, TBM_SETTICFREQ, BST_CHECKED,
    BST_UNCHECKED, DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, IsWindowEnabled, SetFocus, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetForegroundWindow, IsChild, IsWindowVisible,
    LoadCursorW, MoveWindow, PostMessageW, RegisterClassW, SendMessageW, SetForegroundWindow,
    SetWindowPos, SetWindowTextW, ShowWindow, SystemParametersInfoW, BM_SETCHECK, BN_CLICKED,
    BS_AUTOCHECKBOX, BS_AUTORADIOBUTTON, BS_OWNERDRAW, HMENU, IDC_ARROW, SWP_NOACTIVATE,
    SWP_NOZORDER, SW_HIDE, SW_SHOW, WA_INACTIVE, WINDOW_STYLE, WM_ACTIVATE, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLORBTN, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED, WM_DRAWITEM, WM_ERASEBKGND,
    WM_GETFONT, WM_HSCROLL, WM_KEYDOWN, WM_PAINT, WM_SETFONT, WM_SETTINGCHANGE, WM_USER,
    WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CONTROLPARENT, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_GROUP, WS_POPUP, WS_TABSTOP, WS_VISIBLE,
};

const WINDOW_CLASS: PCWSTR = w!("EngageCyberFlyoutClass");
const WINDOW_TITLE: PCWSTR = w!("Project Engage");
const TRACKBAR_CLASS: PCWSTR = w!("msctls_trackbar32");
const REPAIR_LABEL: &str = "REPAIR";

const ID_LIMIT_80: usize = 1002;
const ID_LIMIT_100: usize = 1003;
const ID_ONE_SHOT: usize = 1004;
const ID_AUTOSTART: usize = 1005;
const ID_REPAIR: usize = 1006;
const ID_SET_SCHEDULE: usize = 1007;
const ID_LIMIT_SLIDER: usize = 1008;
const IDCANCEL: usize = 2;

/// `TBM_GETPOS` is `WM_USER` in commctrl.h; windows 0.58 omits the alias.
const TBM_GETPOS: u32 = WM_USER;

const DEFAULT_CHARSET: u32 = 1;
const CLEARTYPE_QUALITY: u32 = 5;

/// A tray click that just closed the flyout through focus loss must not reopen
/// it; the activation change and the tray notification belong to one click.
const TRAY_CLICK_GUARD_MS: u64 = 400;

static FLYOUT_HWND: AtomicIsize = AtomicIsize::new(0);
static CONTROLS: AtomicPtr<Controls> = AtomicPtr::new(ptr::null_mut());
static CLOSED_BY_FOCUS_MS: AtomicU64 = AtomicU64::new(0);
static REPAIR_VISIBLE: AtomicBool = AtomicBool::new(false);
/// Longest paint since the sampler last read it (microseconds). Written by
/// WM_PAINT only; the sampler thread logs it when `PROJECTENGAGE_PAINT_LOG`
/// is set (AC-3 / NFR-3).
pub static PAINT_MAX_US: AtomicU64 = AtomicU64::new(0);
static HEADER: Mutex<Option<HeaderState>> = Mutex::new(None);
/// Trackbar grid and the position it last showed, so a scroll only submits a
/// value that differs and a programmatic move never re-submits.
static SLIDER_MIN: AtomicU64 = AtomicU64::new(0);
static SLIDER_MAX: AtomicU64 = AtomicU64::new(0);
static SLIDER_STEP: AtomicU64 = AtomicU64::new(0);
static SLIDER_POS: AtomicU64 = AtomicU64::new(0);
static TELEMETRY_WIDE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, PartialEq)]
struct HeaderState {
    chip_text: String,
    tone: model::ChipTone,
    version: String,
}

struct Fonts {
    title: HFONT,
    chip: HFONT,
    version: HFONT,
    hero_percent: HFONT,
    hero_limit: HFONT,
    hero_state: HFONT,
    hero_power: HFONT,
    label: HFONT,
    value: HFONT,
    info: HFONT,
    health_value: HFONT,
    control: HFONT,
    repair: HFONT,
}

struct Controls {
    percent: HWND,
    limit: HWND,
    state: HWND,
    power: HWND,
    labels: [HWND; 8],
    values: [HWND; 8],
    telemetry_labels: [HWND; 2],
    telemetry_values: [HWND; 2],
    health_labels: [HWND; 4],
    health_values: [HWND; 4],
    schedule_state: HWND,
    schedule_detail: HWND,
    schedule: HWND,
    info: HWND,
    note: HWND,
    radios: [HWND; 2],
    slider: HWND,
    slider_value: HWND,
    one_shot: HWND,
    autostart: HWND,
    repair: HWND,
    fonts: Fonts,
    paper_brush: HBRUSH,
}

impl Controls {
    unsafe fn new(parent: HWND, instance: HINSTANCE, layout: &layout::Layout, dpi: u32) -> Self {
        let fonts = create_fonts(dpi);
        let paper_brush = CreateSolidBrush(theme::palette().paper);
        let text_style = WS_CHILD
            | WS_VISIBLE
            | WINDOW_STYLE(SS_LEFT.0 | SS_NOPREFIX.0 | SS_CENTERIMAGE.0 | SS_ENDELLIPSIS.0);

        let percent = child(parent, instance, w!("STATIC"), w!(""), text_style, 0, &layout.percent);
        let limit = child(parent, instance, w!("STATIC"), w!(""), text_style, 0, &layout.limit);
        let state = child(parent, instance, w!("STATIC"), w!(""), text_style, 0, &layout.state);
        let power = child(parent, instance, w!("STATIC"), w!(""), text_style, 0, &layout.power);

        let mut labels = [HWND::default(); 8];
        let mut values = [HWND::default(); 8];
        for r in 0..4 {
            for c in 0..2 {
                let i = r * 2 + c;
                labels[i] = child(
                    parent,
                    instance,
                    w!("STATIC"),
                    w!(""),
                    text_style,
                    0,
                    &layout.grid_labels[r][c],
                );
                values[i] = child(
                    parent,
                    instance,
                    w!("STATIC"),
                    w!(""),
                    text_style,
                    0,
                    &layout.grid_values[r][c],
                );
            }
        }

        let telemetry_label_text = [w!("POWER IN"), w!("POWER OUT")];
        let mut telemetry_labels = [HWND::default(); 2];
        let mut telemetry_values = [HWND::default(); 2];
        for i in 0..2 {
            telemetry_labels[i] = child(
                parent,
                instance,
                w!("STATIC"),
                telemetry_label_text[i],
                text_style,
                0,
                &layout.telemetry_labels[i],
            );
            telemetry_values[i] = child(
                parent,
                instance,
                w!("STATIC"),
                w!(""),
                text_style,
                0,
                &layout.telemetry_values[i],
            );
        }

        let info = child(parent, instance, w!("STATIC"), w!(""), text_style, 0, &layout.info);
        let note = child(parent, instance, w!("STATIC"), w!(""), text_style, 0, &layout.limit_note);

        let health_label_text = [w!("HEALTH"), w!("FULL"), w!("CYCLES"), w!("DESIGN")];
        let mut health_labels = [HWND::default(); 4];
        let mut health_values = [HWND::default(); 4];
        for i in 0..4 {
            health_labels[i] = child(
                parent,
                instance,
                w!("STATIC"),
                health_label_text[i],
                text_style,
                0,
                &layout.health_labels[i],
            );
            health_values[i] = child(
                parent,
                instance,
                w!("STATIC"),
                w!(""),
                text_style,
                0,
                &layout.health_values[i],
            );
        }

        let schedule_state = child(
            parent,
            instance,
            w!("STATIC"),
            w!(""),
            text_style,
            0,
            &layout.schedule_state,
        );
        let schedule_detail = child(
            parent,
            instance,
            w!("STATIC"),
            w!(""),
            text_style,
            0,
            &layout.schedule_detail,
        );
        let schedule = child(
            parent,
            instance,
            w!("BUTTON"),
            w!("SET SCHEDULE"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
            ID_SET_SCHEDULE,
            &layout.schedule_button,
        );

        let limit_labels = [w!("80% CEILING"), w!("100% TOP-UP")];
        let limit_ids = [ID_LIMIT_80, ID_LIMIT_100];
        let mut radios = [HWND::default(); 2];
        for (i, radio) in radios.iter_mut().enumerate() {
            let mut style =
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTORADIOBUTTON as u32);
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

        // Native trackbar: FR-4 custom thresholds. Ticks mark the step grid so
        // the thumb shows what the service will accept.
        let slider = child(
            parent,
            instance,
            TRACKBAR_CLASS,
            w!(""),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WINDOW_STYLE(TBS_HORZ | TBS_AUTOTICKS),
            ID_LIMIT_SLIDER,
            &layout.slider,
        );
        let slider_value = child(
            parent,
            instance,
            w!("STATIC"),
            w!(""),
            WS_CHILD
                | WS_VISIBLE
                | WINDOW_STYLE(SS_RIGHT.0 | SS_NOPREFIX.0 | SS_CENTERIMAGE.0 | SS_ENDELLIPSIS.0),
            0,
            &layout.slider_value,
        );

        let one_shot = child(
            parent,
            instance,
            w!("BUTTON"),
            w!("ONE-SHOT TO 100%"),
            checkbox_style(),
            ID_ONE_SHOT,
            &layout.one_shot,
        );
        let autostart = child(
            parent,
            instance,
            w!("BUTTON"),
            w!("START AT LOGON"),
            checkbox_style(),
            ID_AUTOSTART,
            &layout.autostart,
        );
        let repair = child(
            parent,
            instance,
            w!("BUTTON"),
            w!("REPAIR"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
            ID_REPAIR,
            &layout.repair,
        );

        let controls = Self {
            percent,
            limit,
            state,
            power,
            labels,
            values,
            telemetry_labels,
            telemetry_values,
            health_labels,
            health_values,
            schedule_state,
            schedule_detail,
            schedule,
            info,
            note,
            radios,
            slider,
            slider_value,
            one_shot,
            autostart,
            repair,
            fonts,
            paper_brush,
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
        schedule::close();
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
    unsafe { theme::refresh() };
    init_common_controls();

    let class = WNDCLASSW {
        lpfnWndProc: Some(flyout_wnd_proc),
        hInstance: instance,
        lpszClassName: WINDOW_CLASS,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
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
    let (x, y) = layout::anchor(
        (geometry.window.w, geometry.window.h),
        geometry.margin,
        work_area(),
    );
    let _ = SetWindowPos(
        hwnd,
        HWND::default(),
        x,
        y,
        geometry.window.w,
        geometry.window.h,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );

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
    let Some(hwnd) = FlyoutWindow::hwnd() else {
        return;
    };
    if raw.is_null() {
        return;
    }
    let controls = &*raw;
    let status = sampler::cached_status();
    let action_error = sampler::last_action_error();
    let diagnostics_notice = sampler::diagnostics_notice();
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let input = model::Input {
        status: status.as_ref(),
        autostart: is_autostart_enabled(),
        pending: sampler::pending(),
        action_error: action_error.as_deref(),
        telemetry: sampler::cached_telemetry(),
        telemetry_enabled: sampler::telemetry_enabled(),
        diagnostics_pending: sampler::diagnostics_pending(),
        diagnostics_notice: diagnostics_notice.as_deref(),
        local_offset_seconds: local_offset_seconds(),
        now_unix,
    };
    apply_model(hwnd, controls, &model::build(&input));
}

unsafe fn apply_model(hwnd: HWND, controls: &Controls, vm: &model::ViewModel) {
    set_text(controls.percent, &vm.percent_text);
    set_text(controls.limit, &vm.limit_text);
    set_text(controls.state, &vm.state_text);
    set_text(controls.power, &vm.power_text);
    set_text(controls.info, &vm.info_text);
    set_visible(controls.info, !vm.info_text.is_empty());

    let (show_strip, show_out, wide, in_label, in_value, out_label, out_value) = match &vm.telemetry {
        model::TelemetryStrip::Hidden => (false, false, false, "", "", "", ""),
        model::TelemetryStrip::Normal {
            in_value,
            out_value,
        } => (
            true,
            true,
            false,
            "POWER IN",
            in_value.as_str(),
            "POWER OUT",
            out_value.as_str(),
        ),
        model::TelemetryStrip::NotReported => (
            true,
            false,
            true,
            "POWER",
            model::POWER_NOT_REPORTED,
            "",
            "",
        ),
        model::TelemetryStrip::Legacy { value } => {
            (true, false, true, "POWER", value.as_str(), "", "")
        }
    };
    set_text(controls.telemetry_labels[0], in_label);
    set_text(controls.telemetry_values[0], in_value);
    set_text(controls.telemetry_labels[1], out_label);
    set_text(controls.telemetry_values[1], out_value);
    set_visible(controls.telemetry_labels[0], show_strip);
    set_visible(controls.telemetry_values[0], show_strip);
    set_visible(controls.telemetry_labels[1], show_out);
    set_visible(controls.telemetry_values[1], show_out);
    let wide_changed = TELEMETRY_WIDE.swap(wide, Ordering::SeqCst) != wide;
    if wide_changed {
        let geometry = layout::compute(dpi_of(hwnd));
        let rect = if wide {
            geometry.telemetry_wide_value
        } else {
            geometry.telemetry_values[0]
        };
        let _ = MoveWindow(controls.telemetry_values[0], rect.x, rect.y, rect.w, rect.h, true);
    }

    for r in 0..4 {
        for c in 0..2 {
            let i = r * 2 + c;
            let row = &vm.rows[r];
            let field = if c == 0 { &row.left } else { &row.right };
            set_text(controls.labels[i], field.label);
            set_text(controls.values[i], &field.value);
        }
    }

    let health_values = [
        vm.health.health.as_str(),
        vm.health.full.as_str(),
        vm.health.cycles.as_str(),
        vm.health.design.as_deref().unwrap_or(""),
    ];
    for (i, value) in health_values.iter().enumerate() {
        set_text(controls.health_values[i], value);
    }
    let design = vm.health.design.is_some();
    set_visible(controls.health_labels[3], design);
    set_visible(controls.health_values[3], design);

    set_text(controls.schedule_state, &vm.schedule.state_text);
    set_text(controls.schedule_detail, &vm.schedule.detail_text);

    let radios = vm.limit_kind == model::LimitKind::Radios;
    for (i, radio) in controls.radios.iter().enumerate() {
        set_visible(*radio, radios);
        if radios {
            set_checked(*radio, vm.checked_limit == Some(model::FIXED_LIMITS[i]));
            let _ = EnableWindow(*radio, vm.limit_enabled);
        }
    }

    let slider = vm.limit_kind == model::LimitKind::Slider;
    set_visible(controls.slider, slider);
    set_visible(controls.slider_value, slider);
    if slider {
        apply_slider(controls, vm);
    }

    let note = !vm.limit_note.is_empty();
    set_text(controls.note, &vm.limit_note);
    set_visible(controls.note, note);

    set_visible(controls.one_shot, vm.one_shot_visible);
    if vm.one_shot_visible {
        set_checked(controls.one_shot, vm.one_shot_checked);
        let _ = EnableWindow(controls.one_shot, vm.one_shot_enabled);
    }

    set_checked(controls.autostart, vm.autostart_checked);

    set_visible(controls.repair, vm.repair_visible);
    REPAIR_VISIBLE.store(vm.repair_visible, Ordering::SeqCst);

    set_text(hwnd, &vm.window_title);

    let next = HeaderState {
        chip_text: vm.chip_text.clone(),
        tone: vm.chip_tone,
        version: vm.version_text.clone(),
    };
    let mut changed = wide_changed;
    if let Ok(mut slot) = HEADER.lock() {
        if slot.as_ref() != Some(&next) {
            *slot = Some(next);
            changed = true;
        }
    }
    if changed {
        let _ = InvalidateRect(hwnd, None, false);
    }
}

/// Pushes the model's step grid into the trackbar. While an action is pending
/// the thumb keeps the user's position instead of snapping back to the last
/// sample. The four grid messages are sent only when the grid changes: the
/// sampler refreshes at ~1 Hz and the range is constant in practice.
unsafe fn apply_slider(controls: &Controls, vm: &model::ViewModel) {
    let grid = (vm.slider_min as u64, vm.slider_max as u64, vm.slider_step as u64);
    let stored = (
        SLIDER_MIN.load(Ordering::SeqCst),
        SLIDER_MAX.load(Ordering::SeqCst),
        SLIDER_STEP.load(Ordering::SeqCst),
    );
    SLIDER_MIN.store(grid.0, Ordering::SeqCst);
    SLIDER_MAX.store(grid.1, Ordering::SeqCst);
    SLIDER_STEP.store(grid.2, Ordering::SeqCst);

    if stored != grid {
        let step = WPARAM(vm.slider_step as usize);
        let range = LPARAM(((vm.slider_max as isize) << 16) | vm.slider_min as isize);
        SendMessageW(controls.slider, TBM_SETRANGE, WPARAM(1), range);
        SendMessageW(controls.slider, TBM_SETTICFREQ, step, LPARAM(0));
        SendMessageW(controls.slider, TBM_SETLINESIZE, step, LPARAM(0));
        SendMessageW(controls.slider, TBM_SETPAGESIZE, step, LPARAM(0));
    }

    let pos = if vm.limit_enabled {
        let pos = vm.slider_pos;
        if SLIDER_POS.swap(pos as u64, Ordering::SeqCst) != pos as u64 {
            SendMessageW(controls.slider, TBM_SETPOS, WPARAM(1), LPARAM(pos as isize));
        }
        pos
    } else {
        SLIDER_POS.load(Ordering::SeqCst) as u8
    };
    set_text(controls.slider_value, &format!("{pos}%"));
    let _ = EnableWindow(controls.slider, vm.limit_enabled);
}

/// Trackbar scroll: snap to the step grid and submit only a value that
/// actually changed. The service executor already coalesces a drag, so there
/// is no debounce timer here.
unsafe fn on_slider_scroll(controls: &Controls) {
    let raw = SendMessageW(controls.slider, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 as u8;
    // Same clamped grid the view model used, so the snapped value can never
    // land outside the trackbar range and bounce back through WM_HSCROLL.
    let range = model::SliderRange {
        min: SLIDER_MIN.load(Ordering::SeqCst) as u8,
        max: SLIDER_MAX.load(Ordering::SeqCst) as u8,
        step: SLIDER_STEP.load(Ordering::SeqCst) as u8,
    };
    let snapped = range.snap(raw);
    let previous = SLIDER_POS.swap(snapped as u64, Ordering::SeqCst) as u8;
    if snapped != raw {
        SendMessageW(controls.slider, TBM_SETPOS, WPARAM(1), LPARAM(snapped as isize));
    }
    set_text(controls.slider_value, &format!("{snapped}%"));
    if snapped != previous {
        sampler::set_limit(snapped);
        refresh_controls();
    }
}

unsafe fn relayout(hwnd: HWND) {
    let raw = CONTROLS.load(Ordering::SeqCst);
    if raw.is_null() {
        return;
    }
    let controls = &mut *raw;
    let dpi = dpi_of(hwnd);
    let geometry = layout::compute(dpi);

    let old = std::mem::replace(&mut controls.fonts, create_fonts(dpi));
    apply_fonts(controls);

    let place = |hwnd: HWND, rect: &layout::Rect| {
        let _ = MoveWindow(hwnd, rect.x, rect.y, rect.w, rect.h, true);
    };
    place(controls.percent, &geometry.percent);
    place(controls.limit, &geometry.limit);
    place(controls.state, &geometry.state);
    place(controls.power, &geometry.power);
    place(controls.info, &geometry.info);
    place(controls.note, &geometry.limit_note);
    place(controls.slider, &geometry.slider);
    place(controls.slider_value, &geometry.slider_value);
    place(controls.telemetry_labels[0], &geometry.telemetry_labels[0]);
    place(controls.telemetry_labels[1], &geometry.telemetry_labels[1]);
    place(controls.telemetry_values[1], &geometry.telemetry_values[1]);
    let in_value_rect = if TELEMETRY_WIDE.load(Ordering::SeqCst) {
        geometry.telemetry_wide_value
    } else {
        geometry.telemetry_values[0]
    };
    place(controls.telemetry_values[0], &in_value_rect);
    place(controls.schedule_state, &geometry.schedule_state);
    place(controls.schedule_detail, &geometry.schedule_detail);
    place(controls.schedule, &geometry.schedule_button);
    for r in 0..4 {
        for c in 0..2 {
            let i = r * 2 + c;
            place(controls.labels[i], &geometry.grid_labels[r][c]);
            place(controls.values[i], &geometry.grid_values[r][c]);
        }
    }
    for i in 0..4 {
        place(controls.health_labels[i], &geometry.health_labels[i]);
        place(controls.health_values[i], &geometry.health_values[i]);
    }
    for (radio, rect) in controls.radios.iter().zip(geometry.radios.iter()) {
        place(*radio, rect);
    }
    place(controls.one_shot, &geometry.one_shot);
    place(controls.autostart, &geometry.autostart);
    place(controls.repair, &geometry.repair);

    delete_fonts(&old);
    let _ = InvalidateRect(hwnd, None, false);
}

unsafe fn apply_fonts(controls: &Controls) {
    let f = &controls.fonts;
    let plain = [
        (controls.limit, f.hero_limit),
        (controls.state, f.hero_state),
        (controls.power, f.hero_power),
        (controls.info, f.info),
        (controls.note, f.control),
        (controls.slider_value, f.control),
        (controls.schedule_state, f.info),
        (controls.schedule_detail, f.label),
        (controls.schedule, f.chip),
        (controls.one_shot, f.control),
        (controls.autostart, f.control),
        (controls.repair, f.repair),
    ];
    for (hwnd, font) in plain {
        set_font(hwnd, font);
    }
    set_font(controls.percent, f.hero_percent);
    for i in 0..8 {
        set_font(controls.labels[i], f.label);
        set_font(controls.values[i], f.value);
    }
    for i in 0..2 {
        set_font(controls.telemetry_labels[i], f.label);
        set_font(controls.telemetry_values[i], f.value);
    }
    for i in 0..4 {
        set_font(controls.health_labels[i], f.label);
        set_font(controls.health_values[i], f.health_value);
    }
    for radio in controls.radios {
        set_font(radio, f.control);
    }
}

unsafe fn create_fonts(dpi: u32) -> Fonts {
    Fonts {
        title: create_font(dpi, 9, 400, w!("Arial Black")),
        chip: create_font(dpi, 9, 400, w!("Arial Black")),
        version: create_font(dpi, 8, 700, w!("Consolas")),
        hero_percent: create_font(dpi, 30, 400, w!("Arial Black")),
        hero_limit: create_font(dpi, 10, 700, w!("Consolas")),
        hero_state: create_font(dpi, 10, 400, w!("Arial Black")),
        hero_power: create_font(dpi, 8, 400, w!("Consolas")),
        label: create_font(dpi, 8, 700, w!("Consolas")),
        value: create_font(dpi, 10, 600, w!("Segoe UI")),
        info: create_font(dpi, 9, 700, w!("Consolas")),
        health_value: create_font(dpi, 9, 600, w!("Segoe UI")),
        control: create_font(dpi, 9, 600, w!("Segoe UI")),
        repair: create_font(dpi, 11, 400, w!("Arial Black")),
    }
}

unsafe fn delete_fonts(fonts: &Fonts) {
    for font in [
        fonts.title,
        fonts.chip,
        fonts.version,
        fonts.hero_percent,
        fonts.hero_limit,
        fonts.hero_state,
        fonts.hero_power,
        fonts.label,
        fonts.value,
        fonts.info,
        fonts.health_value,
        fonts.control,
        fonts.repair,
    ] {
        let _ = DeleteObject(font);
    }
}

unsafe fn create_font(dpi: u32, point: i32, weight: i32, face: PCWSTR) -> HFONT {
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
        face,
    )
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
    for hwnd in [
        controls.radios[0],
        controls.slider,
        controls.one_shot,
        controls.autostart,
        controls.repair,
    ] {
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

fn work_area() -> layout::Rect {
    let mut wr = RECT::default();
    let ok = unsafe {
        SystemParametersInfoW(
            windows::Win32::UI::WindowsAndMessaging::SPI_GETWORKAREA,
            0,
            Some(&mut wr as *mut _ as *mut c_void),
            Default::default(),
        )
    };
    if ok.is_err() {
        return layout::Rect::default();
    }
    layout::Rect {
        x: wr.left,
        y: wr.top,
        w: wr.right - wr.left,
        h: wr.bottom - wr.top,
    }
}

/// Registers the common-control classes (the native trackbar needs one; this
/// app ships no comctl32 v6 manifest, so v5 requires the explicit call).
unsafe fn init_common_controls() {
    let icc = INITCOMMONCONTROLSEX {
        dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_BAR_CLASSES,
    };
    let _ = InitCommonControlsEx(&icc);
}

pub fn notify_theme_changed() {
    if let Some(hwnd) = FlyoutWindow::hwnd() {
        unsafe {
            let _ = PostMessageW(hwnd, theme::WM_APP_THEME, WPARAM(0), LPARAM(0));
        }
    }
    schedule::notify_theme_changed();
}

unsafe fn apply_theme_to_controls(hwnd: HWND) {
    let raw = CONTROLS.load(Ordering::SeqCst);
    if !raw.is_null() {
        let controls = &mut *raw;
        let brush = CreateSolidBrush(theme::palette().paper);
        let old = std::mem::replace(&mut controls.paper_brush, brush);
        let _ = DeleteObject(old);
    }
    let _ = RedrawWindow(
        hwnd,
        None,
        None,
        RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_ERASE,
    );
}

fn win_rect(rect: &layout::Rect) -> RECT {
    RECT {
        left: rect.x,
        top: rect.y,
        right: rect.right(),
        bottom: rect.bottom(),
    }
}

fn inset(rect: &layout::Rect, px: i32) -> layout::Rect {
    layout::Rect {
        x: rect.x + px,
        y: rect.y + px,
        w: rect.w - px * 2,
        h: rect.h - px * 2,
    }
}

unsafe fn fill(hdc: HDC, rect: &layout::Rect, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    let r = win_rect(rect);
    FillRect(hdc, &r, brush);
    let _ = DeleteObject(brush);
}

unsafe fn fill_bordered(
    hdc: HDC,
    rect: &layout::Rect,
    fill_color: COLORREF,
    border_color: COLORREF,
    border: i32,
) {
    fill(hdc, rect, border_color);
    fill(hdc, &inset(rect, border), fill_color);
}

unsafe fn draw_text(
    hdc: HDC,
    rect: &layout::Rect,
    text: &str,
    font: HFONT,
    color: COLORREF,
    align: DRAW_TEXT_FORMAT,
) {
    SelectObject(hdc, font);
    SetTextColor(hdc, color);
    SetBkMode(hdc, TRANSPARENT);
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut r = win_rect(rect);
    DrawTextW(hdc, &mut wide, &mut r, align | DT_SINGLELINE | DT_VCENTER);
}

unsafe fn paint_sheet(hdc: HDC, hwnd: HWND) {
    let dpi = dpi_of(hwnd);
    let l = layout::compute(dpi);
    let p = theme::palette();
    let line = layout::mul_div(1, dpi);
    let border = layout::mul_div(layout::BORDER, dpi);

    fill(hdc, &l.window, p.paper);
    fill(hdc, &l.shadow, p.ink);
    fill(hdc, &l.card, p.ink);
    fill(hdc, &l.content, p.paper);

    fill(hdc, &l.grid_rule, p.ink);
    fill(hdc, &l.controls_rule, p.ink);
    fill(hdc, &l.info_rule, p.ink);

    fill(hdc, &layout::Rect { x: l.grid.x, y: l.grid.y, w: l.grid.w, h: line }, p.ink);
    fill(
        hdc,
        &layout::Rect {
            x: l.grid.x,
            y: l.grid.bottom() - line,
            w: l.grid.w,
            h: line,
        },
        p.ink,
    );
    fill(hdc, &layout::Rect { x: l.grid.x, y: l.grid.y, w: line, h: l.grid.h }, p.ink);
    fill(
        hdc,
        &layout::Rect {
            x: l.grid.right() - line,
            y: l.grid.y,
            w: line,
            h: l.grid.h,
        },
        p.ink,
    );
    for r in 1..4 {
        fill(
            hdc,
            &layout::Rect {
                x: l.grid.x,
                y: l.grid_cells[r][0].y,
                w: l.grid.w,
                h: line,
            },
            p.ink,
        );
    }
    fill(
        hdc,
        &layout::Rect {
            x: l.grid_cells[0][1].x,
            y: l.grid.y,
            w: line,
            h: l.grid.h,
        },
        p.ink,
    );

    // Telemetry strip attached under the grid: sides, bottom, and dividers.
    fill(
        hdc,
        &layout::Rect {
            x: l.telemetry.x,
            y: l.telemetry.y,
            w: line,
            h: l.telemetry.h,
        },
        p.ink,
    );
    fill(
        hdc,
        &layout::Rect {
            x: l.telemetry.right() - line,
            y: l.telemetry.y,
            w: line,
            h: l.telemetry.h,
        },
        p.ink,
    );
    fill(
        hdc,
        &layout::Rect {
            x: l.telemetry.x,
            y: l.telemetry.bottom() - line,
            w: l.telemetry.w,
            h: line,
        },
        p.ink,
    );
    let wide = TELEMETRY_WIDE.load(Ordering::Relaxed);
    for (i, cell) in l.telemetry_cells.iter().enumerate().skip(1) {
        if wide && i > 1 {
            continue;
        }
        fill(
            hdc,
            &layout::Rect {
                x: cell.x,
                y: l.telemetry.y,
                w: line,
                h: l.telemetry.h,
            },
            p.ink,
        );
    }

    // Health strip attached under the telemetry strip: sides and bottom, top shared.
    fill(
        hdc,
        &layout::Rect {
            x: l.health.x,
            y: l.health.y,
            w: line,
            h: l.health.h,
        },
        p.ink,
    );
    fill(
        hdc,
        &layout::Rect {
            x: l.health.right() - line,
            y: l.health.y,
            w: line,
            h: l.health.h,
        },
        p.ink,
    );
    fill(
        hdc,
        &layout::Rect {
            x: l.health.x,
            y: l.health.bottom() - line,
            w: l.health.w,
            h: line,
        },
        p.ink,
    );
    for cell in l.health_cells.iter().skip(1) {
        fill(
            hdc,
            &layout::Rect {
                x: cell.x,
                y: l.health.y,
                w: line,
                h: l.health.h,
            },
            p.ink,
        );
    }

    // Schedule row attached under the health strip.
    fill(
        hdc,
        &layout::Rect {
            x: l.schedule.x,
            y: l.schedule.y,
            w: line,
            h: l.schedule.h,
        },
        p.ink,
    );
    fill(
        hdc,
        &layout::Rect {
            x: l.schedule.right() - line,
            y: l.schedule.y,
            w: line,
            h: l.schedule.h,
        },
        p.ink,
    );
    fill(
        hdc,
        &layout::Rect {
            x: l.schedule.x,
            y: l.schedule.bottom() - line,
            w: l.schedule.w,
            h: line,
        },
        p.ink,
    );
    fill(
        hdc,
        &layout::Rect {
            x: l.schedule_button.x - line,
            y: l.schedule.y,
            w: line,
            h: l.schedule.h,
        },
        p.ink,
    );

    let raw = CONTROLS.load(Ordering::SeqCst);
    if raw.is_null() {
        return;
    }
    let fonts = &(*raw).fonts;
    let header = HEADER.lock().ok().and_then(|slot| slot.clone()).unwrap_or(HeaderState {
        chip_text: "CONNECTING".to_string(),
        tone: model::ChipTone::Unsupported,
        version: model::version_text(""),
    });

    fill_bordered(hdc, &l.title_block, p.accent, p.ink, border);
    draw_text(hdc, &l.title_block, "PROJECT ENGAGE", fonts.title, p.white, DT_CENTER);
    draw_text(hdc, &l.version, &header.version, fonts.version, p.ink, DT_RIGHT);

    let chip = theme::chip_form(header.tone, &p);
    fill_bordered(hdc, &l.chip, chip.fill, chip.border, border);
    draw_text(hdc, &l.chip, &header.chip_text, fonts.chip, chip.label, DT_CENTER);

    if !REPAIR_VISIBLE.load(Ordering::SeqCst) {
        fill_bordered(hdc, &l.limit_label, p.surface, p.ink, border);
        draw_text(hdc, &l.limit_label, "CHARGE LIMIT", fonts.label, p.ink, DT_CENTER);
    }
}

unsafe fn draw_button(dis: &DRAWITEMSTRUCT, label: &str, fill: COLORREF, label_color: COLORREF) {
    let p = theme::palette();
    let item = layout::Rect {
        x: dis.rcItem.left,
        y: dis.rcItem.top,
        w: dis.rcItem.right - dis.rcItem.left,
        h: dis.rcItem.bottom - dis.rcItem.top,
    };
    let border = layout::mul_div(layout::BORDER, dpi_of(dis.hwndItem));
    let pressed = (dis.itemState.0 & ODS_SELECTED.0) != 0;
    let fill_color = if pressed { p.ink } else { fill };
    let text_color = if pressed { p.paper } else { label_color };

    fill_bordered(dis.hDC, &item, fill_color, p.ink, border);

    let font = HFONT(SendMessageW(dis.hwndItem, WM_GETFONT, WPARAM(0), LPARAM(0)).0 as *mut c_void);
    if !font.0.is_null() {
        draw_text(dis.hDC, &item, label, font, text_color, DT_CENTER);
    }

    if (dis.itemState.0 & ODS_FOCUS.0) != 0 {
        let focus = win_rect(&inset(&item, border + layout::mul_div(2, dpi_of(dis.hwndItem))));
        let _ = DrawFocusRect(dis.hDC, &focus);
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Current local UTC offset in seconds, DST included.
pub(super) fn local_offset_seconds() -> i32 {
    let mut info = TIME_ZONE_INFORMATION::default();
    let id = unsafe { GetTimeZoneInformation(&mut info) };
    if id == TIME_ZONE_ID_INVALID {
        return 0;
    }
    let minutes = if id == TIME_ZONE_ID_DAYLIGHT {
        info.Bias + info.DaylightBias
    } else {
        info.Bias
    };
    -minutes * 60
}

/// The owned schedule dialog, for the main message loop's dialog dispatch.
pub fn schedule_dialog_hwnd() -> Option<HWND> {
    schedule::hwnd()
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
                // The schedule dialog is an owned popup: its activation must
                // not close the flyout behind it.
                if schedule::is_open() {
                    return LRESULT(0);
                }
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
                ID_SET_SCHEDULE => {
                    schedule::show(hwnd, sampler::cached_status().and_then(|s| s.schedule));
                }
                ID_AUTOSTART => {
                    if let Err(e) = set_autostart_enabled(!is_autostart_enabled()) {
                        sampler::note_error(format!("Autostart failed: {e}"));
                    }
                    refresh_controls();
                }
                _ if notification == BN_CLICKED => match id {
                    ID_LIMIT_80 => {
                        sampler::set_limit(80);
                        refresh_controls();
                    }
                    ID_LIMIT_100 => {
                        sampler::set_limit(100);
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
        WM_HSCROLL => {
            let raw = CONTROLS.load(Ordering::SeqCst);
            if !raw.is_null() {
                let controls = &*raw;
                if HWND(lparam.0 as *mut c_void) == controls.slider {
                    on_slider_scroll(controls);
                }
            }
            LRESULT(0)
        }
        WM_DRAWITEM => {
            let dis = &*(lparam.0 as *const DRAWITEMSTRUCT);
            match dis.CtlID as usize {
                ID_REPAIR => {
                    let p = theme::palette();
                    draw_button(dis, REPAIR_LABEL, p.accent, p.white);
                    LRESULT(1)
                }
                ID_SET_SCHEDULE => {
                    let p = theme::palette();
                    draw_button(dis, "SET SCHEDULE", p.paper, p.ink);
                    LRESULT(1)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = HDC(wparam.0 as *mut c_void);
            let high = theme::is_high_contrast();
            let p = theme::palette();
            SetTextColor(hdc, p.ink);
            SetBkColor(hdc, p.paper);
            let brush = if high {
                GetSysColorBrush(COLOR_WINDOW)
            } else {
                let raw = CONTROLS.load(Ordering::SeqCst);
                if raw.is_null() {
                    GetSysColorBrush(COLOR_WINDOW)
                } else {
                    (*raw).paper_brush
                }
            };
            LRESULT(brush.0 as isize)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let started = std::time::Instant::now();
            let mut ps = Default::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            paint_sheet(hdc, hwnd);
            let _ = EndPaint(hwnd, &ps);
            // Atomic only: no I/O, logging, or allocation inside a paint.
            let us = started.elapsed().as_micros() as u64;
            PAINT_MAX_US.fetch_max(us, Ordering::Relaxed);
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if theme::on_setting_change(wparam.0, lparam.0) {
                apply_theme_to_controls(hwnd);
                schedule::notify_theme_changed();
            }
            LRESULT(0)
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
        WM_CLOSE => {
            FlyoutWindow::close();
            LRESULT(0)
        }
        WM_DESTROY => {
            let raw = CONTROLS.swap(ptr::null_mut(), Ordering::SeqCst);
            if !raw.is_null() {
                let controls = Box::from_raw(raw);
                delete_fonts(&controls.fonts);
                let _ = DeleteObject(controls.paper_brush);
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
        msg if msg == sampler::WM_APP_DIAGNOSTICS => {
            refresh_controls();
            LRESULT(0)
        }
        msg if msg == theme::WM_APP_THEME => {
            apply_theme_to_controls(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
