# Verification suite performance

## Scope

Reduce the time of the full native verification gate. Keep the existing test cases, documented prerequisite skips, protected Linux checker gate, and release gates. Compare changes with a six-worker work-stealing baseline at `49fa47ee6cf3320fbf26419f74b89fa001776d98`. Use approximately 12 minutes as the first native-gate performance target.

## Changes and invariants

- Provide an opt-in pytest timing report with test IDs, setup, call and teardown times, outcomes and skips, and per-worker runtime and peak memory. Write from the controller to a fresh local file. Keep timing flags out of nested pytest runs. Measure worker counts using the same full-suite selection, with a matching worker count for the before-and-after comparison.
- In correction endpoint validation, check every requirement and materialize each referenced specification path once per committed endpoint. Keep verified absence and full specification validation, including a requirement ID check for each record sharing a document.
- Use bounded Git object batches to verify and read related source-review files at a fixed commit. Each result binds a regular file's mode, object ID and bytes through verified commit, tree and blob objects. Preserve ordered results, optional-read failure isolation, and required-source failures. Keep all checks of saved prompts, manifests, revisions and policy at their existing boundaries. Scope reuse to one logical operation and one repository and commit.
- Seed an isolated, valid approval record through the normal evidence writer when a synthetic proof-campaign test begins after approval. Keep the CLI approval flow in the end-to-end CLI campaign test and direct tests of approval. Preserve ledger, checker and approval assertion coverage.

## Verification

Verify file identity and byte equivalence, missing paths, ordering, duplicate inputs, multiple commits, size limits and Git subprocess counts. Check cases with several requirements sharing a document, including a missing requirement ID. Run the existing correction, citation, source receipt, publication and proof suites. Validate timing artifacts in serial and multi-worker pytest sessions, including skip/failure handling and nested pytest invocation.

Record exact-revision Ruff, Claims Spec, native completion and protected Linux results. Record the full-suite timing profiles and worker-count comparisons with test totals and prerequisite skips. Keep elapsed time diagnostic and use subprocess-count assertions for regressions. Use the existing checker and release isolation. Run no replay provisioning as part of this change.

## Implementation evidence

Baseline and final gate timings, independent review, and remaining calibration limits will be recorded here.
