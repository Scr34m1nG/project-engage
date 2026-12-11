---- MODULE HardwareExecutor ----
\* M2 protocol: one hardware executor serializes every controller write.
\*
\* Actors:
\*   - IPC records a limit change in config under the state lock, releases,
\*     and enqueues a Reconcile command.
\*   - Power records observed power fields and enqueues a Reconcile.
\*   - Stop is the SCM stop request; the executor/process dies after it.
\*   - The executor is ONE worker. Its cycle:
\*       ExPop     acquire the state lock, pop a command, read the desired
\*                 limit and the dirty flag; lock held (phase "popped")
\*       ExUnlock  release the lock (hardware work must run unlocked)
\*       ExWrite   the controller write (phase "applied", hwBusy TRUE)
\*       ExRecord  acquire the lock, record results, clear dirty only when
\*                 the applied value is still what config wants
\*       ExIdle    release the lock, go idle
\*     A clean command (nothing dirty) skips the write: ExSkip.
\*
\* Small model: limits {70, 80}, at most 2 requests per writer. The startup
\* reconcile (config load marks the limit dirty) is the initial queued command.

EXTENDS Naturals, Sequences, TLC

CONSTANTS MaxRequests, LimitVals

VARIABLES
    queue,          \* FIFO of pending Reconcile commands
    exPhase,        \* executor: idle | popped | applied | recording
    workingLimit,   \* limit the in-flight command read at pop time
    cmdWrites,      \* the in-flight command found the limit dirty
    hwBusy,         \* a controller write is executing right now
    hwLimit,        \* limit currently written to hardware
    desiredLimit,   \* latest limit recorded in config
    limitDirty,     \* config changed since the last successful apply
    lockHolder,     \* ServiceState mutex: none | ipc | power | executor
    stopRequested,
    stopped,
    ipcLeft,        \* request budget, bounds the state space
    powerLeft

vars == <<queue, exPhase, workingLimit, cmdWrites, hwBusy, hwLimit,
          desiredLimit, limitDirty, lockHolder, stopRequested, stopped,
          ipcLeft, powerLeft>>

Recon == "reconcile"
None == "none"

TypeOK ==
  /\ \A i \in DOMAIN queue : queue[i] = Recon
  /\ exPhase \in {"idle", "popped", "applied", "recording"}
  /\ cmdWrites \in BOOLEAN
  /\ workingLimit \in LimitVals \cup {0}
  /\ hwBusy \in BOOLEAN
  /\ hwLimit \in LimitVals \cup {0}
  /\ desiredLimit \in LimitVals
  /\ limitDirty \in BOOLEAN
  /\ lockHolder \in {None, "ipc", "power", "executor"}
  /\ stopRequested \in BOOLEAN
  /\ stopped \in BOOLEAN
  /\ ipcLeft \in 0..MaxRequests
  /\ powerLeft \in 0..MaxRequests

Init ==
  /\ queue = <<Recon>>      \* the startup reconcile
  /\ exPhase = "idle"
  /\ cmdWrites = FALSE
  /\ workingLimit = 0
  /\ hwBusy = FALSE
  /\ hwLimit = 0
  /\ desiredLimit = 80
  /\ limitDirty = TRUE
  /\ lockHolder = None
  /\ stopRequested = FALSE
  /\ stopped = FALSE
  /\ ipcLeft = MaxRequests
  /\ powerLeft = MaxRequests

CanWrite == ~stopped /\ ~stopRequested /\ lockHolder = None

\* IPC: validate + record config under the lock, release, enqueue (atomic).
IpcSetLimit(v) ==
  /\ CanWrite
  /\ ipcLeft > 0
  /\ v \in LimitVals
  /\ desiredLimit' = v
  /\ limitDirty' = TRUE
  /\ queue' = Append(queue, Recon)
  /\ ipcLeft' = ipcLeft - 1
  /\ UNCHANGED <<exPhase, workingLimit, cmdWrites, hwBusy, hwLimit,
                 lockHolder, stopRequested, stopped, powerLeft>>

\* Power: update observed fields, enqueue; never changes the desired limit.
PowerEvent ==
  /\ CanWrite
  /\ powerLeft > 0
  /\ queue' = Append(queue, Recon)
  /\ powerLeft' = powerLeft - 1
  /\ UNCHANGED <<exPhase, workingLimit, cmdWrites, hwBusy, hwLimit,
                 desiredLimit, limitDirty, lockHolder, stopRequested,
                 stopped, ipcLeft>>

\* The worker pops a command and reads the desired limit under the lock.
ExPop ==
  /\ exPhase = "idle"
  /\ ~stopRequested
  /\ queue # <<>>
  /\ lockHolder = None
  /\ lockHolder' = "executor"
  /\ exPhase' = "popped"
  /\ workingLimit' = desiredLimit
  /\ cmdWrites' = limitDirty
  /\ queue' = Tail(queue)
  /\ UNCHANGED <<hwBusy, hwLimit, desiredLimit, limitDirty,
                 stopRequested, stopped, ipcLeft, powerLeft>>

