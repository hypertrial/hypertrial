# Verified bug regressions

Base revision `9be1fa55ed2025e8ed98e2c9b66f969f320de134`.

## Accepted behavior

| Audit finding | Behavior and regression |
| --- | --- |
| BUG-001 | An unconfigured suite with a standalone pytest function and a `unittest.TestCase` uses pytest and surfaces failures in either style, including legacy `test*.py` filenames. Existing explicit configuration and import detection retain precedence. |
| BUG-002 | Prefer a literal Makefile `check` or `test` rule even when its declaration names multiple targets. Discovery reads rules without evaluating the Makefile. Assignments and recipe lines do not count as rules. |
| BUG-003 | A valid completed run with neither a snapshot nor an interrupted-prune directory consumes no snapshot bytes. Admission retains its report and state. Active, ambiguous, or partially pruned runs retain their conservative charge. |
| BUG-004 | Both protected-worker and release gates refuse skipped fixtures under colored or suppressed terminal summaries. A missing or unreadable structured test result fails the gate. Preserve the handling of expected failures and unsuccessful pytest invocations. |
| BUG-005 | Expired leases, resumed sessions, explicit failures, and aggregate admission use the same pinned `max_attempts`. Legacy rows without the pin keep the default of three. Preserve claim transactions and active-attempt fencing. |
| BUG-006 | Local metering compares exact billed token costs with the cap. A new call is refused at equality. Preserve JSON dollar fields and settlement of already in-flight calls. |
| BUG-007 | Scoped bridge comparisons recheck both manifest digests before returning and refuse a missing or changed record. Rechecking the manifest and receipt does not reread artifacts. Existing v1 response format is preserved. |
| BUG-008 | Conventional nested `unittest` packages under `tests/` are discovered. Discovery retains bounded reads, avoids linked directories, and preserves the explicit-command and missing-check paths. |

## Verification

Reproduce the eight failures on the base behavior with regression fixtures and
rerun them after the fixes. Run focused tests, independent review, `scripts/verify`,
and `scripts/verify-worker` on the dedicated Linux checker. Record the checked
revision and outcomes along with any unavailable prerequisites. Verify the hosted
syntax and whitespace check locally when working without a published branch.
