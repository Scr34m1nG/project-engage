//! Project Engage - Windows Service Engine Library

pub mod diagnostics;
pub mod hardware;
pub mod health;
pub mod ipc_server;
pub mod power_events;
pub mod schedule;
pub mod state;

use engage_hal::detector::detect_controller_with_flag;
use engage_hal::traits::ChargeController;
use hardware::HardwareExecutor;
use ipc_server::IpcServer;
use power_events::PowerEventListener;
use state::ServiceState;
use std::ffi::c_void;
use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_EXISTS,
    ERROR_SERVICE_MARKED_FOR_DELETE, ERROR_SERVICE_NOT_ACTIVE, HWND, LPARAM, WPARAM,
};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService,
    CreateServiceW, DeleteService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    SC_ACTION, SC_ACTION_RESTART, SC_ACTION_TYPE, SC_HANDLE, SC_MANAGER_ALL_ACCESS,
    SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_FAILURE_ACTIONSW, SERVICE_ALL_ACCESS,
    SERVICE_AUTO_START, SERVICE_CONTROL_STOP, SERVICE_ERROR_NORMAL, SERVICE_STATUS,
    SERVICE_STOPPED, SERVICE_STOP, SERVICE_QUERY_STATUS, SERVICE_START, StartServiceW,
    SERVICE_WIN32_OWN_PROCESS,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{MSG, PeekMessageW, PM_NOREMOVE, PostThreadMessageW, WM_QUIT};
use windows::core::{PCWSTR, PWSTR};
use windows_service::{
    define_windows_service,
    service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState as WinServiceState,
        ServiceStatus, ServiceType,
    },
    service_control_handler::{self, ServiceControlHandlerResult, ServiceStatusHandle},
    service_dispatcher,
};

pub const SERVICE_NAME: &str = "ProjectEngage";
pub const SERVICE_DISPLAY_NAME: &str = "Project Engage Charge Limiter Service";

/// Set by the SCM control handler; the engine's message loop checks it as a
/// fallback for a stop whose WM_QUIT post failed.
static ENGINE_STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Rotate an oversized log to `<name>.1` (overwriting the old backup; max
/// one backup) before appending. Bounded growth, no new crate.
const LOG_ROTATE_BYTES: u64 = 1_048_576; // 1 MB

/// Serializes rotate + append across the executor, health, and install
/// threads: `writeln!` issued several Write calls, so concurrent loggers
/// interleaved fragments into torn lines. Poisoning is ignored — logging
/// must never panic.
static LOG_LOCK: Mutex<()> = Mutex::new(());

fn rotate_log_if_oversized(log: &Path, max_bytes: u64) {
    let oversized = std::fs::metadata(log).map_or(false, |m| m.len() > max_bytes);
    if !oversized {
        return;
    }
    let backup = log.with_extension("log.1");
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::rename(log, &backup);
}

/// Appends a hardware failure line to C:\ProgramData\ProjectEngage\service.log.
/// I/O errors are ignored: logging must never break the service.
pub fn log_hardware_error(operation: &str, error: &str) {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let line = format!("{timestamp} [{operation}] {error}\n");
    let path = diagnostics::service_log_path();
    if let Ok(_guard) = LOG_LOCK.lock() {
        rotate_log_if_oversized(&path, LOG_ROTATE_BYTES);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = file.write_all(line.as_bytes());
        }
    }
}

define_windows_service!(ffi_service_main, my_service_main);

pub fn run_as_service() -> Result<(), windows_service::Error> {
    service_dispatcher::start(SERVICE_NAME, ffi_service_main)
}

fn my_service_main(_arguments: Vec<OsString>) {
    if let Err(e) = run_service() {
        eprintln!("[engage-service] Service error: {e:?}");
    }
}

