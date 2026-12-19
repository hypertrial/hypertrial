//! The `succeeds` edges of carried-over claims: built from a carry-over, and checked against a new network.
//!
//! A carried claim's `succeeds` edge runs from the claim's identifier to the same identifier in the previous network,
//! names the previous revision and the digest of the previous claim record, and has match `same_subject`. A proposed
//! match (`proposed`) is not a carry-over and is not checked here.

use crate::carry::{CarryClass, CarryoverReport};
use crate::error::DecisionError;
use hypertrial_contracts::{
    ClaimRef, Common, Network, Provenance, Record, RecordId, Succeeds, SuccessMatch,
};
use std::collections::{BTreeMap, BTreeSet};

/// A field of a `succeeds` edge that does not match the carry-over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum SuccessField {
    /// `to` is not the carried claim's identifier.
    To,
    /// `to_revision` is not the previous revision.
    ToRevision,
    /// `to_digest` is not the digest of the previous claim record.
    ToDigest,
    /// `match` is not `same_subject`.
    Match,
}

/// One way a new network's `succeeds` edges disagree with a carry-over. Sorted.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum SuccessDiscrepancy {
    /// A carried claim has no `succeeds` edge from it.
    Missing {
        /// The carried claim.
        claim: RecordId,
    },
    /// A carried claim has more than one `succeeds` edge from it.
    Duplicate {
        /// The carried claim.
        claim: RecordId,
        /// The edges, sorted.
        edges: Vec<RecordId>,
    },
    /// A carried claim's one `succeeds` edge has a field that does not match.
    Mismatch {
        /// The carried claim.
        claim: RecordId,
        /// The edge.
        edge: RecordId,
        /// The field.
        field: SuccessField,
    },
    /// A claim that did not carry over has a `same_subject` edge, which would claim a carry-over that did not happen.
    UnexpectedSameSubject {
        /// The claim the edge leaves.
        claim: RecordId,
        /// The edge.
        edge: RecordId,
    },
}

/// The result of checking a new network's `succeeds` edges against a carry-over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuccessCheck {
    /// The carried claims whose one `succeeds` edge is correct in every field, sorted. The identity bar counts these.
    pub verified: Vec<RecordId>,
    /// Every discrepancy, sorted.
    pub discrepancies: Vec<SuccessDiscrepancy>,
}

/// The `succeeds` edge records for every carried claim of `report` (`Carried` or `BehaviorChanged`), in claim order.
///
/// Each edge has identifier `succeeds-{claim}`, the new revision, provenance `engine`, `to` and `from` the claim, `to_revision`
/// the previous revision, `to_digest` the digest of the claim's record in `previous`, and match `same_subject`. Adding
/// them to the new network gives a network that validates. Returns no edges when the previous network had no revision.
///
/// Fails when a carried claim is not in `previous`, or when a record's canonical bytes cannot be produced.
pub fn succeeds_edges(
    previous: &Network,
    report: &CarryoverReport,
) -> Result<Vec<Record>, DecisionError> {
    let Some(previous_revision) = report.previous_revision() else {
        return Ok(Vec::new());
    };
    let mut edges = Vec::new();
    for claim in carried(report) {
        let record = previous
            .get(&claim.claim)
            .ok_or_else(|| DecisionError::UnknownRecord(claim.claim.clone()))?;
        let digest = record
            .digest()
            .map_err(|error| DecisionError::Canonical(error.to_string()))?;
        let edge = RecordId::new(&format!("succeeds-{}", claim.claim.as_str()))?;
        edges.push(Record::Succeeds(Succeeds::new(
            Common {
                id: edge,
                revision: report.revision().clone(),
                provenance: Provenance::Engine,
            },
            ClaimRef::new(claim.claim.clone()),
            ClaimRef::new(claim.claim.clone()),
            previous_revision.clone(),
            digest,
            SuccessMatch::SameSubject,
        )?));
    }
    Ok(edges)
}

/// Checks the `succeeds` edges of `current` against `report`, a carry-over from `previous`.
///
/// Every carried claim must have exactly one `succeeds` edge from it, with `to`, `to_revision`, `to_digest` and `match` as
/// [`succeeds_edges`] builds them. No claim that did not carry over may have a `same_subject` edge. Proposed edges are
/// not checked. Fails when a carried claim is not in `previous`, or when a record's canonical bytes cannot be produced.
pub fn check_succeeds(
    current: &Network,
    previous: &Network,
    report: &CarryoverReport,
) -> Result<SuccessCheck, DecisionError> {
    let mut by_from: BTreeMap<&RecordId, Vec<&Succeeds>> = BTreeMap::new();
    for record in current.records() {
        if let Record::Succeeds(edge) = record {
            by_from.entry(edge.from.id()).or_default().push(edge);
        }
    }
    let carried_ids: BTreeSet<&RecordId> = carried(report).map(|claim| &claim.claim).collect();
    let mut verified = Vec::new();
    let mut discrepancies = Vec::new();
    for claim in carried(report) {
        let id = &claim.claim;
        let record = previous
            .get(id)
            .ok_or_else(|| DecisionError::UnknownRecord(id.clone()))?;
        let expected_digest = record
            .digest()
            .map_err(|error| DecisionError::Canonical(error.to_string()))?;
        match by_from.get(id).map_or(&[][..], Vec::as_slice) {
            [] => discrepancies.push(SuccessDiscrepancy::Missing { claim: id.clone() }),
            [edge] => {
                let edge_id = edge.common.id.clone();
                let mut fields = Vec::new();
                if edge.to.id() != id {
                    fields.push(SuccessField::To);
                }
                if Some(&edge.to_revision) != report.previous_revision() {
                    fields.push(SuccessField::ToRevision);
                }
                if edge.to_digest != expected_digest {
                    fields.push(SuccessField::ToDigest);
                }
                if edge.match_kind != SuccessMatch::SameSubject {
                    fields.push(SuccessField::Match);
                }
                if fields.is_empty() {
                    verified.push(id.clone());
                }
                discrepancies.extend(fields.into_iter().map(|field| {
                    SuccessDiscrepancy::Mismatch {
                        claim: id.clone(),
                        edge: edge_id.clone(),
                        field,
                    }
                }));
            }
            many => {
                let mut edges: Vec<RecordId> =
                    many.iter().map(|edge| edge.common.id.clone()).collect();
                edges.sort();
                discrepancies.push(SuccessDiscrepancy::Duplicate {
                    claim: id.clone(),
                    edges,
                });
            }
        }
    }
    for (from, edges) in &by_from {
        if carried_ids.contains(from) {
            continue;
        }
        for edge in edges
            .iter()
            .filter(|edge| edge.match_kind == SuccessMatch::SameSubject)
        {
            discrepancies.push(SuccessDiscrepancy::UnexpectedSameSubject {
                claim: (*from).clone(),
                edge: edge.common.id.clone(),
            });
        }
    }
    discrepancies.sort();
    Ok(SuccessCheck {
        verified,
        discrepancies,
    })
}

/// The claims of `report` that carried over.
fn carried(report: &CarryoverReport) -> impl Iterator<Item = &crate::carry::ClaimCarry> {
    report.claims().iter().filter(|claim| {
        matches!(
            claim.class,
            CarryClass::Carried | CarryClass::BehaviorChanged
        )
    })
}
