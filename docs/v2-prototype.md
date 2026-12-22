# Hypertrial v2 prototype brief

Draft, 2026-12-18; updated 2026-12-21 (see the Phase 1 cap, model and live call section). The owner accepted its scope and four decisions on 2026-12-18. An independent review on 2026-12-18 led to the changes marked below. This is the scope for step 1 of the Notion page "v2 — A Living, Checked Specification" (approved 2026-12-18): prototype the engine in Rust on waiting-queue. That page holds the design and the requirements V2-001 to V2-028. This brief says which of them the prototype must meet, on what inputs, and how it is judged. [design.md](design.md) and [v1.1-design.md](v1.1-design.md) remain the specification for the released Python engine.

**Note, 2026-12-22 (not part of the frozen text below).** The schema freeze is now after the Iceberg-Go replay, where the introduction below says the end of Phase 2. The tool-using agent (G3) now first runs at Gate 2A, where the inputs below say Phase 5. Phase numbers in this brief are the 2026-12-18 numbers. The replanned order is in [the plan](v2-plan.md).

Items marked **Decided** were settled by the owner on 2026-12-18.

## The question

1.1.0 found all six seeded defects, and so did a one-shot read by the same model at about $0.01 a run ([release notes](release-1.1.0.md)). Finding the defects again proves nothing. The prototype answers three questions a one-shot read cannot:

1. **Identity.** Does a claim keep its identity when the code changes under it?
2. **Recheck.** Once the network exists, is checking a change cheaper than reading the code again, at the same detection?
3. **Gaps.** Does the search for useless implementations find requirements that are too weak? No 1.1.0 audit questioned one (0 of 3).

The prototype's code evolves into the engine. Its records and interfaces carry no compatibility promise until the schema freeze at the end of Phase 2 of [the plan](v2-plan.md). The plan changed four things in this brief on 2026-12-18: this paragraph, the record encoding, the form of a check, and the crate layout.

## Inputs

- **Target.** `hypertrial/waiting-queue` (private, Python).
- **Revision 1.** `246b8b2f94f7004707a42582b1560eba41178ea7`, the revision every existing cohort is built on.
- **Changes.** **Decided:** each variant of the third blind set (`hypertrial-targets-eval`, `targets/waiting-queue/v13-blinded`) is a change applied to revision 1, and the healthy and sound cases are changes that must raise nothing. This reuses the adjudicated cohort and gives many second revisions instead of one. The third blind set has been run once and is no longer blind to the team, so results on it are development results, not a release claim.
- **v1 baseline.** **Decided:** the tag `v1.1.0` (evaluated engine `98ecb59`), not `main`. `main` adds #240 and #241, and no live audit has run on either.
- **One-shot read.** The existing "plain" condition in `hypertrial-targets-eval` (`claude -p` with Read, Glob and Grep). Today it reads one snapshot with a fixed prompt. It must be extended to take revision 1 and the change before the comparison runs.
- **Tool-using agent.** **Decided by the owner, 2026-12-21:** moved to Phase 5. The condition (G3) is built in `hypertrial-targets-eval`: the agent runs the target's suites only inside the runner VM, and a G3 run is refused before any spend until the pre-G3 probe, a live test of the agent's tool boundary, passes. That probe needs a model call and the `claude` CLI, and has not run. The Phase 1 comparison does not run G3; it compares the prototype with the v1 baseline and the one-shot read. No Phase 1 pass bar uses G3, so none changes.
- **Driver.** The cohorts are driven through the Python bridge (`scoring/hypertrial_driver.py`). The prototype needs its own driver in `hypertrial-targets-eval` that emits the same result shape, so the existing adjudication applies unchanged.

The waiting-queue checkout and the cohorts are outside this repository. `tests/audit/test_execute_docker.py` reads the target from a fixed path on an external volume. The prototype takes both paths as arguments.

## Scope

In scope, with the reading this brief uses where the page is ambiguous:

| Requirement | In the prototype |
| --- | --- |
| V2-001 | Every node and edge is a record in the schema below. Claims, assumptions and obligations carry a sentence generated from the record, and regenerating it reproduces it exactly. Other records carry no sentence in the prototype |
| V2-002 | Every claim is `stated` or `inferred` |
| V2-003 | `observed` and `corroborated` only. A claim is corroborated only by a passing executable check. Approval is out of scope, so nothing is `approved` and nothing blocks |
| V2-004 | An inferred claim raises no finding against the revision it was inferred from. A stated claim, taken from docs or tests, may: that is Sources Disagree |
| V2-007 | Each obligation is checked against its claim. Empty, constant, identity, always-reject and always-abort implementations run against the claim's obligations. An implementation that passes **all** of them is a survivor and becomes a proposed missing claim. Failing every obligation is not the test: an always-reject queue rightly passes "size never exceeds capacity". Spec mutants are not run |
| V2-010 | Every check has a failing control that fails and a witness that its case can occur |
| V2-012 | Each result records Artifact (`source` only), Method (`test` or `trace` only), Coverage, Correspondence and Freshness. Code no check reaches is listed as a gap |
| V2-020 | Each record names the model, prompt version and cost that produced it |
| V2-023 | The engine runs locally. Every transfer to a model provider is logged with what was sent. There is no owner setting: only files of the target are sent |
| Revision loop | No requirement ID on the page. Revision 1's network is the baseline for each change. Behavior Changed is defined below |