pub fn run_service() -> Result<(), windows_service::Error> {
    let status_cell: Arc<Mutex<Option<ServiceStatusHandle>>> = Arc::new(Mutex::new(None));
    let engine_thread_id = Arc::new(AtomicU32::new(0));

    // The SCM can deliver Stop at any time after registration, and
    // PostThreadMessageW(WM_QUIT) needs this thread's message queue to exist.
    // Create the queue up front so the post cannot fail for that reason.
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_NOREMOVE);
    }
    engine_thread_id.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);

    let cell = status_cell.clone();
    let tid = engine_thread_id.clone();
    let event_handler = move |control_event| -> ServiceControlHandlerResult {
        match control_event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                if let Ok(guard) = cell.lock() {
                    if let Some(handle) = guard.as_ref() {
                        let _ = handle.set_service_status(ServiceStatus {
                            service_type: ServiceType::OWN_PROCESS,
                            current_state: WinServiceState::StopPending,
                            controls_accepted: ServiceControlAccept::empty(),
                            exit_code: ServiceExitCode::Win32(0),
                            checkpoint: 1,
                            wait_hint: Duration::from_secs(5),
                            process_id: None,
                        });
                    }
                }
                ENGINE_STOP_REQUESTED.store(true, Ordering::SeqCst);
                let thread_id = tid.load(Ordering::SeqCst);
                if thread_id != 0 {
                    unsafe {
                        let _ = PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
                    }
                }
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        }
    };

    let status_handle = service_control_handler::register(SERVICE_NAME, event_handler)?;
    *status_cell.lock().unwrap() = Some(status_handle);

    status_handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: WinServiceState::Running,
        controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    })?;

    if let Err(e) = run_engine() {
        eprintln!("[engage-service] Engine terminated with error: {e}");
    }

    status_handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: WinServiceState::Stopped,
        controls_accepted: ServiceControlAccept::empty(),
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    })?;

    Ok(())
}

pub fn run_engine() -> Result<(), Box<dyn std::error::Error>> {
    // 0. Config before detection (FR-7.1): the experimental-vendor gate comes
    // from the same config path/schema the service state uses. A missing or
    // corrupt file parses as the default (flag off), and this is a local file
    // read — startup can never hang here (FR-2).
    let config = ServiceState::load_config();
    println!(
        "[engage-service] Experimental vendors: {}",
        if config.experimental_vendors {
            "ON"
        } else {
            "OFF"
        }
    );

    // 1. Detect hardware controller via SMBIOS Registry (< 0.1 ms). With the
    // gate on, vendor probes run read-only and bounded by PROBE_TIMEOUT
    // (FR-7.3); a hung or failing probe falls back to the Mock controller.
    let controller = detect_controller_with_flag(config.experimental_vendors);
    println!(
        "[engage-service] Hardware detected: {} - {} (Tier: {})",
        controller.vendor_name(),
        controller.model_name(),
        controller.capability_tier()
    );

    // 2. Initialize shared state (config only; no hardware call here)
    let controller: Arc<dyn ChargeController> = controller.into();
    let state = Arc::new(Mutex::new(ServiceState::new(controller.clone())));
    if let Ok(mut s) = state.lock() {
        s.record_event("service start".to_string());
    }

    // 2b. Battery health cache: a background worker refreshes the ACPI health
    // classes at most every 60 s. WMI never runs on the status or executor
    // paths; a hung provider can only stall the worker.
    let health = Arc::new(health::HealthCache::spawn());
    health.request_refresh();

    // 3. Start the single hardware executor. The loaded config is marked
    // limit_dirty, so this first Reconcile applies the limit: it replaces the
    // old startup hardware apply that used to run inside ServiceState::new.
    let executor = HardwareExecutor::spawn(state.clone(), controller.clone());
    executor.reconcile(None)?;

    // 4. Start Named Pipe IPC Server
    let ipc_server = IpcServer::new();
    ipc_server.start(state.clone(), executor.clone(), health.clone());

    // 5. Register Event-Driven Power Setting Notifications (Win32 API, 0% CPU polling)
    let _hwnd = PowerEventListener::start(state.clone(), executor.clone())?;

    // 5b. Schedule: recompute from the persisted config (a restart inside a
    // window applies the target once), then arm the one-shot timer.
    power_events::initial_schedule_tick();

    // 6. Enter event-driven message loop (Zero CPU, awakened only by OS events)
    println!("[engage-service] Entering Win32 Event Loop. Zero CPU Polling active.");
    PowerEventListener::run_event_loop();
    if let Ok(mut s) = state.lock() {
        s.record_event("service stop".to_string());
    }

    Ok(())
}

