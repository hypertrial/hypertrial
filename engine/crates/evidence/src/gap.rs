//! The gap listing (V2-012): code no current trace reaches, and structural holes in the chain from claim to result.

use crate::freshness::{Analysis, Freshness};
use crate::index::targets;
use hypertrial_contracts::{RecordId, Symbol};
use std::collections::BTreeSet;

/// One gap in the network's evidence.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Gap {
    /// A symbol of the inventory that no current result reaches.
    UnreachedSymbol(Symbol),
    /// An obligation that no check discharges.
    ObligationWithoutCheck(RecordId),
    /// A check that no result evidences.
    CheckWithoutResult(RecordId),
    /// A claim that derives no obligation.
    ClaimWithoutObligation(RecordId),
}

/// The gaps of the analysed network, sorted.
pub(crate) fn gaps(analysis: &Analysis<'_>, inventory: &BTreeSet<Symbol>) -> Vec<Gap> {
    let index = &analysis.index;
    let mut reached: BTreeSet<&Symbol> = BTreeSet::new();
    for (&result, &record) in &index.results {
        if matches!(analysis.results.get(result), Some(Freshness::Current)) {
            reached.extend(record.coverage.reached());
        }
    }

    let mut gaps: Vec<Gap> = inventory
        .iter()
        .filter(|symbol| !reached.contains(symbol))
        .map(|symbol| Gap::UnreachedSymbol(symbol.clone()))
        .collect();
    for &obligation in &index.obligations {
        if targets(&index.discharged_by, obligation).is_empty() {
            gaps.push(Gap::ObligationWithoutCheck(obligation.clone()));
        }
    }
    for &check in index.checks.keys() {
        if targets(&index.evidenced_by, check).is_empty() {
            gaps.push(Gap::CheckWithoutResult(check.clone()));
        }
    }
    for &claim in index.claims.keys() {
        if targets(&index.derives, claim).is_empty() {
            gaps.push(Gap::ClaimWithoutObligation(claim.clone()));
        }
    }
    gaps.sort();
    gaps
}