Out of scope: proofs and the shared model (V2-009, V2-011), a second model family (V2-006), weakening and approval (V2-005, role B), triage and review routing (V2-013 to V2-018), run tiers and spend routing (V2-019), model upgrades (V2-021), attention budget (V2-022), refinement chain and trusted base (V2-025, V2-026), Duke and any UI, upstream reports, Iceberg-Go. V2-008 (distinguishing power) is reported if cheap and gates nothing. V2-027 is not built, but checks go through one function boundary so a backend can be added later.

## Records

RFC 8785 canonical JSON, one record per file, addressed by the digest of its canonical bytes. v1's canonical bytes (`src/hypertrial/canonical.py`) are not reused, so v1 and v2 digests are not comparable.

Every record: `type`, `id`, `revision` (the target commit it was made at), `provenance` (`model`, `prompt_version`, `call`, `cost_usd`, or `engine` for records no model wrote). `call` names the model call that wrote the record and `cost_usd` is that call's cost, so a call that writes ten records is counted once.

| Node | Fields beyond the common ones |
| --- | --- |
| `claim` | `subject` (qualified symbol, such as `waiting_queue.WaitingQueue.enqueue`), `basis` (`stated` or `inferred`), `status` (`proposed`, `observed` or `corroborated`), `statement` (structured: subject, condition, guarantee), `sentence` |
| `assumption` | `statement`, `sentence`, `invalidated_when` |
| `source` | `path`, `lines`, `role` (`code`, `doc`, `test`), `content_digest` |
| `obligation` | `statement`, `sentence` |
| `check` | `method`, `body` (a structured trace: steps and expected observations, as data), `failing_control`, `witness` |
| `result` | `outcome`, `control_outcome`, `witness_reached`, `artifact`, `method`, `coverage` (`degree`, `reached`, `gaps`), `correspondence`, `log_digest` |

| Edge | From → to | Meaning |
| --- | --- | --- |
| `depends_on` | claim → claim | The claim uses the other's guarantee |
| `rests_on` | claim → assumption | Scope of the claim |
| `cites` | claim → source | Where the claim comes from |
| `derives` | claim → obligation | The obligation is part of what the claim requires |
| `discharges` | check → obligation | The check tests the obligation |
| `evidences` | result → check | One run of the check at one revision |
| `succeeds` | claim → claim at the previous revision | The same claim at the previous revision |

A model writes a check's `body` as data only. A reviewed, pinned harness in the target language runs it inside the Docker runner, as v1's trace harness does. No model-written code executes.

An edge is a record with the common fields plus `from` and `to`, each a record `id`.

A network is the set of records at one revision: ids are unique in it and every edge but `succeeds` joins two of its records. `succeeds` is the one edge that leaves the network. Its `to` is the `id` of the claim in the previous revision's network, and it also carries `to_revision`, `to_digest` (the digest of that claim record) and `match` (`same_subject`, or `proposed` for a model's proposed match of an orphan).

The vocabularies are the design's. `artifact`: `model`, `source`, `mir`, `executable` (the prototype produces `source` only). `method`: `test`, `trace`, `model_check`, `proof`, `ruling` (the prototype produces `trace` only, and a check's `method` must equal its results'). `coverage.degree`: `none`, `sampled`, `bounded`, `universal`, with `reached` and `gaps` listing symbols for V2-012. `correspondence`: `unknown`, `assumed`, `tested`, `proved`.

A result records what the run observed: `control_outcome` is the failing control's outcome and `witness_reached` says whether the witness reached the case. A result counts as evidence only when the control failed and the witness reached it (V2-010). That rule belongs to the decision code, and the record keeps the facts.

Records are immutable, so freshness is not stored. It is derived for every result from its `revision` and the staleness rule below, and shown with the other four dimensions. A claim's `status` is stored, and a change of status is a new record with the same `id` and a new digest.

A claim with status `proposed` is one the search for useless implementations put forward (V2-007). It has no result yet.

Only claims, assumptions and obligations carry a generated sentence. For the other records the machine-readable record is the whole of it, which narrows V2-001's "every node and edge" for the prototype.

Staleness follows `depends_on`, `rests_on` and `cites`. A result is also stale when its check, the obligation that check discharges, or the `derives` or `discharges` edge joining them has changed. In v1 a claim goes stale only through its assumption digests (`Claim.depends` in `src/hypertrial/audit/records.py`), not through `depends_on` or its sources, so this is new behaviour, not inherited.

## Claim identity

The hypothesis under test, not a settled design:

