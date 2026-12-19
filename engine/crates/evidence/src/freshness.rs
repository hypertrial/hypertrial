//! Freshness of results: derived from the revision and from what changed between the revision the results were made at
//! and the current one. Nothing is stored. The rules are in the crate's README.

use crate::changes::{RecordChanges, SymbolChanges};
use crate::error::EvidenceError;
use crate::index::{Index, targets};
use hypertrial_contracts::{EdgeKind, Network, RecordId, Revision, Symbol};
use std::collections::{BTreeMap, BTreeSet};

/// Why a result is stale.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum StaleReason {
    /// The result was made at a revision other than the current one.
    RevisionDiffers(Revision),
    /// A record the result depends on changed: its claim, its check, the obligation the check discharges, the
    /// `derives` or `discharges` edge joining them, or a record a claim depends on.
    ChangedRecord(RecordId),
    /// The subject of a claim the result is for, or a symbol the result reached, changed.
    ChangedSymbol(Symbol),
    /// A claim the result's claim depends on through `depends_on` is stale.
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

/// The index of a network and the freshness of each of its results.
pub(crate) struct Analysis<'a> {
    pub(crate) index: Index<'a>,
    /// Each result's freshness, judged at the current revision.
    pub(crate) results: BTreeMap<&'a RecordId, Freshness>,
}

/// Judges the results of `recorded` at the revision of `current`.
pub(crate) fn analyse<'a>(
    recorded: &'a Network,
    current: &Network,
    symbols: &SymbolChanges,
) -> Result<Analysis<'a>, EvidenceError> {
    check_symbol_revisions(recorded, current, symbols)?;
    let records = RecordChanges::between(recorded, current)?.all();
    let index = Index::new(recorded);

    let own: BTreeMap<&RecordId, BTreeSet<StaleReason>> = index
        .claims
        .iter()
        .map(|(&claim, &record)| {
            (
                claim,
                own_reasons(&index, &records, symbols, claim, record.subject()),
            )
        })
        .collect();

    // A claim is stale when it has its own reason, or when a claim it depends on is stale. Each pass adds claims, and
    // there are finitely many, so the loop ends.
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

    let mut claim_reasons: BTreeMap<&RecordId, BTreeSet<StaleReason>> = BTreeMap::new();
    for (&claim, reasons) in &own {
        let mut all = reasons.clone();
        for link in index.links.get(claim).map_or(&[][..], Vec::as_slice) {
            if link.kind == EdgeKind::DependsOn && stale.contains(link.to) {
                all.insert(StaleReason::DependsOnStale(link.to.clone()));
            }
        }
        claim_reasons.insert(claim, all);
    }

    let current_revision = current.revision();
    let mut results = BTreeMap::new();
    for (&result_id, &result) in &index.results {
        let mut reasons = BTreeSet::new();
        if current_revision.is_some_and(|now| now != &result.common.revision) {
            reasons.insert(StaleReason::RevisionDiffers(result.common.revision.clone()));
        }
        for check in targets(&index.evidences, result_id) {
            if records.contains(*check) {
                reasons.insert(StaleReason::ChangedRecord((*check).clone()));
            }
            for obligation in targets(&index.discharges, check) {
                if records.contains(*obligation) {
                    reasons.insert(StaleReason::ChangedRecord((*obligation).clone()));
                }
                if let Some(edge) = index.pair_edges.get(&(*check, *obligation))
                    && records.contains(*edge)
                {
                    reasons.insert(StaleReason::ChangedRecord((*edge).clone()));
                }
                for claim in targets(&index.derived_by, obligation) {
                    if let Some(edge) = index.pair_edges.get(&(*claim, *obligation))
                        && records.contains(*edge)
                    {
                        reasons.insert(StaleReason::ChangedRecord((*edge).clone()));
                    }
                    if let Some(inherited) = claim_reasons.get(claim) {
                        reasons.extend(inherited.iter().cloned());
                    }
                }
            }
        }
        for symbol in result.coverage.reached() {
            if symbols.is_changed(symbol) {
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
    Ok(Analysis { index, results })
}

fn check_symbol_revisions(
    recorded: &Network,
    current: &Network,
    symbols: &SymbolChanges,
) -> Result<(), EvidenceError> {
    if let Some(revision) = recorded.revision()
        && revision != symbols.from()
    {
        return Err(EvidenceError::SymbolRevisions {
            network: revision.clone(),
            symbols: symbols.from().clone(),
        });
    }
    if let Some(revision) = current.revision()
        && revision != symbols.to()
    {
        return Err(EvidenceError::SymbolRevisions {
            network: revision.clone(),
            symbols: symbols.to().clone(),
        });
    }
    Ok(())
}

/// The reasons a claim is stale on its own, before anything it depends on is considered.
fn own_reasons(
    index: &Index<'_>,
    records: &BTreeSet<RecordId>,
    symbols: &SymbolChanges,
    claim: &RecordId,
    subject: &Symbol,
) -> BTreeSet<StaleReason> {
    let mut reasons = BTreeSet::new();
    if records.contains(claim) {
        reasons.insert(StaleReason::ChangedRecord(claim.clone()));
    }
    if symbols.is_changed(subject) {
        reasons.insert(StaleReason::ChangedSymbol(subject.clone()));
    }
    for link in index.links.get(claim).map_or(&[][..], Vec::as_slice) {
        if records.contains(link.edge) {
            reasons.insert(StaleReason::ChangedRecord(link.edge.clone()));
        }
        // A `depends_on` target's own change reaches this claim through propagation, not here.
        if link.kind != EdgeKind::DependsOn && records.contains(link.to) {
            reasons.insert(StaleReason::ChangedRecord(link.to.clone()));
        }
    }
    reasons
}
