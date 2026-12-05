# Review composition moves out of the controller module

Status: specified 2026-12-05. No behavior change.

## Why

`src/mentat/autonomy.py` is 239,816 bytes and `tests/test_autonomy_final_sources.py` refuses it
above 240,000. The two decided changes in
[`standalone-convergence.md`](standalone-convergence.md) (decisions 5 and 6) both add controller
code.

## Intended behavior

- The review-composition code — `Coordinator._review_records`, `_review_blob`,
  `_check_sibling_specification`, `_review_composition` and `_review_cohort` — moves to a new
  sibling module `src/mentat/autonomy_review_composition.py` as public free functions that take
  the coordinator as their first argument, the pattern `autonomy_audit.execute(self, job, deadline)`
  already uses.
- `Coordinator` keeps methods with the same names and signatures that delegate in one line, so
  callers, tests and monkeypatches are unaffected.
- No logic, message text, ordering or error type changes.

## Invariants

- The new module does not import `autonomy`, is listed in `VERIFIER_MODULES`, and uses no other
  module's private names.
- `autonomy.py` ends at or below 225,000 bytes.
- Verifier digest and execution identity change, as for every module move; sessions in flight
  must restart.

## Verification

- The existing suite passes unchanged, including the tests that patch `autonomy.git`.
- A before/after comparison: for the review-composition tests' fixtures, the moved functions
  return equal values and raise the same errors as the old methods.
- `tests/test_static_checks.py`, `tests/test_boundaries.py`, `tests/test_verifier_digest.py`,
  then `scripts/verify` on macOS and `scripts/verify-worker` on the Linux worker with no skips.

## Implementation evidence

To be recorded.
