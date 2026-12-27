//! Native owned popup for the daily charge schedule.
//!
//! Paper/ink neo-brutalist face with native controls: datetime pickers, combo
//! boxes, checkboxes, and owner-draw Save/Cancel. Validation is pure; the IPC
//! goes through `sampler::save_schedule` on the worker thread.

use super::{
    child, create_font, draw_button, draw_text, fill, fill_bordered, layout::{mul_div, Rect},
    set_font, set_text, set_visible,
};
use crate::{sampler, theme};
use engage_ipc::ScheduleStatus;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicPtr, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    HINSTANCE, HWND, LPARAM, LRESULT, RECT, SYSTEMTIME, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, GetSysColorBrush, InvalidateRect,
    RedrawWindow, SetBkColor, SetTextColor, COLOR_WINDOW, DT_CENTER, DT_RIGHT, HBRUSH, HDC, HFONT,
    RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::SystemServices::{SS_CENTERIMAGE, SS_LEFT, SS_NOPREFIX};
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, BST_CHECKED, BST_UNCHECKED, DATETIMEPICK_CLASSW, DRAWITEMSTRUCT,
    DTM_GETSYSTEMTIME, DTM_SETFORMATW, DTM_SETSYSTEMTIME, DTS_TIMEFORMAT, ICC_DATE_CLASSES,
    INITCOMMONCONTROLSEX,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindow, GetWindowRect, LoadCursorW,
    MoveWindow, PostMessageW, RegisterClassW, SendMessageW, SetForegroundWindow, SetWindowPos,
    ShowWindow, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_OWNERDRAW, CB_ADDSTRING,
    CB_GETCURSEL, CB_SETCURSEL, CBS_DROPDOWNLIST, GW_OWNER, HMENU, IDC_ARROW, SWP_NOACTIVATE,
    SWP_NOZORDER, SW_SHOW, WINDOW_STYLE, WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLORSTATIC,
    WM_DESTROY, WM_DPICHANGED, WM_DRAWITEM, WM_ERASEBKGND, WM_KEYDOWN, WM_PAINT, WM_SETTINGCHANGE,
    WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CONTROLPARENT, WS_EX_TOOLWINDOW, WS_POPUP,
    WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

const CLASS: PCWSTR = w!("EngageScheduleClass");
const TITLE: PCWSTR = w!("Project Engage — Schedule");
const IDCANCEL: usize = 2;
const ID_ENABLE: usize = 3001;
const ID_START: usize = 3002;
const ID_END: usize = 3003;
const ID_TARGET: usize = 3004;
const ID_RESTORE: usize = 3005;
const ID_EVERY_DAY: usize = 3006;
const ID_SAVE: usize = 3007;
const ID_CANCEL: usize = 3008;
const ID_DAY_BASE: usize = 3010;

const DIALOG_WIDTH: i32 = 380;
const DIALOG_HEIGHT: i32 = 460;
const BORDER: i32 = 3;
const SHADOW: i32 = 6;
const COMBO_OPEN_HEIGHT: i32 = 200;

const DAY_LABELS: [PCWSTR; 7] = [
    w!("MON"),
    w!("TUE"),
    w!("WED"),
    w!("THU"),
    w!("FRI"),
    w!("SAT"),
    w!("SUN"),
];
const LIMIT_LABELS: [PCWSTR; 4] = [w!("70%"), w!("80%"), w!("90%"), w!("100%")];

static DIALOG_HWND: AtomicIsize = AtomicIsize::new(0);
static CONTROLS: AtomicPtr<Controls> = AtomicPtr::new(ptr::null_mut());
static OPEN: AtomicBool = AtomicBool::new(false);

struct Fonts {
    title: HFONT,
    label: HFONT,
    body: HFONT,
    error: HFONT,
    button: HFONT,
}

