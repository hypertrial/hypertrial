//! The status rule (V2-003): a claim moves from `observed` to `corroborated` only when every obligation it derives has an
//! accepted chain of evidence. The rules are in the crate's README.

use crate::error::DecisionError;
use crate::provenance::self_judging;
use hypertrial_contracts::{
    Claim, ClaimStatus, Common, Network, Provenance, Record, RecordId, RunOutcome,
};
use hypertrial_evidence::{Changes, Freshness, ObligationEvidence, ResultView, claim_evidence};

/// Why a result in a chain does not count toward its obligation, in the order the rule checks them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rejection {
    /// The check was written by the model that proposed the claim, or by the same prompt of that model.
    CheckSelfJudged,
    /// The check has no result.
    NoResult,
    /// The result was written by the model that proposed the claim, or by the same prompt of that model.
    ResultSelfJudged,
    /// The failing control did not fail, so the check could not have failed.
    ControlNotFailed,
    /// The witness did not reach the case the check tests.
    WitnessNotReached,
    /// The check's outcome in this run was not `passed`.
    NotPassed,
    /// The result is stale.
    Stale,
}

/// One check and result pair that was considered for an obligation, and the reason it did not count. `result` is `None`
/// when the check was rejected before its results were read.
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
    /// The claim moves. The new record has the same id, subject, basis, statement and revision as the old one, status
    /// `corroborated` and provenance `engine`.
    Moved(Box<Claim>),
    /// The claim stays `observed`. The reasons are sorted, one for each obligation that holds it back.
    Stays(Vec<Hold>),
}

/// Applies the status rule to one claim of `network`, with what changed since the results were made.
///
/// Fails when `claim` is not in the network or is not a claim.
pub fn corroborate(
    network: &Network,
    claim: &RecordId,
    changes: &Changes,
) -> Result<Corroboration, DecisionError> {
    let Some(record) = network.get(claim) else {
        return Err(DecisionError::UnknownRecord(claim.clone()));
    };
    let Record::Claim(claim_record) = record else {
        return Err(DecisionError::NotAClaim(claim.clone()));
    };
    if claim_record.status() != ClaimStatus::Observed {
        return Ok(Corroboration::Stays(vec![Hold::NotObserved(
            claim_record.status(),
        )]));
    }
    let evidence = claim_evidence(network, changes, claim)?;
    if evidence.obligations.is_empty() {
        return Ok(Corroboration::Stays(vec![Hold::NoObligations]));
    }
    let proposer = &claim_record.common.provenance;
    let holds: Vec<Hold> = evidence
        .obligations
        .iter()
        .filter_map(|obligation| {
            obligation_block(proposer, obligation).map(|block| Hold::Obligation {
                obligation: obligation.obligation.clone(),
                block,
            })
        })
        .collect();
    if !holds.is_empty() {
        return Ok(Corroboration::Stays(holds));
    }
    let moved = Claim::new(
        Common {
            id: claim_record.common.id.clone(),
            revision: claim_record.common.revision.clone(),
            provenance: Provenance::Engine,
        },
        claim_record.subject().clone(),
        claim_record.basis(),
        ClaimStatus::Corroborated,
        claim_record.statement().clone(),
    )?;
    Ok(Corroboration::Moved(Box::new(moved)))
}

/// `None` when the obligation has an accepted chain; otherwise the reason it does not.
fn obligation_block(
    proposer: &Provenance,
    obligation: &ObligationEvidence,
) -> Option<ObligationBlock> {
    if obligation.checks.is_empty() {
        return Some(ObligationBlock::Unchecked);
    }
    let mut attempts = Vec::new();
    let mut accepted = false;
    for check in &obligation.checks {
        if self_judging(proposer, &check.provenance) {
            attempts.push(Attempt {
                check: check.check.clone(),
                result: None,
                rejection: Rejection::CheckSelfJudged,
            });
            continue;
        }
        if check.results.is_empty() {
            attempts.push(Attempt {
                check: check.check.clone(),
                result: None,
                rejection: Rejection::NoResult,
            });
            continue;
        }
        for result in &check.results {
            match result_rejection(proposer, result) {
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

/// `None` when the result is accepted as evidence for a claim by `proposer`; otherwise the first reason it is not.
fn result_rejection(proposer: &Provenance, result: &ResultView) -> Option<Rejection> {
    if self_judging(proposer, &result.provenance) {
        Some(Rejection::ResultSelfJudged)
    } else if !result.counts_as_evidence {
        // `counts_as_evidence` is the control failed and the witness reached: when it is false, the control either
        // did not fail, or it failed and the witness did not reach the case.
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
