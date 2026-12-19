//! Cross-record validation: a set of records that forms a valid network.

use crate::common::{EdgeKind, NodeKind};
use crate::error::NetworkError;
use crate::primitives::{RecordId, Revision};
use crate::record::Record;
use std::collections::{BTreeMap, BTreeSet};

/// A network: the records at one revision, which satisfy every cross-record rule.
///
/// The rules, in the order [`Network::new`] checks them:
///
/// - identifiers are unique;
/// - every record is at the same revision;
/// - every edge's endpoints exist and have the node kind its edge table requires. The exception is `succeeds`: its
///   `from` must exist, but its `to` names a claim at an earlier revision and is not checked;
/// - no `depends_on` edge joins a claim to itself;
/// - each claim has at most one `succeeds` edge leaving it;
/// - each result's `method` equals the `method` of the check it evidences;
/// - each `derives` edge joins a claim to an obligation with the same subject;
/// - the `depends_on` edges have no cycle.
///
/// Records are checked one at a time when they are parsed or built, so a `Network` holds only valid records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    records: BTreeMap<RecordId, Record>,
}

impl Network {
    /// Validates a set of records. Fails on the first rule broken, in the order listed on [`Network`].
    pub fn new(records: Vec<Record>) -> Result<Self, NetworkError> {
        let mut by_id = BTreeMap::new();
        for record in records {
            let id = record.id().clone();
            if by_id.insert(id.clone(), record).is_some() {
                return Err(NetworkError::DuplicateId { id });
            }
        }
        check_one_revision(&by_id)?;
        for record in by_id.values() {
            if let Some(ends) = record.endpoints() {
                let edge = record.id();
                check_endpoint(&by_id, edge, ends.from, ends.edge.source_kind())?;
                if ends.edge != EdgeKind::Succeeds {
                    check_endpoint(&by_id, edge, ends.to, ends.edge.target_kind())?;
                }
                if ends.edge == EdgeKind::DependsOn && ends.from == ends.to {
                    return Err(NetworkError::SelfEdge {
                        edge: edge.clone(),
                        kind: ends.edge,
                    });
                }
            }
        }
        check_one_successor_each(&by_id)?;
        check_methods_and_subjects(&by_id)?;
        check_dependencies_acyclic(&by_id)?;
        Ok(Self { records: by_id })
    }

    /// The record with identifier `id`, if any.
    pub fn get(&self, id: &RecordId) -> Option<&Record> {
        self.records.get(id)
    }

    /// Every record, in identifier order.
    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.records.values()
    }

    /// The number of records.
    pub fn record_count(&self) -> usize {
        self.records.len()
    }

    /// The revision all records share, or `None` for an empty network.
    pub fn revision(&self) -> Option<&Revision> {
        self.records
            .values()
            .next()
            .map(|record| &record.common().revision)
    }
}

fn check_one_revision(records: &BTreeMap<RecordId, Record>) -> Result<(), NetworkError> {
    let Some(first) = records.values().next() else {
        return Ok(());
    };
    let expected = &first.common().revision;
    for record in records.values() {
        let found = &record.common().revision;
        if found != expected {
            return Err(NetworkError::MixedRevisions {
                record: record.id().clone(),
                expected: expected.clone(),
                found: found.clone(),
            });
        }
    }
    Ok(())
}

fn check_endpoint(
    records: &BTreeMap<RecordId, Record>,
    edge: &RecordId,
    endpoint: &RecordId,
    expected: NodeKind,
) -> Result<(), NetworkError> {
    let Some(target) = records.get(endpoint) else {
        return Err(NetworkError::DanglingEndpoint {
            edge: edge.clone(),
            endpoint: endpoint.clone(),
        });
    };
    let found = target.node_kind();
    if found == Some(expected) {
        Ok(())
    } else {
        Err(NetworkError::WrongEndpointKind {
            edge: edge.clone(),
            endpoint: endpoint.clone(),
            expected,
            found,
        })
    }
}