\* Lock released; the hardware write happens with no state lock held.
ExUnlock ==
  /\ exPhase = "popped"
  /\ lockHolder = "executor"
  /\ lockHolder' = None
  /\ exPhase' = "popped"
  /\ UNCHANGED <<queue, workingLimit, cmdWrites, hwBusy, hwLimit,
                 desiredLimit, limitDirty, stopRequested, stopped,
                 ipcLeft, powerLeft>>

\* The controller write itself (only if the command found the limit dirty).
ExWrite ==
  /\ exPhase = "popped"
  /\ lockHolder = None
  /\ cmdWrites
  /\ hwBusy' = TRUE
  /\ hwLimit' = workingLimit
  /\ exPhase' = "applied"
  /\ UNCHANGED <<queue, workingLimit, cmdWrites, desiredLimit, limitDirty,
                 lockHolder, stopRequested, stopped, ipcLeft, powerLeft>>

\* A clean command (nothing dirty) finishes without touching hardware.
ExSkip ==
  /\ exPhase = "popped"
  /\ lockHolder = None
  /\ ~cmdWrites
  /\ exPhase' = "idle"
  /\ UNCHANGED <<queue, workingLimit, cmdWrites, hwBusy, hwLimit,
                 desiredLimit, limitDirty, lockHolder, stopRequested,
                 stopped, ipcLeft, powerLeft>>

\* Results recorded under the lock. The dirty flag is cleared only when the
\* applied value is still what config wants; a newer SetLimit keeps its own
\* dirty flag for the next command.
ExRecord ==
  /\ exPhase = "applied"
  /\ hwBusy
  /\ lockHolder = None
  /\ lockHolder' = "executor"
  /\ hwBusy' = FALSE
  /\ limitDirty' = IF desiredLimit = workingLimit THEN FALSE ELSE limitDirty
  /\ exPhase' = "recording"
  /\ UNCHANGED <<queue, workingLimit, cmdWrites, hwLimit, desiredLimit,
                 stopRequested, stopped, ipcLeft, powerLeft>>

\* The worker releases the lock and goes idle.
ExIdle ==
  /\ exPhase = "recording"
  /\ lockHolder = "executor"
  /\ lockHolder' = None
  /\ exPhase' = "idle"
  /\ UNCHANGED <<queue, workingLimit, cmdWrites, hwBusy, hwLimit,
                 desiredLimit, limitDirty, stopRequested, stopped,
                 ipcLeft, powerLeft>>

\* SCM stop: request only; the process dies afterwards.
Stop ==
  /\ ~stopRequested
  /\ stopRequested' = TRUE
  /\ UNCHANGED <<queue, exPhase, workingLimit, cmdWrites, hwBusy, hwLimit,
                 desiredLimit, limitDirty, lockHolder, stopped, ipcLeft,
                 powerLeft>>

\* Process death drops the queue and the worker wherever they are.
StopKill ==
  /\ stopRequested
  /\ ~stopped
  /\ stopped' = TRUE
  /\ queue' = <<>>
  /\ exPhase' = "idle"
  /\ hwBusy' = FALSE
  /\ lockHolder' = None
  /\ UNCHANGED <<workingLimit, cmdWrites, hwLimit, desiredLimit, limitDirty,
                 stopRequested, ipcLeft, powerLeft>>

\* A stopped process has no further behavior: termination is a stutter,
\* not a deadlock. Allowed only once stopped.
Terminated ==
  /\ stopped
  /\ UNCHANGED vars

Next ==
  \/ \E v \in LimitVals : IpcSetLimit(v)
  \/ PowerEvent
  \/ ExPop
  \/ ExUnlock
  \/ ExWrite
  \/ ExSkip
  \/ ExRecord
  \/ ExIdle
  \/ Stop
  \/ StopKill
  \/ Terminated

Spec == Init /\ [][Next]_vars

\* Liveness needs the kill and the in-flight steps to be fair.
Fairness ==
  /\ WF_vars(ExWrite)
  /\ WF_vars(ExRecord)
  /\ WF_vars(StopKill)

FairSpec == Spec /\ Fairness

\* ---- Invariants ----

\* At most one controller write is ever in flight: the single worker holds
\* it between ExWrite and ExRecord, and a write can only start from the one
\* "popped" phase. hwBusy also never overlaps a state-locked phase.
NoConcurrentHardwareWrite ==
  /\ ~(hwBusy /\ exPhase = "popped")
  /\ (hwBusy => exPhase = "applied")

\* The hardware write never runs while any actor holds the state lock.
NoStateLockHeldDuringHardware ==
  hwBusy => lockHolder = None

\* After the process stopped: no worker, no queue, no further writes.
NoHardwareAfterStop ==
  stopped => (exPhase = "idle" /\ ~hwBusy /\ queue = <<>>)

\* Convergence: with the queue drained and the worker idle, the hardware
\* limit equals the latest requested limit. Not promised after a stop-kill:
\* process death may drop a pending command (documented limitation).
QueueDrainsToLatest ==
  (queue = <<>> /\ exPhase = "idle" /\ ~stopped) => hwLimit = desiredLimit

\* Liveness: a requested stop eventually completes.
StopEventually ==
  [](stopRequested => <> stopped)

====
