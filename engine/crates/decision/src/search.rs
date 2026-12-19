//! The survivors of the search for useless implementations (V2-007). The implementations and their runs come from the
//! caller; this module decides what the runs show.

use crate::error::DecisionError;
use hypertrial_contracts::{Network, RecordId, RunOutcome};
use hypertrial_evidence::{Changes, claim_evidence};
use std::collections::{BTreeMap, BTreeSet};

/// One degenerate implementation run against one claim's obligations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRun {
    /// The implementation's name, such as `always-reject`.
    pub implementation: String,
    /// The claim whose obligations were run.
    pub claim: RecordId,
    /// The outcome of each obligation's check against the implementation. Must have one entry for every obligation the
    /// claim derives.
    pub obligations: BTreeMap<RecordId, RunOutcome>,
}

/// What a run shows about a claim.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SearchVerdict {
    /// The implementation passed every obligation, so it survives the claim: the claim may be missing from the spec.
    Survives,
    /// The implementation did not pass these obligations. Failing every obligation is not a survival test, so a
    /// survivor is one that passes all of them.
    Fails {
        /// The obligations not passed, sorted.
        obligations: Vec<RecordId>,
    },
    /// The claim derives no obligation, so every implementation would pass vacuously and none is judged.
    NotJudged,
}

/// The verdict for one implementation and one claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchJudgement {
    /// The implementation.
    pub implementation: String,
    /// The claim.
    pub claim: RecordId,
    /// What the run shows.
    pub verdict: SearchVerdict,
}

/// Judges each run against the claim's obligations in `network`.
///
/// Fails when two runs name the same implementation and claim, or when a run's obligations are not exactly the claim's.
/// The judgements are sorted by implementation, then by claim.
pub fn judge_search(
    network: &Network,
    runs: &[SearchRun],
) -> Result<Vec<SearchJudgement>, DecisionError> {
    let mut grouped: BTreeMap<(&str, &RecordId), Vec<&SearchRun>> = BTreeMap::new();
    for run in runs {
        grouped
            .entry((run.implementation.as_str(), &run.claim))
            .or_default()
            .push(run);
    }
    let mut judgements = Vec::new();
    for ((implementation, claim), group) in grouped {
        let [run] = group.as_slice() else {
            return Err(DecisionError::DuplicateRun {
                implementation: implementation.to_owned(),
                claim: claim.clone(),
            });
        };
        let wanted: BTreeSet<RecordId> = claim_evidence(network, &Changes::default(), claim)?
            .obligations
            .into_iter()
            .map(|obligation| obligation.obligation)
            .collect();
        let given: BTreeSet<&RecordId> = run.obligations.keys().collect();
        if given != wanted.iter().collect() {
            return Err(DecisionError::RunsDoNotMatch(claim.clone()));
        }
        let verdict = if wanted.is_empty() {
            SearchVerdict::NotJudged
        } else {
            let failing: Vec<RecordId> = run
                .obligations
                .iter()
                .filter(|(_, outcome)| **outcome != RunOutcome::Passed)
                .map(|(obligation, _)| obligation.clone())
                .collect();
            if failing.is_empty() {
                SearchVerdict::Survives
            } else {
                SearchVerdict::Fails {
                    obligations: failing,
                }
            }
        };
        judgements.push(SearchJudgement {
            implementation: implementation.to_owned(),
            claim: claim.clone(),
            verdict,
        });
    }
    Ok(judgements)
}
