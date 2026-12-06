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
   `deferred_decisions`, `gap_findings` and `unresolved_claims`, and the report
   lists the unresolved claims as a gap. A failed job means the run has not
   converged. (Amended 2026-12-06, decision 1: until then `unresolved_claims`
   also meant not converged. Verdicts recorded below before that date use the
   earlier wording; see "Recorded runs under the amended item 4".)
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

The owner confirmed four readings on 2026-12-06:

- Item 2 is met by a revision that both reviewers accepted, even when a later
  candidate in the same run was not accepted.
- In item 4 a failed job is a job whose final status is `failed`; a rejected
  attempt of a job that then succeeds does not count.
- In item 4 the unresolved claims are those the engine reports (`blocked_by`
  and the formal-gaps event), not the raw claim rows.
- Item 3 covers the configured commands. A configured source check is run by
  the controller's trusted source verifier, not in the worker, and counts when
  its evidence is `proved` on the accepted revision.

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

## Re-qualification with checkpoint verification

Engine `d125aef49491d9de7a686d41d66107310b23d925`, the merge of PR #116. Its
source is identical to `18aa76e`, the revision both completion gates passed on.
It includes [generation retry feedback](local-audit-generation-retry-feedback.md)
and [checkpoint verification](local-audit-checkpoint-verification.md). Both
runs used fresh state and are the two paid runs approved on 2026-12-05.

| Run | Accepted spec | Configured checks | Claims | Findings | End state | Cost, time | Converged |
|---|---|---|---|---|---|---|---|
| Titanic v24 `a2ac44a` | `5423646`, second draft, 15 requirements | 63 passed, 24 in Chromium | 3, none established | 0 confirmed bugs, 3 questions, 3 gaps | `blocked`: `deferred_decisions`, `gap_findings`, `unresolved_claims` | $0.768179, 389 s | No, items 4 and 5 |
| Mentat `d125aef`, diagnostic | `b514a24`, three batches, 27 requirements | all three passed on `b514a24` | 9, none established | 0 confirmed bugs, 8 questions, 2 gaps | time limit, exit 3, report `partial` | $1.906069, 3,600 s | No, item 1 |

### Titanic

Items 1, 2, 3 and 6 hold. Mapping finished in one batch after one requested
revision, so no early stop fired and the run took the unchanged final-batch
path. The verification generator wrote a check and then deferred, stating that
the source suggests a violation that needs execution in the worker to confirm.
A generator deferral ends verification: no reviewer saw the proposal, nothing
was reproduced, and all three claims stayed unresolved. Item 4 fails on
`unresolved_claims`. Item 5 fails because a deferral that names a suspected
defect led to no reproduction. On the earlier engines the generator accepted
and the reviewers deferred, which is the only path that nominates a defect for
reproduction. The model-free preflight of the application's own suite failed
one browser test once in three runs with a detached-page error and passed
twice. The check passed inside the paid run.

### Mentat self-audit

Checkpoint verification worked end to end. Three batches were accepted, the
third after both reviewers requested a revision. At 480 seconds the cost half
of the mapping share was spent. The controller stopped mapping, recorded the
gap `353 tracked paths are not mapped`, and queued checks and verification on
the third checkpoint. `scripts/verify`, `scripts/check-autonomy-package` and
`scripts/verify-worker` all passed on that checkpoint in the worker. This is
the first self-audit to produce check evidence.

The run then ended on the time limit during verification:

- The first verification proposal was generated at 558 seconds. Its
  pre-review checks finished at 892 seconds with `scripts/verify` recorded
  `incomplete`, return code 1, on the proposed commit. The controller
  requested a revision.
- The second proposal was generated at 927 seconds. Its pre-review checks
  were still running when the session reached 3,600 seconds. Each configured
  check has a 600-second limit and the worker runs one job at a time, so the
  configured-checks job did not finish until 1,236 seconds. Why the second
  pre-review run did not finish in the remaining 2,364 seconds is not
  diagnosed.
- No verification proposal was reviewed, so no claim was attempted.

Spend was $1.906069 across 14 calls, with no cancelled, failed or unmetered
call. Mapping used about half and two verification generations used the rest.

### Diagnosis of the stalled verification

A read-only, model-free investigation of the retained self-audit ledger on
2026-12-05. The stall itself is not reproduced and not explained.

Established:

- The first proposal failed `scripts/verify` because the generated script
  `.mentat/verification/check_acceptance_eligibility.py` broke a lint rule the
  repository enforces. Ruff runs first, so the Claims Spec check and pytest
  never ran on that commit. The second proposal changed only those three
  lines. This is a defect in what the generator wrote.
