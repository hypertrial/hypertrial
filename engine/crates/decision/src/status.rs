//! The status rule (V2-003): a claim moves from `observed` to `corroborated` only when every obligation it derives has an
//! accepted chain of evidence. The rules are in the crate's README.

use crate::carry::{OrphanReason, RevisionFacts, check_runs, orphan_reasons, run_of};
use crate::error::DecisionError;
use crate::index::Chains;
use hypertrial_contracts::{
    Claim, ClaimStatus, Common, InvalidValue, Network, Record, RecordId, RunOutcome,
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

/// A reason a claim does not move to `corroborated`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Hold {
    /// The claim is not `observed`. A `proposed` claim has no result and never corroborates directly.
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
    /// The claim moves. The new record has the same id, subject, basis, statement, revision and provenance, and status
    /// `corroborated`. Only the status moves, so the claim's results stay current.
    Moved(Box<Claim>),
    /// The claim stays `observed`. One hold is listed for each obligation that holds it back, sorted by obligation.
    Stays(Vec<Hold>),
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
/// A claim that is an orphan of carry-over under `facts` (its subject does not resolve, or a check has no run or an
/// errored run) is never corroborated: it is `Orphaned`. The orphan judgement is the one `carry_over` makes from the same
/// `facts`, so a caller that passes the same facts to both gets the same orphans. The runs in `facts` are read only to
/// judge orphans; the chains are read from the results in `recorded`.
///
/// No provenance is read: the rule depends on the chains, on freshness and on orphanhood only. Fails when `current` has
/// no revision, when a run in `facts` is not a check of `recorded` or is not at the revision of `current`, or when the
/// evidence view refuses its input.
pub fn corroborate_all(
    recorded: &Network,
    current: &Network,
    symbols: &SymbolChanges,
    facts: &RevisionFacts,
) -> Result<Vec<(RecordId, Corroboration)>, DecisionError> {
    let revision = current.revision().ok_or(DecisionError::NoRevision)?;
    let view = evidence(recorded, current, symbols, &BTreeSet::new())?;
    let chains = Chains::new(recorded);
    check_runs(&chains, facts, revision)?;
    let mut outcomes = Vec::new();
    for claim_evidence in &view.claims {
        let Some(Record::Claim(claim)) = recorded.get(&claim_evidence.claim) else {
            return Err(DecisionError::UnknownRecord(claim_evidence.claim.clone()));
        };
        let reasons = orphan_reasons(
            facts.resolving.contains(claim.subject()),
            chains
                .checks_of_claim(&claim_evidence.claim)
                .into_iter()
                .map(|check| (check, run_of(&facts.runs, check))),
        );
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

fn corroborate_claim(
    claim: &Claim,
    obligations: &[ObligationEvidence],
) -> Result<Corroboration, DecisionError> {
    if claim.status() != ClaimStatus::Observed {
        return Ok(Corroboration::Stays(vec![Hold::NotObserved(
            claim.status(),
        )]));
    }
    if obligations.is_empty() {
        return Ok(Corroboration::Stays(vec![Hold::NoObligations]));
    }
    let holds: Vec<Hold> = obligations
        .iter()
        .filter_map(|obligation| {
            obligation_block(obligation).map(|block| Hold::Obligation {
                obligation: obligation.obligation.clone(),
                block,
            })
        })
        .collect();
    if !holds.is_empty() {
        return Ok(Corroboration::Stays(holds));
    }
    let moved = with_status(claim, ClaimStatus::Corroborated)?;
    Ok(Corroboration::Moved(Box::new(moved)))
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
