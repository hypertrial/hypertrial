# hypertrial-decision

Pure decision functions for the prototype: the status rule (Observed to Corroborated, V2-003), the no-self-judging
predicate (V2-004), the carry-over rule and claim identity, the survivors of the search for useless implementations
(V2-007), and the finding kinds the prototype counts. The crate is pure: no I/O, clock, randomness, threads or model.
Every function is deterministic and total: it returns a typed `DecisionError` rather than panicking, and every list it
returns is sorted by identifier, so the output does not depend on the order of its inputs.

Specification: `docs/v2-prototype.md` (Scope; Records; Claim identity; Verification) and `docs/v2-plan.md` (Phase 1,
`decision`). Reference only: `src/hypertrial/decisions.py` (v1, not changed).

## Rules implemented

### Status rule: Observed to Corroborated (V2-003)

From the brief's Scope row: "`observed` and `corroborated` only. A claim is corroborated only by a passing executable
check. Approval is out of scope, so nothing is `approved` and nothing blocks."

`corroborate(network, claim, changes)` moves a claim from `observed` to `corroborated` only when:

- its status is `observed`. A `proposed` claim has no result and never corroborates directly; a claim already
  `corroborated` does not move again;
- it derives at least one obligation. **A claim with zero obligations is not corroborated.** A claim with no
  obligation has no check that could pass, so nothing corroborates it;
- every obligation it derives is discharged by an accepted chain. A chain is accepted when a check discharges the
  obligation, the check is not self-judging (below), a result evidences that check, the result is not self-judging,
  the result counts as evidence (`counts_as_evidence`: the control failed and the witness reached the case), the
  result's `outcome` is `passed`, and the result is `Current` (fresh, per the `evidence` crate).

Only one accepted chain per obligation is needed, so a stale or failing sibling does not block a passing current chain.

If the claim moves, the function returns the new claim record: the same `id`, `subject`, `basis`, `statement` and
`revision`, status `corroborated`, provenance `engine` (the engine wrote the status, no model did), and therefore a new
digest. Otherwise it returns the reasons, sorted by obligation:

- `Hold::NotObserved(status)`;
- `Hold::NoObligations`;
- `Hold::Obligation { obligation, block }`, where `block` is `Unchecked` (no check discharges it) or `Unsupported`
  with one `Attempt` per check and result, each with the first reason it did not count, in the fixed order
  `CheckSelfJudged`, `NoResult`, `ResultSelfJudged`, `ControlNotFailed`, `WitnessNotReached`, `NotPassed`, `Stale`.

### No self-judging (V2-004)

From the brief's Scope row for V2-004: "An inferred claim raises no finding against the revision it was inferred from. A
stated claim, taken from docs or tests, may: that is Sources Disagree."

That row is about findings and basis, not provenance. The provenance rule below is the crate's reading of "the model
that proposed a claim does not judge it", which the brief does not spell out. It is decided here and is a single
function, `provenance::self_judging`, so it can be tightened:

- A check or result is **self-judging** when it was written by a model and the claim was written by a model, and the two
  name the same model call, or the same model and the same prompt version. Records the engine wrote are never
  self-judging.
- A self-judging check or result cannot corroborate its claim (the status rule above rejects it). Nothing else is
  blocked by this rule.

### Carry-over and claim identity

From the brief's Claim identity section: a claim carries over when its subject still resolves and its checks from the
previous revision still load and run against that subject. A carried-over claim whose check passed before and fails now
is Behavior Changed. A claim whose subject no longer resolves, or whose check no longer loads or runs, is orphaned.

`carry_over(previous, facts)` takes the previous network and plain facts from the caller:

- `revision`: the new revision, which must differ from the previous one;
- `resolving`: the subjects that still resolve in the new revision;
- `checks`: for every check of the previous network, `old_outcome` (its outcome at the previous revision) and
  `new_outcome` (its outcome at the new revision, or `None` when it no longer loads or runs). The facts must cover
  exactly the previous network's checks. A missing or unknown check is an error, not a guess.

Each previous claim is in exactly one class:

- `Carried`: subject resolves, every check runs, and no check passed before and failed now. A claim with no checks is
  carried when its subject resolves, since there is no check to fail. `Error` outcomes are not failures.
- `BehaviorChanged { checks }`: carried, and at least one check passed before and failed now.
- `Orphaned { subject_resolves, unrun_checks }`: the subject does not resolve, or a check does not run. Orphans are
  reported, never dropped and never rematched silently.

Carried and Behavior Changed claims get a `succeeds` edge (`match` `same_subject`) to the previous claim, with the
previous revision and the previous claim's digest. The edge's identifier comes from the caller, keyed by claim id,
because identifiers are the caller's to assign. The edge's provenance is `engine`.

A model may propose that an orphan matches a new claim. `judge_proposed_match` records a `succeeds` edge
(`match` `proposed`, from the new claim to the orphan) only when every old check of the orphan runs on the new subject
and its outcome there equals its old outcome, and neither is `error`. Otherwise it returns the reasons:
`NoChecks` (an orphan with no check has nothing to show identity, so it does not count), `DidNotRun`, `Inconclusive`
(an `error` outcome on either side), or `OutcomeDiffers`. The edge's provenance is the proposal's provenance.

### Findings

`Finding` has five kinds, each counted in the brief's Verification table:

- `BehaviorChanged` (from carry-over): the claim is carried over and its check passed before and fails now. An inferred
  claim can raise this, because the failure is against a later revision than the one it was inferred from.
- `Orphan` (from carry-over): every orphan is listed.
- `Gap` (from the `evidence` crate's listing): one per symbol no current trace reaches. The structural gaps (an
  obligation with no check, a check with no result, a claim with no obligation) are listed by `evidence` and are not
  findings: they are not contradictions with code or documents.
- `ProposedMissingClaim` (from the search for useless implementations): a degenerate implementation that passes every
  obligation of a claim survives, and the claim is a proposed missing claim. See below.
- `SourcesDisagree` (candidates only): two stated claims with the same subject and condition, whose guarantees differ,
  and whose cited doc or test sources name different documents. Both claims must be stated, so an inferred claim never
  raises it (V2-004). The crate proposes candidates; whether the two documents really disagree is a model judgment
  left to Phase 2.

### Search for useless implementations (V2-007)

`judge_search(network, runs)` takes, for each degenerate implementation and claim, the outcome of each of the claim's
obligation checks. An implementation **survives** a claim when it passes every obligation. Failing every obligation is
not the test: an always-reject queue rightly passes "size never exceeds capacity". A claim with no obligation is
**not judged** (every implementation would pass vacuously). Otherwise the verdict is `Fails` and lists the obligations
it did not pass. `ProposedMissingClaim` findings are made from the survivors.

Runs must cover exactly the claim's obligations, and a pair of implementation and claim may appear once.

## Left to other crates and to orchestration

- Running checks and producing `outcome`, `control_outcome` and `witness_reached`: `adapters` and `runner`.
- The degenerate implementations themselves and their runs: `orchestration` and `adapters`.
- Symbol resolution (`resolving`), the previous and new checks' outcomes, and the edge identifiers: `repository` and
  `orchestration`.
- Choosing a proposed match: a model proposes it, and `judge_proposed_match` only decides whether the proposal counts.
- Whether a finding is correct, its triage, minimisation and review (V2-013 to V2-016): later phases.
- Recheck cost and detection measures: counted by `orchestration` and the adjudication from the findings this crate
  returns.
- Writing records to disk, the revision loop and the status of the new network: `orchestration`.
