//! Project Engage - Windows Service Engine Library

pub mod ipc_server;
pub mod power_events;
pub mod state;

use engage_hal::detector::detect_controller;
use engage_hal::traits::ChargeController;
use engage_ipc::DEFAULT_CONFIG_PATH;
use ipc_server::IpcServer;
use power_events::PowerEventListener;
use state::ServiceState;
use std::env;
use std::ffi::OsString;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows_service::{
    define_windows_service,
    service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState as WinServiceState,
        ServiceStatus, ServiceType,
    },
    service_control_handler::{self, ServiceControlHandlerResult},
    service_dispatcher,
};

pub const SERVICE_NAME: &str = "ProjectEngage";
pub const SERVICE_DISPLAY_NAME: &str = "Project Engage Charge Limiter Service";

/// Appends a hardware failure line to C:\ProgramData\ProjectEngage\service.log.
/// I/O errors are ignored: logging must never break the service.
pub fn log_hardware_error(operation: &str, error: &str) {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let dir = std::path::Path::new(DEFAULT_CONFIG_PATH)
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    let _ = std::fs::create_dir_all(dir);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("service.log"))
    {
        let _ = writeln!(file, "{timestamp} [{operation}] {error}");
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
    let event_handler = move |control_event| -> ServiceControlHandlerResult {
        match control_event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        }
    };

    let status_handle = service_control_handler::register(SERVICE_NAME, event_handler)?;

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
    // 1. Detect hardware controller via SMBIOS Registry (< 0.1 ms)
    let controller = detect_controller();
    println!(
        "[engage-service] Hardware detected: {} - {} (Tier: {})",
        controller.vendor_name(),
        controller.model_name(),
        controller.capability_tier()
    );

    // 2. Initialize shared state
    let controller: Arc<dyn ChargeController> = controller.into();
    let state = Arc::new(Mutex::new(ServiceState::new(controller.clone())));

    // 3. Start Named Pipe IPC Server
    let ipc_server = IpcServer::new();
    ipc_server.start(state.clone());

    // 4. Register Event-Driven Power Setting Notifications (Win32 API, 0% CPU polling)
    let _hwnd = PowerEventListener::start(state, controller)?;

    // 5. Enter event-driven message loop (Zero CPU, awakened only by OS events)
    println!("[engage-service] Entering Win32 Event Loop. Zero CPU Polling active.");
    PowerEventListener::run_event_loop();

    Ok(())
}

pub fn install_service() -> Result<(), Box<dyn std::error::Error>> {
    let current_exe = env::current_exe()?;
    let exe_path = current_exe.to_str().ok_or("Invalid exe path")?;
    println!("[engage-service] Installing Windows Service: {} -> {}", SERVICE_NAME, exe_path);

    let bin_path = format!("\"{}\" --service", exe_path);
    let output = std::process::Command::new("sc")
        .args([
            "create",
            SERVICE_NAME,
            "binPath=",
            &bin_path,
            "DisplayName=",
            SERVICE_DISPLAY_NAME,
            "start=",
            "auto",
        ])
        .output()?;

    if output.status.success() {
        println!("[engage-service] Service installed successfully.");
    } else {
        let msg = format!(
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        // 1073 = service already exists; keep it and let the caller start it.
        if !msg.contains("1073") && !msg.to_lowercase().contains("already exists") {
            return Err(format!("sc create failed: {}", msg.trim()).into());
        }
    }
    Ok(())
}

pub fn uninstall_service() -> Result<(), Box<dyn std::error::Error>> {
    println!("[engage-service] Uninstalling Windows Service: {}", SERVICE_NAME);
    let _ = std::process::Command::new("sc")
        .args(&["stop", SERVICE_NAME])
        .status();

    let status = std::process::Command::new("sc")
        .args(&["delete", SERVICE_NAME])
        .status()?;

    if status.success() {
        println!("[engage-service] Service removed successfully.");
    } else {
        eprintln!("[engage-service] Failed to remove service.");
    }
    Ok(())
}
