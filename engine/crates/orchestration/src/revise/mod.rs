//! The check and revision loops of the v2 engine, for one target and without model calls.
//!
//! - [`check`] runs every check of the network at one revision against a snapshot of that revision, judges the claims
//!   again with the status rule, and commits a new network at that revision.
//! - [`revise`] applies a change to the base revision's snapshot, re-stamps the base network at the changed revision,
//!   runs every check there, carries the claims over with the decision crate's identity rule, and commits the network.
//!
//! Every verdict, status, finding, carry-over and gap comes from the `decision` and `evidence` crates. This module only
//! arranges their inputs and writes their outputs. Every check runs through the [`CheckRunner`]
//! port and every symbol comes from the repository crate, so the loops are deterministic given their ports.
//!
//! A run commits in the order the store gives: records and logs, then the manifest, then the head. A run that fails
//! before the head moves leaves the base head in force.

mod checks;
mod error;
mod ledger;
mod report;
mod restamp;
mod symbols;

pub use error::ReviseError;
pub use ledger::Ledger;
pub use report::{
    CheckError, CheckReport, FindingEntry, GapEntry, Identity, OrphanEntry, OrphanReasonEntry,
    ReviseReport,
};

use crate::ports::{CheckRunner, NonceSource};
use crate::store::{NetworkManifest, NetworkOrigin, Previous, RecordRef};
use hypertrial_contracts::{Check, Cost, Digest, Network, Record, RecordId, Revision, Symbol};
use hypertrial_decision::{
    CarryClass, Corroboration, Finding, OrphanReason, RevisionFacts, carry_findings, carry_over,
    check_succeeds, corroborate_all, succeeds_edges,
};
use hypertrial_evidence::{Gap, evidence};
use hypertrial_repository::{ChangeSource, Language, Origin, Snapshot, SymbolIndex, apply_change};
use std::collections::BTreeSet;
use std::path::Path;

/// The ports a loop uses besides the store.
pub struct Ports<'a> {
    /// Runs checks.
    pub runner: &'a dyn CheckRunner,
    /// Gives each check run its nonce.
    pub nonces: &'a dyn NonceSource,
    /// The languages of the target, which index its code.
    pub languages: &'a [&'a dyn Language],
}

/// The check loop: runs every check of the network at `revision` against `snapshot`, judges the claims again with the
/// status rule, and commits a new network at `revision` in place of the old one. The previous run's results are replaced,
/// and the manifest keeps the previous network, origin and snapshot digest of the old one.
///
/// Fails with [`ReviseError::Base`] when `snapshot` is not the snapshot the network was made from. A check that does not
/// run is listed in the report and has no result.
pub fn check(
    ledger: &dyn Ledger,
    revision: &Revision,
    snapshot: &Snapshot,
    ports: &Ports<'_>,
) -> Result<CheckReport, ReviseError> {
    let (network, manifest) = ledger.load_network(revision)?;
    if snapshot.digest() != manifest.snapshot_digest {
        return Err(ReviseError::Base {
            reason: format!("the snapshot is not the one revision {revision} was made from"),
        });
    }
    let index = SymbolIndex::build(snapshot, ports.languages)?;
    let inventory = symbols::inventory(&index);
    let mut records = Vec::new();
    for record in network.records() {
        if !is_per_run(record) {
            records.push(restamp::restamp(record, revision, snapshot)?);
        }
    }
    let checks = checks_of(&records);
    let round = checks::run_all(ledger, snapshot, revision, &checks, ports)?;
    records.extend(round.records);
    let universe = symbols::universe(&records, &inventory);
    let (records, corroborated) = corroborate(records, revision, &universe)?;
    let gaps = gaps_of(&records, revision, &universe, &inventory)?;
    let digest = commit(
        ledger,
        records,
        revision,
        manifest.origin,
        manifest.snapshot_digest,
        manifest.previous,
    )?;
    Ok(CheckReport {
        revision: revision.clone(),
        network: digest,
        check_runs: round.check_runs,
        check_errors: round.errors,
        corroborated,
        gaps,
    })
}

