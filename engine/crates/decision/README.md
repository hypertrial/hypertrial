# hypertrial-decision

Pure decision functions for the v2 prototype: the status rule (V2-003), claim identity and carry-over, the judgement of
proposed matches for orphans, the survivors of the search for useless implementations (V2-007), the counted findings (with
the blocked checks of one break, O108), unjudged candidates and listings.

The crate does no I/O and reads no clock, randomness, thread or model. Every function is deterministic, total and returns
a typed `DecisionError` instead of panicking. Every list it returns is sorted, so its output does not depend on the order
of its inputs. Records are the contracts crate's types and are not redefined here. The evidence view comes from
`hypertrial-evidence`.

## What the caller supplies

Nothing the caller supplies is an outcome. The crate derives every verdict from result records it reads.

- **Networks.** A previous network and a new network, each at one revision. Changes between them are computed here by
  `hypertrial_evidence::RecordChanges`, not supplied.
- **Symbol changes.** `SymbolChanges` with `Same`, `Changed` or `Unknown` per symbol. A symbol not listed is `Unknown`, and
  `Unknown` is treated as changed. So a caller must list every symbol that a claim's subject or a result reaches, as `Same`
  or `Changed`, or every such claim reads as stale. The revisions each function takes are fixed, and a mismatch is refused:
  - `carry_over(previous, current, symbols, facts)`: `symbols` goes from the revision of `previous` to that of `current`.
  - `corroborate_all(previous, recorded, current, symbols, facts)`: `symbols` goes from the revision of `recorded` to that of
    `current`, since freshness is judged from it. Its identity reads no symbol change values.
  - `corroborate_built(recorded, current, resolving, has_base)`: takes no symbol changes. Nothing changed in a fresh build, so
    every symbol the two networks name is `Same`, derived here. `has_base` says whether the revision has a base (O93). A build
    passes `false`; `check` passes `true` when its network has a base at another revision.
- **Runs.** New runs as `CheckResult` records at the new revision, keyed by check identifier. A run that is at another
  revision, or names a record that is not a check of the previous network (`UnknownCheck`), is refused.
- **Resolution.** The symbols that resolve at the new revision (`RevisionFacts::resolving`). This is a fact about the code,
  not an outcome.
- **Revision pair.** `RevisionFacts::new(from, to, resolving, runs)` names the revisions it is about. `carry_over` and
  `corroborate_all` refuse facts whose `from` is not the previous network's revision or whose `to` is not the new network's
  (`RevisionPair`).
- **Proposals.** A model's proposed match: an edge identifier, a new claim, an orphan, and runs of the orphan's checks on the
  new subject. The `succeeds` edge record itself is written by the caller.

## Verdicts

A check's **old verdict** comes from the previous network's results: `Passed` when every counting result passed,
`Failed` when every counting result failed, `Inconclusive` otherwise (including when no result counts). A check's **new
verdict** comes from the supplied run: `NotRun` when there is none, `Errored` when its outcome is `error`, `Inconclusive`
when it does not count (V2-010), otherwise `Passed` or `Failed`.

A run counts only when its control failed and its witness reached the case, as `CheckResult::counts_as_evidence` says.
Counting decides the search and judged proposals. Behavior Changed does not ask it (O93): a run that failed is `Failed`
whether or not it counts, and a run that passed and does not count is `Inconclusive`. The status hold asks it only at a
revision with no base (a build, or a check over one). At a revision with a base, a failed result holds whether or not it counts (O93). A passed
run that does not count corroborates nothing.

## Status rule (V2-003)

Two entry points apply one rule. Each takes the revisions it is about, and refuses inputs that do not match them:

| Function | Networks | Facts | Refused when |
| --- | --- | --- | --- |
| `corroborate_built(recorded, current, resolving, has_base)` | a fresh build (`has_base` false) or a `check` of a revision (`has_base` true when it has a base): `recorded` and `current` are at one revision | none, no carry-over | `recorded` is at another revision (`NotOneRevision`) |
| `corroborate_all(previous, recorded, current, symbols, facts)` | a change: `previous` is at `facts.from`, `current` at `facts.to`, and `recorded` holds the claims and results judged (normally `current`) | `RevisionFacts` | `previous` is at `current`'s revision (`SameRevision`), or the facts name other revisions (`RevisionPair`) |

