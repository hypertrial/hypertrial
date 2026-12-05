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
   (elapsed) after it, also when the call raises. The verification retry rule reads the
   `worker_call_finished` seconds of a failed pre-review round (see
   [`local-audit-check-status.md`](local-audit-check-status.md)); no gate, report status or prompt
   reads them. When those events are missing, that rule retries as it did before.
2. **Targeted fencing.** When a guest call fails without its completion marker and the trusted
   runner reported its own exit — `_CommandFailed` with exit code 125 and a stderr line
   `MENTAT_INCOMPLETE:<unit>:` (the runner prints it and exits 125 only after its command has
   returned). A local exit code alone does not prove this: it is `limactl`'s status, which is
   -9 when killed locally and unknown when the connection drops, and the runner may still start the
   unit later. The worker stops only that call's unit
   (`systemctl stop <unit>`) and then confirms from the host that the unit is not running
   (`ActiveState` is `inactive` or `failed`). When confirmed, the call returns
   `{"status": "incomplete", ...}` as today, the cancelled flag stays clear, the VM keeps
   running, and other calls are unaffected.
3. **Fail closed otherwise.** A host-side timeout, an output overflow, an `OSError`, any other exit
   code (including 255, the transport's own failure code, and negative codes), a missing runner line,
   or a targeted stop that cannot be confirmed keeps today's behavior: `cancel_all()`,
   including the VM stop and its confirmation. In those cases the remote runner may still be
   alive and able to start the unit later, which only stopping the VM fences.
4. **Bounded cleanup.** `_execute` kills the child's process group and forgets the child under
   the lock, then waits for it outside the lock for at most 10 seconds. A child that cannot be
   reaped in that time does not block other calls or `cancel_all()`.
5. Session-level `cancel_all()` is unchanged.
6. **Runner status lines.** Each status line the guest runner writes (`MENTAT_INCOMPLETE`,
   `MENTAT_FINISHED`, `MENTAT_BOOTSTRAP_FAILED`) starts its own line. The runner shares stderr with
   the candidate, whose last output may lack a newline, and the host's line-based checks must still see it.
7. **Retried VM stop.** A VM stop that cannot be confirmed is remembered. Every later `cancel_all()`
   retries it, even after the unit was discarded and no unit is registered.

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
- A runner that fails before it reports (for example an assertion in the guest runner) prints no
  `MENTAT_INCOMPLETE` line and still stops the VM.
- The events time the host call, not the phases inside the guest.
- `_Cancellable.cancel_all`'s own killpg loop still handles only ProcessLookupError, so an EPERM there
  stops the loop before the remaining children are killed. Follow-up.
- The integration API has no name for the two new event kinds (its allowlist omits them), so it
  surfaces them as generic `state_changed` notices with `kind` unavailable.

## Implementation evidence

Implementation: commits 4ef262d, 05fb1ee and eb4c382. Verified revision: eb4c382.

Fail-before: against c86f8ff the fenced-call, reap and ledger tests fail; against 4ef262d the three
rows the first condition wrongly fenced and the ledger-suppression case fail; against 05fb1ee
`test_runner_status_lines_start_on_their_own_line` and
`test_unconfirmed_vm_stop_is_retried_by_a_later_cancel` fail. The EPERM test guards a branch that
landed in 05fb1ee.

Gates on eb4c382, 2026-12-05:

- macOS, `scripts/verify` (offline, six workers, `--dist=worksteal`): 3,303 passed, 53 skipped
  (Linux-only proof-checker and worker cases) in 993.07 s.
- Linux worker `mentat-autonomy`, `scripts/verify-worker` on `git archive eb4c382`: 45 passed,
  no skips, 340.61 s.

Live check on the worker VM at eb4c382, model-free, three `LocalWorker.run` calls in one process:
a command that writes unterminated text to stderr and exits 3 returned `failed` with return code 3;
a command that writes unterminated text and exceeds a 20-second limit returned `incomplete` after
21.9 s with the cancelled flag clear; the next command succeeded and the VM was still `Running`.

Review: two rounds by an independent reviewer. Round one found that an exit code alone did not
prove the guest runner had exited (fixed in 05fb1ee). Round two found the unterminated-line case,
the unconfirmed VM stop that was never retried and the unit-snapshot race (fixed in eb4c382). The
three fixes in eb4c382 were prescribed by the reviewer and were not reviewed a third time.

Logs: `reports/verify-logs/2026-12-05-worker-isolation/eb4c382/`.
