//! Named Pipe Client for the non-elevated tray UI to communicate with the
//! Session 0 service. One round trip, no retry loop: callers paint on the UI
//! thread, so a hung or absent service must fail fast, not freeze the flyout.

use engage_ipc::{IpcRequest, IpcResponse, PIPE_NAME};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};

/// Single pipe round trip: connect, write one request, read one response.
fn try_send(req: &IpcRequest) -> Result<IpcResponse, String> {
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(PIPE_NAME)
        .map_err(|e| format!("failed to open pipe: {e}"))?;

    let json_line = req
        .to_json_line()
        .map_err(|e| format!("failed to serialize request: {e}"))?;

    file.write_all(json_line.as_bytes())
        .map_err(|e| format!("failed to write to named pipe: {e}"))?;
    file.flush()
        .map_err(|e| format!("failed to flush pipe: {e}"))?;

    let mut reader = BufReader::new(file);
    let mut response_line = String::new();
    reader
        .read_line(&mut response_line)
        .map_err(|e| format!("failed to read response from named pipe: {e}"))?;

    IpcResponse::from_json_line(&response_line)
        .map_err(|e| format!("failed to parse response JSON: {e}"))
}

/// One attempt, no retry loop. An offline service returns an error immediately
/// so the flyout can render its SERVICE OFFLINE state on the next paint.
pub fn send_ipc_request_once(req: &IpcRequest) -> Result<IpcResponse, String> {
    try_send(req)
        .map_err(|e| format!("Cannot connect to Engage Service at {PIPE_NAME}: {e}"))
}
