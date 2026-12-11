---- MODULE Schedule ----
\* M5 protocol: the daily charge-schedule state machine (PRD 5.3).
\*
\* Compresses two days into four abstract clock slots (0..3): the window
\* starts at slot 1 and ends at slot 3; at most two timer events fire
\* (start, end). The calendar math (overnight windows, days mask, local
\* weekdays, minute precision) is intentionally NOT modeled here — it is a
\* pure Rust function in crates/engage-service/src/schedule.rs with its own
\* unit tests. This model verifies the precedence state machine and the
\* event-driven timer design:
\*
\*   one-shot  >  manual override (current window)  >  active window  >  base limit
\*
\* Actors (all funnel into ONE engine-thread message loop; there is no
\* concurrent writer here by construction):
\*   - Timer   the armed SetTimer fires WM_TIMER at the next start/end; the
\*             tick recomputes from the clock, so an on-time fire and a
\*             missed fire (sleep) are the same action. Resume and service
\*             start re-arm and tick the same way.
\*   - IPC     SetLimit / OneShotOn / OneShotOff.
\*   - Env     plug/unplug, charge/discharge. The EC follows the last
\*             WRITTEN limit (hwLimit), never effectiveLimit directly.
\*   - Executor ApplyWrite is the M2 coalescing write: it reads the CURRENT
\*             effectiveLimit at apply time, so a queued write can never
\*             apply a value older than the latest request (the dirty flag
\*             merges any number of requests into one write).
\*
\* One-shot semantics: while oneShot holds, schedule start/end do not fight
\* it (the window still BEGINS time-wise — windowActive TRUE — but no limit
\* is written); the revert applies the schedule target when the window is
\* still active and un-overridden. A manual SetLimit during a window sets
\* manualOverride for that window, cancels its remainder, and the next day's
\* start re-arms (the override is consumed by the next start). The override
\* is in-memory only.

EXTENDS Naturals, TLC

CONSTANTS LimitVals,     \* {70, 80}
          TargetLimit,   \* 80
          RestoreLimit,  \* 70
          PctVals        \* {78, 80, 82}

VARIABLES
    effectiveLimit,  \* LimitVals ∪ {100}: what config wants now
    manualLimit,     \* last manual SetLimit (one-shot revert baseline)
    oneShot,
    manualOverride,  \* in-memory, current window only, never persisted
    scheduleEnabled,
    windowActive,
    target, restore, \* schedule bounds (SetSchedule re-arm not modeled)
    plugged,
    timer,           \* armed next event: "none" | "start" | "end"
    pct,
    hwLimit,         \* limit written to the EC; charging follows this
    limitDirty,      \* a coalesced hardware write is pending
    clock,           \* abstract slot 0..3 (two days compressed)
    startFired,      \* today's start consumed (on time or missed, once)
    starts           \* window starts this run (SingleActiveSchedule)

vars == <<effectiveLimit, manualLimit, oneShot, manualOverride,
          scheduleEnabled, windowActive, target, restore, plugged, timer,
          pct, hwLimit, limitDirty, clock, startFired, starts>>

Inside == (clock >= 1) /\ (clock < 3)   \* abstract window [slot 1, slot 3)

TypeOK ==
  /\ effectiveLimit \in LimitVals \union {100}
  /\ manualLimit \in LimitVals
  /\ oneShot \in BOOLEAN
  /\ manualOverride \in BOOLEAN
  /\ scheduleEnabled \in BOOLEAN
  /\ windowActive \in BOOLEAN
  /\ target \in LimitVals
  /\ restore \in LimitVals
  /\ plugged \in BOOLEAN
  /\ timer \in {"none", "start", "end"}
  /\ pct \in PctVals \union {100}
  /\ hwLimit \in LimitVals \union {100}
  /\ limitDirty \in BOOLEAN
  /\ clock \in 0..3
  /\ startFired \in BOOLEAN
  /\ starts \in 0..1

Init ==
  /\ effectiveLimit = 80
  /\ manualLimit = 80
  /\ oneShot = FALSE
  /\ manualOverride = FALSE
  /\ scheduleEnabled = TRUE
  /\ windowActive = FALSE
  /\ target = TargetLimit
  /\ restore = RestoreLimit
  /\ plugged = TRUE
  /\ timer = "start"        \* armed at service start
  /\ pct = 78
  /\ hwLimit = 80
  /\ limitDirty = TRUE      \* startup reconcile applies the loaded limit
  /\ clock = 0
  /\ startFired = FALSE
  /\ starts = 0

