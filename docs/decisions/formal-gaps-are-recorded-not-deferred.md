# Formal gaps are recorded, not deferred

Status: approved by the owner on 2026-11-30 in chat: "record the gap, stop deferring". Scope narrowed to local trials by owner decision on 2026-11-30, after review of publication behavior. Read-only Audit extends the rule to verification generation as described in [Configured verification in read-only Audit](../specifications/audit-configured-verification.md).

## Context

In trial runs on a small web application, review agents deferred because the application's claims could not be formally proved. The trusted source verifier (`src/mentat/source_verify.py`) accepts only small pure-Python functions with exact int and bool inputs. The controller already records every claim that is not `established-within-scope` as a formal gap and ends the session `blocked`. Reviewers still deferred for that same unsupported gap, which stopped the session before final review for a gap that was already recorded.

## Decision

- Scope: local trials only (`trial-run`, where the coordinator has a `local_trial` identity). Hosted sessions keep the reviewer prompts they had before this record.
- In a local trial, reviewers of verification and source correspondence (`review_verification`, `review_fix`, `review_final` and `review_final_source`) receive a note. The controller records every claim that is not established-within-scope as a formal gap, and that gap keeps the session from formal completion. A reviewer must not defer, or withhold acceptance, solely because a claim is unattempted, unsupported, lacks a `formal_contract`, or is outside the trusted verifier's language. Those claims are claim proof gaps. The reviewer judges its own subject on the supplied evidence and names each such claim in a finding; the controller records its formal gap.
- The carve-out covers only claim proof gaps. Counterexamples (status `unconfirmed-counterexample`), refuted claims and evidenced violations are potential defects, so the reviewer defers for them.
- For a claim proof gap alone, the reviewer names it in findings and does not defer. A missing method that the reviewer's own subject needs still means a request for a concrete executable command, or a deferral.
- `review_final_source` keeps `unresolved_dependencies` for every other unresolved dependency, and such a dependency means deferral. Only named claim proof gaps are exempt from it.
- Still defer for genuine defects, unresolved intent, weakened requirements, or missing evidence the subject needs.
- The `session_checkpoint` event records `blocked_by` for all sessions: a sorted list drawn from `failed_jobs`, `deferred_decisions`, `gap_findings` and `unresolved_claims`. It is `[]` unless the status is `blocked`. A deferral is a recorded job whose outcome result decision is `defer`. The list is computed over all recorded jobs and findings, including history, so formal gaps are the only blocker only when there is no earlier deferral or gap finding.

## What does not change

- A test pass or an accepted review never proves a claim. The integration contract in `docs/integration-v1.md` is unchanged, including "A test pass or accepted review is never proof" and "blocked means unresolved work/gaps".
- The session still ends `blocked` while any claim is unresolved, any gap finding remains, or any job failed. The choice of status and its timing are unchanged.
- Hosted reviewer prompts and publication are unchanged; only the checkpoint gains `blocked_by`, for all sessions. Hosted reviewer prompts are byte-identical to 091fe28 for every kind, so a reviewer deferral on an unproved claim still stops acceptance and publication there.
- The reviewer note is scoped to the review kinds listed above. Read-only Audit gives `generate_verification` its own instructions for reporting claim proof gaps. `review_base` and `review_cohort` are payload fields.
- Publication does not check claim status. `_publication_guard` never checks claim status (it reads claim records only for review composition and source coverage). Hosted publication has been gated only indirectly: the review cohort returns before publishing when any decision is not `accept` (`autonomy.py`, the all-`accept` check in the review cohort path, around line 3770), so a reviewer deferral on an unproved claim stopped publication. Hosted sessions keep that gate. Local trials never publish (`_publish` returns early when `local_trial` is set), so this record has no merge effect.

## Consequences

- In a local trial, a session can reach final review with formal gaps recorded, instead of ending early at a reviewer deferral. The session remains `blocked`. Reviewer acceptance in a local trial does not establish claims.
- The checkpoint's `blocked_by` shows whether formal gaps (`unresolved_claims`) are the only blocker, over all recorded history. A reviewer deferral still appears as `deferred_decisions`, and its inconclusive finding as `gap_findings`.
- Extending the rule to hosted sessions would remove the indirect publication gate for them, so the change needs a publication decision first, because the publication guard does not check claims. Gating publication on formal gaps is also an open owner decision. Neither is part of this record.
