# Document citations to several revisions of one path

Status: implemented; evidence below.

## Problem

In `review_spec`, citations written in an included OpenSpec document are
registered by `autonomy_spec_scope.document_references`. When a document cited
one path at more than one revision, all of those citations were replaced by a
single row with status `unverified` and the reason "malformed or ambiguous
citation revision". The review prompt tells reviewers to defer on unverified
continuity, and a deferral ends the revision rounds.

A specification revised over several rounds naturally cites a file at more
than one proposal revision: each round's task input revision is different.
The 2026-12-06 application run on `05038b9` ended without an accepted
specification for this reason, although the cited file was byte-identical at
every cited revision (`standalone-convergence.md`, open decision 7).

## Decision

The owner approved the change on 2026-12-06. Two revisions of one path are two
well-formed citations, not an ambiguous one. Each is registered and judged on
its own, as citations in the specification record already are.

## Intended behavior

- Each `(path, revision)` written in an included OpenSpec document yields its
  own continuity row: `unchanged` when the file is identical at the cited
  revision and the candidate, `changed` when it differs, `unverified` for the
  existing reasons (file not in the final context, revision not an ancestor,
  and so on).
- A path written with a line anchor (`src.py:12`) is the same path as before.

## Invariants (unchanged)

- A single citation object that itself names two revisions (a `revision` field
  and a different "task input revision" in `source`), or a malformed revision,
  is still one unverified row with the same reason.
- Document citations load no file and reserve nothing.
- The 64-reference limit still turns excess document citations into one gap
  per document, never an error.
- Keys already held by specification-record or surface citations keep their
  rules.
- Other review kinds are unaffected.

## Regression surface

More rows per path can reach the reference limit sooner; the limit behavior
above covers it. `continuity_by_path` already holds a list of rows per path.

## Verification

- `tests/test_autonomy_citation_continuity.py`: two revisions of an unchanged
  file are each `unchanged` (plain and line-anchored); with one revision
  before a source change and one after, the rows are `changed` and
  `unchanged`. These replace the two tests that pinned the collapse.
- `tests/test_autonomy_spec_scope.py`: `document_references` returns both keys.
- An unknown revision stays `unverified` beside a verified revision of the
  same path; a document revision beside a specification-record revision of the
  same path is judged on its own (added after review).
- The first four fail without the change and pass with it.
- Both gates on the exact revision; independent review.

## Separate findings (pre-existing, not changed here)

From the independent review of `6b6daa9`:

- When two documents cite the same `(path, revision)`, only the first owns the
  key, so a budget drop reports a gap for the first document only.
- If even the per-document gap rows do not fit the context, document rows are
  dropped with no gap row at all.
- `document_references` catches `ValueError`, which includes
  `ReviewContextCapacity`; unreachable while the limit guard runs before each
  registration.

## Evidence


Revision `a71697f` (2026-12-06). Logs:
`reports/verify-logs/2026-12-06-citation-revisions/a71697f/`.

- Fail before, pass after: with the source change stashed,
  `pytest -n0 tests/test_autonomy_citation_continuity.py tests/test_autonomy_spec_scope.py -k "several_revisions or register_without_reserving"`
  gave 4 failed; with it, all pass.
- Linux gate, `scripts/verify-worker` in the `mentat-autonomy` worker on a
  `git archive` of the revision: 45 passed, 0 skipped, 184.46 s.
- macOS gate, `scripts/verify` with four xdist workers: 3,342 passed,
  53 skipped (Linux-only and Lean prerequisites), 1,242.00 s.
- Independent review of `6b6daa9`: no blocking finding. It confirmed that no
  consumer assumes one document key per path, that no new error can be raised,
  and that a changed file cannot be reported unchanged. Its request for two
  more tests was met in `a71697f`; its three pre-existing findings are listed
  above. The first Linux run on `6b6daa9` also passed (45 passed, 184.46 s).
