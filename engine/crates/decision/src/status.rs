//! The status rule (V2-003): a claim is `corroborated` at a revision only when every obligation it derives has an accepted
//! chain of evidence at that revision. The rules are in the crate's README.

use crate::carry::{OrphanReason, RevisionFacts, judge_identity};
use crate::error::DecisionError;
use crate::index::Chains;
use hypertrial_contracts::{
    CheckResult, Claim, ClaimStatus, Common, InvalidValue, Network, Record, RecordId, Revision,
    RunOutcome,
};
use hypertrial_evidence::{Freshness, ObligationEvidence, ResultView, SymbolChanges, evidence};
use std::collections::BTreeSet;

/// Why a result in a chain does not count toward its obligation, in the order the rule checks them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Rejection {
    /// The check has no result.
    NoResult,
    /// The failing control did not fail, so the check could not have failed.
    ControlNotFailed,
    /// The witness did not reach the case the check tests.
    WitnessNotReached,
    /// The check's outcome in this run was not `passed`.
    NotPassed,
    /// The result is stale.
    Stale,
}

/// One check and result pair considered for an obligation, and why it did not count. `result` is `None` when the check
/// has no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    /// The check considered.
    pub check: RecordId,
    /// The result considered, if any.
    pub result: Option<RecordId>,
    /// Why it did not count.
    pub rejection: Rejection,
}

/// Why an obligation holds the claim back.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ObligationBlock {
    /// No check discharges the obligation.
    Unchecked,
    /// Checks discharge the obligation, and none has an accepted chain. Each attempt lists why it did not count.
    Unsupported(Vec<Attempt>),
}

/// A reason a claim is not corroborated at the judged revision.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Hold {
    /// The claim is `proposed`. A `proposed` claim has no result and is never corroborated by this rule.
    NotObserved(ClaimStatus),
    /// The claim derives no obligation, so there is nothing to check and nothing to corroborate.
    NoObligations,
    /// An obligation the claim derives is not supported by an accepted chain.
    Obligation {
        /// The obligation.
        obligation: RecordId,
        /// Why it is not supported.
        block: ObligationBlock,
    },
}

/// The outcome of the status rule for one claim.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Corroboration {
    /// The claim is corroborated at the judged revision: every obligation it derives has an accepted chain. The record has
    /// the same id, subject, basis, statement, revision and provenance, and status `corroborated`. An `observed` claim
    /// moves to this. A claim that was already `corroborated` and still has every chain is returned here too.
    Moved(Box<Claim>),
    /// The claim is not corroborated and stays as it was: an `observed` claim held back, or a `proposed` claim. One hold
    /// is listed for each obligation that holds it back, sorted by obligation.
    Stays(Vec<Hold>),
    /// The claim was `corroborated` and is no longer corroborated at the judged revision, because an obligation it derives
    /// has no accepted chain there (a check failed, a result is stale, or it has no check). The record is written with
    /// status `observed`, and the holds are listed as for `Stays`.
    Lapsed {
        /// Why the claim is no longer corroborated, sorted by obligation.
        holds: Vec<Hold>,
        /// The claim with status `observed` and otherwise the same content.
        claim: Box<Claim>,
    },
    /// The claim is an orphan of carry-over at the judged revision, so it is listed and never corroborated. The reasons
    /// are sorted. `claim` is the claim as it is written at that revision: status `observed` when it was `corroborated`,
    /// otherwise its status unchanged, and the rest of the record unchanged.
    Orphaned {
        /// Why the claim does not carry over, sorted.
        reasons: Vec<OrphanReason>,
        /// The claim with the status it must have at the judged revision.
        claim: Box<Claim>,
    },
}

/// Applies the status rule to every claim of `recorded`, judged at the revision of `current`. Outcomes are sorted by claim.
///
/// `previous` is the network the change starts from, and `facts` is the change's facts, the same value `carry_over` takes
/// with `previous` and `current`. A claim of `previous` that `carry_over` orphans is never corroborated: it is `Orphaned`.
/// Both functions take their orphans from one judgement (`judge_identity`), so with the same `previous` and `facts` they
/// list the same orphans.
///
/// `recorded` is the network whose claims and results are judged, and `current` is the network at the judged revision.
/// Freshness is judged against `current`. A run in `facts` is compared with the result `recorded` holds for its check at
/// the judged revision, and a disagreement is refused. A run with no such result is not compared.
///
/// A claim that was `corroborated` is judged again like any other: if it no longer has an accepted chain it is `Lapsed`,
/// which follows the staleness rule (a result at another revision is stale) and V2-003 (corroborated only by a passing
/// executable check). No provenance is read.
///
/// Fails when `current` has no revision, when `facts` does not name the revisions of `previous` and `current`, when a run
/// is not a check of `previous` or is not at the judged revision, when a run disagrees with a recorded result, or when the
/// evidence view refuses its input.
pub fn corroborate_all(
    previous: &Network,
    recorded: &Network,
    current: &Network,
    symbols: &SymbolChanges,
    facts: &RevisionFacts,
) -> Result<Vec<(RecordId, Corroboration)>, DecisionError> {
    let revision = current.revision().ok_or(DecisionError::NoRevision)?;
    let identity = judge_identity(previous, current, facts)?;
    let view = evidence(recorded, current, symbols, &BTreeSet::new())?;
    let chains = Chains::new(recorded);
    check_run_results(&chains, facts, revision)?;
    let mut outcomes = Vec::new();
    for claim_evidence in &view.claims {
        let Some(Record::Claim(claim)) = recorded.get(&claim_evidence.claim) else {
            return Err(DecisionError::UnknownRecord(claim_evidence.claim.clone()));
        };
        let reasons = identity
            .get(&claim_evidence.claim)
            .cloned()
            .unwrap_or_default();
        let outcome = if reasons.is_empty() {
            corroborate_claim(claim, claim_evidence.obligations.as_slice())?
        } else {
            Corroboration::Orphaned {
                reasons,
                claim: Box::new(with_status(claim, orphaned_status(claim.status()))?),
            }
        };
        outcomes.push((claim_evidence.claim.clone(), outcome));
    }
    Ok(outcomes)
}

