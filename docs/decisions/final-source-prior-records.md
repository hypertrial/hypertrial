# Final source reviewers receive cited content and prior record versions

Status: implemented for hosted and local sessions (2026-12-01).

## Problem

Final source reviewers (`review_final_source`) could not assess a revised requirement. A requirement at version 2 cites
`previous_digest`, but the version 1 record and its OpenSpec text were never supplied. A session that starts from a
source-only base has an empty base FAS, so the prior version exists only in an intermediate session commit. Records also
cite intermediate revisions of `.mentat/fas.json` and `openspec/specs/*/spec.md`. `cited_source_continuity` marked these
`changed`, but cited text was attached only for `review_spec`.

## Decision

- Cited content. `attach_cited_content` now also applies to `review_final_source`. `review_final`, `review_verification`
  and other kinds still receive no cited text or records. Caps, budget shedding and never-raise behaviour are unchanged.
- Prior versions. For each requirement or claim in the plan's current records with `revision.version > 1` and a
  `previous_digest`, the controller searches the newest 64 commits of `.mentat/fas.json` in `base..head`, then `base`,
  for the same id with the canonical digest equal to `previous_digest`. The first match is recorded as
  `source_batch.records.prior` with its `revision`, `record` and, for a requirement, `spec_path` and `spec_content` at that
  commit.
- Only the plan key changes. The key is absent when there is nothing to report, so plans for sessions without revisions
  keep their identity. When it is present, the plan `id` is recomputed.
- Unavailable entries. A missing digest match, an unreadable or malformed commit, or an unreadable spec gives
  `status: "unavailable"` or a `reason` on the entry. No such case raises or blocks the session.
- Budget. Prior payload is capped at 96,000 bytes of JSON per plan. Spec text that does not fit is dropped and the entry
  keeps its record with a reason. Entries that still do not fit are counted in one trailing `omitted` entry. Prior payload
  is not charged to `_source_context`'s `reserved` accounting. The hard guarantee is the existing check there: a batch
  whose serialized context exceeds 500,000 bytes raises `ReviewContextCapacity` and is never sent, and
  `_final_source_batches` splits on that error. The 96,000-byte cap keeps prior payload from making a single-obligation
  batch fail on its own.
- Reviewer instruction. The final source prompt explains `cited_content`, `cited_records`, `source_batch.records.prior`
  and the unavailable and omitted states.

## Limits

- The search is bounded to 64 commits. A previous version older than that, or one whose digest does not match any
  inspected FAS, is reported as unavailable.
- Prior record citations are not admitted as source support. Only the cited content of batch-linked records is.
- Cited text is attached only to `changed` continuity entries. `unchanged`, `unverified` and omitted entries carry none,
  and `unverified` entries remain gaps.
