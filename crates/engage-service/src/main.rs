//! Project Engage - Windows Service Binary Entry Point

use engage_service::{install_service, run_as_service, run_engine, uninstall_service};
use std::env;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();

    if args.contains(&"--console".to_string()) {
        println!("====================================================");
        println!("  PROJECT ENGAGE - CONSOLE DEBUG MODE               ");
        println!("  0% Polling | Event-Driven Win32 Power Notifications");
        println!("====================================================");
        run_engine()?;
        return Ok(());
    }

    if args.contains(&"--install".to_string()) {
        install_service()?;
        return Ok(());
    }

    if args.contains(&"--uninstall".to_string()) {
        uninstall_service()?;
        return Ok(());
    }

    // Default: Run as Windows Service
    run_as_service()?;
    Ok(())
}
