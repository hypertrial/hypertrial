# Fixes for the review findings recorded on 2026-12-06

The independent reviews of [`document-citation-revisions.md`](document-citation-revisions.md)
and [`one-guest-command-and-deferral-questions.md`](one-guest-command-and-deferral-questions.md)
recorded findings that were older than the change under review and left them
unfixed. The owner asked for them to be fixed. One specification, one change.

## Intended behavior

1. **Projection secret pattern.** In `autonomy_projection._SECRET` the `sk-`
   alternative matches only when `sk-` is not preceded by a letter or digit.
   "task-level" and "risk-free" no longer make the projection drop a summary;
   `sk-` at a word start or after `_` or `-` (`KEY_sk-…`, `x-sk-…`) is still
   dropped, whatever its length. The other alternatives are unchanged.
2. **A deferral that cannot be shown.** In `local_report.build`, a `defer`
   decision with no `statement` and no `summary` string (the projection
   withheld it) adds one gap, source `deferral`, "a reviewer deferral could
   not be shown". It appears once however many deferrals are withheld.
3. **Deeply nested deferral text.** `_deferral_text` treats text that raises
   `RecursionError` when parsed like text that is not JSON: it is asked as
   written and the report is still written.
4. **Answer message length.** `_message` no longer escapes non-ASCII
   characters, so a question or answer in a non-Latin script is measured by
   its characters against `MESSAGE_LIMIT`.
5. **Two documents citing the same file revision.** `document_references`
   records every specification document that wrote a citation key, not only
   the first. When document citations are dropped for the context budget,
   each of those documents gets its gap row. The controller's citation
   registration returns the key it targeted, so a later document is credited
   even when it writes the citation differently (a line anchor, a malformed
   revision).
6. **No silent drop.** When neither the document entries nor the
   per-document gap rows fit the context limit, `attach_document_entries`
   tries one gap row for all documents together (path `openspec/specs`,
   reason "document citations dropped: context budget") before it falls back
   to the continuity entries alone.
7. **Tests owed.** A `LocalWorker` call that is waiting for the guest when
   the worker is cancelled returns `incomplete` without starting its command;
   the trusted checker path waits for the same lock; a host path inside the
   `findings` of a structured deferral is redacted in the question.

8. **Report and Codex-error redaction.** Added on the owner's request after
   the re-review. `local_report._SECRET_TOKEN` and the `sk-` and JWT
   alternatives of `local_command._CODEX_SECRET` use the same boundary as
   item 1: a key or token is redacted unless it directly follows a letter or
   digit. Before, one that followed `_` or `-` (`KEY_sk-…`) reached
   `report.json`, `report.html` or the terminal unredacted. Minimum lengths
   are unchanged, so "disk-sk-x" and "risk-management" stay as written.

## Invariants

- Report schema version stays 1.
- Nothing that the projection withheld before for being a secret or a host
  path, other than text matching only the unanchored `sk-` form, is shown now.
- `document_references` still returns a mapping whose keys are the citation
  keys it added; `attach_document_entries` keeps its signature.
- Plain-text deferrals, question ids of existing questions whose text is
  ASCII, exit codes and report status do not change.

## Not changed, and why

- `document_references` catches `ValueError`, which includes
  `ReviewContextCapacity`. The limit guard runs before each registration, so
  the case cannot occur, and the class lives in the controller module that
  this one must not import.
- A reviewer's suspected defect that is deferred as unresolved is put to the
  owner as a question. That is the behavior item 5 of the standalone
  criterion asks for; changing it is a product decision.
- The time budget of a check is fixed before the call waits for the guest.
  Moving it changes the controller's deadline handling and is left for a
  change of its own.
- If even the single gap row of item 6 does not fit, the continuity entries
  alone are sent, as before.
- An answer message already delivered in a session in flight was built with
  the escaped form; after item 4 a question with non-ASCII text is sent again
  on the next run.

## Tests

One test per item 1 to 6, the three of item 7 and two for item 8, in the
existing test files of each module.

## Review

Items 1 to 7 were implemented by one agent and reviewed by another.

- Review of `7b882cd`: a later document was still not credited when it wrote
  the citation differently (item 5), and the first `sk-` boundary let a key
  through after `_` or `-` (item 1). Both fixed in `ad08cea`, with the runtime
  tests made unable to hang and the changelog corrected.
- Re-review of `ad08cea`: every finding resolved, no blocking defect. It
  raised the report-layer boundary, which became item 8.
- Review of `ae6bd57` (item 8, written by the coordinating agent): nothing
  blocking; the change only adds redaction.

Recorded, not fixed:

- Item 8 can redact a non-secret: a hyphenated name with a standalone `sk`
  segment and a tail of 20 characters (8 in Codex error text), for example
  `my-sk-learn-pipeline-config-v2`. Judged uncommon.
- `local_report._SECRET_TOKEN` is case-sensitive; the projection and Codex
  patterns are not. `autonomy_responses._KEY_PATTERN` has no boundary at all
  and over-redacts.
- `document_references` checks the raw citation key before the registered
  one, so a citation whose raw path equals a registered key that itself ends
  in a line suffix is skipped without normalization, as before.
- When the reference limit is reached, every later gap reason of a document
  is replaced by "beyond the reference limit".
- The local feedback limit counts characters; the HTTP control path counts
  UTF-8 bytes. Local runs do not use the HTTP path.
- The deep-nesting test of item 3 uses text longer than the projection lets
  through; on Python 3.12 the error needs far deeper nesting than 4,096
  characters allow, so the case does not occur in a real run.
- A `defer` decision whose `statement` is a non-string and whose `summary` is
  a string asks nothing and adds no gap; the ledger writes no such record.
- The Codex redaction test has no control for a key that follows a letter.

## Evidence

Revision `ae6bd57` (the later commit changes only documents), 2026-12-06.
Logs: `reports/verify-logs/2026-12-06-review-findings/ae6bd57/`.

- Linux worker (`mentat-autonomy`), `scripts/verify-worker` on a `git archive`
  of the revision: 45 passed, no skips, 319.50 s.
- macOS, `scripts/verify` with `PYTEST_XDIST_AUTO_NUM_WORKERS=4`, offline:
  3,430 passed, 53 skipped, 1,350.06 s.
- The Linux gate also passed on `7b882cd` (281.57 s) and `ad08cea`
  (270.76 s); the macOS runs on those two were stopped when the code changed.
- No audit was run on this revision. The standalone exit test was recorded on
  engine `8c6593b`; these changes alter the execution identity.
