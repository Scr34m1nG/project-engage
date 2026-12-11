//! Battery health cache.
//!
//! The standard ACPI health classes (BatteryStaticData,
//! BatteryFullChargedCapacity, BatteryCycleCount) are read through WMI on a
//! dedicated worker thread — never on the 1 Hz status path and never on the
//! hardware executor. A WMI hang can only stall the worker; the status and
//! executor paths keep running with the last cached sample (or `None` until
//! the first sample lands). The cache refreshes when a sample is missing or
//! older than 60 s; the battery itself is never polled at 1 Hz.

use crate::log_hardware_error;
use engage_hal::wmi_utils::WmiConnection;
use engage_ipc::BatteryHealth;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Cache refresh policy: at most one WMI pass per interval.
const REFRESH_INTERVAL: Duration = Duration::from_secs(60);

/// Computes `health_pct = full / design * 100`, clamped to 0..=100. `None`
/// when either value is missing or design is 0 — never a fabricated number.
pub fn compute_health_pct(design_mwh: Option<u32>, full_mwh: Option<u32>) -> Option<u8> {
    match (design_mwh, full_mwh) {
        (Some(design), Some(full)) if design > 0 => {
            let pct = (full as u64 * 100) / design as u64;
            Some(pct.min(100) as u8)
        }
        _ => None,
    }
}

/// The worker refreshes when the cached sample is missing or at least
/// `max_age` old. Pure so the refresh policy is pinned by tests.
pub fn refresh_needed(last_sample: Option<Instant>, now: Instant, max_age: Duration) -> bool {
    match last_sample {
        None => true,
        Some(last) => now.duration_since(last) >= max_age,
    }
}

/// Shared health cache. `cached()` is a cheap clone for the IPC responses;
/// `request_refresh()` wakes the worker (it still honors the 60 s policy).
#[derive(Clone)]
pub struct HealthCache {
    cache: Arc<Mutex<Option<(Instant, BatteryHealth)>>>,
    tx: SyncSender<HealthCommand>,
}

enum HealthCommand {
    Refresh,
}

impl HealthCache {
    pub fn spawn() -> Self {
        let cache = Arc::new(Mutex::new(None));
        let (tx, rx) = mpsc::sync_channel(1);
        let worker_cache = cache.clone();
        if thread::Builder::new()
            .name("engage-health".to_string())
            .spawn(move || worker(rx, worker_cache))
            .is_err()
        {
            println!("[engage-service::health] worker thread failed to spawn");
        }
        Self { cache, tx }
    }

    /// Cached snapshot; `None` until the worker's first WMI sample.
    pub fn cached(&self) -> Option<BatteryHealth> {
        self.cache
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|(_, health)| *health))
    }

    /// Wake the worker now (on demand); staleness is still policy-checked.
    pub fn request_refresh(&self) {
        let _ = self.tx.send(HealthCommand::Refresh);
    }
}

#[cfg(test)]
impl HealthCache {
    /// Test-only: an empty cache with no worker thread, so unit tests never
    /// touch WMI or the machine's service.log.
    pub fn empty_for_tests() -> Self {
        let (tx, _rx) = mpsc::sync_channel(1);
        Self {
            cache: Arc::new(Mutex::new(None)),
            tx,
        }
    }
}

fn worker(rx: mpsc::Receiver<HealthCommand>, cache: Arc<Mutex<Option<(Instant, BatteryHealth)>>>) {
    loop {
        match rx.recv_timeout(REFRESH_INTERVAL) {
            Ok(HealthCommand::Refresh) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        let stale = match cache.lock() {
            Ok(guard) => refresh_needed(
                guard.as_ref().map(|(instant, _)| *instant),
                Instant::now(),
                REFRESH_INTERVAL,
            ),
            Err(_) => true,
        };
        if stale {
            refresh(&cache);
        }
    }
}

fn refresh(cache: &Arc<Mutex<Option<(Instant, BatteryHealth)>>>) {
    let health = sample_health();
    if let Ok(mut slot) = cache.lock() {
        *slot = Some((Instant::now(), health));
    }
}

/// One WMI pass through the standard ACPI classes. A missing class or
/// property is `None` for that field (never an error, never fabricated); a
/// failed connection is logged once per refresh and yields all-`None`.
fn sample_health() -> BatteryHealth {
    let (design, full, cycles) = match WmiConnection::connect_root_wmi() {
        Ok(conn) => conn.query_battery_health(),
        Err(e) => {
            log_hardware_error("health", &format!("WMI connection failed: {e}"));
            (None, None, None)
        }
    };
    BatteryHealth {
        design_mwh: design,
        full_mwh: full,
        cycle_count: cycles,
        health_pct: compute_health_pct(design, full),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_pct_is_full_over_design_times_100() {
        assert_eq!(compute_health_pct(Some(50_000), Some(41_780)), Some(83));
        assert_eq!(compute_health_pct(Some(60_000), Some(60_000)), Some(100));
    }

    #[test]
    fn health_pct_clamps_to_100_when_full_exceeds_design() {
        assert_eq!(compute_health_pct(Some(50_000), Some(51_000)), Some(100));
    }

    #[test]
    fn health_pct_is_none_when_design_or_full_is_missing() {
        assert_eq!(compute_health_pct(None, Some(41_780)), None);
        assert_eq!(compute_health_pct(Some(50_000), None), None);
        assert_eq!(compute_health_pct(None, None), None);
    }

    #[test]
    fn health_pct_is_none_when_design_is_zero() {
        assert_eq!(compute_health_pct(Some(0), Some(41_780)), None);
    }

    #[test]
    fn refresh_needed_when_missing_or_older_than_max_age() {
        let now = Instant::now();
        assert!(refresh_needed(None, now, Duration::from_secs(60)));
        assert!(refresh_needed(
            Some(now - Duration::from_secs(61)),
            now,
            Duration::from_secs(60)
        ));
        assert!(!refresh_needed(
            Some(now - Duration::from_secs(59)),
            now,
            Duration::from_secs(60)
        ));
        assert!(!refresh_needed(Some(now), now, Duration::from_secs(60)));
    }
}
