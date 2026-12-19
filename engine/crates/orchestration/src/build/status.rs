//! Stage S6: status and the network. No model is called. A claim with a written result moves from `proposed` to
//! `observed`. The decision crate's status rule then moves the claims it corroborates. The network is validated, its
//! records are stored, its manifest is written, and HEAD moves to it.

use super::inventory::Inventory;
use super::state::State;
use super::{BuildError, Run, Step};
use crate::store::{NetworkManifest, NetworkOrigin, RecordRef};
use hypertrial_contracts::{Claim, ClaimStatus, Digest, Network, Record, RecordId, Symbol};
use hypertrial_decision::{Corroboration, corroborate_all};
use hypertrial_evidence::{SymbolChange, SymbolChanges};
use std::collections::{BTreeMap, BTreeSet};

/// Moves the claims, writes the network and moves HEAD to it. Returns the network's digest.
pub(crate) fn finish(run: &mut Run<'_>, inventory: &Inventory, state: &mut State) -> Step<Digest> {
    observe(state)?;
    let network = network_of(state)?;
    let symbols = unchanged_symbols(inventory, state);
    let outcomes = corroborate_all(&network, &network, &symbols).map_err(BuildError::Decision)?;
    let mut corroborated = 0_u64;
    for (id, outcome) in outcomes {
        if let Corroboration::Moved(claim) = outcome {
            state.records.insert(id, Record::Claim(*claim));
            corroborated += 1;
        }
    }
    state.count("claims.corroborated", corroborated);
    // The network is validated again with its final statuses before anything is stored.
    network_of(state)?;
    let mut refs = Vec::with_capacity(state.records.len());
    for record in state.records.values() {
        run.store.put_record(record)?;
        refs.push(RecordRef {
            id: record.id().clone(),
            digest: record.digest()?,
        });
    }
    let manifest = NetworkManifest {
        revision: run.revision.clone(),
        origin: NetworkOrigin::Commit,
        snapshot_digest: inventory.snapshot.digest(),
        previous: None,
        records: refs,
        reused_results: Vec::new(),
    };
    let digest = run.store.write_network(&manifest)?;
    run.store.set_head(&run.revision, &digest)?;
    Ok(digest)
}

/// Moves each claim that has a written result from `proposed` to `observed`. A claim has a result when one of its
/// obligations is discharged by a check that was written.
fn observe(state: &mut State) -> Step<()> {
    let mut check_of_obligation: BTreeMap<RecordId, RecordId> = BTreeMap::new();
    let mut evidenced: BTreeSet<RecordId> = BTreeSet::new();
    let mut claim_of_obligation: BTreeMap<RecordId, RecordId> = BTreeMap::new();
    for record in state.records.values() {
        match record {
            Record::Discharges(edge) => {
                check_of_obligation.insert(edge.from.id().clone(), edge.to.id().clone());
            }
            Record::Evidences(edge) => {
                evidenced.insert(edge.to.id().clone());
            }
            Record::Derives(edge) => {
                claim_of_obligation.insert(edge.to.id().clone(), edge.from.id().clone());
            }
            _ => {}
        }
    }
    let observed: BTreeSet<RecordId> = evidenced
        .iter()
        .filter_map(|check| check_of_obligation.get(check))
        .filter_map(|obligation| claim_of_obligation.get(obligation))
        .cloned()
        .collect();
    for id in observed {
        let Some(Record::Claim(claim)) = state.records.get(&id) else {
            continue;
        };
        if claim.status() != ClaimStatus::Proposed {
            continue;
        }
        let moved = Claim::new(
            claim.common.clone(),
            claim.subject().clone(),
            claim.basis(),
            ClaimStatus::Observed,
            claim.statement().clone(),
        )?;
        state.records.insert(id, Record::Claim(moved));
    }
    Ok(())
}

/// The network of the state's records, validated.
fn network_of(state: &State) -> Step<Network> {
    Ok(Network::new(state.records.values().cloned().collect())?)
}

/// Every symbol of the snapshot, and every claim's subject, is unchanged: the build is at one revision, so nothing has
/// changed since the network was made.
fn unchanged_symbols(inventory: &Inventory, state: &State) -> SymbolChanges {
    let mut states: BTreeMap<Symbol, SymbolChange> = BTreeMap::new();
    for definition in inventory.index.definitions() {
        states.insert(definition.symbol.clone(), SymbolChange::Same);
    }
    for record in state.records.values() {
        if let Record::Claim(claim) = record {
            states.insert(claim.subject().clone(), SymbolChange::Same);
        }
    }
    SymbolChanges::new(
        inventory.revision.clone(),
        inventory.revision.clone(),
        states,
    )
}