- The controller records a check command that exits non-zero as `incomplete`,
  the same status as a worker that could not run, and reports it as
  "Protected checks did not pass" although the failing check was the ordinary
  one.
- The command `python3 .mentat/verification/check_acceptance_eligibility.py`
  entered the mandatory check plan from the generator's
  `verification_requests`. Any argv the generator names becomes a gate. It
  runs in the isolated worker.
- A full pre-review check plan on the second proposal takes 385 seconds alone
  and about 610 seconds when it overlaps the configured-checks job on the one
  worker. Both orders were replayed through the worker and every check
  passed. After mapping ended at 480 seconds the session had room for four to
  five such plans, so the time limit alone does not explain the stall.
- No recorded check ran past its 600-second limit. The longest took 413.

Not established: the second pre-review job was claimed at 927 seconds and
wrote nothing for the remaining 2,670 seconds, and the process took a further
770 seconds to exit after the deadline. Neither interval is located. Settling
it needs timestamps around each worker call or a three-way concurrency test on
the worker.

Latent defects found by reading the worker code, not observed in this run:

- After any worker timeout, `run()` calls `cancel_all()`, which sets a
  cancelled flag that is never reset. One timeout fails every later worker
  call in the session and kills other jobs' children.
- The worker's cleanup waits on its child with no time bound while holding
  its lock.
- Every claimed job's lease runs to the session deadline, so a hung job holds
  its slot until the session ends.

The first two are fixed, and each worker call is now timed in the ledger, in
[worker call timing and failure isolation](worker-call-timing-and-failure-isolation.md).
Reading the code for that fix showed the trigger was wider than a timeout: any
check that ended without its completion marker, including one that exceeded
its own time limit, force-stopped the whole worker VM. Whether that caused
this run's silence is not established.

### What these runs show

- Decision 2 is implemented and does what it was decided to do. A repository
  of 379 files now reaches its configured checks inside a $2 session.
- The remaining barriers are in verification. Generated verification that
  fails or stalls the repository's own suite consumes the session, and a
  generator deferral over a suspected defect has no path to reproduction.
- No independent verifier re-derived these two verdicts. Both are negative
  and each rests on one recorded fact: `unresolved_claims` in the checkpoint
  for the application, and exit code 3 for the self-audit.

## Re-qualification with decisions 5 and 6

Engine `05038b9` (worker isolation and timing, review composition moved out of
the controller, failed-check reporting and bounded retries, generator
deferrals nominated). Gates were recorded on `11a234f`; the merge adds only
documents. Run on 2026-12-06.

### Titanic

| Field | Value |
|---|---|
| Exit code, report | 0, `complete` |
| Session status | `blocked`: deferred decisions, gap findings, unresolved claims |
| Accepted specification | none |
| Configured checks, verification | not reached |
| Verdict | 0 confirmed bugs, 7 questions, 3 gaps |
| Cost, time | $0.884480 in 9 calls, 407 s |

Not converged: item 2 fails, and items 3 to 5 were never reached. The changes
for decisions 5 and 6 were not exercised.

The specification went through three rounds. Rounds 0 and 1 were sent back
for revision. In round 2 both reviewers found the draft supported by the
current source and deferred only because continuity for citations to one
source file was reported as unverified. A deferral ends the round chain, so
the session stopped with two of its five review rounds unused.

### Diagnosis of the unverified citations

Model-free, from the ledger and the kept snapshot. Confidence is high on the
mechanism and that it predates this session's changes; the exact prompt text
is reconstructed because prompts are not stored.

- The generator is told to cite the revision it is given and to preserve
  existing citations. After two revisions the specification document cited
  one unchanged source file at two different proposal revisions (seven
  citations at the round-0 commit, one at the round-1 commit) besides the
  base.
- `autonomy_spec_scope.document_references` collapses several
  document-only revisions of one path into a single row marked unverified
  ("malformed or ambiguous citation revision"). The rule is deliberate
  (commit 50722b5) and pinned by tests. It applies even when every cited
  revision is an ancestor and the file is byte-identical at all of them, as
  it was here.
- The review prompt tells reviewers to treat unverified entries as gaps and
  to defer when equivalence cannot be established. Both did.
- The same two citations are evaluated one by one, and found unchanged, when
  the specification record already holds one of them. Earlier runs converged
  in fewer rounds and never had two document-only revisions for one path.
- No recent change touches this path; the code is identical in the `d125aef`
  engine.

