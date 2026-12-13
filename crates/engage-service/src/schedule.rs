//! Daily charge schedule (PRD 5.3). Pure state machine + calendar math.
//!
//! `now_local` is the only clock seam; every other function here is pure and
//! unit-tested. The module never touches hardware, IPC, or files: schedule
//! transitions only mark config/dirty and the M2 hardware executor applies
//! them (see `spec/Schedule.tla` for the checked precedence model:
//! one-shot > manual override > active window > base limit).
//!
//! Calendar conventions: minute-of-day 0..1439, local time; weekday Mon=0
//! .. Sun=6; `days_mask` bit 0 = Monday. An overnight window (end < start)
//! runs past midnight — its morning part belongs to the previous (start) day.

use engage_ipc::ScheduleConfig;
use windows::Win32::System::SystemInformation::GetLocalTime;

pub const MINUTES_PER_DAY: u16 = 1440;
const DAY_MASK_BITS: u8 = 0x7F;

/// The next schedule event. `at_minutes` is the absolute event time in
/// minutes since today's local midnight (day_offset * 1440 + minute of
/// day); callers convert it to a unix epoch via local midnight — never
/// `now + delta`, which mixed bases and drifted a minute early (M8e).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NextEvent {
    pub event: ScheduleEvent,
    pub at_minutes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleEvent {
    Start,
    End,
}

/// What one schedule tick decided. `apply_limit` goes through the normal
/// dirty/reconcile path — never a direct hardware write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleDecision {
    pub window_active: bool,
    pub manual_override: bool,
    pub apply_limit: Option<u8>,
}

fn day_enabled(days_mask: u8, weekday_mon0: u8) -> bool {
    days_mask & (1 << weekday_mon0) != 0
}

fn prev_weekday(weekday_mon0: u8) -> u8 {
    (weekday_mon0 + 6) % 7
}

/// Whether the schedule window covers the given local weekday + minute.
/// Overnight mornings (t < end) belong to the previous (start) day.
pub fn window_covers(weekday_mon0: u8, minutes: u16, cfg: &ScheduleConfig) -> bool {
    if !cfg.enabled || cfg.start_minutes == cfg.end_minutes {
        return false;
    }
    let inside_time = if cfg.start_minutes < cfg.end_minutes {
        minutes >= cfg.start_minutes && minutes < cfg.end_minutes
    } else {
        minutes >= cfg.start_minutes || minutes < cfg.end_minutes
    };
    if !inside_time {
        return false;
    }
    if cfg.start_minutes < cfg.end_minutes {
        day_enabled(cfg.days_mask, weekday_mon0)
    } else if minutes >= cfg.start_minutes {
        // Evening: today's window started.
        day_enabled(cfg.days_mask, weekday_mon0)
    } else {
        // Morning: yesterday's overnight window is still running.
        day_enabled(cfg.days_mask, prev_weekday(weekday_mon0))
    }
}

/// The next start or end event, STRICTLY after the current minute (an event
/// at the current minute is consumed by the tick that fires on it — the
/// window transition itself is decided from `window_covers`, not from this
/// list). Searches the next 8 days. With `manual_override` (a SetLimit
/// cancelled the running window, PRD 5.3) End candidates are skipped: the
/// cancelled window's remainder is dead, so the next armed event is the next
/// Start.
pub fn next_event(
    weekday_mon0: u8,
    minutes: u16,
    cfg: &ScheduleConfig,
    manual_override: bool,
) -> Option<NextEvent> {
    if !cfg.enabled {
        return None;
    }
    let mut best: Option<(u64, ScheduleEvent)> = None;
    for d in 0u8..=7 {
        let wd = (weekday_mon0 + d) % 7;
        if day_enabled(cfg.days_mask, wd) {
            consider(
                &mut best,
                at_minutes_after(d, minutes, cfg.start_minutes),
                ScheduleEvent::Start,
            );
        }
        // An overnight window's morning end belongs to the previous day.
        if !manual_override {
            let end_owner = if cfg.start_minutes < cfg.end_minutes {
                wd
            } else {
                prev_weekday(wd)
            };
            if day_enabled(cfg.days_mask, end_owner) {
                consider(
                    &mut best,
                    at_minutes_after(d, minutes, cfg.end_minutes),
                    ScheduleEvent::End,
                );
            }
        }
    }
    best.map(|(at_minutes, event)| NextEvent { event, at_minutes })
}

