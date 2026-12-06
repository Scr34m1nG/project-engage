//! Event-Driven Power Events Listener (Win32 RegisterPowerSettingNotification)
//! Zero CPU Polling: Only awakens when Windows OS fires power events.

use crate::state::{PowerAction, ServiceState};
use engage_hal::traits::ChargeController;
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
static mut GLOBAL_CONTROLLER: Option<Arc<dyn ChargeController>> = None;

/// Locks the state to decide, releases it, then talks to hardware.
/// A slow WMI provider must not block the IPC thread or the window procedure.
unsafe fn apply_power_update(pct: u8, plugged_in: bool, charging: bool) {
    let action = {
        let Some(ref state) = GLOBAL_STATE else {
            return;
        };
        let Ok(mut s) = state.lock() else {
            return;
        };
        s.handle_power_update(pct, plugged_in, charging)
    };

    if let Some(ref controller) = GLOBAL_CONTROLLER {
        let (operation, result) = match action {
            Some(PowerAction::SetCharging(enabled)) => (
                "set_charging_enabled",
                controller.set_charging_enabled(enabled),
            ),
            Some(PowerAction::StartDrain) => (
                "start_drain_to_threshold",
                controller.start_drain_to_threshold(),
            ),
            Some(PowerAction::StopDrain) => (
                "stop_drain_to_threshold",
                controller.stop_drain_to_threshold(),
            ),
            None => return,
        };
        if let Err(e) = result {
            crate::log_hardware_error(operation, &e);
        }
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
    pub fn start(
        state: Arc<Mutex<ServiceState>>,
        controller: Arc<dyn ChargeController>,
    ) -> Result<HWND, String> {
        unsafe {
            GLOBAL_STATE = Some(state);
            GLOBAL_CONTROLLER = Some(controller);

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
            apply_power_update(pct, plugged, charging);

            println!(
                "[engage-service::power] Registered Win32 PowerSettingNotifications (HWND: {:?}). Initial state: {}% battery, plugged={}, charging={}",
                hwnd, pct, plugged, charging
            );

            Ok(hwnd)
        }
    }

    /// Run the Win32 event-driven message loop (Zero CPU polling)
    pub fn run_event_loop() {
        unsafe {
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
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
                // EC charge thresholds are often wiped on wake-up; re-apply immediately!
                println!("[engage-service::power] PBT_APMRESUMEAUTOMATIC received: Re-applying limit to hardware EC!");
                if let Some(ref state) = GLOBAL_STATE {
                    if let Some(ref controller) = GLOBAL_CONTROLLER {
                        // Read the target under the lock, then hit WMI without holding it.
                        // The drain is also reset: the calibration bit may not have
                        // survived sleep, so the next event re-evaluates from scratch.
                        let target = match state.lock() {
                            Ok(mut s) => {
                                s.drain_active = false;
                                s.config.active_limit
                            }
                            Err(_) => return LRESULT(1),
                        };
                        if let Err(e) = controller.apply_limit(target) {
                            crate::log_hardware_error("apply_limit", &e);
                        }
                        if let Err(e) = controller.stop_drain_to_threshold() {
                            crate::log_hardware_error("stop_drain_to_threshold", &e);
                        }
                    }
                }
            } else if event_type == PBT_POWERSETTINGCHANGE {
                let p_setting = lparam.0 as *const POWERBROADCAST_SETTING;
                if !p_setting.is_null() {
                    let setting = &*p_setting;
                    let (pct, plugged, charging) = query_power_status();

                    if setting.PowerSetting == GUID_ACDC_POWER_SOURCE {
                        println!("[engage-service::power] GUID_ACDC_POWER_SOURCE event: Plugged = {}", plugged);
                        apply_power_update(pct, plugged, charging);
                    } else if setting.PowerSetting == GUID_BATTERY_PERCENTAGE_REMAINING {
                        println!("[engage-service::power] GUID_BATTERY_PERCENTAGE_REMAINING event: Battery = {}%", pct);
                        apply_power_update(pct, plugged, charging);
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
