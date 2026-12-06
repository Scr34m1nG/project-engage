//! Named Pipe Client for Session 1 UI to communicate with Session 0 Service

use engage_ipc::{IpcRequest, IpcResponse, PIPE_NAME};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::thread;
use std::time::Duration;

/// Single pipe round trip: connect, write one request, read one response.
fn try_send(req: &IpcRequest) -> Result<IpcResponse, String> {
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(PIPE_NAME)
        .map_err(|e| format!("Failed to open pipe: {e}"))?;

    let json_line = req
        .to_json_line()
        .map_err(|e| format!("Failed to serialize request: {e}"))?;

    file.write_all(json_line.as_bytes())
        .map_err(|e| format!("Failed to write to named pipe: {e}"))?;
    file.flush()
        .map_err(|e| format!("Failed to flush pipe: {e}"))?;

    let mut reader = BufReader::new(file);
    let mut response_line = String::new();
    reader
        .read_line(&mut response_line)
        .map_err(|e| format!("Failed to read response from named pipe: {e}"))?;

    IpcResponse::from_json_line(&response_line)
        .map_err(|e| format!("Failed to parse response JSON: {e}"))
}

/// Send an IPC request to engage-service with automatic retry if pipe instance is cycling
pub fn send_ipc_request(req: &IpcRequest) -> Result<IpcResponse, String> {
    let mut last_err = String::new();

    for attempt in 0..10 {
        match try_send(req) {
            Ok(res) => return Ok(res),
            Err(e) => {
                last_err = e;
                thread::sleep(Duration::from_millis(25 * (attempt + 1)));
            }
        }
    }

    Err(format!(
        "Cannot connect to Engage Service at {PIPE_NAME}: {last_err}.\nPlease ensure engage-service is running."
    ))
}

/// One attempt, no retry loop: the 1 Hz telemetry timer uses this so an offline
/// service cannot freeze the flyout for ~1.4 s on every tick.
pub fn send_ipc_request_once(req: &IpcRequest) -> Result<IpcResponse, String> {
    try_send(req).map_err(|e| format!("Cannot connect to Engage Service at {PIPE_NAME}: {e}"))
}
