# Hypertrial v2: end-to-end implementation plan

## Context

Approved by the owner on 2026-12-18. v2 is approved as a design (Notion: "v2 — A Living, Checked Specification", V2-001 to V2-028) and has a merged step-1 brief (`docs/v2-prototype.md`, #243). Nothing is built: the repo holds only the v1 Python engine and Duke. This plan takes v2 from an empty `engine/` to a replayed-history evaluation on Iceberg-Go, which decides whether 2.0.0 is cut.

Decisions the owner made on 2026-12-18, which the plan follows. The last five rows, on how the work is done, were added on 2026-12-19. "You" below is the owner:

| Topic | Decision |
| --- | --- |
| Plan ends at | Iceberg-Go replay and a go/no-go on 2.0.0 |
| Who builds | Claude agents under your orchestration policy. You approve specs and merges |
| Prototype code | Evolves into the engine. Records are unstable until a schema-freeze milestone |
| v1 | Frozen completely now: no changes to `src/hypertrial`, `duke/` or their tests. Baseline is tag `v1.1.0` |
| Workspace | Ten crates from day one under `engine/`: `contracts`, `repository`, `adapters`, `runner`, `evidence`, `decision`, `orchestration`, `cli`, `publication`, `model` |
| Checks | Structured traces run by a reviewed, pinned harness. No model-written code executes |
| Runner | Docker via Colima, as v1 |
| Encoding | RFC 8785 canonical JSON |
| Human surface | A new local web app (the six screens), reusing Duke components. `duke/` stays frozen |
| Backends before replay | Tests and traces, plus Lean as the one proof backend |
| Challenger (V2-006) | OpenAI GPT as the second provider |
| Roles A–E | You fill all five. Agents propose the model and harness, you accept |
| Ruling | An answer at C approves the claim as a person's ruling. It cannot block until an executable check passes |
| Adjudication | One blind adjudicator for the prototype. Two blind reviewers plus a third for the replay |
| Gap cohort (V2-028) | Six targets that already exist in the org. The Evaluation Protocol is amended |
| Replay history | One Iceberg-Go subsystem's merged PRs over a fixed window, frozen before any run |
| Budget | A dollar cap per phase, set by you before the phase starts |
| Stale Notion pages | All brought in line before engine work |
| Plan and versions | This plan is committed as `docs/v2-plan.md`. Each phase ends in a tag `2.0.0-alpha.N` |
| Merging | Pull requests that touch only `engine/`, `ui/` or `docs/` are merged by the orchestrating agent once accepted: an independent code review with every must-fix closed, a verifier acceptance of the exact tip commit after `main` is merged in, and a passing hosted check. Anything touching v1, CI configuration, `tests/test_lean_ci.py`, another repository, a tag, or model credit waits for the owner |
| Parallel work | Up to eight agents at once, each writer in its own worktree with its own directories. Review, verification and added tests start together on the same commit, with a final verifier pass on the tip |
| Schema changes | One serialized lane: one small `contracts` pull request at a time, merged first |
| Live tests | One live lane on the runner VM: one agent at a time |
| Design decisions | Made by the build, recorded in the phase brief or design document, and listed for the owner to accept or change |

## How every change is made

- **Spec first.** Each phase starts with a brief `docs/v2-phase-N.md` (scope by requirement ID, record changes, pass bars, exit criterion), reviewed and merged before code. Phase 1's brief is `docs/v2-prototype.md`
- **Pipeline per change.** `implementer` writes, `test-engineer` adds tests, `code-reviewer` reviews, `verifier` runs the gates. Findings go back to the implementer. No agent reviews its own work, and two agents never write the same files at once
- **One PR per coherent change**, through the required CI check, squash-merged under the Merging rule above
- **Gates.** `make check` and `make ci` extended to cover `engine/` and the UI. Docker-dependent tests run through a v2 equivalent of `scripts/verify-docker`, and a change that needs the runner is incomplete without it
- **Spend.** No comparison run starts without that phase's cap and its frozen revision, models and prices recorded in the brief

## Phase 0: alignment and setup

No engine behaviour. Ends when an empty workspace builds and tests in hosted CI.

1. **Confirm the Notion page points at the merged brief** (#243), not at a draft
2. **Commit this plan** as `docs/v2-plan.md`
3. **Amend `docs/v2-prototype.md`** for decisions that changed since it merged: RFC 8785 in place of v1 canonical bytes, the ten-crate layout, `check.body` as a structured trace run by a pinned harness, "evolves, records unstable" in place of "throwaway", Docker runner
4. **Repo pointers.** `AGENTS.md` and `README.md` name `docs/v2-plan.md` and the phase briefs as the specification for `engine/` and the UI, and state the v1 freeze. `CONTRIBUTING.md` gets the v2 Docker rule
5. **Notion, by subagents with targeted edits and an independent check after each page:**
   - Main page: resolve the Ruling open question as decided; replace the Paper Review's three evidence labels note if it conflicts with the five dimensions; amend V2-028 to the six existing targets
   - Rust Architecture & Migration: rewrite the body against V2-001 to V2-028 (drop CAS/FAS, receipts, binding PASS), add owners for V2-025 to V2-028, name Docker via Colima, state that checks are structured traces
   - Evaluation Protocol: remove the v2.0 release gates and "Rust readiness" list, define the step-1 cohort, set the use measures now "Not yet set", fix the G2/G3 efficiency wording, state adjudication per phase, redefine the gap cohort
   - Worked Verification Examples and TinyProofs: rewrite to the current design or mark each section superseded, with TinyProofs stated as out of scope until after the replay
   - Main diagram: change loop 5's label and "Only B approves" to match the Ruling decision, and `queue.py` to `waiting_queue.py` (you edit the `.drawio`, or an agent edits the XML and you re-export)
6. **Toolchain.** Install Rust with `rustup` (not installed today). Add `engine/rust-toolchain.toml`, `engine/Cargo.toml` (workspace, `unsafe_code = "forbid"`, pinned lockfile) and ten crates that compile empty
7. **Make and CI.** Map `build`, `format`, `format-check`, `lint`, `typecheck`, `test` to `cargo` for `engine/` alongside the v1 commands, record the mapping in `README.md` per Hypertrial Make v0.1.0, and add a required hosted job running `cargo fmt --check`, `cargo clippy -D warnings` and `cargo test`. Hosted CI today runs no test suite. Deferred on 2026-12-18: `tests/test_lean_ci.py` holds hosted CI to two lightweight workflows, so adding an engine job is the owner's decision. Until then the cargo checks run locally through `make check`.
8. **Evaluation harness, in `hypertrial-targets-eval`:** extend the "plain" condition (`src/htev/evalrun.py`) to take revision 1 plus a change; add the tool-using-agent condition (G3) at a matched budget (built; its first run moved to Phase 5 on 2026-12-21); add a driver for the `hypertrial` binary that emits the result shape `scoring/hypertrial_driver.py` produces
9. **Mount or clone waiting-queue** at a path passed by argument, not the fixed `/Volumes/Mac SSD/...` path

## Phase 1: prototype on waiting-queue → `2.0.0-alpha.1`

Scope, records and pass bars are in `docs/v2-prototype.md`. Work by crate, porting the idea from v1 where one exists (v1 files are read, never changed):

| Crate | Builds | v1 reference |
| --- | --- | --- |
| `contracts` | Record types, schema validation, RFC 8785 bytes and digests, sentence generation and regeneration check (V2-001, V2-002, V2-020) | `src/hypertrial/audit/records.py`, `canonical.py` |
| `repository` | Pinned checkout, source reading, symbol resolution for `subject`, applying a change to revision 1 | `gitio.py`, `audit/inventory.py` |
| `adapters` | Python trace harness: pinned, reviewed, runs a structured trace and reports observations, with failing control and witness (V2-010) | `audit/trace_harness.py` |
| `runner` | Docker via Colima, read-only target, resource limits | `worker_docker.py`, `colima.py`, `image_templates.py` |
| `model` | Provider interface, Claude provider, Keychain credentials, pricing and cost, transfer log (V2-023) | `agent_claude.py`, `keychain.py`, `pricing.py`, `cost.py` |
| `orchestration` | Build loop: propose claims, derive obligations with fidelity check, search for useless implementations (V2-007). Check loop: run traces, record results. Revision loop: carry-over, orphans, Behavior Changed | `audit/scl.py`, `audit/ivl.py`, `audit/execute.py`, `audit/mutate.py` |
| `evidence` | Results with the five dimensions, gap listing (V2-012) | `audit/store.py` |
| `decision` | Pure functions: Observed → Corroborated (V2-003), no self-judging (V2-004), finding kinds, carry-over rule | `decisions.py` |
| `cli` | `hypertrial` binary: machine JSON on stdout, diagnostics on stderr | `cli.py` |
| `publication` | Empty | |

Before the comparison run: confirm a degenerate implementation can survive the empty-requirement case (the Gaps bar's precondition), freeze the engine commit, models, prices and cap in the brief.

**Exit:** every pass bar has a recorded result against a named commit, and the three questions (identity, recheck cost, gaps) have written answers. You decide whether to continue. A failed bar with a clear reason still ends the phase.

## Phase 2: the full claim lifecycle → `2.0.0-alpha.2`

- **Approval and weakening.** Approved status, role B decisions, stated versus inferred rule (V2-002), semantic-dependency tracking and the preservation check (V2-005)
- **Ruling and amendment loops.** C's answer approves as a ruling; claim problems found while checking return to the build loop
- **Findings.** Sources Disagree (including document against document), Behavior Changed, Breaks an Approved Claim, and the blocking rule (V2-016)
- **Triage and confirmation.** Classify harness, mapping, model or code (V2-013); minimize, rerun fresh, rank, two reviews with the first blind, suggested fix (V2-014)
- **Challenge.** OpenAI provider behind the `model` interface, with a planted-bad-claim set and its catch rate (V2-006)
- **Distinguishing power.** Mutants including past bug fixes, equivalent-mutant removal, margin over trivial claims, implied-claim dropping (V2-008)
- **Operations.** Fast and deep tiers and the spend router (V2-019), attention budget (V2-022), Fix and Not useful feedback with the 10% switch-off (V2-018), per-step model upgrade replay (V2-021), measures (V2-024), role A settings for budget and what may be sent (V2-023)
- **Schema freeze.** At the end of this phase the record schema gets a version, and later changes need a migration

## Phase 3: proofs and the trust graph → `2.0.0-alpha.3`

- One checker interface with test, trace and Lean backends (V2-027). Adding Lean must change no claim identity, approval or record schema, checked by a test
- Shared executable model for waiting-queue, owned by E, loaded by both proof and trace validator (V2-011). Agents propose it, you accept
- Deterministic hygiene gate before every proof (V2-009), with trusted-base axioms allowed
- Refute before prove, with witnesses (V2-010); cost-based proof selection for high-risk claims
- Refinement edges from intent to deployment with their own evidence (V2-025) and trusted-base nodes with staleness on change (V2-026)
- v1 reference: `proof_lean.py`, `proof_checker.py`
- Investigation notes: [`v2-notes-lean.md`](v2-notes-lean.md)

## Phase 4: the web app → `2.0.0-alpha.4`

- A new app in `ui/`, served by `hypertrial` over local HTTP, reading and writing through the engine only
- Six screens from the wireframes: pull request review, B's decision inbox, claim page with chain strip, trusted base, owner settings, ledger
- Lift components, Vitest and Playwright setup from `duke/` by copying. `duke/` is not edited
- `make verify` gains the new Playwright suite on recorded engine responses
- Starts after Phase 2's schema freeze. It can run alongside Phase 3, since the two touch different directories

## Phase 5: Go and the gap cohort → `2.0.0-alpha.5`

- Go trace harness in `adapters`, pinned and reviewed, proven first on the org's Go targets (`table-store`, `scheduler`)
- **Specification Gap cohort** on six existing Python and Go targets. Proposed: `waiting-queue`, `ledger`, `warehouse`, `scheduler`, `table-store`, `access`. You confirm the six. Seeded gaps and complete-specification controls are written by an agent with no access to the engine or this plan, then preregistered in `hypertrial-targets-eval`
- Run G2, G3 and G4 at a matched budget. G3's first run is here (moved from Phase 1 on 2026-12-21): before it, the `claude` CLI is installed and pinned, the pre-G3 probe in `hypertrial-targets-eval` passes, and any G3 run that failed because of the runner VM is re-run (`htev eval run --redo` in `hypertrial-targets-eval`) before scoring. The probe and the re-runs count against Phase 5's cap. Report gap recall, false positives, review time and cost per confirmed gap
- Investigation notes: [`v2-notes-go.md`](v2-notes-go.md)

## Phase 6: Iceberg-Go replay → `2.0.0-alpha.6`, then the 2.0.0 decision

1. Choose one subsystem and a window of merged PRs, with bug-fix PRs as ground truth. Freeze the list, engine commit, models, prices and cap in `docs/v2-phase-6.md` before any run
2. Build the executable model and harness for that subsystem. Agents propose, you accept as E. This is the largest unknown in the plan: CCF's trace mapping took about two engineer-months
3. Build the network at the window's first revision. You approve claims as B through the web app, with time recorded
4. Replay each PR through the fast tier, with deep sweeps at fixed points. You answer findings as C
5. Run G1 (current practice), G2 (one-time read) and G3 (tool-using agent) on the same PRs at a matched budget
6. Adjudicate with two blind reviewers and a third. **The reviewers must be named before this phase starts**, since you fill every other role
7. Report use measures, action rate per finding category with silence counted as ignored, missed bugs, cost, and 95% intervals. The result, pass or fail, decides whether 2.0.0 is cut

## Not in this plan

TinyProofs and upstream reports (role D's outlets), CI gating on live repositories, a GitHub integration that posts findings on real pull requests, SMT, TLA+, Verus and Kani backends, binary signing and distribution, and auditing #240 and #241 on v1.

## Risks

- **Model and harness cost for Iceberg-Go** may exceed what one person can own. The Phase 6 brief sets a size limit on the subsystem, and Phase 5's Go targets test the harness cheaply first
- **Traces cannot express everything** (v1's known limit: tuples, identity, concurrency). Gaps this causes are reported as coverage gaps, not hidden. Sandboxed model-written tests stay a later option behind the checker interface
- **One person in five roles** makes review-time and use measures a single-subject result. The report says so
- **Identity may not survive refactoring.** The prototype cohort tests it weakly, so Phase 6's real PRs are the first real test
- **The v1 freeze leaves #240 and #241 unaudited on `main`.** The baseline is the tag, so this does not affect comparisons

## Verification

- **Each change:** `make check` (ruff, pyright and pytest for v1, unchanged; `cargo fmt --check`, `clippy`, `cargo test` for `engine/`; `tsc` and Vitest for `ui/`), then `make ci`. Docker-dependent tests with the runner up
- **Each phase:** every pass bar in its brief has a recorded result against the tagged commit, checked by the `verifier` agent, which does not write code
- **Records:** schema validation and exact sentence regeneration on a fixture network; a test that a check without a failing control and witness is refused; a property test that `decision` is deterministic
- **End to end, Phase 1:** `hypertrial` builds the network on waiting-queue `246b8b2`, applies each third-blind-set change, and the results are scored through `hypertrial-targets-eval` by a blind adjudicator
- **End to end, Phase 6:** the replay report, reproduced from the frozen PR list and engine tag
- **Notion:** each edited page is refetched and checked by a second agent against this plan and the repo
