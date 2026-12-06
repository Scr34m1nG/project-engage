# Bypass Latch Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** On Acer Nitro (`FixedToggleWithHysteresis`), once battery reaches the active limit while plugged in, charging stays off until unplug or a manual limit change, so AC powers the system directly.

**Architecture:** One bool `bypass_latch` in `ServiceState`. The existing Win32 power-event callback decides via a pure helper `bypass_action`; the caller applies the action with `set_charging_enabled`. No polling, no new deps.

**Tech Stack:** Rust, `crates/engage-service/src/state.rs` only.

**Spec:** `docs/superpowers/specs/2026-11-18-bypass-latch-design.md`

## Global Constraints

- Windows x86_64 MSVC only; `cargo` from repo root.
- Never add a polling loop or timer; decisions happen only inside the power-event callback.
- This directory is NOT a git repository: replace every "commit" step with a `cargo check` checkpoint.

## Review Focus

- `target == 100` must never latch (Acer "disable charging" means Care Mode on = 80% ceiling, fighting a 100% target) → pinned by `bypass_action_ignores_target_100`.
- At/above target with charging already false must not spuriously enable charging → `bypass_action_does_not_enable_at_target_when_already_off`.
- Latch must not survive an unplug → `bypass_latch_lifecycle_via_handle_power_update`.
- Manual limit change while latched must re-arm charging → `set_limit_resets_bypass_latch`.
- One-shot 100% while latched must re-arm → `set_one_shot_full_resets_bypass_latch`.

---

### Task 1: Latch decision logic

**Files:**
- Modify: `crates/engage-service/src/state.rs:9-15` (add field), `:17-39` (init), `:144-164` (branch), `:167-180` (replace fn)

**Interfaces:**
- Consumes: `CapabilityTier::FixedToggleWithHysteresis`, existing `handle_power_update(pct, plugged_in, charging) -> Option<bool>`.
- Produces: `bypass_action(pct: u8, charging: bool, target: u8, latched: bool) -> Option<bool>`; `ServiceState::bypass_latch: bool`.

- [ ] **Step 1: Write the failing tests** — replace the three `hysteresis_*` tests in the `#[cfg(test)] mod tests` block (state.rs:192-209) with:

```rust
#[test]
fn bypass_action_stops_charging_at_target() {
    assert_eq!(bypass_action(80, true, 80, false), Some(false));
    assert_eq!(bypass_action(90, true, 80, false), Some(false));
}

#[test]
fn bypass_action_does_not_enable_at_target_when_already_off() {
    assert_eq!(bypass_action(80, false, 80, false), None);
}

#[test]
fn bypass_action_fills_below_target_when_not_charging() {
    assert_eq!(bypass_action(76, false, 80, false), Some(true));
    assert_eq!(bypass_action(76, true, 80, false), None);
}

#[test]
fn bypass_action_stays_off_once_latched() {
    assert_eq!(bypass_action(70, false, 80, true), None);
    assert_eq!(bypass_action(70, true, 80, true), None);
}

#[test]
fn bypass_action_ignores_target_100() {
    assert_eq!(bypass_action(100, true, 100, false), None);
    assert_eq!(bypass_action(99, true, 100, false), None);
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p engage-service`
Expected: compile error — `bypass_action` not found.

- [ ] **Step 3: Implement**

Add `pub bypass_latch: bool,` to `ServiceState` (state.rs:9-15) and `bypass_latch: false,` to the `Self { .. }` literal (state.rs:28-34).

Replace the FixedToggleWithHysteresis branch (state.rs:144-161) with:

```rust
// Rule FR-3 / FR-2: FixedToggleWithHysteresis — latch bypass at target
if self.controller.capability_tier() == CapabilityTier::FixedToggleWithHysteresis {
    if !plugged_in {
        self.bypass_latch = false;
        return None;
    }
    let target = self.config.active_limit;
    let action = bypass_action(pct, charging, target, self.bypass_latch);
    match action {
        Some(false) => {
            self.bypass_latch = true;
            println!(
                "[engage-service::state] Bypass: Battery ({}%) >= target ({}%). Charging off until unplug or limit change.",
                pct, target
            );
        }
        Some(true) => println!(
            "[engage-service::state] Bypass: Battery ({}%) < target ({}%). Enabling charge.",
            pct, target
        ),
        None => {}
    }
    return action;
}
```

