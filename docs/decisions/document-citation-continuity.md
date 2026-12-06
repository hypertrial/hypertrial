# Citations written in OpenSpec documents feed citation continuity

Status: implemented for specification generation and review.

## Generation handoff

When a generated OpenSpec document attributes an observation to a Git revision,
write a JSON citation object for each cited file. Use the actual repository
`path` and the full immutable `revision` for that observation. The optional
`source` describes what was inspected. For example,
`{"path":"app.py","revision":"<full task input SHA>","source":"request routing"}`.

A proposal can mention an earlier task input in prose even though its actual
source files are unchanged. The review context only receives continuity for
recognized citation objects. Before committing a generated proposal, check its
added or edited OpenSpec text for the standalone phrase `task input revision`
followed by a full SHA, including a backticked SHA or a line break. Report the
document path and starting line when an occurrence appears outside a recognized
citation object. Retain legacy occurrences when their full lines match the
parent. When the draft edits surrounding text on those lines, it must cite its
source in the supported form.
Ordinary prose and hashes without that marker have no citation authority.

The controller rejects a flagged proposal before scheduling review and gives
the reason to the next generation attempt on the same input. Retries use the
existing job, time and budget limits. On exhaustion the finding remains
inconclusive. Mentat never guesses a path or revision from prose. Review still
uses the existing citation validation, context limits, and independent approval.

Use a model-free Git fixture with a base, an intermediate input revision and a
review candidate. Require the prose proposal to trigger a generation retry,
then require the corrected citations to reach both reviewers and produce
`unchanged` only for matching regular-file blobs and modes with proven ancestry.
Keep invalid or ambiguous citations unverified. Run the focused specification
and citation tests, `scripts/verify` and the dedicated `scripts/verify-worker`
gate on the final revision. The pinned external CLI replay is separate trial
evidence.

## Problem

A specification generator writes citation objects in `openspec/specs/**/spec.md` prose, for example
`{"path":"app.py","revision":"<sha>","source":"..."}`. Only FAS record citations and surface observations fed
`cited_source_continuity`, so a cited file that was byte-identical at an earlier proposal revision had no continuity
entry. Reviewers reported "no cited content or continuity evidence is supplied for that revision" and deferred.

## Decision

- Kinds. `review_spec` only. Its context already includes every `openspec/specs/` document and explains
  `cited_source_continuity`. `generate_spec` is not changed because its output has not been reviewed yet.
  `review_verification` and `review_final` receive no citation continuity at all. `review_final_source` registers
  citations from its source batch with `reserve=False`, against the batch's own budget. Adding document citations to
  these kinds would change proof and batch budgets without a reported failure, so they are excluded.
- Candidates. An object is a candidate only if its own body, up to the next brace, names both a `path` key and a
  `revision` key. Backticked and bare objects are both found. Other JSON examples and ordinary braces are skipped
  silently. Each candidate is decoded with `json.JSONDecoder.raw_decode` over a 4,096-character window. A valid
  citation has a string `path` and a string `revision`. A candidate that does not decode, or has a non-string path,
  or a path over 256 characters, is recorded as `malformed document citation`. A candidate whose revision is not a
  string is recorded as `not a citation: missing or non-string revision`. http(s) paths are not citations and are
  skipped. Exceeding the scan limit (4,096 candidates per document) or the per-document limit (256 citations) is
  recorded as a gap.
- Paths and revisions. A document citation is registered through `cited_record`, so its path is normalized exactly as
  a FAS citation's path is (`src.py:12` becomes `src.py`). Only the `revision` field and the phrase
  `task input revision <40-hex>` in `source` carry authority. One citation whose `source` phrase names a
  different revision than its `revision` field is one `unverified` entry with
  `malformed or ambiguous citation revision`. Two citations of one normalized path at different revisions are each
  judged on their own (changed 2026-12-06, see `docs/specifications/document-citation-revisions.md`; before that they
  were collapsed into one such `unverified` entry).
- Registration loads no file. Document citations are registered with `reserve=False` after FAS and surface citations,
  so FAS always takes the reference budget first. A duplicate (path, revision) is skipped. When the 64-reference limit
  is reached, each remaining specification document gets one gap entry with reason
  `document citations beyond the reference limit are not evaluated`. Nothing raises `ReviewContextCapacity` for
  document citations.
- Continuity is finalized after the final file selection. A document-only entry is a (path, revision) contributed only
  by document citations. Its status is decided against the final context, after the optional-file loop and late
  eviction. Identical endpoints (same mode and blob, ancestor true) with the file in the final context are `unchanged`,
  as for FAS rows. Identical endpoints with the file not in the final context are `unverified` with reason
  `endpoints identical; candidate content not included`. Different endpoints are `changed`. Non-ancestor and
  unavailable revisions keep the existing unverified reasons. Such rows are gaps, which the prompt already tells
  reviewers to assess independently. FAS and surface entries keep their existing rules, including the inclusion gate.
- No content. Document-only entries never receive `cited_content` or `cited_records`.
- Context JSON limit. Document entries are appended last. They are not counted in any budget, so they cannot change
  which files are included. If they would push the context JSON over `CONTEXT_JSON_LIMIT` (500,000 bytes, the same
  limit the FAS-only check uses), they are replaced by one gap per specification document with reason
  `document citations dropped: context budget`. Each such gap is about 365 bytes. If the gaps would not fit either,
  no document entry is added. The limit applies to the context JSON only. The rest of the prompt is not measured.
- Prompt. Unchanged. The existing `review_spec` instruction already explains `cited_source_continuity`, and the
  existing "treat unverified entries as gaps" instruction covers the not-included rows.

## Guarantees

- A document citation never changes `files`, `omitted`, the required-source set, cited content, budget reservations or
  the optional-file eviction order. A test compares every context key except `cited_source_continuity` against the
  same review with document registration disabled, including list order.
- Every row with status `unchanged` has its path in `files`. Every row whose reason says the candidate content is not
  included has its path absent from `files`.
- Document citations never raise `ReviewContextCapacity` or any other error.
- Contexts without document citations are unchanged.

## Limits

- A context within about 365 bytes of `CONTEXT_JSON_LIMIT` after the document rows are dropped cannot take even the
  gap rows. Then no document entry and no gap is added for that review. This is the only case where a document
  citation is silently absent.
- A citation object whose body contains a nested brace is not recognised.
- `src/mentat/autonomy.py` stays under its 240,000-byte limit. Behaviour-preserving trims: the citation-helper wrappers
  `_citation_path`, `_review_citation_path` and `_cited_source_entry`, and the timeout wrapper `_source_timeout`, were
  replaced by direct calls to `autonomy_final_review` and `autonomy_review_inputs`; the `review_kind` payload lookup was
  hoisted; the single-use `diff_limit` local was inlined; and one multi-line expression was joined onto one line.
