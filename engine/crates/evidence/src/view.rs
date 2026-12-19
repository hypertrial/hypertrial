//! The evidence view: each claim's obligations, the checks that discharge them and the results that evidence those
//! checks, with the five dimensions on every result.

use crate::changes::SymbolChanges;
use crate::error::EvidenceError;
use crate::freshness::{Analysis, Freshness, analyse};
use crate::gap::{Gap, gaps};
use crate::index::targets;
use hypertrial_contracts::{
    Artifact, Correspondence, Coverage, Method, Network, Provenance, RecordId, RunOutcome, Symbol,
};
use std::collections::BTreeSet;

/// One result, with the five evidence dimensions (V2-012) and the run's own outcome.
///
/// `artifact` and `correspondence` are always present. `outcome` says whether the check passed, and `counts_as_evidence`
/// says whether the run's control and witness make it evidence. The two are reported separately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultView {
    /// The result's identifier.
    pub result: RecordId,
    /// The checks this result evidences, sorted.
    pub checks: Vec<RecordId>,
    /// Whether the check itself passed, failed or errored in this run.
    pub outcome: RunOutcome,
    /// The outcome of the failing control in this run.
    pub control_outcome: RunOutcome,
    /// Whether the witness reached the case the check tests.
    pub witness_reached: bool,
    /// Whether the run is evidence: the control failed and the witness reached the case (V2-010).
    pub counts_as_evidence: bool,
    /// What the run was produced from.
    pub artifact: Artifact,
    /// How the run was made.
    pub method: Method,
    /// How much of the code the run covers.
    pub coverage: Coverage,
    /// How well the check's subject corresponds to the code it tests.
    pub correspondence: Correspondence,
    /// Who or what produced the result.
    pub provenance: Provenance,
    /// Whether the result is current at the revision it is judged at, and if not, why.
    pub freshness: Freshness,
}

/// One check that discharges an obligation, with the results that evidence it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckEvidence {
    /// The check's identifier.
    pub check: RecordId,
    /// Who or what wrote the check.
    pub provenance: Provenance,
    /// The results that evidence the check, sorted by identifier.
    pub results: Vec<ResultView>,
}

/// One obligation derived from a claim, with the checks that discharge it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObligationEvidence {
    /// The obligation's identifier.
    pub obligation: RecordId,
    /// The checks that discharge it, sorted by identifier.
    pub checks: Vec<CheckEvidence>,
}

/// A claim's evidence: its obligations, each with its checks and results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimEvidence {
    /// The claim's identifier.
    pub claim: RecordId,
    /// The obligations the claim derives, sorted by identifier.
    pub obligations: Vec<ObligationEvidence>,
}

/// The evidence of a whole network: every claim, every result, and the gap listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    /// Every claim's evidence, sorted by claim identifier.
    pub claims: Vec<ClaimEvidence>,
    /// Every result, sorted by identifier. A result that evidences no check is listed with no checks.
    pub results: Vec<ResultView>,
    /// The gaps, sorted.
    pub gaps: Vec<Gap>,
}

/// The evidence of `recorded`, its results judged at the revision of `current`.
///
/// `recorded` is the network the results were made in. `current` is the network they are judged against, so a result of
/// an earlier revision is stale by the revision rule, and a result is also stale when a record it depends on changed
/// between the two (computed here, see [`RecordChanges`](crate::RecordChanges)). When both are the same network, every
/// result is current. `inventory` lists every symbol of the target, so unreached code can be named.
pub fn evidence(
    recorded: &Network,
    current: &Network,
    symbols: &SymbolChanges,
    inventory: &BTreeSet<Symbol>,
) -> Result<Evidence, EvidenceError> {
    let analysis = analyse(recorded, current, symbols)?;
    let claims = analysis
        .index
        .claims
        .keys()
        .map(|claim| claim_view(&analysis, claim))
        .collect();
    let results = analysis
        .index
        .results
        .keys()
        .filter_map(|result| result_view(&analysis, result))
        .collect();
    let gaps = gaps(&analysis, inventory);
    Ok(Evidence {
        claims,
        results,
        gaps,
    })
}

/// The evidence of one claim of `recorded`, judged as [`evidence`] judges it.
///
/// Fails when `claim` is not in `recorded`, or names a record that is not a claim.
pub fn claim_evidence(
    recorded: &Network,
    current: &Network,
    symbols: &SymbolChanges,
    claim: &RecordId,
) -> Result<ClaimEvidence, EvidenceError> {
    let analysis = analyse(recorded, current, symbols)?;
    if analysis.index.claims.contains_key(claim) {
        Ok(claim_view(&analysis, claim))
    } else if recorded.get(claim).is_some() {
        Err(EvidenceError::NotAClaim(claim.clone()))
    } else {
        Err(EvidenceError::UnknownRecord(claim.clone()))
    }
}

fn claim_view(analysis: &Analysis<'_>, claim: &RecordId) -> ClaimEvidence {
    let index = &analysis.index;
    let obligations = targets(&index.derives, claim)
        .iter()
        .map(|&obligation| ObligationEvidence {
            obligation: obligation.clone(),
            checks: targets(&index.discharged_by, obligation)
                .iter()
                .filter_map(|&check| {
                    let record = index.checks.get(check)?;
                    Some(CheckEvidence {
                        check: check.clone(),
                        provenance: record.common.provenance.clone(),
                        results: targets(&index.evidenced_by, check)
                            .iter()
                            .filter_map(|&result| result_view(analysis, result))
                            .collect(),
                    })
                })
                .collect(),
        })
        .collect();
    ClaimEvidence {
        claim: claim.clone(),
        obligations,
    }
}

fn result_view(analysis: &Analysis<'_>, result: &RecordId) -> Option<ResultView> {
    let index = &analysis.index;
    let record = index.results.get(result)?;
    let freshness = analysis.results.get(result)?.clone();
    Some(ResultView {
        result: result.clone(),
        checks: targets(&index.evidences, result)
            .iter()
            .map(|&check| check.clone())
            .collect(),
        outcome: record.outcome,
        control_outcome: record.control_outcome,
        witness_reached: record.witness_reached,
        counts_as_evidence: record.counts_as_evidence(),
        artifact: record.artifact,
        method: record.method,
        coverage: record.coverage.clone(),
        correspondence: record.correspondence,
        provenance: record.common.provenance.clone(),
        freshness,
    })
}