struct Controls {
    enable: HWND,
    start: HWND,
    end: HWND,
    target: HWND,
    restore: HWND,
    every_day: HWND,
    days: [HWND; 7],
    labels: [HWND; 4],
    error: HWND,
    save: HWND,
    cancel: HWND,
    fonts: Fonts,
    paper_brush: HBRUSH,
}

struct DialogLayout {
    window: Rect,
    card: Rect,
    shadow: Rect,
    content: Rect,
    /// Used by the layout tests to assert section order.
    #[cfg_attr(not(test), allow(dead_code))]
    header: Rect,
    title_block: Rect,
    subtitle: Rect,
    rule: Rect,
    enable: Rect,
    start_label: Rect,
    start_picker: Rect,
    end_label: Rect,
    end_picker: Rect,
    target_label: Rect,
    target_combo: Rect,
    restore_label: Rect,
    restore_combo: Rect,
    every_day: Rect,
    days: [Rect; 7],
    error: Rect,
    save: Rect,
    cancel: Rect,
}

fn compute(dpi: u32) -> DialogLayout {
    let s = |v: i32| mul_div(v, dpi);
    let card = Rect {
        x: 0,
        y: 0,
        w: s(DIALOG_WIDTH - SHADOW),
        h: s(DIALOG_HEIGHT - SHADOW),
    };
    let shadow = Rect {
        x: s(SHADOW),
        y: s(SHADOW),
        w: card.w,
        h: card.h,
    };
    let window = Rect {
        x: 0,
        y: 0,
        w: card.w + s(SHADOW),
        h: card.h + s(SHADOW),
    };
    let content = Rect {
        x: s(BORDER),
        y: s(BORDER),
        w: s(DIALOG_WIDTH - SHADOW - BORDER * 2),
        h: s(DIALOG_HEIGHT - SHADOW - BORDER * 2),
    };

    let ox = content.x;
    let oy = content.y;
    let row = |x: i32, y: i32, w: i32, h: i32| Rect {
        x: ox + s(x),
        y: oy + s(y),
        w: s(w),
        h: s(h),
    };

    let header = row(0, 12, 368, 40);
    let title_block = Rect {
        x: header.x + s(4),
        y: header.y + s(4),
        w: s(150),
        h: header.h - s(8),
    };
    let subtitle = row(164, 16, 196, 20);
    let rule = row(0, 56, 368, 3);
    let enable = row(12, 67, 344, 36);
    let start_label = row(12, 111, 100, 28);
    let start_picker = row(120, 111, 160, 28);
    let end_label = row(12, 155, 100, 28);
    let end_picker = row(120, 155, 160, 28);
    let target_label = row(12, 199, 120, 28);
    let target_combo = row(140, 199, 120, 28);
    let restore_label = row(12, 243, 120, 28);
    let restore_combo = row(140, 243, 120, 28);
    let every_day = row(12, 291, 220, 34);
    let days = [0, 1, 2, 3, 4, 5, 6].map(|i| row(12 + i * 49, 333, 47, 34));
    let error = row(12, 375, 344, 22);
    let save = row(12, 404, 160, 44);
    let cancel = row(184, 404, 150, 44);

    DialogLayout {
        window,
        card,
        shadow,
        content,
        header,
        title_block,
        subtitle,
        rule,
        enable,
        start_label,
        start_picker,
        end_label,
        end_picker,
        target_label,
        target_combo,
        restore_label,
        restore_combo,
        every_day,
        days,
        error,
        save,
        cancel,
    }
}

pub fn is_open() -> bool {
    OPEN.load(Ordering::SeqCst)
}

pub fn hwnd() -> Option<HWND> {
    let raw = DIALOG_HWND.load(Ordering::SeqCst);
    (raw != 0).then(|| HWND(raw as *mut c_void))
}

pub fn close() {
    let raw = DIALOG_HWND.swap(0, Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = DestroyWindow(HWND(raw as *mut c_void));
        }
    }
}

pub fn show(owner: HWND, status: Option<ScheduleStatus>) {
    if let Some(hwnd) = hwnd() {
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
        return;
    }
    unsafe { create_window(owner, status) };
}

