# Failed checks are named, and verification retries fit the session

Status: specified 2026-12-05. Implements owner decision 6 in
[`standalone-convergence.md`](standalone-convergence.md). Model-free; no paid run.

## Problem

In the self-audit on engine d125aef a generated check failed the repository's own lint inside a
configured command. The controller recorded the check as `incomplete`, the same status as an
unavailable worker, and the finding said only "Protected checks did not pass on the proposed
commit". A second proposal's checks were then started with too little session time left and
never finished.

## Decision (owner, 2026-12-05)

A check the generator adds stays a gate for its own proposal. The finding names the failing
command, whether it was configured or generator-added, and whether it failed or could not run.
No controller-side linter.

## Intended behavior

1. **Check status `failed`.** A check record gets status `failed` when the worker result has
   status `failed`, an integer non-zero return code and the checked revision. It stays `passed`
   under today's rule and `incomplete` in every other case. Evidence status is unchanged
   (`passed` only when every check passed), so every gate decides as before.
2. **Findings name the cause.** The three findings "Protected checks did not pass on the proposed
   commit", "Final checks did not pass on the proposed commit" and "Configured Audit checks did
   not pass on the accepted specification commit" keep that sentence and append, for each
   of up to five non-passing checks, the command (as JSON; "a command not shown" when it matches
   the projection's secret or host-path rule; "a long command not shown" when its JSON exceeds 120
   characters; generator text is never cut), its origin (`configured` when it is in the session's configured
   local or worker checks, otherwise `added by the generator`) and `failed with exit code N` or
   `could not run`. At most five checks are listed and the text is bounded. When the cause is not
   a check (source evidence, source case, repair check) the sentence is unchanged.
3. **Retries fit the session.** Before queuing a verification retry after failed pre-review
   checks, the controller compares the session time left with the time the failed round's check
   calls took: the `seconds` of that job's `worker_call_finished` events, which time only the
   worker calls for its verification commands. Generator calls and source checks are not counted.
   When the time left is smaller, no retry is queued and the finding is `inconclusive` with the
   added sentence "No time is left in the session for another round." Events without a numeric
   duration are ignored. When no timing events exist for the job the retry is queued as today.
4. **Generator is told.** The verification generation prompt states that files it adds are run
   through the repository's configured checks, including any linter those checks run.

## Invariants

- No gate becomes weaker: a proposal with any non-passing check is still not reviewed or
  published.
- `failed` is produced only from a worker result that carries a completion marker (the worker
  returns `failed` only then).
- Text added to findings comes from the controller's own records (command argv, return code),
  never from check output.
- Check keys, the pre-review cache and stored evidence shape are unchanged apart from the new
  status value.
- `autonomy.py` stays within its 240,000-byte limit; text building lives in
  `autonomy_final_review.py`.

## Regression surfaces

Every reader of a check's `status` (`autonomy_final_review.check_summary`, cited-evidence
summaries, projections, `local_report.py`), tests that assert the exact finding sentences, the
verification prompt snapshot tests, and the retry tests in `tests/test_autonomy.py` and
`tests/test_autonomy_feedback_continuity.py`.

## Verification

Model-free tests that fail before the change:

- a worker `failed` result yields check status `failed` and a finding naming the command, its
  origin and the exit code; an unavailable worker yields `incomplete` and "could not run";
- a generator-added command is labelled as such and a configured one as configured;
- a retry is not queued, and the finding is inconclusive with the added sentence, when the time
  left is shorter than the failed round; it is queued when the time suffices or no timing exists;
- the generation prompt contains the new sentence.

Then `tests/test_static_checks.py`, `tests/test_boundaries.py`, `scripts/verify` on macOS and
`scripts/verify-worker` on the Linux worker with no skips, on the exact revision.

## Known limitations

- Generator, source-check and repair-witness replay (`verify_repair`) time are not counted by the retry rule. A retry can therefore start
  with too little session time, and the deadline then ends that round partial: the session ends
  without a verdict for it.
- After a crash between recording the pre-review finding and finishing its transition, a replay
  with less time left can record a transition-error finding beside a live retry.
- The rule falls back to an unbounded retry when timing events are missing for the failed job,
  for example for sessions recorded before the events existed or when the ledger write failed.

## Implementation evidence

Implementation: d31b4ba, 01684d0 and 16a57ba. Verified revision: 16a57ba. `autonomy.py` is
220,811 bytes.

Gates on 16a57ba, 2026-12-05:

- Linux worker `mentat-autonomy`, `scripts/verify-worker` on `git archive 16a57ba`: 45 passed, no
  skips, 170.81 s.
- macOS, `scripts/verify` (offline, four xdist workers, `--dist=worksteal`): 3,320 passed,
  53 skipped (Linux-only and optional-toolchain cases) in 1,256.88 s.

Review: two rounds by an independent reviewer. Round one found no weakened gate; it found that a
generator command could be worded to read as a configured check, that a command matching the
projection's private-text rule dropped the whole finding summary, and that the retry rule counts
check time only (recorded under Known limitations). Round two found that cutting a long command
could remove the controller's own label; 16a57ba replaces any over-long command with a fixed
placeholder and cuts nothing. That last fix was prescribed by the reviewer, read by the
maintainer, and not reviewed a third time.

Logs: `reports/verify-logs/2026-12-05-check-status/16a57ba/`.
