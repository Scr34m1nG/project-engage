//! Named Pipe IPC Server (\\.\pipe\ProjectEngageIPC)
//! Serves requests from engage-ui (Session 1) to engage-service (Session 0)

use crate::diagnostics;
use crate::hardware::HardwareExecutor;
use crate::health::HealthCache;
use crate::power_events::query_power_status;
use crate::schedule;
use crate::state::{ServiceState, is_valid_limit_for, limit_error_message};
use engage_ipc::{
    BatteryTelemetry, IpcRequest, IpcResponse, PIPE_NAME, ScheduleConfig, ScheduleStatus,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, HLOCAL, LocalFree,
    INVALID_HANDLE_VALUE,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};

/// Pipe DACL. SYSTEM and Administrators keep read/write; Interactive Users
/// (the non-elevated tray UI) get read/write so the UI never needs UAC.
/// The IPC protocol is a closed enum with no arbitrary command execution.
const PIPE_SECURITY_DESCRIPTOR_SDDL: &str =
    r"D:(A;;GRGW;;;SY)(A;;GRGW;;;BA)(A;;GRGW;;;IU)";

/// How long an IPC thread waits for the executor to confirm a hardware apply.
const HARDWARE_WAIT: Duration = Duration::from_secs(2);

/// A failed `ConnectNamedPipe` that still leaves a client attached to the
/// instance: 535 is the create/connect race, 232 is connect-then-close.
fn connect_error_is_connected(code: u32) -> bool {
    code == ERROR_PIPE_CONNECTED.0 || code == ERROR_NO_DATA.0
}

/// Maps a BatteryStatus sample to the IPC payload. Legacy `rate_mw` stays the
/// net (missing rate counts as 0 for the net only); the optional fields keep
/// `None` distinct from a reported `Some(0)`.
fn telemetry_sample(
    charge_mw: Option<u32>,
    discharge_mw: Option<u32>,
    voltage_mv: u32,
) -> BatteryTelemetry {
    BatteryTelemetry {
        rate_mw: charge_mw.unwrap_or(0) as i32 - discharge_mw.unwrap_or(0) as i32,
        voltage_mv,
        charge_mw,
        discharge_mw,
    }
}

/// FR-T3.4: claim `Telemetry OK` only when a sample was obtained; otherwise
/// keep `telemetry: None` and state why in the message.
fn telemetry_reply(
    result: Result<(Option<u32>, Option<u32>, u32), String>,
) -> (Option<BatteryTelemetry>, String) {
    match result {
        Ok((charge_mw, discharge_mw, voltage_mv)) => (
            Some(telemetry_sample(charge_mw, discharge_mw, voltage_mv)),
            "Telemetry OK".to_string(),
        ),
        Err(e) => (None, format!("Telemetry unavailable: {e}")),
    }
}

fn query_telemetry() -> Result<(Option<u32>, Option<u32>, u32), String> {
    engage_hal::wmi_utils::WmiConnection::connect_root_wmi()
        .and_then(|c| c.query_battery_status())
}

pub struct IpcServer {
    running: Arc<AtomicBool>,
}

/// HANDLE is a raw pointer and therefore not Send; this wrapper hands one pipe
/// handle to the single thread that owns it for the life of the connection.
struct PipeHandle(usize);

impl PipeHandle {
    fn raw(self) -> HANDLE {
        HANDLE(self.0 as *mut std::ffi::c_void)
    }
}

unsafe impl Send for PipeHandle {}