unsafe fn create_window(owner: HWND, status: Option<ScheduleStatus>) {
    let instance: HINSTANCE = match GetModuleHandleW(PCWSTR::null()) {
        Ok(module) => module.into(),
        Err(_) => return,
    };
    let class = WNDCLASSW {
        lpfnWndProc: Some(dialog_wnd_proc),
        hInstance: instance,
        lpszClassName: CLASS,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        ..Default::default()
    };
    let _ = RegisterClassW(&class);

    let hwnd = match CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_CONTROLPARENT,
        CLASS,
        TITLE,
        WS_POPUP | WS_CLIPCHILDREN,
        0,
        0,
        DIALOG_WIDTH,
        DIALOG_HEIGHT,
        owner,
        HMENU::default(),
        instance,
        None,
    ) {
        Ok(hwnd) => hwnd,
        Err(_) => return,
    };

    DIALOG_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
    OPEN.store(true, Ordering::SeqCst);

    let dpi = super::dpi_of(hwnd);
    let geometry = compute(dpi);
    let mut owner_rect = RECT::default();
    let _ = GetWindowRect(owner, &mut owner_rect);
    let work = super::work_area();
    let x = (owner_rect.left + (owner_rect.right - owner_rect.left - geometry.window.w) / 2)
        .max(work.x);
    let y = (owner_rect.top + (owner_rect.bottom - owner_rect.top - geometry.window.h) / 2)
        .max(work.y);
    let _ = SetWindowPos(
        hwnd,
        HWND::default(),
        x,
        y,
        geometry.window.w,
        geometry.window.h,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );

    init_common_controls();
    let controls = Box::into_raw(Box::new(Controls::new(
        hwnd,
        instance,
        &geometry,
        dpi,
        status,
    )));
    CONTROLS.store(controls, Ordering::SeqCst);

    let _ = EnableWindow(owner, false);
    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus((*controls).enable);
}

fn checkbox_style() -> WINDOW_STYLE {
    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32)
}

fn label_style() -> WINDOW_STYLE {
    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(SS_LEFT.0 | SS_NOPREFIX.0 | SS_CENTERIMAGE.0)
}

