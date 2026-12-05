# Worker call timing and failure isolation

Status: specified 2026-12-05. Follows the partial diagnosis in
[`standalone-convergence.md`](standalone-convergence.md) ("Diagnosis of the stalled verification")
and the first two steps of its open decision 6. No model call and no paid run is needed.

## Problem

1. The session ledger does not say when a worker call started or ended, so a stalled check
   cannot be located after the fact.
2. In `LocalWorker.run` and `LocalWorker._run_checker`, any guest call that ends without a
   `MENTAT_FINISHED` marker calls `cancel_all()`. That sets the worker's cancelled flag for the
   rest of the process and force-stops the whole worker VM. A check that merely exceeds its own
   time limit ends this way (the guest runner exits 125 with `MENTAT_INCOMPLETE`), so one slow
   check kills every other running check and makes every later worker call fail with
   "operation cancelled".
3. `_Cancellable._execute` waits for its child with no time limit while holding the lock that
   `cancel_all()` and every other `_execute` need.

## Intended behavior

1. **Timing events.** Around each `worker.run` call made for a job's verification commands the
   controller appends two ledger events: `worker_call_started` with `job`, `command`, `head` and
   `at` (wall-clock epoch seconds) before the call, and `worker_call_finished` with the same
   fields plus `status` (the worker result status, or `error` when the call raised) and `seconds`
   (elapsed) after it, also when the call raises. The events are informational: no gate, report
   status or prompt reads them.
2. **Targeted fencing.** When a guest call fails without its completion marker and the remote
   runner is known to have exited by itself — `_CommandFailed` with an exit code other than 255
   (255 is the transport's own failure code) — the worker stops only that call's unit
   (`systemctl stop <unit>`) and then confirms from the host that the unit is not running
   (`ActiveState` is `inactive` or `failed`). When confirmed, the call returns
   `{"status": "incomplete", ...}` as today, the cancelled flag stays clear, the VM keeps
   running, and other calls are unaffected.
3. **Fail closed otherwise.** A host-side timeout, an output overflow, an `OSError`, exit code
   255, or a targeted stop that cannot be confirmed keeps today's behavior: `cancel_all()`,
   including the VM stop and its confirmation. In those cases the remote runner may still be
   alive and able to start the unit later, which only stopping the VM fences.
4. **Bounded cleanup.** `_execute` kills the child's process group and forgets the child under
   the lock, then waits for it outside the lock for at most 10 seconds. A child that cannot be
   reaped in that time does not block other calls or `cancel_all()`.
5. Session-level `cancel_all()` is unchanged.

## Invariants

- No candidate code is left running after a call is reported incomplete: either the unit is
  confirmed stopped from the host, or the VM is stopped and that is confirmed.
- The confirmation never trusts guest output that candidate code can write; it uses a separate
  host-initiated `systemctl` query.
- A call is never reported `succeeded` or `failed` without its completion marker.
- `src/mentat/autonomy.py` stays within its 240,000-byte limit; new controller code lives in a
  sibling module.
- CI stays lean: unit tests with fakes only, no new workflow.

## Regression surfaces

`tests/test_autonomy_runtime.py` (worker cancel and guest-call tests), tests that assert exact
ledger event sequences, the local report and projections that iterate events, and
`tests/test_static_checks.py` (pyright, private-name check).

## Verification

Model-free tests that fail before the change:

- a guest call ending with exit 125 and no marker stops only its unit, leaves the worker usable
  for a following call, and does not stop the VM;
- the same failure with an unconfirmed unit state, and exit code 255, a host timeout and an
  output overflow, each still cancel everything;
- `_execute` returns and releases the lock when the child cannot be reaped;
- a verification job records `worker_call_started` and `worker_call_finished`, including when
  the worker raises.

Then `tests/test_static_checks.py`, `scripts/verify` on macOS and `scripts/verify-worker` on
the Linux worker with no skips, on the exact revision.

## Known limitations

- Targeted fencing does not cover host-side timeouts or transport failures; those still end the
  worker for the session.
- The events time the host call, not the phases inside the guest.

## Implementation evidence

To be recorded.