/// Installs (or idempotently repairs) the Windows Service and starts it.
/// `service_exe` must be an absolute path; the registered binPath is
/// `"<service_exe>" --service`. Existing service / already-running are success.
pub fn install_service(service_exe: &Path) -> Result<(), String> {
    let bin_path = wide(&service_bin_path(service_exe));
    let display_name = wide(SERVICE_DISPLAY_NAME);
    let service_name = wide(SERVICE_NAME);
    println!(
        "[engage-service] Installing Windows Service via SCM API: {} -> {}",
        SERVICE_NAME,
        service_exe.display()
    );

    unsafe {
        let manager = OpenSCManagerW(None, None, SC_MANAGER_ALL_ACCESS)
            .map_err(|e| format!("OpenSCManagerW failed (win32 {}): {e}", win32_code(&e)))?;

        let service = match OpenServiceW(manager, PCWSTR(service_name.as_ptr()), SERVICE_ALL_ACCESS) {
            Ok(service) => service,
            Err(e) if win32_code(&e) == ERROR_SERVICE_DOES_NOT_EXIST.0 => match CreateServiceW(
                manager,
                PCWSTR(service_name.as_ptr()),
                PCWSTR(display_name.as_ptr()),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                PCWSTR(bin_path.as_ptr()),
                None,
                None,
                None,
                None,
                None,
            ) {
                Ok(service) => service,
                Err(e) if win32_code(&e) == ERROR_SERVICE_EXISTS.0 => {
                    // Lost a create race with another installer; reconfigure below.
                    OpenServiceW(manager, PCWSTR(service_name.as_ptr()), SERVICE_ALL_ACCESS)
                        .map_err(|e| {
                            format!(
                                "OpenServiceW failed after create race (win32 {}): {e}",
                                win32_code(&e)
                            )
                        })?
                }
                Err(e) => {
                    let _ = CloseServiceHandle(manager);
                    return Err(format!(
                        "CreateServiceW failed (win32 {}): {e}",
                        win32_code(&e)
                    ));
                }
            },
            Err(e) => {
                let _ = CloseServiceHandle(manager);
                return Err(format!("OpenServiceW failed (win32 {}): {e}", win32_code(&e)));
            }
        };

        // Reconfigure even when the service already existed, so an upgrade
        // repairs a stale binPath registered by an older installer.
        if let Err(e) = ChangeServiceConfigW(
            service,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            PCWSTR(bin_path.as_ptr()),
            None,
            None,
            None,
            None,
            None,
            PCWSTR(display_name.as_ptr()),
        ) {
            let _ = CloseServiceHandle(service);
            let _ = CloseServiceHandle(manager);
            return Err(format!(
                "ChangeServiceConfigW failed (win32 {}): {e}",
                win32_code(&e)
            ));
        }

        // Crash recovery (best-effort, before start): restart on failure with
        // backoff. The repair scheduled task remains the last resort. A
        // failure here must not fail the install — the service still runs.
        if let Err(e) = configure_failure_actions(service) {
            log_hardware_error("failure_actions", &e);
            println!("[engage-service] failure actions not configured: {e}");
        }

        let result = match StartServiceW(service, None) {
            Ok(()) => Ok(()),
            Err(e) if win32_code(&e) == ERROR_SERVICE_ALREADY_RUNNING.0 => Ok(()),
            Err(e) => Err(format!(
                "StartServiceW failed (win32 {}): {e}",
                win32_code(&e)
            )),
        };

        let _ = CloseServiceHandle(service);
        let _ = CloseServiceHandle(manager);
        result
    }
}

/// The SCM failure-action spec: restart after 5 s / 10 s / 30 s, reset the
/// failure count after 1 day. Pure so the values are pinned by a unit test.
fn failure_actions_spec() -> (u32, Vec<(i32, u32)>) {
    (
        86_400,
        vec![
            (SC_ACTION_RESTART.0, 5_000),
            (SC_ACTION_RESTART.0, 10_000),
            (SC_ACTION_RESTART.0, 30_000),
        ],
    )
}

