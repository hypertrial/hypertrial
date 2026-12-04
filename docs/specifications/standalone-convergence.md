# Standalone convergence

The standalone milestone is that `mentat check` alone, with no Cockpit and no
changes to Mentat during the run, converges on a pinned application and then on
Mentat itself. This file defines "converged", fixes the run parameters, and
records each qualifying run. A fresh agent can resume from this file.

## Criterion

A standalone run has converged when all six hold:

1. The CLI exits 0 and `.mentat/report.json` has `status: "complete"`.
2. Both specification reviewers accepted one specification revision.
3. Every configured check ran in the worker on that accepted revision and passed.
4. The session checkpoint's `blocked_by` is empty or a subset of
   `deferred_decisions` and `gap_findings`. `unresolved_claims` or a failed job
   means the run has not converged.
5. Every verification deferral that names an application defect led to a
   reviewed reproduction and an adjudication, confirmed or rejected. Deferrals
   without a defect are listed here as open questions.
6. The report records the findings: bugs, questions and gaps.

A durable status of `blocked` is acceptable under items 4 and 5. `blocked` means
unresolved work or gaps ([integration-v1](../integration-v1.md)), a reviewer
deferral that nominates a defect stays recorded by design
([formal gaps decision](../decisions/formal-gaps-are-recorded-not-deferred.md)),
and the report and exit code treat `blocked` and `completed` alike. The owner
approved this reading on 2026-12-04. It replaces "completed verification" in
[the reproduction-revision specification](local-audit-reproduction-revision.md).

## Run parameters

- Engine: one frozen revision, held in a separate clean checkout on `PYTHONPATH`.
  Any engine change requires the application run to be repeated before the
  self-audit.
- Application: Titanic v24 source `a2ac44a1c89bd803dbe209d78e994fa0c9d8f2c7`,
  the existing 22-file scope and check overlay, `--cost-cap 2 --time 1800`.
- Self-audit: a clean Mentat checkout, `--cost-cap 2 --time 3600`. The longer
  limit covers the configured checks, which took about 570 and 590 seconds in
  the model-free preflight.
- Both: fresh state, `--no-open --keep-snapshot`, model `gpt-6.1-terra`, no prior
  findings supplied.
- Budget approved 2026-12-04: at most three further paid runs. A run that stops
  on the cap, the time limit or a failure is diagnosed before any retry.
- A defect that Mentat finds in Mentat is an output to record, not a failure.
  A defect in the engine that prevents convergence is fixed through the normal
  lifecycle, and the fixed engine is then re-qualified.

Private application content stays out of this repository. Records below hold
revisions, counts, cost and time only. Retained private evidence is under
`reports/verify-logs/2026-12-04-standalone/` beside the checkouts.

## Recorded runs

Engine `64361ea884e18c5f3f2acd96182b67f1e65eef8a` for all three. Its tree is
identical to merge commit `518f6b6e21945d97ad7a121736183c8dc8425cd5`.

| Run | Accepted spec | Configured checks | Claims | Findings | `blocked_by` | Cost, time | Converged |
|---|---|---|---|---|---|---|---|
| Titanic v24 `a2ac44a` | `7b5bca0`, second draft, 16 requirements | 63 passed, 24 in Chromium | 1 of 1 established within scope | 1 confirmed bug, 2 questions, 2 gaps | `deferred_decisions`, `gap_findings` | $1.338582, 840 s | Yes |
| Titanic repaired `68c4326` | `6ca6075`, 16 requirements | 63 passed, 24 in Chromium | 1 of 4 established, 3 unattempted | 0 bugs, 1 question, 2 gaps | adds `unresolved_claims` | $0.513834, 513 s | No |
| Mentat `757ef97`, diagnostic | none | not run | 1 | 0 bugs, 0 questions, 2 gaps | `gap_findings`, `unresolved_claims` | $0.241325, 338 s | No |

Titanic v24 against the criterion, read from the retained session ledger:

1. Exit 0, report `complete`.
2. Both reviewers accepted the second draft after one requested revision.
3. One configured check, bound to the accepted revision in the worker, passed.
4. `blocked_by` is `deferred_decisions` and `gap_findings` only.
5. Both verification reviewers deferred over the same display defect. One
   reproduction was accepted by both reproduction reviewers, failed its
   assertion in the worker, and one `domain_adjudicated` event confirmed it.
6. The report holds the bug, two deferral questions and two gaps. One gap is the
   standing "some tracked surfaces remain unmapped" finding.

The repaired Titanic run is outside the pinned source and is recorded for
honesty. Its generated browser tests failed in pre-review checks because their
fixture declared a text column where the application schema stores an integer.
The second verification generation deferred with three claims unattempted.
This is an open weakness in generated verification and is not fixed here.

The diagnostic self-audit never produced a specification. Generation used all
three attempts and the recorded errors were `surface inventory omits tracked
paths`. The audited checkout's `.mentat/fas.json` named 324 surfaces for 371
tracked paths.

The engine defect behind the diagnostic failure is specified and fixed in
[inherited inventory gaps](local-audit-inherited-inventory.md). The engine
changed, so the application run is repeated before the self-audit.

Estimated cumulative trial spend after these runs is about $38.7 against a stop
at $48. The estimate adds the five runs of 2026-12-04 to the $34.5 recorded on
2026-12-01. Cancelled requests and connection resets can be billed without
being metered, so the true figure can be higher.
