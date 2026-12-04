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

Engine `64361ea884e18c5f3f2acd96182b67f1e65eef8a` for these three. Its tree is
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

## Re-qualification on the fixed engine

Engine `d59ce63219b15d9dfe2436ec9a6b54529e4b212f`, the merge of PR #113. Its
source is identical to `902746c`, the revision both completion gates passed on.
Both runs used fresh state and are paid runs one and two of the three approved.

| Run | Accepted spec | Configured checks | Claims | Findings | `blocked_by` | Cost, time | Converged |
|---|---|---|---|---|---|---|---|
| Titanic v24 `a2ac44a` | `f7beb93`, first draft, 15 requirements | 63 passed, 24 in Chromium | 1 of 2 established, 1 unsupported | 1 confirmed bug, 2 questions, 3 gaps | `deferred_decisions`, `gap_findings`, `unresolved_claims` | $0.881964, 543 s | No, item 4 |
| Mentat `d59ce63`, diagnostic | `2079782`, two batches, 23 requirements | not run | 3, none established | 0 bugs, 3 questions, 2 gaps | `gap_findings`, `unresolved_claims` | $0.951713, 589 s | No, items 3 and 4 |

### Titanic

Items 1, 2, 3, 5 and 6 hold. Both verification reviewers deferred over one
defect, the reproduction was accepted by both reproduction reviewers, failed in
the worker, and was adjudicated as confirmed at the same location as on engine
`64361ea`. Item 4 fails. The generator wrote two claims this time. The second
has no formal contract, the controller records it as `unsupported`, and the
checkpoint lists `unresolved_claims`. On engine `64361ea` the generator wrote
one claim and the run met item 4. The difference is in what the generator
chose to claim. No engine behavior changed between the two runs on this path.

### Mentat self-audit

Launched as a diagnostic because Titanic did not meet item 4. The model-free
preflight ran the three configured checks in the worker first: `scripts/verify`
3,259 passed and 54 skipped in 190 seconds, `scripts/check-autonomy-package` in
4 seconds, and the protected checker 45 passed in 171 seconds. Each is well
inside the 600-second limit a session gives one check.

The inherited-inventory fix works end to end. Specification generation, which
failed three times on engine `64361ea`, produced two successive batches. Both
reviewers accepted each one.

The third batch failed all three attempts with `unexamined source cannot be
marked mapped`. An independent read-only investigation of the retained ledger
found:

- All three attempts rewrote an existing claim, adding citations and revision
  lineage. A surface that was already mapped, outside the batch, and linked to
  that claim's requirement then failed the rule that linked obligations of an
  unexamined mapping stay unchanged (`src/mentat/autonomy.py`, the
  `inherited_mapping_unchanged` check). The message names neither the surface
  nor the claim, and it describes the surface as unexamined when the cause is
  the changed claim.
- No retry received the error text. Only citation feedback is forwarded to a
  retry, so attempts two and three had the same prompt and made the same edit.
- After the last attempt the job is recorded as exhausted, nothing further is
  queued, and the session ends `blocked`. Configured checks and verification
  are queued only after the final specification batch is accepted, so neither
  ran.
- This is not a regression from PR #113. The rule and the retry behavior
  predate it, and the adoption code had nothing to adopt after the first batch.

The run also exposed a limit that is independent of that failure. One cycle of
generation and review cost about $0.34 and took about 130 seconds, and admitted
16 to 57 files. After two accepted batches 355 of 376 paths were still
unmapped. Draining the inventory needs roughly $1.7 at the best observed rate
and about $6 at the lowest, against a $2 cap. Cost binds before time does. A
self-audit of this repository cannot reach configured checks inside one $2
session as the controller is built today.

The report's three questions all ask the same thing: whether the local
`report.html` is an authorized exception to the decision that the Cockpit owns
all presentation. It is recorded here as an owner question.

### Independent verification

A separate verifier derived all six items for the three runs that reached a
report on a frozen engine, reading only the criterion and the ledgers. Its
verdicts match the tables: Titanic on `64361ea` converged, Titanic on `d59ce63`
fails item 4, and the self-audit on `d59ce63` fails items 3 and 4. Its metered
total for the two runs on `d59ce63` is $1.833677 across 19 calls, with no
cancelled, failed or unmetered call.

It flagged wording to tighten when the open decisions are settled. Claim status
in the tables is the controller's projection; the stored claim record of a
proved claim still reads `unattempted`. "Configured check" means the local and
worker checks in `.mentat/workspace.json`, not a source check. An exhausted job
is stored as succeeded and is caught by `gap_findings`, not as a failed job.

## Open decisions

None of these is decided here. Each needs the owner.

1. **Unsupported claims and item 4.** Decide whether a claim the controller
   cannot formalize should stop convergence. As written, convergence on the
   application depends on how many claims the generator writes.
2. **When a large repository is verified.** Choose between running configured
   checks and verification on the latest accepted checkpoint while recording
   the unmapped paths as a gap, a higher cost cap for the self-audit, or a
   narrower self-audit scope. The first contradicts the current rule that
   checks follow the final batch (`docs/autonomy.md`,
   `audit-configured-verification.md`).
3. **Retry feedback.** Forward the validation error to a generator retry and
   name the surface and claim in the linked-obligation message. Both are small
   and contradict no recorded decision. Neither is enough alone to converge.
4. **Local report ownership.** Answer the self-audit's question about
   `report.html` and the headless-engine decision.

Any engine change for items 2 or 3 requires both runs again, which is two paid
runs. One approved run remains.

## Handoff

Retained evidence is under `reports/verify-logs/2026-12-04-standalone/`:
`requal-d59ce63/titanic` and `requal-d59ce63/self-audit` hold the run folders,
ledgers, pinned plans, launch scripts and summaries. The originals are in
`/private/tmp/mentat-requal-titanic.6xVvjsW3` and
`/private/tmp/mentat-requal-self.xciBHJ8J` until the next restart. To repeat a
run, copy the folder's scripts into a fresh directory, freeze the engine with
`git archive`, run the model-free `preflight.py`, then `launch.sh`. The Linux
worker is the Lima instance `mentat-autonomy`.

Estimated cumulative trial spend after these runs is about $40.5 against a stop
at $48. The estimate adds the seven runs of 2026-12-04 and 2026-12-05 to the
$34.5 recorded on 2026-12-01. Cancelled requests and connection resets can be billed without
being metered, so the true figure can be higher.