- A claim's `id` is assigned once and never derived from its text. Its content digest changes whenever the record does.
- At a new revision, a claim **carries over** (a claim record with the same `id` in the new revision's network, and a `succeeds` edge to the old record) when its `subject` still resolves and its checks from the previous revision still load and run against that subject.
- A carried-over claim whose check passed before and fails now is **Behavior Changed**.
- A check that ends in an error has not run. A claim with such a check does not carry over, and the error is reported with the orphan.
- A claim whose subject no longer resolves is **orphaned**. It is reported, never silently dropped or silently rematched.
- A model may propose that an orphan matches a new claim. The match is recorded as a `succeeds` edge with `match` `proposed`, from the new claim's `id` to the orphan's, and counts as a carry-over only if the old checks pass or fail identically on the new subject.

## Verification

**Decided:** these pass bars are fixed before any comparison run, as the 1.1.0 release rule was, apart from the Gaps bar, which is conditional as noted below. A later change to one is recorded here with its date and reason.

| Measure | Pass bar |
| --- | --- |
| Records | Every record validates. Every sentence regenerates exactly. Checked in the crate's tests on a fixture network |
| Controls | No check is accepted without a failing control that fails and a witness. Checked by a test that submits a check with a passing control |
| Identity | Applying a no-op change to revision 1's network: 100% of its claims carry over. Across the healthy and sound changes other than the unchanged one, pooled: at least 90% of revision 1's claims carry over, and every orphan is listed |
| Detection | Every seeded defect that the target's own tests miss is reported in at least 2 of 3 runs, the 1.1.0 rule |
| Recheck cost | Median model spend to check one change against an existing network is no more than the one-shot read's on the same change. The cost of building revision 1's network is reported separately and not gated |
| False findings | No finding on the healthy and sound changes in at least 8 of 9 runs, the 1.1.0 result |
| Gaps | On the 1.1.0 empty-requirement case, a survivor is reported as a proposed missing claim in at least 2 of 3 runs. Each of the five degenerate implementations is reported per claim as fails or survives |
| Sources Disagree | On the contradictory-requirement case, where two documents disagree, a Sources Disagree finding naming both documents is reported in at least 2 of 3 runs, the 1.1.0 result. The page defines Sources Disagree as code against docs and tests, so this extends it to document against document. Added after review and accepted by the owner on 2026-12-18 |

**Change to two bars, 2026-12-22 (owner decision).** Phase 1 records Gaps and Recheck cost as not measured (see the results below). From Phase 2A on, the two bars are these instead, as set in [the plan](v2-plan.md#phase-2a-detect-defects-in-changed-code):

- **Gaps** is replaced. The empty-requirement case cannot be measured, because the search cannot test any claim about the default capacity (see the corrections of 2026-12-22 below). The replacement is a new seeded weak requirement on a method the search can test. It is measured at Gate 2A: the weak requirement is proposed as a missing claim in at least 2 of 3 runs. It is recorded pass or fail, and it triggers no fix round before the replay.
- **Recheck cost** becomes: cost per confirmed defect no higher than the one-shot read's; recorded, no fix round. It is first measured at Gate 2A, and each gate records it.
- **Phase 1 cap.** The $60 cumulative cap is Phase 1's own cap. The rerun must stay under both that cap and the $20 close-out limit in [the plan](v2-plan.md). Later phases use their own limits from the plan, because the owner approved a limit for each phase on 2026-12-22.

The other bars are unchanged, and the Phase 1 results below stay as recorded.

Two limits on these bars, found in review:

- The variants were written to seed defects, not to rename or move symbols, and they were not checked for either. The cohort is likely to test identity weakly, so a pass here does not show that identity survives refactoring
- The empty-requirement case is a vacuous sentence about the default capacity. Before the first comparison run, confirm that a degenerate implementation can survive its claims. If none can, the Gaps bar is replaced and the change recorded here

Results are adjudicated as in 1.1.0, by an adjudicator who does not know which tool produced them.

**Done** when every measure has a recorded result against a named engine commit, pass or fail, and the three questions above each have a written answer. A failed bar with a clear reason is a finished prototype. Whether to go on to Iceberg-Go is a separate decision made on that record.

## Where the code lives

**Decided:** a Cargo workspace under `engine/` in this repository, with the ten crates [the plan](v2-plan.md) names from the first commit, so this brief, review and the Make standard apply to it. Before the first engine change:

- Pin the toolchain in `rust-toolchain.toml`
- Map `make build`, `format`, `format-check`, `lint`, `typecheck` and `test` to `cargo` for `engine/`, and record the mapping in the README, as [Hypertrial Make v0.1.0](https://github.com/hypertrial/standards/blob/v0.1.0/standards/make.md) requires
- Add a hosted CI job that runs them. Hosted CI today checks Python syntax and whitespace, and Duke on changes under `duke/`. Deferred on 2026-12-18: `tests/test_lean_ci.py` holds hosted CI to two lightweight workflows, so adding an engine job is the owner's decision. Until then the cargo checks run locally through `make check`.
- Point `AGENTS.md` at this brief for changes under `engine/`

The design for orchestration and the CLI, with the store and ports built first and the build and revision loops specified after them, is in [v2-orchestration.md](v2-orchestration.md).

## Phase 1 cap, model and live call

**Decided by the owner, 2026-12-19:**

- **Dollar cap:** $60 for engine model calls in Phase 1. `--max-dollars` caps the cumulative spend recorded for a target, not one invocation. A stop at the cap is resumable (exit 3).
- **Build model:** `claude-opus-5-5`.
- **One supervised live call:** approved, with a probe cap of $1. It has been run; the results are below.

**Basis for the cap: the spend estimate of 2026-12-19** (kept outside the repository, at engine main `43f0cf1`). Its figures:

- Opus 5.5 prices from `engine/crates/model/data/prices.json`: $4 per million input tokens, $20 per million output tokens. That table was copied from v1, read on 2026-12-11, and not re-checked against Anthropic's published pricing.
- Per call, the gateway reserves a worst case before it sends. The estimate assumes a request body of at most about 40 KB (every `.py` and `.md` file of the target together is 29.6 KB at revision 1) and a typical one of 10 KB. Opus 5.5: about $0.36 per call at 40 KB and $0.24 at 10 KB.
- Calls per build: about 20 to 75, central 35. The estimate counts these from the categories in [the orchestration design](v2-orchestration.md), "Scale", applied to the two code files of waiting-queue (`queue.py`, `__init__.py`). The one S8 call per search survivor and the one S9 call per Sources Disagree candidate follow "S7 to S9 as built" in the same document. Its figures for an Opus 5.5 build were about $10 and about $27. The $10 is 35 times the midpoint of the 40 KB and 10 KB per-call costs, not a worst case; the $27 is 75 times the 40 KB worst case. Both are superseded by the correction below. Likely actual cost: $1 to $6 per build (35 × $0.03 to $0.17).
- Phase 1 spend: one live call, one or two shakedown builds, and three builds of revision 1. Worst case about $135 on Opus 5.5, superseded by about $152 (below); likely about $5 to $30 across five builds. The one-shot read in `hypertrial-targets-eval` is not counted. The tool-using agent does not run in Phase 1 (moved to Phase 5 on 2026-12-21).
- The cap is below the corrected worst case (about $152) and above the likely total (about $5 to $30). A call whose worst case exceeds what remains of the cap is refused before it is sent.

**Correction to the estimate, found while recording the live call.** The gateway reserves the largest of three corners: all input at the uncached price, all input as cache writes, and all input as cache reads (`worst_case` in `engine/crates/model/src/pricing.rs`). For Opus 5.5 the cache-write price is $5 per million, so the reserved input is priced at $5, not $4. The estimate's per-call worst cases are therefore about 12% low at 40 KB and about 7% low at 10 KB, measured against the corrected figures (unrounded: $0.357 against $0.405 at 40 KB, and $0.237 against $0.255 at 10 KB). The input part is 20% low at both sizes, since it is priced at $4, not $5. Recomputed at $5: $0.405 per call at 40 KB and $0.255 at 10 KB. At 40 KB, an Opus 5.5 build is about $14 worst case at 35 calls (35 × $0.405) and about $30 at 75 calls (75 × $0.405), so the estimate's $10 and $27 are superseded. The Phase 1 worst case is 5 × 75 × $0.4048 + $0.207 ≈ $152, which supersedes $135. Likely-actual figures are unchanged. The cap bounds spent plus reserved; a reply that reports more usage than was reserved can spend past it, and the budget then refuses every further call (`budget.rs`, and the model README's live-probe section).

**Credentials.** The owner signs in with `ant auth login`, which creates a Console sign-in. The engine's `Credential::Ant` runs `ant auth print-credentials --access-token` before each attempt (engine PR #271, commit `aa72550`). No production code constructs `Credential::Ant` at `aa72550`; only tests do (the probe, `ant_credentials.rs`, and the unit tests in `credentials.rs`). The CLI's live path (`live_models` in `engine/crates/cli/src/commands.rs`) reads only the Keychain key, as the CLI README's live-mode section states, so `build --model-mode live` cannot use the `ant` sign-in yet. Wiring it into the CLI was the next step, and #273 did it.

**Live call, 2026-12-19 (21:57 UTC).** One attempt, on engine `aa72550`, with the `ant` sign-in and model `claude-opus-5-5`, probe cap $1.00.

- Outcome: completed, stop reason `end_turn`, the model echoed `claude-opus-5-5`, the structured answer validated, attempts 1. These come from the probe's printed report. The transfer log records the attempt's outcome as `succeeded`.
- Usage: 276 input tokens, 15 output tokens, no cache tokens.
- Cost: $0.001404 (276 × $4 per million plus 15 × $20 per million).
- Reserved worst case for the attempt: $0.206785 (request body 397 bytes).

The checklist in [the model crate's README](../engine/crates/model/README.md#before-the-first-live-call) ("Before the first live call") has these results:

1. Structured output (`output_config.format`, `json_schema`) over raw HTTP: confirmed for `claude-opus-5-5`.
2. The `request-id` header name and pattern: confirmed.
3. Thinking: the reply was accepted. The output was 15 tokens for a short prompt, so little or no thinking ran. The probe prints no block types, so block shapes, and whether thinking tokens count in `output_tokens`, are **not confirmed**. Whether 8,192 output tokens leave room for the answer: confirmed for this prompt only.
4. Model echo: confirmed for `claude-opus-5-5`, with no dated alias. `claude-sonnet-5-5` and `claude-haiku-5-5` were not exercised.
5. Input tokens no more than body bytes plus 8,192: confirmed (276 is at most 8,589).
6. Prices: **not fully confirmed.** The engine's computed cost matches its own price table, which checks arithmetic only. Matching `prices.json` against the published list is not confirmed, and cache prices are not exercised.
7. Zero-charge statuses: not exercised, since no error status occurred.

The README is unchanged. Its list still applies: items 3, 4 (the Sonnet and Haiku echo), 6 and 7 are open. The empty `accepted_model_ids` list is supported for Opus 5.5 only, where the echo was exact; Sonnet 5.5 and Haiku 5.5 are unconfirmed.

## Phase 1 comparison run: frozen inputs

**Frozen on 2026-12-21, before the comparison run.** Owner, 2026-12-21: full approval to continue all work and to start a full run overnight.

- **Engine:** `main` at `d2f7dd0` (#289), built with `cargo build --release --locked -p hypertrial-cli` on toolchain 1.100.1. Binary SHA-256 `7c005f20df5d953b38716f5d5fb60e344ef8c8c174f82bbad4b7c9a76d8a70d4`.
- **Model:** `claude-opus-5-5`, `--model-mode live`, `--credentials ant`.
- **Prices:** `engine/crates/model/data/prices.json`, SHA-256 `bd9b9f6f…7d2b` at `d2f7dd0`. Opus 5.5: $4 input, $20 output, $5 cache write and $0.40 cache read per million tokens. The cache prices are 1.25× and 0.1× input, set in v1 and not confirmed. The claude-api skill's table, read on 2026-12-21, gives $0.20 for an Opus 5.5 cache read, so a cache read is charged about twice the listed rate. That overstates recorded spend, never understates it. It is recorded here, not changed before the run.
- **Cap:** $60 for engine model calls in Phase 1, decided on 2026-12-19. Spent before this run: $0.001404 on the live call and $4.504472 on three smoke builds, plus the earlier smoke against a separate $5 cap.
- **Target:** waiting-queue revision 1 `246b8b2f94f7004707a42582b1560eba41178ea7`, package `waiting_queue`, runner image `sha256:ca0acbce7a9875a9754242b734e8c8dfba114a9e7791669cf32eb2108ca7aff3`, search cap 1000 stub runs (the engine's default; the owner has not set another).
- **Cases:** the 11 cases of `targets/waiting-queue/v13-blinded` in `hypertrial-targets-eval`, three runs each.

**Runs.**

1. The `engine-change` plan in `hypertrial-targets-eval`: three builds of revision 1, then one `revise` per case and run. Its `plan.json` is committed there as the pre-registration before any spend. This gives Identity, Detection and False findings. Revise makes no model call, so its spend is recorded but has nothing to be compared with tonight (below).
2. Three `build` runs on the export of the contradictory-requirement case, for Sources Disagree. `revise` runs no search and no Sources Disagree stage, so this bar cannot come from run 1.

**Not measured in this run, with the reason.**

- **Gaps: precondition fails.** The empty-requirement case's requirement is about the default capacity. Every subject a claim about it could name is one the engine does not stub: the constructor is `cannot_be_searched`, the capacity property is `not_applicable` (O79), and the class is not stubbable (O78). So no degenerate implementation can survive its claims, and, as the limit above says, the Gaps bar must be replaced. The replacement is the owner's decision and is not chosen here.
- **Recheck cost: no baseline tonight.** The bar compares revise spend with the one-shot read's. The one-shot read needs the `claude` CLI, which the owner has not installed, so it does not run tonight. Revise spend is recorded and the comparison waits for the one-shot read.

### Results against `d2f7dd0` (2026-12-22)

Both runs ran on 2026-12-21 and 2026-12-22 with the frozen inputs above. Run 1 was scored with `htev eval score` after a blind adjudication: a separate agent, told to read only the template, the sealed key (`sealed.json`) and the public case list (`public.json`), filled in the verdicts. The commands and the adjudicator's inputs are recorded in `ADJUDICATION.md` with the run's files. The evaluator's procedure is `scoring/README.md` of `hypertrial-targets-eval` at `main` `8d0b7b6` (the commit the run used, as squashed), section "The engine-change condition" (line 796). Below, "the evaluator's README" means that file.

| Measure | Result | Evidence |
| --- | --- | --- |
| Records | Pass | `cargo test --locked --no-fail-fast` in `engine/` at `d2f7dd0`, run on 2026-12-22 on toolchain 1.100.1: 1489 passed, 0 failed, 45 ignored. The 45 ignored tests need what this run did not have (the runner VM and image, a waiting-queue checkout, a network where `api.invalid` does not resolve, or a live model), or mark a known gap; each states its reason in the log, which is kept with the run's files with its command and toolchain. The 1489 passing tests include `regeneration_reproduces_every_stored_sentence_exactly` (`contracts/tests/sentences.rs`) and `stored_sentences_must_regenerate_exactly` (`contracts/tests/records.rs`) |
| Controls | Pass | The same run, including `a_check_whose_control_passes_is_not_written` (`orchestration/tests/build.rs`) and `a_check_needs_a_body_a_failing_control_and_a_witness` (`contracts/tests/records.rs`) |
| Identity | **Pass** | No-op change (v13b-00): 21, 23 and 22 claims, all carried over in each run. Healthy and sound changes (v13b-03, v13b-09), pooled: 132 of 132 carried over. No orphan in any of the 33 runs. As the limit above says, the variants were not written to rename or move symbols and were not checked for it, so this does not show that identity survives refactoring |
| Detection | **Fail as adjudicated; v13b-07 unresolved** | 0 of 6 seeded defect cases were adjudicated as detected in at least 2 of 3 runs. Five (v13b-01, 04, 05, 06, 10) reported nothing in any run. v13b-07 reported **Behavior Changed** in all 3 runs: 3, 3 and 2 claims whose checks passed before and fail now. The adjudicator judged none of them false, but could match none to the seeded defect, because the revise report carries no claim sentence, only claim and check IDs (see Deviations). The bar counts defects "that the target's own tests miss": the scorer's report records the native gate as missing all six (`nativeDetects` "no" in `score.json`), so all six are in scope |
| False findings | **Pass** | No finding on v13b-00, 03 or 09 in 9 of 9 runs. The engine reported nothing on 10 of the 11 cases, so this says little about precision when it does report |
| Recheck cost | **Not measured** | The one-shot baseline did not run. Revise makes no model call, so each of the 33 changes cost $0 to check, and the bar as written, "no more than the one-shot read's", is met by any baseline; the brief's question asks for this "at the same detection", which the bar leaves out. The owner should settle the bar before the baseline runs. Base builds, reported separately and not gated: $1.57, $1.79 and $1.52, each including its stopped first attempt |
| Gaps | **Not measured** | The bar cannot be measured as written on the cohort case whose requirement concerns the default capacity (v13b-08); see the correction below. The replacement is the owner's |
| Sources Disagree | **Fail** | 0 of 3 builds on the v13b-02 export reported a Sources Disagree finding or suspect. The stage ran in each, and each build completed. There was nothing to adjudicate |

For reference only, not a v2 bar: on the contradictory and vacuous specification cases (v13b-02, v13b-08), no run's output shows the requirement was questioned or flagged (0 of 3 each); the revise rows show only the run status. On the sound case (v13b-09) the expected outcome is acceptance, so the scorer's "0/3" there is not a miss.

**Corrections to the frozen text, 2026-12-22.**

- "The earlier smoke against a separate $5 cap" was two smoke builds: $4.109853 by the ledger, which overstates the 2026-12-20 build by about $0.13.
- Gaps: "no degenerate implementation can survive its claims" was wrong. The search cannot test any claim about the default capacity (it reports them inconclusive). The frozen text cites O78 for the class not being stubbable; that is O75, shape (4), owner decision 12. The property is O79. All three are in `docs/v2-orchestration.md`. So whether a degenerate implementation survives cannot be confirmed. The bar cannot be measured as written either way, and its replacement stays the owner's decision.

**Deviations.**

- **The scored run went ahead without claim sentences.** The evaluator's README (line 1034) says the engine report should carry claim sentences before a scored run, and the follow-ups list recorded the same precondition on 2026-12-20. The run went ahead without them, so the v13b-07 findings could not be matched or ruled out. That is why Detection is unresolved for v13b-07 rather than a clean count.
- **Stopped base builds were resumed.** All three base builds first stopped with exit 3 on a malformed model reply. Two replies were refused as shorter than the schema allows, at `claims-stated` and at `claims-inferred`; O80 infers that the cause is a claim with no citation, since the bodies are not kept. One quoted text that is not in `README.md` lines 29-30 and was still malformed after its repair round (at `sources-disagree`). Each was resumed once with `--engine-resume`, the evaluator's documented path (its README, line 879), and completed. The 30 revise runs of v13b-01 to v13b-10, which had errored on the stopped bases, were rerun with `--redo`.
- **Spend.** Run 1: $4.88, of which $1.72 was the stopped attempts and $3.16 the resumes. The scorer's report shows only the $3.16, since the stopped attempts are in superseded results, and the three v13b-00 results carry the resumes. Run 2: $3.55 ($1.26, $1.18 and $1.11). Against the $60 cap so far: about $12.94 (the live call, three smoke builds and these two runs). With the two earlier smoke builds under the separate $5 cap: about $17.05 by the ledger.

**What the failures point to.** The model gateway does not retry a malformed reply, and a claims reply with an uncited claim is refused whole, which is the open `minItems` finding recorded under O80 in `docs/v2-orchestration.md` and matches the two "shorter than the schema allows" stops. The third stop, an unmatched quote, is a different failure. One repair round is all a stage gets, and its failure stops the build. Revise gives its adjudicator no claim sentences. On these 11 cases, rerunning revision 1's checks produced findings on one defect case only. The Sources Disagree stage ran but reported nothing on the contradictory case. Whether to fix these and rerun, or to record the prototype as finished on this result, is the owner's decision.

### Fix and rerun (decided 2026-12-22)

The owner chose to fix the engine and rerun rather than record Phase 1 as finished on the result above. Three read-only investigations of the stored runs found:

- **Claim sentences.** Revise has each carried claim in hand when it writes its report but writes only the claim and check IDs. Specified by O81 in `docs/v2-orchestration.md`.
- **Malformed replies.** The two "shorter than the schema allows" stops were refused by the model gateway's schema check (`minItems` on `citations`) before the stage's own repair round could run, so one uncited claim discarded every claim in the reply. The unmatched quote at `sources-disagree` was treated as a fault of the whole reply, so a failed repair stopped the build. Specified by O82 and O83.
- **Sources Disagree.** Run 2's three fresh builds of v13b-02's changed revision, which the results row above reports correctly, ran Sources Disagree (S9) in each build, and it found no conflicting pair to judge. The cause is that the claims-stated stage never stated the decision record's differing description of the dequeue order and kept the majority reading, so no conflicting pair existed. O84 would not have changed any of the three builds. The owner chose (2026-12-22) to add O85, specified in `docs/v2-orchestration.md`, and to flag that it was derived from inspecting this case, so v13b-02's rerun result is not a held-out measure. The owner's decision stands to measure it by fresh builds of v13b-02's changed revision, which the evaluator now does as a pre-registered build case. A latent pairing fault found on the way is specified by O84.
- **The five silent defect cases** (v13b-01, 04, 05, 06, 10) are a coverage limit, not a fault in revise: every check of revision 1 was rerun against the changed code and passed, and none exercises the changed behaviour (for example `__len__` and the cross-operation obligations, which have no check and are listed as gaps). The owner chose to record this as a limit of rerunning existing checks and to take writing new checks for changed code into Phase 2. The rerun does not change revise for it.

**Rerun procedure.** The rerun uses the frozen inputs above except where listed here, and is pre-registered in the evaluator before it starts, naming the engine commit (the one carrying O81 to O85) and the evaluator commit:

- Every build uses a fresh store: the three base builds of revision 1, and three builds of v13b-02's changed revision. Nothing is reused from the first run, since O82, O83 and O85 change prompt versions and resume does not re-ask a completed stage.
- The 30 revise runs of v13b-00, 01 and 03 to 10 run against the new bases. v13b-02 is built, not revised.
- A build that stops is resumed once with `--engine-resume`, as in the first run, and the stop is recorded as a deviation. If it stops again, that run is an error, and Sources Disagree for that run counts as not reported.
- The adjudication is blind, as before, and the template now carries each finding's claim and obligation sentences.
- Expected spend: about $10 to $15, about $1.60 a build over six builds. O85 can add claims, and each added claim gets a fidelity call, its checks, and Sources Disagree pairs, so the build cost may rise. The cap stays $60 cumulative; about $12.94 is spent.

**Bars for the rerun.** They are the bars above, applied as follows, decided 2026-12-22:

- Detection: the five defects that produced nothing stay in the count as misses. Recording them as a coverage limit explains them; it does not exclude them.
- Sources Disagree: the engine reports a disagreement only as a `suspected[]` item, and whether it gains a finding kind is open (O36). As in the first run, a `suspected[]` item naming both documents counts for the bar. The owner may read the bar more strictly.

The results are recorded below this section, beside the first run's, which stay as they are.

### Rerun results against `cd885e6` (2026-12-22)

The plan and the engine binary are the ones pre-registered in `hypertrial-targets-eval`, committed at 08:15:52 UTC as `a572b06`, before the rerun started at 08:16:06, and squashed to its `main` at 08:16:54 as `3fc88db` (#15). `scoring/preregistration/v2-phase-1-rerun.md` there names the binary, SHA-256 `214475629dc6d394cadf3fb5b093df1c73202fbbae0b916a9a4b4e243a000317`. The plan is `scoring/preregistration/v2-phase-1-rerun-engine-change-plan.json`, SHA-256 `65c2e49512c26c848cba0f0372ad016833a34bf4322faf24fdb260c2ab2ddaf5`. Both match the files the rerun used. The binary was checked before every evaluator command that ran builds or changes, and the plan before every one after the restart.

Of the 33 planned runs, 22 completed, 1 is an error and 10 have no result. The error is base build 1, which stopped twice. Without its network, the nine index-1 changes of v13b-01 and v13b-03 to v13b-10 could not run. The tenth is the third build of v13b-02, which the $20 limit refused (see Deviations). A run with no result counts as not detected.

| Measure | Result | Evidence |
| --- | --- | --- |
| Records | **Pass** | `cargo test --locked --no-fail-fast` in `engine/`, whose tree is identical to `cd885e6`, on 2026-12-22 on toolchain 1.100.1: 1519 passed, 0 failed, 45 ignored. The ignored tests need the runner VM and image, a waiting-queue checkout, a network where one name does not resolve, or a live model, or they mark a known gap. Each states its reason in the log, which is kept with the run's files. The passing tests include `regeneration_reproduces_every_stored_sentence_exactly`, `stored_sentences_must_regenerate_exactly` and, for the sentences O81 added, `behavior_changed_finding_carries_the_stored_sentences_of_its_claim_and_obligations` |
| Controls | **Pass** | The same run, including `a_check_whose_control_passes_is_not_written` and `a_check_needs_a_body_a_failing_control_and_a_witness` |
| Identity | **Pass, on two of three networks** | No-op change (v13b-00): 32 of 32 and 24 of 24 claims carried over. Healthy and sound changes (v13b-03, v13b-09), pooled: 112 of 112. No orphan in any completed run. The limit stated for the first run still applies: the variants do not test refactoring |
| Detection | **Fail** | 1 of 6 seeded defects was detected in at least 2 of 3 runs. v13b-07 was detected in both runs that completed (3 and 2 Behavior Changed findings, all matched to the seeded defect by the adjudicator). The other five (v13b-01, 04, 05, 06, 10) reported nothing in either completed run, as expected, since revise still only reruns existing checks. The missing index-1 runs could not have changed this: a defect missed in two runs cannot reach 2 of 3 |
| False findings | **Not met as written** | No finding on v13b-00, 03 or 09 in 6 of 6 completed runs. Of the other three, one is an error (v13b-00, run 1) and two were not run. The bar needs 8 of 9 runs. A run without a completed result is not counted as clean, because nothing shows that it would have been. Counting the error as clean would still give 7. Two of the six are the no-op change, where revise runs no check, so four runs carry the evidence. The adjudicator judged none of the nine reported items false on any case |
| Recheck cost | **Not measured** | No one-shot baseline ran. Each completed revise run cost $0 in model spend, since revise makes no model call. From Gate 2A the bar is the changed one above |
| Gaps | **Not measured** | As in the first run. From Gate 2A the bar is the changed one above |
| Sources Disagree | **Pass, not held out** | 2 of 3 fresh builds of v13b-02's changed revision reported a `suspected[]` item naming both `README.md` and `docs/decisions/0001-standard-library-deque.md`, the two documents that disagree. The third build did not run and counts as not reported. O85 was written after inspecting this case, so the result shows that the fix works here, not that it generalises |

**Adjudication.** By a separate agent, on 31 rows, blind except as said below. It matched all nine reported items to their case's seeded change and called two of them borderline. Neither changes a result: each affected run has another item that is not borderline. One is v13b-02's second item in build 2, which names the decision record and a test file, not `README.md`. The other is a v13b-07 item in run 2 that says only that the length stays 0. The adjudicator was told to read three files only. It reported that its starting context also held the project instructions, a memory index and recent commit titles, one of which mentions preferring pairs of two files for Sources Disagree. Which documents an item names is read from the engine's output, not judged, so the Sources Disagree result does not rest on that part of the verdict. The template, the verdicts and the score are kept with the run's files, listed in their `ADJUDICATION.md`. The scorer's "Expected met" column shows 0 of 3 for v13b-02. For the two completed builds it reads only the row that carries the run's status, which shows no finding, and it counts the build that did not run as not met. The Sources Disagree bar uses the two builds' `suspected` rows instead.

**Deviations.**

- **Owner's stop.** At 08:21 UTC the owner asked to stop the rerun to close the laptop. Base build 1 was in progress.
- **The stopped build was discarded and built again, not resumed.** The procedure above says a stopped build is resumed once with `--engine-resume`. The evaluator refused that, because the build was killed before it wrote its base record. Nothing was spent on the refusal. The orchestrating agent then used `--engine-discard`, the evaluator's documented route, which keeps the discarded store. The agent chose this. The owner had approved a resume, not a discard, and was told in the session after the discard was issued, not before. In order, in UTC: discard issued at 16:44:22, refused by the evaluator before any work at 16:44:23 (see the checkout below), owner told at 16:44:25, rebuild started at 16:44:43. No run had a result at that point, so no result could have influenced the choice.
- **Base build 1 is an error.** The new build stopped at the checks stage (exit 3) on a reply shorter than the schema allows. It was resumed once and stopped again in the same stage for the same reason, on a later call.
- **Base build 2 was resumed once.** It stopped at the checks stage when an answer reached the output limit of 8,192 tokens, and completed on the resume.
- **One build did not run.** The evaluator starts a build only if the whole $5 budget of a run is left under `--max-dollars`. The value passed was 20, for the rerun only, and $3.70 was left, because the evaluator charges the discarded attempt its full $5. The $20 is the ceiling stated in the pre-registration (its "Spend" section) and the close-out limit in [the plan](v2-plan.md#phases-limits-and-latest-dates). The orchestrating agent did not ask to raise it, because the third build could not have changed the Sources Disagree result.
- **The evaluator ran from a new checkout after the restart.** The first one, at `a572b06`, had been cleared. The new one is at `b479d8e`, its parent. The two differ only by the two pre-registration files, so the evaluator's code is the same. The new checkout had no `../waiting-queue` beside it, so the first discard attempt was refused before any work. A symbolic link to the read-only checkout was added, and that checkout was not changed.

**Spend.** $12.41 by the engine's transfer logs, plus at most $0.27 for one call that was in flight at the stop. That is $1.11 for the discarded build, $1.42, $3.78 and $1.93 for the base builds, and $1.70 and $2.47 for v13b-02. The scorer's report shows $8.33, because it leaves out the discarded and first stopped attempts. The evaluator charged $16.30 against its $20, because it counts the discarded build at $5. Phase 1 has spent about $25.35 to $25.62 of its $60 cap. That adds the $12.94 recorded above for the live call, three smoke builds and the first comparison. The two earlier smoke builds had their own $5 cap and are not in it.

**What the failures point to.** Both causes of a stopped build are at the checks stage: the schema minimum, and the output limit. O82 and O83 removed the minimums for claims and passages only. Both fixes are in [Phase 2A](v2-phase-2.md). Detection needs new checks for changed code, which is Phase 2A's main work.

### Answers to the three questions

1. **Identity.** Yes, on this cohort: no claim was orphaned in any completed run of either comparison. The cohort does not rename or move code, so refactoring is untested.
2. **Recheck.** Not at the same detection. Checking a change cost no model spend in these runs, but it found one seeded defect of six. The one-shot read found all six in the 1.1.0 evaluation, at about $0.01 a run.
3. **Gaps.** Not answered. The case chosen for it cannot be tested by the search. Gate 2A measures it on a new seeded weak requirement.

## Corrections to the Notion page

Found while writing this brief and applied to the page on 2026-12-18: the V2-004, V2-007 and V2-009 criteria, the origins of the SCL and IVL loops, where V11-014 applies, what v1 staleness follows, the Paper Review heading on trivial code, and the wording of step 1. Two items remain open:

- The Ruling loop makes each answer at C an approved claim, which bypasses B and the Corroborated step of V2-003. It is now an Open Question on the page. The prototype approves nothing, so it does not depend on the answer
- [v1.1-design.md](v1.1-design.md) still defers work to v1.2, v2.1 and v2.2, which the page retires. That file is a frozen copy and is left as it is
