//! Background sampler and action worker for the tray UI.
//!
//! One thread owns every IPC round trip: the UI thread only reads the caches
//! below and never touches the pipe. Status is sampled at 1 Hz; an action
//! command runs before the next sample and reports back with
//! `WM_APP_ACTION_DONE`.

use crate::ipc_client::send_ipc_request_once;
use engage_ipc::{BatteryTelemetry, DiagnosticsSnapshot, IpcRequest, IpcResponse, ScheduleConfig};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, Once, OnceLock};
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_APP_STATUS: u32 = WM_APP + 1;
pub const WM_APP_ACTION_DONE: u32 = WM_APP + 2;
pub const WM_APP_DIAGNOSTICS: u32 = WM_APP + 3;

const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

enum Command {
    Refresh,
    Action(IpcRequest),
    Diagnostics,
}

static START: Once = Once::new();
static SENDER: Mutex<Option<Sender<Command>>> = Mutex::new(None);
static STATUS: Mutex<Option<IpcResponse>> = Mutex::new(None);
static TELEMETRY: Mutex<Option<BatteryTelemetry>> = Mutex::new(None);
static LAST_ACTION_ERROR: Mutex<Option<String>> = Mutex::new(None);
static DIAGNOSTICS_NOTICE: Mutex<Option<String>> = Mutex::new(None);
static PENDING: AtomicBool = AtomicBool::new(false);
static DIAGNOSTICS_PENDING: AtomicBool = AtomicBool::new(false);
static TELEMETRY_ENABLED: AtomicBool = AtomicBool::new(true);
static FLYOUT_OPEN: AtomicBool = AtomicBool::new(false);
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
static PAINT_LOG: OnceLock<bool> = OnceLock::new();

/// Starts the worker once. Safe to call after the tray window exists.
pub fn start(tray: HWND) {
    TRAY_HWND.store(tray.0 as isize, Ordering::SeqCst);
    START.call_once(|| {
        let (tx, rx) = mpsc::channel();
        if let Ok(mut slot) = SENDER.lock() {
            *slot = Some(tx);
        }
        let _ = thread::Builder::new()
            .name("engage-sampler".to_string())
            .spawn(move || worker(rx));
    });
}

pub fn request_refresh() {
    send(Command::Refresh);
}

pub fn set_limit(percent: u8) {
    submit(IpcRequest::SetLimit { percent });
}

pub fn set_one_shot(enabled: bool) {
    submit(IpcRequest::SetOneShotFull { enabled });
}

/// Q-10: persists the experimental vendor gate. The service only re-detects on
/// restart, so the menu item says so.
pub fn set_experimental_vendors(enabled: bool) {
    submit(IpcRequest::SetExperimentalVendors { enabled });
}

/// Saves the daily schedule off the UI thread; validation happens in the dialog.
pub fn save_schedule(config: ScheduleConfig) {
    submit(IpcRequest::SetSchedule { config });
}

/// Requests a diagnostics snapshot and writes it to Documents. Runs on the
/// sampler thread: the UI never blocks on the pipe or the file.
pub fn save_diagnostics() {
    if DIAGNOSTICS_PENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    set_diagnostics_notice(None);
    if !send(Command::Diagnostics) {
        DIAGNOSTICS_PENDING.store(false, Ordering::SeqCst);
        set_diagnostics_notice(Some("DIAGNOSTICS FAILED: worker unavailable".to_string()));
    }
    post(WM_APP_STATUS);
}

pub fn diagnostics_pending() -> bool {
    DIAGNOSTICS_PENDING.load(Ordering::SeqCst)
}

pub fn diagnostics_notice() -> Option<String> {
    DIAGNOSTICS_NOTICE.lock().ok().and_then(|slot| slot.clone())
}

pub fn note_error(message: String) {
    set_action_error(Some(message));
}

pub fn pending() -> bool {
    PENDING.load(Ordering::SeqCst)
}

pub fn cached_status() -> Option<IpcResponse> {
    STATUS.lock().ok().and_then(|slot| slot.clone())
}

pub fn cached_telemetry() -> Option<BatteryTelemetry> {
    TELEMETRY.lock().ok().and_then(|slot| *slot)
}

pub fn last_action_error() -> Option<String> {
    LAST_ACTION_ERROR.lock().ok().and_then(|slot| slot.clone())
}

pub fn telemetry_enabled() -> bool {
    TELEMETRY_ENABLED.load(Ordering::SeqCst)
}

pub fn set_telemetry_enabled(enabled: bool) {
    TELEMETRY_ENABLED.store(enabled, Ordering::SeqCst);
    request_refresh();
}

pub fn set_flyout_open(open: bool) {
    FLYOUT_OPEN.store(open, Ordering::SeqCst);
    if !open {
        set_telemetry(None);
    }
}