The self-audit was not run. The plan allowed it only if this failure could not
affect it, and multi-round specification review is shared by both.

## Re-qualification with decision 7

Engine `b427e0c` (each cited revision of a path checked on its own,
[`document-citation-revisions.md`](document-citation-revisions.md)). Gates
were recorded on `a71697f`; the merge adds only documents. Both runs on
2026-12-06.

### Titanic

| Field | Value |
|---|---|
| Exit code, report | 0, `complete` |
| Session status | `blocked`: deferred decisions, gap findings, unresolved claims |
| Accepted specification | one revision, both reviewers, after one revision round |
| Configured checks | passed in the worker on the accepted revision (63 tests, 24 browser tests) |
| Verification | generator deferred with a defect; reproduction generated, revised once, four reviews all asked for revision; never run |
| Verdict | 0 confirmed bugs, 1 question, 3 gaps |
| Cost, time | $1.364453 in 14 calls, 676 s |

| Item | Result |
|---|---|
| 1 | pass |
| 2 | pass |
| 3 | pass |
| 4 | fail: `unresolved_claims` (open decision 1) |
| 5 | fail: the nominated defect has no adjudication |
| 6 | pass |

Not converged. Decision 7 removed the failure of the previous run, and
decision 5 was exercised for the first time: the generator's deferral was
nominated and a reproduction was written. The suspected defect is a timing
race. Both reviewers of the first reproduction, and both reviewers of its one
allowed revision, judged that the test could pass without exercising the race.
The gap reads "Independent reviewers did not approve the Audit reproduction".
This is the reproduction-revision rule working as specified
([`local-audit-reproduction-revision.md`](local-audit-reproduction-revision.md)),
not a controller defect.

### Mentat self-audit

`--cost-cap 2 --time 3600` on a clean checkout of `b427e0c` (386 files). The
multi-phase preflight of earlier self-audits was not repeated; the gates on
the identical code stand in for it.

| Field | Value |
|---|---|
| Exit code, report | 3, `partial`, stopped: cost cap reached |
| Session status | `paused` |
| Accepted specification | three checkpoints, each accepted by both reviewers |
| Mapping | ended early on the mapping share; 357 tracked paths not mapped |
| Configured checks on the latest checkpoint | `scripts/verify` and `scripts/check-autonomy-package` passed; `scripts/verify-worker` could not run (600 s check limit) |
| Verification | four generation rounds; the fourth passed every check, one reviewer accepted, one deferred with a defect; its reproduction was being generated when the cap was reached |
| Verdict | 0 confirmed bugs, 10 questions, 4 gaps |
| Cost, time | $2.067472 in 16 calls, 2,971 s |

Not converged: item 1 fails. What the ledger shows:

- Worker isolation held. `scripts/verify-worker` exceeded its 600 s limit
  twice while another check ran beside it (603 s and 602 s). Only that unit was
  stopped; the nineteen worker calls of the session include thirteen that
  ran after them, and the same command later passed in 358 s, 211 s and 184 s.
- Decision 6 held. Two verification rounds failed `scripts/verify` in 2 s on an
  import-order lint error in the generated check. Each finding named the
  command, its origin and its exit code, the retry was queued, and the fourth
  round passed all four checks.
- The session ran out of money, not time: 2,971 s of 3,600 s, with 1,205 s in
  the two timed-out checks.

### Independent verification

A verifier that saw only the criterion and the two run folders derived the
same verdicts from the ledgers: the application run fails items 4 and 5, the
self-audit fails item 1. It added:

- Self-audit item 3 also fails: `scripts/verify-worker` passed on the fourth
  verification candidate, a descendant of the accepted revision, but not on
  the accepted revision itself.
- The self-audit's one verification deferral reads as an evidence gap, not an
  application defect, so item 5 holds there on that reading.

Separate findings from its read of the self-audit ledger, none fixed here:

- The reproduction job claimed when the cap was reached is still `running` in
  the ledger at exit.
- The final checkpoint's `blocked_by` is empty although the formal gaps list
  four unresolved claims.
- One claim with five `proved` source-proof records is still `unattempted`.
- Spend ended $0.067 over the $2 cap: the cap stops new calls, not a call
  already running.
- The configured-checks job is `succeeded` while its evidence is `incomplete`.

### What these runs show

Every engine defect found by the earlier runs is fixed and exercised. Neither
run converged, for reasons outside those fixes: the application run on a
reproduction reviewers would not approve and on open decision 1, the
self-audit on its $2 cap. Passing the exit test now needs owner decisions, not
another defect fix: decision 1, and whether the self-audit gets a larger cap
or time for a repository of this size.

