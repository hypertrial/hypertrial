# Hypertrial v2: end-to-end implementation plan

> **2026-12-26 update.** Follow [the current build brief](v2-build.md) for scope and sequencing. Build all 24 release requirements before the scored gates. The earlier order and spending approvals below are historical.

## Context

Approved by the owner on 2026-12-18. Replanned and approved by the owner on 2026-12-22. The 2026-12-22 order tests the main risk first, on real history, and builds the rest only if that test says "go". Where a 2026-12-22 decision replaces a 2026-12-18 decision, the table below says so.

The design is the Notion page "v2 — A Living, Checked Specification" (V2-001 to V2-028). The Phase 1 scope is [`docs/v2-prototype.md`](v2-prototype.md). Nothing in v2 is released. The repository holds the v1 Python engine, Duke, and the Rust engine under `engine/crates/`.

Phase 1's first comparison run reported nothing on five of six seeded defects in changed code. A one-shot read by the same model found all six in the v1.1.0 evaluation, at about $0.01 a run ([release notes](release-1.1.0.md)). The Phase 1 rerun of 2026-12-22 detected one of the six. Its results are in [`docs/v2-prototype.md`](v2-prototype.md#rerun-results-against-cd885e6-2026-12-22), not here.

## Decisions

### Decided 2026-12-22

