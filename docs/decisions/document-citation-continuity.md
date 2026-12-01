# Citations written in OpenSpec documents feed citation continuity

Status: implemented for specification review (2026-12-01).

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
- Parsing. `autonomy_spec_scope.document_citations` decodes each `{` with `json.JSONDecoder.raw_decode` over a
  4,096-character window. Only JSON objects with string `path` and string `revision` are kept. Backticked and bare
  objects are both found. http(s) paths, paths over 256 characters and duplicate (path, revision) pairs are dropped.
  At most 4,096 braces per document are tried, and at most 256 citations are kept per document. A document that
  yields 256 citations records a gap. Malformed input yields nothing and does not raise.
- Revision authority. Document citations use `cited_record`, the same helper as FAS citations. Only the `revision`
  field and the phrase `task input revision <40-hex>` in `source` carry revision authority. Malformed or ambiguous values
  become `unverified` with `malformed or ambiguous citation revision`.
- Reference limit. The 64-reference limit is checked before each document citation is registered. Document citations
  are registered after FAS and surface citations, so FAS citations always take precedence. A duplicate (path, revision)
  is skipped silently. When the limit is reached, the remaining document citations are not registered. Instead one
  `unverified` gap entry names the specification document with the reason
  `document citations beyond the reference limit are not evaluated`. Nothing raises `ReviewContextCapacity` for
  document citations.
- Reserve semantics. A valid document citation is registered with `reserve=True`, as a FAS record citation is in
  `review_spec`, so its path joins the required set and `continuity` can be `unchanged` when the file is included.
  Unlike FAS, a document-only path is best effort. It is loaded after all other required files, only if it is at most
  64,000 bytes, and only if the review still has room for one `DOCUMENT_REFERENCE_BYTES` (1,024) per continuity entry.
  If it cannot be loaded, it is left out, and its continuity entry reports `candidate source is not included`. It is
  never a capacity failure. A path that the proposal changed is not best effort. It keeps the ordinary inclusion path,
  so a changed document-cited file that the ordinary pass includes is still reported as not included, which is the
  conservative reading.
- Prompt. No change. The existing `review_spec` instruction already explains `cited_source_continuity`.

## Consequences

- A review that fits without document citations can still omit optional files, because best-effort document-cited
  files load before optional source. Omitted optional files are reported as before.
- FAS citation behaviour, the FAS reference limit and every other context kind are unchanged.
- `src/mentat/autonomy.py` stays under its 240,000-byte limit. Behaviour-preserving trims were made there. The
  citation-helper wrappers `_citation_path`, `_review_citation_path` and `_cited_source_entry`, and the timeout wrapper
  `_source_timeout`, were replaced by direct calls to `autonomy_final_review` and `autonomy_review_inputs`. The
  `review_kind` payload lookup was hoisted, and the single-use `diff_limit` local was inlined.
