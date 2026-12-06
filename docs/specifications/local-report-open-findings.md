# The local report lists every open ledger finding

## Problem

`local_report.build` turned a ledger finding into a report gap only when its
status was `inconclusive`. A session is blocked by `gap_findings` on a finding
whose status is in `autonomy_final_review.GAP_FINDING_STATUSES`
(`inconclusive`, `unsupported`, `gap`; no writer produces `unsupported` for a
finding today), so a run could be blocked by a `gap` finding while its report
said "0 gaps". Both Codex-backend runs on `b146379` failed item 6 of
[`standalone-convergence.md`](standalone-convergence.md) this way.

## Intended behavior

- A ledger finding with status `inconclusive`, `unsupported` or `gap` becomes
  one report gap, whatever the session status.
- A finding with status `awaiting-context` or `revision-requested` becomes one
  report gap unless the session status is `completed`. These are intermediate
  statuses that the ledger never marks resolved; a completed session left
  nothing open, so there they are stale.
- The gap's `source` is the status with `-` replaced by `_`, followed by
  `_finding`. `inconclusive_finding` is unchanged.
- The summary is the finding's summary, or its statement, redacted as before.
- Gaps with the same source and summary still appear once.

## Invariants

- Report schema version stays 1; no field is added or removed.
- A finding with any other status, or a status that is not a string, is not
  listed and does not stop the report from being written.
- Bugs, questions, report status and exit codes do not change.
- The blocking set in `local_report` equals `GAP_FINDING_STATUSES`; a test
  pins it.

## Known limitations

- In a session that is not `completed` (blocked, paused, failed, stopped) the report can list an intermediate
  finding that a later batch or revision superseded. Its source names the
  status, so a reader can tell it from a blocking gap.
- The number of paths a finding carries is not shown: the session projection
  does not carry `paths`.

## Tests

`tests/test_local_report.py::test_every_open_ledger_finding_is_a_gap`: one
finding of each listed status, one of another status and one with a
non-string status, in a blocked and in a completed session.

## Review

Independent review of `1891753` found: a path count that could never appear
(removed), intermediate findings inflating the gap count of a completed
session (now excluded there), a possible crash on a non-string status (fixed),
the status set copied by hand (pinned by a test), and a stale sentence in the
decision record (updated).

The re-review of `704bc66` found each finding resolved and no new defect. It
noted that the intermediate statuses are suppressed only in a `completed`
session; that is the first known limitation above.

## Evidence

Revision `704bc66` (the later commit changes only this document), 2026-12-06.
Logs: `reports/verify-logs/2026-12-06-report-open-findings/704bc66/`.

- Linux worker (`mentat-autonomy`), `scripts/verify-worker` on a `git archive`
  of the revision: 45 passed, no skips, 257.27 s.
- macOS, `scripts/verify` with `PYTEST_XDIST_AUTO_NUM_WORKERS=4`, offline:
  3,415 passed, 53 skipped, 1,221.89 s.
- Not yet shown on a real run: the repeat of both Codex-backend audits is
  recorded in [`standalone-convergence.md`](standalone-convergence.md).