A claim is **corroborated** at the judged revision only when all of these hold. Otherwise it is held, and every hold is listed:

1. Every obligation it derives has an accepted chain there: a check discharges the obligation, a result evidences the check,
   the result counts as evidence, its outcome is `passed`, and it is current (freshness `Current`). Holds: `Obligation`, or
   `NoObligations`. A check with no result is an attempt with `NoResult`.
2. No check that discharges one of its obligations has failed there, by a run in the facts (failed whether or not it counts,
   O93) or a current failed result. A result must count, except at a revision with a base, where a failed result holds
   whether or not it counts (O93); a build, and a check over one, has no base. Hold: `CheckFailed`. A passing chain through another check does not outweigh it. **Decided by the build,
   for the owner.** The brief's V2-003 row (`docs/v2-prototype.md`, line 37) says a claim is corroborated only by a passing
   executable check, and the Claim identity section (line 97) says a carried-over claim whose check passed before and fails
   now is Behavior Changed. It does not say what a claim with one failing and one passing check is.
3. Its subject resolves at the judged revision. Hold: `SubjectUnresolved`, or `SubjectAmbiguous` when the index reports `DynamicModule` (a star import or `__getattr__` may bind it) or `TooManyHops` (its re-export chain is too long or cyclic). Other index ambiguities (a name bound in branches, a rebound name, a module named by two files) stay `SubjectUnresolved`: a known limit of decision 10. A claim of the previous network whose subject does
   not resolve is an orphan instead. **Decided by the build, for the owner** for a claim that is new in the change, a claim
   in a fresh build, and a carried claim whose subject was renamed, since the brief does not say whether such a claim may
   be corroborated.

Outcomes:

- `Moved`: corroborated at the judged revision. An `observed` claim moves to it. A `corroborated` claim that still qualifies
  is returned here too.
- `Stays`: an `observed` claim held back, with its holds. A `proposed` claim is returned as `Stays(NotObserved(proposed))`
  and never moves.
- `Lapsed`: a `corroborated` claim that no longer qualifies. Written `observed`, with its holds. A claim is judged again at
  each revision and is not kept. Freshness is derived from the revision of each result (`docs/v2-prototype.md`, the Records
  section, line 83), and a result at another revision is stale. A result is also stale when its check, its obligation, or
  the edges joining them changed (the staleness bullet, line 89). **Decided by the build, for the owner:** the evidence crate also
  makes a result stale when the claim's subject, or a symbol the result reaches, is changed or unknown for the judged pair
  (`ChangedSymbol`). The brief's staleness bullet does not name symbols. So a corroborated claim lapses when its subject or a
  reached symbol is changed or unknown, and the same holds through a `depends_on` edge: a claim whose own symbols are
  `Same` still lapses when a claim it depends on has a changed or unknown subject. It moves only when every such symbol
  is `Same`, its subject resolves, and its checks pass. A `corroborated` claim with no
  obligation lapses too.
- `Orphaned`: a claim of the previous network that `carry_over` orphans under the same `previous` and `facts`. It is never
  corroborated, and its chains are not judged. The reasons are sorted. Written `observed` when it was `corroborated`, and
  otherwise with its status unchanged, so a `proposed` orphan stays `proposed`. **Decided by the build, for the owner:** the
  brief's V2-003 vocabulary is `observed` and `corroborated` only, and an orphan's identity does not hold at the new
  revision, so it cannot stay `corroborated`. The brief does not say which status an orphan takes, so `observed` is the
  conservative reading. The status is otherwise kept, so a `proposed` orphan stays `proposed`. The brief gives `proposed` to a
  model's survivors (V2-007) and to a model's proposed match.

Revisions of returned claims. `Moved`, `Lapsed` and `Orphaned` claims carry the judged revision (the revision of `current`).
In a change where `recorded` is the new network that is already the case. A claim held over from a previous-revision
`recorded` is written at the judged revision, so it can be put into the new network. This is tested: the returned claims
validate in a network at `current`.

Other rules:

- A claim absent from `current` gets no outcome. `carry_over` still lists it (`Orphaned` if an orphan reason holds, otherwise
  `Removed`).
- `recorded` holds the results judged. A run in the facts must agree with the result `recorded` holds for its check at the
  judged revision (same outcome, control outcome and witness), or the call is refused (`RunDisagrees`). `carry_over` refuses
  the same disagreement against `current`, the new network. A run with no such result is not compared.
