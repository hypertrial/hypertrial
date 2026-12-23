//! The status rule (V2-003): a claim is `corroborated` at a revision only when every obligation it derives has an accepted
//! chain of evidence at that revision, and no check that discharges one of its obligations has failed there. The rules are
//! in the crate's README.
//!
//! Two entry points share one rule. [`corroborate_built`] judges one revision, from a build or a check, with no carry-over.
//! [`corroborate_all`] judges a change from a previous revision, and takes its orphans from carry-over.

use crate::carry::{
    Ambiguity, CheckRun, OrphanReason, RevisionFacts, changed_run_of, check_run_results,
    judge_identity,
};
use crate::error::DecisionError;
use crate::index::Chains;
use hypertrial_contracts::{
    Claim, ClaimStatus, Common, InvalidValue, Network, Record, RecordId, Revision, RunOutcome,
    Symbol,
};
use hypertrial_evidence::{
    ClaimEvidence, Freshness, ObligationEvidence, ResultView, SymbolChange, SymbolChanges, evidence,
};
use std::collections::{BTreeMap, BTreeSet};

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
    /// A check that discharges an obligation of the claim failed at the judged revision: by a run in the facts, whether or
    /// not it counts (O93), or by a fresh result that counts, or any fresh failed result at a revision with a base (O93). A
    /// passing chain for another check does not outweigh it.
    CheckFailed {
        /// The check that failed.
        check: RecordId,
    },
    /// The claim's subject does not resolve at the judged revision, and the index does not report it as ambiguous.
    SubjectUnresolved,
    /// The claim's subject does not resolve at the judged revision because the index cannot settle it, and `Ambiguity` says
    /// why. Only a revise can hold a claim so, since a build parses its subjects first.
    SubjectAmbiguous(Ambiguity),
}

/// The outcome of the status rule for one claim. Every claim returned carries the judged revision, so it can be written into
/// a network at that revision.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Corroboration {
    /// The claim is corroborated at the judged revision: every obligation it derives has an accepted chain, and no check of
    /// it has failed. The record has the same id, subject, basis, statement and provenance as the claim, the judged revision,
    /// and status `corroborated`. An `observed` claim moves to this. A claim that was already `corroborated` and still
    /// qualifies is returned here too.
    Moved(Box<Claim>),
    /// The claim is not corroborated and stays as it was: an `observed` claim held back, or a `proposed` claim. The holds
    /// are sorted: obligations by identifier, then failed checks by identifier, then an unresolved subject.
    Stays(Vec<Hold>),
    /// The claim was `corroborated` and is no longer corroborated at the judged revision, for the reasons in `holds` (listed
    /// as for `Stays`). The record has the judged revision and status `observed`, and is otherwise as the claim was.
    Lapsed {
        /// Why the claim is no longer corroborated.
        holds: Vec<Hold>,
        /// The claim at the judged revision with status `observed`.
        claim: Box<Claim>,
    },
    /// The claim is an orphan of carry-over at the judged revision, so it is listed and never corroborated. The reasons are
    /// sorted. `claim` is the claim at the judged revision: status `observed` when it was `corroborated`, otherwise its status
    /// unchanged (a `proposed` orphan stays `proposed`).
    Orphaned {
        /// Why the claim does not carry over, sorted.
        reasons: Vec<OrphanReason>,
        /// The claim at the judged revision with the status it must have there.
        claim: Box<Claim>,
    },
}

