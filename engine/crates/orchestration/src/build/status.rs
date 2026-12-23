//! Stage S6: status and the network. No model is called. Claims are written `observed` by S1, so [`judge`] calls the
//! decision crate's status rule for a fresh build, which moves the claims it corroborates and holds back the rest. The
//! search and the missing claims come after it, so [`commit`] runs last: it stores the network, writes its manifest, and
//! moves HEAD to it.

use super::inventory::Inventory;
use super::state::{HeldClaim, State};
use super::{BuildError, Halt, Run, Step};
use crate::store::{NetworkManifest, NetworkOrigin, RecordRef};
use crate::validate::subjects::{TOO_MANY_HOPS_WORDS, dynamic_module_words};
use hypertrial_contracts::{Digest, Network, Record, Symbol};
use hypertrial_decision::{Ambiguity, Corroboration, Hold, corroborate_built};
use hypertrial_repository::Resolution;
use std::collections::BTreeSet;

/// Moves the claims the status rule corroborates, and holds back the rest. Nothing is written.
pub(crate) fn judge(inventory: &Inventory, state: &mut State) -> Step<()> {
    let network = network_of(state)?;
    let resolving = resolving(inventory, state);
    // A build has no base, so only a counting failure holds a claim (O76).
    let outcomes =
        corroborate_built(&network, &network, &resolving, false).map_err(BuildError::Decision)?;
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
    Ok(())
}

/// Writes the network of the state, moves HEAD to it, and returns its digest. A completed run writes nothing, and checks
/// that its rebuilt network is the one it recorded.
pub(crate) fn commit(run: &mut Run<'_>, inventory: &Inventory, state: &State) -> Step<Digest> {
    // The network is validated with its final statuses before anything is stored.
    network_of(state)?;
    let head = run.store.head(&run.revision)?;
    let mut refs = Vec::with_capacity(state.records.len());
    for record in state.records.values() {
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
    let digest = Digest::of_bytes(&manifest.canonical_bytes()?);
    // A head names one network. The build refuses before it allocates a run when the revision has a head (see `build`), so
    // this guards only a head that appears while the build runs: the run's own logs remain, but no network is stored and
    // no head moves. A run that makes the network at the head writes nothing more.
    if let Some(head) = head {
        if head != digest {
            return Err(Halt::Failed(BuildError::HeadMoved {
                revision: run.revision.clone(),
                head,
                network: Some(digest),
            }));
        }
        if run.index.complete().is_none() {
            return Ok(digest);
        }
    }
    if let Some(done) = run.index.complete() {
        // A completed run is not written again. Its network is rebuilt from its logs, and it must be the one it recorded.
        if done != digest {
            return Err(Halt::Failed(BuildError::Invariant(format!(
                "the completed run's network is {digest}, not the {done} it recorded"
            ))));
        }
        return Ok(digest);
    }
    for record in state.records.values() {
        run.store.put_record(record)?;
    }
    let written = run.store.write_network(&manifest)?;
    run.store.set_head(&run.revision, &written)?;
    Ok(written)
}

/// The network of the state's records, validated.
fn network_of(state: &State) -> Step<Network> {
    Ok(Network::new(state.records.values().cloned().collect())?)
}

/// The claims' subjects that resolve to a definition in the snapshot's symbol index, at the revision being built.
///
/// A claim's subject is always in this set when the claim reaches the state. S1 accepts a subject only when it resolves to
/// one definition that is not a module (`validate::subjects::subject`), against the index this stage reads. So
/// `Hold::SubjectUnresolved` cannot arise through `build`, though the decision rule still checks it.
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
        Hold::SubjectAmbiguous(cause) => {
            format!(
                "the subject is ambiguous at this revision: {}",
                ambiguity(cause)
            )
        }
        _ => format!("{hold:?}"),
    }
}

/// Why a subject is ambiguous, in words for the report.
fn ambiguity(cause: &Ambiguity) -> String {
    match cause {
        Ambiguity::DynamicModule { path } => dynamic_module_words(path),
        Ambiguity::TooManyHops => TOO_MANY_HOPS_WORDS.to_owned(),
        _ => format!("{cause:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hypertrial_contracts::RelPath;
    use hypertrial_decision::Ambiguity;

    #[test]
    fn a_hold_names_an_ambiguous_subject_and_its_cause() {
        let module = RelPath::new("pkg/__init__.py").expect("a path");
        assert_eq!(
            describe(&Hold::SubjectAmbiguous(Ambiguity::DynamicModule {
                path: module
            })),
            "the subject is ambiguous at this revision: pkg/__init__.py may bind it through a star import or __getattr__"
        );
        assert_eq!(
            describe(&Hold::SubjectAmbiguous(Ambiguity::TooManyHops)),
            "the subject is ambiguous at this revision: its re-exports are too long or cyclic to follow"
        );
    }

    #[test]
    fn a_miss_is_still_described_as_unresolved() {
        assert_eq!(
            describe(&Hold::SubjectUnresolved),
            "the subject does not resolve at this revision"
        );
    }
}
