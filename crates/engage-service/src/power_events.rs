//! Event-Driven Power Events Listener (Win32 RegisterPowerSettingNotification)
//! Zero CPU Polling: Only awakens when Windows OS fires power events.
//!
//! The WndProc never talks to hardware: it records the observed power fields
//! under the state lock and hands convergence to the hardware executor.

use crate::hardware::HardwareExecutor;
use crate::schedule;
use crate::state::ServiceState;
use std::sync::{Arc, Mutex};
use windows::core::{w, GUID, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{
    GetSystemPowerStatus, RegisterPowerSettingNotification, HPOWERNOTIFY,
    POWERBROADCAST_SETTING, SYSTEM_POWER_STATUS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, KillTimer, PostMessageW,
    PostQuitMessage, RegisterClassW, SetTimer, TranslateMessage, MSG,
    REGISTER_NOTIFICATION_FLAGS, WINDOW_EX_STYLE, WM_APP, WM_DESTROY, WM_POWERBROADCAST,
    WM_TIMER, WNDCLASSW, WS_OVERLAPPED,
};

// Power setting GUIDs
pub const GUID_ACDC_POWER_SOURCE: GUID = GUID::from_u128(0x5d3e9a59_e9d5_4b00_a6bd_ff34ff516548);
pub const GUID_BATTERY_PERCENTAGE_REMAINING: GUID = GUID::from_u128(0xa7ad8041_b45a_4cae_87a3_eecbb468a9e1);

pub const PBT_APMRESUMEAUTOMATIC: u32 = 0x0012;
pub const PBT_POWERSETTINGCHANGE: u32 = 0x8013;
pub const DEVICE_NOTIFY_WINDOW_HANDLE: u32 = 0x00000000;

static mut GLOBAL_STATE: Option<Arc<Mutex<ServiceState>>> = None;
static mut GLOBAL_EXECUTOR: Option<HardwareExecutor> = None;
static mut GLOBAL_HWND: Option<HWND> = None;

/// Timer id of the one-shot schedule timer on the power-event window.
const SCHEDULE_TIMER_ID: usize = 42;

/// IPC asked the engine thread to re-run the schedule tick (SetSchedule,
/// service start). Timer ownership never leaves the engine thread.
pub const WM_APP_SCHEDULE_REARM: u32 = WM_APP + 20;

/// Records the observed power fields under the lock, then asks the executor
/// to converge hardware to the recorded config. Never blocks on WMI here.
unsafe fn request_power_reconcile(pct: u8, plugged_in: bool, charging: bool) {
    let Some(ref state) = GLOBAL_STATE else { return };
    if let Ok(mut s) = state.lock() {
        s.update_power_fields(pct, plugged_in, charging);
    } else {
        return;
    }
    if let Some(ref executor) = GLOBAL_EXECUTOR {
        let _ = executor.reconcile(None);
    }
}

/// Resume re-arms everything: the EC may have lost its threshold/calibration
/// over sleep, so the limit is marked dirty (forces a re-apply), the bypass
/// latch is dropped, and a running drain is cancelled for re-evaluation.
unsafe fn request_resume_reconcile(pct: u8, plugged_in: bool, charging: bool) {
    let Some(ref state) = GLOBAL_STATE else { return };
    if let Ok(mut s) = state.lock() {
        s.update_power_fields(pct, plugged_in, charging);
        s.limit_dirty = true;
        s.bypass_latch = false;
        if s.drain_active {
            s.drain_active = false;
            s.drain_stop_pending += 1;
        }
    } else {
        return;
    }
    // Schedule: recompute; a missed start/end applies exactly once.
    schedule_tick();
    if let Some(ref executor) = GLOBAL_EXECUTOR {
        let _ = executor.reconcile(None);
    }
}

/// One schedule tick: recompute the window from the clock, apply at most
/// one transition through config + `limit_dirty` + Reconcile (never direct
/// hardware, never WMI here), then re-arm the one-shot timer to the next
/// event. Runs only on the engine thread (WM_TIMER / WM_APP rearm / resume).
unsafe fn schedule_tick() {
    let Some(ref state) = GLOBAL_STATE else { return };
    let (weekday, minutes, unix) = schedule::now_local();
    let (applied, rearm) = {
        let Ok(mut s) = state.lock() else { return };
        let cfg = s.config.schedule;
        let covered = schedule::window_covers(weekday, minutes, &cfg);
        let decision = schedule::decide(
            &cfg,
            s.schedule_window_active,
            s.schedule_manual_override,
            s.config.one_shot_active,
            covered,
        );
        s.schedule_window_active = decision.window_active;
        s.schedule_manual_override = decision.manual_override;
        if let Some(limit) = decision.apply_limit {
            s.config.active_limit = limit;
            s.limit_dirty = true;
            let _ = s.save_config();
            s.record_event(format!("schedule applied {limit}%"));
        }
        // Re-arm to the next event. A due-now event was consumed by this
        // tick; arming to it again would fire every second for the rest of
        // the minute, so skip to the one after it.
        let next = schedule::next_event(weekday, minutes, &cfg);
        let rearm = match next {
            Some(n) if n.delta_minutes == 0 => {
                let (wd, mins) = if minutes == 1439 {
                    ((weekday + 1) % 7, 0u16)
                } else {
                    (weekday, minutes + 1)
                };
                schedule::next_event(wd, mins, &cfg)
            }
            other => other,
        };
        s.schedule_next_event_unix = rearm
            .map(|n| unix + n.delta_minutes * 60)
            .unwrap_or(0);
        (decision.apply_limit.is_some(), rearm.map(|n| n.delta_minutes * 60_000))
    };

    // One timer, always: kill first so unplug/replug/resume/rearm never
    // stack timers, then arm the one-shot delay.
    if let Some(hwnd) = GLOBAL_HWND {
        let _ = KillTimer(hwnd, SCHEDULE_TIMER_ID);
        if let Some(ms) = rearm {
            let _ = SetTimer(
                hwnd,
                SCHEDULE_TIMER_ID,
                ms.min(u32::MAX as u64) as u32,
                None,
            );
        }
    }

    if applied {
        if let Some(ref executor) = GLOBAL_EXECUTOR {
            let _ = executor.reconcile(None);
        }
    }
}

/// Engine-thread schedule tick, requested from the IPC thread by
/// SetSchedule. Posts the rearm message; the WndProc owns the timer.
pub fn request_schedule_tick() {
    unsafe {
        if let Some(hwnd) = GLOBAL_HWND {
            let _ = PostMessageW(hwnd, WM_APP_SCHEDULE_REARM, WPARAM(0), LPARAM(0));
        }
    }
}

/// Service start: recompute the window from the persisted config (a restart
/// inside a window applies the target once) and arm the timer. Called from
/// the engine thread before the message loop.
pub fn initial_schedule_tick() {
    unsafe { schedule_tick() };
}

/// Queries the current power status: (battery_percentage, is_plugged_in, is_charging)
pub fn query_power_status() -> (u8, bool, bool) {
    let mut status = SYSTEM_POWER_STATUS::default();
    unsafe {
        if GetSystemPowerStatus(&mut status).is_ok() {
            let pct = if status.BatteryLifePercent <= 100 {
                status.BatteryLifePercent
            } else {
                100
            };
            let plugged_in = status.ACLineStatus == 1;
            let charging = (status.BatteryFlag & 8) != 0;
            (pct, plugged_in, charging)
        } else {
            (100, true, false)
        }
    }
}

pub struct PowerEventListener;

impl PowerEventListener {
    pub fn start(state: Arc<Mutex<ServiceState>>, executor: HardwareExecutor) -> Result<HWND, String> {
        unsafe {
            GLOBAL_STATE = Some(state);
            GLOBAL_EXECUTOR = Some(executor);

            let instance = GetModuleHandleW(PCWSTR::null())
                .map_err(|e| format!("GetModuleHandleW failed: {e}"))?;

            let class_name = w!("EngagePowerEventClass");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(power_wnd_proc),
                hInstance: instance.into(),
                lpszClassName: class_name,
                ..Default::default()
            };

            let _ = RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class_name,
                w!("EngagePowerWindow"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                HWND::default(),
                None,
                instance,
                None,
            ).map_err(|e| format!("CreateWindowExW failed: {e}"))?;

            GLOBAL_HWND = Some(hwnd);

            let handle = HANDLE(hwnd.0 as _);
            let flags = REGISTER_NOTIFICATION_FLAGS(DEVICE_NOTIFY_WINDOW_HANDLE);

            let _notify_acdc: HPOWERNOTIFY = RegisterPowerSettingNotification(
                handle,
                &GUID_ACDC_POWER_SOURCE,
                flags,
            ).map_err(|e| format!("Failed to register ACDC notification: {e}"))?;

            let _notify_battery: HPOWERNOTIFY = RegisterPowerSettingNotification(
                handle,
                &GUID_BATTERY_PERCENTAGE_REMAINING,
                flags,
            ).map_err(|e| format!("Failed to register Battery notification: {e}"))?;

            // Initialize initial power state
            let (pct, plugged, charging) = query_power_status();
            request_power_reconcile(pct, plugged, charging);

            println!(
                "[engage-service::power] Registered Win32 PowerSettingNotifications (HWND: {:?}). Initial state: {}% battery, plugged={}, charging={}",
                hwnd, pct, plugged, charging
            );

            Ok(hwnd)
        }
    }

    /// Run the Win32 event-driven message loop (Zero CPU polling).
    /// The engine thread's message queue is created before SCM registration,
    /// so a posted WM_QUIT reliably ends the loop; the stop flag is a
    /// belt-and-braces check for a stop that arrived before this call blocked.
    pub fn run_event_loop() {
        use std::sync::atomic::Ordering;
        unsafe {
            let mut msg = MSG::default();
            loop {
                if crate::ENGINE_STOP_REQUESTED.load(Ordering::SeqCst) {
                    break;
                }
                if !GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

unsafe extern "system" fn power_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_POWERBROADCAST => {
            let event_type = wparam.0 as u32;
            if event_type == PBT_APMRESUMEAUTOMATIC {
                // Rule FR-3: Laptop just resumed from Sleep / Hibernate / Modern Standby
                // EC charge thresholds are often wiped on wake-up; re-apply through the
                // hardware executor, never a direct controller call here.
                println!("[engage-service::power] PBT_APMRESUMEAUTOMATIC received: Re-applying limit via hardware executor");
                let (pct, plugged, charging) = query_power_status();
                request_resume_reconcile(pct, plugged, charging);
            } else if event_type == PBT_POWERSETTINGCHANGE {
                let p_setting = lparam.0 as *const POWERBROADCAST_SETTING;
                if !p_setting.is_null() {
                    let setting = &*p_setting;
                    let (pct, plugged, charging) = query_power_status();

                    if setting.PowerSetting == GUID_ACDC_POWER_SOURCE {
                        println!("[engage-service::power] GUID_ACDC_POWER_SOURCE event: Plugged = {}", plugged);
                        request_power_reconcile(pct, plugged, charging);
                    } else if setting.PowerSetting == GUID_BATTERY_PERCENTAGE_REMAINING {
                        println!("[engage-service::power] GUID_BATTERY_PERCENTAGE_REMAINING event: Battery = {}%", pct);
                        request_power_reconcile(pct, plugged, charging);
                    }
                }
            }
            LRESULT(1)
        }
        WM_TIMER => {
            // The one-shot schedule timer fired; the tick recomputes from
            // the clock and re-arms. No WMI, no hardware here.
            if wparam.0 as usize == SCHEDULE_TIMER_ID {
                unsafe { schedule_tick() };
            }
            LRESULT(0)
        }
        msg if msg == WM_APP_SCHEDULE_REARM => {
            // SetSchedule / service start asked for a tick on this thread.
            unsafe { schedule_tick() };
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