## Recorded runs under the amended item 4

Re-read on 2026-12-06 from the recorded facts above; no run was repeated.

| Engine, target | Recorded verdict | Under the amended item 4 |
|---|---|---|
| `64361ea`, Titanic v24 | converged | converged |
| `64361ea`, Titanic repaired | no; `unresolved_claims` is the only blocker recorded | not re-derived: the other items were not recorded one by one |
| `d59ce63`, Titanic v24 | no (item 4) | converged: item 4 was its only failing item |
| `d125aef`, Titanic v24 | no (items 4, 5) | no (item 5) |
| `05038b9`, Titanic v24 | no (item 2) | no (item 2) |
| `b427e0c`, Titanic v24 | no (items 4, 5) | no (item 5) |
| every Mentat self-audit up to `b427e0c` | no | no: each fails item 1, 2 or 3 |

The application has converged on two engines, `64361ea` and, under the amended
item, `d59ce63`. It
has not converged on the current engine: since generator deferrals are sent to
reproduction (decision 5), the run on `b427e0c` ends on a reproduction that
reviewers did not approve. The self-audit has not converged on any engine; on
`b427e0c` it stopped at its $2 cap. The exit test therefore still has not
passed. What remains is a self-audit that finishes inside its limits and an
application run on the current engine whose nominated defect is adjudicated.

## Runs on the Codex backend

Engine `b146379` (code identical to the gated `2d3965e`,
[`local-command-codex-backend.md`](local-command-codex-backend.md)). The owner
moved the audits to `--agent-backend codex` on 2026-12-06 because the API
budget is used up. Both runs on 2026-12-06, Codex CLI 0.174.0, ChatGPT sign-in,
every model call recorded as `gpt-6.1-terra` on `codex` at high reasoning
effort. There is no dollar cap on this backend; only `--time` bounds a run.
These runs are not comparable with the API runs above: the backend, its
per-call overhead and its limits differ.

### Titanic

`--time 1800`, same source, scope and check overlay as before.

| Field | Value |
|---|---|
| Exit code, report | 0, `complete` |
| Session status | `blocked`: gap findings |
| Accepted specification | one revision, both reviewers, first draft |
| Configured checks | passed in the worker on the accepted revision, twice (63 tests, 24 browser tests) |
| Verification | accepted by both reviewers; no deferral |
| Verdict in the report | 0 confirmed bugs, 0 questions, 0 gaps |
| Usage, time | 1,133,203 tokens in 10 calls, none failed or unmetered, 265 s |

| Item | Result |
|---|---|
| 1 | pass |
| 2 | pass |
| 3 | pass |
| 4 | pass |
| 5 | pass, with no deferral to adjudicate |
| 6 | fail: the ledger holds one finding with status `gap` (tracked paths left unmapped) and the session is blocked by it, while the report says "0 gaps" |

Not converged, on item 6 alone. The run is also much shallower than the API
runs on the same source: ten calls, no deferral, no reproduction, and the bug
confirmed on engine `64361ea` was not found.

### Mentat self-audit

`--time 3600` on a clean checkout of `b146379`.

| Field | Value |
|---|---|
| Exit code, report | 0, `complete` |
| Session status | `blocked`: deferred decisions, gap findings |
| Accepted specification | nine checkpoints; the latest accepted by two distinct reviewers |
| Mapping | ended early on the mapping share; 344 tracked paths not mapped |
| Configured checks on the latest checkpoint | the pre-review round passed `scripts/verify`, `scripts/check-autonomy-package` and `scripts/verify-worker`; in the Audit's own configured-checks round `scripts/verify` could not run (the worker launch failed with code 125 after 344 s) and that evidence is `incomplete` |
| Verification | accepted by both reviewers; nine deferrals (one specification review, eight final-source reviews), none naming a defect |
| Verdict in the report | 0 confirmed bugs, 4 questions, 4 gaps |
| Usage, time | 7,204,334 tokens in 45 calls, none failed or unmetered, 1,370 s |

| Item | Result |
|---|---|
| 1 | pass, for the first time in a self-audit |
| 2 | pass |
| 3 | open: every check passed on the accepted revision in one round, but the Audit's own configured-checks evidence is `incomplete` |
| 4 | pass |
| 5 | no defect was nominated; the report lists one question for nine deferrals |
| 6 | fail: the report lists the four `inconclusive` findings as gaps and omits eleven other open ledger findings (nine `awaiting-context`, two `revision-requested`) |

