# Project contracts and CLI

Mentat reads the contract and its supporting files from `.mentat/` at the reviewed `--base` commit. It stages implementation files from the candidate `--rev`. Use full commit IDs for both. The candidate can modify its own implementation and tests. The approved files come from the chosen base on every run.

## Write a contract

Create `.mentat/contract.json` and commit it along with the approved models and check scripts. The [quickstart](../examples/quickstart/create.sh) shows a complete contract.

| Field | Contents |
| --- | --- |
| `version` | Manifest version `1`. |
| `claims` | Entries with unique `id`, human-readable `statement`, and optional `assumptions`, `provenance`, and `assurance`. |
| `review` | Optional reviewer-facing overview, scope limits, example links, and capability groups. Requires a short `title` on each claim. |
| `formal` | Entries with `id`, `claim`, `engine`, and the relative `source` file. |
| `behavior` | Entries with `id`, `claim`, and `argv`. Optional `timeout_seconds` defaults to 60 and supports 1–600. Optional `violation_exit_codes` defaults to `[1]` and supports 1–124. Optional `artifacts` lists flat output filenames. Optional `selectors` is a list of arguments expanded at a standalone `{selectors}` element in `argv`. See [named cases and negative controls](#named-cases-and-negative-controls) for the optional evidence settings. |
| `docker_image` | Runner image reference in the form `repository@sha256:<digest>`. `verify` requires it. |
| `base_files` | Optional list of tracked file paths outside `.mentat/` to load from the base commit. |
| `source_mutations` | Optional approved `.mentat/` path for a source mutation qualification manifest. |

Every claim needs a behavior check. At least one claim needs both a formal and a behavior check. Use IDs made from letters, digits, dots, underscores, and hyphens, starting with a letter, digit, or underscore. Claim and check IDs are unique across the manifest.

- **Z3** uses the bundled solver. With `engine: "z3"`, set `expected` to `"sat"` or `"unsat"`. Supported source commands are `set-logic`, `declare-const`, `declare-datatype`, `declare-datatypes`, `declare-fun`, `declare-sort`, `define-fun`, `define-fun-rec`, `define-funs-rec`, `define-sort`, and `assert`. For UNSAT, provide a separate `counterexample` file containing only assertions. Mentat first checks the source alone for satisfiability, then checks both files together for a counterexample.
- **Lean** uses Lean 4.31.0 on the Mentat host. Set `theorem` to a plain Lean identifier declared in `source`, such as `"Example.clamp₀"`. Put `lean` on `PATH`. A toolchain launcher such as elan works when it is found through an absolute `PATH` entry: if the launcher exits with an error in Mentat's clean environment, Mentat asks it once, from a fresh directory, where the selected toolchain is installed (`lean --print-prefix`), then runs and records that toolchain's own `lean`. That one call receives only `PATH`, `HOME`, `ELAN_HOME`, `ELAN_TOOLCHAIN` and the locale, and it is the launcher acting as usual, so install the toolchain beforehand; elan may otherwise start installing it. With elan, select the version with the default toolchain or `ELAN_TOOLCHAIN=leanprover/lean4:v4.31.0`. Sources can import Lean’s bundled libraries or use an import-free prelude. Mentat compiles the source, re-checks the compiled model's declarations with the same toolchain's `leanchecker`, then audits the theorem's transitive axioms. `leanchecker` must sit beside the `lean` Mentat runs. Review Lean source as executable code because elaboration can run code with the operator’s permissions. Approval explicitly covers this host execution even when behavior checks use Docker.

For behavior, the working directory is the staged candidate root. Each `argv` element is one argument and may be empty after the command name. A leading `{checks}/` selects an approved file relative to `.mentat/`. For example, use `["/bin/sh", "{checks}/check.sh"]`. The runner sets `MENTAT_CANDIDATE_DIR`, `MENTAT_CHECKS_DIR`, and `MENTAT_ARTIFACTS_DIR`. Write optional diagnostic files to the artifacts directory.

Bare commands use absolute entries from the runner’s `PATH`. Use an explicit path such as `./tool` to run a candidate program. For approved Python tests, use an isolated launcher such as the [src-layout example](../examples/python-src/create.sh).

Status reflects the checks you wrote. A passing model check establishes a result about the model under its assumptions. A passing behavior check establishes that an approved command passed for the recorded snapshot and environment. For checks that use candidate-owned tests, review changes to those tests as part of the candidate.

## Assurance metadata and comparator policy

A claim may declare human-reviewed `assurance` metadata. `implementation_checks` names behavior checks; `witness_checks` can name behavior or formal checks. Each reference has `check_id` and optional `case_ids`. Case IDs must be required cases on that behavior check; formal checks cannot name cases. References to checks attached to another claim are supporting references, not proof that the current claim has its own implementation check.

`bounds` have an `id`, `statement`, `kind`, and either `checks` for an `enforced` bound or an `assumption` exactly matching an existing claim assumption for an `assumed` bound. `exclusions` record `scenario`, `reason`, `effect`, and `affected_claims`. `deviations` record a `citation` already present in that claim’s provenance, a `rationale`, and an `effect`. These declarations describe the contract for reviewers; they do not themselves execute checks or establish coverage.

A contract can set `"source_mutations": "mutants.json"` to use an approved `.mentat/mutants.json` manifest. Ordinary `verify` runs its qualification after the formal and baseline behavior phases. Its mutations remain separate from behavior negative controls; assurance metadata alone does not prove a mutation was killed.

The manifest has `"version": 1` and a `mutants` object keyed by mutation ID. Each entry names `check`, `path`, `before`, `after`, and `expected_case`. The check must declare the expected case as required. Paths must identify product source, outside approved base files, tests, fixtures, lockfiles and build configuration. The UTF-8 `before` bytes must occur exactly once, including overlapping occurrences. Every mutation uses a fresh staged candidate and the original approved check launcher; the original snapshot remains unchanged.

The unmodified check and all its required cases must pass first. A mutation is `killed` only when the approved violation exit occurs, its named expected assertion fails, and the complete case report contains no skipped or errored cases. Other failed assertions are retained. A complete passing mutated check is `survived` and fails qualification. Missing prerequisites, an inapplicable patch, timeout or inconclusive evidence produces `error` and an incomplete qualification. These outcomes qualify the checks; they do not by themselves establish a product defect. Any failed or incomplete qualification prevents acceptance, but it does not change the run's `status` or exit code, which come only from formal and behavior checks. For contracts with source mutations, the saved `source_qualification_status` records the qualification verdict, or `skipped` when the formal gate prevented any qualification.

Saved results bind the run, candidate, approved contract and verifier, mutation manifest, original and changed source hashes, runtime and actual case outcomes. Qualification artifacts share a bounded output budget. Missing required evidence is incomplete; omitted optional logs are labeled. Machine evidence and comparison keep qualification separate from product checks and existing negative controls. Historical evidence without qualification metadata remains readable with unavailable metadata explicit.

The `lean-comparator` formal declaration adds an explicit `theorem`, `allowed_imports` (only `Init`, `Std`, or `Lean` module families), and `permitted_axioms` (a subset of `propext`, `Classical.choice`, and `Quot.sound`). Both policy lists must be present, and Z3 fields are forbidden. This declaration reserves the upcoming comparator engine policy; it does not establish that comparator execution or a proof campaign is complete. Existing `lean` and `z3` declarations do not accept comparator policy fields.

## Approved base files and selectors

List exact tracked paths in `base_files` to stage their base-commit contents under `{checks}/base/<path>`. Review these files with the rest of the contract before approval. Paths must name regular files outside `.mentat/`. The example stages `tests/conftest.py`, a test, and its JSON fixture from the base. The launcher adds the staged candidate's `src` directory for application imports.

A behavior check may declare `selectors` and a single standalone `{selectors}` argument in `argv`. Mentat expands the list in place, preserving argument boundaries. The example passes pytest node IDs. Its isolated Python launcher disables third-party plugin autoload and restricts config and conftest discovery to the settings and files it explicitly selects. Pytest exit `1` is a violation. Collection errors, no tests collected, and other nonzero exit codes are incomplete by default.

Compare two contracts with `--base "$NEW_BASE" --against "$OLD_BASE"` on `spec check` and `spec approve`. `--against approved` compares with the newest approved base of the same repository, other than `--base`. The displayed Git diff command reads the original commit objects, matching the inputs Mentat reviewed. Review the comparison and the new contract before approving its digest. Both the local and Notion Claims Specs display declared behavior selectors. The grouped layout lists them in a verification appendix.

Human-readable evidence comparisons display control characters in claim text
as visible escapes. JSON output and saved evidence preserve the original text.

### Named cases and negative controls

Set `case_report` on a behavior check to require evidence for exact native cases. Use
`{"artifact":"cases.json","required_cases":["case A","case B"]}` and list the filename in `artifacts`.
The reviewed launcher writes a JSON object to that file in `MENTAT_ARTIFACTS_DIR`:

```json
{"schema_version":1,"cases":{"case A":"pass","case B":"fail"}}
```

Give every required case exactly one result. Valid case statuses are `pass`, `fail`, `skip`, and `error`.
A passing command requires all cases to pass. A violation exit requires at least one failed case and
a conclusive result for every case. Missing or invalid evidence, skips, errors, or disagreement with
the process exit make the check incomplete. The report shows the process outcome, available case
results, and the raw artifact. Use an approved launcher to identify assertions and report execution
or collection errors distinctly. A case report carries the same trust as its approved launcher and runner.

To exercise an assertion against a known-bad input or observation, add
`"negative_control":{"args":["--negative-control"],"violation_exit_code":10}`. The exit code
must already be in `violation_exit_codes`. Mentat appends the approved arguments and starts the same
launcher in a fresh stage with the same runner and timeout, after the primary check passes. If the
check requires a case report, add `failing_case` with the one expected failed case. The other cases
must pass. A control that fails to demonstrate the expected violation makes the check incomplete.
The primary and control share the run output limit and have separate evidence files.

## Claims Spec

Edit claim wording, assumptions, and check associations in `.mentat/contract.json`. Regenerate and commit the review copy with the contract.

Add a `review` object with an `overview` paragraph and a `scope_limits` list, and give every claim a short `title`. Optional `examples` contain a `label`, `summary`, and HTTPS `url`.

For a capability-based reading order, add `review.groups`. Each entry has a unique `title` and an ordered `claim_ids` list. Assign each claim ID exactly once. Group and ID order set the visible claim numbers. Claim and check IDs are the stable references. Keep product boundaries in `scope_limits` and put fixture or environment boundaries in the optional `review.verification_limits` list.

The grouped spec places behavior selectors, standalone checks, and formal checks and assumptions in a verification appendix. Read the run evidence for commands, outcomes, and candidate provenance. Contracts with `review` but without `groups` keep the original numbered layout. Contracts without `review` keep the original ID-based layout. A change to the base contract or verifier can require a new approval for verification.

```sh
mentat claims render --repo "$REPO"
mentat claims check --repo "$REPO"
mentat claims check --repo "$REPO" --base "$BASE" --json
```

The last command reads only the named commit. A missing or stale review copy returns exit `1`. Invalid input or an unavailable service returns `2`. For a contract that includes `claims.md`, contract loading requires the committed file to match the generated copy. Contracts without the file can still be approved and verified.

### Draft claims from OpenSpec

```sh
mentat spec import-openspec --repo "$REPO" --base "$BASE"
mentat spec import-openspec --repo "$REPO" --base "$BASE" --json
```

The importer reads committed `openspec/specs/<capability>/spec.md` files at a full Git commit ID.
Each scenario yields a draft claim containing the requirement and scenario text. The ID stays
the same when either block moves or its body changes. A renamed capability, requirement, or
scenario receives a new ID. Level-four scenario headings can use a plain name or the
`Scenario:` prefix. Unsupported entries, including symbolic links and submodules in the
specs tree, are reported with a path and line number. A well-formed draft exits `0`.
Missing, malformed, or unsupported specs exit `2`, with any usable claims still in the output.
The importer refuses an oversized Git listing before returning any claims. The import is read-only and stops after 25 seconds with "OpenSpec import timed out".
The listing is capped at 32 MiB, 8,192 listed trees, and 16,384 non-tree entries,
including at most 4,096 spec entries.

Review the draft, copy the selected `claims[].claim` objects into the contract, and map them
to approved checks. Each adopted claim needs a behavior check, and the contract needs at
least one formal check. Run `mentat claims render` and review and approve the committed
contract through the usual workflow.

The optional `provenance` object takes `origin` of `declared` or `inferred` and a list
of `citations`. Each citation records `commit`, `blob`, a repository-relative `path`,
and inclusive one-based `start_line` and `end_line`. Imported citations come from
the selected Git blob. When authoring citations by hand, verify them during contract
review. The local and Notion Claims Specs display these citations when the contract
includes them.

### Publish to one Notion page

Grant a Notion connection read and update access to the page, and store its token in Duke Setup or with `mentat settings notion-token set`. Mentat keeps the token in the macOS Keychain. Set `PAGE` to the page URL or ID and `BASE` to the full contract commit ID.

On a new page, add a top-level paragraph reading `Source: working-tree draft` and a divider directly after it. Publish replaces the section from the source line through the divider in one conditional edit, so simultaneous first publications cannot create duplicate sections.

```sh
mentat claims check --repo "$REPO" --base "$BASE" --notion "$PAGE"
mentat claims publish --repo "$REPO" --base "$BASE" --notion "$PAGE"
```

Publish writes only the managed Claims Spec section and records its source commit and claim count. It can update an existing managed page from either historical layout to the grouped layout. Mentat accepts Notion's equivalent inline code and literal angle bracket escaping on readback. Keep the divider immediately after the last managed line, before any page notes. Make wording changes in the Git contract. An unchanged spec can retain the commit where it was last published. The page is a review copy. Approval and verification depend on the committed contract.

### Verify Mentat itself

Mentat's own Claims Spec does not pin a runner image, so `mentat verify` does not run on it. Its self-checks run under `scripts/verify` through `tests/test_selfcheck.py`, which drives the candidate CLI against isolated Git fixtures. Container behavior is covered by `scripts/verify-docker`.

## Runners

Behavior checks run only in the dedicated Docker runner, a Colima VM on Apple silicon macOS. Start it, then pull or build the image your contract pins by digest.

```sh
mentat runner start
docker --context colima-mentat-runner pull 'repository@sha256:<digest>'
mentat doctor --repo "$REPO" --base "$BASE"
```

Supply tools and dependencies in the image before verifying. Docker runs one non-root container per behavior check, with its network disabled and without host mounts. Use reviewed images without secrets or declared volumes. Containers share the engine's kernel and use its storage for writes. The runner VM has no host mounts and bounded resources; `mentat runner status` reports whether it is running and unshared.

Mentat accepts regular Git blobs with executable bits preserved. Candidate snapshots also preserve relative symlinks that resolve entirely within the selected tree to a tracked regular file. Link targets and all intermediate directories are validated against the committed tree before staging; absolute, escaping, chained, missing, directory, or excluded `.mentat` targets are rejected. Case and Unicode aliases that could redirect a staged path are rejected. Approved contract inputs and `base_files` must remain regular files. Unsupported symlinks, submodules, and unresolved Git LFS pointers yield incomplete results. Limits per loaded tree are 4,096 files, 1 MB per file, and 32 MB total. The candidate snapshot skips the root `.mentat` entry before traversal, so its contents do not count toward these limits. Selected paths retain their spelling from the Git tree. The snapshot excludes Git metadata and uncommitted files.

The candidate and approved-input Git listings each have a 32 MiB metadata
limit and may contain at most 8,192 listed trees.

Lean source compilation still executes reviewed code with host permissions, because it does not run in the runner. The toolchain's kernel checker then replays every declaration of the compiled model, so a declaration the kernel rejects cannot pass. The axiom audit runs a separate trusted driver, loads the compiled model without its environment extensions, and inspects the checked theorem and its transitive axiom dependencies. Model-defined commands cannot replace that audit. Existing approvals must be renewed when the verifier fingerprint changes. Restart running Mentat processes after updating the verifier.

## Review, verify, and accept

1. Run `mentat spec check --repo "$REPO" --base "$BASE"`. Review the manifest and supporting files at that commit, then approve the displayed digest with `mentat spec approve DIGEST --repo "$REPO" --base "$BASE"`.
2. Run `mentat verify --repo "$REPO" --base "$BASE" --rev "$CANDIDATE" --json`. Formal checks run first. Behavior checks run after they pass. Use a new approval when the base, verifier, or repository path changes. Notion publication and OpenSpec import remain canonical-specification adapters outside the verifier digest; they are not acceptance gates. The headless integration and evidence migration change verifier identity, so renew affected approvals.
3. Export with `mentat evidence export RUN_ID --out NEW_DIRECTORY`. The bundle has a machine-readable `manifest.json` with `kind: "run"` that lists every file with its SHA-256. It holds the run's receipt, its artifacts under `runs/RUN_ID/`, and the full decision journal. Check it with `mentat evidence verify NEW_DIRECTORY`, which reads only the bundle. Verification passes when the files, journal, run record, approved contract and decisions all check out. No Markdown or HTML report is generated. Use the recorded `host_reproduce` or `reproduce` field only after reviewing it; it runs with the selected host or runner's permissions. Raw bundles contain private logs, paths, commands and artifacts: inspect them before sharing. Duke exports the same bundle through `evidence.export`.
4. Run `mentat accept RUN_ID --repo "$REPO" --base "$BASE"` to accept a complete passing run under the matching approval. A run whose `source_qualification_status` is not `pass` cannot be accepted. `mentat review reject|defer|resume RUN_ID --repo "$REPO" --base "$BASE" --reason TEXT` records a reject, defer or resume decision; a deferred run cannot be accepted until it is resumed, and a rejected run is final. Approval, acceptance and review each require an interactive terminal and are recorded in the decision journal as `cli_tty` entries. `mentat decisions list` shows the journal and `mentat decisions verify` checks its chain. All scope and evidence checks still apply.

Verification exits `0` for pass, `1` for a confirmed violation in a completed run, and `2` for invalid input or an incomplete run. An incomplete check takes precedence in the exit status when another check reports a violation. Only formal and behavior checks set the exit status. A surviving mutant or incomplete source qualification leaves the exit status at `0` when the product checks pass, and `accept` refuses that run. The manifest retains each result. A model violation can prevent behavior execution. Timeouts, missing tools, and resource kills are incomplete. Behavior output is capped at 1 MiB per stream and 16 MiB per run across logs and artifacts. The manifest records any omitted logs or optional files.

### Headless evidence and migration

All presentation belongs to the independent Duke. `evidence render`,
`evidence compare --out` and `evidence pr-summary` have been removed; no hidden
compatibility renderer remains. Use structured export/comparison and the
[Duke bridge](specifications/duke-bridge-v2.md). Old bundle bytes and acceptance
receipts remain unchanged. An absent bundle-format marker selects legacy format
and requires its recorded report; an unknown marker is invalid. A missing old
report cannot silently become a machine-only bundle. Compare output references
actual manifests; scripts depending on a `report` path must migrate.

### Compare saved runs

```sh
mentat --state "$STATE" evidence compare "$BEFORE_RUN" "$AFTER_RUN"
mentat --state "$STATE" evidence compare "$BEFORE_RUN" "$AFTER_RUN" --json
```

Comparison reads two intact project verification runs from the same state directory. Both runs must have the same repository path, base, and approved contract digest. It shows check outcomes by claim, points to the saved manifests and artifacts, and flags differences in recorded tools or runner metadata. Behavior checks skipped by the formal gate appear as skipped. Older runs without a recorded check list can show the skip for the whole run.

Exit `0` means both runs completed and could be compared. Each revision’s outcome is shown separately. Exit `2` means an incomplete run, incompatible scope, or missing or invalid evidence. Compatible incomplete runs still display available results. Add `--json` for structured output. A checkout at a different path needs its own approval and runs. See the [Nano ID walkthrough](nanoid.md#replay-the-failure) for comparing witnesses across checkouts.

### Review runs across contract revisions

```sh
mentat --state "$STATE" evidence compare "$BEFORE_RUN" "$AFTER_RUN" --across-contracts
```

Use this mode to align claim IDs when the recorded base or approval digest differs.
Both runs must come from the same local state and recorded repository path.
The output keeps the original verdicts and both check inventories. It identifies added,
removed, changed, and unchanged claim definitions. For older runs that lack fingerprints,
it labels the definition unavailable. A definition covers the statement, assumptions,
configured checks, and files directly referenced by those checks. The comparison also
reports changes in shared supporting files, runner settings, the verifier, and the recorded
tools and runtime. Consider those differences when interpreting a result transition.
The command reads saved evidence and uses the same comparison exit conventions.

See [approved proof campaigns](proofs.md) for pinned Lean model proving in the
Docker runner and the host's falsification, author, amendment and budget workflow.

State defaults to `$XDG_STATE_HOME/mentat` when `XDG_STATE_HOME` is an absolute path, and to `~/.local/state/mentat` otherwise. Set `--state PATH` before the command to use a different operator-owned directory outside the project checkout. The state directory has mode `0700`. Bundle integrity receipts are local, so protect state from other same-user processes.