fn check_one_successor_each(records: &BTreeMap<RecordId, Record>) -> Result<(), NetworkError> {
    let mut successors: BTreeSet<&RecordId> = BTreeSet::new();
    for record in records.values() {
        if let Record::Succeeds(edge) = record
            && !successors.insert(edge.from.id())
        {
            return Err(NetworkError::DuplicateSuccessor {
                claim: edge.from.id().clone(),
            });
        }
    }
    Ok(())
}

fn check_methods_and_subjects(records: &BTreeMap<RecordId, Record>) -> Result<(), NetworkError> {
    for record in records.values() {
        match record {
            Record::Evidences(edge) => {
                let (Some(Record::Result(result)), Some(Record::Check(check))) =
                    (records.get(edge.from.id()), records.get(edge.to.id()))
                else {
                    continue;
                };
                if result.method != check.method {
                    return Err(NetworkError::MethodMismatch {
                        result: result.common.id.clone(),
                        check: check.common.id.clone(),
                        expected: check.method,
                        found: result.method,
                    });
                }
            }
            Record::Derives(edge) => {
                let (Some(Record::Claim(claim)), Some(Record::Obligation(obligation))) =
                    (records.get(edge.from.id()), records.get(edge.to.id()))
                else {
                    continue;
                };
                if claim.subject() != &obligation.statement().subject {
                    return Err(NetworkError::SubjectMismatch {
                        edge: edge.common.id.clone(),
                        claim: claim.common.id.clone(),
                        obligation: obligation.common.id.clone(),
                    });
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Kahn's algorithm over claims and `depends_on` edges. Claims that never reach zero in-degree remain. Every remaining
/// claim has a remaining predecessor, so walking predecessors from one of them must revisit a claim. That claim lies
/// on a cycle.
fn check_dependencies_acyclic(records: &BTreeMap<RecordId, Record>) -> Result<(), NetworkError> {
    let mut indegree: BTreeMap<&RecordId, usize> = BTreeMap::new();
    let mut out: BTreeMap<&RecordId, Vec<&RecordId>> = BTreeMap::new();
    let mut predecessors: BTreeMap<&RecordId, Vec<&RecordId>> = BTreeMap::new();
    for record in records.values() {
        if record.node_kind() == Some(NodeKind::Claim) {
            indegree.insert(record.id(), 0);
            out.insert(record.id(), Vec::new());
            predecessors.insert(record.id(), Vec::new());
        }
    }
    for record in records.values() {
        if let Some(ends) = record.endpoints()
            && ends.edge == EdgeKind::DependsOn
        {
            if let Some(successors) = out.get_mut(ends.from) {
                successors.push(ends.to);
            }
            if let Some(count) = indegree.get_mut(ends.to) {
                *count += 1;
            }
            if let Some(preds) = predecessors.get_mut(ends.to) {
                preds.push(ends.from);
            }
        }
    }
    let mut ready: Vec<&RecordId> = indegree
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(id, _)| *id)
        .collect();
    let mut removed: BTreeSet<&RecordId> = BTreeSet::new();
    while let Some(id) = ready.pop() {
        removed.insert(id);
        for &next in out.get(id).map_or(&[][..], Vec::as_slice) {
            if let Some(count) = indegree.get_mut(next) {
                *count -= 1;
                if *count == 0 {
                    ready.push(next);
                }
            }
        }
    }
    let Some(&start) = indegree.keys().find(|id| !removed.contains(*id)) else {
        return Ok(());
    };
    // Walk backwards along unremoved predecessors until a claim repeats.
    let mut walk: Vec<&RecordId> = Vec::new();
    let mut current = start;
    loop {
        if walk.contains(&current) {
            return Err(NetworkError::DependencyCycle {
                claim: current.clone(),
            });
        }
        walk.push(current);
        let next = predecessors
            .get(current)
            .and_then(|preds| preds.iter().copied().find(|pred| !removed.contains(pred)));
        // Every unremoved claim has an unremoved predecessor, so `None` cannot happen. Failing closed keeps it so.
        match next {
            Some(pred) => current = pred,
            None => {
                return Err(NetworkError::DependencyCycle {
                    claim: current.clone(),
                });
            }
        }
    }
}
