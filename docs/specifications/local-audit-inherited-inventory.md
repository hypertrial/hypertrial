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

## Implementation evidence

Verified code revision `902746c3f990e471e2a3d276ad30b735c19ec779`. Later commits on the branch change documentation only.

- Each new regression failed before its fix and passes after: `test_tracked_path_missing_from_committed_fas_is_adopted_unless_listed_path_is_dropped`, `test_revision_over_committed_fas_gap_enqueues_retry`, `test_correction_capacity_retry_over_committed_fas_gap_succeeds` and `test_scoped_generation_adopts_nothing_over_incomplete_committed_fas`. `test_inherited_adoption_without_committed_fas_and_other_checks_stay_strict` is a guard and passes on both sides.
- An independent verifier replayed the three retained generator patches from the failed self-audit at `fc7cf97`, without a model. Each raised `surface inventory omits tracked paths` under the strict rule and returned under adoption. The controller step added exactly the 47 missing paths and one new specification file as `unexamined` rows, and a strict validation of the result passed. Removing a path that the committed FAS lists still raised the error. The replay mimics the controller block and does not run the coordinator end to end.
- Native completion ran `UV_OFFLINE=true PIP_NO_INDEX=1 PYTHONDONTWRITEBYTECODE=1 RUFF_NO_CACHE=true PYTEST_XDIST_AUTO_NUM_WORKERS=6 PYTEST_ADDOPTS='--dist=worksteal --tb=short -r fEs -p no:cacheprovider' scripts/verify` at umask `022` with Hypothesis storage outside the checkout. Ruff and the Claims Spec check passed. Pytest reported **3,260 passed, 53 skipped** in 945.22 seconds. The skips are the Linux checker, Lean and local replay mirrors.
- Protected Linux verification ran `scripts/verify-worker` on the dedicated aarch64 worker `mentat-autonomy` from `git archive 902746c`, with `/opt/mentat-tools/bin` and `/opt/mentat-tools/.venv/bin` on `PATH`, `UV_PROJECT_ENVIRONMENT=/opt/mentat-tools/.venv`, the archived `src` on `PYTHONPATH`, `UV_OFFLINE=true` and `PYTEST_ADDOPTS='-p no:cacheprovider --tb=short'`. **45 passed, zero skips** in 329.88 seconds.
- `src/mentat/autonomy.py` is 238,100 bytes against its 240,000-byte limit.
- Three independent review rounds. The first found that a requested revision still stopped on the committed base and that adoption staged rows in selected-surface mode. The second found that a correction's capacity retry still stopped. Both were fixed and retested. The third found no blocking defect.

## Known limitation

If a first proposal deletes a specification file that the committed FAS never
listed, a reviewer requests a revision, and the correction then reaches a
capacity limit, the retry adopts that path again and stops with `correction
scope excludes surfaces`. The session fails closed and loses nothing. The third
review found this by reading the code. It is not reproduced and not fixed here.
Review-side capacity retries and a correction retry that drops a listed path
have no dedicated test.