Not converged. The two `scripts/verify` calls overlapped in time; the ledger
does not establish why the worker launch failed. The run used 1,370 s of
3,600 s and did not retry the failed check.

### Independent verification

A verifier that saw only the criterion and the two run folders derived these
verdicts from the ledgers. The operator had first read both runs as converged with caveats; its
reading of item 6 is the correct one and is recorded here. The cause is in
`local_report.build`: of the ledger findings only those with status
`inconclusive` become gaps. Earlier runs passed item 6 without a
finding-by-finding comparison, so the same omission may be present in them.

Separate findings, none fixed here:

- The report omits ledger findings whose status is `gap`, `awaiting-context`
  or `revision-requested`, so a session blocked by `gap_findings` can report
  "0 gaps".
- The configured-checks job is `succeeded` while its evidence is `incomplete`,
  and the failed check was not retried although attempts and time remained.
- In both runs one claim is `unattempted` although its source-proof evidence
  is `proved`.
- In both runs the session head stays at the session base and never advances
  to the accepted revision.
- Two `revision-requested` findings of the self-audit cite revisions that
  appear in no decision record; both say the required review source exceeds
  capacity.
- Job-level finding severities cannot be traced to ledger finding statuses.

The exit test has not passed on the Codex backend either. What remains is one
report change (list every open ledger finding as a gap), an owner reading of
item 3 when a check fails to launch in one round and passes in another, and a
repeat of both runs on the changed engine.

## Repeat on the Codex backend with the report change

Engine `fa83851` (code identical to the gated `704bc66`,
[`local-report-open-findings.md`](local-report-open-findings.md): the report
lists every open ledger finding). Both runs on 2026-12-06, Codex backend,
Codex CLI 0.174.0, every model call recorded as `gpt-6.1-terra` on `codex`.

### Titanic

| Field | Value |
|---|---|
| Exit code, report | 0, `complete` |
| Session status | `blocked`: gap findings |
| Accepted specification | one revision, two distinct reviewers |
| Configured checks | passed in the worker on the accepted revision, in both rounds (63 tests, 24 browser tests) |
| Verification | no deferral |
| Verdict in the report | 0 confirmed bugs, 0 questions, 1 gap |
| Usage, time | 912,859 tokens in 10 calls, none failed or unmetered, 221 s |

All six items pass: **converged**. The one ledger finding is now the one
report gap. The caveat of the previous run stands: ten calls, no deferral, no
reproduction, and the bug confirmed on engine `64361ea` was not found.

### Mentat self-audit

| Field | Value |
|---|---|
| Exit code, report | 0, `complete` |
| Session status | `blocked`: deferred decisions, gap findings |
| Accepted specification | two checkpoints; the latest accepted by two distinct reviewers; a third candidate got one accept and one deferral |
| Mapping | ended early; 376 tracked paths not mapped |
| Configured checks on the latest checkpoint | the pre-review round passed all three; in the Audit's own round `scripts/verify` did not complete (worker launch code 125 after 348 s) and that evidence is `incomplete` |
| Verification | three deferrals (one specification review, two final-source reviews), none naming a defect |
| Verdict in the report | 0 confirmed bugs, 3 questions, 5 gaps |
| Usage, time | 2,201,040 tokens in 14 calls, none failed or unmetered, 901 s |

| Item | Result |
|---|---|
| 1 | pass |
| 2 | pass |
| 3 | open: each check passed on the accepted revision in one round; the Audit's own configured-checks evidence is `incomplete` |
| 4 | pass |
| 5 | open: no defect was nominated; the specification-review deferral is a report question, the two final-source deferrals appear only as the gap "review deferred" |
| 6 | pass: every open ledger finding is in the report |

**Not converged** on the strict reading of items 3 and 5. It converges only
if item 3 is read per check across rounds and item 5 accepts a generic gap in
place of a question. This run was much shorter than the previous self-audit
(14 calls against 45) and mapped less.

### The check that does not complete

In both self-audits on this backend the same thing happened. The
configured-checks job and the pre-review job each started `scripts/verify` in
the worker on the same revision within 15 s of each other. The first copy
ended after about 345 s with "limactl failed (125) ... command did not
complete"; the second passed. The job is recorded `succeeded`, the check is
not retried, and the finding says the check "could not run". The ledger does
not establish why the first copy ended. Two copies of the full suite in one
four-CPU, 6 GiB worker is the likely cause, but that is not shown.

### Independent verification

A verifier that saw only the criterion and the two run folders derived the
verdicts above from the ledgers. Further findings from its read, none fixed
here:

