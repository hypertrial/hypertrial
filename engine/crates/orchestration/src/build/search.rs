//! Stage S7: the search for useless implementations (V2-007). No model is called. For each subject of a corroborated claim,
//! each of the five fixed kinds is applied as a stub, and the body of every check of that subject that counts as a pass at
//! revision 1 runs under it. A stubbed run reports only what the stub saw (`StubOutcome`). Its verdict against a claim is
//! made here, from that outcome and the check's normal result (open decision O1), and the survivors that the V2-004 gate
//! raises are listed for stage S8.
//!
//! A check whose normal result is not a counting pass is not searched, so a claim with such a check is inconclusive. Each
//! stub run is indexed as it completes. A resumed search restores an indexed run as the index recorded it, and refuses a
//! line whose outcome it does not know. A stub outcome has no stored record to re-derive from, so the index is trusted for
//! it (see the resume trust boundary in `docs/v2-orchestration.md`).

use super::inventory::Inventory;
use super::state::{InconclusiveReason, SearchEntry, StageOut, State, Survivor};
use super::{BuildError, Halt, Run, Step};
use crate::ports::{CheckRunError, Stub, StubKind, StubOutcome};
use crate::validate::contract::Unsearchable;
use hypertrial_contracts::{
    Check, CheckResult, ClaimStatus, Network, Record, RecordId, RunOutcome, Symbol,
};
use hypertrial_decision::{Finding, SearchOutcome, SearchVerdict, survivor_findings};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The stage's name, as the index and the report name it.
pub(crate) const STAGE: &str = "search";

/// The search's cost in stub runs, as the report states it. A stub run is a harness run, and it costs no model spend.
pub(crate) const FORMULA: &str = "stub runs = 5 kinds x the checks of each subject whose normal result counts as a pass at revision 1; model calls = 0";

/// What one stub run ended with. A run that did not run ends in an error, which is kept with its reason.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ended {
    Survives,
    Killed,
    NotReached,
    NotApplicable(String),
    Error(String),
}

impl Ended {
    fn of(outcome: Result<StubOutcome, CheckRunError>) -> Self {
        match outcome {
            Ok(StubOutcome::Survives) => Self::Survives,
            Ok(StubOutcome::Killed) => Self::Killed,
            Ok(StubOutcome::NotReached) => Self::NotReached,
            Ok(StubOutcome::NotApplicable { reason }) => Self::NotApplicable(reason),
            Err(error) => Self::Error(error.reason),
        }
    }

    /// The outcome's name, as the index and the search object hold it.
    fn name(&self) -> &'static str {
        match self {
            Self::Survives => "survives",
            Self::Killed => "killed",
            Self::NotReached => "not_reached",
            Self::NotApplicable(_) => "not_applicable",
            Self::Error(_) => "error",
        }
    }

    /// The reason the outcome carries, when it carries one.
    fn reason(&self) -> Option<&str> {
        match self {
            Self::NotApplicable(reason) | Self::Error(reason) => Some(reason),
            _ => None,
        }
    }

    /// The outcome an index line names, or `None` when the name is not one this build knows, or when a reason is missing.
    fn from_parts(name: &str, reason: Option<String>) -> Option<Self> {
        match (name, reason) {
            ("survives", None) => Some(Self::Survives),
            ("killed", None) => Some(Self::Killed),
            ("not_reached", None) => Some(Self::NotReached),
            ("not_applicable", Some(reason)) => Some(Self::NotApplicable(reason)),
            ("error", Some(reason)) => Some(Self::Error(reason)),
            _ => None,
        }
    }

    /// The entry the index and the search object keep for the run `key`.
    fn entry(&self, key: &str) -> Value {
        json!({"key": key, "outcome": self.name(), "reason": self.reason()})
    }
}

/// The facts the search reads from the state: the subjects, the claims about each, the obligations each claim derives,
/// the checks that discharge each obligation, and which checks count as a pass at revision 1.
struct Facts {
    corroborated: BTreeSet<Symbol>,
    claims_of: BTreeMap<Symbol, Vec<RecordId>>,
    derives: BTreeMap<RecordId, BTreeSet<RecordId>>,
    discharges: BTreeMap<RecordId, BTreeSet<RecordId>>,
    checks: BTreeMap<RecordId, Check>,
    passing: BTreeSet<RecordId>,
    /// The obligations no check can call directly under the strict subject rule, or whose check the stub search cannot stub
    /// (O75).
    unsearchable: BTreeMap<RecordId, Unsearchable>,
}

