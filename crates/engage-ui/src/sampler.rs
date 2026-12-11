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
                match send_ipc_request_once(&request) {
                    Ok(response) => {
                        if !response.success {
                            set_action_error(Some(response.message.clone()));
                        }
                        store_status(response);
                    }
                    Err(error) => {
                        set_action_error(Some(error.clone()));
                        store_status(IpcResponse::error(error));
                    }
                }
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
