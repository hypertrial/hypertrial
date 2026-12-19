# hypertrial-decision

Pure decision functions for the v2 prototype: the status rule (V2-003), claim identity and carry-over, the judgement of
proposed matches for orphans, the survivors of the search for useless implementations (V2-007), and the counted findings,
unjudged candidates and listings.

The crate does no I/O and reads no clock, randomness, thread or model. Every function is deterministic, total and returns
a typed `DecisionError` instead of panicking. Every list it returns is sorted, so its output does not depend on the order
of its inputs. Records are the contracts crate's types and are not redefined here. The evidence view comes from
`hypertrial-evidence`.

## What the caller supplies

Nothing the caller supplies is an outcome. The crate derives every verdict from result records it reads.

- **Networks.** A previous network and a new network, each at one revision. Changes between them are computed here by
  `hypertrial_evidence::RecordChanges`, not supplied.
- **Symbol changes.** `SymbolChanges` for the two revisions, with `Same`, `Changed` or `Unknown` per symbol. A symbol not
  listed is `Unknown`, and `Unknown` is treated as changed. Symbol changes that do not name the two revisions are refused.
- **Runs.** New runs as `CheckResult` records at the new revision, keyed by check identifier. A run that is at another
  revision, or names a record that is not a check, is refused.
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

## Status rule (V2-003)

`corroborate_all(previous, recorded, current, symbols, facts)` judges a claim as corroborated at the judged revision only
when every obligation it derives has an accepted chain there. A chain is accepted when a check discharges the obligation, a
result evidences the check, the result counts as evidence, its outcome is `passed` and it is current. Each rejected attempt
is listed with its reason.

- `previous` is the network the change starts from. Its claims are the ones judged for identity, exactly as `carry_over`
  judges them with the same `facts`. `recorded` is the network whose claims and results are judged, and `current` is the
  network at the judged revision, against which freshness is judged. `recorded` and `current` may be the same network.
- A run in `facts` must agree with the result `recorded` holds for the same check at the judged revision (same outcome,
  control outcome and witness). A disagreement is refused (`RunDisagrees`), since the inputs are inconsistent. A run with no
  such result is not compared.
- An orphan never moves. A claim of `previous` that `carry_over` orphans under the same `previous` and `facts` is returned as
  `Corroboration::Orphaned` with its sorted reasons, before any chain is read. The claim is written with status `observed`
  when it was `corroborated`, and otherwise keeps its status. Decided by the build, for the owner: the brief's V2-003
  vocabulary is `observed` and `corroborated` only, and an orphan has no passing check at the new subject, so it cannot stay
  `corroborated`. The brief does not say which status an orphan takes, so `observed` is the conservative reading. `proposed`
  is not used, since the brief gives it to a model's survivors (V2-007) and to a model's proposed match, not to orphans.
- A claim that was `corroborated` is judged again at each revision, not kept. If every obligation still has an accepted chain
  it is returned as `Moved`, with status `corroborated`. Otherwise it is returned as `Lapsed`, written `observed`, with its
  holds. The reasons follow the brief. V2-003 says a claim is corroborated only by a passing executable check
  (`docs/v2-prototype.md`, the V2-003 row). Freshness is derived from the revision of the result (the Records section, which
  says freshness is "derived for every result from its `revision`"), and the staleness bullet says a result whose
  dependencies changed is stale. So a result at another revision is stale, and a failing check is not a passing one. A
  corroborated claim with a check that fails, or whose result is stale, lapses.
- A `proposed` claim never moves; a claim that derives no obligation has nothing to corroborate and stays. A corroborated
  claim that derives no obligation lapses.
- The rule reads no provenance. A model may write its own claim and checks and still corroborate. The brief's V2-004 gate
  is by basis, not by who wrote the record, and second-model independence is V2-006, which is out of scope.
- The corroborated record keeps the claim's provenance, and only its status moves. The content is still what the model
  wrote, so the claim's results stay current (`RecordChanges` ignores status but not provenance).
- `carry_over` and `corroborate_all` take their orphans from one function (`judge_identity`), called with the same
  `previous`, the same new network and the same `facts`. For those inputs they list the same orphans and the same reasons.

## Claim identity (brief, Claim identity)

`carry_over(previous, current, symbols, facts)` judges every claim of the previous network:

- **Carried**: the subject resolves, every check ran with a counting or non-counting result, and a claim with the same
  identifier is in the new network.
- **BehaviorChanged**: carried, and a check that passed before fails now.
- **Orphaned**: the subject does not resolve, or a check has no run, or a check's run ended in an error. The reasons are
  listed, the error is kept with the orphan, and a check that changed is still listed on the orphan
  (`behavior_changed`). A changed check is still raised as BehaviorChanged when another check of the claim does not run.
- **Removed**: absent from the new network with no orphan reason. Listed, not dropped.

A run that does not count is `Inconclusive`. It cannot raise a change and it does not orphan the claim.

The orphan reasons are computed by one function, which `carry_over` and the status rule both call. For the same facts the
orphans of the carry-over are exactly the claims the status rule lists as `Orphaned`.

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
| Behavior Changed | `Finding::BehaviorChanged` from `carry_findings` | Yes, as a finding |
| Proposed missing claim (survivor) | `Finding::ProposedMissingClaim` from `survivor_findings` | Yes, as a finding |
| Sources Disagree | `Candidate::SourcesDisagree` from `source_candidates` | No: a candidate is unjudged |
| Orphans | `CarryoverReport::orphans()` | No: a listing |
| Evidence gaps | `hypertrial_evidence::Evidence::gaps` | No: a listing |

**The V2-004 gate.** An inferred claim raises no finding against the revision it was inferred from. A stated claim, taken from docs or tests, may: that is Sources Disagree. The gate is applied to both findings. `inferred_from` is the revision of the claim's `succeeds`
edge if it has one, otherwise the claim's own revision. A finding is raised when the claim is stated or `inferred_from`
differs from the revision judged.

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
| False findings | Count of `Finding` values from `carry_findings` and `survivor_findings` on the healthy and sound changes. Candidates and listings are excluded |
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
- **Corroborated claims that lapse.** A claim that was `corroborated` and no longer has an accepted chain is written
  `observed`, as above. The brief's V2-003 wording supports this reading, but it does not say what the owner wants recorded
  for a lapse. Decided by the build, for the owner.
- **Behavior Changed on an orphan.** `carry_findings` raises a finding for any claim with a changed check, which includes
  an orphan whose changed check is still listed (`behavior_changed`), as the Claim identity section above says. The brief
  defines Behavior Changed for a carried-over claim. Kept as documented; for the owner.