impl Facts {
    fn of(state: &State) -> Self {
        let mut corroborated = BTreeSet::new();
        let mut claims_of: BTreeMap<Symbol, Vec<RecordId>> = BTreeMap::new();
        let mut derives: BTreeMap<RecordId, BTreeSet<RecordId>> = BTreeMap::new();
        let mut discharges: BTreeMap<RecordId, BTreeSet<RecordId>> = BTreeMap::new();
        let mut checks = BTreeMap::new();
        let mut results: BTreeMap<&RecordId, &CheckResult> = BTreeMap::new();
        let mut normal: BTreeMap<RecordId, &CheckResult> = BTreeMap::new();
        for record in state.records.values() {
            match record {
                Record::Claim(claim) => {
                    if claim.status() == ClaimStatus::Corroborated {
                        corroborated.insert(claim.subject().clone());
                    }
                    claims_of
                        .entry(claim.subject().clone())
                        .or_default()
                        .push(claim.common.id.clone());
                }
                Record::Derives(edge) => {
                    derives
                        .entry(edge.from.id().clone())
                        .or_default()
                        .insert(edge.to.id().clone());
                }
                Record::Discharges(edge) => {
                    discharges
                        .entry(edge.to.id().clone())
                        .or_default()
                        .insert(edge.from.id().clone());
                }
                Record::Check(check) => {
                    checks.insert(check.common.id.clone(), check.clone());
                }
                Record::Result(result) => {
                    results.insert(&result.common.id, result);
                }
                _ => {}
            }
        }
        for record in state.records.values() {
            if let Record::Evidences(edge) = record
                && let Some(result) = results.get(edge.from.id())
            {
                normal.insert(edge.to.id().clone(), result);
            }
        }
        let passing = normal
            .into_iter()
            .filter(|(_, result)| {
                result.outcome == RunOutcome::Passed && result.counts_as_evidence()
            })
            .map(|(check, _)| check)
            .collect();
        Self {
            corroborated,
            claims_of,
            derives,
            discharges,
            checks,
            passing,
            unsearchable: state.unsearchable.clone(),
        }
    }

    /// Whether every obligation of a claim is skipped (O75: no check can call its subject directly under the strict subject
    /// rule) or is an `__init__` the stub search cannot stub (Init). The claim is then inconclusive, `cannot_be_searched`,
    /// whatever its checks say.
    fn cannot_be_searched(&self, claim: &RecordId) -> bool {
        self.derives.get(claim).is_some_and(|obligations| {
            !obligations.is_empty()
                && obligations
                    .iter()
                    .all(|obligation| self.unsearchable.contains_key(obligation))
        })
    }

    /// The checks that discharge an obligation a claim derives, sorted.
    fn checks_of_claim(&self, claim: &RecordId) -> BTreeSet<RecordId> {
        self.derives
            .get(claim)
            .into_iter()
            .flatten()
            .flat_map(|obligation| self.discharges.get(obligation).into_iter().flatten())
            .cloned()
            .collect()
    }

    /// The checks of a subject that are searched: those that count as a pass at revision 1 and discharge an obligation of
    /// a claim about the subject. Sorted.
    fn searched(&self, subject: &Symbol) -> Vec<Check> {
        self.claims_of
            .get(subject)
            .into_iter()
            .flatten()
            .flat_map(|claim| self.checks_of_claim(claim))
            .filter(|check| self.passing.contains(check))
            .collect::<BTreeSet<_>>()
            .iter()
            .filter_map(|check| self.checks.get(check).cloned())
            .collect()
    }

    /// The verdict of one implementation against one claim, given the stub outcome of each searched check. A check with no
    /// outcome, or an outcome other than `Survives`, makes the claim inconclusive. An obligation with no check does too.
    fn judge(
        &self,
        implementation: &str,
        claim: &RecordId,
        ended: &BTreeMap<RecordId, Ended>,
    ) -> SearchOutcome {
        let obligations = self.derives.get(claim).cloned().unwrap_or_default();
        let unchecked: Vec<RecordId> = obligations
            .iter()
            .filter(|obligation| {
                self.discharges
                    .get(*obligation)
                    .is_none_or(BTreeSet::is_empty)
            })
            .cloned()
            .collect();
        let (verdict, failing) = if obligations.is_empty() {
            (SearchVerdict::NoObligation, Vec::new())
        } else {
            let mut failing = Vec::new();
            let mut inconclusive = !unchecked.is_empty() || self.cannot_be_searched(claim);
            for check in self.checks_of_claim(claim) {
                match ended.get(&check) {
                    Some(Ended::Killed) => failing.push(check),
                    Some(Ended::Survives) => {}
                    _ => inconclusive = true,
                }
            }
            let verdict = if !failing.is_empty() {
                SearchVerdict::Fails
            } else if inconclusive {
                SearchVerdict::Inconclusive
            } else {
                SearchVerdict::Survives
            };
            (verdict, failing)
        };
        SearchOutcome {
            implementation: implementation.to_owned(),
            claim: claim.clone(),
            verdict,
            failing,
            unchecked,
        }
    }
}

