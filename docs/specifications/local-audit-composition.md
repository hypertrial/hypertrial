# Module-scoped local Audit

## Intended behavior

`mentat check --audit-scope PATH` accepts a reviewed JSON manifest for a clean, pinned source checkout. The manifest groups tracked regular files into components and records obligations, their source files, dependencies, and commands drawn from the existing configured checks. Scope controls which source groups Mentat works through. The accepted FAS continues to account for the whole repository, including unexamined paths.

The local run pins the manifest and ordered check plan. It retains `composition.json` alongside the ordinary report. Each outcome is scoped to the named obligation and the latest accepted checkpoint. A boundary obligation depends on current component evidence and its own configured check. An incomplete dependency or absent or stale check leaves an inconclusive outcome. A failed check is a reproducible native violation only when its result matches a registered exit code and exact witness line. Other failures remain inconclusive for that obligation. The report retains evidence IDs for inspection without copying application output or treating model proofs as native execution evidence.

## Manifest

Supply `version: 1` and the full `source_revision` of the checkout. Order the
`components` as Mentat should examine them. Each component has an `id` and an
ordered list of tracked regular `paths`. Each path belongs to one component.

Each entry in `obligations` has an `id`, a distinct `requirement_id` for the
accepted FAS requirement, its exact approved `statement`, and a tracked
`source` path present in the component lists. The accepted requirement must
refer to that source, which stays pinned to its original contents. Use a
committed contract as the source when Mentat will add observations to an
OpenSpec document. The FAS requirement can cite the contract and keep the
generated observations in its own document. The FAS and workspace
configuration serve as run inputs and are ineligible as approved sources.

The entry also names one or more `components` by ID, a `depends_on` list of earlier
obligation IDs, an `assumptions` list, and a nonempty `checks` list of exact
argument vectors from the configured check plan. A boundary obligation names
each participating component and depends on a single-component obligation for
each of them. A registered `witness` is optional and contains a `command`,
`exit_code`, and exact `stdout_line`.

Scoped specification jobs preserve the approved source files. Feedback and
revision jobs use the same component scope as the original generation.

The format records scoped evidence about registered behavior. These outcomes
do not grant acceptance or publish authority. The ordinary Audit report remains
the record of repository inventory and all other gaps.

## Compare retained runs

Pass `--keep-snapshot` to both runs and compare their private run directories.
Run the comparator with the same Mentat build and the manifest used for the
scoped run. Supply `--controls-passed` after the registered controls pass.

```sh
uv run --locked --no-sync python scripts/compare-audit-composition SCOPE BASELINE_RUN SCOPED_RUN --controls-passed
```

## Verification

- Exercise manifest validation, source and check plan pinning, module scheduling, continuation, and preservation of the default Audit workflow.
- Verify deterministic clean, wrong-checkpoint, and missing-evidence cases. The wrong-checkpoint fixture must prove that a previously passing check cannot support a later checkpoint.
- Transfer the same mechanism to the optimizer/evaluator boundary in `expression` on a private copy. Compare clean behavior and the registered division-by-zero regression with the repository's native tests. Treat the solver's model checks as separate evidence.
- Run a matched clean Codex pair on Mentat with one arm per source selection mode, equal resources, and a fixed set of obligations. Run the clean pair on `expression` only if all controls hold, no baseline verified obligations are lost, and Mentat improves verified obligations per token by at least 20%.

## Working-tree review evidence

The review on base `035c59d` covered immutable approval sources, scoped
generation on follow-up jobs, and execution identity changes. The default
`scripts/test-dev` suite passed 372 tests. A targeted `scripts/test-dev` run
passed 52 projection, scheduler, comparison, and execution fingerprint tests.
The host completion suite and the dedicated Linux gate remain pending for
these working-tree fixes.