- The report drops a deferral whose statement is a JSON object from the
  questions (`local_report.build`), so the unresolved points of the two
  final-source deferrals are not in the report.
- The configured-checks job is `succeeded` while its evidence is `incomplete`,
  so the failed-job rule of item 4 cannot see it.
- The raw claim and requirement statuses stay `unattempted`; only the
  projection shows the claim as established.
- The session head stays at the session base in both runs.
- The self-audit report holds two near-identical intent questions.

### Where the exit test stands

The application converges on the current engine on the Codex backend. The
self-audit exits 0 with a complete report and fails no item outright; it is
held back by the check that does not complete when it runs twice at once, and
by the two deferrals that are not listed as questions. Passing needs either
those two engine fixes and one more self-audit, or an owner reading of items 3
and 5 that accepts this run.

## Repeat on the Codex backend with one guest command at a time

Engine `8c6593b` (code identical to the gated `4b6f0e5`,
[`one-guest-command-and-deferral-questions.md`](one-guest-command-and-deferral-questions.md)).
Both runs on 2026-12-06, Codex backend, Codex CLI 0.174.0, every model call
recorded as `gpt-6.1-terra` on `codex`.

### Titanic

| Field | Value |
|---|---|
| Exit code, report | 0, `complete` |
| Session status | `blocked`: gap findings |
| Accepted specification | one revision, two distinct reviewers |
| Configured checks | passed in the worker on the accepted revision, in both rounds |
| Verification | no deferral |
| Jobs | 12 succeeded, none failed; one generation attempt was rejected by output validation and succeeded on its second attempt |
| Verdict in the report | 0 confirmed bugs, 0 questions, 1 gap |
| Usage, time | 993,072 tokens in 11 calls, none failed or unmetered, 319 s |

### Mentat self-audit

| Field | Value |
|---|---|
| Exit code, report | 0, `complete` |
| Session status | `blocked`: deferred decisions, gap findings |
| Accepted specification | seven checkpoints, each accepted by two distinct reviewers; a later candidate got one accept and one deferral |
| Mapping | ended early; 354 tracked paths not mapped |
| Configured checks on the latest checkpoint | `scripts/verify`, `scripts/check-autonomy-package` and `scripts/verify-worker` passed in both rounds; the Audit's own configured-checks evidence is `passed` |
| Verification | nine deferrals (one specification review, eight final-source reviews), none naming a defect |
| Jobs | 42 succeeded, none failed |
| Verdict in the report | 0 confirmed bugs, 9 questions, 4 gaps |
| Usage, time | 5,847,539 tokens in 39 calls, none failed or unmetered, 1,225 s |

Both fixes are shown on this run. The worker VM's journal has no memory kill
for the period, and each guest unit started only after the one before it had
ended; the two copies of `scripts/verify` peaked at 3.2 GiB and 3.1 GiB one
after the other. The nine deferrals map one to one to the nine report
questions, and the ten open ledger findings to the four report gaps.

### Verdicts

| Item | Titanic | Self-audit |
|---|---|---|
| 1 | pass | pass |
| 2 | pass | pass: the latest accepted checkpoint has both reviewers; a later candidate was not accepted |
| 3 | pass | pass, in both rounds |
| 4 | pass: `blocked_by` allowed, no failed job | pass: `blocked_by` allowed, no failed job |
| 5 | pass, with no deferral | pass: no defect named, nine deferrals listed as nine questions |
| 6 | pass | pass |

**Both runs converged** under the criterion as it has been applied to every
run recorded above. This is the first converged self-audit, and with the
application run on the same engine it meets the standalone exit test on the
Codex backend. The owner confirmed the three readings below on 2026-12-06, so
**the standalone exit test has passed on the Codex backend** on engine
`8c6593b`. It has not been shown on the Responses backend.

### Independent verification

A verifier that saw only the criterion and the two run folders confirmed
every fact above from the ledgers. Asked to be strict, it marked three
readings on which the verdicts depend. Each is the reading used for the
earlier runs in this file:

1. Item 2 is met by a revision that both reviewers accepted, even when a
   later candidate in the same run was not accepted. The self-audit's checks
   and verification ran on the accepted one.
2. Item 4's "failed job" means a job whose final status is `failed`. In the
   application run one attempt of a generation job was rejected and the job
   then succeeded.
3. Item 4's unresolved claims are those the engine reports (`blocked_by` and
   the formal-gaps event). The raw claim rows stay `unattempted` while the
   projection shows the claim established from its `proved` source-proof
   evidence.

