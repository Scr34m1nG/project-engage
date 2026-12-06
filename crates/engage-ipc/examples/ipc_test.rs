use engage_ipc::{IpcRequest, IpcResponse, PIPE_NAME};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::thread;
use std::time::Duration;

fn call_ipc(req: &IpcRequest) -> Result<IpcResponse, Box<dyn std::error::Error>> {
    let mut last_err = None;

    for attempt in 0..10 {
        match OpenOptions::new().read(true).write(true).open(PIPE_NAME) {
            Ok(mut pipe) => {
                let line = req.to_json_line()?;
                pipe.write_all(line.as_bytes())?;
                pipe.flush()?;

                let mut reader = BufReader::new(pipe);
                let mut response_str = String::new();
                reader.read_line(&mut response_str)?;

                let res = IpcResponse::from_json_line(&response_str)?;
                return Ok(res);
            }
            Err(e) => {
                last_err = Some(e);
                thread::sleep(Duration::from_millis(30 * (attempt + 1)));
            }
        }
    }

    Err(Box::new(last_err.unwrap()))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("--- Testing IPC: GetStatus ---");
    let res = call_ipc(&IpcRequest::GetStatus)?;
    println!("Response: {:#?}", res);

    println!("\n--- Testing IPC: SetLimit (70%) ---");
    let res = call_ipc(&IpcRequest::SetLimit { percent: 70 })?;
    println!("Response: {:#?}", res);
    assert_eq!(res.active_limit, 70);

    println!("\n--- Testing IPC: SetLimit (90%) ---");
    let res = call_ipc(&IpcRequest::SetLimit { percent: 90 })?;
    println!("Response: {:#?}", res);
    assert_eq!(res.active_limit, 90);

    println!("\n--- Testing IPC: SetOneShotFull (true) ---");
    let res = call_ipc(&IpcRequest::SetOneShotFull { enabled: true })?;
    println!("Response: {:#?}", res);
    assert_eq!(res.active_limit, 100);
    assert!(res.one_shot_active);

    println!("\n--- Testing IPC: SetOneShotFull (false) - should revert ---");
    let res = call_ipc(&IpcRequest::SetOneShotFull { enabled: false })?;
    println!("Response: {:#?}", res);
    assert_eq!(res.active_limit, 90);
    assert!(!res.one_shot_active);

    println!("\n--- Testing IPC: SetLimit back to 80% default ---");
    let res = call_ipc(&IpcRequest::SetLimit { percent: 80 })?;
    println!("Response: {:#?}", res);
    assert_eq!(res.active_limit, 80);

    println!("\n[SUCCESS] All IPC requests succeeded and returned valid hardware and state responses!");
    Ok(())
}
