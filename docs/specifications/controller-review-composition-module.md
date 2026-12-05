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
  callers, tests and patches of those methods are unaffected. Module-level `inventory` and `_diff`
  move with the code (as `inventory` and `canonical_diff`) and `autonomy.py` re-exports them under
  their old names. A patch of a module-level name in `autonomy` (`git`, `inventory`, `digest`) no
  longer reaches the moved code; no existing test relies on that.
- No logic, message text, ordering or error type changes.

## Invariants

- The new module does not import `autonomy`, is listed in `VERIFIER_MODULES` and in the
  runtime's execution sources, and uses no other module's private names except the coordinator
  methods it is handed, as `autonomy_audit` does.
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

Implementation: 1caaa7e. `autonomy.py` went from 239,816 to 219,273 bytes. The diff to
`autonomy.py` adds only the import, the two aliases and the five delegating bodies.

Equivalence: the implementer applied the allowed renames to the old bodies and diffed them against
the new module (blank lines only). An independent reviewer compared every moved body line by line
and found no change; the review had no code finding.

Gates on 1caaa7e, 2026-12-05:

- Linux worker `mentat-autonomy`, `scripts/verify-worker` on `git archive 1caaa7e`: 45 passed, no
  skips, 384.06 s.
- macOS, `scripts/verify`: 3,305 passed, 53 skipped in 1,404.14 s, with four xdist workers.
  Two earlier runs with six workers each failed one test,
  `tests/test_pytest_timing.py::test_timing_report_records_phases_outcomes_and_workers[2]`, on its
  own 30-second subprocess limit, with 3,304 passed. The test starts a small pytest run and does
  not touch the moved code; alone it passed three times. Other work on the machine was using
  about two cores during those runs. Both failed logs are kept beside the passing one. The tight
  limit in that test is a separate finding, not fixed here.

Logs: `reports/verify-logs/2026-12-05-review-composition/1caaa7e/`.
