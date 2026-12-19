//! The reports of the loops. Every list is sorted, and the types serialise to a fixed field order, so two runs over the
//! same inputs give the same bytes.

use hypertrial_contracts::{Cost, Digest, RecordId, Revision, Symbol};
use serde::Serialize;

/// The report of one `revise` run.
///
/// When the changed snapshot has the same digest as the base, `revise` writes nothing, runs no check and calls no model.
/// Then `revision` is the base's revision, `network` is the base's network, and every claim is carried.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviseReport {
    /// The revision the change was applied to.
    pub base: Revision,
    /// The revision the new network is at. The base revision when the change left the snapshot unchanged.
    pub revision: Revision,
    /// The digest of the network at `revision`: the new network, or the base network when unchanged.
    pub network: Digest,
    /// How each claim of the base fared.
    pub identity: Identity,
    /// The counted findings, from the decision crate.
    pub findings: Vec<FindingEntry>,
    /// The gaps in the network's evidence, from the evidence crate. A listing, not a finding.
    pub gaps: Vec<GapEntry>,
    /// How many times the check runner was asked to run a check.
    pub check_runs: usize,
    /// The checks that did not run, with the reason given. Each such check has no result at `revision`.
    pub check_errors: Vec<CheckError>,
    /// What the model calls of this run cost. The loop makes no model call except for orphan matching, which is not
    /// built, so this is zero.
    pub model_cost: Cost,
}

/// How the claims of the base network fared at the new revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Identity {
    /// Every claim of the base network, sorted.
    pub previous: Vec<RecordId>,
    /// The claims that carried over with a correct `succeeds` edge, sorted. A claim that changed behaviour is carried too.
    pub carried: Vec<RecordId>,
    /// The orphans, sorted by claim. Each says why it did not carry over.
    pub orphans: Vec<OrphanEntry>,
    /// The claims absent from the new network with no orphan reason, sorted.
    pub removed: Vec<RecordId>,
}

/// A claim that did not carry over, with the reasons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrphanEntry {
    /// The claim of the base network.
    pub claim: RecordId,
    /// The claim's subject in the base network.
    pub subject: Symbol,
    /// Why it did not carry over, sorted.
    pub reasons: Vec<OrphanReasonEntry>,
    /// The checks that passed before and fail now, sorted. A changed check is still listed on its orphan.
    pub behavior_changed: Vec<RecordId>,
}

/// One reason a claim did not carry over.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OrphanReasonEntry {
    /// The claim's subject does not resolve at the new revision.
    SubjectUnresolved,
    /// A check of the claim has no run: the check did not run, so it has no result.
    NotRun {
        /// The check.
        check: RecordId,
    },
    /// A check of the claim ran and its run ended in an error.
    Errored {
        /// The check.
        check: RecordId,
    },
}

/// A counted finding.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FindingEntry {
    /// A claim that carries over has checks that passed before and fail now.
    BehaviorChanged {
        /// The claim.
        claim: RecordId,
        /// The checks that changed, sorted.
        checks: Vec<RecordId>,
    },
}

/// One gap in the evidence of the network.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GapEntry {
    /// A symbol of the code that no current result that counts as evidence reaches.
    UnreachedSymbol {
        /// The symbol.
        symbol: Symbol,
    },
    /// An obligation that no check discharges.
    ObligationWithoutCheck {
        /// The obligation.
        id: RecordId,
    },
    /// A check that no result evidences, because it did not run or was not stored.
    CheckWithoutResult {
        /// The check.
        id: RecordId,
    },
    /// A claim that derives no obligation.
    ClaimWithoutObligation {
        /// The claim.
        id: RecordId,
    },
}

/// A check that did not run.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct CheckError {
    /// The check.
    pub check: RecordId,
    /// The reason the runner gave.
    pub reason: String,
}

/// The report of one `check` run: every check of a network at one revision, run again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckReport {
    /// The revision checked.
    pub revision: Revision,
    /// The digest of the network at `revision` after the run.
    pub network: Digest,
    /// How many times the check runner was asked to run a check.
    pub check_runs: usize,
    /// The checks that did not run, with the reason given.
    pub check_errors: Vec<CheckError>,
    /// The claims the status rule corroborated in this run, sorted.
    pub corroborated: Vec<RecordId>,
    /// The gaps in the network's evidence, sorted.
    pub gaps: Vec<GapEntry>,
}
