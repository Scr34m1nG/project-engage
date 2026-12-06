# Bypass Latch Design — 2026-11-18

## Intent

On Acer Nitro (tier `FixedToggleWithHysteresis`), once the battery reaches the
active limit while plugged in, charging stays OFF until the AC adapter is
removed or the limit is changed manually. The charger then powers the laptop
directly; the battery is not used.

## Goals

- Latch bypass at `pct >= target` instead of the current 5% resume band.
- Resume charging only after unplug/replug or a manual limit change.

## Non-goals

- No changes to `NativeVariableLimit` tiers (ASUS/MSI/ThinkPad): their ECs
  already stop charging at the threshold in hardware.
- No UI changes; no persistence of the latch across service restarts.

## Anti-goals

- No polling or timers; everything stays driven by Win32 power events.

## Constraints

- Windows x86_64 only, `windows` crate 0.58, no new dependencies.
- Zero CPU polling is a hard product constraint.

## Approaches considered

1. **Vendor EC bypass mode** — Acer's `BatteryControl` WMI only exposes the
   80% Care Mode ceiling; no true bypass register. Rejected.
2. **Latch in service state (chosen)** — one bool in `ServiceState`, decided
   in the existing event callback. Event-driven, smallest diff.
3. **Periodic re-check thread** — rejected: violates the zero-polling rule.

## Design

- `ServiceState` gains `bypass_latch: bool` (init `false`, in-memory only).
- `hysteresis_action` is replaced by
  `bypass_action(pct, charging, plugged_in, target, latched) -> Option<bool>`:
  - `!plugged_in` → `None` (caller resets the latch);
  - `target >= 100` → `None` (disabling charging on Acer means Care Mode on,
    which would clamp to 80% and fight a 100% target);
  - `latched` → `None` (charging stays off);
  - `pct >= target && charging` → `Some(false)`, caller sets the latch;
  - `!charging` below target → `Some(true)` (initial fill after plug-in);
  - otherwise `None`.
- `set_limit` and `set_one_shot_full` reset the latch so a new limit applies.
- One log line when the latch engages, matching the existing println style.

## Follow-ups (accepted, not in scope)

- After a limit raise clears the latch, charging resumes on the next OS power
  event, not synchronously in the IPC handler (zero-polling constraint; same
  property the old 5% band had).

## Files touched

- `crates/engage-service/src/state.rs` (logic + tests only).

## Left to the builder

- Exact log wording; field/log naming as above.
