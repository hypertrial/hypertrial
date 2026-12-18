//! Cross-record validation: a set of records that forms a valid network.

use crate::common::{EdgeKind, NodeKind};
use crate::error::NetworkError;
use crate::primitives::RecordId;
use crate::record::Record;
use std::collections::BTreeMap;

/// A set of records that satisfies every cross-record rule:
///
/// - identifiers are unique;
/// - every edge's endpoints exist and have the node kind its edge table requires;
/// - no `depends_on` or `succeeds` edge leaves and arrives at the same record;
/// - the `depends_on` graph has no cycle, so no claim depends on itself, directly or through others.
///
/// Records are checked one at a time when they are parsed or built, so a `Network` holds only valid records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    records: BTreeMap<RecordId, Record>,
}

impl Network {
    /// Validates a set of records. Fails on the first rule broken, checked in the order of [`NetworkError`].
    pub fn new(records: Vec<Record>) -> Result<Self, NetworkError> {
        let mut by_id = BTreeMap::new();
        for record in records {
            let id = record.id().clone();
            if by_id.insert(id.clone(), record).is_some() {
                return Err(NetworkError::DuplicateId { id });
            }
        }
        for record in by_id.values() {
            if let Some(ends) = record.endpoints() {
                let edge = record.id();
                check_endpoint(&by_id, edge, ends.from, ends.edge.source_kind())?;
                check_endpoint(&by_id, edge, ends.to, ends.edge.target_kind())?;
                if ends.from == ends.to {
                    return Err(NetworkError::SelfEdge {
                        edge: edge.clone(),
                        kind: ends.edge,
                    });
                }
            }
        }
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

/// Kahn's algorithm over claims and `depends_on` edges. Claims left after every removable claim is removed lie on a
/// cycle or depend on one.
fn check_dependencies_acyclic(records: &BTreeMap<RecordId, Record>) -> Result<(), NetworkError> {
    let mut indegree: BTreeMap<&RecordId, usize> = BTreeMap::new();
    let mut out: BTreeMap<&RecordId, Vec<&RecordId>> = BTreeMap::new();
    for record in records.values() {
        if record.node_kind() == Some(NodeKind::Claim) {
            indegree.insert(record.id(), 0);
            out.insert(record.id(), Vec::new());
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
        }
    }
    let mut ready: Vec<&RecordId> = indegree
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(id, _)| *id)
        .collect();
    let mut removed = 0_usize;
    while let Some(id) = ready.pop() {
        removed += 1;
        for &next in out.get(id).map_or(&[][..], Vec::as_slice) {
            if let Some(count) = indegree.get_mut(next) {
                *count -= 1;
                if *count == 0 {
                    ready.push(next);
                }
            }
        }
    }
    if removed == indegree.len() {
        return Ok(());
    }
    match indegree.iter().find(|(_, count)| **count > 0) {
        Some((claim, _)) => Err(NetworkError::DependencyCycle {
            claim: (*claim).clone(),
        }),
        None => Ok(()),
    }
}