/// Applies the failure actions through the all-access service handle.
/// `install_service` owns that handle; the setup installer cannot open the
/// service with SERVICE_CHANGE_CONFIG (win32 5, Access is denied).
unsafe fn configure_failure_actions(service: SC_HANDLE) -> Result<(), String> {
    let (reset_period, actions) = failure_actions_spec();
    let mut sc_actions: Vec<SC_ACTION> = actions
        .into_iter()
        .map(|(kind, delay)| SC_ACTION {
            Type: SC_ACTION_TYPE(kind),
            Delay: delay,
        })
        .collect();
    let failure_actions = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: reset_period,
        lpRebootMsg: PWSTR(std::ptr::null_mut()),
        lpCommand: PWSTR(std::ptr::null_mut()),
        cActions: sc_actions.len() as u32,
        lpsaActions: sc_actions.as_mut_ptr(),
    };
    ChangeServiceConfig2W(
        service,
        SERVICE_CONFIG_FAILURE_ACTIONS,
        Some(&failure_actions as *const _ as *const c_void),
    )
    .map_err(|e| format!("ChangeServiceConfig2W failed (win32 {}): {e}", win32_code(&e)))
}

/// Starts the installed service. Already-running is success.
pub fn start_service() -> Result<(), String> {
    let service_name = wide(SERVICE_NAME);
    unsafe {
        let manager = OpenSCManagerW(None, None, SC_MANAGER_ALL_ACCESS)
            .map_err(|e| format!("OpenSCManagerW failed (win32 {}): {e}", win32_code(&e)))?;
        let service = match OpenServiceW(manager, PCWSTR(service_name.as_ptr()), SERVICE_START) {
            Ok(service) => service,
            Err(e) => {
                let _ = CloseServiceHandle(manager);
                return Err(format!("OpenServiceW failed (win32 {}): {e}", win32_code(&e)));
            }
        };
        let result = match StartServiceW(service, None) {
            Ok(()) => Ok(()),
            Err(e) if win32_code(&e) == ERROR_SERVICE_ALREADY_RUNNING.0 => Ok(()),
            Err(e) => Err(format!(
                "StartServiceW failed (win32 {}): {e}",
                win32_code(&e)
            )),
        };
        let _ = CloseServiceHandle(service);
        let _ = CloseServiceHandle(manager);
        result
    }
}

/// Stops the installed service and waits (bounded) for STOPPED.
pub fn stop_service() -> Result<(), String> {
    let service_name = wide(SERVICE_NAME);
    unsafe {
        let manager = OpenSCManagerW(None, None, SC_MANAGER_ALL_ACCESS)
            .map_err(|e| format!("OpenSCManagerW failed (win32 {}): {e}", win32_code(&e)))?;
        let service = match OpenServiceW(
            manager,
            PCWSTR(service_name.as_ptr()),
            SERVICE_STOP | SERVICE_QUERY_STATUS,
        ) {
            Ok(service) => service,
            Err(e) => {
                let _ = CloseServiceHandle(manager);
                return Err(format!("OpenServiceW failed (win32 {}): {e}", win32_code(&e)));
            }
        };
        let result = stop_and_wait(service);
        let _ = CloseServiceHandle(service);
        let _ = CloseServiceHandle(manager);
        result
    }
}

