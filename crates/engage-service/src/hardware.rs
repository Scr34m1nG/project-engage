//! Single hardware executor: every `ChargeController` call happens on this
//! worker. IPC and power events only record state and enqueue `Reconcile`.
//!
//! One `Reconcile` round trip:
//! 1. take the state lock, run the pure decision, snapshot; release;
//! 2. talk to the controller with no lock held;
//! 3. take the lock again and record `last_apply_unix` / `last_error`.
//!
//! Convergence: a command reads the desired limit when it *starts*, so a
//! config change that lands during a hardware call keeps its own dirty flag
//! for the next Reconcile (the record step clears `limit_dirty` only when the
//! applied value is still what config wants). Modeled in `spec/`.

use crate::state::{PowerAction, ServiceState};
use engage_hal::traits::ChargeController;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

pub enum HardwareCommand {
    Reconcile {
        reply: Option<SyncSender<Result<(), String>>>,
    },
}

/// Cloneable handle to the hardware worker. Once the worker is gone,
/// `reconcile` fails with a clear error instead of hanging the caller.
#[derive(Clone)]
pub struct HardwareExecutor {
    tx: mpsc::Sender<HardwareCommand>,
}

impl HardwareExecutor {
    pub fn spawn(state: Arc<Mutex<ServiceState>>, controller: Arc<dyn ChargeController>) -> Self {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for cmd in rx {
                match cmd {
                    HardwareCommand::Reconcile { reply } => {
                        let result = reconcile_once(&state, &controller);
                        if let Some(tx) = reply {
                            let _ = tx.send(result);
                        }
                    }
                }
            }
        });
        Self { tx }
    }

    pub fn reconcile(&self, reply: Option<SyncSender<Result<(), String>>>) -> Result<(), String> {
        self.tx
            .send(HardwareCommand::Reconcile { reply })
            .map_err(|_| "hardware executor unavailable".to_string())
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn reconcile_once(
    state: &Arc<Mutex<ServiceState>>,
    controller: &Arc<dyn ChargeController>,
) -> Result<(), String> {
    // 1. Snapshot + decision under the lock; no controller call inside.
    let (action, limit, was_dirty, pending_stops) = {
        let Ok(mut s) = state.lock() else {
            return Err("state mutex poisoned".to_string());
        };
        let action = s.compute_action();
        (
            action,
            s.config.active_limit,
            s.limit_dirty,
            s.drain_stop_pending,
        )
    };

    // 2. Hardware calls outside the lock. A cancelled drain is stopped before
    // the limit is written, then the decision's own action runs.
    let mut steps: Vec<(&'static str, Result<(), String>)> = Vec::new();
    for _ in 0..pending_stops {
        steps.push((
            "stop_drain_to_threshold",
            controller.stop_drain_to_threshold(),
        ));
    }
    let apply_target = match &action {
        Some(PowerAction::ApplyLimit(l)) => *l,
        _ => limit,
    };
    let apply_attempted = was_dirty || matches!(action, Some(PowerAction::ApplyLimit(_)));
    let apply_result = if apply_attempted {
        let r = controller.apply_limit(apply_target);
        steps.push(("apply_limit", r.clone()));
        Some(r)
    } else {
        None
    };
    match &action {
        Some(PowerAction::SetCharging(enabled)) => steps.push((
            "set_charging_enabled",
            controller.set_charging_enabled(*enabled),
        )),
        Some(PowerAction::StartDrain) => steps.push((
            "start_drain_to_threshold",
            controller.start_drain_to_threshold(),
        )),
        Some(PowerAction::StopDrain) => steps.push((
            "stop_drain_to_threshold",
            controller.stop_drain_to_threshold(),
        )),
        _ => {}
    }

    // 3. Record results under the lock. Every hardware step counts: the
    // reply is Ok only when all steps succeeded; the first error (in apply
    // order) is what IPC reports and what last_error keeps. Protection
    // events (limit applied / hardware error) are recorded here too.
    let mut first_error: Option<String> = None;
    for (operation, result) in &steps {
        if let Err(e) = result {
            crate::log_hardware_error(operation, e);
            if first_error.is_none() {
                first_error = Some(e.clone());
            }
        }
    }
    let primary = first_error.clone().map_or(Ok(()), Err);

    if let Ok(mut s) = state.lock() {
        s.drain_stop_pending = s.drain_stop_pending.saturating_sub(pending_stops);
        if apply_attempted {
            s.last_apply_unix = now_unix();
            // Clear dirty only when the applied value is still what config
            // wants; a newer SetLimit during the hardware call keeps its own
            // dirty flag for the next Reconcile.
            if apply_result.as_ref().is_some_and(|r| r.is_ok())
                && s.config.active_limit == apply_target
            {
                s.limit_dirty = false;
            }
            match &apply_result {
                Some(Ok(())) => s.record_event(format!("limit applied {apply_target}%")),
                Some(Err(e)) => s.record_event(format!(
                    "hardware error: apply_limit {apply_target}% failed: {e}"
                )),
                None => {}
            }
        }
        if !steps.is_empty() {
            s.last_error = first_error;
            for (operation, result) in &steps {
                if let Err(e) = result {
                    s.record_event(format!("hardware error: {operation}: {e}"));
                }
            }
        }
    }

    primary
}

#[cfg(test)]
mod tests {
    use super::*;
    use engage_hal::traits::CapabilityTier;
    use engage_ipc::AppConfig;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::Duration;

    /// Controller fake with an in-flight guard: overlapping calls would bump
    /// `overlaps`, and the `fail_*` flags simulate hardware rejections.
    struct GuardedController {
        in_flight: AtomicBool,
        overlaps: AtomicU32,
        apply_calls: AtomicU32,
        stop_drain_calls: AtomicU32,
        last_applied: AtomicU32,
        fail_apply: AtomicBool,
        fail_charging: AtomicBool,
        fail_drain_stop: AtomicBool,
    }

    impl GuardedController {
        fn new() -> Self {
            Self {
                in_flight: AtomicBool::new(false),
                overlaps: AtomicU32::new(0),
                apply_calls: AtomicU32::new(0),
                stop_drain_calls: AtomicU32::new(0),
                last_applied: AtomicU32::new(0),
                fail_apply: AtomicBool::new(false),
                fail_charging: AtomicBool::new(false),
                fail_drain_stop: AtomicBool::new(false),
            }
        }
    }

    impl ChargeController for GuardedController {
        fn vendor_name(&self) -> &'static str {
            "Fake"
        }
        fn model_name(&self) -> &str {
            "TestModel"
        }
        fn capability_tier(&self) -> CapabilityTier {
            CapabilityTier::FixedToggleWithHysteresis
        }
        fn apply_limit(&self, target_percent: u8) -> Result<(), String> {
            if self
                .in_flight
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                self.overlaps.fetch_add(1, Ordering::SeqCst);
            }
            self.apply_calls.fetch_add(1, Ordering::SeqCst);
            self.last_applied.store(target_percent as u32, Ordering::SeqCst);
            // Real WMI takes long enough that concurrent calls would overlap.
            thread::sleep(Duration::from_millis(20));
            let failed = self.fail_apply.load(Ordering::SeqCst);
            self.in_flight.store(false, Ordering::SeqCst);
            if failed {
                Err("fake hardware failure".to_string())
            } else {
                Ok(())
            }
        }
        fn set_charging_enabled(&self, _enabled: bool) -> Result<(), String> {
            if self.fail_charging.load(Ordering::SeqCst) {
                Err("fake charging failure".to_string())
            } else {
                Ok(())
            }
        }
        fn stop_drain_to_threshold(&self) -> Result<(), String> {
            self.stop_drain_calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_drain_stop.load(Ordering::SeqCst) {
                Err("fake drain stop failure".to_string())
            } else {
                Ok(())
            }
        }
    }

    fn test_state(controller: Arc<GuardedController>) -> Arc<Mutex<ServiceState>> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        Arc::new(Mutex::new(ServiceState {
            controller,
            config: AppConfig::default(),
            config_path: std::env::temp_dir().join(format!(
                "engage-m4a-hw-{}-{}.json",
                std::process::id(),
                n
            )),
            last_battery_pct: 0,
            is_plugged_in: false,
            is_charging: false,
            prev_plugged_in: false,
            bypass_latch: false,
            drain_active: false,
            drain_stop_pending: 0,
            limit_dirty: true,
            last_error: None,
            last_apply_unix: 0,
            events: VecDeque::new(),
            schedule_window_active: false,
            schedule_manual_override: false,
            schedule_next_event_unix: 0,
        }))
    }

    #[test]
    fn concurrent_reconcile_commands_never_overlap_and_converge() {
        let controller = Arc::new(GuardedController::new());
        let state = test_state(controller.clone());
        let executor = HardwareExecutor::spawn(state.clone(), controller.clone());

        // Phase 1: two writers change the config and reconcile concurrently.
        // The worker must process the piled-up commands back to back with no
        // overlapping hardware call, and hardware must end at the config value.
        let mut handles = Vec::new();
        for value in [80u8, 70] {
            let st = state.clone();
            let ex = executor.clone();
            handles.push(thread::spawn(move || {
                // A failed config save (external file lock) must not fail the
                // test: the in-memory dirty flag is what the executor reads.
                let _ = st.lock().unwrap().set_limit_config(value);
                let (tx, rx) = mpsc::sync_channel(1);
                ex.reconcile(Some(tx)).unwrap();
                rx.recv_timeout(Duration::from_secs(5)).unwrap()
            }));
        }
        for handle in handles {
            assert_eq!(handle.join().unwrap(), Ok(()));
        }

        let applies_after_phase1 = controller.apply_calls.load(Ordering::SeqCst);
        {
            let s = state.lock().unwrap();
            assert_eq!(controller.overlaps.load(Ordering::SeqCst), 0);
            assert!(applies_after_phase1 >= 1);
            assert_eq!(
                controller.last_applied.load(Ordering::SeqCst),
                s.config.active_limit as u32
            );
            assert!(!s.limit_dirty);
            assert!(s.last_error.is_none());
            assert!(s.last_apply_unix > 0);
        }

        // Phase 2: two more applies, each guaranteed by a fresh dirty flag.
        for value in [80u8, 70] {
            let _ = state.lock().unwrap().set_limit_config(value);
            let (tx, rx) = mpsc::sync_channel(1);
            executor.reconcile(Some(tx)).unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Ok(()));
        }

        let s = state.lock().unwrap();
        assert_eq!(
            controller.apply_calls.load(Ordering::SeqCst),
            applies_after_phase1 + 2
        );
        assert_eq!(controller.overlaps.load(Ordering::SeqCst), 0);
        assert_eq!(controller.last_applied.load(Ordering::SeqCst), 70);
        assert_eq!(s.config.active_limit, 70);
        assert!(!s.limit_dirty);
    }

    #[test]
    fn failure_sets_last_error_and_keeps_dirty_then_success_clears_both() {
        let controller = Arc::new(GuardedController::new());
        controller.fail_apply.store(true, Ordering::SeqCst);
        let state = test_state(controller.clone());
        let executor = HardwareExecutor::spawn(state.clone(), controller.clone());

        let (tx, rx) = mpsc::sync_channel(1);
        executor.reconcile(Some(tx)).unwrap();
        let reply = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(reply, Err("fake hardware failure".to_string()));

        {
            let s = state.lock().unwrap();
            assert_eq!(s.last_error.as_deref(), Some("fake hardware failure"));
            assert!(s.last_apply_unix > 0);
            assert!(s.limit_dirty, "dirty must survive a failed apply");
        }

        controller.fail_apply.store(false, Ordering::SeqCst);
        let (tx, rx) = mpsc::sync_channel(1);
        executor.reconcile(Some(tx)).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Ok(()));

        let s = state.lock().unwrap();
        assert_eq!(s.last_error, None);
        assert!(!s.limit_dirty);
    }

    #[test]
    fn charging_failure_after_successful_apply_reports_error() {
        let controller = Arc::new(GuardedController::new());
        controller.fail_charging.store(true, Ordering::SeqCst);
        let state = test_state(controller.clone());
        {
            let mut s = state.lock().unwrap();
            // FixedToggle decision: at target while charging -> SetCharging(false)
            s.limit_dirty = true;
            s.last_battery_pct = 80;
            s.is_plugged_in = true;
            s.is_charging = true;
            s.config.active_limit = 80;
            s.bypass_latch = false;
        }
        let executor = HardwareExecutor::spawn(state.clone(), controller.clone());

        let (tx, rx) = mpsc::sync_channel(1);
        executor.reconcile(Some(tx)).unwrap();
        let reply = rx.recv_timeout(Duration::from_secs(5)).unwrap();

        assert_eq!(reply, Err("fake charging failure".to_string()));
        let s = state.lock().unwrap();
        assert_eq!(s.last_error.as_deref(), Some("fake charging failure"));
        assert_eq!(controller.apply_calls.load(Ordering::SeqCst), 1);
        assert_eq!(controller.last_applied.load(Ordering::SeqCst), 80);
        assert!(!s.limit_dirty, "the apply itself succeeded");
        assert!(s.last_apply_unix > 0);
    }

    #[test]
    fn pending_drain_stop_failure_reports_error() {
        let controller = Arc::new(GuardedController::new());
        controller.fail_drain_stop.store(true, Ordering::SeqCst);
        let state = test_state(controller.clone());
        {
            let mut s = state.lock().unwrap();
            // Cancelled drain -> one pending stop; decision yields no action.
            s.limit_dirty = true;
            s.drain_stop_pending = 1;
            s.is_plugged_in = false;
        }
        let executor = HardwareExecutor::spawn(state.clone(), controller.clone());

        let (tx, rx) = mpsc::sync_channel(1);
        executor.reconcile(Some(tx)).unwrap();
        let reply = rx.recv_timeout(Duration::from_secs(5)).unwrap();

        assert_eq!(reply, Err("fake drain stop failure".to_string()));
        let s = state.lock().unwrap();
        assert_eq!(s.last_error.as_deref(), Some("fake drain stop failure"));
        assert_eq!(controller.stop_drain_calls.load(Ordering::SeqCst), 1);
        assert_eq!(controller.apply_calls.load(Ordering::SeqCst), 1);
        assert!(!s.limit_dirty);
        assert_eq!(s.drain_stop_pending, 0);
    }

    #[test]
    fn clean_reconcile_does_not_touch_hardware() {
        let controller = Arc::new(GuardedController::new());
        let state = test_state(controller.clone());
        {
            let mut s = state.lock().unwrap();
            s.limit_dirty = false;
        }
        let executor = HardwareExecutor::spawn(state.clone(), controller.clone());

        let (tx, rx) = mpsc::sync_channel(1);
        executor.reconcile(Some(tx)).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Ok(()));

        assert_eq!(controller.apply_calls.load(Ordering::SeqCst), 0);
        assert!(state.lock().unwrap().last_error.is_none());
    }

    #[test]
    fn one_shot_revert_action_applies_the_previous_limit() {
        let controller = Arc::new(GuardedController::new());
        let state = test_state(controller.clone());
        {
            let mut s = state.lock().unwrap();
            s.limit_dirty = false;
            s.config.active_limit = 100;
            s.config.previous_limit = 80;
            s.config.one_shot_active = true;
        }
        let executor = HardwareExecutor::spawn(state.clone(), controller.clone());

        // Power event drives the battery to full: the decision path produces
        // the revert, and the executor performs the hardware write.
        let (tx, rx) = mpsc::sync_channel(1);
        executor.reconcile(Some(tx)).unwrap();
        let _ = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        {
            let mut s = state.lock().unwrap();
            s.update_power_fields(100, true, true);
        }
        let (tx, rx) = mpsc::sync_channel(1);
        executor.reconcile(Some(tx)).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Ok(()));

        let s = state.lock().unwrap();
        assert_eq!(controller.last_applied.load(Ordering::SeqCst), 80);
        assert_eq!(s.config.active_limit, 80);
        assert!(!s.config.one_shot_active);
        assert!(!s.limit_dirty);
    }
}
