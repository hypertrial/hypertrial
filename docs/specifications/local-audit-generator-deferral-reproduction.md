# Generator deferrals over a defect reach reproduction

Status: specified 2026-12-05. Implements
[the decision](../decisions/generator-deferral-is-nominated.md) (owner decision 5 in
[`standalone-convergence.md`](standalone-convergence.md)). Model-free; no paid run.

## Intended behavior

1. When a `generate_verification` job in an enabled local Audit session returns `defer`, and its
   result has a `defects` entry whose `requirement_id` is a requirement of the latest accepted
   checkpoint and whose `summary` is non-empty, the controller queues one
   `generate_audit_reproduction` job. The checkpoint must be an ancestor of the generated revision
   (`git merge-base`), not necessarily its target: correction rounds are included, that is a retry
   after a failed pre-review check or after a reviewer revision, which generates from its own
   proposal. A generation on an older checkpoint, one that is no longer an ancestor of the generated
   revision, is not nominated. The hint, eligible requirements and everything after that job follow
   the existing reviewer nomination (`autonomy_audit.nominate`), including the later authentication
   of the reproduction's scope.
2. The deferring generator's author id is passed as a prior author of the reproduction, and a
   reproduction returned under a prior author's id is refused. Author ids are per call, so this is a
   guard against a reused id, not proof that the reproduction's author is independent (see Known
   limitations).
3. The deferral is otherwise unchanged: the inconclusive finding with the generator's summary is
   recorded, and the generator's changes and command requests are discarded. A command request
   is used only as the existing "native requested" hint and is never executed.
4. Nothing is queued when the session is not an enabled Audit, there is no accepted checkpoint or
   the checkpoint is not an ancestor of the generated revision, the target head is fenced, no
   defect names a checkpoint requirement, or no requirement is eligible. None of these is an error.
5. At most one nomination comes from one generator job, also when its transition is replayed.
6. The verification generation prompt, in an enabled Audit only, carries the nomination
   instruction reviewers already get.

## Invariants

- Reviewer nomination behaves exactly as before, except that the refusal in item 2 now also applies
  to reviewer-nominated reproductions. It fires only when a prior author's id is reused.
- A reported bug still requires the full chain ending in `domain_adjudicated`; the generator's
  claim alone is never reported as a bug.
- Hosted and repair sessions are unchanged.
- The generator gains no authority over the specification or the configured checks.
- `autonomy.py` stays within its 240,000-byte limit.

## Known limitations

- Author identity is a per-call backend id. The item 2 refusal catches only a reused id. It does not
  establish that the reproduction's author is independent of the generator or of the reviewers in any
  stronger sense. Upgrading needs a stable author identity.

## Regression surfaces

`tests/test_autonomy_audit.py` (nomination and the reproduction chain, scope authentication),
generator-deferral tests in `tests/test_autonomy.py` and `tests/test_autonomy_runtime.py`, prompt
tests, and the local report (a deferral plus a pending or adjudicated reproduction).

## Verification

Model-free tests that fail before the change:

- a generator deferral naming a defect on a checkpoint requirement queues exactly one
  reproduction job, records the deferral finding, and the chain can run to `domain_adjudicated`;
  the same holds for a deferral in a pre-review retry round and in a reviewer-revision round;
- a deferral that also carries changes and command requests is nominated, its changes are
  discarded, and the worker never runs its command;
- an accepted generation that carries a defect is not nominated;
- a deferral on a checkpoint that has moved on is not nominated, and a reproduction whose checkpoint
  moved while it was under review is refused at authentication;
- replaying the generator's transition queues no second job;
- a reproduction returned under the deferring generator's author id is refused;
- the generation prompt carries the nomination instruction only in an enabled Audit.

Guards that pass before the change and keep the new path narrow: a defect on an unknown
requirement, a deferral with no defect, a hosted session with a checkpoint, and a session without a
checkpoint each queue none.

Then `tests/test_static_checks.py`, `tests/test_boundaries.py`, `scripts/verify` on macOS and
`scripts/verify-worker` on the Linux worker with no skips, on the exact revision.

## Implementation evidence

To be recorded.