/// The revision loop: applies `change` to `base`, the snapshot of `base_revision`, and commits the network at the changed
/// revision. `out` must be an empty directory for the changed tree.
///
/// When the changed snapshot has the same digest as the base, nothing is written, no check runs and no model is called.
/// The report then names the base revision and network, and carries every claim.
///
/// Otherwise every check of the base network runs at the new revision, and the claims are carried over with the decision
/// crate's rule. Orphans are listed and kept in the new network. Fails before any head moves when a check outcome is
/// refused, a cited file is gone, or an internal invariant fails.
pub fn revise(
    ledger: &dyn Ledger,
    base_revision: &Revision,
    base: &Snapshot,
    change: ChangeSource<'_>,
    out: &Path,
    ports: &Ports<'_>,
) -> Result<ReviseReport, ReviseError> {
    let (base_network, base_manifest) = ledger.load_network(base_revision)?;
    let base_digest = ledger
        .head(base_revision)?
        .ok_or_else(|| ReviseError::Base {
            reason: format!("revision {base_revision} has no head"),
        })?;
    if base.digest() != base_manifest.snapshot_digest {
        return Err(ReviseError::Base {
            reason: format!("the snapshot is not the one revision {base_revision} was made from"),
        });
    }
    let changed = apply_change(base, change, out, ports.languages)?;
    let base_index = SymbolIndex::build(base, ports.languages)?;
    let base_inventory = symbols::inventory(&base_index);
    let base_records: Vec<Record> = base_network.records().cloned().collect();
    let previous = claim_ids(&base_records);

    if changed.changed.digest() == base.digest() {
        let universe = symbols::universe(&base_records, &base_inventory);
        let gaps = gaps_of(&base_records, base_revision, &universe, &base_inventory)?;
        return Ok(ReviseReport {
            base: base_revision.clone(),
            revision: base_revision.clone(),
            network: base_digest,
            identity: Identity {
                previous: previous.clone(),
                carried: previous,
                orphans: Vec::new(),
                removed: Vec::new(),
            },
            findings: Vec::new(),
            gaps,
            check_runs: 0,
            check_errors: Vec::new(),
            model_cost: Cost::from_micro_dollars(0),
        });
    }

    let revision = revision_of(&changed.changed)?;
    if &revision == base_revision {
        return Err(ReviseError::SameRevision(revision));
    }
    let index = SymbolIndex::build(&changed.changed, ports.languages)?;
    let inventory = symbols::inventory(&index);
    let all_symbols: BTreeSet<Symbol> = base_inventory.union(&inventory).cloned().collect();
    let symbol_changes = symbols::between(base_revision, &revision, &changed.symbols, &all_symbols);
    let subjects = base_records.iter().filter_map(|record| match record {
        Record::Claim(claim) => Some(claim.subject()),
        _ => None,
    });
    let resolving = symbols::resolving(&index, subjects);

    let mut records = Vec::new();
    for record in &base_records {
        if !is_per_run(record) && !matches!(record, Record::Succeeds(_)) {
            records.push(restamp::restamp(record, &revision, &changed.changed)?);
        }
    }
    let checks = checks_of(&records);
    let checks::Round {
        records: run_records,
        runs,
        check_runs,
        errors,
    } = checks::run_all(ledger, &changed.changed, &revision, &checks, ports)?;
    records.extend(run_records);

    let candidate = network_of(&records)?;
    let facts = RevisionFacts { resolving, runs };
    let carry = carry_over(&base_network, &candidate, &symbol_changes, &facts)?;
    records.extend(succeeds_edges(&base_network, &carry)?);

    let linked = network_of(&records)?;
    let success = check_succeeds(&linked, &base_network, &carry)?;
    if !success.discrepancies.is_empty() {
        return Err(ReviseError::Internal(format!(
            "the succeeds edges do not match the carry-over: {:?}",
            success.discrepancies
        )));
    }

    let findings = carry_findings(&carry)
        .into_iter()
        .map(|finding| match finding {
            Finding::BehaviorChanged { claim, checks } => {
                Ok(FindingEntry::BehaviorChanged { claim, checks })
            }
            _ => Err(ReviseError::Internal(
                "a finding kind this loop does not know".to_owned(),
            )),
        })
        .collect::<Result<Vec<_>, _>>()?;

    let universe = symbols::universe(&records, &all_symbols);
    let (records, _moved) = corroborate(records, &revision, &universe)?;
    let gaps = gaps_of(&records, &revision, &universe, &inventory)?;

    let mut orphans = Vec::new();
    let mut removed = Vec::new();
    for claim in carry.claims() {
        match &claim.class {
            CarryClass::Orphaned(reasons) => orphans.push(OrphanEntry {
                claim: claim.claim.clone(),
                subject: claim.subject.clone(),
                reasons: reasons
                    .iter()
                    .map(orphan_reason)
                    .collect::<Result<_, _>>()?,
                behavior_changed: claim.behavior_changed.clone(),
            }),
            CarryClass::Removed => removed.push(claim.claim.clone()),
            _ => {}
        }
    }

    let network = commit(
        ledger,
        records,
        &revision,
        origin_of(&changed.changed)?,
        changed.changed.digest(),
        Some(Previous {
            revision: base_revision.clone(),
            network: base_digest,
        }),
    )?;
    Ok(ReviseReport {
        base: base_revision.clone(),
        revision,
        network,
        identity: Identity {
            previous,
            carried: success.verified,
            orphans,
            removed,
        },
        findings,
        gaps,
        check_runs,
        check_errors: errors,
        model_cost: Cost::from_micro_dollars(0),
    })
}

