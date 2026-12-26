//! Conservative comparison of a claim and its declared support across revisions.

use std::collections::BTreeSet;

use hypertrial_contracts::{EdgeKind, Network, Record, RecordId, SuccessMatch};

use crate::DecisionError;

/// A caller-supplied possible continuation. The comparison verifies its successor edge.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ClaimPair {
    /// Claim in the previous network.
    pub previous: RecordId,
    /// Candidate claim in the current network.
    pub current: RecordId,
}

/// A kind of declared support whose identity or content changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SupportKind {
    /// A derived obligation.
    Obligation,
    /// A check discharging an obligation.
    Check,
    /// A cited source.
    Source,
    /// An assumption.
    Assumption,
    /// A claim dependency.
    Dependency,
}

/// A reason to hold automatic continuation of a personal decision.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum PreservationHold {
    /// The two identifiers differ. Identity needs separate unique-match review.
    IdentityChanged,
    /// The candidate is missing or is not a claim.
    CurrentClaimMissing,
    /// No successor edge binds this candidate to the previous record and revision.
    SuccessorUnverified,
    /// A transitive claim dependency has no unique valid successor.
    DependencySuccessorUnverified {
        /// Identifier of the dependency in the previous network.
        claim: RecordId,
    },
    /// A claim statement or basis changed, including within a dependency.
    ClaimChanged {
        /// Identifier of the changed claim in the previous network.
        claim: RecordId,
    },
    /// A declared support edge was added or removed.
    SupportSetChanged {
        /// Claim or obligation that owns the edge.
        owner: RecordId,
        /// Kind of support.
        kind: SupportKind,
        /// The added or removed target.
        target: RecordId,
    },
    /// A support record's relevant contents changed.
    SupportChanged {
        /// Kind of support.
        kind: SupportKind,
        /// Identifier of the support record.
        target: RecordId,
    },
}

/// Holds found for one pair. No holds does not establish approval or valid evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreservationReport {
    /// The pair that was compared.
    pub pair: ClaimPair,
    /// Sorted hold reasons.
    pub holds: Vec<PreservationHold>,
}

/// Compares supplied pairs and their transitive declared support. Never authenticates an owner.
///
/// Returns an error if either network has no revision, a previous identifier is not a claim,
/// canonicalization fails, or the same previous or current claim appears in more than one pair.
/// The caller must verify identity, evidence, source completeness and any owner action separately.
pub fn compare_preservation(
    previous: &Network,
    current: &Network,
    pairs: &[ClaimPair],
) -> Result<Vec<PreservationReport>, DecisionError> {
    let old_revision = previous.revision().ok_or(DecisionError::NoRevision)?;
    let new_revision = current.revision().ok_or(DecisionError::NoRevision)?;
    if old_revision == new_revision {
        return Err(DecisionError::SameRevision(old_revision.clone()));
    }
    let mut old_ids = BTreeSet::new();
    let mut new_ids = BTreeSet::new();
    let mut sorted = pairs.to_vec();
    sorted.sort();
    let mut reports = Vec::new();
    for pair in sorted {
        if !old_ids.insert(pair.previous.clone()) || !new_ids.insert(pair.current.clone()) {
            return Err(DecisionError::DuplicateRun("claim pair".to_owned()));
        }
        let Some(Record::Claim(_)) = previous.get(&pair.previous) else {
            return Err(DecisionError::NotAClaim(pair.previous.clone()));
        };
        let mut holds = BTreeSet::new();
        if pair.previous != pair.current {
            holds.insert(PreservationHold::IdentityChanged);
        }
        if !matches!(current.get(&pair.current), Some(Record::Claim(_))) {
            holds.insert(PreservationHold::CurrentClaimMissing);
        } else {
            if !successor_verified(previous, current, &pair.previous, &pair.current)? {
                holds.insert(PreservationHold::SuccessorUnverified);
            }
            if pair.previous == pair.current {
                compare_support(previous, current, &pair.previous, &mut holds)?;
            }
        }
        reports.push(PreservationReport {
            pair,
            holds: holds.into_iter().collect(),
        });
    }
    Ok(reports)
}

fn successor_verified(
    previous: &Network,
    current: &Network,
    old: &RecordId,
    new: &RecordId,
) -> Result<bool, DecisionError> {
    let record = previous
        .get(old)
        .ok_or_else(|| DecisionError::UnknownRecord(old.clone()))?;
    let digest = record
        .digest()
        .map_err(|error| DecisionError::Canonical(error.to_string()))?;
    let revision = previous.revision().ok_or(DecisionError::NoRevision)?;
    let mut edges = current.records().filter_map(|record| match record {
        Record::Succeeds(edge) if edge.to.id() == old && &edge.to_revision == revision => {
            Some(edge)
        }
        _ => None,
    });
    let Some(edge) = edges.next() else {
        return Ok(false);
    };
    Ok(edges.next().is_none()
        && edge.from.id() == new
        && edge.to_digest == digest
        && edge.match_kind == SuccessMatch::SameSubject)
}

