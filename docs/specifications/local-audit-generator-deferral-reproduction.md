# Generator deferrals over a defect reach reproduction

Status: specified 2026-12-05. Implements
[the decision](../decisions/generator-deferral-is-nominated.md) (owner decision 5 in
[`standalone-convergence.md`](standalone-convergence.md)). Model-free; no paid run.

## Intended behavior

1. When a `generate_verification` job in an enabled local Audit session returns `defer`, and its
   result has a `defects` entry whose `requirement_id` is a requirement of the latest accepted
   checkpoint and whose `summary` is non-empty, the controller queues one
   `generate_audit_reproduction` job. The hint, eligible requirements and everything after
   that job follow the existing reviewer nomination (`autonomy_audit.nominate`), including the
   later authentication of the reproduction's scope.
2. The reproduction is prepared by an author other than the deferring generator, as it is other
   than the nominating reviewers today.
3. The deferral is otherwise unchanged: the inconclusive finding with the generator's summary is
   recorded, and the generator's changes and command requests are discarded. A command request
   is used only as the existing "native requested" hint and is never executed.
4. Nothing is queued when the session is not an enabled Audit, there is no accepted checkpoint,
   the target head is fenced, no defect names a checkpoint requirement, or no requirement is
   eligible. None of these is an error.
5. At most one nomination comes from one generator job, also when its transition is replayed.
6. The verification generation prompt, in an enabled Audit only, carries the nomination
   instruction reviewers already get.

## Invariants

- Reviewer nomination behaves exactly as before.
- A reported bug still requires the full chain ending in `domain_adjudicated`; the generator's
  claim alone is never reported as a bug.
- Hosted and repair sessions are unchanged.
- The generator gains no authority over the specification or the configured checks.
- `autonomy.py` stays within its 240,000-byte limit.

## Regression surfaces

`tests/test_autonomy_audit.py` (nomination and the reproduction chain, scope authentication),
generator-deferral tests in `tests/test_autonomy.py` and `tests/test_autonomy_runtime.py`, prompt
tests, and the local report (a deferral plus a pending or adjudicated reproduction).

## Verification

Model-free tests that fail before the change:

- a generator deferral naming a defect on a checkpoint requirement queues exactly one
  reproduction job, records the deferral finding, and the chain can run to `domain_adjudicated`;
- a defect on an unknown requirement, no defect, a hosted session, and a session without a
  checkpoint each queue none;
- replaying the generator's transition queues no second job;
- the reproduction author differs from the deferring generator;
- the generation prompt carries the nomination instruction only in an enabled Audit.

Then `tests/test_static_checks.py`, `tests/test_boundaries.py`, `scripts/verify` on macOS and
`scripts/verify-worker` on the Linux worker with no skips, on the exact revision.

## Implementation evidence

To be recorded.
