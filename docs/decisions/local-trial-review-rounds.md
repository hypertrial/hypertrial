# Local trials allow five review rounds

Status: approved for local trials only (2026-11-29).

## Superseded clause

`bounded-specification-corrections.md` says: "Do not increase, split or reset retry/round limits, context bytes, file bounds, concurrency, tool identities or source requirements." This record supersedes only the retry/round-limit part of that clause, and only for `trial-run` local trials. The other limits in the clause are unchanged.

## Owner approval

Approved by the owner on 2026-11-29 in chat: "Revisit round limit".

## Decision

- Scope: local trials only. A trial pins `review_rounds` (1 to 5) in its `policy.json`; the pinned value is `5`.
- Cohorts: the specification (SCL) and verification (IVL) review cohorts. A review round that requests revision is retried while the next round is below the limit. This includes the verification retry after protected checks fail, the source-correction pass limit, and the capacity-split retry, which all follow `review_rounds` in trials.
- Round convention: round indexes are 0-based. The initial generation is round 0. A trial accepts correction rounds 0 through 4 (five review rounds) and rejects round 5. Ordinary sessions accept rounds 0 through 2 and reject round 3.
- Unchanged: job attempts still use `max_attempts` (3) for failed jobs. Ordinary sessions, including any non-trial `policy.json` that contains `review_rounds`, keep `max_attempts`. Acceptance is unchanged: every reviewer must accept, and there is no tie-break.
- Compatibility: a trial policy pinned before this change has no `review_rounds` key. It keeps three review rounds and is not rewritten. A re-pin compares the request with the key removed.

## Rationale

Titanic Track A v6 and v7 reached specification acceptance 5 of 5 and passed the worker checks. Verification review then raised a new valid objection in each round and stopped at the three-round limit.

## Spend bound

Each review round enqueues two reviewer jobs. A trial chain can now run up to five generator rounds and ten reviewer jobs per cohort, up from three and six. Per-job attempts stay at three. The trial's session limit of at most 3600 seconds still bounds wall-clock spend.
