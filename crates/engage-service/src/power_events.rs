//! Event-Driven Power Events Listener (Win32 RegisterPowerSettingNotification)
//! Zero CPU Polling: Only awakens when Windows OS fires power events.
//!
//! The WndProc never talks to hardware: it records the observed power fields
//! under the state lock and hands convergence to the hardware executor.

use crate::hardware::HardwareExecutor;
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
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW,
    PostQuitMessage, RegisterClassW, TranslateMessage, MSG,
    REGISTER_NOTIFICATION_FLAGS, WINDOW_EX_STYLE, WM_DESTROY,
    WM_POWERBROADCAST, WNDCLASSW, WS_OVERLAPPED,
};

// Power setting GUIDs
pub const GUID_ACDC_POWER_SOURCE: GUID = GUID::from_u128(0x5d3e9a59_e9d5_4b00_a6bd_ff34ff516548);
pub const GUID_BATTERY_PERCENTAGE_REMAINING: GUID = GUID::from_u128(0xa7ad8041_b45a_4cae_87a3_eecbb468a9e1);

pub const PBT_APMRESUMEAUTOMATIC: u32 = 0x0012;
pub const PBT_POWERSETTINGCHANGE: u32 = 0x8013;
pub const DEVICE_NOTIFY_WINDOW_HANDLE: u32 = 0x00000000;

static mut GLOBAL_STATE: Option<Arc<Mutex<ServiceState>>> = None;
static mut GLOBAL_EXECUTOR: Option<HardwareExecutor> = None;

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
    if let Some(ref executor) = GLOBAL_EXECUTOR {
        let _ = executor.reconcile(None);
    }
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
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
