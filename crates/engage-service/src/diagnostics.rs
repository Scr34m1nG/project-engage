//! Diagnostics snapshot assembly.
//!
//! The IPC handler copies the bounded event log under the state lock,
//! releases it, and only then reads the service log file or queries the OS —
//! a slow disk or WMI provider must never block hardware control.

use engage_ipc::{AppConfig, BatteryTelemetry, DEFAULT_CONFIG_PATH, DiagnosticsSnapshot};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Service-log lines kept in the snapshot.
pub const SERVICE_LOG_LINES: usize = 50;

static OS_DESCRIPTION: OnceLock<String> = OnceLock::new();

/// OS caption + build, queried once through WMI and cached for the process
/// lifetime. A failed query is reported as an error string, never fabricated.
pub fn os_description() -> String {
    OS_DESCRIPTION
        .get_or_init(|| match engage_hal::wmi_utils::query_os_description() {
            Ok(os) => os,
            Err(e) => format!("OS info unavailable: {e}"),
        })
        .clone()
}

/// `C:\ProgramData\ProjectEngage\service.log` — same path
/// `log_hardware_error` appends to.
pub fn service_log_path() -> PathBuf {
    Path::new(DEFAULT_CONFIG_PATH)
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("service.log")
}

/// Pure snapshot assembly. Versions are pinned at compile time; `os` is
/// injected so the builder is testable without WMI.
pub fn build_snapshot(
    os: &str,
    vendor: &str,
    model: &str,
    capability: &str,
    config: &AppConfig,
    events: Vec<String>,
    service_log: Vec<String>,
    telemetry: Option<BatteryTelemetry>,
) -> DiagnosticsSnapshot {
    DiagnosticsSnapshot {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        service_version: env!("CARGO_PKG_VERSION").to_string(),
        os: os.to_string(),
        vendor: vendor.to_string(),
        model: model.to_string(),
        capability: capability.to_string(),
        config_json: serde_json::to_string(config).unwrap_or_default(),
        events,
        service_log,
        telemetry,
    }
}

/// The last `n` lines of a log file, oldest first. A missing file is an
/// empty log, not an error.
pub fn last_log_lines_at(path: &Path, n: usize) -> Vec<String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].iter().map(|line| line.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn unique_test_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir()
            .join(format!("engage-m4a-diag-{}-{}-{}", std::process::id(), n, tag));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn snapshot_carries_versions_os_controller_config_events_and_log() {
        let telemetry = BatteryTelemetry {
            rate_mw: 0,
            voltage_mv: 16034,
            charge_mw: Some(0),
            discharge_mw: Some(0),
        };
        let snap = build_snapshot(
            "Microsoft Windows 11 (build 26300)",
            "Acer",
            "Nitro AN515-45",
            "FixedToggleWithHysteresis",
            &AppConfig::default(),
            vec!["limit applied 80%".to_string()],
            vec!["[engage-service] Entering Win32 Event Loop".to_string()],
            Some(telemetry),
        );
        assert_eq!(snap.app_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(snap.service_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(snap.os, "Microsoft Windows 11 (build 26300)");
        assert_eq!(snap.vendor, "Acer");
        assert_eq!(snap.model, "Nitro AN515-45");
        assert_eq!(snap.capability, "FixedToggleWithHysteresis");
        assert!(snap.config_json.contains("\"config_version\":2"));
        assert!(snap.config_json.contains("\"active_limit\":80"));
        assert_eq!(snap.events, vec!["limit applied 80%"]);
        assert_eq!(snap.service_log, vec!["[engage-service] Entering Win32 Event Loop"]);
        assert_eq!(snap.telemetry, Some(telemetry));
    }

    #[test]
    fn snapshot_without_telemetry_carries_none() {
        let snap = build_snapshot(
            "Microsoft Windows 11 (build 26300)",
            "Acer",
            "Nitro AN515-45",
            "FixedToggleWithHysteresis",
            &AppConfig::default(),
            Vec::new(),
            Vec::new(),
            None,
        );
        assert_eq!(snap.telemetry, None);
    }

    #[test]
    fn last_log_lines_returns_the_tail_and_tolerates_missing_files() {
        let dir = unique_test_dir("log");
        let log = dir.join("service.log");
        fs::write(&log, "l1\nl2\nl3\n").unwrap();

        assert_eq!(last_log_lines_at(&log, 2), vec!["l2".to_string(), "l3".to_string()]);
        assert_eq!(last_log_lines_at(&log, 10).len(), 3);
        assert!(last_log_lines_at(&dir.join("missing.log"), 50).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
