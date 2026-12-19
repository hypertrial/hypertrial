//! The chains of one network, indexed once per call: claim to obligation to check to result, and the `succeeds` edge
//! that names each claim's previous revision. No function re-indexes the network per claim.

use hypertrial_contracts::{CheckResult, Claim, EdgeKind, Network, Record, RecordId, Revision};
use std::collections::{BTreeMap, BTreeSet};

/// The chains of a network. Every list is sorted by identifier.
#[derive(Debug)]
pub(crate) struct Chains<'a> {
    pub(crate) claims: BTreeMap<&'a RecordId, &'a Claim>,
    pub(crate) checks: BTreeSet<&'a RecordId>,
    obligations_of: BTreeMap<&'a RecordId, Vec<&'a RecordId>>,
    checks_of: BTreeMap<&'a RecordId, Vec<&'a RecordId>>,
    results_of: BTreeMap<&'a RecordId, Vec<&'a CheckResult>>,
    /// New claim to the revision its `succeeds` edge names.
    succeeds_from: BTreeMap<&'a RecordId, &'a Revision>,
}

impl<'a> Chains<'a> {
    pub(crate) fn new(network: &'a Network) -> Self {
        let mut chains = Chains {
            claims: BTreeMap::new(),
            checks: BTreeSet::new(),
            obligations_of: BTreeMap::new(),
            checks_of: BTreeMap::new(),
            results_of: BTreeMap::new(),
            succeeds_from: BTreeMap::new(),
        };
        let mut results: BTreeMap<&RecordId, &CheckResult> = BTreeMap::new();
        let mut discharge_pairs: Vec<(&RecordId, &RecordId)> = Vec::new();
        let mut evidence_pairs: Vec<(&RecordId, &RecordId)> = Vec::new();
        for record in network.records() {
            match record {
                Record::Claim(claim) => {
                    chains.claims.insert(record.id(), claim);
                }
                Record::Check(_) => {
                    chains.checks.insert(record.id());
                }
                Record::Result(result) => {
                    results.insert(record.id(), result);
                }
                Record::Succeeds(edge) => {
                    chains
                        .succeeds_from
                        .insert(edge.from.id(), &edge.to_revision);
                }
                _ => {}
            }
            if let Some(ends) = record.endpoints() {
                match ends.edge {
                    EdgeKind::Derives => chains
                        .obligations_of
                        .entry(ends.from)
                        .or_default()
                        .push(ends.to),
                    EdgeKind::Discharges => discharge_pairs.push((ends.from, ends.to)),
                    EdgeKind::Evidences => evidence_pairs.push((ends.from, ends.to)),
                    _ => {}
                }
            }
        }
        for (check, obligation) in discharge_pairs {
            chains.checks_of.entry(obligation).or_default().push(check);
        }
        for (result, check) in evidence_pairs {
            if let Some(&record) = results.get(result) {
                chains.results_of.entry(check).or_default().push(record);
            }
        }
        for list in chains
            .obligations_of
            .values_mut()
            .chain(chains.checks_of.values_mut())
        {
            list.sort();
        }
        for list in chains.results_of.values_mut() {
            list.sort_by(|a, b| a.common.id.cmp(&b.common.id));
        }
        chains
    }

    /// The obligations a claim derives, sorted.
    pub(crate) fn obligations(&self, claim: &RecordId) -> &[&'a RecordId] {
        self.obligations_of.get(claim).map_or(&[], Vec::as_slice)
    }

    /// The checks that discharge an obligation, sorted.
    pub(crate) fn checks(&self, obligation: &RecordId) -> &[&'a RecordId] {
        self.checks_of.get(obligation).map_or(&[], Vec::as_slice)
    }

    /// The checks that discharge any obligation a claim derives, sorted and without repeats.
    pub(crate) fn checks_of_claim(&self, claim: &RecordId) -> BTreeSet<&'a RecordId> {
        self.obligations_of
            .get(claim)
            .into_iter()
            .flatten()
            .flat_map(|obligation| {
                self.checks_of
                    .get(obligation)
                    .into_iter()
                    .flatten()
                    .copied()
            })
            .collect()
    }

    /// The results that evidence a check, sorted by identifier.
    pub(crate) fn results(&self, check: &RecordId) -> &[&'a CheckResult] {
        self.results_of.get(check).map_or(&[], Vec::as_slice)
    }

    /// The revision a claim was inferred at: the revision its `succeeds` edge names if it has one, otherwise its own.
    pub(crate) fn inferred_from(&self, claim: &RecordId) -> Option<&'a Revision> {
        let record = self.claims.get(claim)?;
        Some(
            self.succeeds_from
                .get(claim)
                .copied()
                .unwrap_or(&record.common.revision),
        )
    }
}
