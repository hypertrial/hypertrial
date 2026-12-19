//! Stage S6: status and the network. No model is called. Claims are written `observed` by S1, so this stage only calls
//! the decision crate's status rule, which moves the claims it corroborates. The network is validated, its records are
//! stored, its manifest is written, and HEAD moves to it.

use super::inventory::Inventory;
use super::state::State;
use super::{BuildError, Run, Step};
use crate::store::{NetworkManifest, NetworkOrigin, RecordRef};
use hypertrial_contracts::{Digest, Network, Record, Symbol};
use hypertrial_decision::{Corroboration, corroborate_all};
use hypertrial_evidence::{SymbolChange, SymbolChanges};
use std::collections::BTreeMap;

/// Moves the claims, writes the network and moves HEAD to it. Returns the network's digest.
pub(crate) fn finish(run: &mut Run<'_>, inventory: &Inventory, state: &mut State) -> Step<Digest> {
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
    };
    let digest = run.store.write_network(&manifest)?;
    run.store.set_head(&run.revision, &digest)?;
    Ok(digest)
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