/// Absolute event minutes (day_offset * 1440 + minute of day), or None when
/// the event is at or before the current minute on the current day.
fn at_minutes_after(day_offset: u8, now_minutes: u16, event_minutes: u16) -> Option<u64> {
    if day_offset == 0 && event_minutes <= now_minutes {
        return None;
    }
    Some(day_offset as u64 * MINUTES_PER_DAY as u64 + event_minutes as u64)
}

fn consider(
    best: &mut Option<(u64, ScheduleEvent)>,
    candidate: Option<u64>,
    event: ScheduleEvent,
) {
    if let Some(at) = candidate {
        if best.map_or(true, |(d, _)| at < d) {
            *best = Some((at, event));
        }
    }
}

/// One schedule tick: what the window state becomes and which limit (if
/// any) the config wants applied now. `covered` is the time-and-day check
/// (`window_covers`); a manual SetLimit during a window cancels its
/// remainder, so the override keeps the window dead until its time is over,
/// and the next start re-arms.
pub fn decide(
    cfg: &ScheduleConfig,
    window_active: bool,
    manual_override: bool,
    one_shot: bool,
    covered: bool,
) -> ScheduleDecision {
    match (window_active, covered) {
        // Window running: keep it. One-shot may be fighting it; its own
        // revert applies the target (PRD 5.3 precedence).
        (true, true) => ScheduleDecision {
            window_active: true,
            manual_override,
            apply_limit: None,
        },
        // Window time is over (or the schedule was disabled mid-window).
        (true, false) => ScheduleDecision {
            window_active: false,
            manual_override: false,
            apply_limit: if one_shot { None } else { Some(cfg.restore_limit) },
        },
        // Start due: on time, missed (sleep), or a restart inside the window.
        (false, true) => {
            if manual_override {
                // Cancelled window remainder: stays dead until its time is
                // over; the next day's start re-arms.
                ScheduleDecision {
                    window_active: false,
                    manual_override: true,
                    apply_limit: None,
                }
            } else {
                ScheduleDecision {
                    window_active: true,
                    manual_override: false,
                    apply_limit: if one_shot { None } else { Some(cfg.target_limit) },
                }
            }
        }
        // Outside any window. A cancelled window's override dies here.
        (false, false) => ScheduleDecision {
            window_active: false,
            manual_override: false,
            apply_limit: None,
        },
    }
}

/// Boundary validation for SetSchedule. Times are minutes 0..1439, limits
/// must be hardware-valid, the mask must select at least one weekday.
pub fn validate(cfg: &ScheduleConfig) -> Result<(), String> {
    if cfg.start_minutes >= MINUTES_PER_DAY {
        return Err(format!(
            "start_minutes {} is not in 0..1439",
            cfg.start_minutes
        ));
    }
    if cfg.end_minutes >= MINUTES_PER_DAY {
        return Err(format!(
            "end_minutes {} is not in 0..1439",
            cfg.end_minutes
        ));
    }
    if cfg.start_minutes == cfg.end_minutes {
        return Err("start and end must differ (zero-length window)".to_string());
    }
    if !engage_ipc::VALID_LIMITS.contains(&cfg.target_limit) {
        return Err(format!(
            "target_limit {} must be one of 70/80/90/100",
            cfg.target_limit
        ));
    }
    if !engage_ipc::VALID_LIMITS.contains(&cfg.restore_limit) {
        return Err(format!(
            "restore_limit {} must be one of 70/80/90/100",
            cfg.restore_limit
        ));
    }
    if cfg.days_mask == 0 || cfg.days_mask > DAY_MASK_BITS {
        return Err(
            "days_mask must set at least one of bits 0..6 (Mon..Sun)".to_string(),
        );
    }
    Ok(())
}