- The rule does not gate on provenance. A model may write its own claim and checks and still corroborate. The brief's V2-004 gate
  is by basis, not by who wrote the record, and second-model independence is V2-006, which is out of scope.
- A corroborated record keeps the claim's provenance, and only its revision and status change. The content is still what the
  model wrote, so the claim's results stay current (`RecordChanges` ignores status but not provenance).

## Claim identity (brief, Claim identity)

`carry_over(previous, current, symbols, facts)` judges every claim of the previous network:

- **Carried**: the subject resolves, every check ran with a counting or non-counting result, and a claim with the same
  identifier is in the new network.
- **BehaviorChanged**: carried, and a check that passed before fails now. A run fails now when its outcome is `failed`,
  counting or not (O93).
- **Orphaned**: the subject does not resolve, or a check has no run, or a check's run ended in an error. The reasons are
  listed, the error is kept with the orphan, and a check that changed is still listed on the orphan
  (`behavior_changed`), also when another check of the claim does not run. Such a claim is `Orphaned`, not `BehaviorChanged`.
- **Removed**: absent from the new network with no orphan reason. Listed, not dropped.

A run that passed and does not count is `Inconclusive`: it raises no change. A failed run raises a change whether or not it
counts (O93). No run that does not count orphans the claim.

The orphan reasons are computed by one function (`judge_identity`), which `carry_over` and `corroborate_all` both call with
the same previous network and facts. For every claim present in the new network, the two functions give the same orphanhood
and the same reasons. Holds are separate from orphanhood: identity reads the previous subject, while the status rule holds a
claim on the subject of the record it judges. So a claim re-subjected to a symbol that does not resolve is carried over and
held `SubjectUnresolved`, not orphaned. A claim absent from the new network is reported by `carry_over` only. `carry_over` also refuses a run
that disagrees with the result the new network records for its check (`RunDisagrees`).

`judge_proposals(current, report, proposals)` judges proposed matches over the whole set:

- A proposal counts when every check of the orphan has an old verdict of pass or fail, and a counting new run gives the same
  verdict.
- A new claim already carried over is refused (`TakenByCarryOver`).
- Two proposals with the same edge identifier are both refused (`DuplicateEdge`), since the edge could be recorded only once.
- A new claim or orphan named by two proposals refuses both, with `Collision` naming the other party. The result does not
  depend on proposal order.
- An orphan with no checks is refused (`NoChecks`). An orphan that is not an orphan of the report is an error.

## Search for useless implementations (V2-007)

`judge_search(current, runs)` judges each implementation against each claim, through the claim's obligation checks:

- `Fails`: a counting obligation check failed.
- `Survives`: every obligation check has a counting run and passes.
- `Inconclusive`: an obligation check has no counting run, or an obligation the claim derives has no check at all (listed
  in `unchecked`), and none fails. A claim with an unchecked obligation never survives, even when its other checks pass.
- `NoObligation`: the claim derives no obligation.

**Zero-obligation claims constrain nothing (D5).** A claim with no obligation cannot make an implementation fail, so it is
never judged `Survives` or `Fails`. It is listed as a structural gap (`Gap::ClaimWithoutObligation`). Survival is judged
over the obligations that exist: an implementation survives when it passes every counting obligation check.

## Succeeds edges (brief, Claim identity)

`succeeds_edges(previous, report)` builds the `succeeds` record for every carried claim (`Carried` or `BehaviorChanged`):
identifier `succeeds-{claim}`, the new revision, provenance `engine`, `to` and `from` the claim, `to_revision` the previous
revision, `to_digest` the digest of the claim's record in the previous network, and match `same_subject`. Adding them to the
new network gives a network that validates.

`check_succeeds(current, previous, report)` checks a new network against the carry-over. It returns:

- `verified`: the carried claims with exactly one `succeeds` edge, and all four fields correct.
- `discrepancies` (sorted): `Missing` (a carried claim with no edge), `Duplicate` (more than one), `Mismatch` (a field
  wrong: `To`, `ToRevision`, `ToDigest` or `Match`), and `UnexpectedSameSubject` (a `same_subject` edge from a claim that did
  not carry over). Proposed edges are not checked.

## Findings, candidates and listings