/// Whether a record belongs to one run of the checks: a result, or the edge that joins it to its check. Each run writes
/// these again, so they are never re-stamped.
fn is_per_run(record: &Record) -> bool {
    matches!(record, Record::Result(_) | Record::Evidences(_))
}

/// The checks of `records`, sorted by identifier.
fn checks_of(records: &[Record]) -> Vec<Check> {
    let mut checks: Vec<Check> = records
        .iter()
        .filter_map(|record| match record {
            Record::Check(check) => Some(check.clone()),
            _ => None,
        })
        .collect();
    checks.sort_by(|a, b| a.common.id.cmp(&b.common.id));
    checks
}

/// The identifiers of the claims of `records`, sorted.
fn claim_ids(records: &[Record]) -> Vec<RecordId> {
    let mut ids: Vec<RecordId> = records
        .iter()
        .filter_map(|record| match record {
            Record::Claim(claim) => Some(claim.common.id.clone()),
            _ => None,
        })
        .collect();
    ids.sort();
    ids
}

/// Applies the status rule at `revision` and returns the records with each corroborated claim replaced by its new
/// record, with the identifiers of the claims that moved. The rule reads the results of `records`, all at `revision`.
fn corroborate(
    records: Vec<Record>,
    revision: &Revision,
    universe: &BTreeSet<Symbol>,
) -> Result<(Vec<Record>, Vec<RecordId>), ReviseError> {
    let network = network_of(&records)?;
    let symbols = symbols::same_at(revision, universe.clone());
    let outcomes = corroborate_all(&network, &network, &symbols)?;
    let mut records = records;
    let mut moved = Vec::new();
    for (id, outcome) in outcomes {
        if let Corroboration::Moved(claim) = outcome {
            for record in records.iter_mut() {
                if record.id() == &id {
                    *record = Record::Claim(*claim.clone());
                }
            }
            moved.push(id);
        }
    }
    Ok((records, moved))
}