/// The single clock seam: local weekday (Mon=0..Sun=6), local minute of
/// day, and unix seconds. `GetLocalTime` is DST-aware.
pub fn now_local() -> (u8, u16, u64) {
    unsafe {
        let st = GetLocalTime();
        let weekday_mon0 = (st.wDayOfWeek as u8 + 6) % 7; // Win: 0=Sun..6=Sat
        let minutes = st.wHour as u16 * 60 + st.wMinute as u16;
        let unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        (weekday_mon0, minutes, unix)
    }
}

/// The unix epoch of the next event, computed from the absolute event
/// minutes and local midnight: `local_midnight + at_minutes * 60`. Exact
/// (minute-aligned, :00 seconds) regardless of the current second.
pub fn next_event_unix(
    weekday_mon0: u8,
    minutes: u16,
    unix: u64,
    cfg: &ScheduleConfig,
    manual_override: bool,
) -> Option<u64> {
    let next = next_event(weekday_mon0, minutes, cfg, manual_override)?;
    let local_midnight = (unix / 60) * 60 - minutes as u64 * 60;
    Some(local_midnight + next.at_minutes * 60)
}

/// Unix time of the next event, or 0 when the schedule is off. Used for the
/// IPC status and the initial timer arm.
pub fn next_event_unix_now(cfg: &ScheduleConfig, manual_override: bool) -> u64 {
    let (weekday, minutes, unix) = now_local();
    next_event_unix(weekday, minutes, unix, cfg, manual_override).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Overnight 22:00 -> 07:00 daily, target 80, restore 100.
    fn overnight() -> ScheduleConfig {
        ScheduleConfig {
            enabled: true,
            start_minutes: 1320,
            end_minutes: 420,
            target_limit: 80,
            restore_limit: 100,
            days_mask: 0x7F,
        }
    }

    /// Same-day 10:00 -> 22:00.
    fn same_day() -> ScheduleConfig {
        ScheduleConfig {
            enabled: true,
            start_minutes: 600,
            end_minutes: 1320,
            target_limit: 70,
            restore_limit: 90,
            days_mask: 0x7F,
        }
    }

    #[test]
    fn covers_same_day_window_bounds() {
        let cfg = same_day();
        assert!(!window_covers(0, 599, &cfg)); // 09:59 before
        assert!(window_covers(0, 600, &cfg)); // 10:00 start included
        assert!(window_covers(0, 1319, &cfg));
        assert!(!window_covers(0, 1320, &cfg)); // 22:00 end excluded
    }

    #[test]
    fn covers_overnight_evening_and_morning() {
        let cfg = overnight();
        assert!(window_covers(0, 1320, &cfg)); // Mon 22:00
        assert!(window_covers(0, 1439, &cfg)); // Mon 23:59
        assert!(window_covers(1, 0, &cfg)); // Tue 00:00
        assert!(window_covers(1, 419, &cfg)); // Tue 06:59
        assert!(!window_covers(1, 420, &cfg)); // Tue 07:00 ended
        assert!(!window_covers(1, 600, &cfg)); // Tue 10:00 gap
    }

    #[test]
    fn covers_gates_on_days_mask() {
        let mut cfg = overnight();
        cfg.days_mask = 0x01; // Monday only
        assert!(window_covers(0, 1439, &cfg)); // Mon evening starts it
        assert!(window_covers(1, 120, &cfg)); // Tue morning belongs to Mon
        assert!(!window_covers(1, 1439, &cfg)); // Tue evening: Tuesday off
        assert!(!window_covers(2, 120, &cfg)); // Wed morning: Tuesday off
    }

    #[test]
    fn covers_disabled_or_empty_window_never() {
        let mut cfg = overnight();
        cfg.enabled = false;
        assert!(!window_covers(0, 1439, &cfg));
        let mut empty = overnight();
        empty.start_minutes = empty.end_minutes;
        assert!(!window_covers(0, 1439, &empty));
    }

    #[test]
    fn next_event_daily_start_after_gap() {
        // Monday 09:00, overnight 22:00->07:00 daily: next is tonight's start.
        let n = next_event(0, 540, &overnight(), false).unwrap();
        assert_eq!(n.event, ScheduleEvent::Start);
        assert_eq!(n.at_minutes, 1320);
    }

    #[test]
    fn next_event_overnight_end_in_the_morning() {
        // Tuesday 02:00: the running overnight window (started Monday 22:00)
        // ends TODAY at 07:00 — at_minutes is relative to today's midnight.
        let n = next_event(1, 120, &overnight(), false).unwrap();
        assert_eq!(n.event, ScheduleEvent::End);
        assert_eq!(n.at_minutes, 420);
    }

    #[test]
    fn next_event_skips_disabled_days() {
        let mut cfg = overnight();
        cfg.days_mask = 0x04; // Wednesday only
        // Monday 09:00 -> Wednesday 22:00 start.
        let n = next_event(0, 540, &cfg, false).unwrap();
        assert_eq!(n.event, ScheduleEvent::Start);
        assert_eq!(n.at_minutes, 2 * 1440 + 1320);
    }

    #[test]
    fn next_event_is_strictly_after_now() {
        let cfg = same_day(); // 10:00 -> 22:00
        // At the start minute the start event is consumed; next is the end.
        let n = next_event(0, 600, &cfg, false).unwrap();
        assert_eq!(n.event, ScheduleEvent::End);
        assert_eq!(n.at_minutes, 1320);
        // After the end: the next day's start.
        let n = next_event(0, 1320, &cfg, false).unwrap();
        assert_eq!(n.event, ScheduleEvent::Start);
        assert_eq!(n.at_minutes, 1440 + 600);
    }

    #[test]
    fn next_event_unix_after_window_end_is_next_day_start_exactly() {
        // M8e regression: window 11:17 -> 11:19; after it ended, the next
        // event must be next day 11:17 — the exact minute-aligned event
        // epoch, not a now+delta that drifts a minute early (11:16).
        let cfg = ScheduleConfig {
            enabled: true,
            start_minutes: 677, // 11:17
            end_minutes: 679,   // 11:19
            target_limit: 80,
            restore_limit: 100,
            days_mask: 0x7F,
        };
        // Monday 11:20:30 local; unix modeled so local midnight is epoch 0.
        let unix = 680 * 60 + 30;
        let event_epoch = next_event_unix(0, 680, unix, &cfg, false).unwrap();
        assert_eq!(event_epoch, (1440 + 677) * 60);
        assert_eq!(event_epoch % 60, 0, "event epochs are minute-aligned");
    }

    #[test]
    fn next_event_unix_none_when_disabled() {
        let mut off = overnight();
        off.enabled = false;
        assert_eq!(next_event_unix(0, 540, 1_000_000, &off, false), None);
    }

    #[test]
    fn next_event_none_when_disabled_or_mask_empty() {
        let mut off = overnight();
        off.enabled = false;
        assert_eq!(next_event(0, 540, &off, false), None);
        let mut no_days = overnight();
        no_days.days_mask = 0;
        assert_eq!(next_event(0, 540, &no_days, false), None);
    }

    #[test]
    fn next_event_override_skips_the_cancelled_window_end() {
        // FR-5.3 regression: Monday 22:30, manual SetLimit killed the
        // 22:00->07:00 window. The dead remainder's 07:00 End must NOT be
        // armed; the next Start (Tuesday 22:00) is the next event.
        let n = next_event(0, 1350, &overnight(), true).unwrap();
        assert_eq!(n.event, ScheduleEvent::Start);
        assert_eq!(n.at_minutes, 1440 + 1320);
    }

    #[test]
    fn next_event_without_override_still_arms_the_overnight_end() {
        // Same clock, no override: tonight's window runs to Tuesday 07:00.
        let n = next_event(0, 1350, &overnight(), false).unwrap();
        assert_eq!(n.event, ScheduleEvent::End);
        assert_eq!(n.at_minutes, 1440 + 420);
    }

    #[test]
    fn next_event_override_rearms_next_weeks_start_on_a_limited_mask() {
        // Monday-only mask, Monday 22:30 under override: the next Start is
        // next Monday 22:00 — still a Start, never a dead window's End.
        let mut cfg = overnight();
        cfg.days_mask = 0x01;
        let n = next_event(0, 1350, &cfg, true).unwrap();
        assert_eq!(n.event, ScheduleEvent::Start);
        assert_eq!(n.at_minutes, 7 * 1440 + 1320);
    }

    #[test]
    fn decide_starts_window_when_covered() {
        let d = decide(&overnight(), false, false, false, true);
        assert_eq!(
            d,
            ScheduleDecision {
                window_active: true,
                manual_override: false,
                apply_limit: Some(80)
            }
        );
    }

    #[test]
    fn decide_keeps_window_while_covered() {
        let d = decide(&overnight(), true, false, false, true);
        assert_eq!(d.apply_limit, None);
        assert!(d.window_active);
        assert!(!d.manual_override);
    }

    #[test]
    fn decide_ends_window_when_time_over() {
        let d = decide(&overnight(), true, false, false, false);
        assert!(!d.window_active);
        assert!(!d.manual_override);
        assert_eq!(d.apply_limit, Some(100));
    }

    #[test]
    fn decide_end_under_one_shot_writes_nothing() {
        let d = decide(&overnight(), true, false, true, false);
        assert!(!d.window_active);
        assert_eq!(d.apply_limit, None);
    }

    #[test]
    fn decide_start_under_one_shot_marks_window_without_write() {
        let d = decide(&overnight(), false, false, true, true);
        assert!(d.window_active);
        assert_eq!(d.apply_limit, None);
    }

    #[test]
    fn decide_manual_override_blocks_start_until_time_over() {
        let blocked = decide(&overnight(), false, true, false, true);
        assert!(!blocked.window_active);
        assert!(blocked.manual_override);
        assert_eq!(blocked.apply_limit, None);
        // Time over: the override dies with the cancelled window.
        let cleared = decide(&overnight(), false, true, false, false);
        assert!(!cleared.window_active);
        assert!(!cleared.manual_override);
        assert_eq!(cleared.apply_limit, None);
    }

    #[test]
    fn decide_disabled_ends_active_window_with_restore() {
        let mut off = overnight();
        off.enabled = false;
        let d = decide(&off, true, false, false, false);
        assert!(!d.window_active);
        assert_eq!(d.apply_limit, Some(100));
    }

    #[test]
    fn validate_accepts_a_valid_schedule() {
        assert!(validate(&overnight()).is_ok());
        assert!(validate(&same_day()).is_ok());
    }

    #[test]
    fn validate_rejects_bad_times_limits_and_masks() {
        let mut bad = overnight();
        bad.start_minutes = 1440;
        assert!(validate(&bad).is_err());

        let mut bad = overnight();
        bad.end_minutes = 1440;
        assert!(validate(&bad).is_err());

        let mut bad = overnight();
        bad.start_minutes = 420;
        bad.end_minutes = 420;
        assert!(validate(&bad).is_err());

        let mut bad = overnight();
        bad.target_limit = 85;
        assert!(validate(&bad).is_err());

        let mut bad = overnight();
        bad.restore_limit = 55;
        assert!(validate(&bad).is_err());

        let mut bad = overnight();
        bad.days_mask = 0;
        assert!(validate(&bad).is_err());

        let mut bad = overnight();
        bad.days_mask = 0x80;
        assert!(validate(&bad).is_err());
    }
}
