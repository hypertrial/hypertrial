# The local report lists every open ledger finding

## Problem

`local_report.build` turned a ledger finding into a report gap only when its
status was `inconclusive`. A session can be blocked by `gap_findings` on a
finding with status `gap` or `unsupported`
(`autonomy_final_review.GAP_FINDING_STATUSES`), so a run could be blocked by a
gap while its report said "0 gaps". Both Codex-backend runs on `b146379` failed
item 6 of [`standalone-convergence.md`](standalone-convergence.md) this way.

## Intended behavior

Every ledger finding with one of these statuses becomes one report gap:
`inconclusive`, `unsupported`, `gap`, `awaiting-context`, `revision-requested`.

- The gap's `source` is the status with `-` replaced by `_`, followed by
  `_finding`. `inconclusive_finding` is unchanged.
- The summary is the finding's summary, or its statement. A finding that
  carries a `paths` list has the number of paths appended; the paths
  themselves are not listed.
- Gaps with the same source and summary still appear once.

## Invariants

- Report schema version stays 1; no field is added or removed.
- A finding with any other status is not listed.
- Bugs, questions, report status and exit codes do not change.

## Known limitation

`awaiting-context` and `revision-requested` are intermediate statuses. The
ledger does not mark them resolved when a later batch or revision supersedes
them, so the report can list one that no longer blocks anything. Its source
names the status, so a reader can tell it from a blocking gap.

## Tests

`tests/test_local_report.py`: one finding of each listed status and one of
another status; sources, summaries, the path count and the verdict count.

## Evidence

Recorded below when the gates have run.
