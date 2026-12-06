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

## Evidence

Recorded below when the gates have run.
