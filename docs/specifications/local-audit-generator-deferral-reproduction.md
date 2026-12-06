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
   the checkpoint is not an ancestor of the generated revision, the generated head or the session
   head is fenced, no defect names a checkpoint requirement, or no requirement is eligible. None of
   these is an error.
5. At most one nomination comes from one generator job, also when its transition is replayed. A
   replay after the checkpoint has moved does not nominate again.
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
- a reproduction whose checkpoint moved to a valid descendant while it was under review is refused at
  authentication with "Audit reproduction scope is stale or no longer authorized";
- replaying the generator's transition queues no second job, also after the checkpoint has moved;
- a generated head or session head that is fenced queues nothing;
- a generator whose transition is stale is refused at authentication with "Audit verification
  nomination changed";
- a reproduction returned under the deferring generator's author id is refused;
- the generation prompt carries the nomination instruction only in an enabled Audit.

Guards, which check that the new path stays narrow and are not fail-before tests for the change: a
defect on an unknown requirement, a deferral with no defect, a hosted session with a checkpoint, a
session without a checkpoint, and a deferral on an older checkpoint (no longer an ancestor of the
generated revision) each queue none. The older-checkpoint case guards the ancestry rule; it does not
show the change from target equality to ancestry, which the correction-round tests cover. A generated
head that is fenced is a guard too: it is refused by the existing check, while the session-head
fence is new.

Then `tests/test_static_checks.py`, `tests/test_boundaries.py`, `scripts/verify` on macOS and
`scripts/verify-worker` on the Linux worker with no skips, on the exact revision.

## Implementation evidence

Implementation: a3374a7, 81be37f and 11a234f. Verified revision: 11a234f. `autonomy.py` is
220,999 bytes.

Gates on 11a234f, 2026-12-06:

- Linux worker `mentat-autonomy`, `scripts/verify-worker` on `git archive 11a234f`: 45 passed, no
  skips, 170.63 s.
- macOS, `scripts/verify` (offline, four xdist workers, `--dist=worksteal`): 3,339 passed,
  53 skipped (Linux-only and optional-toolchain cases) in 1,238.90 s.

Review: two rounds by an independent reviewer. Round one found reviewer nomination unchanged and
the generator scope authentication sound, and found that correction-round deferrals were never
nominated (fixed in 81be37f with the ancestry rule). Round two found no blocking production
defect: the reproduction runs on the session head, never on the generator's commit. It asked for
a stronger moved-checkpoint test, tests for two refusal branches, one nomination per generator
job on replay after a checkpoint move, and no error on a fenced session head (11a234f). The
implementer removed each new guard in turn and saw its test fail. 11a234f was read by the
maintainer and not reviewed a third time.

Separate finding, not fixed: reviewer nomination with a fenced session head still ends in a
transition-error finding.

Logs: `reports/verify-logs/2026-12-06-generator-nomination/11a234f/`.
