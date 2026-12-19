# Hypertrial v2 Phase 2 brief: the full claim lifecycle

Draft, 2026-12-19. Not yet accepted by the owner. Phase 2 does not start until Phase 1's results are recorded.

Scope for Phase 2 of [the plan](v2-plan.md), ending in `2.0.0-alpha.2`. [The prototype brief](v2-prototype.md)'s records and rules stand unless changed here.

**Decided** marks an owner decision. Requirement readings were checked on 2026-12-19 against the Notion page "v2 — A Living, Checked Specification". **Assumed** now marks only what that page leaves open: the seeded sets' home, the adjudicator, how decisions and rulings land, the preservation check, triage classes, windows and track records, implied claims, clock inputs and the deep tier's trigger.

## The question

Phase 1 asks whether a network is worth keeping. Phase 2 asks whether a person can rely on it:

1. **Approval.** Can a claim be approved, amended and ruled on without an approved claim silently losing strength?
2. **Blocking.** Does a finding block only when an approved claim fails an executable check, with a reproducer, in a category that has earned it?
3. **Trust in the checks.** Do a second model family and mutants catch bad and trivial claims?
4. **Attention.** Do triage, the attention budget and the switch-off keep what reaches the person worth reading?

## Inputs and frozen things

- **Target and revision 1.** As Phase 1: `hypertrial/waiting-queue` at `246b8b2f94f7004707a42582b1560eba41178ea7`.
- **Engine base.** The `2.0.0-alpha.1` tag, recorded here before any run.
- **Seeded sets**, written by an agent with no access to the engine, then frozen by digest here: planted bad claims, triage failures, trivial claims, weakenings. **Assumed:** they live in `hypertrial-targets-eval`.
- **Past-fix mutants** are not written: V2-008 takes them from the repository's own bug fixes, reversed.
- **Decided:** the owner fills roles A to E. OpenAI GPT is the challenger. No model-written code executes. The owner's dollar cap is recorded here with models and prices before any live call. **Assumed:** one blind adjudicator, as in Phase 1.

## Scope

| Requirement | Built in Phase 2 | Crate |
| --- | --- | --- |
| V2-002 | An inferred claim reaches `approved` only by a person: B's approval or C's ruling | `decision` |
| V2-003 | Status `approved`. B approves corroborated claims; C's ruling needs no passing check | `contracts`, `decision` |
| V2-005 | A direct weakening needs B. A semantic-dependency change needs a preservation check or B | `contracts`, `decision` |
| V2-006 | OpenAI provider. Every claim challenged; passing means `plausible` only | `model`, `orchestration` |
| V2-008 | Correctness first, equivalent mutants removed, margin over trivial claims, past fixes in the pool | `adapters`, `orchestration`, `decision` |
| V2-013 | Each failure classed harness, mapping, model or code before it is reported | `orchestration`, `decision` |
| V2-014 | Minimized reproducer, fresh rerun, rank, two reviews with the first blind, suggested fix | `orchestration` |
| V2-016 | Only Breaks an Approved Claim blocks, with a reproducer and a category track record | `contracts`, `decision` |
| V2-018 | Fix and Not useful on every finding; a category over 10% Not useful is off until revised | `contracts`, `decision` |
| V2-019 | Fast tier on touched claims, deep tier on all, spend toward high-risk, uncertain claims | `decision`, `orchestration` |
| V2-021 | A model is adopted at a step only if better on replayed past bugs at equal cost | `model` |
| V2-022 | Findings sent to the owner per week stay within A's budget | `decision` |
| V2-023 | Only what A allows is sent; every transfer logged | `contracts`, `model` |
| V2-024 | Claims kept approved, review time, action rate per category, missed bugs | `evidence` |
| Loops | Ruling: each answer at C approves the claim. Amendment: claim problems return to the build loop | `orchestration` |

## Record changes