impl IpcServer {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Spawns the IPC server thread
    pub fn start(
        &self,
        state: Arc<Mutex<ServiceState>>,
        executor: HardwareExecutor,
        health: Arc<HealthCache>,
    ) {
        let running = self.running.clone();
        running.store(true, Ordering::SeqCst);

        thread::spawn(move || {
            println!("[engage-service::ipc] Named Pipe Server listening on {}", PIPE_NAME);

            // UI-side clients run as the invoking user (non-elevated), so the DACL
            // must grant Interactive Users read/write in addition to SYSTEM and
            // Administrators.
            let mut p_sd = PSECURITY_DESCRIPTOR::default();
            let mut sa_opt = None;
            let sddl_wide: Vec<u16> = PIPE_SECURITY_DESCRIPTOR_SDDL
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            unsafe {
                if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    PCWSTR(sddl_wide.as_ptr()),
                    SDDL_REVISION_1,
                    &mut p_sd,
                    None,
                ).is_ok() && !p_sd.0.is_null() {
                    sa_opt = Some(SECURITY_ATTRIBUTES {
                        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                        lpSecurityDescriptor: p_sd.0,
                        bInheritHandle: false.into(),
                    });
                }
            }

            while running.load(Ordering::Relaxed) {
                let pipe_name_w: Vec<u16> = PIPE_NAME.encode_utf16().chain(std::iter::once(0)).collect();

                unsafe {
                    let p_sa = match sa_opt.as_ref() {
                        Some(sa) => Some(sa as *const SECURITY_ATTRIBUTES),
                        None => None,
                    };

                    let pipe = CreateNamedPipeW(
                        PCWSTR(pipe_name_w.as_ptr()),
                        PIPE_ACCESS_DUPLEX,
                        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                        PIPE_UNLIMITED_INSTANCES,
                        4096,
                        4096,
                        0,
                        p_sa,
                    );

                    if pipe == INVALID_HANDLE_VALUE {
                        eprintln!("[engage-service::ipc] CreateNamedPipeW failed");
                        thread::sleep(std::time::Duration::from_millis(500));
                        continue;
                    }

                    // Wait for client to connect
                    let connected = ConnectNamedPipe(pipe, None);
                    if connected.is_err() {
                        // ConnectNamedPipe can "fail" with ERROR_PIPE_CONNECTED (535) when the client connected between CreateNamedPipeW and this call — that race is a success.
                        let code = GetLastError();
                        if !connect_error_is_connected(code.0) {
                            let _ = CloseHandle(pipe);
                            continue;
                        }
                    }

                    // One thread per connection: a client that connects and never writes
                    // must not stall the accept loop.
                    let client = PipeHandle(pipe.0 as usize);
                    let client_state = state.clone();
                    let client_executor = executor.clone();
                    let client_health = health.clone();
                    thread::spawn(move || {
                        // Bind the whole wrapper; `client.0` alone would capture the
                        // raw pointer, which is not Send.
                        let pipe = client.raw();
                        Self::handle_client(pipe, &client_state, &client_executor, &client_health);
                        let _ = DisconnectNamedPipe(pipe);
                        let _ = CloseHandle(pipe);
                    });
                }
            }

            unsafe {
                if !p_sd.0.is_null() {
                    let _ = LocalFree(HLOCAL(p_sd.0));
                }
            }
        });
    }

    fn handle_client(
        pipe: HANDLE,
        state: &Arc<Mutex<ServiceState>>,
        executor: &HardwareExecutor,
        health: &HealthCache,
    ) {
        unsafe {
            let mut buffer = [0u8; 4096];
            let mut bytes_read = 0u32;

            if ReadFile(pipe, Some(&mut buffer), Some(&mut bytes_read), None).is_ok() && bytes_read > 0 {
                let req_str = String::from_utf8_lossy(&buffer[..bytes_read as usize]);
                let response = Self::dispatch_request(&req_str, state, executor, health);

                if let Ok(json_out) = response.to_json_line() {
                    let bytes = json_out.as_bytes();
                    let mut bytes_written = 0u32;
                    let _ = WriteFile(pipe, Some(bytes), Some(&mut bytes_written), None);
                }
            }
        }
    }

    fn dispatch_request(
        req_str: &str,
        state: &Arc<Mutex<ServiceState>>,
        executor: &HardwareExecutor,
        health: &HealthCache,
    ) -> IpcResponse {
        let req = match IpcRequest::from_json_line(req_str) {
            Ok(r) => r,
            Err(e) => return IpcResponse::error(format!("Invalid IPC JSON: {e}")),
        };

        match req {
            IpcRequest::GetStatus => {
                let s = match state.lock() {
                    Ok(guard) => guard,
                    Err(e) => return IpcResponse::error(format!("State mutex poisoned: {e}")),
                };
                let (pct, plugged, charging) = query_power_status();
                Self::respond(&s, pct, plugged, charging, None, true, "Status OK".to_string(), health)
            }
            IpcRequest::GetTelemetry => {
                // Read WMI before taking the state lock: a stalled provider must not block SetLimit or power events.
                let (telemetry, message) = telemetry_reply(query_telemetry());
                let s = match state.lock() {
                    Ok(guard) => guard,
                    Err(e) => return IpcResponse::error(format!("State mutex poisoned: {e}")),
                };
                let (pct, plugged, charging) = query_power_status();
                Self::respond(
                    &s, pct, plugged, charging, telemetry, true, message, health,
                )
            }
            IpcRequest::GetHealth => {
                // Wake the worker on demand; the response itself only reads
                // the cache, so a hung WMI provider can never block IPC.
                health.request_refresh();
                let s = match state.lock() {
                    Ok(guard) => guard,
                    Err(e) => return IpcResponse::error(format!("State mutex poisoned: {e}")),
                };
                let (pct, plugged, charging) = query_power_status();
                Self::respond(&s, pct, plugged, charging, None, true, "Health OK".to_string(), health)
            }
            IpcRequest::GetDiagnostics => Self::build_diagnostics(state, health),
            IpcRequest::SetLimit { percent } => {
                Self::change_limit(state, executor, percent, health)
            }
            IpcRequest::SetOneShotFull { enabled } => {
                Self::change_one_shot(state, executor, enabled, health)
            }
            IpcRequest::SetSchedule { config } => Self::change_schedule(state, config, health),
            IpcRequest::SetExperimentalVendors { enabled } => {
                Self::change_experimental_vendors(state, enabled, health)
            }
        }
    }

    /// Validates, persists, and re-arms the daily schedule. The window
    /// transition itself runs on the engine thread (WM_APP rearm -> tick);
    /// any limit write goes through the executor, never direct hardware.
    fn change_schedule(
        state: &Arc<Mutex<ServiceState>>,
        config: ScheduleConfig,
        health: &HealthCache,
    ) -> IpcResponse {
        let rejection = {
            if let Err(e) = schedule::validate(&config) {
                let s = match state.lock() {
                    Ok(guard) => guard,
                    Err(e) => return IpcResponse::error(format!("State mutex poisoned: {e}")),
                };
                let (pct, plugged, charging) = query_power_status();
                Some(Self::respond(
                    &s, pct, plugged, charging, None, false,
                    format!("Invalid schedule: {e}"),
                    health,
                ))
            } else {
                None
            }
        };
        if let Some(resp) = rejection {
            return resp;
        }

        let (success, message) = {
            let mut s = match state.lock() {
                Ok(guard) => guard,
                Err(e) => return IpcResponse::error(format!("State mutex poisoned: {e}")),
            };
            s.config.schedule = config;
            // Fresh window state: the tick recomputes from the clock and
            // applies the target immediately if we are inside the window.
            s.schedule_window_active = false;
            s.schedule_manual_override = false;
            let (weekday, minutes, unix) = schedule::now_local();
            s.schedule_next_event_unix = schedule::next_event_unix(
                weekday,
                minutes,
                unix,
                &config,
                s.schedule_manual_override,
            )
            .unwrap_or(0);
            s.record_event("schedule updated".to_string());
            match s.save_config() {
                Ok(()) => (true, "Schedule saved".to_string()),
                Err(e) => (false, format!("Failed to save schedule: {e}")),
            }
        };

        // Re-arm the timer and run the tick on the engine thread.
        crate::power_events::request_schedule_tick();

        let s = match state.lock() {
            Ok(guard) => guard,
            Err(e) => return IpcResponse::error(format!("State mutex poisoned: {e}")),
        };
        let (pct, plugged, charging) = query_power_status();
        Self::respond(&s, pct, plugged, charging, None, success, message, health)
    }

    /// Diagnostics snapshot. Everything is copied out under the state lock,
    /// the lock is released, and only then is the service log read or the OS
    /// description queried: a slow disk or WMI provider must never block
    /// hardware control.
    fn build_diagnostics(
        state: &Arc<Mutex<ServiceState>>,
        health: &HealthCache,
    ) -> IpcResponse {
        let (vendor, model, capability, config, events, last_error, last_apply_unix, cached_health, caps) = {
            let s = match state.lock() {
                Ok(guard) => guard,
                Err(e) => return IpcResponse::error(format!("State mutex poisoned: {e}")),
            };
            (
                s.controller.vendor_name().to_string(),
                s.controller.model_name().to_string(),
                s.controller.capability_tier().to_string(),
                s.config.clone(),
                s.events.iter().cloned().collect::<Vec<String>>(),
                s.last_error.clone(),
                s.last_apply_unix,
                health.cached(),
                Self::capability_fields(&s),
            )
        };
        let telemetry = query_telemetry()
            .ok()
            .map(|(charge_mw, discharge_mw, voltage_mv)| {
                telemetry_sample(charge_mw, discharge_mw, voltage_mv)
            });
        let service_log = diagnostics::last_log_lines_at(
            &diagnostics::service_log_path(),
            diagnostics::SERVICE_LOG_LINES,
        );
        let snapshot = diagnostics::build_snapshot(
            &diagnostics::os_description(),
            &vendor,
            &model,
            &capability,
            &config,
            events,
            service_log,
            telemetry,
        );
        let (pct, plugged, charging) = query_power_status();
        IpcResponse {
            success: true,
            vendor,
            model,
            capability,
            active_limit: config.active_limit,
            previous_limit: config.previous_limit,
            one_shot_active: config.one_shot_active,
            battery_percent: pct,
            is_plugged_in: plugged,
            is_charging: charging,
            telemetry: None,
            message: "Diagnostics OK".to_string(),
            service_version: env!("CARGO_PKG_VERSION").to_string(),
            last_error,
            last_apply_unix,
            health: cached_health,
            diagnostics: Some(snapshot),
            schedule: None,
            supports_custom_limit: caps.0,
            min_limit: caps.1,
            max_limit: caps.2,
            step: caps.3,
            requested_limit: caps.4,
            effective_limit: caps.5,
            hardware_limit: caps.6,
            experimental_vendors: config.experimental_vendors,
        }
    }

    /// Records the limit in config under the lock, then waits (bounded) for
    /// the executor to apply it with no lock held.
    fn change_limit(
        state: &Arc<Mutex<ServiceState>>,
        executor: &HardwareExecutor,
        percent: u8,
        health: &HealthCache,
    ) -> IpcResponse {
        let rejection = {
            let mut s = match state.lock() {
                Ok(guard) => guard,
                Err(e) => return IpcResponse::error(format!("State mutex poisoned: {e}")),
            };
            let (pct, plugged, charging) = query_power_status();
            if !is_valid_limit_for(s.controller.as_ref(), percent) {
                Some(Self::respond(
                    &s, pct, plugged, charging, None, false,
                    limit_error_message(s.controller.as_ref(), percent),
                    health,
                ))
            } else {
                s.set_limit_config(percent).err().map(|e| {
                    Self::respond(
                        &s, pct, plugged, charging, None, false,
                        format!("Failed to set limit: {e}"),
                        health,
                    )
                })
            }
        };
        if let Some(resp) = rejection {
            return resp;
        }

        // A manual limit may have cancelled a live window (state.rs already
        // corrected the next-event epoch). Re-arm the one-shot timer to it
        // now — idempotent tick — instead of letting the cancelled window's
        // dead End timer keep counting down (M9f6).
        {
            let s = match state.lock() {
                Ok(guard) => guard,
                Err(e) => return IpcResponse::error(format!("State mutex poisoned: {e}")),
            };
            if s.config.schedule.enabled {
                crate::power_events::request_schedule_tick();
            }
        }

        let outcome = Self::await_reconcile(executor);
        let s = match state.lock() {
            Ok(guard) => guard,
            Err(e) => return IpcResponse::error(format!("State mutex poisoned: {e}")),
        };
        let (pct, plugged, charging) = query_power_status();
        match outcome {
            Some(Ok(())) => Self::respond(
                &s, pct, plugged, charging, None, true,
                format!("Successfully set limit to {percent}%"),
                health,
            ),
            Some(Err(e)) => Self::respond(
                &s, pct, plugged, charging, None, false,
                format!("Hardware rejected limit {percent}%: {e}"),
                health,
            ),
            None => Self::respond(
                &s, pct, plugged, charging, None, false,
                format!("Hardware apply timed out for limit {percent}%; the next power event retries"),
                health,
            ),
        }
    }

    fn change_one_shot(
        state: &Arc<Mutex<ServiceState>>,
        executor: &HardwareExecutor,
        enabled: bool,
        health: &HealthCache,
    ) -> IpcResponse {
        let ok_message = if enabled {
            "One-Shot 100% enabled"
        } else {
            "One-Shot 100% disabled"
        };
        let rejection = {
            let mut s = match state.lock() {
                Ok(guard) => guard,
                Err(e) => return IpcResponse::error(format!("State mutex poisoned: {e}")),
            };
            let (pct, plugged, charging) = query_power_status();
            s.set_one_shot_config(enabled).err().map(|e| {
                Self::respond(
                    &s, pct, plugged, charging, None, false,
                    format!("Failed to set One-Shot: {e}"),
                    health,
                )
            })
        };
        if let Some(resp) = rejection {
            return resp;
        }

        let outcome = Self::await_reconcile(executor);
        let s = match state.lock() {
            Ok(guard) => guard,
            Err(e) => return IpcResponse::error(format!("State mutex poisoned: {e}")),
        };
        let (pct, plugged, charging) = query_power_status();
        match outcome {
            Some(Ok(())) => Self::respond(
                &s, pct, plugged, charging, None, true, ok_message.to_string(), health,
            ),
            Some(Err(e)) => Self::respond(
                &s, pct, plugged, charging, None, false,
                format!("Failed to set One-Shot: {e}"),
                health,
            ),
            None => Self::respond(
                &s, pct, plugged, charging, None, false,
                "Hardware apply timed out for one-shot; the next power event retries".to_string(),
                health,
            ),
        }
    }

    /// Q-10 runtime toggle of the experimental vendor gate. Persists through
    /// the existing atomic config save path. Deliberately does NOT re-detect
    /// or swap the controller: the executor owns the controller handle (the
    /// TLA+-modeled protocol), so the flag takes effect on the next restart.
    fn change_experimental_vendors(
        state: &Arc<Mutex<ServiceState>>,
        enabled: bool,
        health: &HealthCache,
    ) -> IpcResponse {
        let (success, message) = {
            let mut s = match state.lock() {
                Ok(guard) => guard,
                Err(e) => return IpcResponse::error(format!("State mutex poisoned: {e}")),
            };
            s.config.experimental_vendors = enabled;
            s.record_event(if enabled {
                "experimental vendors enabled".to_string()
            } else {
                "experimental vendors disabled".to_string()
            });
            match s.save_config() {
                Ok(()) => (
                    true,
                    if enabled {
                        "EXPERIMENTAL VENDORS: ON — SERVICE RESTART REQUIRED".to_string()
                    } else {
                        "EXPERIMENTAL VENDORS: OFF — SERVICE RESTART REQUIRED".to_string()
                    },
                ),
                Err(e) => (false, format!("Failed to save config: {e}")),
            }
        };

        let s = match state.lock() {
            Ok(guard) => guard,
            Err(e) => return IpcResponse::error(format!("State mutex poisoned: {e}")),
        };
        let (pct, plugged, charging) = query_power_status();
        Self::respond(&s, pct, plugged, charging, None, success, message, health)
    }

    /// Hands the request to the hardware executor and waits at most
    /// HARDWARE_WAIT. The state lock is not held during any of this.
    /// `None` means the apply did not confirm within the bound.
    fn await_reconcile(executor: &HardwareExecutor) -> Option<Result<(), String>> {
        let (tx, rx) = mpsc::sync_channel(1);
        if let Err(e) = executor.reconcile(Some(tx)) {
            return Some(Err(format!("Hardware executor unavailable: {e}")));
        }
        rx.recv_timeout(HARDWARE_WAIT).ok()
    }

    /// The FR-4 capability block for a state snapshot: controller capability
    /// plus requested/effective limits and the firmware read-back.
    fn capability_fields(s: &ServiceState) -> (bool, u8, u8, u8, u8, u8, Option<u8>) {
        let requested = s.config.active_limit;
        (
            s.controller.supports_custom_limit(),
            s.controller.min_limit(),
            s.controller.max_limit(),
            s.controller.step(),
            requested,
            s.controller.effective_limit_for(requested),
            s.controller.read_limit(),
        )
    }

    /// Single place that builds a reply, so every field reports real service state.
    fn respond(
        s: &ServiceState,
        pct: u8,
        plugged: bool,
        charging: bool,
        telemetry: Option<BatteryTelemetry>,
        success: bool,
        message: String,
        health: &HealthCache,
    ) -> IpcResponse {
        let caps = Self::capability_fields(s);
        IpcResponse {
            success,
            vendor: s.controller.vendor_name().to_string(),
            model: s.controller.model_name().to_string(),
            capability: s.controller.capability_tier().to_string(),
            active_limit: s.config.active_limit,
            previous_limit: s.config.previous_limit,
            one_shot_active: s.config.one_shot_active,
            battery_percent: pct,
            is_plugged_in: plugged,
            is_charging: charging,
            telemetry,
            message,
            service_version: env!("CARGO_PKG_VERSION").to_string(),
            last_error: s.last_error.clone(),
            last_apply_unix: s.last_apply_unix,
            health: health.cached(),
            diagnostics: None,
            schedule: Some(ScheduleStatus {
                enabled: s.config.schedule.enabled,
                active: s.schedule_window_active,
                target_limit: s.config.schedule.target_limit,
                next_event_unix: s.schedule_next_event_unix,
                config: s.config.schedule,
            }),
            supports_custom_limit: caps.0,
            min_limit: caps.1,
            max_limit: caps.2,
            step: caps.3,
            requested_limit: caps.4,
            effective_limit: caps.5,
            hardware_limit: caps.6,
            experimental_vendors: s.config.experimental_vendors,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PIPE_SECURITY_DESCRIPTOR_SDDL;
    use crate::state::ServiceState;
    use engage_ipc::AppConfig;
    use std::collections::VecDeque;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    #[test]
    fn pipe_sddl_grants_interactive_users_read_write() {
        assert_eq!(
            PIPE_SECURITY_DESCRIPTOR_SDDL,
            r"D:(A;;GRGW;;;SY)(A;;GRGW;;;BA)(A;;GRGW;;;IU)"
        );
    }

    #[test]
    fn connect_error_is_connected_accepts_only_the_pipe_race_codes() {
        assert!(super::connect_error_is_connected(535)); // ERROR_PIPE_CONNECTED
        assert!(super::connect_error_is_connected(232)); // ERROR_NO_DATA
        assert!(!super::connect_error_is_connected(5)); // ERROR_ACCESS_DENIED
        assert!(!super::connect_error_is_connected(0)); // ERROR_SUCCESS
        assert!(!super::connect_error_is_connected(109)); // ERROR_BROKEN_PIPE
        assert!(!super::connect_error_is_connected(87)); // ERROR_INVALID_PARAMETER
    }

    #[test]
    fn respond_carries_the_saved_schedule_config() {
        use crate::health::HealthCache;
        use crate::state::ServiceState;
        use engage_hal::traits::ChargeController;
        use engage_hal::vendors::acer::AcerController;
        use engage_ipc::{AppConfig, ScheduleConfig};
        use std::collections::VecDeque;
        use std::path::PathBuf;
        use std::sync::Arc;

        let schedule = ScheduleConfig {
            enabled: true,
            start_minutes: 1350, // 22:30
            end_minutes: 375,    // 06:15
            target_limit: 90,
            restore_limit: 70,
            days_mask: 0x09, // Monday + Thursday
        };
        let controller: Arc<dyn ChargeController> = Arc::new(AcerController::new("Nitro AN515-45"));
        let state = ServiceState {
            controller,
            config: AppConfig { schedule, ..Default::default() },
            config_path: PathBuf::new(),
            last_battery_pct: 0,
            is_plugged_in: false,
            is_charging: false,
            prev_plugged_in: false,
            bypass_latch: false,
            drain_active: false,
            drain_stop_pending: 0,
            limit_dirty: false,
            last_error: None,
            last_apply_unix: 0,
            events: VecDeque::new(),
            schedule_window_active: true,
            schedule_manual_override: false,
            schedule_next_event_unix: 1_800_000_000,
        };

        let resp = super::IpcServer::respond(
            &state,
            78,
            true,
            false,
            None,
            true,
            "Status OK".to_string(),
            &HealthCache::empty_for_tests(),
        );

        let status = resp.schedule.expect("status carries the schedule");
        assert!(status.enabled);
        assert!(status.active);
        assert_eq!(status.target_limit, 90);
        assert_eq!(status.next_event_unix, 1_800_000_000);
        assert_eq!(status.config, schedule);
    }

    #[test]
    fn respond_fills_the_custom_threshold_capability_fields() {
        use crate::health::HealthCache;
        use crate::state::ServiceState;
        use engage_hal::traits::ChargeController;
        use engage_hal::vendors::{acer::AcerController, asus::AsusController};
        use engage_ipc::AppConfig;
        use std::collections::VecDeque;
        use std::path::PathBuf;
        use std::sync::Arc;

        fn literal(controller: Arc<dyn ChargeController>, config: AppConfig) -> ServiceState {
            ServiceState {
                controller,
                config,
                config_path: PathBuf::new(),
                last_battery_pct: 0,
                is_plugged_in: false,
                is_charging: false,
                prev_plugged_in: false,
                bypass_latch: false,
                drain_active: false,
                drain_stop_pending: 0,
                limit_dirty: false,
                last_error: None,
                last_apply_unix: 0,
                events: VecDeque::new(),
                schedule_window_active: false,
                schedule_manual_override: false,
                schedule_next_event_unix: 0,
            }
        }

        let health = HealthCache::empty_for_tests();

        // ASUS: custom-capable, 50..=100 step 5.
        let state = literal(
            Arc::new(AsusController::new("ROG Zephyrus G14")),
            AppConfig::default(),
        );
        let resp = super::IpcServer::respond(
            &state, 78, true, false, None, true, "Status OK".to_string(), &health,
        );
        assert!(resp.supports_custom_limit);
        assert_eq!((resp.min_limit, resp.max_limit, resp.step), (50, 100, 5));
        assert_eq!(resp.requested_limit, 80);
        assert_eq!(resp.effective_limit, 80);
        assert_eq!(resp.hardware_limit, None, "no speculative read-back");
        assert_eq!(resp.active_limit, 80, "compat field stays the requested limit");

        // A custom 55 passes through as the effective limit, no read-back claim.
        let mut custom = AppConfig::default();
        custom.active_limit = 55;
        let state = literal(Arc::new(AsusController::new("ROG")), custom);
        let resp = super::IpcServer::respond(
            &state, 78, true, false, None, true, "Status OK".to_string(), &health,
        );
        assert_eq!(resp.requested_limit, 55);
        assert_eq!(resp.effective_limit, 55);
        assert_eq!(resp.hardware_limit, None);

        // Acer: fixed toggle, no custom, effective capped at 80 below 100.
        let state = literal(
            Arc::new(AcerController::new("Nitro AN515-45")),
            AppConfig::default(),
        );
        let resp = super::IpcServer::respond(
            &state, 78, true, false, None, true, "Status OK".to_string(), &health,
        );
        assert!(!resp.supports_custom_limit);
        assert_eq!((resp.min_limit, resp.max_limit, resp.step), (70, 90, 10));
        assert_eq!(resp.effective_limit, 80);
    }

    fn unique_test_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir()
            .join(format!("engage-m9c-{}-{}-{}", std::process::id(), n, tag));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// ServiceState with a pinned temp config path and a Mock controller.
    fn test_state(config: AppConfig, path: PathBuf) -> Arc<Mutex<ServiceState>> {
        Arc::new(Mutex::new(ServiceState {
            controller: Arc::new(engage_hal::vendors::MockController::default()),
            config,
            config_path: path,
            last_battery_pct: 0,
            is_plugged_in: false,
            is_charging: false,
            prev_plugged_in: false,
            bypass_latch: false,
            drain_active: false,
            drain_stop_pending: 0,
            limit_dirty: false,
            last_error: None,
            last_apply_unix: 0,
            events: VecDeque::new(),
            schedule_window_active: false,
            schedule_manual_override: false,
            schedule_next_event_unix: 0,
        }))
    }

    #[test]
    fn set_experimental_vendors_toggles_persists_and_requires_restart() {
        use crate::hardware::HardwareExecutor;
        use crate::health::HealthCache;
        use engage_ipc::IpcRequest;

        let dir = unique_test_dir("experimental-toggle");
        let path = dir.join("config.json");
        let state = test_state(AppConfig::default(), path.clone());
        // The executor owns the controller handle; the toggle must not touch it.
        let executor = HardwareExecutor::spawn(
            state.clone(),
            Arc::new(engage_hal::vendors::MockController::default()),
        );
        let health = HealthCache::empty_for_tests();

        // ON through the real dispatch (covers the serde command shape).
        let req = IpcRequest::SetExperimentalVendors { enabled: true }
            .to_json_line()
            .unwrap();
        let resp = super::IpcServer::dispatch_request(&req, &state, &executor, &health);
        assert!(resp.success, "ON reply must succeed: {}", resp.message);
        assert_eq!(
            resp.message, "EXPERIMENTAL VENDORS: ON — SERVICE RESTART REQUIRED"
        );
        assert!(resp.experimental_vendors);

        // Persisted through the atomic save path.
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(
            on_disk.contains("\"experimental_vendors\": true"),
            "config on disk: {on_disk}"
        );
        assert!(state.lock().unwrap().config.experimental_vendors);

        // The controller was NOT swapped or re-detected at runtime.
        assert_eq!(
            state.lock().unwrap().controller.vendor_name(),
            "Mock/Simulator"
        );

        // OFF round trip.
        let req = IpcRequest::SetExperimentalVendors { enabled: false }
            .to_json_line()
            .unwrap();
        let resp = super::IpcServer::dispatch_request(&req, &state, &executor, &health);
        assert!(resp.success, "OFF reply must succeed: {}", resp.message);
        assert_eq!(
            resp.message, "EXPERIMENTAL VENDORS: OFF — SERVICE RESTART REQUIRED"
        );
        assert!(!resp.experimental_vendors);
        assert!(!state.lock().unwrap().config.experimental_vendors);
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(on_disk.contains("\"experimental_vendors\": false"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn respond_carries_the_experimental_vendors_flag_from_config() {
        use crate::health::HealthCache;

        let mut config = AppConfig::default();
        config.experimental_vendors = true;
        let state = test_state(config, PathBuf::new());
        let health = HealthCache::empty_for_tests();

        let resp = super::IpcServer::respond(
            &state.lock().unwrap(),
            78,
            true,
            false,
            None,
            true,
            "Status OK".to_string(),
            &health,
        );
        assert!(resp.experimental_vendors);

        // And the disabled default on a fresh config.
        let state = test_state(AppConfig::default(), PathBuf::new());
        let resp = super::IpcServer::respond(
            &state.lock().unwrap(),
            78,
            true,
            false,
            None,
            true,
            "Status OK".to_string(),
            &health,
        );
        assert!(!resp.experimental_vendors);
    }

    #[test]
    fn diagnostics_reports_the_experimental_vendors_flag() {
        use crate::health::HealthCache;

        let mut config = AppConfig::default();
        config.experimental_vendors = true;
        let state = test_state(config, PathBuf::new());
        let health = HealthCache::empty_for_tests();

        let resp = super::IpcServer::build_diagnostics(&state, &health);
        assert!(resp.success);
        assert!(resp.experimental_vendors);
        // The serialized config inside the snapshot carries the flag too.
        let snapshot = resp.diagnostics.expect("diagnostics snapshot");
        assert!(
            snapshot.config_json.contains("\"experimental_vendors\":true"),
            "config_json: {}",
            snapshot.config_json
        );
    }

    #[test]
    fn telemetry_sample_maps_optional_rates_and_keeps_missing_distinct_from_zero() {
        use super::telemetry_sample;
        use engage_ipc::BatteryTelemetry;

        let charging = telemetry_sample(Some(23000), Some(0), 16034);
        assert_eq!(
            charging,
            BatteryTelemetry {
                rate_mw: 23000,
                voltage_mv: 16034,
                charge_mw: Some(23000),
                discharge_mw: Some(0),
            }
        );

        let discharging = telemetry_sample(Some(0), Some(12000), 15000);
        assert_eq!(
            discharging,
            BatteryTelemetry {
                rate_mw: -12000,
                voltage_mv: 15000,
                charge_mw: Some(0),
                discharge_mw: Some(12000),
            }
        );

        let only_discharge = telemetry_sample(None, Some(12000), 15000);
        assert_eq!(only_discharge.charge_mw, None);
        assert_eq!(only_discharge.discharge_mw, Some(12000));
        assert_eq!(only_discharge.rate_mw, -12000);

        let only_charge = telemetry_sample(Some(5000), None, 0);
        assert_eq!(only_charge.charge_mw, Some(5000));
        assert_eq!(only_charge.discharge_mw, None);
        assert_eq!(only_charge.rate_mw, 5000);
        assert_eq!(only_charge.voltage_mv, 0);

        let neither = telemetry_sample(None, None, 16000);
        assert_eq!(neither.charge_mw, None);
        assert_eq!(neither.discharge_mw, None);
        assert_eq!(neither.rate_mw, 0, "legacy net only; optional rates stay absent");
    }

    #[test]
    fn telemetry_reply_message_depends_on_whether_a_sample_was_obtained() {
        use super::telemetry_reply;
        use engage_ipc::BatteryTelemetry;

        let (telemetry, message) = telemetry_reply(Ok((Some(23000), Some(0), 16034)));
        assert_eq!(
            telemetry,
            Some(BatteryTelemetry {
                rate_mw: 23000,
                voltage_mv: 16034,
                charge_mw: Some(23000),
                discharge_mw: Some(0),
            })
        );
        assert_eq!(message, "Telemetry OK");

        let (telemetry, message) = telemetry_reply(Ok((Some(0), Some(0), 16034)));
        assert_eq!(
            telemetry,
            Some(BatteryTelemetry {
                rate_mw: 0,
                voltage_mv: 16034,
                charge_mw: Some(0),
                discharge_mw: Some(0),
            }),
            "reported zeros are a valid sample"
        );
        assert_eq!(message, "Telemetry OK");

        let (telemetry, message) = telemetry_reply(Err("BatteryStatus instance not found".to_string()));
        assert_eq!(telemetry, None);
        assert_eq!(
            message,
            "Telemetry unavailable: BatteryStatus instance not found"
        );
    }
}