/// Applies the status rule to the claims of a change from `previous` to `current`. Outcomes are sorted by claim, and cover
/// the claims that `recorded` and `current` both hold.
///
/// Symbol changes: `symbols` must go from the revision of `recorded` to the revision of `current`, since freshness is judged
/// from it. The orphan judgement reads no symbol change values, only the revisions named by `facts`.
///
/// `previous` is the network the change starts from. `facts` is the same value `carry_over` takes with `previous` and
/// `current`. A claim of `previous` that `carry_over` orphans is `Orphaned`, and a claim absent from `current` gets no outcome.
/// `recorded` holds the claims and results that are judged. In the normal change, `recorded` is the new network, so its
/// results are at the judged revision. A run in `facts` must agree with the result `recorded` holds for its check at the
/// judged revision, and a disagreement is refused.
///
/// A claim is held when any check that discharges one of its obligations failed at the judged revision: by a run in `facts`,
/// whether or not it counts (O93), or by a fresh failed result, which must count unless the revision has a base. A claim that
/// was `corroborated` and is held is `Lapsed`.
///
/// Fails when `current` has no revision, when `previous` is at the same revision as `current` (use [`corroborate_built`]
/// for a fresh build), when `facts` does not name the revisions of `previous` and `current`, when a run is not a check of
/// `previous` or is not at `current`'s revision, when a run disagrees with a result, or when the evidence view refuses its
/// input.
pub fn corroborate_all(
    previous: &Network,
    recorded: &Network,
    current: &Network,
    symbols: &SymbolChanges,
    facts: &RevisionFacts,
) -> Result<Vec<(RecordId, Corroboration)>, DecisionError> {
    let revision = current.revision().ok_or(DecisionError::NoRevision)?;
    if previous.revision() == Some(revision) {
        return Err(DecisionError::SameRevision(revision.clone()));
    }
    let identity = judge_identity(previous, current, facts)?;
    let view = evidence(recorded, current, symbols, &BTreeSet::new())?;
    check_run_results(&Chains::new(recorded), facts, revision)?;
    let previous_chains = Chains::new(previous);
    let mut outcomes = Vec::new();
    for claim_evidence in &view.claims {
        let Some(claim) = judged_claim(recorded, current, &claim_evidence.claim)? else {
            continue;
        };
        let reasons = identity
            .get(&claim_evidence.claim)
            .cloned()
            .unwrap_or_default();
        let outcome = if reasons.is_empty() {
            // `corroborate_all` judges a change, which always has a base (`previous` is at another revision).
            let mut failed = failed_checks(claim_evidence, true);
            for check in previous_chains.checks_of_claim(&claim_evidence.claim) {
                // A failed run holds the claim whether or not it counts (O93); a passed run that does not count holds nothing.
                if changed_run_of(facts.runs(), check) == CheckRun::Failed {
                    failed.insert(check.clone());
                }
            }
            corroborate_claim(
                claim,
                claim_evidence.obligations.as_slice(),
                &failed,
                facts.resolving().contains(claim.subject()),
                facts.ambiguous().get(claim.subject()),
                revision,
            )?
        } else {
            Corroboration::Orphaned {
                reasons,
                claim: Box::new(with_status(
                    claim,
                    orphaned_status(claim.status()),
                    revision,
                )?),
            }
        };
        outcomes.push((claim_evidence.claim.clone(), outcome));
    }
    Ok(outcomes)
}

/// Applies the status rule to a fresh build of one revision: `recorded` and `current` are at the same revision, and the
/// claims are judged with no carry-over, so a claim is never an orphan. A check with no result is a `NoResult` attempt, as
/// for any claim. A claim whose subject is not in `resolving` is held with [`Hold::SubjectUnresolved`]. Outcomes are sorted
/// by claim, and cover the claims that `recorded` and `current` both hold.
///
/// A fresh build has no change, so the symbol changes are derived here: every symbol the two networks name (a claim's
/// subject, or a symbol a result reached) is `Same`. A symbol that is not named is not read by freshness.
///
/// `has_base` says whether the revision has a base: a network at another revision that it was revised from. At a revision
/// with a base, a failed result holds its check whether or not it counts (O93); otherwise only a counting failure holds
/// (O76). A build has no base, so it passes `false`.
///
/// Fails when `current` has no revision, when `recorded` is at another revision, or when the evidence view refuses its input.
pub fn corroborate_built(
    recorded: &Network,
    current: &Network,
    resolving: &BTreeSet<Symbol>,
    has_base: bool,
) -> Result<Vec<(RecordId, Corroboration)>, DecisionError> {
    let revision = current.revision().ok_or(DecisionError::NoRevision)?;
    if recorded.revision() != Some(revision) {
        return Err(DecisionError::NotOneRevision {
            recorded: recorded.revision().cloned(),
            current: Some(revision.clone()),
        });
    }
    let symbols = unchanged_symbols(recorded, current, revision);
    let view = evidence(recorded, current, &symbols, &BTreeSet::new())?;
    let mut outcomes = Vec::new();
    for claim_evidence in &view.claims {
        let Some(claim) = judged_claim(recorded, current, &claim_evidence.claim)? else {
            continue;
        };
        let outcome = corroborate_claim(
            claim,
            claim_evidence.obligations.as_slice(),
            &failed_checks(claim_evidence, has_base),
            resolving.contains(claim.subject()),
            None,
            revision,
        )?;
        outcomes.push((claim_evidence.claim.clone(), outcome));
    }
    Ok(outcomes)
}