/// Fails when a run in `facts` disagrees with a result that `recorded` holds for the same check at `revision`: the two must
/// give the same outcome, control outcome and witness. Results at other revisions are not compared.
fn check_run_results(
    chains: &Chains<'_>,
    facts: &RevisionFacts,
    revision: &Revision,
) -> Result<(), DecisionError> {
    fn observed(result: &CheckResult) -> (RunOutcome, RunOutcome, bool) {
        (
            result.outcome,
            result.control_outcome,
            result.witness_reached,
        )
    }
    for (check, run) in facts.runs() {
        for result in chains.results(check) {
            if &result.common.revision == revision && observed(result) != observed(run) {
                return Err(DecisionError::RunDisagrees {
                    check: check.clone(),
                    result: result.common.id.clone(),
                });
            }
        }
    }
    Ok(())
}

/// The status an orphan is written with: an orphan is not corroborated at the new revision, so `corroborated` becomes
/// `observed`. Any other status is kept, since the rule does not move it.
fn orphaned_status(status: ClaimStatus) -> ClaimStatus {
    match status {
        ClaimStatus::Corroborated => ClaimStatus::Observed,
        other => other,
    }
}

/// `claim` with another status and otherwise the same content.
fn with_status(claim: &Claim, status: ClaimStatus) -> Result<Claim, InvalidValue> {
    Claim::new(
        Common {
            id: claim.common.id.clone(),
            revision: claim.common.revision.clone(),
            provenance: claim.common.provenance.clone(),
        },
        claim.subject().clone(),
        claim.basis(),
        status,
        claim.statement().clone(),
    )
}

/// The status rule for a claim that is not an orphan.
fn corroborate_claim(
    claim: &Claim,
    obligations: &[ObligationEvidence],
) -> Result<Corroboration, DecisionError> {
    if claim.status() == ClaimStatus::Proposed {
        return Ok(Corroboration::Stays(vec![Hold::NotObserved(
            ClaimStatus::Proposed,
        )]));
    }
    let holds = holds_of(obligations);
    if holds.is_empty() {
        let moved = with_status(claim, ClaimStatus::Corroborated)?;
        return Ok(Corroboration::Moved(Box::new(moved)));
    }
    match claim.status() {
        ClaimStatus::Corroborated => Ok(Corroboration::Lapsed {
            holds,
            claim: Box::new(with_status(claim, ClaimStatus::Observed)?),
        }),
        _ => Ok(Corroboration::Stays(holds)),
    }
}

/// The holds of a claim with these obligations, sorted by obligation. Empty when every obligation has an accepted chain.
fn holds_of(obligations: &[ObligationEvidence]) -> Vec<Hold> {
    if obligations.is_empty() {
        return vec![Hold::NoObligations];
    }
    obligations
        .iter()
        .filter_map(|obligation| {
            obligation_block(obligation).map(|block| Hold::Obligation {
                obligation: obligation.obligation.clone(),
                block,
            })
        })
        .collect()
}

/// `None` when the obligation has an accepted chain; otherwise the reason it does not.
fn obligation_block(obligation: &ObligationEvidence) -> Option<ObligationBlock> {
    if obligation.checks.is_empty() {
        return Some(ObligationBlock::Unchecked);
    }
    let mut attempts = Vec::new();
    let mut accepted = false;
    for check in &obligation.checks {
        if check.results.is_empty() {
            attempts.push(Attempt {
                check: check.check.clone(),
                result: None,
                rejection: Rejection::NoResult,
            });
        }
        for result in &check.results {
            match result_rejection(result) {
                None => accepted = true,
                Some(rejection) => attempts.push(Attempt {
                    check: check.check.clone(),
                    result: Some(result.result.clone()),
                    rejection,
                }),
            }
        }
    }
    if accepted {
        None
    } else {
        Some(ObligationBlock::Unsupported(attempts))
    }
}

/// `None` when the result is accepted as evidence; otherwise the first reason it is not.
fn result_rejection(result: &ResultView) -> Option<Rejection> {
    if !result.counts_as_evidence {
        if result.control_outcome == RunOutcome::Failed {
            Some(Rejection::WitnessNotReached)
        } else {
            Some(Rejection::ControlNotFailed)
        }
    } else if result.outcome != RunOutcome::Passed {
        Some(Rejection::NotPassed)
    } else if matches!(result.freshness, Freshness::Stale(_)) {
        Some(Rejection::Stale)
    } else {
        None
    }
}
