# Inherited inventory gaps in specification generation

## Failure

The diagnostic self-audit of Mentat `757ef97` on engine `64361ea` never produced
a specification. The audited checkout tracked 371 paths and its committed
`.mentat/fas.json` listed 324 surfaces. Generation is asked for a bounded patch
of changed records, so all three attempts left the same 47 tracked paths out.
`validate_specification` rejected each with `surface inventory omits tracked
paths`. The message names no paths and a retry receives no error text, so no
attempt could succeed. Any repository that commits a file without updating its
FAS has the same permanent failure.

## Intended behavior

Before validating a generated specification against an existing committed FAS,
the controller adopts each tracked path that the committed FAS does not list
and the candidate also does not list. Each adopted path becomes
`{"path": <path>, "status": "unexamined", "requirement_ids": []}` in the
candidate FAS, and the changed FAS is staged with the proposal. This is the row
the controller already adds for newly created paths.

A requested revision of that proposal must still be retried. Deriving the
reviewed change compares the committed base with the draft, so reading the
committed base must not fail because its own inventory is incomplete.

A capacity retry of a correction restarts from the accepted base. When that
base is the correction's own input, it is read without the completeness rule
and generation adopts the missing paths again. Any other correction input is a
proposal head and stays strict.

## Invariants

- A path that the committed FAS lists and the candidate drops is still rejected
  with `surface inventory omits tracked paths`.
- A repository with no committed FAS still needs a complete inventory from the
  generator.
- Duplicate paths are still rejected.
- An adopted row asserts nothing. It carries no requirement link, note or proof,
  and it counts as an unmapped surface wherever unmapped surfaces are reported.
- The complete candidate inventory is still validated before publication.
- No model call is added and no application file is changed.
- A read-only selected-surface qualification still stages nothing. Adoption is
  off there and an incomplete committed inventory is rejected as before.
- The draft endpoint of a reviewed change is still validated for completeness.

## Regression surfaces

Parent-inventory validation and the new-path repair in
`Coordinator` proposal handling, `autonomy_spec_scope.validate_specification`,
FAS patch application, publication validation, and the generation prompt
sentence that describes controller-added rows. `src/mentat/autonomy.py` must
stay within its 240,000-byte limit.

## Verification

- A model-free regression where the committed FAS omits a tracked path and the
  generator patches only other records: it fails before the change and the
  accepted candidate lists the path as `unexamined` after it.
- A model-free regression where one reviewer requests a revision of a proposal
  made over an incomplete committed FAS: the retry is enqueued.
- A model-free regression for the selected-surface mode over an incomplete
  committed FAS: nothing is staged.
- The existing dropped-path, duplicate-path and publication tests stay strict.
- Replay the three retained generator patches from the failed self-audit
  through patch application and validation without a model.
- Run focused tests, `scripts/verify`, and `scripts/verify-worker` on the
  dedicated Linux worker on the exact revision. Record the results here.
- Re-qualify the fixed engine as [standalone convergence](standalone-convergence.md)
  requires.
