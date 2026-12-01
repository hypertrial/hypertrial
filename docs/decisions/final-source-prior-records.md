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
  and other kinds still receive no cited text or records. Caps and never-raise behaviour are unchanged. For
  `review_final_source` the source batch is charged against the room for cited content, because the batch is carried in
  the context but is neither in the caller's `used` nor its `reserved`. Cited text that does not fit is shed with
  `status: unverified` and `reason: context budget exhausted`.
- Prior versions. For each requirement or claim in the plan's current records with `revision.version > 1` and a
  `previous_digest`, the controller searches the newest 64 commits of `.mentat/fas.json` in `base..head`, then `base`,
  for the same id with the canonical digest equal to `previous_digest`. The first match, which is the newest commit
  holding that record, is recorded as `source_batch.records.prior` with its `revision`, `record` and, for a requirement,
  `spec_path` and `spec_content`. `spec_content` is the spec text at that same commit. If the spec changed without a FAS
  change after it, the text shown is the older text, not the text immediately before the revising commit.
- Spec reads are limited to `openspec/specs/`. A prior `spec_path` outside that prefix gets a reason and no content, so
  arbitrary committed files never enter `spec_content`.
- Plan identity. The `prior` key is absent when there is nothing to report. For a session without revisions the plan
  `id`, batch ids and `source_batch_ids` are unchanged. For a session with prior entries the plan `id` is recomputed,
  and batch ids, `source_batch_ids` and the review cohorts derived from them change too.
- Prompt. `prompt_task` writes only the id of `source_batch` into the `Task:` line. The full batch, with its prior
  payload, appears once, in `SOURCE_CONTEXT_JSON`, below the untrusted-data sentence. Before this change the batch was in
  both places and only the context was measured.
- In-flight jobs. This prompt change alters the prompt of every `review_final_source` batch, not only batches with prior
  entries. The input validation compares the saved prompt byte-for-byte with the current one. A `review_final_source`
  job whose prompt was recorded before this change fails with `source prompt differs from current controller input`
  after the upgrade and has to be re-run. The controller does not migrate such jobs.
- Unavailable entries. A missing digest match, an unreadable or malformed commit, an unreadable spec, or a spec path
  outside `openspec/specs/` gives `status: "unavailable"` or a `reason` on the entry. These cases do not raise.
- Budget. Prior payload is capped at 96,000 bytes of JSON per plan. Spec text that does not fit is dropped and the entry
  keeps its record with a reason. Entries that still do not fit are counted in one trailing entry with
  `status: "omitted"`, and `FINAL_SOURCE_NOTE` tells reviewers to treat that entry as a gap. Prior payload is not charged
  to `_source_context`'s `reserved` accounting. The hard guarantee is the existing check there: a batch whose serialized
  context exceeds 500,000 bytes raises `ReviewContextCapacity` and is never sent, and `_final_source_batches` splits on
  that error. The 96,000-byte cap limits how much prior payload any batch can carry. It does not prevent a
  single-obligation capacity failure: if one obligation still exceeds capacity with the prior payload included, that
  failure takes the existing capacity-failure path, which blocks the session. Prior payload can cause that failure, but
  it cannot cause an oversized send.
- Aggregate `review_final`. Aggregate jobs copy the first batch's payload, so their `Task:` line now names that
  batch only by id. The aggregate reviewer works from `source_coverage` in its context and does not need that
  batch's records.
- Not changed here. Two older prompt-size gaps remain: aggregate `review_final` still carries `source_coverage` in
  both `Task:` and the context, and `check_summary` in a `review_final_source` `Task:` line is not measured. Neither
  is made worse by this change.
- Reviewer instruction. The final source prompt explains `cited_content`, `cited_records`, `source_batch.records.prior`,
  the unavailable entries and the omitted entry.

## Limits

- The search is bounded to 64 commits. A previous version older than that, or one whose digest does not match any
  inspected FAS, is reported as unavailable.
- Prior record citations are not admitted as source support. Only the cited content of batch-linked records is.
- Cited text is attached only to `changed` continuity entries. `unchanged`, `unverified` and omitted entries carry none,
  and `unverified` entries remain gaps.
- `src/mentat/autonomy.py` is 239,929 bytes at this commit (cap 240,000). `docs/implementation-evidence.md` records
  239,849 bytes for an earlier 2026-11-28 change and is left as written, because it is a dated record.