Its other observations, none fixed here: job rows carry no worker id although
the claim events do; the session head stays at the session base; the raw
requirement rows stay `unattempted`; `worker_call_started` is logged before a
call waits for the guest, so logged call intervals overlap although the guest
commands do not.

### Caveats

- Each configuration ran once. The three self-audits on this backend made 45,
  14 and 39 calls, so depth varies from run to run.
- The application run is shallow: no deferral, no reproduction, and the bug
  confirmed on engine `64361ea` was not found on this backend.
- The self-audit mapped 36 of 390 tracked paths before mapping ended early.
- These runs are on the Codex backend. No run on the Responses backend has
  been made since `b427e0c`; the API budget is spent.

## Repeat on the Codex backend after the review-finding fixes

Engine `0092741` (code identical to the gated `ae6bd57`,
[`recorded-review-findings.md`](recorded-review-findings.md)). Both runs on
2026-12-06, Codex backend, Codex CLI 0.174.0, every model call recorded as
`gpt-6.1-terra` on `codex`.

### Titanic

| Field | Value |
|---|---|
| Exit code, report | 0, `complete` |
| Session status | `blocked`: gap findings, unresolved claims |
| Accepted specification | two checkpoints; the latest accepted by two distinct reviewers; one earlier candidate was sent back by both |
| Configured checks | passed in the worker on each accepted revision |
| Verification | reviews: 13 accept, 3 revise, no deferral |
| Jobs | 24 succeeded, none failed |
| Verdict in the report | 0 confirmed bugs, 0 questions, 4 gaps (one of them the unresolved claim) |
| Usage, time | 2,079,116 tokens in 21 calls, none failed or unmetered, 434 s |

All six items pass: **converged**. This run went deeper than the two before
it (21 calls against 10 and 11) and wrote a claim that is unsupported; under
the amended item 4 it is listed as a formal gap and does not stop convergence.

### Mentat self-audit

| Field | Value |
|---|---|
| Exit code, report | 0, `complete` |
| Session status | `blocked`: deferred decisions, gap findings |
| Accepted specification | eight checkpoints; the latest accepted by two distinct reviewers; a later candidate was deferred by both |
| Mapping | ended early; 348 tracked paths not mapped |
| Configured checks on the latest checkpoint | all three commands passed in the worker in both rounds; the Audit's own configured-checks evidence is `passed` |
| Verification | twelve deferrals (two specification reviews, ten final-source reviews), none naming a defect |
| Jobs | 45 succeeded, none failed; one generation attempt was rejected and succeeded on its second attempt |
| Verdict in the report | 0 confirmed bugs, 15 questions, 5 gaps |
| Usage, time | 6,710,649 tokens in 43 calls, none failed or unmetered, 1,336 s |

Items 1, 2, 4, 5 and 6 pass as written: the twelve deferrals are twelve
report questions and the twelve open findings are the five report gaps. Item
3 passes for the three configured commands.

### Independent verification

A verifier that saw only the criterion section, with the three confirmed
readings, derived these verdicts from the ledgers: the application run
converged; the self-audit passes every item as written except for one reading
of item 3 that the criterion does not state:

- The self-audit's policy also configures one source check (the clamp source
  proof). It is run by the controller's trusted source verifier, not in the
  worker, and its evidence is `proved` on the accepted revision. Item 3 says
  "every configured check ran in the worker". If source checks fall under item
  3, the self-audit fails it; if item 3 means the configured commands, it
  passes.

The same is true of every earlier self-audit, including the one on `8c6593b`
recorded as converged above; the verifier of the first Codex runs noted it and
the earlier readings did not count source checks as worker checks. The owner
confirmed that reading; it is recorded in the criterion.

Other observations: the self-audit's cost block shows 43 calls against 42
model outcomes and no failed call, the difference being the rejected attempt;
the raw claim row is `unattempted` while the projection shows it established.

### Where the exit test stands

The owner confirmed on 2026-12-06 that item 3 covers the configured commands
(fourth reading in the criterion). On engine `0092741` both runs therefore
converged, and **the standalone exit test holds on the Codex backend on the
current engine**, as it did on `8c6593b`. It has not been shown on the
Responses backend.

## Open decisions

Decisions 2, 3, 5 and 6 were settled on 2026-12-05, decisions 1 and 7 on
2026-12-06. Decision 4 needs the owner; it has not blocked a run.

