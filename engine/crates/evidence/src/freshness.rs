//! Freshness of results, derived from the revision and what changed. Nothing is stored. The rules are in the crate's
//! README.

use crate::index::{Index, targets};
use hypertrial_contracts::{EdgeKind, Network, RecordId, Revision, Symbol};
use std::collections::{BTreeMap, BTreeSet};

/// What changed since the revision the results were made at. See the crate's README for how the caller computes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    /// Identifiers of records whose content changed. A change to a claim's `status` alone is not a content change, and
    /// the caller must not list it.
    pub records: BTreeSet<RecordId>,
    /// Qualified symbols whose code changed.
    pub symbols: BTreeSet<Symbol>,
}

/// Why a result is stale.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum StaleReason {
    /// The result was made at a revision other than the network's. Records of one network share a revision, so this
    /// guards against a result from another revision, and never fires for a result the network holds.
    RevisionDiffers(Revision),
    /// A record that a claim depends on, or the claim itself, changed.
    ChangedRecord(RecordId),
    /// The subject of a claim, or a symbol a result reached, changed.
    ChangedSymbol(Symbol),
    /// A claim that a claim depends on through `depends_on` is stale.
    DependsOnStale(RecordId),
}

/// Whether a result is current. A stale result lists every reason, sorted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Freshness {
    /// Nothing the result depends on changed.
    Current,
    /// At least one reason holds.
    Stale(Vec<StaleReason>),
}

/// The index of a network and everything freshness needs, computed once per call.
pub(crate) struct Analysis<'a> {
    pub(crate) index: Index<'a>,
    /// Each result's freshness.
    pub(crate) results: BTreeMap<&'a RecordId, Freshness>,
}

pub(crate) fn analyse<'a>(network: &'a Network, changes: &Changes) -> Analysis<'a> {
    let index = Index::new(network);
    let own: BTreeMap<&RecordId, BTreeSet<StaleReason>> = index
        .claims
        .iter()
        .map(|(&claim, &record)| (claim, own_reasons(&index, changes, claim, record.subject())))
        .collect();

    // A claim is stale when it has its own reason, or when a claim it depends on is stale. Iterate to a fixed point:
    // each pass adds claims, and there are finitely many.
    let mut stale: BTreeSet<&RecordId> = own
        .iter()
        .filter(|(_, reasons)| !reasons.is_empty())
        .map(|(&claim, _)| claim)
        .collect();
    loop {
        let before = stale.len();
        for (&claim, links) in &index.links {
            let inherits = links
                .iter()
                .any(|link| link.kind == EdgeKind::DependsOn && stale.contains(link.to));
            if inherits {
                stale.insert(claim);
            }
        }
        if stale.len() == before {
            break;
        }
    }

    let mut claim_reasons = BTreeMap::new();
    for (&claim, reasons) in &own {
        let mut all = reasons.clone();
        for link in index.links.get(claim).map_or(&[][..], Vec::as_slice) {
            if link.kind == EdgeKind::DependsOn && stale.contains(link.to) {
                all.insert(StaleReason::DependsOnStale(link.to.clone()));
            }
        }
        claim_reasons.insert(claim, all);
    }

    let revision = network.revision();
    let mut results = BTreeMap::new();
    for (&result_id, &result) in &index.results {
        let mut reasons = BTreeSet::new();
        if revision.is_some_and(|current| current != &result.common.revision) {
            reasons.insert(StaleReason::RevisionDiffers(result.common.revision.clone()));
        }
        for check in targets(&index.evidences, result_id) {
            for obligation in targets(&index.discharges, check) {
                for claim in targets(&index.derived_by, obligation) {
                    if let Some(inherited) = claim_reasons.get(claim) {
                        reasons.extend(inherited.iter().cloned());
                    }
                }
            }
        }
        for symbol in result.coverage.reached() {
            if changes.symbols.contains(symbol) {
                reasons.insert(StaleReason::ChangedSymbol(symbol.clone()));
            }
        }
        let freshness = if reasons.is_empty() {
            Freshness::Current
        } else {
            Freshness::Stale(reasons.into_iter().collect())
        };
        results.insert(result_id, freshness);
    }

    Analysis { index, results }
}

/// The reasons a claim is stale on its own, before anything it depends on is considered.
fn own_reasons(
    index: &Index<'_>,
    changes: &Changes,
    claim: &RecordId,
    subject: &Symbol,
) -> BTreeSet<StaleReason> {
    let mut reasons = BTreeSet::new();
    if changes.records.contains(claim) {
        reasons.insert(StaleReason::ChangedRecord(claim.clone()));
    }
    if changes.symbols.contains(subject) {
        reasons.insert(StaleReason::ChangedSymbol(subject.clone()));
    }
    for link in index.links.get(claim).map_or(&[][..], Vec::as_slice) {
        if changes.records.contains(link.edge) {
            reasons.insert(StaleReason::ChangedRecord(link.edge.clone()));
        }
        // A `depends_on` target's own change reaches this claim through propagation, not here.
        if link.kind != EdgeKind::DependsOn && changes.records.contains(link.to) {
            reasons.insert(StaleReason::ChangedRecord(link.to.clone()));
        }
    }
    reasons
}
