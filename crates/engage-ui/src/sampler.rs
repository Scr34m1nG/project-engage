//! Background sampler and action worker for the tray UI.
//!
//! One thread owns every IPC round trip: the UI thread only reads the caches
//! below and never touches the pipe. Status is sampled at 1 Hz; an action
//! command runs before the next sample and reports back with
//! `WM_APP_ACTION_DONE`.

use crate::ipc_client::send_ipc_request_once;
use engage_ipc::{BatteryTelemetry, IpcRequest, IpcResponse};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, Once};
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_APP_STATUS: u32 = WM_APP + 1;
pub const WM_APP_ACTION_DONE: u32 = WM_APP + 2;

const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

enum Command {
    Refresh,
    Action(IpcRequest),
}

static START: Once = Once::new();
static SENDER: Mutex<Option<Sender<Command>>> = Mutex::new(None);
static STATUS: Mutex<Option<IpcResponse>> = Mutex::new(None);
static TELEMETRY: Mutex<Option<BatteryTelemetry>> = Mutex::new(None);
static LAST_ACTION_ERROR: Mutex<Option<String>> = Mutex::new(None);
static PENDING: AtomicBool = AtomicBool::new(false);
static TELEMETRY_ENABLED: AtomicBool = AtomicBool::new(false);
static FLYOUT_OPEN: AtomicBool = AtomicBool::new(false);
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);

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
                let previous = cached_status();
                let result = send_ipc_request_once(&request);
                let (status, error) = merge_action_result(previous, result);
                if let Some(status) = status {
                    store_status(status);
                }
                set_action_error(error);
                PENDING.store(false, Ordering::SeqCst);
                post(WM_APP_ACTION_DONE);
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
    use super::merge_action_result;
    use engage_ipc::IpcResponse;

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
        }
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
