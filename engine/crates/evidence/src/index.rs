//! Adjacency over one network, keyed by identifier. Every target list is sorted by identifier, so every walk over the
//! index is deterministic.
//!
//! Every endpoint of an edge is a record of the network, because [`Network::new`] checks them. So a lookup made from an
//! edge always finds its record, and building the index cannot fail.

use hypertrial_contracts::{Check, CheckResult, Claim, EdgeKind, Network, Record, RecordId};
use std::collections::{BTreeMap, BTreeSet};

/// A map from a record to the records it points at.
pub(crate) type Multi<'a> = BTreeMap<&'a RecordId, Vec<&'a RecordId>>;

/// One outgoing `depends_on`, `rests_on` or `cites` edge of a claim.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Link<'a> {
    pub(crate) kind: EdgeKind,
    pub(crate) edge: &'a RecordId,
    pub(crate) to: &'a RecordId,
}

/// The records of a network, indexed by identifier and by the edges that leave and enter each.
#[derive(Debug, Default)]
pub(crate) struct Index<'a> {
    pub(crate) claims: BTreeMap<&'a RecordId, &'a Claim>,
    pub(crate) obligations: BTreeSet<&'a RecordId>,
    pub(crate) checks: BTreeMap<&'a RecordId, &'a Check>,
    pub(crate) results: BTreeMap<&'a RecordId, &'a CheckResult>,
    /// Claim to the obligations it derives.
    pub(crate) derives: Multi<'a>,
    /// Obligation to the claims that derive it.
    pub(crate) derived_by: Multi<'a>,
    /// Check to the obligations it discharges.
    pub(crate) discharges: Multi<'a>,
    /// Obligation to the checks that discharge it.
    pub(crate) discharged_by: Multi<'a>,
    /// Result to the checks it evidences.
    pub(crate) evidences: Multi<'a>,
    /// Check to the results that evidence it.
    pub(crate) evidenced_by: Multi<'a>,
    /// Claim to its outgoing `depends_on`, `rests_on` and `cites` edges.
    pub(crate) links: BTreeMap<&'a RecordId, Vec<Link<'a>>>,
    /// The identifier of the `derives` or `discharges` edge from one record to another.
    pub(crate) pair_edges: BTreeMap<(&'a RecordId, &'a RecordId), &'a RecordId>,
}

impl<'a> Index<'a> {
    /// Indexes every record and edge of `network`.
    pub(crate) fn new(network: &'a Network) -> Self {
        let mut index = Self::default();
        for record in network.records() {
            let id = record.id();
            match record {
                Record::Claim(claim) => {
                    index.claims.insert(id, claim);
                }
                Record::Obligation(_) => {
                    index.obligations.insert(id);
                }
                Record::Check(check) => {
                    index.checks.insert(id, check);
                }
                Record::Result(result) => {
                    index.results.insert(id, result);
                }
                _ => {}
            }
            let Some(ends) = record.endpoints() else {
                continue;
            };
            let (from, to) = (ends.from, ends.to);
            match ends.edge {
                EdgeKind::Derives => {
                    push(&mut index.derives, from, to);
                    push(&mut index.derived_by, to, from);
                    index.pair_edges.insert((from, to), id);
                }
                EdgeKind::Discharges => {
                    push(&mut index.discharges, from, to);
                    push(&mut index.discharged_by, to, from);
                    index.pair_edges.insert((from, to), id);
                }
                EdgeKind::Evidences => {
                    push(&mut index.evidences, from, to);
                    push(&mut index.evidenced_by, to, from);
                }
                EdgeKind::DependsOn | EdgeKind::RestsOn | EdgeKind::Cites => {
                    index.links.entry(from).or_default().push(Link {
                        kind: ends.edge,
                        edge: id,
                        to,
                    });
                }
                // `succeeds` is not indexed: its `to` is a claim of an earlier revision, not in this network.
                _ => {}
            }
        }
        // Edges are read in edge-identifier order, which is not the order of their targets. Sort every target list.
        for map in [
            &mut index.derives,
            &mut index.derived_by,
            &mut index.discharges,
            &mut index.discharged_by,
            &mut index.evidences,
            &mut index.evidenced_by,
        ] {
            for targets in map.values_mut() {
                targets.sort();
            }
        }
        index
    }
}

fn push<'a>(map: &mut Multi<'a>, key: &'a RecordId, value: &'a RecordId) {
    map.entry(key).or_default().push(value);
}

/// The records `key` points at in `map`, or none.
pub(crate) fn targets<'m, 'a>(map: &'m Multi<'a>, key: &RecordId) -> &'m [&'a RecordId] {
    map.get(key).map_or(&[], Vec::as_slice)
}