Relative to `engine/crates/contracts` today, whose rules hold: every field required, integers only, closed vocabularies, strict parsing, no clock.

**Changed.**

- `provenance` gains a third form, `{person: {role, actor}}`, `role` in `a|b|c|d|e`. The model form gains `provider` (`anthropic|openai`).
- Claim `status` gains `approved`.
- `depends_on` gains `uses`: a sorted, non-empty list of obligation ids the `to` claim derives.
- `result` gains `tier` (`fast|deep`).
- A check's `body`, `failing_control` and `witness` become a tagged union with one variant today, `trace`, so Phase 3 can add a proof variant without a schema change after the freeze.

**New nodes.**

| Node | Fields | Validation |
| --- | --- | --- |
| `decision` | `kind` (`approve`, `reject`, `weaken`, `ruling`), `claim_digest`, `assumption_digests`, `reason`, `seconds` | Person provenance: role `b`, or `c` for `ruling`. B approves assumptions with the claim. A `ruling` answers one finding |
| `finding` | `kind` (`sources_disagree`, `behavior_changed`, `breaks_approved_claim`), `evidence` (record ids), `blocking`, `week` | Engine provenance. The page's three kinds: a survivor stays a `proposed` claim for B. Only `breaks_approved_claim`, on an `approved` claim, may set `blocking` |
| `triage` | `class` (`harness`, `mapping`, `model`, `code`) | One per failed result |
| `confirmation` | `minimized` (trace), `fresh_outcome`, `rank`, `suggested_fix` | One per finding |
| `review` | `ordinal`, `blind`, `verdict` (`confirmed`, `rejected`) | Two per finding, the first blind, differing in `call` or `actor` |
| `challenge` | `verdict` (`plausible`, `refuted`, `inconclusive`), `counterexample` (trace) | Model provenance; `provider` differs from the claim's. `refuted` needs a counterexample (**Assumed**) |
| `mutant` | `origin` (`operator`, `past_fix`), `target`, `patch_digest`, `equivalence` (`distinct`, `equivalent`, `unknown`) | |
| `feedback` | `verdict` (`fix`, `not_useful`), `seconds` | Person provenance. One per finding |
| `settings` | `findings_per_week`, `phase_cap_usd`, `deep_cap_usd`, `send` (source roles), `high_risk` (subject prefixes), `enabled` (finding kinds) | Person provenance, role `a`. At most one per network |
| `measure` | `name` (`claims_kept_approved`, `review_seconds`, `action_rate`, `missed_bugs`), `category`, `value`, `of` | Engine provenance |

**New edges.** `decides` (decision → claim), `concerns` (finding → claim), `classifies` (triage → result), `confirms` (confirmation → finding), `reviews` (review → finding), `challenges` (challenge → claim), `answers` (feedback or ruling → finding), `mutant_run` (check → mutant, with `outcome`, `control_outcome`, `witness_reached`, `log_digest`).

**Network rules added.** An `approved` claim has a `decides` edge from an `approve`, `weaken` or `ruling` decision naming its digest. A `ruling` decision's claim has a `result` with method `ruling`. Rates are stored as counts. The caller supplies `week` and `seconds`, since the engine has no clock (**Assumed**).

## Decision rules

Pure, deterministic and sorted, as the rest of `decision`.

