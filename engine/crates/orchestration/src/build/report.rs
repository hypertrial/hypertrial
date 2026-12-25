//! The build's report: what was written, what was refused and why, what each check did, what the model cost, and where a
//! build stopped. The report has no clock and no ordering that depends on the input order, so the same build gives the
//! same bytes.

use super::journal::Ledger;
use super::search::FORMULA;
use super::state::{
    CutOffPair, DisagreeInput, Gap, HeldClaim, Rejected, SearchEntry, SearchStatus, StageStatus,
    State, Survivor, Suspected,
};
use super::{BuildError, Run, Search};
use crate::report::Environment;
use crate::store::Notice;
use hypertrial_contracts::{Basis, ClaimStatus, Cost, Digest, Record, RecordId, Revision};
use serde::Serialize;
use std::collections::BTreeSet;

/// What a build produced and what it cost. Serialised as the engine's neutral report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BuildReport {
    /// The revision built.
    pub revision: Revision,
    /// The run the build ran as. Its directory holds the journal and the index, and `--resume` names it.
    pub run: RecordId,
    /// The digest of the network manifest, or `None` when the build stopped before the network was written.
    pub network: Option<Digest>,
    /// The environment the run recorded in its `run` line: the harness and the image its checks ran under. It is the
    /// run's, not the runner's, so a resume under another runner reports the environment that made the results. A build
    /// writes its `run` line before its first stage, so a build that stopped after it reports the environment. `None` only
    /// when the run's `run` line records none, which is a run started before the environment was recorded; a resume of such
    /// a run is refused before any call, so no report of a build that ran under this code is `None`.
    pub environment: Option<Environment>,
    /// The claims in the state, by status and basis, and the claim items refused.
    pub claims: ClaimCounts,
    /// The obligations written, the ones dropped, the claims they do not cover, and the obligations no check tests.
    pub obligations: ObligationCounts,
    /// What became of the checks.
    pub checks: CheckCounts,
    /// The search for useless implementations: whether it ran, its verdicts and its survivors.
    pub search: SearchReport,
    /// Each survivor, with the proposed claims written for it. A survivor with no accepted proposal has none.
    pub gaps: Vec<Gap>,
    /// Questions listed for a reader, which are never findings: stated claims that derive no obligation, and the
    /// Sources Disagree questions the model judged.
    pub suspected: Vec<Suspected>,
    /// The pairs of Sources Disagree that were not judged, because their answers were cut off at the output limit (O106). Each is
    /// listed with its claims and files, and is neither a disagreement nor an agreement.
    pub sources_cut_off: Vec<CutOffPair>,
    /// Every item refused, in the order it was refused.
    pub rejected: Vec<Rejected>,
    /// What this report does not show. The same three limits are stated in every report, because a passing check and a
    /// present citation are weaker than they look.
    pub limits: Vec<String>,
    /// The claims the status rule holds back, each with its reasons. A claim that is not held is corroborated.
    pub held: Vec<HeldClaim>,
    /// The failing bodies of stated claims, which are the inputs to Sources Disagree. Such a claim is never corroborated
    /// in the build that found the failure.
    pub sources_disagree_inputs: Vec<DisagreeInput>,
    /// The total model cost, each call counted once: its charge, or its worst case when it was interrupted.
    pub model_cost: Cost,
    /// The model calls: how many began, how many were billed, how many did not reply, and how many were replayed.
    pub calls: CallCounts,
    /// Set when the build stopped before it finished, with the stage that stopped it and why.
    pub stopped: Option<Stopped>,
    /// What the missing-claim stage (S8) did: it is off under `--no-search` and skipped when the search is skipped.
    pub missing_claims: Option<StageStatus>,
    /// What the Sources Disagree stage (S9) did. It does not depend on the search.
    pub sources_disagree: Option<StageStatus>,
    /// The repairs the build's appends made: each torn last line of its run's journal or index that an append removed. Not
    /// part of the engine report, so it is not serialised here; the CLI prints it, as `notices`, beside the report.
    #[serde(skip)]
    pub notices: Vec<Notice>,
}

/// The search for useless implementations (V2-007). Its cost is stated as a formula, since it is harness runs and no model
/// spend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SearchReport {
    /// Whether the search ran, was skipped for its cap, or was off. `None` when the build stopped before the search.
    pub status: Option<SearchStatus>,
    /// How the search's cost is counted.
    pub formula: String,
    /// The verdicts, one per implementation and claim of the implementation's own subject.
    pub outcomes: Vec<SearchEntry>,
    /// The survivors that the V2-004 gate raises: an implementation that passes every check of a stated claim.
    pub survivors: Vec<Survivor>,
    /// The cap on stub runs the build was given, when the search was on.
    pub cap: Option<u64>,
    /// The digest of the search result object, which holds every stub run. `None` when the search did not run.
    pub object: Option<Digest>,
}

/// The claims of the network, by status and basis, and the claim items refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClaimCounts {
    /// Claims with status `observed`.
    pub observed: u64,
    /// Claims with status `corroborated`.
    pub corroborated: u64,
    /// Claims with status `proposed`: the missing claims the search proposed.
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
    /// Claims that no obligation covers: their fidelity was not covered after one re-derivation, or no obligation of
    /// theirs was kept. Such a claim is never corroborated.
    pub uncovered: Vec<String>,
    /// Written obligations that no accepted check tests. Such an obligation holds its claim back from corroboration.
    pub unchecked: Vec<String>,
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
    /// Checks beyond the first for an obligation, which are refused.
    pub refused_extra: u64,
    /// Obligations the model said cannot be expressed, with its reason. Each is listed and stays a gap, and no repair asks for it.
    pub inexpressible: u64,
}