\* ---- Schedule (timer-driven; on-time fire and missed fire are identical
\* because the tick recomputes from the clock) ----

\* A window begins at its start time regardless of one-shot (its 100% stands
\* until its own revert) or of a stale override (it belonged to the cancelled
\* previous window). Only the limit write is guarded by precedence.
ScheduleStart ==
  /\ timer = "start"
  /\ clock >= 1
  /\ ~startFired
  /\ scheduleEnabled
  /\ starts' = starts + 1
  /\ windowActive' = TRUE
  /\ startFired' = TRUE
  /\ manualOverride' = FALSE
  /\ IF oneShot
     THEN /\ UNCHANGED <<effectiveLimit, limitDirty>>
     ELSE /\ effectiveLimit' = target
          /\ limitDirty' = TRUE
  /\ timer' = "end"
  /\ UNCHANGED <<manualLimit, oneShot, plugged, pct, hwLimit, clock, target,
                 restore, scheduleEnabled>>

\* The window's time is over. One-shot keeps its 100% until its own revert;
\* otherwise the restore limit is applied.
ScheduleEnd ==
  /\ timer = "end"
  /\ windowActive
  /\ clock >= 3
  /\ windowActive' = FALSE
  /\ manualOverride' = FALSE
  /\ IF oneShot
     THEN /\ UNCHANGED <<effectiveLimit, limitDirty>>
     ELSE /\ effectiveLimit' = restore
          /\ limitDirty' = TRUE
  /\ timer' = "start"
  /\ UNCHANGED <<manualLimit, oneShot, plugged, pct, hwLimit, clock,
                 startFired, starts, target, restore, scheduleEnabled>>

\* ---- Manual control ----

\* Manual SetLimit. During a window it wins: the override cancels the rest of
\* the window (no restore at the end) and the next start re-arms. Outside a
\* window it is a plain manual limit. A manual set also cancels one-shot
\* (service semantics: set_limit_config clears one_shot_active).
SetLimit(v) ==
  /\ v \in LimitVals
  /\ manualLimit' = v
  /\ oneShot' = FALSE
  /\ effectiveLimit' = v
  /\ limitDirty' = TRUE
  /\ IF windowActive
     THEN /\ manualOverride' = TRUE
          /\ windowActive' = FALSE
          /\ timer' = "start"
     ELSE /\ UNCHANGED <<manualOverride, windowActive, timer>>
  /\ UNCHANGED <<scheduleEnabled, plugged, pct, hwLimit, clock,
                 startFired, starts, target, restore>>

OneShotOn ==
  /\ ~oneShot
  /\ oneShot' = TRUE
  /\ effectiveLimit' = 100
  /\ limitDirty' = TRUE
  /\ UNCHANGED <<manualLimit, manualOverride, scheduleEnabled, windowActive,
                 target, restore, plugged, timer, pct, hwLimit, clock,
                 startFired, starts>>

\* One-shot revert: the schedule wins if its window is still active and not
\* overridden; otherwise the pre-one-shot manual limit returns.
OneShotOff ==
  /\ oneShot
  /\ oneShot' = FALSE
  /\ IF windowActive /\ ~manualOverride
     THEN effectiveLimit' = target
     ELSE effectiveLimit' = manualLimit
  /\ limitDirty' = TRUE
  /\ UNCHANGED <<manualLimit, manualOverride, scheduleEnabled, windowActive,
                 target, restore, plugged, timer, pct, hwLimit, clock,
                 startFired, starts>>

\* ---- Environment ----

Unplug ==
  /\ plugged' = FALSE
  /\ UNCHANGED <<effectiveLimit, manualLimit, oneShot, manualOverride,
                 scheduleEnabled, windowActive, target, restore, timer, pct,
                 hwLimit, limitDirty, clock, startFired, starts>>

\* Re-evaluate the current window: time-wise nothing changes, no timer is
\* duplicated. (A threshold lost over sleep is restored by Resume — modeled
\* here as the same recompute tick, see ScheduleStart/ScheduleEnd guards.)
Replug ==
  /\ plugged' = TRUE
  /\ UNCHANGED <<effectiveLimit, manualLimit, oneShot, manualOverride,
                 scheduleEnabled, windowActive, target, restore, timer, pct,
                 hwLimit, limitDirty, clock, startFired, starts>>