| Output | Type | Counted in a bar? |
| --- | --- | --- |
| Behavior Changed | `Finding::BehaviorChanged` from `carry_findings(previous, report)` or `blocked_findings`, each direct changed check with its obligation (`ChangedCheck`) | Yes, as a finding |
| Step Changed | `Finding::StepChanged` from `blocked_findings`, one for each cause of the blocked checks of claims that pass the gate (O108) | Yes, as a finding |
| Unchecked claim | `Blocked::unchecked`, each claim with the cause of its blocked checks (O108) | No: a listing |
| Proposed missing claim (survivor) | `Finding::ProposedMissingClaim` from `survivor_findings` | Yes, as a finding |
| Sources Disagree | `Candidate::SourcesDisagree` from `source_candidates` | No: a candidate is unjudged |
| Orphans | `CarryoverReport::orphans()` | No: a listing |
| Evidence gaps | `hypertrial_evidence::Evidence::gaps` | No: a listing |

**The obligation of a changed check (O89).** `carry_findings` names, for each changed check of a claim, the obligation it stands
for: the claim's obligation with the lowest identifier that the check discharges, read in `previous`. Orchestration copies
the sentences of the claim and of those obligations, and decides nothing. A changed check that discharges no obligation of
its claim in `previous` is `DecisionError::ChangedCheckWithoutObligation`. `carry_over` lists a check as changed only when it
discharges one of the claim's obligations, so that error means `previous` is not the network the report was carried from.