/// Stops (bounded wait for STOPPED) and deletes the installed service.
/// A service marked for deletion counts as deleted.
pub fn uninstall_service() -> Result<(), String> {
    let service_name = wide(SERVICE_NAME);
    unsafe {
        let manager = OpenSCManagerW(None, None, SC_MANAGER_ALL_ACCESS)
            .map_err(|e| format!("OpenSCManagerW failed (win32 {}): {e}", win32_code(&e)))?;
        let service = match OpenServiceW(manager, PCWSTR(service_name.as_ptr()), SERVICE_ALL_ACCESS) {
            Ok(service) => service,
            Err(e) => {
                let _ = CloseServiceHandle(manager);
                return Err(format!("OpenServiceW failed (win32 {}): {e}", win32_code(&e)));
            }
        };
        let stop_result = stop_and_wait(service);
        let delete_result = match DeleteService(service) {
            Ok(()) => Ok(()),
            Err(e) if win32_code(&e) == ERROR_SERVICE_MARKED_FOR_DELETE.0 => Ok(()),
            Err(e) => Err(format!("DeleteService failed (win32 {}): {e}", win32_code(&e))),
        };
        let _ = CloseServiceHandle(service);
        let _ = CloseServiceHandle(manager);
        match (stop_result, delete_result) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(stop_err), Ok(())) => Err(format!("service deleted; stop reported: {stop_err}")),
            (_, Err(delete_err)) => Err(delete_err),
        }
    }
}

/// Sends STOP and polls QueryServiceStatus until STOPPED or a 10 s timeout.
unsafe fn stop_and_wait(service: SC_HANDLE) -> Result<(), String> {
    let mut status = SERVICE_STATUS::default();
    match ControlService(service, SERVICE_CONTROL_STOP, &mut status) {
        Ok(()) => {}
        Err(e) if win32_code(&e) == ERROR_SERVICE_NOT_ACTIVE.0 => return Ok(()),
        Err(e) => {
            return Err(format!(
                "ControlService STOP failed (win32 {}): {e}",
                win32_code(&e)
            ))
        }
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        QueryServiceStatus(service, &mut status)
            .map_err(|e| format!("QueryServiceStatus failed (win32 {}): {e}", win32_code(&e)))?;
        if status.dwCurrentState == SERVICE_STOPPED {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for the service to reach STOPPED".to_string());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Extracts the Win32 code from a windows::core::Error HRESULT.
fn win32_code(err: &windows::core::Error) -> u32 {
    (err.code().0 as u32) & 0xFFFF
}

/// The SCM binPath registered for the service: the quoted service executable
/// followed by `--service`. Pure so the quoting rules are unit-testable.
pub fn service_bin_path(service_exe: &Path) -> String {
    format!("\"{}\" --service", service_exe.display())
}

#[cfg(test)]
mod tests {
    use super::{failure_actions_spec, rotate_log_if_oversized, service_bin_path, LOG_ROTATE_BYTES};
    use std::path::Path;

    #[test]
    fn service_bin_path_quotes_the_exe_and_appends_the_service_flag() {
        assert_eq!(
            service_bin_path(Path::new(r"C:\Program Files\ProjectEngage\engage-service.exe")),
            r#""C:\Program Files\ProjectEngage\engage-service.exe" --service"#
        );
    }

    #[test]
    fn service_bin_path_quotes_even_when_the_path_has_no_spaces() {
        assert_eq!(
            service_bin_path(Path::new(r"C:\svc\engage-service.exe")),
            r#""C:\svc\engage-service.exe" --service"#
        );
    }

    #[test]
    fn failure_actions_spec_restarts_with_backoff_and_resets_after_one_day() {
        let (reset_period, actions) = failure_actions_spec();
        assert_eq!(reset_period, 86_400);
        assert_eq!(actions, vec![(1, 5_000), (1, 10_000), (1, 30_000)]);
    }

    #[test]
    fn rotate_log_if_oversized_renames_to_dot_one_once() {
        let dir = std::env::temp_dir().join(format!("engage-service-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("service.log");
        let backup = dir.join("service.log.1");

        // Under the limit: no-op.
        std::fs::write(&log, vec![b'x'; 1024]).unwrap();
        rotate_log_if_oversized(&log, LOG_ROTATE_BYTES);
        assert!(log.exists());
        assert!(!backup.exists());

        // Over the limit: renamed to .1 (old .1 overwritten), one backup max.
        std::fs::write(&log, vec![b'y'; 2 * 1024 * 1024]).unwrap();
        std::fs::write(&backup, b"stale").unwrap();
        rotate_log_if_oversized(&log, LOG_ROTATE_BYTES);
        assert!(!log.exists());
        assert_eq!(std::fs::read(&backup).unwrap().len(), 2 * 1024 * 1024);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
