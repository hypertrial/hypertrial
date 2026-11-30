# Formal gaps are recorded, not deferred

Status: approved by the owner on 2026-11-30 in chat: "record the gap, stop deferring".

## Context

In trial runs on a small web application, review agents deferred because the application's claims could not be formally proved. The trusted source verifier (`src/mentat/source_verify.py`) accepts only small pure-Python functions with exact int and bool inputs. The controller already records every claim that is not `established-within-scope` as a formal gap and ends the session `blocked`. Reviewers still deferred for that same unsupported gap, which stopped the session before final review for a gap that was already recorded.

## Decision

- Reviewers of verification and source correspondence (`review_verification`, `review_fix`, `review_final` and `review_final_source`) receive a note. The controller records every claim that is not established-within-scope as a formal gap, and that gap keeps the session from formal completion. A reviewer must not defer, or withhold acceptance, solely because a claim is unattempted or unsupported, lacks a `formal_contract`, or is outside the trusted verifier's language. The reviewer judges its own subject on the supplied evidence and names each such claim in a finding as a recorded formal gap.
- Reviewers still defer for genuine defects, unresolved intent, weakened requirements, or missing evidence their subject needs. The fallback instruction to "defer with the unsupported gap" is replaced by naming the gap in a finding.
- The `session_checkpoint` event records `blocked_by`, a sorted list drawn from `failed_jobs`, `deferred_decisions`, `gap_findings` and `unresolved_claims`. It is `[]` unless the status is `blocked`. A deferral is a job whose outcome result decision is `defer`. It is distinguishable from unresolved claims, so a checkpoint shows when formal gaps are the only blocker. Generator and reviewer prompts for other kinds are unchanged.

## What does not change

- A test pass or an accepted review never proves a claim. The integration contract in `docs/integration-v1.md` is unchanged, including "A test pass or accepted review is never proof" and "blocked means unresolved work/gaps".
- The session still ends `blocked` while any claim is unresolved, any gap finding remains, or any job failed. The choice of status and its timing are unchanged.
- Generator kinds, `review_spec`, `review_base` and `review_cohort` do not receive the note.

## Consequences

- A session can reach final review with formal gaps recorded instead of ending early at a reviewer deferral.
- The session remains `blocked` and the checkpoint's `blocked_by` shows whether formal gaps (`unresolved_claims`) are the only blocker. A reviewer deferral still appears as `deferred_decisions`, and its inconclusive finding as `gap_findings`.
- Reviewers may accept a round that leaves formal gaps. That acceptance does not establish the claims, and the session stays `blocked`.