fn targets(network: &Network, from: &RecordId, kind: EdgeKind) -> BTreeSet<RecordId> {
    network
        .records()
        .filter_map(|record| record.endpoints())
        .filter(|edge| edge.edge == kind && edge.from == from)
        .map(|edge| edge.to.clone())
        .collect()
}

fn edges(
    previous: &Network,
    current: &Network,
    owner: &RecordId,
    edge: EdgeKind,
    kind: SupportKind,
    holds: &mut BTreeSet<PreservationHold>,
) -> BTreeSet<RecordId> {
    let before = targets(previous, owner, edge);
    let after = targets(current, owner, edge);
    for target in before.symmetric_difference(&after) {
        holds.insert(PreservationHold::SupportSetChanged {
            owner: owner.clone(),
            kind,
            target: target.clone(),
        });
    }
    before.intersection(&after).cloned().collect()
}

fn compare_support(
    previous: &Network,
    current: &Network,
    root: &RecordId,
    holds: &mut BTreeSet<PreservationHold>,
) -> Result<(), DecisionError> {
    let mut pending = vec![root.clone()];
    let mut visited = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id.clone()) {
            continue;
        }
        let (Some(Record::Claim(old)), Some(Record::Claim(new))) =
            (previous.get(&id), current.get(&id))
        else {
            holds.insert(PreservationHold::SupportChanged {
                kind: SupportKind::Dependency,
                target: id,
            });
            continue;
        };
        if &id != root && !successor_verified(previous, current, &id, &id)? {
            holds.insert(PreservationHold::DependencySuccessorUnverified { claim: id.clone() });
        }
        if old.statement() != new.statement() || old.basis() != new.basis() {
            holds.insert(PreservationHold::ClaimChanged { claim: id.clone() });
        }
        for dependency in edges(
            previous,
            current,
            &id,
            EdgeKind::DependsOn,
            SupportKind::Dependency,
            holds,
        ) {
            pending.push(dependency);
        }
        for (edge, kind) in [
            (EdgeKind::RestsOn, SupportKind::Assumption),
            (EdgeKind::Cites, SupportKind::Source),
            (EdgeKind::Derives, SupportKind::Obligation),
        ] {
            for target in edges(previous, current, &id, edge, kind, holds) {
                if content_changed(previous.get(&target), current.get(&target)) {
                    holds.insert(PreservationHold::SupportChanged {
                        kind,
                        target: target.clone(),
                    });
                }
                if kind == SupportKind::Obligation {
                    let old_checks = incoming_checks(previous, &target);
                    let new_checks = incoming_checks(current, &target);
                    for check in old_checks.symmetric_difference(&new_checks) {
                        holds.insert(PreservationHold::SupportSetChanged {
                            owner: target.clone(),
                            kind: SupportKind::Check,
                            target: check.clone(),
                        });
                    }
                    for check in old_checks.intersection(&new_checks) {
                        if content_changed(previous.get(check), current.get(check)) {
                            holds.insert(PreservationHold::SupportChanged {
                                kind: SupportKind::Check,
                                target: check.clone(),
                            });
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn incoming_checks(network: &Network, target: &RecordId) -> BTreeSet<RecordId> {
    network
        .records()
        .filter_map(|record| record.endpoints())
        .filter(|edge| edge.edge == EdgeKind::Discharges && edge.to == target)
        .map(|edge| edge.from.clone())
        .collect()
}

fn content_changed(old: Option<&Record>, new: Option<&Record>) -> bool {
    match (old, new) {
        (Some(Record::Source(a)), Some(Record::Source(b))) => {
            a.path != b.path
                || a.lines != b.lines
                || a.role != b.role
                || a.content_digest != b.content_digest
        }
        (Some(Record::Assumption(a)), Some(Record::Assumption(b))) => {
            a.statement() != b.statement() || a.invalidated_when() != b.invalidated_when()
        }
        (Some(Record::Obligation(a)), Some(Record::Obligation(b))) => {
            a.statement() != b.statement()
        }
        (Some(Record::Check(a)), Some(Record::Check(b))) => {
            a.method != b.method
                || a.body != b.body
                || a.failing_control != b.failing_control
                || a.witness != b.witness
        }
        _ => true,
    }
}
