//! Stage S6: status and the network. No model is called. Claims are written `observed` by S1, so this stage calls the
//! decision crate's status rule for a fresh build, which moves the claims it corroborates and holds back the rest. The
//! network is validated, its records are stored, its manifest is written, and HEAD moves to it.

use super::inventory::Inventory;
use super::state::{HeldClaim, State};
use super::{BuildError, Halt, Run, Step};
use crate::store::{NetworkManifest, NetworkOrigin, RecordRef};
use hypertrial_contracts::{Digest, Network, Record, Symbol};
use hypertrial_decision::{Corroboration, Hold, corroborate_built};
use hypertrial_repository::Resolution;
use std::collections::BTreeSet;

/// Moves the claims, writes the network and moves HEAD to it. Returns the network's digest.
pub(crate) fn finish(run: &mut Run<'_>, inventory: &Inventory, state: &mut State) -> Step<Digest> {
    let network = network_of(state)?;
    let resolving = resolving(inventory, state);
    let outcomes =
        corroborate_built(&network, &network, &resolving).map_err(BuildError::Decision)?;
    let mut corroborated = 0_u64;
    for (id, outcome) in outcomes {
        match outcome {
            Corroboration::Moved(claim) => {
                state.records.insert(id, Record::Claim(*claim));
                corroborated += 1;
            }
            Corroboration::Stays(holds) => state.holds.push(HeldClaim {
                claim: id,
                reasons: holds.iter().map(describe).collect(),
            }),
            Corroboration::Lapsed { .. } | Corroboration::Orphaned { .. } => {
                return Err(Halt::Failed(BuildError::Invariant(format!(
                    "claim {id} lapsed or was orphaned in a fresh build"
                ))));
            }
            _ => {
                return Err(Halt::Failed(BuildError::Invariant(format!(
                    "claim {id} has an outcome this build does not know"
                ))));
            }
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

/// The claims' subjects that resolve to a definition in the snapshot's symbol index, at the revision being built.
fn resolving(inventory: &Inventory, state: &State) -> BTreeSet<Symbol> {
    state
        .records
        .values()
        .filter_map(|record| match record {
            Record::Claim(claim) => Some(claim.subject().clone()),
            _ => None,
        })
        .filter(|subject| matches!(inventory.index.resolve(subject), Resolution::Defined(_)))
        .collect()
}

/// A hold, in words for the report.
fn describe(hold: &Hold) -> String {
    match hold {
        Hold::NotObserved(status) => format!("the claim is {status:?}, not observed"),
        Hold::NoObligations => "the claim derives no obligation".to_owned(),
        Hold::Obligation { obligation, block } => {
            format!("obligation {obligation} has no accepted chain: {block:?}")
        }
        Hold::CheckFailed { check } => format!("check {check} failed at this revision"),
        Hold::SubjectUnresolved => "the subject does not resolve at this revision".to_owned(),
        _ => format!("{hold:?}"),
    }
}