Replace `hysteresis_action` (state.rs:167-180) with:

```rust
/// Charging decision for FixedToggleWithHysteresis hardware.
/// Once the battery reaches `target` while plugged, charging latches off
/// until the adapter is removed or the limit changes. `plugged_in` is
/// handled by the caller, which resets the latch on unplug.
fn bypass_action(pct: u8, charging: bool, target: u8, latched: bool) -> Option<bool> {
    if target >= 100 || latched {
        return None;
    }
    if pct >= target {
        return if charging { Some(false) } else { None };
    }
    if !charging {
        Some(true)
    } else {
        None
    }
}
```

- [ ] **Step 4: Run tests**

Run: `cargo test -p engage-service`
Expected: all `bypass_*` tests PASS, old `hysteresis_*` gone, `one_shot_*` still PASS.

- [ ] **Step 5: Checkpoint (no git)**

Run: `cargo check --workspace`
Expected: `Finished` with no errors.

### Task 2: Re-arm on manual limit change

**Files:**
- Modify: `crates/engage-service/src/state.rs:85-115` (`set_limit`, `set_one_shot_full`)
- Test: same file, `mod tests`

**Interfaces:**
- Consumes: `ServiceState::bypass_latch` from Task 1.
- Produces: nothing new; both fns keep their existing signatures.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn set_limit_resets_bypass_latch() {
    let mut s = test_state();
    s.bypass_latch = true;
    let _ = s.set_limit(90);
    assert!(!s.bypass_latch);
}

#[test]
fn set_one_shot_full_resets_bypass_latch() {
    let mut s = test_state();
    s.bypass_latch = true;
    let _ = s.set_one_shot_full(true);
    assert!(!s.bypass_latch);
}

#[test]
fn bypass_latch_lifecycle_via_handle_power_update() {
    let mut s = test_state();
    // Hit target while charging -> latch engages, charging off
    assert_eq!(s.handle_power_update(80, true, true), Some(false));
    assert!(s.bypass_latch);
    // Battery drains below target while still plugged -> stays off
    assert_eq!(s.handle_power_update(70, true, false), None);
    assert!(s.bypass_latch);
    // Unplug resets the latch
    assert_eq!(s.handle_power_update(70, false, false), None);
    assert!(!s.bypass_latch);
    // Replug below target -> fill again
    assert_eq!(s.handle_power_update(70, true, false), Some(true));
}
```

Add this helper at the top of `mod tests` (next to the new tests):

```rust
fn test_state() -> ServiceState {
    ServiceState {
        controller: std::sync::Arc::new(
            engage_hal::vendors::acer::AcerController::new("Nitro AN515-45"),
        ),
        config: AppConfig::default(),
        last_battery_pct: 0,
        is_plugged_in: false,
        is_charging: false,
        bypass_latch: false,
    }
}
```

(`AppConfig` is already imported at state.rs:4.)

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p engage-service`
Expected: FAIL — `set_limit`/`set_one_shot_full` do not touch `bypass_latch` yet.

- [ ] **Step 3: Implement**

Add `self.bypass_latch = false;` as the first statement of `set_limit` (state.rs:85-91) and inside both the `if enabled` and `else` arms' common tail of `set_one_shot_full` (state.rs:94-115) — i.e., once after the if/else, before `save_config`.

- [ ] **Step 4: Run tests**

Run: `cargo test -p engage-service`
Expected: all tests PASS.

- [ ] **Step 5: Final checkpoint**

Run: `cargo check --workspace && cargo test -p engage-service`
Expected: `Finished`, all tests pass.