**The V2-004 gate.** An inferred claim raises no finding against the revision it was inferred from. A stated claim, taken from docs or tests, may: the gate does not suppress its Behavior Changed or proposed-missing-claim finding. (The brief's V2-004 calls a disagreement between stated sources Sources Disagree; this crate lists those only as the unjudged candidates below, never as a finding.) The gate is applied to both findings. `inferred_from` is the `to_revision` of the claim's `succeeds`
edge if it has one, otherwise the claim's own revision. A finding is raised when the claim is stated or `inferred_from`
differs from the revision judged.

**One break, reported as one (O108).** A changed check whose first mismatch comes before its claim's subject is reached
did not test the claim. `blocked_findings(previous, report, trails)` takes the trail of each changed check, which
orchestration reads from the harness logs; a check with no trail is direct. A check is blocked for a claim by rule A
(the base first enters the subject after the position of the break, and the changed run has not entered it by then) or
by rule B (a step that only had to end raises, with no observation, before the last step). Rule A has one case within a
step: the base enters the subject at the break itself. That holds only when the subject is a property, the step's
observation reads it, the step is a call and not an assignment, the call does not name the subject, no observation of
the step mismatched, and the change is a raise where a return was expected or another exception than the expected one. A
missing call, an assignment, a class, a constructor, a reading, a value and a cached property stay direct (O108). A
blocked check gives the claim no `behavior_changed`. Each cause (operation, change and exception) of a blocked pair of a
claim that passes the gate gives one `step_changed`, naming the claims of its group, and each such claim is listed in
`unchecked` with the cause. A claim the gate holds back is listed nowhere. `carry_findings` is `blocked_findings` with
no trails, so every check is direct.

**Sources Disagree candidates.** Two stated claims on the same subject that cite a document or test source each, where one
source differs from the other. The condition text is not compared. A candidate is a pair to read, not a contradiction, and
it is not counted.

## Verification bars (brief, Verification)

| Bar | Computed by |
| --- | --- |
| Records: every record validates; sentences regenerate | Owned by the contracts crate (`Record::from_value`, `Network::new`). This crate does not re-verify it |
| Controls: no check accepted without a failing control and a witness | Owned by the contracts crate (`CheckResult::counts_as_evidence`). This crate never counts a run that lacks them; it reports it as inconclusive |
| Identity: no-op carries 100% | `SuccessCheck::verified` over `claims()` carried. `CarryoverReport::carried_count()` counts the report's own verdicts only |
| Identity: pooled 90%, every orphan listed | `SuccessCheck::verified`; `orphans()` |
| Detection | Not computed here. A seeded defect is reported as a `BehaviorChanged` or `ProposedMissingClaim` finding, and the harness counts it |
| Recheck cost | Not computed here |
| False findings | Count of `Finding` values from `blocked_findings` (or `carry_findings`) and `survivor_findings` on the healthy and sound changes; a `StepChanged` counts as one finding. Candidates and listings, including `Unchecked`, are excluded |
| Gaps: survivor reported as proposed missing claim | `Finding::ProposedMissingClaim` from `survivor_findings` |
| Gaps: each degenerate implementation per claim | `SearchOutcome` per implementation and claim |
| Sources Disagree: a finding naming both documents | Not met as written: the bar asks for a finding, but a candidate is not a finding. See the open questions |

## Open questions and what the brief does not determine

- **Gaps bar against D5.** On the 1.1.0 empty-requirement case, if the degenerate survivor is a claim with no obligation,
  D5 means it cannot be judged `Survives`, so no proposed missing claim is raised and the bar is unreachable. The brief's
  precondition says to replace the bar in that case. This is reported, not bent.
- **Sources Disagree bar.** The bar requires a finding. Under this crate, a document-against-document disagreement is a
  candidate, not a finding. Either the bar counts candidates, or the owner decides the kind.
- **Carry-over and symbol changes.** Carry-over checks that the two symbol changes name the two revisions, and does not
  read the change values. The brief's carry rule is resolution and runs, so a changed subject is judged by its runs.
- **Succeeds edges.** Whether a carried claim has a correct `succeeds` edge is checked by `check_succeeds`. The brief does not
  say whether the identity bar counts claims that carry in the report or claims that carry with a verified edge. This crate
  makes the bar use `SuccessCheck::verified`, which is the stricter reading.
- **`inferred_from`.** The brief says an inferred claim raises no finding "against the revision it was inferred from". This
  crate takes that revision from the `succeeds` edge of a carried claim, and otherwise from the claim's own revision.
- **Proposals and edges.** A counted proposal becomes a `succeeds` record with `match` `proposed` only if the caller writes
  it; this crate returns `Counts` and does not build that record.
- **Corroborated orphan.** The rule above (orphan written `observed`) is decided by the build, for the owner. The brief does
  not say which status an orphan takes.
- **Corroborated claims that lapse.** A claim that was `corroborated` and no longer qualifies is written `observed`, as
  above. The brief's V2-003 wording supports this reading, but it does not say what the owner wants recorded for a lapse.
  Decided by the build, for the owner.
- **Run for a check the new network dropped.** `carry_over` judges a check the new network no longer has by its supplied run,
  and a passing run keeps the claim carried. Whether such a run should count is open.
- **Identity uses the previous subject.** `carry_over` reads a claim's subject from the previous network, and the status rule
  holds on the subject of the record it judges. A re-subjected claim can therefore be carried and held. Open: whether a
  carried claim may change its subject.
- **Behavior Changed on an orphan.** `carry_findings` raises a finding for any claim with a changed check, which includes
  an orphan whose changed check is still listed (`behavior_changed`), as the Claim identity section above says. The brief
  defines Behavior Changed for a carried-over claim. Kept as documented; for the owner.
- **Build decisions for the owner, not in the brief.** (i) A claim already `corroborated` is judged again on both paths. It
  stays corroborated only with a passing, current chain and no failed check. Otherwise it lapses to `observed`, including when
  no result exists at all. On the change path an orphan reason takes precedence over a lapse: a corroborated claim that
  `carry_over` orphans, for any orphan reason, is returned as `Orphaned`, not `Lapsed`. (ii) On the change path, a check with no run gives an orphan with reason `NotRun`, not a lapse.
  (iii) At a revision with no base (a build, or a check over one), a failing result that does not count (its control passed, or its witness was not
  reached) creates no `CheckFailed` hold, so a claim can still corroborate on another check's counting chain. At a revision with a
  base it does create one (O93). When it is the claim's only result, the obligation stays
  unsatisfied and is listed as an obligation hold.

## Declared support across revisions

`compare_preservation` compares supplied `ClaimPair` values against both validated networks and returns one `PreservationReport` per pair. Each report has sorted `PreservationHold` reasons for an unverified successor, changed claim, changed support edge or changed support record. The traversal includes all transitive claim dependencies, assumptions, citations, obligations and their checks. Existing record identifiers match the support. A changed claim identifier is held for separate identity review.

This is a conservative comparison. An empty hold list says only that the declared records were unchanged. It neither approves a claim nor establishes complete provenance, current evidence, preservation of meaning, or owner consent. Changed support also does not establish weakening. The caller must check evidence and perform personal authorization independently. See `docs/v2-adequacy.md`.
