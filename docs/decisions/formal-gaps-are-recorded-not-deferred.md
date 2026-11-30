# Formal gaps are recorded, not deferred

Status: approved by the owner on 2026-11-30 in chat: "record the gap, stop deferring".

## Context

In trial runs on a small web application, review agents deferred because the application's claims could not be formally proved. The trusted source verifier (`src/mentat/source_verify.py`) accepts only small pure-Python functions with exact int and bool inputs. The controller already records every claim that is not `established-within-scope` as a formal gap and ends the session `blocked`. Reviewers still deferred for that same unsupported gap, which stopped the session before final review for a gap that was already recorded.

## Decision

- Reviewers of verification and source correspondence (`review_verification`, `review_fix`, `review_final` and `review_final_source`) receive a note. The controller records every claim that is not established-within-scope as a formal gap, and that gap keeps the session from formal completion. A reviewer must not defer, or withhold acceptance, solely because a claim is unattempted, unsupported, lacks a `formal_contract`, or is outside the trusted verifier's language. The reviewer judges its own subject on the supplied evidence and names each such claim in a finding; the controller records its formal gap.
- The carve-out covers only those claim-level proof gaps. Counterexamples (status `unconfirmed-counterexample`), refuted claims and evidenced violations are potential defects, so the reviewer defers for them.
- A missing method that the reviewer's own subject needs still means a request for a concrete executable command, or a deferral. Only claim proof gaps are named in findings without deferring.
- `review_final_source` keeps `unresolved_dependencies` as the place for every other unresolved dependency, and such a dependency means deferral. Only named claim proof gaps are exempt.
- Still defer for genuine defects, unresolved intent, weakened requirements, or missing evidence the subject needs.
- The `session_checkpoint` event records `blocked_by`, a sorted list drawn from `failed_jobs`, `deferred_decisions`, `gap_findings` and `unresolved_claims`. It is `[]` unless the status is `blocked`. A deferral is a recorded job whose outcome result decision is `defer`. The list is computed over all recorded jobs and findings, including history, so it shows that formal gaps are the only blocker only when there is no earlier deferral or gap finding. Prompts for other kinds are unchanged.

## What does not change

- A test pass or an accepted review never proves a claim. The integration contract in `docs/integration-v1.md` is unchanged, including "A test pass or accepted review is never proof" and "blocked means unresolved work/gaps".
- The session still ends `blocked` while any claim is unresolved, any gap finding remains, or any job failed. The choice of status and its timing are unchanged.
- Generator kinds (`generate_spec`, `generate_verification`, `investigate_defect`), `review_spec`, and the adjudication kinds do not receive the note. `review_base` and `review_cohort` are payload fields, not job kinds, and are not affected.
- Publication is unchanged. Formal gaps have never gated publication or merge: `_publication_guard` does not check claim status, and a hosted auto-merge session can publish and merge while formal gaps remain (`tests/test_autonomy.py`, `test_full_cycle_binds_checks_and_reviews_to_committed_proposal`, asserts a blocked session with a merge). This change does not alter that.

## Consequences

- A session can reach final review with formal gaps recorded instead of ending early at a reviewer deferral.
- The session remains `blocked`, and the checkpoint's `blocked_by` shows whether formal gaps (`unresolved_claims`) are the only blocker. A reviewer deferral still appears as `deferred_decisions`, and its inconclusive finding as `gap_findings`.
- Reviewers will accept more often. Reviewers may accept a round that leaves formal gaps. That acceptance does not establish the claims. Because publication is not gated on formal gaps, a hosted auto-merge session may merge with recorded formal gaps.
- Gating publication or merge on formal gaps is an open owner decision. It is not part of this record.
