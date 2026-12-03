# Local trials allow five review rounds

Status: approved for local trials only (2026-11-29).

## Superseded clause

`bounded-specification-corrections.md` says: "Do not increase, split or reset retry/round limits, context bytes, file bounds, concurrency, tool identities or source requirements." This record supersedes only the retry/round-limit part of that clause, and only for `trial-run` local trials. The other limits in the clause are unchanged.

## Owner approval

Approved by the owner on 2026-11-29 in chat: "Revisit round limit".

## Decision

- Scope: local trials only. A trial pins `review_rounds` (1 to 5) in its `policy.json`; the pinned value is `5`.
- Cohorts: the specification (SCL) and verification (IVL) review cohorts. A review that requests revision is retried while the next round is below the limit. The same limit governs the verification repair retry after failed protected checks, the source-correction pass limit (the `register_source_pass` check and the `finalize_source_correction` failure count), and the capacity-split retry.
- Round convention: round 0 is the initial generation. Each review of round `n` can start correction round `n + 1`. In a trial, correction rounds 1 to 4 are accepted and round 5 is rejected. In an ordinary session, correction rounds 1 and 2 are accepted and round 3 is rejected.
- Source passes: a source cycle runs at most `review_rounds` failing passes and therefore at most `review_rounds - 1` corrections. Trials run 5 passes and 4 corrections. Ordinary sessions run 3 passes and 2 corrections.
- Job attempts use the session's pinned `max_attempts`, with a legacy default of 3. The same limit applies after an explicit failure, lease expiry, or resume. Ordinary sessions also use `max_attempts` for review rounds. Every reviewer must accept, and there is no tie-break.
- Compatibility: a trial policy pinned before this change has no `review_rounds` key. Its review-round limit stays at the trial's `max_attempts`, which is the repository's `max_attempts` capped at 3 and is 3 by default. It is not rewritten. A re-pin compares the request with the key removed.

## Rationale

Titanic Track A v6 and v7 reached specification acceptance 5 of 5 and passed the worker checks. Verification review then raised a new valid objection in each round and stopped at the three-round limit.

## Spend bound

Limits nest, so the worst case is the product of the levels. Counts below are jobs, and each job can run up to `max_attempts` (3) times. They assume one source batch per pass, exclude the session's initial specification and verification chains, and do not include protected-check runs.

- Source passes: each pass enqueues two source reviewer jobs per batch.
- Corrections: each correction starts a new SCL chain at round 0. That chain has up to `review_rounds` generator jobs (the correction itself plus revisions) and two reviewer jobs per reviewed round, so up to `5 + 10 = 15` jobs per trial correction and `3 + 6 = 9` per ordinary correction.
- Trial, one batch: 5 passes (10 source reviewer jobs) plus 4 corrections (60 SCL jobs) is 70 jobs, or up to 210 model calls with three attempts each.
- Ordinary, one batch: 3 passes (6 source reviewer jobs) plus 2 corrections (18 SCL jobs) is 24 jobs, or up to 72 model calls.
- Each extra batch adds two source reviewer jobs per pass, so 10 jobs (30 calls) per batch in a trial.

The trial session limit of at most 3600 seconds is the hard cap on wall-clock spend. The counts above are upper bounds and stop at that deadline.