impl Facts {
    /// Why a claim's verdict is inconclusive, sorted, given the stub outcomes of its subject. `searched` is whether the
    /// subject has a corroborated claim, so its passing checks were run. A verdict that is not inconclusive has none.
    fn reasons(
        &self,
        claim: &RecordId,
        ended: &BTreeMap<RecordId, Ended>,
        searched: bool,
    ) -> Vec<InconclusiveReason> {
        if self.cannot_be_searched(claim) {
            return vec![InconclusiveReason::CannotBeSearched];
        }
        let mut reasons = BTreeSet::new();
        let obligations = self.derives.get(claim).cloned().unwrap_or_default();
        if obligations.iter().any(|obligation| {
            self.discharges
                .get(obligation)
                .is_none_or(BTreeSet::is_empty)
        }) {
            reasons.insert(InconclusiveReason::NoCheck);
        }
        for check in self.checks_of_claim(claim) {
            let reason = if !self.passing.contains(&check) {
                InconclusiveReason::NormalNotCounting
            } else if !searched {
                InconclusiveReason::NotSearched
            } else {
                match ended.get(&check) {
                    Some(Ended::Killed | Ended::Survives) => continue,
                    Some(Ended::NotReached) => InconclusiveReason::NotReached,
                    Some(Ended::NotApplicable(_)) => InconclusiveReason::NotApplicable,
                    Some(Ended::Error(_)) => InconclusiveReason::RunnerError,
                    None => InconclusiveReason::NotSearched,
                }
            };
            reasons.insert(reason);
        }
        reasons.into_iter().collect()
    }
}

/// The stub runs the search makes when it runs: each kind, on each subject, against each searched check of that subject.
pub(crate) fn planned_runs(state: &State) -> u64 {
    let facts = Facts::of(state);
    let checks: usize = facts
        .corroborated
        .iter()
        .map(|subject| facts.searched(subject).len())
        .sum();
    let checks = u64::try_from(checks).unwrap_or(u64::MAX);
    checks.saturating_mul(u64::try_from(StubKind::ALL.len()).unwrap_or(u64::MAX))
}

/// Runs the search, and returns its verdicts, its survivors and the object that holds every stub run. Every subject of a
/// claim takes the five kinds, so each claim has a verdict per implementation. Stub runs happen only for a subject with a
/// corroborated claim, against its searched checks; a claim of any other subject is inconclusive, and says why.
pub(crate) fn run(run: &mut Run<'_>, inventory: &Inventory, state: &State) -> Step<StageOut> {
    let facts = Facts::of(state);
    let mut judged: Vec<(SearchOutcome, Vec<InconclusiveReason>)> = Vec::new();
    let mut trail: Vec<Value> = Vec::new();
    for subject in facts.claims_of.keys() {
        let searched = facts.corroborated.contains(subject);
        let checks = if searched {
            facts.searched(subject)
        } else {
            Vec::new()
        };
        for kind in StubKind::ALL {
            let stub = Stub {
                subject: subject.clone(),
                kind,
            };
            let name = stub.name();
            let mut ended: BTreeMap<RecordId, Ended> = BTreeMap::new();
            for check in &checks {
                let key = format!("{name}|{}", check.common.id);
                let (outcome, entry) = stub_run(run, inventory, &stub, check, &key)?;
                trail.push(entry);
                ended.insert(check.common.id.clone(), outcome);
            }
            // An implementation's verdicts are about the claims of its own subject: its stubs touch no other.
            for claim in facts.claims_of.get(subject).into_iter().flatten() {
                let outcome = facts.judge(&name, claim, &ended);
                let reasons = facts.reasons(claim, &ended, searched);
                judged.push((outcome, reasons));
            }
        }
    }
    let outcomes: Vec<SearchOutcome> = judged.iter().map(|(outcome, _)| outcome.clone()).collect();
    let network = Network::new(state.records.values().cloned().collect())?;
    let survivors = survivors(&network, &outcomes)?;
    let raised: BTreeSet<(RecordId, String)> = survivors
        .iter()
        .map(|survivor| (survivor.claim.clone(), survivor.implementation.clone()))
        .collect();
    let search = judged
        .iter()
        .map(|(outcome, reasons)| {
            let raised = raised.contains(&(outcome.claim.clone(), outcome.implementation.clone()));
            entry_of(outcome, reasons, raised)
        })
        .collect::<Step<Vec<_>>>()?;
    let mut out = StageOut {
        search,
        survivors,
        ..StageOut::default()
    };
    let stub_runs = u64::try_from(trail.len()).unwrap_or(u64::MAX);
    out.counts.insert("search.stub_runs".to_owned(), stub_runs);
    out.counts.insert(
        "search.survivors".to_owned(),
        u64::try_from(out.survivors.len()).unwrap_or(u64::MAX),
    );
    let object = serde_json_canonicalizer::to_vec(&json!({
        "format": "hypertrial-search/1",
        "revision": run.revision.as_str(),
        "stubs": trail,
        "outcomes": serde_json::to_value(&out.search)?,
    }))
    .map_err(|error| BuildError::Invariant(error.to_string()))?;
    out.search_object = Some(run.store.put_search(&object)?);
    Ok(out)
}

