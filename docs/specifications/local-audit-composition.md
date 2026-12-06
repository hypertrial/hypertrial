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

Audit proposals preserve the approved source files. Scoped feedback and
revision jobs use the same component scope as the original generation.

The format records scoped evidence about registered behavior. These outcomes
do not grant acceptance or publish authority. The ordinary Audit report remains
the record of repository inventory and all other gaps.

When a source correction establishes a new accepted FAS checkpoint, queue
its configured Audit checks on that exact head. Earlier evidence stays bound
to its own head. Corrections do not enable new Audit investigations, and an
unaccepted or fenced revision remains ineligible for native credit.

## Approved contract and generated notes

Set `notes_path` to the writable `openspec/specs/<capability>/spec.md`
for generated specification observations. An obligation names its approved
contract in `source`. When its FAS requirement lives in OpenSpec, that
requirement cites the approved source and preserves the registered statement.
An existing destination must be a regular file. Existing parent directories
must be real directories, and the destination must be separate from each
approved source. Before contacting the model, Mentat validates the destination
and verifies the snapshot contains the pinned approved Git bytes. Proposals
preserve those files, and Mentat compares the approved bytes again at the
accepted checkpoint before granting credit.

Use the same manifest with `--whole-repo` to register the same obligations,
notes destination and check plan while retaining standard source selection.
Record the selection mode with the run so it remains distinguishable during
resume and comparison. Existing manifests and unregistered Audit runs keep
their default behavior.

The `expression` pilot pins `docs/contract.md` and checks three concrete cases
drawn from R2, Evaluation and EXPR-002. In isolated checkouts verify that adding
notes preserves credit, changing the approved contract blocks credit, the
registered optimizer regression earns a native violation, and missing evidence
leaves the affected obligation incomplete. Record the live scoped gate and the
matched whole-repo and scoped results separately from token savings.

## Compare retained runs

Run the arms in separate clean checkouts of the same revision. Pass the same
manifest and `--keep-snapshot` to both. Use `mentat check --audit-scope PATH
--whole-repo --keep-snapshot` for the whole-repository arm and `mentat check
--audit-scope PATH --keep-snapshot` for the scoped arm. Keep the Mentat build,
backend, model, check plan, and time limit matched.

Use the comparator on the retained private run directories. Supply
`--controls-passed` after the registered controls pass. Comparisons with a
notes destination require both arms to have registered the manifest before
execution. For historical manifests without `notes_path`, the comparator can
still grade a baseline that ran before whole-repo registration was available.

```sh
uv run --locked --no-sync python scripts/compare-audit-composition SCOPE BASELINE_RUN SCOPED_RUN --controls-passed
```

## Verification

- Exercise manifest validation, source and check plan pinning, module scheduling, continuation, and preservation of the default Audit workflow.
- Verify deterministic clean, wrong-checkpoint, and missing-evidence cases. The wrong-checkpoint fixture must prove that a previously passing check cannot support a later checkpoint.
- Transfer the same mechanism to the optimizer/evaluator boundary in `expression` on a private copy. Compare clean behavior and the registered division-by-zero regression with the repository's native tests. Treat the solver's model checks as separate evidence.
- Run a matched clean Codex pair on Mentat with one arm per source selection mode, equal resources, and a fixed set of obligations. Run the clean pair on `expression` only if all controls hold, no baseline verified obligations are lost, and Mentat improves verified obligations per token by at least 20%.

## Rollout evidence

The sealed rollout build `82efd749cbad1968fe6bc0fdd026685b9ffc7478` passed
`scripts/verify` with 3,505 tests passed and 53 skipped, and passed all 45
`scripts/verify-worker` fixtures on dedicated Linux with zero skips.

Both matched `expression` runs preserved the approved contract and verified
the three registered example obligations. The whole-repository arm used
829,930 tokens and the scoped arm used 613,947. These results cover the
registered cases on the pinned revision. Broader proof and review gaps
remain in the Audit reports.