/// The symbol changes of a build at `revision` in which nothing changed: every symbol the two networks name is `Same`.
fn unchanged_symbols(recorded: &Network, current: &Network, revision: &Revision) -> SymbolChanges {
    let mut states = BTreeMap::new();
    for network in [recorded, current] {
        for record in network.records() {
            match record {
                Record::Claim(claim) => {
                    states.insert(claim.subject().clone(), SymbolChange::Same);
                }
                Record::Result(result) => {
                    for symbol in result.coverage.reached() {
                        states.insert(symbol.clone(), SymbolChange::Same);
                    }
                }
                _ => {}
            }
        }
    }
    SymbolChanges::new(revision.clone(), revision.clone(), states)
}

/// The claim `id` as `recorded` holds it, when `current` also holds a claim with that identifier. `None` when the claim is
/// absent from `current`, which leaves it with no outcome.
fn judged_claim<'a>(
    recorded: &'a Network,
    current: &Network,
    id: &RecordId,
) -> Result<Option<&'a Claim>, DecisionError> {
    let Some(Record::Claim(claim)) = recorded.get(id) else {
        return Err(DecisionError::UnknownRecord(id.clone()));
    };
    Ok(matches!(current.get(id), Some(Record::Claim(_))).then_some(claim))
}

/// The checks that discharge an obligation of the claim and have a fresh failed result. The result must count, unless the
/// revision has a base (O93): then a failed result holds whether or not it counts.
fn failed_checks(claim: &ClaimEvidence, has_base: bool) -> BTreeSet<RecordId> {
    claim
        .obligations
        .iter()
        .flat_map(|obligation| &obligation.checks)
        .filter(|check| {
            check.results.iter().any(|result| {
                (has_base || result.counts_as_evidence)
                    && result.outcome == RunOutcome::Failed
                    && matches!(result.freshness, Freshness::Current)
            })
        })
        .map(|check| check.check.clone())
        .collect()
}

/// The status an orphan is written with: an orphan is not corroborated at the new revision, so `corroborated` becomes
/// `observed`. Any other status is kept, since the rule does not move it.
fn orphaned_status(status: ClaimStatus) -> ClaimStatus {
    match status {
        ClaimStatus::Corroborated => ClaimStatus::Observed,
        other => other,
    }
}

/// `claim` with another status at `revision`, and otherwise the same content.
fn with_status(
    claim: &Claim,
    status: ClaimStatus,
    revision: &Revision,
) -> Result<Claim, InvalidValue> {
    Claim::new(
        Common {
            id: claim.common.id.clone(),
            revision: revision.clone(),
            provenance: claim.common.provenance.clone(),
        },
        claim.subject().clone(),
        claim.basis(),
        status,
        claim.statement().clone(),
    )
}

/// The status rule for one claim that is not an orphan, judged at `revision`. `ambiguity` is the reason its subject does not
/// resolve, when the index cannot settle it.
fn corroborate_claim(
    claim: &Claim,
    obligations: &[ObligationEvidence],
    failed: &BTreeSet<RecordId>,
    resolves: bool,
    ambiguity: Option<&Ambiguity>,
    revision: &Revision,
) -> Result<Corroboration, DecisionError> {
    if claim.status() == ClaimStatus::Proposed {
        return Ok(Corroboration::Stays(vec![Hold::NotObserved(
            ClaimStatus::Proposed,
        )]));
    }
    let mut holds = holds_of(obligations);
    holds.extend(failed.iter().map(|check| Hold::CheckFailed {
        check: check.clone(),
    }));
    if !resolves {
        holds.push(match ambiguity {
            Some(cause) => Hold::SubjectAmbiguous(cause.clone()),
            None => Hold::SubjectUnresolved,
        });
    }
    if holds.is_empty() {
        let moved = with_status(claim, ClaimStatus::Corroborated, revision)?;
        return Ok(Corroboration::Moved(Box::new(moved)));
    }
    match claim.status() {
        ClaimStatus::Corroborated => Ok(Corroboration::Lapsed {
            holds,
            claim: Box::new(with_status(claim, ClaimStatus::Observed, revision)?),
        }),
        _ => Ok(Corroboration::Stays(holds)),
    }
}

/// The obligation holds of a claim with these obligations, sorted by obligation. Empty when every obligation has an accepted
/// chain.
fn holds_of(obligations: &[ObligationEvidence]) -> Vec<Hold> {
    if obligations.is_empty() {
        return vec![Hold::NoObligations];
    }
    let holds: BTreeMap<&RecordId, Hold> = obligations
        .iter()
        .filter_map(|obligation| {
            obligation_block(obligation).map(|block| {
                (
                    &obligation.obligation,
                    Hold::Obligation {
                        obligation: obligation.obligation.clone(),
                        block,
                    },
                )
            })
        })
        .collect();
    holds.into_values().collect()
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