/// One verdict as the report keeps it. A survivor the V2-004 gate does not raise is inconclusive, and says so: it is not a
/// gap, and the Gaps bar reads it as not evaluated.
fn entry_of(
    outcome: &SearchOutcome,
    reasons: &[InconclusiveReason],
    raised: bool,
) -> Step<SearchEntry> {
    let (verdict, reasons) = match outcome.verdict {
        SearchVerdict::Survives if !raised => {
            ("inconclusive", vec![InconclusiveReason::HeldByGate])
        }
        SearchVerdict::Inconclusive => ("inconclusive", reasons.to_vec()),
        verdict => (verdict_name(verdict)?, Vec::new()),
    };
    Ok(SearchEntry {
        implementation: outcome.implementation.clone(),
        claim: outcome.claim.clone(),
        verdict: verdict.to_owned(),
        failing: outcome.failing.clone(),
        unchecked: outcome.unchecked.clone(),
        reasons,
    })
}

/// The verdict's name, as the report and the stage log hold it.
fn verdict_name(verdict: SearchVerdict) -> Step<&'static str> {
    match verdict {
        SearchVerdict::Fails => Ok("fails"),
        SearchVerdict::Survives => Ok("survives"),
        SearchVerdict::Inconclusive => Ok("inconclusive"),
        SearchVerdict::NoObligation => Ok("no_obligation"),
        _ => Err(Halt::Failed(BuildError::Invariant(
            "the search returned a verdict this build does not know".to_owned(),
        ))),
    }
}

/// The survivors the V2-004 gate raises, from the decision crate's findings.
fn survivors(network: &Network, outcomes: &[SearchOutcome]) -> Step<Vec<Survivor>> {
    let findings = survivor_findings(network, outcomes).map_err(BuildError::Decision)?;
    findings
        .into_iter()
        .map(|finding| match finding {
            Finding::ProposedMissingClaim {
                claim,
                implementation,
            } => Ok(Survivor {
                claim,
                implementation,
            }),
            _ => Err(Halt::Failed(BuildError::Invariant(
                "the search raised a finding other than a proposed claim".to_owned(),
            ))),
        })
        .collect()
}

/// Runs one stub against one check, or restores the outcome that the index holds. Returns the outcome and the entry the
/// search object keeps for the run.
fn stub_run(
    run: &mut Run<'_>,
    inventory: &Inventory,
    stub: &Stub,
    check: &Check,
    key: &str,
) -> Step<(Ended, Value)> {
    if let Some((name, reason)) = run.index.stub(key) {
        let line = run.index.stub_line(key).ok_or_else(|| {
            Halt::Failed(BuildError::Invariant(format!(
                "stub run {key} is indexed but has no line"
            )))
        })?;
        let ended = Ended::from_parts(&name, reason).ok_or_else(|| {
            Halt::Failed(BuildError::Index {
                line,
                reason: format!("stub run {key} names an outcome this build does not know: {name}"),
            })
        })?;
        return Ok((ended.clone(), ended.entry(key)));
    }
    run.environment_ready()?;
    let outcome = run.checks.run_stub(&inventory.snapshot, check, stub);
    // An unavailable runner stops the search, and nothing is indexed for this stub run, so a resumed search runs it again.
    if let Err(error) = &outcome
        && error.unavailable
    {
        return Err(Halt::Stop {
            stage: STAGE,
            reason: format!("the stub runner is unavailable at {key}: {}", error.reason),
        });
    }
    let ended = Ended::of(outcome);
    run.index.append(
        &run.dir,
        &json!({"kind": "stub", "key": key, "outcome": ended.name(), "reason": ended.reason()}),
    )?;
    Ok((ended.clone(), ended.entry(key)))
}
