//! The build's report: what was written, what was refused and why, what each check did, what the model cost, and where a
//! budget stop happened. The report has no clock and no ordering that depends on the input order, so the same build
//! gives the same bytes.

use super::Run;
use super::journal::Log;
use super::state::{DisagreeInput, Rejected, State};
use hypertrial_contracts::{Basis, ClaimStatus, Cost, Digest, Record, Revision};
use serde::Serialize;

/// What a build produced and what it cost. Serialised as the engine's neutral report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BuildReport {
    /// The revision built.
    pub revision: Revision,
    /// The digest of the network manifest, or `None` when the build stopped before the network was written.
    pub network: Option<Digest>,
    /// The claims in the network, and the claim items refused.
    pub claims: ClaimCounts,
    /// The obligations written, the ones dropped, and the claims their obligations do not cover.
    pub obligations: ObligationCounts,
    /// What became of the checks.
    pub checks: CheckCounts,
    /// Every item refused, in the order it was refused.
    pub rejected: Vec<Rejected>,
    /// The failing bodies of stated claims, which are the inputs to Sources Disagree.
    pub sources_disagree_inputs: Vec<DisagreeInput>,
    /// The total model cost, each call counted once, refused and failed attempts included.
    pub model_cost: Cost,
    /// The model calls charged, the ones that failed, and the ones replayed from the journal.
    pub calls: CallCounts,
    /// Set when the budget stopped the build. The stage named is the one that did not run.
    pub stopped: Option<Stopped>,
}

/// The claims of the network, by status and basis, and the claim items refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClaimCounts {
    /// Claims with status `proposed`.
    pub proposed: u64,
    /// Claims whose basis is `stated`.
    pub stated: u64,
    /// Claims whose basis is `inferred`.
    pub inferred: u64,
    /// Claim items refused by validation, over every attempt.
    pub refused: u64,
}

/// The obligations of the network and the ones not written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ObligationCounts {
    /// Obligations written to the network.
    pub written: u64,
    /// Obligations judged not part of their claim, and so not written.
    pub dropped: u64,
    /// Claims that their obligations do not cover, after one re-derivation.
    pub uncovered: Vec<String>,
}

/// What became of each check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckCounts {
    /// Checks written with their result.
    pub accepted: u64,
    /// Checks whose failing control did not fail.
    pub refused_control: u64,
    /// Checks whose witness did not reach the case.
    pub refused_witness: u64,
    /// Checks that did not run, or whose run did not match its inputs.
    pub errored: u64,
    /// Checks whose body fails on an inferred claim.
    pub refused_inferred_failing: u64,
}

/// How many model calls the build charged, how many failed, and how many it replayed from the journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CallCounts {
    /// Calls charged, each counted once by identifier.
    pub charged: u64,
    /// Calls refused or failed.
    pub failed: u64,
    /// Calls answered from the journal in this run, which cost nothing.
    pub replayed: u64,
}

/// Where a budget stop happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stopped {
    /// The stage that was running when the budget stopped it.
    pub stage: String,
    /// What had been spent when the budget stopped the call.
    pub spent: Cost,
}

/// Builds the report from the run's state.
pub(crate) fn assemble(
    run: &Run<'_>,
    state: &State,
    network: Option<Digest>,
    stopped: Option<Stopped>,
) -> BuildReport {
    let mut proposed = 0;
    let mut stated = 0;
    let mut inferred = 0;
    let mut written = 0;
    for record in state.records.values() {
        match record {
            Record::Claim(claim) => {
                if claim.status() == ClaimStatus::Proposed {
                    proposed += 1;
                }
                match claim.basis() {
                    Basis::Stated => stated += 1,
                    Basis::Inferred => inferred += 1,
                    _ => {}
                }
            }
            Record::Obligation(_) => written += 1,
            _ => {}
        }
    }
    let refused = state
        .rejected
        .iter()
        .filter(|item| item.stage.starts_with("claims-"))
        .count();
    let mut uncovered = state.uncovered.clone();
    uncovered.sort();
    let mut disagree = state.disagree.clone();
    disagree.sort_by(|a, b| a.check.cmp(&b.check));
    BuildReport {
        revision: run.revision.clone(),
        network,
        claims: ClaimCounts {
            proposed,
            stated,
            inferred,
            refused: as_count(refused),
        },
        obligations: ObligationCounts {
            written,
            dropped: state
                .counts
                .get("obligations.dropped")
                .copied()
                .unwrap_or(0),
            uncovered,
        },
        checks: CheckCounts {
            accepted: count(state, "checks.accepted"),
            refused_control: count(state, "checks.refused_control"),
            refused_witness: count(state, "checks.refused_witness"),
            errored: count(state, "checks.errored"),
            refused_inferred_failing: count(state, "checks.refused_inferred_failing"),
        },
        rejected: state.rejected.clone(),
        sources_disagree_inputs: disagree,
        model_cost: total(&run.log),
        calls: CallCounts {
            charged: run.log.charged_calls(),
            failed: run.log.failed_calls(),
            replayed: run.replayed,
        },
        stopped,
    }
}

fn count(state: &State, name: &str) -> u64 {
    state.counts.get(name).copied().unwrap_or(0)
}

fn total(log: &Log<'_>) -> Cost {
    log.total_cost()
}

fn as_count(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}