/// The gaps of the evidence of `records`, judged at `revision`. `inventory` is the symbols of the code the gaps are
/// measured against.
fn gaps_of(
    records: &[Record],
    revision: &Revision,
    universe: &BTreeSet<Symbol>,
    inventory: &BTreeSet<Symbol>,
) -> Result<Vec<GapEntry>, ReviseError> {
    let network = network_of(records)?;
    let symbols = symbols::same_at(revision, universe.clone());
    let view = evidence(&network, &network, &symbols, inventory)?;
    view.gaps.iter().map(gap_entry).collect()
}

fn gap_entry(gap: &Gap) -> Result<GapEntry, ReviseError> {
    Ok(match gap {
        Gap::UnreachedSymbol(symbol) => GapEntry::UnreachedSymbol {
            symbol: symbol.clone(),
        },
        Gap::ObligationWithoutCheck(id) => GapEntry::ObligationWithoutCheck { id: id.clone() },
        Gap::CheckWithoutResult(id) => GapEntry::CheckWithoutResult { id: id.clone() },
        Gap::ClaimWithoutObligation(id) => GapEntry::ClaimWithoutObligation { id: id.clone() },
        _ => {
            return Err(ReviseError::Internal(
                "a gap kind this loop does not know".to_owned(),
            ));
        }
    })
}

fn orphan_reason(reason: &OrphanReason) -> Result<OrphanReasonEntry, ReviseError> {
    Ok(match reason {
        OrphanReason::SubjectUnresolved => OrphanReasonEntry::SubjectUnresolved,
        OrphanReason::NotRun(check) => OrphanReasonEntry::NotRun {
            check: check.clone(),
        },
        OrphanReason::Errored(check) => OrphanReasonEntry::Errored {
            check: check.clone(),
        },
        _ => {
            return Err(ReviseError::Internal(
                "an orphan reason this loop does not know".to_owned(),
            ));
        }
    })
}

/// Stores the records and the manifest that names them, then moves the head of `revision` to it. Every record is stored
/// before the manifest, and the manifest before the head.
fn commit(
    ledger: &dyn Ledger,
    records: Vec<Record>,
    revision: &Revision,
    origin: NetworkOrigin,
    snapshot_digest: Digest,
    previous: Option<Previous>,
) -> Result<Digest, ReviseError> {
    let mut refs = Vec::with_capacity(records.len());
    for record in &records {
        let digest = ledger.put_record(record)?;
        refs.push(RecordRef {
            id: record.id().clone(),
            digest,
        });
    }
    refs.sort_by(|a, b| a.id.cmp(&b.id));
    let manifest = NetworkManifest {
        revision: revision.clone(),
        origin,
        snapshot_digest,
        previous,
        records: refs,
        reused_results: Vec::new(),
    };
    let digest = ledger.write_network(&manifest)?;
    ledger.set_head(revision, &digest)?;
    Ok(digest)
}

/// The network of `records`, checked by the contracts rules.
fn network_of(records: &[Record]) -> Result<Network, ReviseError> {
    Network::new(records.to_vec()).map_err(|error| ReviseError::Contracts(error.to_string()))
}

/// The revision a snapshot is at: its commit, or for a directory, its snapshot digest.
fn revision_of(snapshot: &Snapshot) -> Result<Revision, ReviseError> {
    match snapshot.origin() {
        Origin::Commit(revision) => Ok(revision.clone()),
        Origin::Directory => Revision::new(&snapshot.digest().to_string())
            .map_err(|error| ReviseError::Contracts(error.to_string())),
        _ => Err(ReviseError::Internal(
            "a snapshot origin this loop does not know".to_owned(),
        )),
    }
}

fn origin_of(snapshot: &Snapshot) -> Result<NetworkOrigin, ReviseError> {
    match snapshot.origin() {
        Origin::Commit(_) => Ok(NetworkOrigin::Commit),
        Origin::Directory => Ok(NetworkOrigin::Directory),
        _ => Err(ReviseError::Internal(
            "a snapshot origin this loop does not know".to_owned(),
        )),
    }
}
