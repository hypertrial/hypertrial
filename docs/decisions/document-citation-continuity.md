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
- Parsing. `autonomy_spec_scope.document_citations` considers only braces that open an object with a `path` key. Each
  candidate is decoded with `json.JSONDecoder.raw_decode` over a 4,096-character window. A valid citation is a JSON
  object with string `path` and string `revision`, written backticked or bare. http(s) paths are not citations and are
  skipped. Malformed or oversized candidates, paths over 256 characters, the scan limit (4,096 candidates per document)
  and the per-document limit (256 citations) are recorded as gaps. Malformed text yields no citations and never raises.
- Revision authority. Document citations use `cited_record`, as FAS citations do. Only the `revision` field and the
  phrase `task input revision <40-hex>` in `source` carry authority. A `source` phrase that conflicts with `revision`
  is malformed or ambiguous. Conflicting revisions for one path across document citations make every citation of that
  path one `unverified` entry with `malformed or ambiguous citation revision`.
- Registration loads no file. Document citations are registered with `reserve=False` after FAS and surface citations,
  so FAS always takes the reference budget first. A duplicate (path, revision) is skipped. When the 64-reference limit
  is reached, each remaining specification document gets one `unverified` gap entry with reason
  `document citations beyond the reference limit are not evaluated`. Nothing raises `ReviewContextCapacity` for
  document citations.
- Continuity. A document-only entry is a (path, revision) contributed only by document citations. It is judged by
  endpoint identity. An unavailable or non-ancestor revision keeps the existing unverified reasons. Equal (mode, blob)
  at both endpoints is `unchanged`, even if the candidate file is not in the context; the reason then reads
  `candidate content not included; endpoints identical`. Different content is `changed`. FAS and surface entries keep
  their existing rules, including the inclusion gate.
- No content. Document-only entries never receive `cited_content` or `cited_records`.
- Prompt size. Document entries are appended after the optional-file loop, late eviction and the FAS-only prompt
  check. They are not counted in any budget, so they cannot change which files are included. If they would push the
  prompt over 500,000 bytes, they are replaced by one gap per specification document with reason
  `document citations dropped: context budget`. If even those gaps would not fit, no document entries are added.
- Prompt. Unchanged. The existing `review_spec` instruction already explains `cited_source_continuity`.

## Guarantees

- A document citation never changes `files`, `omitted`, the required-source set, cited content, budget reservations or
  the optional-file eviction order. The review context is the same as without the document citations, apart from the
  appended entries and the specification text itself.
- Document citations never raise `ReviewContextCapacity` or any other error.
- Contexts without document citations are unchanged.

## Limits

- A document-only entry with `unchanged` status says the endpoints are identical. The file's text is not in the context
  unless the ordinary pass includes it, so a reviewer needing its text must inspect the repository.
- A prompt within about 300 bytes of the limit can drop the gap as well, leaving no document entry and no gap for that
  review. This is the only case where a document citation is silently absent.
- A citation object that contains a nested brace is not recognised.
- `src/mentat/autonomy.py` stays under its 240,000-byte limit. Behaviour-preserving trims: the citation-helper wrappers
  `_citation_path`, `_review_citation_path` and `_cited_source_entry`, and the timeout wrapper `_source_timeout`, were
  replaced by direct calls to `autonomy_final_review` and `autonomy_review_inputs`; the `review_kind` payload lookup was
  hoisted; the single-use `diff_limit` local was inlined; and one multi-line expression was joined onto one line.
