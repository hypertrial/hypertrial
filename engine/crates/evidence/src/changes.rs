//! What changed between two networks. The crate computes it, so a caller cannot leave a change out. Symbol changes are
//! the one input the caller supplies, since symbols come from the repository.

use crate::error::EvidenceError;
use hypertrial_contracts::{
    Claim, ClaimStatus, Common, Digest, Network, Record, RecordId, Revision, Symbol,
};
use std::collections::{BTreeMap, BTreeSet};

/// A revision every normalised record is given, so that a change of revision alone is not a change of content.
const PLACEHOLDER_REVISION: &str = "0000000000000000000000000000000000000000";

/// Whether the code of a symbol changed between the two revisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SymbolChange {
    /// The code is the same at both revisions.
    Same,
    /// The code changed.
    Changed,
    /// It is not known whether the code changed. Treated as changed.
    Unknown,
}

/// The change of each symbol between two revisions, as the repository reports it. It names both revisions, and the
/// networks it is given with must be at them.
///
/// A symbol that is not listed is `Unknown`, so a missing entry makes whatever depends on it stale rather than fresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolChanges {
    from: Revision,
    to: Revision,
    states: BTreeMap<Symbol, SymbolChange>,
}

impl SymbolChanges {
    /// Symbol changes from revision `from` to revision `to`.
    pub fn new(from: Revision, to: Revision, states: BTreeMap<Symbol, SymbolChange>) -> Self {
        Self { from, to, states }
    }

    /// The revision the changes start from.
    pub fn from(&self) -> &Revision {
        &self.from
    }

    /// The revision the changes end at.
    pub fn to(&self) -> &Revision {
        &self.to
    }

    /// The change of `symbol`. A symbol that is not listed is `Unknown`.
    pub fn state(&self, symbol: &Symbol) -> SymbolChange {
        self.states
            .get(symbol)
            .copied()
            .unwrap_or(SymbolChange::Unknown)
    }

    /// Whether `symbol` changed, or may have.
    pub fn is_changed(&self, symbol: &Symbol) -> bool {
        self.state(symbol) != SymbolChange::Same
    }
}

/// The records that differ between two networks, by identifier. Two records differ when their canonical bytes differ,
/// with two normalisations: the revision is ignored, since a new revision alone changes no content, and a claim's status
/// is ignored, since corroborating a claim changes no content either.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordChanges {
    /// Records present in both networks whose content differs.
    pub changed: BTreeSet<RecordId>,
    /// Records present only in the later network.
    pub added: BTreeSet<RecordId>,
    /// Records present only in the earlier network.
    pub removed: BTreeSet<RecordId>,
}

impl RecordChanges {
    /// The changes from network `from` to network `to`.
    pub fn between(from: &Network, to: &Network) -> Result<Self, EvidenceError> {
        let before = fingerprints(from)?;
        let after = fingerprints(to)?;
        let mut changes = Self::default();
        for (id, digest) in &before {
            match after.get(id) {
                Some(later) if later != digest => {
                    changes.changed.insert(id.clone());
                }
                Some(_) => {}
                None => {
                    changes.removed.insert(id.clone());
                }
            }
        }
        for id in after.keys() {
            if !before.contains_key(id) {
                changes.added.insert(id.clone());
            }
        }
        Ok(changes)
    }

    /// Every identifier that changed, was added or was removed.
    pub fn all(&self) -> BTreeSet<RecordId> {
        self.changed
            .iter()
            .chain(&self.added)
            .chain(&self.removed)
            .cloned()
            .collect()
    }
}

/// The digest of each record of `network`, after normalisation.
fn fingerprints(network: &Network) -> Result<BTreeMap<RecordId, Digest>, EvidenceError> {
    let placeholder = Revision::new(PLACEHOLDER_REVISION)?;
    let mut digests = BTreeMap::new();
    for record in network.records() {
        let normal = normalised(record, &placeholder)?;
        let digest = normal
            .digest()
            .map_err(|error| EvidenceError::Canonical(error.to_string()))?;
        digests.insert(record.id().clone(), digest);
    }
    Ok(digests)
}

/// The record with its revision set to `placeholder`, and a claim's status set to `proposed`.
fn normalised(record: &Record, placeholder: &Revision) -> Result<Record, EvidenceError> {
    let mut out = record.clone();
    if let Some(common) = common_mut(&mut out) {
        common.revision = placeholder.clone();
    }
    if let Record::Claim(claim) = &mut out {
        let rebuilt = Claim::new(
            claim.common.clone(),
            claim.subject().clone(),
            claim.basis(),
            ClaimStatus::Proposed,
            claim.statement().clone(),
        )?;
        *claim = rebuilt;
    }
    Ok(out)
}

fn common_mut(record: &mut Record) -> Option<&mut Common> {
    match record {
        Record::Claim(r) => Some(&mut r.common),
        Record::Assumption(r) => Some(&mut r.common),
        Record::Source(r) => Some(&mut r.common),
        Record::Obligation(r) => Some(&mut r.common),
        Record::Check(r) => Some(&mut r.common),
        Record::Result(r) => Some(&mut r.common),
        Record::DependsOn(r) => Some(&mut r.common),
        Record::RestsOn(r) => Some(&mut r.common),
        Record::Cites(r) => Some(&mut r.common),
        Record::Derives(r) => Some(&mut r.common),
        Record::Discharges(r) => Some(&mut r.common),
        Record::Evidences(r) => Some(&mut r.common),
        Record::Succeeds(r) => Some(&mut r.common),
        _ => None,
    }
}
