# One guest command at a time, and structured deferrals as questions

Two defects held back the Mentat self-audit on engine `fa83851`
([`standalone-convergence.md`](standalone-convergence.md), items 3 and 5).

## 1. A configured check was killed for lack of memory

### Problem

In both self-audits on the Codex backend, the configured-checks job and the
pre-review job each started `scripts/verify` in the worker on the same
revision within 15 s. One copy ended after about 345 s with "command did not
complete". The worker VM's journal for the run on `fa83851` names the cause:
the unit recorded in the ledger (`mentat-job-328200c0…`) "Failed with result
'oom-kill'" at a memory peak of 3.0 GiB, while the other copy peaked at
3.2 GiB. The VM has 6 GiB and no swap; each unit may use up to 4 GiB
(`MemoryMax=4G`), so two cannot be guaranteed to fit.

### Intended behavior

`LocalWorker` runs one guest command at a time. A second `run`, trusted
checker run or witness replay on the same worker waits until the first has
finished. Results, timeouts, fencing and cancellation of each command are
unchanged.

### Invariants

- The time limit of a command starts when the command starts, not while it
  waits.
- A call that is waiting when the worker is cancelled does not start its
  command; it returns `incomplete` as a cancelled call did before.
- The tool-version query and the diagnostics are not serialized.

### Known limitations

- `worker_call_started` to `worker_call_finished` now includes the wait, so
  recorded check seconds can exceed the command's own time. The retry budget
  of a failed pre-review round uses those seconds and becomes more cautious.
- The lock is per `LocalWorker` object. Two sessions that share one VM can
  still run two commands at once.
- Checks that used to overlap now run in sequence, so a session with several
  check jobs takes longer.

## 2. A structured deferral was not listed as a question

### Problem

`local_report.build` skipped a deferral whose text is a JSON object. Final
source reviewers answer in a structured form (`{"schema_version": 2,
"findings": "…", …}`), so their deferrals reached the report only as the gap
"review deferred". Item 5 of the criterion asks for deferrals without a defect
to be listed as open questions.

### Intended behavior

A deferral whose text is a JSON object becomes a question whose text is the
object's `findings` string. An object without a `findings` string yields no
question, as before. Plain-text deferrals are unchanged. Redaction and
de-duplication of questions are unchanged.

### Invariants

- Report schema version stays 1.
- No JSON syntax reaches a question.

## Tests

- `tests/test_autonomy_runtime.py::test_guest_commands_run_one_at_a_time`:
  three concurrent `run` calls never overlap in the guest and all succeed.
- `tests/test_local_report.py::test_a_structured_deferral_asks_its_findings`.

## Evidence

Recorded below when the gates have run.