- **Approval (V2-002, V2-003).** `approve` is legal on a `corroborated` claim whose digest, ignoring status and revision, equals `claim_digest`. `ruling` is legal on `observed` or `corroborated`: the one route to `approved` without a passing check. **Assumed:** `reject` changes no status; B's acceptance makes a `proposed` claim `observed`; a ruling of "bug" approves the claim the finding concerns, and "intended" approves it as amended.
- **Weakening (V2-005).** Changing an approved claim's statement, or dropping or altering an obligation it derives, is rejected unless B's `weaken` decision names the new digest. The claim then stays `approved`. **Assumed:** the engine does not judge direction, so every such change counts.
- **Dependencies (V2-005).** An approved claim's semantic dependencies are the obligations its `uses` name, transitively, and its assumptions. A change to one is rejected unless it carries a preservation check or B's decision, and every affected approved claim is listed. **Assumed:** the check is that every counting check of the affected claim that passed before still passes.
- **Sources Disagree.** A stated, unapproved claim whose counting check fails at the revision it was stated from (V2-004). The document-against-document form accepted in Phase 1 names both sources. **Assumed:** it needs one claim's counting check to pass while the other's fails; other pairs stay candidates.
- **Triage (V2-013).** Every failed counting result is classed before a finding is raised. Only `code` becomes a finding. `model` returns to the build loop, not to C. **Assumed:** until Phase 3's shared model, `model` means the claim, obligation or check is wrong and `mapping` means the trace does not fit the subject; `harness` and `mapping` are listed for E.
- **Blocking (V2-016).** A finding blocks when its kind is `breaks_approved_claim`, the failing run counts, the same check passed before, its reproducer fails on the fresh rerun, and its category has earned blocking. A ruling-approved claim has no earlier pass, so it cannot block (**Decided**). **Assumed:** a category earns blocking at 20 answered findings, none `not_useful`.
- **Switch-off (V2-018).** Per category, over the last 20 answered findings: off when more than 10% are `not_useful`. Unanswered findings count only in the action rate, as ignored. No category is exempt. Rank orders by category fix rate. **Assumed:** category is finding kind; the window; "revised" means A lists it in `enabled` again; the page's hygiene-gate filter, a Phase 3 gate, is read as "has a confirmation".
- **Score (V2-008).** Only a claim whose checks pass is scored: its kills over `distinct` mutants minus the trivial set's. **Assumed:** a claim is implied when another kills every mutant it kills; it is left unranked.
- **Attention budget (V2-022).** Findings are shown by `rank`, blocking first, up to `findings_per_week`. The page exempts nothing: the rest are `deferred`, listed, and do not block.
- **Spend router (V2-019).** The fast tier selects checks whose results the change makes stale; the deep tier selects all. Model spend goes first to `high_risk` claims without a fresh passing result. A call whose estimate exceeds the remaining cap is refused. **Assumed:** the deep tier runs on command.
- **Upgrade (V2-021).** A candidate replaces the current model at a step only when, replaying the target's past bugs from recorded step inputs, it does better at no higher cost, with the one-read baseline reported on the same replay. **Assumed:** "better" is more bugs detected with no more false findings.

## Verification

Bars are fixed before any live run. Every threshold is a proposal until the owner accepts it.

| Measure | Pass bar | Computed from |
| --- | --- | --- |
| Records | Every new record validates; every refusal above has a test | `contracts` tests |
| Approval | No sequence of operations yields an `approved` claim without a matching decision | Property test |
| Weakening | Every seeded weakening and dependency change rejected without B, with affected claims listed; no seeded preserving edit rejected | Seeded edits, offline |
| Blocking | Blocks only under the rule | Property test |
| Challenger catch rate | At least 80% of 20 planted bad claims `refuted` with a counterexample the harness reproduces; at most 10% of 20 sound claims refuted; 2 of 3 runs | `challenge` records, live |
| Mutant kill margin | Corroborated claims' kill rate exceeds the trivial set's by 30 points over `distinct` mutants; every past-fix mutant killed | `mutant_run` edges, Docker |
| Triage accuracy | At least 16 of 20 seeded failures, five per class, classed correctly; no `code` failure classed `harness`; no `model` failure reaches C | `triage` records, blind adjudicator |
| Switch-off and budget | Scripted feedback sequences give the exact expected state | Offline test |
| Upgrade replay | Replaying recorded steps with the same model reproduces every record digest; a planted regressing model is rejected | Recorded transcripts, offline |
| Measures | The four V2-024 measures recorded for every run | `measure` records |
| Cap | Spend stays under the cap; the router refuses the first call that would exceed it | Transfer log |