fn submit(request: IpcRequest) {
    PENDING.store(true, Ordering::SeqCst);
    set_action_error(None);
    if !send(Command::Action(request)) {
        PENDING.store(false, Ordering::SeqCst);
    }
}

fn send(command: Command) -> bool {
    SENDER
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(|tx| tx.send(command).is_ok()))
        .unwrap_or(false)
}

fn worker(rx: Receiver<Command>) {
    loop {
        match rx.recv_timeout(SAMPLE_INTERVAL) {
            Ok(Command::Action(request)) => {
                let schedule_save = matches!(request, IpcRequest::SetSchedule { .. });
                let previous = cached_status();
                let result = send_ipc_request_once(&request);
                let (status, error) = merge_action_result(previous, result);
                if let Some(status) = status {
                    store_status(status);
                }
                set_action_error(error.map(|message| decorate_action_error(schedule_save, message)));
                PENDING.store(false, Ordering::SeqCst);
                post(WM_APP_ACTION_DONE);
            }
            Ok(Command::Diagnostics) => {
                let notice = run_diagnostics();
                set_diagnostics_notice(Some(notice));
                DIAGNOSTICS_PENDING.store(false, Ordering::SeqCst);
                post(WM_APP_DIAGNOSTICS);
            }
            Ok(Command::Refresh) | Err(RecvTimeoutError::Timeout) => sample(),
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn sample() {
    match send_ipc_request_once(&IpcRequest::GetStatus) {
        Ok(response) => store_status(response),
        Err(error) => store_status(IpcResponse::error(error)),
    }

    if FLYOUT_OPEN.load(Ordering::SeqCst) && TELEMETRY_ENABLED.load(Ordering::SeqCst) {
        let telemetry = send_ipc_request_once(&IpcRequest::GetTelemetry)
            .ok()
            .and_then(|response| response.telemetry);
        set_telemetry(telemetry);
    } else {
        set_telemetry(None);
    }

    post(WM_APP_STATUS);
    log_paint_max();
}

/// AC-3 / NFR-3 evidence, off unless `PROJECTENGAGE_PAINT_LOG` is set. Reads
/// the env once; the flyout only ever writes the atomic.
fn log_paint_max() {
    let enabled = *PAINT_LOG
        .get_or_init(|| std::env::var_os("PROJECTENGAGE_PAINT_LOG").is_some());
    if !enabled {
        return;
    }
    let max = crate::flyout::PAINT_MAX_US.swap(0, Ordering::Relaxed);
    if max > 0 {
        crate::log_debug(&format!("paint max {max} us"));
    }
}

fn store_status(response: IpcResponse) {
    if let Ok(mut slot) = STATUS.lock() {
        *slot = Some(response);
    }
}

/// Decides what an action response means for the cached status.
///
/// A rejected action is a valid status with `success == false`; it must not
/// replace the last known good status, or the panel would claim the service is
/// offline. The next 1 Hz sample refreshes the real state.
pub fn merge_action_result(
    previous: Option<IpcResponse>,
    result: Result<IpcResponse, String>,
) -> (Option<IpcResponse>, Option<String>) {
    match result {
        Ok(response) if response.success => (Some(response), None),
        Ok(response) => (previous, Some(response.message)),
        Err(error) => (Some(IpcResponse::error(error.clone())), Some(error)),
    }
}

fn decorate_action_error(is_schedule: bool, message: String) -> String {
    if is_schedule {
        format!("SCHEDULE FAILED: {message}")
    } else {
        message
    }
}

fn run_diagnostics() -> String {
    match send_ipc_request_once(&IpcRequest::GetDiagnostics) {
        Ok(response) => match response.diagnostics {
            Some(snapshot) => write_diagnostics(&snapshot),
            None => format!(
                "DIAGNOSTICS FAILED: {}",
                if response.message.is_empty() {
                    "service returned no diagnostics".to_string()
                } else {
                    response.message
                }
            ),
        },
        Err(error) => format!("DIAGNOSTICS FAILED: {error}"),
    }
}

fn write_diagnostics(snapshot: &DiagnosticsSnapshot) -> String {
    let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) else {
        return "DIAGNOSTICS FAILED: USERPROFILE is not set".to_string();
    };
    let dir = diagnostics_dir(&profile);
    if let Err(error) = fs::create_dir_all(&dir) {
        return format!("DIAGNOSTICS FAILED: {error}");
    }
    let stamp = local_timestamp();
    let path = dir.join(diagnostics_file_name(stamp));
    match fs::write(&path, format_diagnostics(snapshot, &generated_label(stamp))) {
        Ok(()) => format!("DIAGNOSTICS SAVED: {}", path.display()),
        Err(error) => format!("DIAGNOSTICS FAILED: {error}"),
    }
}

type LocalStamp = (u16, u16, u16, u16, u16, u16);

fn local_timestamp() -> LocalStamp {
    let stamp = unsafe { GetLocalTime() };
    (
        stamp.wYear,
        stamp.wMonth,
        stamp.wDay,
        stamp.wHour,
        stamp.wMinute,
        stamp.wSecond,
    )
}

fn generated_label((year, month, day, hour, minute, second): LocalStamp) -> String {
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

pub fn diagnostics_file_name((year, month, day, hour, minute, second): LocalStamp) -> String {
    format!("diagnostics-{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}.txt")
}

pub fn diagnostics_dir(user_profile: &Path) -> PathBuf {
    user_profile.join("Documents").join("ProjectEngage")
}

pub fn format_diagnostics(snapshot: &DiagnosticsSnapshot, generated: &str) -> String {
    let mut text = String::new();
    text.push_str("Project Engage diagnostics\r\n");
    text.push_str(&format!("Generated: {generated}\r\n"));
    text.push_str(&format!(
        "App: {}  Service: {}\r\n",
        snapshot.app_version, snapshot.service_version
    ));
    text.push_str(&format!("OS: {}\r\n", snapshot.os));
    text.push_str(&format!(
        "Controller: {} / {} / {}\r\n",
        snapshot.vendor, snapshot.model, snapshot.capability
    ));
    text.push_str(&format!(
        "Telemetry: {}\r\n",
        telemetry_summary(snapshot.telemetry.as_ref())
    ));
    text.push_str(&format!("Config: {}\r\n", snapshot.config_json));
    text.push_str("Events (last 100):\r\n");
    for event in &snapshot.events {
        text.push_str(&format!("  {event}\r\n"));
    }
    text.push_str("Service log (last 50):\r\n");
    for line in &snapshot.service_log {
        text.push_str(&format!("  {line}\r\n"));
    }
    text
}

pub fn telemetry_summary(telemetry: Option<&BatteryTelemetry>) -> String {
    let Some(sample) = telemetry else {
        return "not reported".to_string();
    };
    let watts = |value: Option<f64>| {
        value
            .map(crate::flyout::model::format_watts)
            .unwrap_or_else(|| "—".to_string())
    };
    let volts = if sample.voltage_mv > 0 {
        format!("{:.2} V", sample.voltage_mv as f64 / 1000.0)
    } else {
        "—".to_string()
    };
    format!(
        "IN {}  OUT {}  VOLT {}",
        watts(sample.charge_watts()),
        watts(sample.discharge_watts()),
        volts
    )
}

fn set_telemetry(telemetry: Option<BatteryTelemetry>) {
    if let Ok(mut slot) = TELEMETRY.lock() {
        *slot = telemetry;
    }
}

fn set_action_error(message: Option<String>) {
    if let Ok(mut slot) = LAST_ACTION_ERROR.lock() {
        *slot = message;
    }
}

fn set_diagnostics_notice(message: Option<String>) {
    if let Ok(mut slot) = DIAGNOSTICS_NOTICE.lock() {
        *slot = message;
    }
}

fn post(message: u32) {
    if let Some(flyout) = crate::flyout::FlyoutWindow::hwnd() {
        unsafe {
            let _ = PostMessageW(flyout, message, WPARAM(0), LPARAM(0));
        }
    }

    let tray = TRAY_HWND.load(Ordering::SeqCst);
    if tray != 0 {
        unsafe {
            let _ = PostMessageW(HWND(tray as *mut _), message, WPARAM(0), LPARAM(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        diagnostics_dir, diagnostics_file_name, format_diagnostics, merge_action_result,
    };
    use engage_ipc::{DiagnosticsSnapshot, IpcResponse};
    use std::path::Path;

    fn status(success: bool, active_limit: u8) -> IpcResponse {
        IpcResponse {
            success,
            vendor: "Acer".to_string(),
            model: "Nitro".to_string(),
            capability: "FixedToggleWithHysteresis".to_string(),
            active_limit,
            previous_limit: 80,
            one_shot_active: false,
            battery_percent: 78,
            is_plugged_in: true,
            is_charging: false,
            telemetry: None,
            message: "Status OK".to_string(),
            service_version: "2.0.0".to_string(),
            last_error: None,
            last_apply_unix: 0,
            health: None,
            diagnostics: None,
            schedule: None,
            supports_custom_limit: false,
            min_limit: 70,
            max_limit: 90,
            step: 10,
            requested_limit: active_limit,
            effective_limit: active_limit,
            hardware_limit: None,
            experimental_vendors: false,
        }
    }

    #[test]
    fn diagnostics_file_name_formats_local_timestamp() {
        assert_eq!(
            diagnostics_file_name((2026, 12, 12, 9, 5, 3)),
            "diagnostics-20261212-090503.txt"
        );
    }

    #[test]
    fn diagnostics_dir_is_documents_project_engage() {
        assert_eq!(
            diagnostics_dir(Path::new(r"C:\Users\Alice")),
            Path::new(r"C:\Users\Alice\Documents\ProjectEngage")
        );
    }

    #[test]
    fn diagnostics_text_contains_every_section() {
        let snapshot = DiagnosticsSnapshot {
            app_version: "2.0.0".to_string(),
            service_version: "2.0.0".to_string(),
            os: "Microsoft Windows 11 (build 26300)".to_string(),
            vendor: "Acer".to_string(),
            model: "Nitro AN515-45".to_string(),
            capability: "FixedToggleWithHysteresis".to_string(),
            config_json: r#"{"active_limit":80}"#.to_string(),
            events: vec!["limit applied 80%".to_string()],
            service_log: vec!["service started".to_string()],
            telemetry: None,
        };
        let text = format_diagnostics(&snapshot, "2026-12-12 09:05:03");

        assert!(text.starts_with("Project Engage diagnostics\r\n"));
        assert!(text.contains("Generated: 2026-12-12 09:05:03"));
        assert!(text.contains("App: 2.0.0  Service: 2.0.0"));
        assert!(text.contains("OS: Microsoft Windows 11 (build 26300)"));
        assert!(text.contains("Controller: Acer / Nitro AN515-45 / FixedToggleWithHysteresis"));
        assert!(text.contains(r#"Config: {"active_limit":80}"#));
        assert!(text.contains("Telemetry: not reported"));
        assert!(text.contains("Events (last 100):"));
        assert!(text.contains("  limit applied 80%"));
        assert!(text.contains("Service log (last 50):"));
        assert!(text.contains("  service started"));
    }

    #[test]
    fn diagnostics_text_contains_telemetry_sample() {
        let snapshot = DiagnosticsSnapshot {
            app_version: "2.1.0".to_string(),
            service_version: "2.1.0".to_string(),
            os: "Microsoft Windows 11".to_string(),
            vendor: "Acer".to_string(),
            model: "Nitro AN515-45".to_string(),
            capability: "FixedToggleWithHysteresis".to_string(),
            config_json: "{}".to_string(),
            events: vec![],
            service_log: vec![],
            telemetry: Some(engage_ipc::BatteryTelemetry {
                rate_mw: 45_000,
                voltage_mv: 16_034,
                charge_mw: Some(45_000),
                discharge_mw: Some(0),
            }),
        };
        let text = format_diagnostics(&snapshot, "2026-12-27 00:00:00");
        assert!(text.contains("Telemetry: IN 45.0 W  OUT 0.0 W  VOLT 16.03 V\r\n"));
    }

    #[test]
    fn diagnostics_telemetry_missing_values_are_dashes() {
        let sample = engage_ipc::BatteryTelemetry {
            rate_mw: 12_000,
            voltage_mv: 0,
            charge_mw: None,
            discharge_mw: Some(12_000),
        };
        assert_eq!(
            super::telemetry_summary(Some(&sample)),
            "IN —  OUT 12.0 W  VOLT —"
        );
        assert_eq!(super::telemetry_summary(None), "not reported");
    }

    #[test]
    fn telemetry_is_enabled_by_default() {
        assert!(super::TELEMETRY_ENABLED.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn schedule_failure_is_labelled() {
        assert_eq!(
            super::decorate_action_error(true, "invalid IPC JSON".to_string()),
            "SCHEDULE FAILED: invalid IPC JSON"
        );
        assert_eq!(
            super::decorate_action_error(false, "limit rejected".to_string()),
            "limit rejected"
        );
    }

    #[test]
    fn action_failure_keeps_previous_status_and_sets_error() {
        let previous = status(true, 80);
        let mut rejection = status(false, 80);
        rejection.message = "Invalid limit: 55%".to_string();

        let (merged, error) = merge_action_result(Some(previous.clone()), Ok(rejection));

        assert_eq!(merged, Some(previous));
        assert_eq!(error.as_deref(), Some("Invalid limit: 55%"));
    }

    #[test]
    fn action_success_replaces_status_and_clears_error() {
        let previous = status(true, 80);
        let updated = status(true, 70);

        let (merged, error) = merge_action_result(Some(previous), Ok(updated.clone()));

        assert_eq!(merged, Some(updated));
        assert_eq!(error, None);
    }

    #[test]
    fn action_transport_error_marks_service_offline() {
        let previous = status(true, 80);

        let (merged, error) =
            merge_action_result(Some(previous), Err("cannot open pipe".to_string()));

        let merged = merged.expect("offline status");
        assert!(!merged.success);
        assert_eq!(merged.message, "cannot open pipe");
        assert_eq!(error.as_deref(), Some("cannot open pipe"));
    }
}
