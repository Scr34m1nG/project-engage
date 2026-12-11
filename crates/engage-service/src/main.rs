//! Project Engage - Windows Service Binary Entry Point
//!
//! Modes:
//!   --install    register (or repair) and start the service via the SCM API
//!   --start      start the installed service
//!   --stop       stop the installed service
//!   --uninstall  stop and delete the installed service
//!   --console    run the engine in a console for debugging (Q-9)
//!   (default)    run as the Windows Service

use engage_service::{
    install_service, run_as_service, run_engine, start_service, stop_service, uninstall_service,
};
use std::env;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();

    if args.iter().any(|arg| arg == "--console") {
        run_engine()?;
        return Ok(());
    }

    if args.iter().any(|arg| arg == "--install") {
        let service_exe: PathBuf = env::current_exe()?;
        install_service(&service_exe)?;
        return Ok(());
    }

    if args.iter().any(|arg| arg == "--start") {
        start_service()?;
        return Ok(());
    }

    if args.iter().any(|arg| arg == "--stop") {
        stop_service()?;
        return Ok(());
    }

    if args.iter().any(|arg| arg == "--uninstall") {
        uninstall_service()?;
        return Ok(());
    }

    // Default: Run as Windows Service
    run_as_service()?;
    Ok(())
}