## Schema freeze

The last change of the phase, through the contracts lane:

1. Add `schema` (integer, `1`) to every record.
2. Commit a golden corpus, one record per type with its digest, under `contracts/tests/frozen/v1/`.
3. Add tests: every golden record reproduces its bytes and digest; every `WIRE_VALUES` list equals a committed snapshot.
4. Add `migrate(record, from, to)`. **Migration test:** the Phase 1 fixture `waiting_queue.json` migrates to version 1, validates as a network, and every `to_digest` is recomputed.
5. Remove "unstable" from the crate READMEs, then tag.

The tagged union for check content (C4a) lands first, so the frozen `check` has room for a proof variant. After the freeze, a change to golden bytes fails unless it adds a version directory and a migration.

## Out of scope

Proofs, Lean and the shared model (V2-009, V2-011, V2-027), refinement and trusted base (V2-025, V2-026), posting findings in code review (V2-015), upstream reports (V2-017), spec mutants (V2-007), the web app, Go, the gap cohort (V2-028), sandboxed model-written tests, and CI gating of live repositories.

## Work items

One pull request each, on disjoint directories. Contracts items run one at a time in one lane. "Docker" and "Model" items share the one live lane.

| Item | Directory | Live |
| --- | --- | --- |
| C1 person provenance, `provider`, `approved`, `decision`, `decides` | `contracts` | |
| C2 `finding`, `triage`, `confirmation`, `review`, `feedback` and their edges | `contracts` | |
| C3 `challenge`, `mutant`, `mutant_run`, `depends_on.uses`, `result.tier` | `contracts` | |
| C4 `settings`, `measure` | `contracts` | |
| C4a check content as a tagged union, variant `trace` (before C5) | `contracts` | |
| C5 schema freeze and migration (last) | `contracts` | |
| D1 approval and ruling (after C1) | `decision` | |
| D2 weakening and dependencies (after C3) | `decision` | |
| D3 triage routing, findings, blocking (after C2) | `decision` | |
| D4 switch-off, score, attention budget, router (after C4) | `decision` | |
| M1 OpenAI provider | `model` | One supervised call |
| M2 step recording and upgrade replay | `model` | |
| M3 settings enforced on transfers | `model` | |
| O1 ruling and amendment loops | `orchestration` | |
| O2 triage and confirmation | `orchestration` | Model |
| O3 challenge loop | `orchestration` | Model |
| O4 mutant loop and implied claims | `orchestration` | Docker |
| A1 mutant application in the Python harness, accepted by E | `adapters` | Docker |
| E1 measures | `evidence` | |
| X1 CLI commands for decisions, feedback and settings | `cli` | |

Items are sequential within a crate. C1 and the seeded sets can start now; `model`, `orchestration`, `adapters` and `cli` items wait for their Phase 1 crate to merge.

## Open decisions for the owner

1. **Thresholds** (80% and 10%, 30 points, 16 of 20, 20 findings to earn blocking). Recommended: accept, revise once with a dated note after the first run.
2. **Switch-off window, category and "revised".** Recommended: 20 answered findings, by kind, re-enabled by A.
3. **Blocking findings and the attention budget.** Recommended: no exemption, as the page reads.
4. **Document-against-document Sources Disagree needs an executable disagreement.** Recommended: accept.
5. **Past fixes.** waiting-queue may hold few. Recommended: use what it has and report the count.
6. **`actor` value.** Recommended: the GitHub login.
7. **Where seeded sets live.** Recommended: `hypertrial-targets-eval`.
8. **Phase cap and the supervised OpenAI call.** Recommended: set both when the offline end-to-end passes.
9. **Proposed and rejected claims.** Recommended: acceptance makes a proposed claim `observed`; a rejected claim needs no status.

**Done** when every bar has a recorded result against a named commit, the four questions have written answers, and the freeze tests pass on the tagged commit.