1. **Unsupported claims and item 4.** Decided 2026-12-06: a claim the
   controller cannot establish does not stop convergence. It is recorded as a
   gap, which the report already does ("formal gap: claims remain
   unresolved"). Item 4 is amended above. No engine change: the checkpoint
   still lists `unresolved_claims`, and the session still ends `blocked`.
2. **When a large repository is verified.** Decided: checks and verification
   run on the latest accepted checkpoint when mapping stops early, and mapping
   may use half the cost cap and half the session time. See
   [the decision](../decisions/audit-verifies-latest-checkpoint.md) and
   [checkpoint verification](local-audit-checkpoint-verification.md).
3. **Retry feedback.** Done in
   [generation retry feedback](local-audit-generation-retry-feedback.md).
4. **Local report ownership.** Answer the self-audit's question about
   `report.html` and the headless-engine decision.

5. **Generator deferral over a suspected defect.** Decided: a verification
   generator deferral that names a defect on an accepted requirement is
   nominated for reproduction, as a reviewer deferral is. Implemented in
   [generator deferral reproduction](local-audit-generator-deferral-reproduction.md).
6. **Bounding generated verification.** Worker-call timing and failure
   isolation are done (see the diagnosis above). Decided for the rest: a check
   the generator adds stays a gate for its own proposal; the finding names the
   failing command, whether it was configured or generator-added, and whether
   it failed or could not run; a retry is not started when the remaining
   session time cannot hold another round; the generator is told its files
   meet the repository's own checks. No controller-side linter. Implemented
   in [check status](local-audit-check-status.md).

The order of work is: move code out of `autonomy.py` (it is within 200 bytes
of its limit), implement decision 6, implement decision 5, then re-qualify.

7. **Several cited revisions of one unchanged file.** Decide whether
   document-only citations to more than one revision of a path should each be
   checked on their own, as they are when the specification record holds one
   of them, instead of being collapsed into one unverified row. The smallest
   change removes the collapse in `document_references` and rewrites the two
   tests that pin it; a citation whose file did change would still be
   reported as changed. This reverses a deliberate rule, so it needs the
   owner. **Decided 2026-12-06:** check each on its own; see
   [`document-citation-revisions.md`](document-citation-revisions.md).

The application run approved for the engine with decisions 5 and 6 is used.
The self-audit approved with it was not run. On 2026-12-06 the owner approved
one application run and one self-audit on the engine with decision 7, inside
the same $48 stop.
Both are used. No further run is approved, and the remaining budget
(about $0.5) does not cover one.

## Handoff

Retained evidence is under `reports/verify-logs/2026-12-04-standalone/`:
`requal-d59ce63/titanic` and `requal-d59ce63/self-audit` hold the run folders,
ledgers, pinned plans, launch scripts and summaries. The originals are in
`/private/tmp/mentat-requal-titanic.6xVvjsW3` and
`/private/tmp/mentat-requal-self.xciBHJ8J` until the next restart. To repeat a
run, copy the folder's scripts into a fresh directory, freeze the engine with
`git archive`, run the model-free `preflight.py`, then `launch.sh`. The Linux
worker is the Lima instance `mentat-autonomy`.

Retained evidence for the runs on `d125aef` is under
`reports/verify-logs/2026-12-05-checkpoint-verification/requal-d125aef/`.

Retained evidence for the run on `05038b9` is under
`reports/verify-logs/2026-12-06-requal-05038b9/titanic/`; the application
working copies there were rebuilt from
`reports/verify-logs/2026-12-04-standalone/mentat-titanic-audit-checks.P8DFHDlO/`.

Retained evidence for the runs on `b427e0c` is under
`reports/verify-logs/2026-12-06-requal-b427e0c/` (`titanic` and `self-audit`).

Estimated cumulative trial spend is about $47.5 against a stop at $48. The
estimate adds the twelve runs of 2026-12-04 to 2026-12-06 to the $34.5 recorded
on 2026-12-01. Cancelled requests and connection resets can be billed without
being metered, so the true figure can be higher.

Retained evidence for the Codex-backend runs on `b146379` is under
`reports/verify-logs/2026-12-06-codex-b146379/` (`titanic` and `self-audit`).
The Lima worker needs `LIMA_HOME="/Volumes/Mac SSD/.lima"`; the launch scripts
there export it. No further API run is approved: the API budget is spent.

Retained evidence for the repeat on `fa83851` is under
`reports/verify-logs/2026-12-06-codex-fa83851/` (`titanic` and `self-audit`).

Retained evidence for the runs on `8c6593b` is under
`reports/verify-logs/2026-12-06-codex-8c6593b/` (`titanic` and `self-audit`).

Retained evidence for the runs on `0092741` is under
`reports/verify-logs/2026-12-06-codex-0092741/` (`titanic` and `self-audit`).