impl Controls {
    unsafe fn new(
        parent: HWND,
        instance: HINSTANCE,
        layout: &DialogLayout,
        dpi: u32,
        status: Option<ScheduleStatus>,
    ) -> Self {
        let fonts = create_fonts(dpi);
        let paper_brush = CreateSolidBrush(theme::palette().paper);

        let enable = child(
            parent,
            instance,
            w!("BUTTON"),
            w!("ENABLE SCHEDULE"),
            checkbox_style(),
            ID_ENABLE,
            &layout.enable,
        );
        let start = date_picker(parent, instance, ID_START, &layout.start_picker);
        let end = date_picker(parent, instance, ID_END, &layout.end_picker);
        let target = combo(parent, instance, ID_TARGET, &layout.target_combo, dpi);
        let restore = combo(parent, instance, ID_RESTORE, &layout.restore_combo, dpi);
        let every_day = child(
            parent,
            instance,
            w!("BUTTON"),
            w!("EVERY DAY"),
            checkbox_style(),
            ID_EVERY_DAY,
            &layout.every_day,
        );

        let mut days = [HWND::default(); 7];
        for (i, day) in days.iter_mut().enumerate() {
            *day = child(
                parent,
                instance,
                w!("BUTTON"),
                DAY_LABELS[i],
                checkbox_style(),
                ID_DAY_BASE + i,
                &layout.days[i],
            );
        }

        let labels = [("START", layout.start_label), ("END", layout.end_label)]
            .into_iter()
            .chain([
                ("TARGET LIMIT", layout.target_label),
                ("RESTORE LIMIT", layout.restore_label),
            ])
            .map(|(text, rect)| {
                let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
                child(
                    parent,
                    instance,
                    w!("STATIC"),
                    PCWSTR(wide.as_ptr()),
                    label_style(),
                    0,
                    &rect,
                )
            })
            .collect::<Vec<_>>();
        let mut label_slots = [HWND::default(); 4];
        label_slots.copy_from_slice(&labels);

        let error = child(
            parent,
            instance,
            w!("STATIC"),
            w!(""),
            label_style(),
            0,
            &layout.error,
        );
        let save = child(
            parent,
            instance,
            w!("BUTTON"),
            w!("SAVE"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
            ID_SAVE,
            &layout.save,
        );
        let cancel = child(
            parent,
            instance,
            w!("BUTTON"),
            w!("CANCEL"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
            ID_CANCEL,
            &layout.cancel,
        );

        let controls = Self {
            enable,
            start,
            end,
            target,
            restore,
            every_day,
            days,
            labels: label_slots,
            error,
            save,
            cancel,
            fonts,
            paper_brush,
        };
        apply_fonts(&controls);
        set_visible(error, false);
        fill_initial_values(&controls, status);
        controls
    }
}

unsafe fn date_picker(parent: HWND, instance: HINSTANCE, id: usize, rect: &Rect) -> HWND {
    let hwnd = child(
        parent,
        instance,
        DATETIMEPICK_CLASSW,
        w!(""),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(DTS_TIMEFORMAT),
        id,
        rect,
    );
    let format: Vec<u16> = "HH:mm"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    SendMessageW(hwnd, DTM_SETFORMATW, WPARAM(0), LPARAM(format.as_ptr() as isize));
    hwnd
}

unsafe fn combo(parent: HWND, instance: HINSTANCE, id: usize, rect: &Rect, dpi: u32) -> HWND {
    let hwnd = child(
        parent,
        instance,
        w!("COMBOBOX"),
        w!(""),
        WS_CHILD
            | WS_VISIBLE
            | WS_TABSTOP
            | WS_VSCROLL
            | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
        id,
        &Rect {
            x: rect.x,
            y: rect.y,
            w: rect.w,
            h: mul_div(COMBO_OPEN_HEIGHT, dpi),
        },
    );
    for label in LIMIT_LABELS {
        SendMessageW(hwnd, CB_ADDSTRING, WPARAM(0), LPARAM(label.0 as isize));
    }
    hwnd
}

unsafe fn fill_initial_values(controls: &Controls, status: Option<ScheduleStatus>) {
    let draft = super::model::initial_schedule_draft(status.as_ref());

    set_checked(controls.enable, draft.enabled);
    set_picker(controls.start, draft.start_minutes);
    set_picker(controls.end, draft.end_minutes);
    select_limit(controls.target, draft.target_limit);
    select_limit(controls.restore, draft.restore_limit);

    let every_day = draft.days_mask == super::model::ALL_DAYS_MASK;
    set_checked(controls.every_day, every_day);
    let checks = super::model::day_checks_from_mask(draft.days_mask);
    for (i, day) in controls.days.iter().enumerate() {
        set_checked(*day, checks[i]);
        let _ = EnableWindow(*day, !every_day);
    }
}

unsafe fn read_draft(controls: &Controls) -> super::model::ScheduleDraft {
    let mut checks = [false; 7];
    for (i, day) in controls.days.iter().enumerate() {
        checks[i] = is_checked(*day);
    }
    let days_mask = if is_checked(controls.every_day) {
        super::model::ALL_DAYS_MASK
    } else {
        super::model::days_mask_from_checks(checks)
    };
    super::model::ScheduleDraft {
        enabled: is_checked(controls.enable),
        start_minutes: picker_minutes(controls.start),
        end_minutes: picker_minutes(controls.end),
        target_limit: combo_limit(controls.target),
        restore_limit: combo_limit(controls.restore),
        days_mask,
    }
}

fn create_fonts(dpi: u32) -> Fonts {
    Fonts {
        title: unsafe { create_font(dpi, 9, 400, w!("Arial Black")) },
        label: unsafe { create_font(dpi, 8, 700, w!("Consolas")) },
        body: unsafe { create_font(dpi, 9, 600, w!("Segoe UI")) },
        error: unsafe { create_font(dpi, 8, 700, w!("Consolas")) },
        button: unsafe { create_font(dpi, 9, 400, w!("Arial Black")) },
    }
}

unsafe fn apply_fonts(controls: &Controls) {
    set_font(controls.enable, controls.fonts.body);
    set_font(controls.every_day, controls.fonts.body);
    for day in controls.days {
        set_font(day, controls.fonts.body);
    }
    for label in controls.labels {
        set_font(label, controls.fonts.label);
    }
    set_font(controls.error, controls.fonts.error);
    set_font(controls.save, controls.fonts.button);
    set_font(controls.cancel, controls.fonts.button);
}

unsafe fn delete_fonts(fonts: &Fonts) {
    for font in [
        fonts.title,
        fonts.label,
        fonts.body,
        fonts.error,
        fonts.button,
    ] {
        let _ = DeleteObject(font);
    }
}

unsafe fn set_checked(hwnd: HWND, checked: bool) {
    let state = if checked { BST_CHECKED.0 } else { BST_UNCHECKED.0 };
    SendMessageW(hwnd, BM_SETCHECK, WPARAM(state as usize), LPARAM(0));
}

unsafe fn is_checked(hwnd: HWND) -> bool {
    SendMessageW(hwnd, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == BST_CHECKED.0 as isize
}

unsafe fn set_picker(hwnd: HWND, minutes: u16) {
    let mut stamp = GetLocalTime();
    stamp.wHour = minutes / 60;
    stamp.wMinute = minutes % 60;
    stamp.wSecond = 0;
    stamp.wMilliseconds = 0;
    SendMessageW(
        hwnd,
        DTM_SETSYSTEMTIME,
        WPARAM(0),
        LPARAM(&stamp as *const SYSTEMTIME as isize),
    );
}

unsafe fn picker_minutes(hwnd: HWND) -> u16 {
    let mut stamp = SYSTEMTIME::default();
    let result = SendMessageW(
        hwnd,
        DTM_GETSYSTEMTIME,
        WPARAM(0),
        LPARAM(&mut stamp as *mut SYSTEMTIME as isize),
    );
    if result.0 == 0 {
        stamp.wHour * 60 + stamp.wMinute
    } else {
        0
    }
}

unsafe fn select_limit(hwnd: HWND, limit: u8) {
    if let Some(index) = super::model::SCHEDULE_LIMITS
        .iter()
        .position(|value| *value == limit)
    {
        SendMessageW(hwnd, CB_SETCURSEL, WPARAM(index), LPARAM(0));
    }
}

unsafe fn combo_limit(hwnd: HWND) -> u8 {
    let selection = SendMessageW(hwnd, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
    super::model::SCHEDULE_LIMITS
        .get(selection as usize)
        .copied()
        .unwrap_or(80)
}

fn init_common_controls() {
    let icc = INITCOMMONCONTROLSEX {
        dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_DATE_CLASSES,
    };
    let _ = unsafe { InitCommonControlsEx(&icc) };
}

unsafe fn apply_day_mode(controls: &Controls) {
    let every = is_checked(controls.every_day);
    for day in controls.days {
        set_checked(day, every);
        let _ = EnableWindow(day, !every);
    }
}

unsafe fn save(controls: &Controls) {
    let draft = read_draft(controls);
    match super::model::validate_schedule_draft(&draft) {
        Ok(config) => {
            sampler::save_schedule(config);
            close();
        }
        Err(message) => {
            set_text(controls.error, &message);
            set_visible(controls.error, true);
        }
    }
}

unsafe fn relayout(hwnd: HWND) {
    let raw = CONTROLS.load(Ordering::SeqCst);
    if raw.is_null() {
        return;
    }
    let controls = &mut *raw;
    let dpi = super::dpi_of(hwnd);
    let geometry = compute(dpi);

    let old = std::mem::replace(&mut controls.fonts, create_fonts(dpi));
    apply_fonts(controls);

    let place = |hwnd: HWND, rect: &Rect, open_height: bool| {
        let height = if open_height {
            mul_div(COMBO_OPEN_HEIGHT, dpi)
        } else {
            rect.h
        };
        let _ = MoveWindow(hwnd, rect.x, rect.y, rect.w, height, true);
    };
    place(controls.enable, &geometry.enable, false);
    place(controls.start, &geometry.start_picker, false);
    place(controls.end, &geometry.end_picker, false);
    place(controls.target, &geometry.target_combo, true);
    place(controls.restore, &geometry.restore_combo, true);
    place(controls.every_day, &geometry.every_day, false);
    for (day, rect) in controls.days.iter().zip(geometry.days.iter()) {
        place(*day, rect, false);
    }
    for (label, rect) in controls.labels.iter().zip([
        geometry.start_label,
        geometry.end_label,
        geometry.target_label,
        geometry.restore_label,
    ]) {
        place(*label, &rect, false);
    }
    place(controls.error, &geometry.error, false);
    place(controls.save, &geometry.save, false);
    place(controls.cancel, &geometry.cancel, false);

    delete_fonts(&old);
    let _ = InvalidateRect(hwnd, None, false);
}

pub fn notify_theme_changed() {
    if let Some(hwnd) = hwnd() {
        unsafe {
            let _ = PostMessageW(hwnd, theme::WM_APP_THEME, WPARAM(0), LPARAM(0));
        }
    }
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

unsafe fn paint_dialog(hdc: HDC, hwnd: HWND) {
    let dpi = super::dpi_of(hwnd);
    let l = compute(dpi);
    let p = theme::palette();
    let border = mul_div(BORDER, dpi);
    let line = mul_div(1, dpi);

    fill(hdc, &l.window, p.paper);
    fill(hdc, &l.shadow, p.ink);
    fill(hdc, &l.card, p.ink);
    fill(hdc, &l.content, p.paper);
    fill(hdc, &l.rule, p.ink);
    fill_bordered(hdc, &l.title_block, p.accent, p.ink, border);
    fill(
        hdc,
        &Rect {
            x: l.error.x,
            y: l.error.bottom(),
            w: l.error.w,
            h: line,
        },
        p.ink,
    );

    let raw = CONTROLS.load(Ordering::SeqCst);
    if raw.is_null() {
        return;
    }
    let fonts = &(*raw).fonts;
    draw_text(hdc, &l.title_block, "SCHEDULE", fonts.title, p.white, DT_CENTER);
    draw_text(hdc, &l.subtitle, "DAILY WINDOW", fonts.label, p.ink, DT_RIGHT);
}

unsafe extern "system" fn dialog_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                close();
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as usize;
            let raw = CONTROLS.load(Ordering::SeqCst);
            match id {
                IDCANCEL | ID_CANCEL => close(),
                ID_SAVE => {
                    if !raw.is_null() {
                        save(&*raw);
                    }
                }
                ID_EVERY_DAY => {
                    if !raw.is_null() {
                        apply_day_mode(&*raw);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DRAWITEM => {
            let dis = &*(lparam.0 as *const DRAWITEMSTRUCT);
            let p = theme::palette();
            match dis.CtlID as usize {
                ID_SAVE => {
                    draw_button(dis, "SAVE", p.accent, p.white);
                    LRESULT(1)
                }
                ID_CANCEL => {
                    draw_button(dis, "CANCEL", p.paper, p.ink);
                    LRESULT(1)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = HDC(wparam.0 as *mut c_void);
            let raw = CONTROLS.load(Ordering::SeqCst);
            let high = theme::is_high_contrast();
            let p = theme::palette();
            SetTextColor(hdc, p.ink);
            SetBkColor(hdc, p.paper);
            let brush = if high || raw.is_null() {
                GetSysColorBrush(COLOR_WINDOW)
            } else {
                (*raw).paper_brush
            };
            LRESULT(brush.0 as isize)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = Default::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            paint_dialog(hdc, hwnd);
            let _ = EndPaint(hwnd, &ps);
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
        WM_SETTINGCHANGE => {
            if theme::on_setting_change(wparam.0, lparam.0) {
                apply_theme_to_controls(hwnd);
            }
            LRESULT(0)
        }
        msg if msg == theme::WM_APP_THEME => {
            apply_theme_to_controls(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let raw = CONTROLS.swap(ptr::null_mut(), Ordering::SeqCst);
            if !raw.is_null() {
                let controls = Box::from_raw(raw);
                delete_fonts(&controls.fonts);
                let _ = DeleteObject(controls.paper_brush);
            }
            DIALOG_HWND.store(0, Ordering::SeqCst);
            OPEN.store(false, Ordering::SeqCst);
            let owner = GetWindow(hwnd, GW_OWNER).unwrap_or_default();
            if !owner.0.is_null() {
                let _ = EnableWindow(owner, true);
                let _ = SetForegroundWindow(owner);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child_rects(l: &DialogLayout) -> Vec<Rect> {
        let mut rects = vec![
            l.header,
            l.title_block,
            l.subtitle,
            l.rule,
            l.enable,
            l.start_label,
            l.start_picker,
            l.end_label,
            l.end_picker,
            l.target_label,
            l.target_combo,
            l.restore_label,
            l.restore_combo,
            l.every_day,
            l.error,
            l.save,
            l.cancel,
        ];
        rects.extend_from_slice(&l.days);
        rects
    }

    #[test]
    fn dialog_geometry_at_96_dpi() {
        let l = compute(96);
        assert_eq!((l.window.w, l.window.h), (DIALOG_WIDTH, DIALOG_HEIGHT));
        assert_eq!(l.shadow.right(), l.window.w);
        assert_eq!(l.shadow.bottom(), l.window.h);
    }

    #[test]
    fn dialog_controls_fit_inside_the_content() {
        for dpi in [96, 120, 144, 192] {
            let l = compute(dpi);
            for rect in child_rects(&l) {
                assert!(rect.x >= l.content.x, "left overflow at {dpi} dpi");
                assert!(rect.y >= l.content.y, "top overflow at {dpi} dpi");
                assert!(
                    rect.right() <= l.content.right(),
                    "right overflow at {dpi} dpi"
                );
                assert!(
                    rect.bottom() <= l.content.bottom(),
                    "bottom overflow at {dpi} dpi"
                );
            }
        }
    }

    #[test]
    fn dialog_rows_do_not_overlap() {
        for dpi in [96, 120, 144, 192] {
            let l = compute(dpi);
            let rows = [
                l.header,
                l.enable,
                l.start_label,
                l.end_label,
                l.target_label,
                l.restore_label,
                l.every_day,
                l.days[0],
                l.error,
                l.save,
            ];
            for (i, a) in rows.iter().enumerate() {
                for b in &rows[i + 1..] {
                    assert!(!a.overlaps(b), "rows overlap at {dpi} dpi");
                }
            }
            assert!(l.start_label.right() <= l.start_picker.x);
            assert!(l.end_label.right() <= l.end_picker.x);
            assert!(l.target_label.right() <= l.target_combo.x);
            assert!(l.restore_label.right() <= l.restore_combo.x);
        }
    }

    #[test]
    fn dialog_day_boxes_tile_the_row() {
        for dpi in [96, 120, 144, 192] {
            let l = compute(dpi);
            assert!(l.days[0].x >= l.content.x);
            assert!(l.days[6].right() <= l.content.right());
            for i in 1..7 {
                assert!(!l.days[i - 1].overlaps(&l.days[i]));
                assert!(l.days[i].x >= l.days[i - 1].right());
            }
        }
    }
}