/// How many model calls the build began, how many were billed, how many did not reply, and how many were replayed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CallCounts {
    /// Calls begun, over every invocation of the build. Each has an intent in the typed journal.
    pub attempted: u64,
    /// Calls with a positive cost: a charged transfer, or an interrupted call charged its worst case.
    pub billed: u64,
    /// Calls whose transfer is refused or failed. A call the budget stopped before it was sent is `not_sent`, and is not
    /// counted here.
    pub failed: u64,
    /// Calls answered from the index in this invocation, which cost nothing.
    pub replayed: u64,
}

/// Where a build stopped and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stopped {
    /// The stage that was running when the build stopped. It is not journaled as complete, so a resumed build runs it again.
    pub stage: String,
    /// What had been spent when the build stopped.
    pub spent: Cost,
    /// Why it stopped: the budget, or a call that was not sent, refused or failed.
    pub reason: String,
}

/// Builds the report from the run's state and the ledger of the typed journal.
pub(crate) fn assemble(
    run: &Run<'_>,
    state: &State,
    ledger: &Ledger,
    network: Option<Digest>,
    stopped: Option<Stopped>,
) -> Result<BuildReport, BuildError> {
    let mut claims = ClaimCounts {
        observed: 0,
        corroborated: 0,
        proposed: 0,
        stated: 0,
        inferred: 0,
        refused: 0,
    };
    let mut obligations: BTreeSet<String> = BTreeSet::new();
    let mut tested: BTreeSet<String> = BTreeSet::new();
    let mut written = 0;
    for record in state.records.values() {
        match record {
            Record::Claim(claim) => {
                match claim.status() {
                    ClaimStatus::Observed => claims.observed += 1,
                    ClaimStatus::Corroborated => claims.corroborated += 1,
                    ClaimStatus::Proposed => claims.proposed += 1,
                    _ => {}
                }
                match claim.basis() {
                    Basis::Stated => claims.stated += 1,
                    Basis::Inferred => claims.inferred += 1,
                    _ => {}
                }
            }
            Record::Obligation(obligation) => {
                written += 1;
                obligations.insert(obligation.common.id.to_string());
            }
            Record::Discharges(edge) => {
                tested.insert(edge.to.id().to_string());
            }
            _ => {}
        }
    }
    claims.refused = as_count(
        state
            .rejected
            .iter()
            .filter(|item| {
                item.stage.starts_with("claims-")
                    || item.stage == crate::prompt::missing_claim::STAGE
            })
            .count(),
    );
    let unchecked: Vec<String> = obligations.difference(&tested).cloned().collect();
    let mut uncovered = state.uncovered.clone();
    uncovered.sort();
    let mut disagree = state.disagree.clone();
    disagree.sort_by(|a, b| a.check.cmp(&b.check));
    Ok(BuildReport {
        revision: run.revision.clone(),
        run: run.dir.id().clone(),
        network,
        environment: recorded_environment(run)?,
        claims,
        obligations: ObligationCounts {
            written,
            dropped: count(state, "obligations.dropped"),
            uncovered,
            unchecked,
        },
        gaps: state.gaps.clone(),
        suspected: state.suspected.clone(),
        sources_cut_off: state.sources_cut_off.clone(),
        search: SearchReport {
            cap: match run.search {
                Search::On { max_stub_runs } => Some(max_stub_runs),
                Search::Off => None,
            },
            status: state.search_status,
            formula: FORMULA.to_owned(),
            outcomes: state.search.clone(),
            survivors: state.survivors.clone(),
            object: state.search_object,
        },
        checks: CheckCounts {
            accepted: count(state, "checks.accepted"),
            refused_control: count(state, "checks.refused_control"),
            refused_witness: count(state, "checks.refused_witness"),
            errored: count(state, "checks.errored"),
            refused_inferred_failing: count(state, "checks.refused_inferred_failing"),
            refused_extra: count(state, "checks.refused_extra"),
            inexpressible: count(state, "checks.inexpressible"),
        },
        rejected: state.rejected.clone(),
        limits: crate::report::LIMITS
            .iter()
            .map(|limit| (*limit).to_owned())
            .collect(),
        held: state.holds.clone(),
        sources_disagree_inputs: disagree,
        missing_claims: state.missing_status,
        sources_disagree: state.disagree_status,
        notices: run.store.take_repairs(),
        model_cost: ledger.spent,
        calls: CallCounts {
            attempted: ledger.attempted,
            billed: ledger.billed,
            failed: ledger.failed,
            replayed: run.replayed,
        },
        stopped,
    })
}

/// The environment the run's `run` line records, or `None` when it records none.
fn recorded_environment(run: &Run<'_>) -> Result<Option<Environment>, BuildError> {
    let Some((harness, image)) = run.index.environment() else {
        return Ok(None);
    };
    Ok(Some(Environment {
        harness_sha256: Digest::from_hex(harness)
            .map_err(|error| BuildError::Invariant(error.to_string()))?,
        image_id: image.to_owned(),
    }))
}

fn count(state: &State, name: &str) -> u64 {
    state.counts.get(name).copied().unwrap_or(0)
}

fn as_count(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}
