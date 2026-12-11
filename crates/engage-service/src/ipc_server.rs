//! Named Pipe IPC Server (\\.\pipe\ProjectEngageIPC)
//! Serves requests from engage-ui (Session 1) to engage-service (Session 0)

use crate::power_events::query_power_status;
use crate::state::ServiceState;
use engage_ipc::{is_valid_limit, BatteryTelemetry, IpcRequest, IpcResponse, PIPE_NAME};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree, INVALID_HANDLE_VALUE};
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
    pub fn start(&self, state: Arc<Mutex<ServiceState>>) {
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
                        let _ = CloseHandle(pipe);
                        continue;
                    }

                    // One thread per connection: a client that connects and never writes
                    // must not stall the accept loop.
                    let client = PipeHandle(pipe.0 as usize);
                    let client_state = state.clone();
                    thread::spawn(move || {
                        // Bind the whole wrapper; `client.0` alone would capture the
                        // raw pointer, which is not Send.
                        let pipe = client.raw();
                        Self::handle_client(pipe, &client_state);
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

    fn handle_client(pipe: HANDLE, state: &Arc<Mutex<ServiceState>>) {
        unsafe {
            let mut buffer = [0u8; 4096];
            let mut bytes_read = 0u32;

            if ReadFile(pipe, Some(&mut buffer), Some(&mut bytes_read), None).is_ok() && bytes_read > 0 {
                let req_str = String::from_utf8_lossy(&buffer[..bytes_read as usize]);
                let response = Self::dispatch_request(&req_str, state);

                if let Ok(json_out) = response.to_json_line() {
                    let bytes = json_out.as_bytes();
                    let mut bytes_written = 0u32;
                    let _ = WriteFile(pipe, Some(bytes), Some(&mut bytes_written), None);
                }
            }
        }
    }

    fn dispatch_request(req_str: &str, state: &Arc<Mutex<ServiceState>>) -> IpcResponse {
        let req = match IpcRequest::from_json_line(req_str) {
            Ok(r) => r,
            Err(e) => return IpcResponse::error(format!("Invalid IPC JSON: {e}")),
        };

        // Read WMI before taking the state lock: a stalled provider must not block SetLimit or power events.
        let telemetry = if matches!(req, IpcRequest::GetTelemetry) {
            engage_hal::wmi_utils::WmiConnection::connect_root_wmi()
                .and_then(|c| c.query_battery_status())
                .ok()
                .map(|(charge_mw, discharge_mw, voltage_mv)| BatteryTelemetry {
                    rate_mw: charge_mw as i32 - discharge_mw as i32,
                    voltage_mv,
                })
        } else {
            None
        };

        let mut s = match state.lock() {
            Ok(guard) => guard,
            Err(e) => return IpcResponse::error(format!("State mutex poisoned: {e}")),
        };

        let (pct, plugged, charging) = query_power_status();

        match req {
            IpcRequest::GetStatus => Self::respond(
                &s, pct, plugged, charging, None, true, "Status OK".to_string(),
            ),
            IpcRequest::GetTelemetry => Self::respond(
                &s, pct, plugged, charging, telemetry, true, "Telemetry OK".to_string(),
            ),
            IpcRequest::SetLimit { percent } => {
                if !is_valid_limit(percent) {
                    return Self::respond(
                        &s, pct, plugged, charging, None, false,
                        format!("Invalid limit: {percent}%. Must be 70, 80, 90, or 100."),
                    );
                }

                match s.set_limit(percent) {
                    Ok(_) => Self::respond(
                        &s, pct, plugged, charging, None, true,
                        format!("Successfully set limit to {}%", percent),
                    ),
                    Err(e) => Self::respond(
                        &s, pct, plugged, charging, None, false,
                        format!("Hardware rejected limit {percent}%: {e}"),
                    ),
                }
            }
            IpcRequest::SetOneShotFull { enabled } => {
                let msg = if enabled {
                    "One-Shot 100% enabled".to_string()
                } else {
                    "One-Shot 100% disabled".to_string()
                };
                match s.set_one_shot_full(enabled) {
                    Ok(_) => Self::respond(&s, pct, plugged, charging, None, true, msg),
                    Err(e) => Self::respond(
                        &s, pct, plugged, charging, None, false,
                        format!("Failed to set One-Shot: {e}"),
                    ),
                }
            }
        }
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
    ) -> IpcResponse {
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PIPE_SECURITY_DESCRIPTOR_SDDL;

    #[test]
    fn pipe_sddl_grants_interactive_users_read_write() {
        assert_eq!(
            PIPE_SECURITY_DESCRIPTOR_SDDL,
            r"D:(A;;GRGW;;;SY)(A;;GRGW;;;BA)(A;;GRGW;;;IU)"
        );
    }
}