\* The EC allows charge current only below the WRITTEN limit. Bounded to the
\* 78/80 slots; the 82->100 fill is ChargeFull (keeps pct in its bound).
Charge ==
  /\ plugged
  /\ pct \in {78, 80}
  /\ pct + 2 <= hwLimit
  /\ pct' = pct + 2
  /\ UNCHANGED <<effectiveLimit, manualLimit, oneShot, manualOverride,
                 scheduleEnabled, windowActive, target, restore, plugged,
                 timer, hwLimit, limitDirty, clock, startFired, starts>>

\* One-shot's written 100% lets the battery fill to full.
ChargeFull ==
  /\ plugged
  /\ pct = 82
  /\ hwLimit = 100
  /\ pct' = 100
  /\ UNCHANGED <<effectiveLimit, manualLimit, oneShot, manualOverride,
                 scheduleEnabled, windowActive, target, restore, plugged,
                 timer, hwLimit, limitDirty, clock, startFired, starts>>

Discharge ==
  /\ ~plugged
  /\ pct > 78
  /\ pct' = IF pct = 100 THEN 82 ELSE pct - 2
  /\ UNCHANGED <<effectiveLimit, manualLimit, oneShot, manualOverride,
                 scheduleEnabled, windowActive, target, restore, plugged,
                 timer, hwLimit, limitDirty, clock, startFired, starts>>

\* ---- Executor (M2 protocol): one coalescing write, reads the current
\* desired limit at apply time, so a queued write is never stale. ----

ApplyWrite ==
  /\ limitDirty
  /\ hwLimit' = effectiveLimit
  /\ limitDirty' = FALSE
  /\ UNCHANGED <<effectiveLimit, manualLimit, oneShot, manualOverride,
                 scheduleEnabled, windowActive, target, restore, plugged,
                 timer, pct, clock, startFired, starts>>

\* Abstract time advances; events fire when their slot is due.
TickTimer ==
  /\ clock < 3
  /\ clock' = clock + 1
  /\ UNCHANGED <<effectiveLimit, manualLimit, oneShot, manualOverride,
                 scheduleEnabled, windowActive, target, restore, plugged,
                 timer, pct, hwLimit, limitDirty, startFired, starts>>

Next ==
  \/ ScheduleStart
  \/ ScheduleEnd
  \/ \E v \in LimitVals : SetLimit(v)
  \/ OneShotOn
  \/ OneShotOff
  \/ Unplug
  \/ Replug
  \/ Charge
  \/ ChargeFull
  \/ Discharge
  \/ ApplyWrite
  \/ TickTimer

Spec == Init /\ [][Next]_vars

FairSpec == Spec /\ WF_vars(ApplyWrite)

\* ---- Invariants ----

\* Charging is permitted only below the WRITTEN limit; while a limiting write
\* is in flight the battery may still sit above the newly requested limit
\* (physics cannot un-charge) — the write converges by NoStaleHardwareWrite
\* and the steady-state form below holds once it lands.
NoChargeAboveTarget ==
  plugged /\ (pct < hwLimit) => (pct <= effectiveLimit \/ limitDirty)

NoChargeAboveTargetSteady ==
  ~limitDirty => (plugged /\ (pct < hwLimit) => pct <= effectiveLimit)

OneShotWins ==
  oneShot => effectiveLimit = 100

\* A window is active only between its start and end; a start is never armed
\* while a window is running, and at most one window starts per modeled day.
SingleActiveSchedule ==
  /\ (windowActive => timer = "end")
  /\ (starts <= 1)

\* No queued write applies an older limit: the executor reads
\* effectiveLimit at apply time, so divergence can only exist while a write
\* is pending.
NoStaleHardwareWrite ==
  (hwLimit # effectiveLimit) => limitDirty

\* App-side bound: while a window is active and one-shot is not fighting it,
\* the limit IS the schedule target (a manual override cancels the window
\* instead of overriding it silently).
WindowTargetBound ==
  (windowActive /\ ~oneShot) => effectiveLimit = target

EventuallyApplied ==
  limitDirty ~> (~limitDirty /\ hwLimit = effectiveLimit)

====