| Topic | Decision | Replaces (2026-12-18) |
| --- | --- | --- |
| Priority and order | Earliest real evidence. The Iceberg-Go replay comes before the proofs and the web app | Replay as the last phase, after the lifecycle, Go, proofs and the app |
| Phases | 1 close-out, 2A detection, 2B slim lifecycle, 3 Go, 4 replay, 5 schema freeze and web app, 6 Lean and trust graph, then 2.0.0. See the phase map | Phase numbers |
| Detection | Phase 1 closes with the rerun's result. New checks for changed code come first in Phase 2A, and nothing else starts until they pass | |
| Gates | Every phase ends with a baseline comparison. Before the replay, a miss on Detection or False findings gets one fix round on fresh cases, then the owner decides. Gaps and Recheck cost are recorded pass or fail and trigger no fix round before the replay | |
| Lifecycle before the replay | Approval, blocking on broken approved claims, rulings on findings, triage and confirmation, fast and deep tiers | |
| Not needed for 2.0.0 | Second-model challenge (V2-006), mutant scoring (V2-008), model-upgrade replay (V2-021), gap cohort (V2-028). They move past 2.0.0 | Challenger (V2-006), gap cohort (V2-028) |
| Owner time | Under 2 hours a week, through a small local review page | Human surface (the six-screen app moves to Phase 5) |
| Agent delegation | Agents may review model and harness changes, pre-sort claims, make delegated approvals of claims quoted directly from documentation, and draft rulings. Delegated approvals are listed for the owner to undo. Drafted rulings are not decisions. See [Delegated work](#delegated-work) | Roles A to E: the owner fills all five |
| Money | $300 of model spend from 2026-12-22 to the end of the replay, approved phase by phase. Spend within an approved phase limit needs no further approval. Using the $20 reserve needs the owner's yes at that time | Budget per phase, set by the owner |
| Baselines | The one-shot read and the tool-using agent run from the first gate, Gate 2A. The owner installs and signs in to the `claude` CLI before then | Tool-using agent moved to the 2026-12-18 Phase 5 on 2026-12-21 |
| Replay | Iceberg-Go `types.go`, `literals.go`, `transforms.go`, `partitions.go` and `schema.go`. 20 to 30 merged pull requests. Two blind agents judge; the owner settles splits | Two blind reviewers plus a third |
| What "go" means | At the same budget, Hypertrial catches bugs that both baselines miss, with no more false findings and no higher cost per confirmed bug. The full rule is in [Phase 4](#phase-4-iceberg-go-replay) | |
| Test code | Data-only traces. A sandboxed test design comes to the owner only if traces fall short | |
| Go parser and hosted CI | tree-sitter for Go. No hosted engine check. CI files stay with the owner | |
| Phase 2 brief | All nine recommendations accepted, with one dated revision allowed after the first live run | |
| Schema freeze | After the replay (Phase 5), not at the end of Phase 2 | Freeze at the end of the 2026-12-18 Phase 2 |
| Merging and standing steps | Without asking, the orchestrating agent merges accepted pull requests in `engine/`, `ui/`, `docs/` and `hypertrial-targets-eval`, pushes phase tags after the owner's gate decision, builds pinned container images and updates Notion pages. See [Merging](#merging) | Merging |
| Sessions and deadline | One new session per phase, Opus 5.6 at high effort (the owner's instruction later on 2026-12-22; it was Opus 5.5 at medium effort, as asked on 2026-12-19). This is about the Claude Code sessions only: the model the engine calls stays `claude-opus-5-5` unless the owner changes it. An Iceberg-Go result by the end of December 2027 | |

### Still in force from 2026-12-18

| Topic | Decision |
| --- | --- |
| v1 | Frozen completely: no changes to `src/hypertrial`, `duke/` or their tests. Baseline is tag `v1.1.0` |
| Workspace | Ten crates under `engine/crates/`: `contracts`, `repository`, `adapters`, `runner`, `evidence`, `decision`, `orchestration`, `cli`, `publication`, `model` |
| Prototype code | Evolves into the engine. Records are unstable until the schema freeze |
| Checks | Structured traces run by a reviewed, pinned harness. No model-written code executes |
| Runner | Docker via Colima, as v1 |
| Encoding | RFC 8785 canonical JSON |
| Backends | Tests and traces until the replay. Lean comes after it (Phase 6) |
| Ruling | An answer at C approves the claim as a person's ruling. It cannot block until an executable check passes |
| Roles A to E | The owner fills them. Agents propose the model and harness, and the owner accepts. The delegations are listed under [Delegated work](#delegated-work) |
| Adjudication | One blind adjudicator, as in Phase 1, for the gates before the replay (the 2026-12-18 text said this for the prototype only; see [the additions](#added-by-the-orchestrating-agent)). The replay uses two blind agents (see the 2026-12-22 table) |
| Replay history | One Iceberg-Go subsystem's merged pull requests over a fixed window, frozen before any run |
| Stale Notion pages | Brought in line before engine work |
| Versions | Each phase ends in a tag `2.0.0-alpha.N`, numbered by the phase map |
| Parallel work | Up to eight agents at once, each writer in its own worktree with its own directories. Review, verification and added tests start together on the same commit, with a final verifier pass on the tip |
| Schema changes | One serialized lane: one small `contracts` pull request at a time, merged first |
| Live tests | One live lane on the runner VM: one agent at a time |
| Design decisions | Made by the build, recorded in the phase brief or design document, and listed for the owner to accept or change |

## Phase map

The 2026-12-22 order renumbers the phases. Other documents and code comments use the old numbers (the notes files say "Phase 3 Lean" and "Phase 5 Go"), so read them with this map:

| 2026-12-18 | 2026-12-22 | Change |
| --- | --- | --- |
| Phase 0, setup | Phase 0 | None |
| Phase 1, prototype | Phase 1 close-out | Closes with the rerun's result |
| Phase 2, full claim lifecycle | Phases 2A and 2B | Only the parts the replay needs. The rest is deferred in [`docs/v2-phase-2.md`](v2-phase-2.md) |
| Phase 3, proofs and trust graph | Phase 6 | Starts only after a "go" from the replay |
| Phase 4, web app | Phase 5 | The schema freeze comes first. The review page starts in 2B |
| Phase 5, Go and gap cohort | Phase 3 | Gap cohort dropped (V2-028) |
| Phase 6, Iceberg-Go replay | Phase 4 | Same purpose, narrower scope |
| 2.0.0 decision | 2.0.0 | After the Phase 5 and Phase 6 gates, and the owner's release approval |

Tags follow the new numbers: `2.0.0-alpha.1` at Phase 1 close-out, `alpha.2` at 2B, `alpha.3` at Phase 3, `alpha.4` at Phase 4, `alpha.5` at Phase 5, `alpha.6` at Phase 6. Phase 2A has no tag. The repository has no `2.0.0` tag yet.

## Phases, limits and latest dates

Dollar splits are estimates. Unspent money rolls forward. Dates are latest acceptable, not forecasts. The $300 excludes spend before 2026-12-22, including the roughly $13 already spent against Phase 1's $60 cap. The $20 close-out limit covers all rerun spend since 2026-12-22, including the first base build that was stopped at the owner's request that day at 08:21 UTC.

| Phase | Delivers | Limit | Latest | Tag |
| --- | --- | --- | --- | --- |
| 1 close-out | Rerun scored and recorded | $20 | Jan 2027 | alpha.1 |
| 2A | Detection on changed code | $60 | Mar 2027 | none |
| 2B | Slim lifecycle and review page | $25 | May 2027 | alpha.2 |
| 3 | Go support and Iceberg-Go trial | $50 | Aug 2027 | alpha.3 |
| 4 | Iceberg-Go replay, go or no-go | $125 | Dec 2027 | alpha.4 |
| Reserve | Fix rounds | $20 | | |
| 5 | Schema freeze and full web app | Set after "go" | | alpha.5 |
| 6 | Lean proofs and trust graph, then 2.0.0 | Set after "go" | | alpha.6, 2.0.0 |

The $300 is the sum of the limits for the close-out, 2A, 2B, 3 and 4 ($20, $60, $25, $50 and $125), plus the $20 reserve. The $60 cumulative cap is Phase 1's own cap (`docs/v2-prototype.md`). The rerun must stay under both that cap and the $20 close-out limit. Each later phase uses its own limit from the phase table. The engine's `--max-dollars` caps the cumulative spend in a target's transfer log, so a run's cap is what that log already holds plus the part of the phase limit given to that run. The phase's brief states it. A build in a fresh state folder starts a new log, so in evaluation runs the evaluator's own `--max-dollars` holds the total, and it keeps charging for builds that were set aside.

If work runs late, cut in this order: attention-budget tuning, deep-tier scheduling, pull requests from 30 down to 20. Never cut the baselines, the blind cases or the feasibility trial.

## Gate rule

- Each gate compares the phase's build with the baselines, and checks each bar in the phase brief against a named commit. Bars are fixed before any run.
- Before the replay, a miss on Detection or False findings gets one fix round on fresh cases. Set B is opened only for a fix round. Each other sealed set is opened once, at the gate that uses it, after its digest is frozen.
- After the fix round, the owner decides: continue, narrow, or stop.
- Gaps and Recheck cost are recorded pass or fail at Gate 2A. Neither triggers a fix round before the replay.
- The tool-using agent is reported beside the others, with no bar.
- A verifier who wrote none of the code records each bar.

## Added by the orchestrating agent

This document is an edited version of the text the owner approved on 2026-12-22, not a copy. Wording, file references and explanations differ, and rules still in force from the 2026-12-18 plan are carried over. The additions below go further: they set a rule, a condition or a piece of work that neither text has. The list was made by comparing this document with both texts on 2026-12-22. An addition it misses has the same standing: the owner has not approved it, and can change it.

- **Adjudication.** One blind adjudicator for every gate before the replay. The 2026-12-18 text said so for the prototype only, so the "Still in force" row above extends it.
- **Gate rule.** Each sealed set other than set B is opened once, at the gate that uses it, after its digest is frozen.
- **Limits.** The $300 excludes spend before 2026-12-22, and the $20 close-out limit includes the base build that was stopped that day. Spend within an approved phase limit needs no further approval. This is how the agent reads the approved "phase by phase". Using the $20 reserve needs the owner's yes at that time. How the engine's and the evaluator's `--max-dollars` are set against a phase limit.
- **Phase 2A, proposed on 2026-12-22 and approved by the owner on 2026-12-23.** Wider traces, brought forward in part from Phase 3, and the changes to the new step that the diagnosis calls for. They are in [`docs/v2-phase-2.md`](v2-phase-2.md#design).
- **Phase 2A.** The "Rules" block. Under "Fix alongside", how the remaining schema minimums are handled, and recovery from an answer that reaches the output limit. Re-running a tool-using agent run that fails because of the runner VM.
- **Delegated approvals.** The approved decisions table says agents may approve "low-risk claims". This document uses the narrower wording of the approved text's second point: claims quoted directly from documentation. It also limits delegated decisions to `approve`.
- **Gate 2A.** In a fix round, the Gaps bar uses set B's weak requirement.
- **Gate 2B.** The seeded weakenings and triage failures are sealed, and a blind author writes them. The approved text says only "seeded".
- **Phase 3.** The pure-Rust reasoning in `repository/README.md` is updated in the same change as the Go parser.
- **Phase 4.** The count of commits in the replay window is run again before the freeze. The two judges' models and prompts are named before any run.
- **Phase 5.** The browser tests run on recorded responses, and the app reads and writes through the engine only.
- **Status notes.** The close-out section and the last line of this document say what has been done since the approval.
- **Phase 2 brief.** The rules marked **Assumed** in [`docs/v2-phase-2.md`](v2-phase-2.md).

## Phase 0 and Phase 1 (history)

- **Phase 0, setup.** The plan was committed, and the ten-crate workspace is under `engine/crates/`. The Phase 0 items are listed in the 2026-12-18 version of this plan, in git history; their status is not restated here.
- **Phase 1, prototype on waiting-queue.** The scope and pass bars are in [`docs/v2-prototype.md`](v2-prototype.md). The first comparison run and the rerun are recorded there, with their results and deviations.

## Phase 1 close-out (done)

The owner closed Phase 1 on 2026-12-22, and the tag `2.0.0-alpha.1` was pushed at `6c9d290` the same day. The steps below are kept as they were approved.

Steps 1 to 4 were done on 2026-12-22. Step 3 was not done as approved: the evaluator refused the resume in step 3, so the orchestrating agent discarded the interrupted build and built it again, without asking first ([deviations](v2-prototype.md#rerun-results-against-cd885e6-2026-12-22)). One base build is an error, and ten of the 33 runs have no result, as the results record.

1. Start the `hypertrial-runner` VM and update the local `main` checkout.
2. Recreate the evaluator worktree at `b479d8e`, and update its path in `phase1-rerun/run.sh`. Check the binary's and the plan's SHA-256 against the pre-registration.
3. Resume the interrupted base build with `--engine-resume`, then run the remaining runs. Record the stop as a deviation.
4. Blind adjudication, `htev eval score`, and the results beside the first run's in `docs/v2-prototype.md`. Flag v13b-02 as not held out.
5. Documentation PR: this plan, `docs/v2-phase-2.md`, and the bar changes in `docs/v2-prototype.md`. `docs/v2-handoff.md` is refreshed in this same PR.
6. Update the Notion design and evaluation pages, checked by a second agent. Tag `2.0.0-alpha.1` after the owner's gate decision. Then start the Phase 2 session.

## Phase 2A: detect defects in changed code

**Diagnose first, at $0.** For the five silent cases of the first run (v13b-01, 04, 05, 06 and 10), use the stored networks to classify each miss: no claim on the changed code, a claim with no check, or a check that misses the change.

**Design.** `revise` gains a model step after the stored checks run:

1. **Select.** Take the changed symbols from `apply_change` (`repository/src/change.rs`), and the claims whose subject or `reached` code they touch, including obligations listed as gaps.
2. **Fill missing claims.** For a changed symbol with no claim, run the claim stages on the base revision. An inferred claim never judges the code it came from (V2-004).
3. **Write checks** from those claims' obligations, giving the model the diff. Reuse the checks stage, its repair rule and its validators (`build/checks.rs`, `build/call.rs`, `validate/`).
4. **Run on both revisions.** A check counts only if it passes on the base with a failing control and a witness. If it then fails on the change, it is Behavior Changed. If it fails on the base, it is not a finding against the change.
5. **Rerun Sources Disagree** on touched claims when documents or tests changed. Revise runs no Sources Disagree stage today.
6. **Keep** the new checks in the network for later revisions.

**Rules.**

- No new record types. The schema is not frozen, and 2A uses the records as they are, except that the content of `check` gains the wider traces the owner approved on 2026-12-23 ([the Phase 2 brief](v2-phase-2.md#design)).
- A model writes checks as data only. The existing validators accept or refuse them, and no model code runs.
- A new check's counting rule is the one in step 4. The record keeps the facts; the decision code judges them.
- Revise makes no model call today. The new step runs only with the new model and budget flags. `--no-new-checks` keeps today's behaviour.
- A call whose worst case exceeds what is left of the phase limit is refused before it is sent, as the model crate already does.

**Files** (paths under `engine/crates/`):

- `orchestration/src/revise/extend.rs` (new): selection, filling, new checks, both revisions.
- `orchestration/src/ports.rs` and `orchestration/src/revise/mod.rs`: a model port (`ModelCalls`) added to revise's `Ports`.
- `decision/src/{carry,finding}.rs`: `judge_proposals` and the finding kinds.
- `cli/src/{args,commands}.rs`: model and budget flags on `revise`, and `--no-new-checks`.

**Fix alongside** (the last four are specified by O86 to O89 in `docs/v2-orchestration.md`):

- `make check`. The Python lint failures in `adapters/harness/python/harness.py` were fixed in #289 (`d2f7dd0`). The author of this change reported on 2026-12-22 that the Python part of `make check` passed on this replan's branch, under the locked environment (`uv sync --locked`, then `uv run --locked --no-sync` for `ruff format --check`, `ruff check`, `pyright` and `pytest`). The Rust part and the Duke parts were not run for this docs-only change. The first 2A verification runs the whole target.
- The remaining schema minimums that still stop a build: checks, edges, fidelity and obligations. They get the treatment O82 and O83 gave claims and passages in `docs/v2-orchestration.md`: no schema minimum, and the stage refuses and repairs each item, not the whole reply. This is the orchestrator's decision, not an owner choice.
- An answer that reaches the output limit (`MAX_OUTPUT_TOKENS`, 8,192, in `engine/crates/orchestration/src/prompt/mod.rs`) comes back as a truncated reply, which stops the build at the checks stage. The stage must recover, for example by splitting the batch, and not stop the build. This is separate from the owner's stop of the rerun.
- Refusing `revise` across harness versions.
- Moving the check-to-obligation rule into `decision`.

**Evaluation.**

- A blind author with no engine access writes two sealed sets, A and B, on waiting-queue and ledger. Each set has 8 defects, 3 healthy or sound changes and 1 weak requirement on a method the search can test. Set B is opened only for a fix round.
- Build ledger once first, as an unscored trial.
- The owner installs and signs in to the `claude` CLI before Gate 2A. The pre-G3 probe then runs, and the tool-using agent runs at Gate 2A. Its probe and runs count against 2A's limit. Any of its runs that fails because of the runner VM is re-run (`htev eval run --redo` in `hypertrial-targets-eval`) before scoring.
- The change-based baselines in `hypertrial-targets-eval` need ledger support for prompts and the VM image.

**Gate 2A** (three runs per case, blind adjudication)

| Measure | Bar |
| --- | --- |
| Detection | At least 6 of 8 defects in 2 of 3 runs, and no fewer than the one-shot read |
| False findings | None in at least 8 of 9 healthy runs |
| Gaps | Set A's seeded weak requirement (set B's in a fix round), on a searchable method, is proposed as a missing claim in 2 of 3 runs. This replaces the Gaps bar that Phase 1 could not measure. Recorded pass or fail; no fix round before the replay |
| Recheck cost | Cost per confirmed defect no higher than the one-shot read's; recorded, no fix round |
| Tool-using agent | Reported beside the others. No bar |

## Phase 2B: slim lifecycle and review page

Follow the records and rules of [`docs/v2-phase-2.md`](v2-phase-2.md), limited to the parts below. Everything else there is deferred.

- **`contracts`, one serialized lane.** Person and delegated provenance, status `approved`, and the `decision`, `finding`, `triage`, `confirmation`, `review`, `feedback`, `settings` and `measure` records. A check's content becomes a tagged union with a `trace` variant, so Phase 5 can add a proof variant without a schema change.
- **Approval identity.** `revise/restamp.rs` rewrites the revision of every claim, which changes its digest. Approvals use a digest that ignores revision and status. This lands before any approval code.
- **`decision`.** Approval, ruling, weakening and dependency rules. Breaks an Approved Claim and blocking. Triage routing. Switch-off. The weekly findings budget. Tier selection.
- **`orchestration`.** Triage, then a minimized reproducer, a fresh rerun, two reviews (the first blind) and a suggested fix. Ruling and amendment loops. Fast tier on touched claims, deep tier on command.
- **Review page.** A `hypertrial serve` command on 127.0.0.1, with one page in `ui/` (the directory does not exist yet). The page has a claims inbox grouped and ranked by agents, a findings list with evidence, and the buttons approve, reject, intended, bug, Fix and Not useful. The session and CSRF approach comes from `duke/packages/server/src/auth.ts`, and parts of `duke/packages/web/src/ClaimWorkspace.tsx` and `DecisionDialog.tsx`. `duke/` is not edited. The same actions exist as CLI commands.

**Gate 2B**

- Property tests: no approval without a matching decision, and nothing blocks outside the rule.
- Every sealed weakening is refused. The blind author writes this set during 2A and 2B, as for the triage set.
- At least 16 of 20 sealed triage failures (five per class) are triaged correctly, and no code failure is called a harness failure. The blind author writes this set as a sealed set during 2A and 2B, before this gate.
- The Set A rerun shows no detection loss.
- The owner completes one real session of at most 30 minutes on waiting-queue, and its time is recorded.

## Phase 3: Go support

**Feasibility trial first, with no model spend.** Follow section 8 of [`docs/v2-notes-go.md`](v2-notes-go.md) on `scheduler`, then on Iceberg-Go's root package.

- Measure cold and warm build time, peak memory and scratch space. The VM has 16 GB, on an 18 GB Mac.
- Sample 20 bug fixes merged before the replay window, and count how many a widened trace could express.
- **Continue if** a warm check takes at most 2 minutes and at least 70% are expressible. Below 70%, the agent brings the owner a sandboxed-test design. If builds are too slow, it brings a smaller scope.

**Build**

1. `contracts`: 64-bit integers, bytes, decimals, lists, maps, structs, nil, multiple returns, error matching, and bound objects as arguments.
2. `repository`: tree-sitter Go behind the `Language` trait, multi-file packages, directory-based symbols, one pinned build configuration. The owner chose tree-sitter on 2026-12-22. The pure-Rust reasoning in `repository/README.md` is updated in the same change.
3. `runner` and `adapters`: a multi-step harness (generate, build, run) with engine-written test files, a pinned Go image with dependencies baked in, one compiled binary reused across checks, and configurable limits. Settle output size and multi-step runs with Lean in mind.
4. `orchestration` and `cli`: remove Python assumptions in `build/inventory.rs`, `prompt/`, `validate/contract.rs`, `validate/traces.rs`, `cli/src/checks.rs` and `cli/src/commands.rs`. Python results must not change.
5. `model`: streaming, needed before any call can run past about 55 seconds. Moved to Phase 2A on 2026-12-23 (O98), because a ledger build needs it.
6. `decision` and `revise`: connect the existing rename matching (`judge_proposals`), since real changes move code.

**Gate 3**

- A new sealed set on `scheduler` and `table-store` (8 defects, 3 healthy), under the 2A Detection and False findings bars, with a reserve set for a fix round.
- An unscored Iceberg-Go trial: one build and five pull requests from before the window. It measures cost per build and per change, identity across real refactors, and the owner's review minutes. Those numbers set the replay's size and repeats.

## Phase 4: Iceberg-Go replay

**Scope:** `types.go`, `literals.go`, `transforms.go`, `partitions.go` and `schema.go`, about 230 KB of source.

**Freeze in `docs/v2-phase-4.md`, before any run.** That file does not exist yet. It is written at the start of Phase 4.

- **Window after the model's training cutoff** (June 2026 for `claude-opus-5-5`), so the model has not seen the fixes. The draft plan counted 116 commits touching these files since 1 July 2026, enough for 20 to 30 pull requests. That count is not reproduced in this repository, and it must be re-run before the freeze. A model change moves the window.
- **Selection** by a written rule and a fixed seed, about half bug fixes.
- **Inputs.** Every condition gets the same code, docs and a pinned copy of the Iceberg table specification, since many fixes concern behaviour the repository does not document. Pull request titles, descriptions, later history and new tests are removed.
- **Catch rule.** A bug is caught when a confirmed finding names its cause at a replayed revision where the bug is still present.
- Engine commit, models, prices, budget per condition, repeats, use-measure thresholds, and the numbers for "no more false findings".
- The two judges' models and prompts are named in `docs/v2-phase-4.md` before any run.

**Run**

1. Build the network once, at the window's first revision. The owner approves claims in batches on the review page, with delegated work as described below.
2. Replay each change in the fast tier, with deep sweeps at the start, middle and end. The owner answers findings in three or four sessions of up to 90 minutes.
3. Run current practice, the one-shot read and the tool-using agent on the same changes. Both model baselines get the same total budget as Hypertrial, network build included.
4. Two blind agents judge every report without knowing its source. The owner settles the splits, also blind.

**Report:** bugs caught only by Hypertrial, only by a baseline, and by both; false findings; cost per confirmed bug; identity and orphans; action rate; review time; 95% intervals; results with and without delegated approvals; how often drafted rulings changed the owner's answer. It states that one person filled every role and that the judges were agents.

In the replay, Detection, False findings and cost per confirmed bug all count toward the go rule.

**Go rule**, all at the same budget:

- Hypertrial catches at least one confirmed bug that both baselines miss.
- Against each baseline, it catches more bugs that the baseline misses than the baseline catches that it misses.
- It has no more false findings than either baseline, and its cost per confirmed bug is no higher.

With 20 to 30 changes the intervals will be wide. The report says what the sample cannot show. The owner makes the decision.

## Phases 5 and 6, only after "go"

Each gets its own brief and limit then. After the freeze they can overlap, since they touch different directories.

- **Phase 5.** Freeze the record schema with a version field, golden files and a migration test. Include the proof variant and trusted-base records, so Phase 6 needs no migration. Grow the review page into the six screens, with Vitest and Playwright on recorded responses. The app reads and writes through the engine only.
- **Phase 6.** Carried over from the 2026-12-18 plan, with the proof rules: a deterministic hygiene gate before every proof (V2-009), with trusted-base axioms allowed; refute before prove, with witnesses (V2-010); and cost-based proof selection for high-risk claims. Also put one checker interface over traces and Lean. Port v1's proof checks (`proof_lean.py`, `proof_checker.py`), add one Lean model shared by proofs and trace checks, then refinement edges and trusted-base nodes. Start with the spike in [`docs/v2-notes-lean.md`](v2-notes-lean.md). Its section 2 recommends limiting those axioms to trusted-base modules the owner has accepted, which is not yet decided. Adding Lean must change no claim identity, approval or schema.
- **2.0.0** when the Phase 5 and Phase 6 gates pass and the owner approves the release. The gate criteria for Phases 5 and 6 are set in their briefs.

**After a "no-go":** the orchestrating agent writes up why, with a recommendation to narrow or stop. Phases 5 and 6 do not start.

## Delegated work

Decided 2026-12-22. Agents may do these parts of the owner's human roles:

- review model and harness changes;
- pre-sort claims;
- make delegated approvals, under the rules below;
- draft rulings on findings.

The owner keeps every other approval and every other ruling.

- **Delegated approvals.** Accepted for `approve` only. A delegated approval covers only claims quoted directly from documentation. The exact test is in [the Phase 2 brief](v2-phase-2.md#decision-rules), where the orchestrator's additions are marked Assumed. An inferred claim is never approved by delegation, so V2-002 and V2-003 are met with this one exception. Each accepted delegated approval is recorded with delegated provenance, not as the owner's, and is listed for the owner to undo.
- **Drafted rulings.** Drafts are not decisions. One finding in five hides its draft until the owner answers. Only the owner's ruling is recorded, as a `ruling` decision. The report shows how often the drafts changed the owner's answer.
- **Reporting.** Every result is reported with and without the delegated approvals, as the replay report requires.

## Not in this plan

TinyProofs and upstream reports (role D's outlets), CI gating on live repositories, a GitHub integration that posts findings on real pull requests, SMT, TLA+, Verus and Kani backends, binary signing and distribution, and auditing #240 and #241 on v1.

Not needed for 2.0.0, moved past it on 2026-12-22: the second-model challenge (V2-006), mutant scoring (V2-008), model-upgrade replay (V2-021) and the gap cohort (V2-028). Their designed rules are kept in [`docs/v2-phase-2.md`](v2-phase-2.md) under "Deferred".

## Merging

Pull requests that touch only `engine/`, `ui/` or `docs/` in this repository, and accepted pull requests in `hypertrial-targets-eval`, are merged by the orchestrating agent once they are accepted:

- an independent code review, with every must-fix closed;
- a verifier's acceptance of the exact tip commit, after `main` is merged in;
- a passing hosted check, where the repository runs one for the files changed. Engine changes have none, since there is no hosted engine check (2026-12-22). For them, the verifier's local `make check` run on the exact commit stands in.

Anything that touches v1, CI configuration, `AGENTS.md`, `PROJECT_AGENT.md`, `tests/test_lean_ci.py` or model credit waits for the owner. Phase tags are pushed after the owner's gate decision. Pinned container images are built, and Notion pages are updated, without asking.

## How every change is made

- **Spec first.** Each phase starts with a brief, `docs/v2-phase-N.md` (scope by requirement ID, record changes, pass bars, exit criterion), reviewed and merged before code. Phase 1's brief is `docs/v2-prototype.md`. Phase 2's is `docs/v2-phase-2.md`.
- **Pipeline per change.** `implementer` writes, `test-engineer` adds tests, `code-reviewer` reviews, `verifier` runs the gates. Findings go back to the implementer. No agent reviews its own work, and two agents never write the same files at once.
- **One PR per coherent change**, merged under the rule above.
- **Gates.** `make check` and `make ci` cover `engine/` and `ui/` as well as v1. Docker-dependent tests run through a v2 equivalent of `scripts/verify-docker`, and a change that needs the runner is incomplete without it.
- **Spend.** No comparison run starts without that phase's limit, and its frozen revision, models and prices recorded in the brief.

## Limits that stay

v1, `duke/`, CI files, `AGENTS.md` and `PROJECT_AGENT.md` need the owner. Target code runs only in the VM. Engine implementers never see evaluator material. Agents never handle keys or passwords.

## Owner's steps

- approve each phase brief and its limit;
- install and sign in to the `claude` CLI before Gate 2A;
- keep the laptop open during live runs;
- do the review sessions;
- make the gate decisions.

## Main risks

| Risk | Earliest signal | Response |
| --- | --- | --- |
| New checks still miss defects | Gate 2A | One fix round, then narrow or stop |
| Go builds too slow or memory-heavy | Phase 3 trial, no model cost | Smaller scope or reused binaries |
| Traces cannot express Go behaviour | Phase 3 trial | Sandboxed test design for the owner's approval |
| The Iceberg-Go build uses up the budget | Phase 3 trial build | Fewer files or changes, or a higher limit from the owner |
| Claims lose identity in real refactors | Phase 3 trial | Fix rename matching before the replay |
| The owner's review time runs out | Gate 2B timing | Fewer, better-ranked claims |
| Drafted rulings bias the owner's answers | Phase 4 report | The report shows how often drafts changed answers |
| Delegated approvals weaken V2-002 and V2-003 | Phase 4 report | Results with and without them; each one listed for undoing |
| No hosted engine check | Every engine change | The verifier's local run on the exact commit |

Also standing, and not new in 2026-12-22:

- **Traces cannot express everything.** v1's known limit: tuples, identity, concurrency. Gaps this causes are reported as coverage gaps, not hidden. Sandboxed model-written tests stay a later option behind the checker interface.
- **Identity may not survive refactoring.** The Phase 1 cohort tests it weakly, so the Phase 3 trial and the replay's real pull requests are the first real test.
- **The executable model and harness for the replay subsystem may take months.** CCF's trace mapping took about two engineer-months. The Phase 3 trial gives the first measure of this.
- **One person in five roles** makes review time and use measures a single-subject result. The report says so.
- **The v1 freeze leaves #240 and #241 unaudited on `main`.** The baseline is the tag, so this does not affect comparisons.

## Verification

- **Each change:** `make check` green on the exact commit: `cargo fmt --check`, `clippy` with warnings denied, the full `cargo test` suite, and the Python checks for v1. Runner tests run in the VM when `runner` or `adapters` change. `tsc`, Vitest and Playwright cover `ui/`.
- **Each gate:** a pre-registered plan, sealed cases, blind judging, and each bar recorded against a named commit by a verifier who wrote none of the code.
- **Records:** schema validation and exact sentence regeneration on a fixture network; a test that a check without a failing control and witness is refused; a property test that `decision` is deterministic.
- **End to end, after Phase 2B:** build, revise, review page and report on waiting-queue `246b8b2`, with the results scored by a blind adjudicator. The same on `scheduler` after Phase 3.
- **End to end, Phase 4:** the replay report, reproduced from the frozen pull-request list and engine tag.
- **Notion:** each edited page is refetched and checked by a second agent against this plan and the repository.

**First step after approval:** resume the Phase 1 rerun. Done on 2026-12-22, by discarding the interrupted build and building it again, as the rerun's deviations record.
