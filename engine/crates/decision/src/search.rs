//! The survivors of the search for useless implementations (V2-007). An implementation is judged against each claim of
//! the network through the counting results of that claim's obligation checks.

use crate::carry::{CheckRun, run_of};
use crate::error::DecisionError;
use crate::index::Chains;
use hypertrial_contracts::{CheckResult, Network, Record, RecordId};
use std::collections::BTreeMap;

/// The runs one implementation produced, one per check, at the network's revision.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImplementationRuns {
    /// A name for the implementation. Each name is used once.
    pub implementation: String,
    /// One run per check, keyed by the check's identifier.
    pub results: BTreeMap<RecordId, CheckResult>,
}

/// How one implementation fares against one claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum SearchVerdict {
    /// A counting obligation check failed, so the claim catches the implementation.
    Fails,
    /// Not judged to survive, and not caught: some obligation check has no counting run, or some obligation the claim
    /// derives has no check at all (listed in `unchecked`).
    Inconclusive,
    /// Every obligation check of the claim has a counting run and passes, and every obligation has a check. An
    /// implementation survives a claim only then.
    Survives,
    /// The claim derives no obligation. A claim with no obligation cannot make an implementation fail, so it is not
    /// judged. It is listed as a gap.
    NoObligation,
}

/// One implementation's verdict against one claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchOutcome {
    /// The implementation.
    pub implementation: String,
    /// The claim.
    pub claim: RecordId,
    /// The verdict.
    pub verdict: SearchVerdict,
    /// The checks that failed, sorted. Non-empty only for `Fails`.
    pub failing: Vec<RecordId>,
    /// The obligations the claim derives that no check discharges, sorted. Non-empty only when the verdict is
    /// `Inconclusive` because of them.
    pub unchecked: Vec<RecordId>,
}

/// Judges every implementation against every claim of `current`. Outcomes are sorted by implementation, then claim.
///
/// The order of `runs` does not matter. Fails when two runs name one implementation, when a run names a record that is
/// not a check of `current`, or when a run is at another revision.
pub fn judge_search(
    current: &Network,
    runs: &[ImplementationRuns],
) -> Result<Vec<SearchOutcome>, DecisionError> {
    let revision = current.revision().ok_or(DecisionError::NoRevision)?;
    let mut by_name: BTreeMap<&str, &ImplementationRuns> = BTreeMap::new();
    for run in runs {
        if by_name.insert(run.implementation.as_str(), run).is_some() {
            return Err(DecisionError::DuplicateRun(run.implementation.clone()));
        }
        for (check, result) in &run.results {
            if !matches!(current.get(check), Some(Record::Check(_))) {
                return Err(DecisionError::UnknownCheck(check.clone()));
            }
            if &result.common.revision != revision {
                return Err(DecisionError::RunRevision {
                    check: check.clone(),
                    found: result.common.revision.clone(),
                });
            }
        }
    }

    let chains = Chains::new(current);
    let mut outcomes = Vec::new();
    for (name, run) in by_name {
        for &claim in chains.claims.keys() {
            let obligations = chains.obligations(claim);
            let mut failing = Vec::new();
            let mut unchecked = Vec::new();
            let mut inconclusive = false;
            let verdict = if obligations.is_empty() {
                SearchVerdict::NoObligation
            } else {
                unchecked.extend(
                    obligations
                        .iter()
                        .filter(|obligation| chains.checks(obligation).is_empty())
                        .map(|obligation| (*obligation).clone()),
                );
                for check in chains.checks_of_claim(claim) {
                    match run_of(&run.results, check) {
                        CheckRun::Passed => {}
                        CheckRun::Failed => failing.push(check.clone()),
                        _ => inconclusive = true,
                    }
                }
                if !failing.is_empty() {
                    SearchVerdict::Fails
                } else if inconclusive || !unchecked.is_empty() {
                    SearchVerdict::Inconclusive
                } else {
                    SearchVerdict::Survives
                }
            };
            outcomes.push(SearchOutcome {
                implementation: name.to_owned(),
                claim: claim.clone(),
                verdict,
                failing,
                unchecked,
            });
        }
    }
    Ok(outcomes)
}
