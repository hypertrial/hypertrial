//! The check and revision loops of the v2 engine, for one target and without model calls.
//!
//! - [`check`] runs every check of the network at one revision against a snapshot of that revision, judges the claims
//!   again with the status rule, and commits a new network at that revision in place of the old one.
//! - [`revise`] applies a change to the base revision's snapshot, re-stamps the base network at the changed revision,
//!   runs every check there, carries the claims over with the decision crate's identity rule, and commits the network.
//!   A change whose snapshot digest equals the base's runs nothing and writes nothing. So does a change whose revision
//!   already has a head committed from the same base: its report is rebuilt from the stored network, and it is marked
//!   `already_applied`. A head is never replaced by `revise`.
//!
//! Every verdict, status, finding, carry-over and gap comes from the `decision` and `evidence` crates. This module only
//! arranges their inputs and writes their outputs. Every check runs through the [`CheckRunner`] port, every identifier
//! comes from the store's allocator, and every symbol comes from the repository crate.
//!
//! # Which claims are never corroborated
//!
//! A claim is held observed, whatever its checks say, when any of these holds:
//!
//! - its subject does not resolve in the snapshot it is judged against (a removed or renamed symbol);
//! - carry-over reports it as an orphan (the reasons are in the report);
//! - it cites a source whose file, or whose cited lines, are not in the snapshot (listed in `missing_sources`).
//!
//! A held claim is still in the network and in the report. The first two are checked by this module; the decision crate
//! does not check them for corroboration, so the module does.
//!
//! # Symbols
//!
//! The symbols judged at a revision are the inventory of its snapshot, the subject of each claim, and each symbol a result
//! reached. At the changed revision, a symbol is `Changed` when it does not resolve there, `Same` when it does (only
//! within [`check`] and the corroboration rule, where the results are made against that snapshot), and `Unknown` when
//! the repository did not list it in a change that touched its file. See the `symbols` module docs for why `Unknown` is safe.
//!
//! # Commit
//!
//! A run commits in the order the store gives: records and logs, then the manifest, then the head. A run that fails
//! before the head moves leaves the base head in force. [`revise`] refuses to write a head that exists already.

mod checks;
mod error;
mod ledger;
mod report;
mod restamp;
mod symbols;

pub use error::ReviseError;
pub use ledger::Ledger;
pub use report::{
    CheckError, CheckReport, FaultEntry, FindingEntry, GapEntry, Identity, MissingReason,
    MissingSourceEntry, OrphanEntry, OrphanReasonEntry, ReviseReport,
};

use crate::ports::{CheckRunner, NonceSource};
use crate::store::{NetworkManifest, NetworkOrigin, Previous, RecordRef};
use hypertrial_contracts::{
    Check, CheckResult, ClaimStatus, Cost, Digest, Network, Record, RecordId, Revision, Symbol,
};
use hypertrial_decision::{
    CarryClass, Corroboration, Finding, OrphanReason, RevisionFacts, carry_findings, carry_over,
    check_succeeds, corroborate_all, succeeds_edges,
};
use hypertrial_evidence::{Gap, SymbolChanges, evidence};
use hypertrial_repository::{
    ChangeSource, FileFault, Language, Origin, RepositoryError, Snapshot, SymbolIndex, apply_change,
};
use std::collections::{BTreeMap, BTreeSet};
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
/// status rule, and commits a new network at `revision` in place of the old one. The previous run's results are replaced.
/// The manifest keeps the previous network and origin of the old one.
///
/// Fails with [`ReviseError::Base`] when `snapshot` is not the snapshot the network was made from. A cited file that is
/// not in it is listed in `missing_sources`, and its claims are held observed. A check that does not produce a result is
/// listed in `check_errors`, and its gap is in `gaps`.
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
    let network_records: Vec<Record> = network.records().cloned().collect();
    let missing = missing_sources(&network_records, snapshot);
    let missing_ids = missing_ids(&missing);
    let mut records = Vec::new();
    for record in &network_records {
        if !is_per_run(record) {
            records.push(restamp::restamp(record, revision, snapshot, &missing_ids)?);
        }
    }
    let checks = checks_of(&records);
    let round = checks::run_all(ledger, snapshot, revision, &checks, ports)?;
    records.extend(round.records);
    let held = held_claims(&records, &index, &missing);
    let universe = symbols::universe(&records, &inventory);
    let (records, corroborated) = corroborate(records, revision, &universe, &index, &held)?;
    let gaps = gaps_of(&records, revision, &universe, &inventory, &index)?;
    let digest = commit(
        ledger,
        records,
        revision,
        manifest.origin,
        manifest.snapshot_digest,
        manifest.previous,
        Head::Replace,
    )?;
    Ok(CheckReport {
        revision: revision.clone(),
        network: digest,
        check_runs: round.check_runs,
        check_errors: round.errors,
        corroborated,
        gaps,
        missing_sources: missing_entries(missing),
    })
}

/// The revision loop: applies `change` to `base`, the snapshot of `base_revision`, and commits the network at the changed
/// revision. `out` must be an empty directory for the changed tree.
///
/// - When the changed snapshot has the same digest as the base, nothing is written, no check runs and no model is called.
///   The report then names the base revision and network, and carries every claim.
/// - When the changed revision already has a head committed from this base, the same is true, and the report is rebuilt
///   from the stored network with `already_applied` set. Its `check_runs` is zero and its `check_errors` is empty, because
///   check errors are not stored. A check without a result still shows as a gap and as an orphan reason.
/// - Otherwise every check of the base network runs at the new revision, and the claims are carried over with the decision
///   crate's rule. Orphans are listed and kept in the new network.
///
/// Fails before any head moves when a check outcome is refused, the changed revision is committed from another base, or
/// an internal invariant fails. A cited file that is gone does not fail: its claims are held and listed.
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
    let base_faults = fault_entries(changed.base_faults.iter());
    let changed_faults = fault_entries(changed.changed_faults.iter());

    if changed.changed.digest() == base.digest() {
        let universe = symbols::universe(&base_records, &base_inventory);
        let gaps = gaps_of(
            &base_records,
            base_revision,
            &universe,
            &base_inventory,
            &base_index,
        )?;
        let missing = missing_sources(&base_records, &changed.changed);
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
            already_applied: true,
            missing_sources: missing_entries(missing),
            downgraded: Vec::new(),
            base_faults,
            changed_faults,
        });
    }

    let revision = revision_of(&changed.changed)?;
    if &revision == base_revision {
        return Err(ReviseError::SameRevision(revision));
    }
    let index = SymbolIndex::build(&changed.changed, ports.languages)?;
    let inventory = symbols::inventory(&index);
    let all_symbols: BTreeSet<Symbol> = base_inventory.union(&inventory).cloned().collect();
    let symbol_changes = symbols::between(
        base_revision,
        &revision,
        &changed.symbols,
        &all_symbols,
        &index,
    );
    let subjects = base_records.iter().filter_map(|record| match record {
        Record::Claim(claim) => Some(claim.subject()),
        _ => None,
    });
    let resolving = symbols::resolving(&index, subjects);
    let from_base = Previous {
        revision: base_revision.clone(),
        network: base_digest,
    };
    let missing = missing_sources(&base_records, &changed.changed);
    let missing_ids = missing_ids(&missing);

    if let Some(existing) = ledger.head(&revision)? {
        let (stored, stored_manifest) = ledger.load_network(&revision)?;
        if stored_manifest.previous.as_ref() != Some(&from_base)
            || stored_manifest.snapshot_digest != changed.changed.digest()
        {
            return Err(ReviseError::Base {
                reason: format!("revision {revision} is already committed from another base"),
            });
        }
        let records: Vec<Record> = stored.records().cloned().collect();
        let runs = runs_of(&records);
        let judged = judge(
            &base_network,
            records,
            &symbol_changes,
            resolving,
            runs,
            &[],
        )?;
        let universe = symbols::universe(&judged.records, &all_symbols);
        let gaps = gaps_of(&judged.records, &revision, &universe, &inventory, &index)?;
        let downgraded = downgraded(&base_records, &judged.records);
        return Ok(ReviseReport {
            base: base_revision.clone(),
            revision,
            network: existing,
            identity: Identity {
                previous,
                carried: judged.carried,
                orphans: judged.orphans,
                removed: judged.removed,
            },
            findings: judged.findings,
            gaps,
            check_runs: 0,
            check_errors: Vec::new(),
            model_cost: Cost::from_micro_dollars(0),
            already_applied: true,
            missing_sources: missing_entries(missing),
            downgraded,
            base_faults,
            changed_faults,
        });
    }

    let mut records = Vec::new();
    for record in &base_records {
        if !is_per_run(record) && !matches!(record, Record::Succeeds(_)) {
            records.push(restamp::restamp(
                record,
                &revision,
                &changed.changed,
                &missing_ids,
            )?);
        }
    }
    let checks = checks_of(&records);
    let round = checks::run_all(ledger, &changed.changed, &revision, &checks, ports)?;
    records.extend(round.records);

    let judged = judge(
        &base_network,
        records,
        &symbol_changes,
        resolving,
        round.runs,
        &round.errors,
    )?;
    let mut held = held_claims(&judged.records, &index, &missing);
    held.extend(judged.orphans.iter().map(|orphan| orphan.claim.clone()));
    let universe = symbols::universe(&judged.records, &all_symbols);
    let (records, _moved) = corroborate(judged.records, &revision, &universe, &index, &held)?;
    let gaps = gaps_of(&records, &revision, &universe, &inventory, &index)?;
    let downgraded = downgraded(&base_records, &records);
    let network = commit(
        ledger,
        records,
        &revision,
        origin_of(&changed.changed)?,
        changed.changed.digest(),
        Some(from_base),
        Head::Fresh,
    )?;
    Ok(ReviseReport {
        base: base_revision.clone(),
        revision,
        network,
        identity: Identity {
            previous,
            carried: judged.carried,
            orphans: judged.orphans,
            removed: judged.removed,
        },
        findings: judged.findings,
        gaps,
        check_runs: round.check_runs,
        check_errors: round.errors,
        model_cost: Cost::from_micro_dollars(0),
        already_applied: false,
        missing_sources: missing_entries(missing),
        downgraded,
        base_faults,
        changed_faults,
    })
}

/// The records of one judgement: the claims carried over, the findings and the orphans, with the `succeeds` edges rebuilt.
struct Judged {
    /// The records of the new revision, with the `succeeds` edges that carry the claims over.
    records: Vec<Record>,
    /// The claims that carried over with a correct `succeeds` edge, sorted.
    carried: Vec<RecordId>,
    /// The counted findings, from decision.
    findings: Vec<FindingEntry>,
    /// The orphans, sorted by claim.
    orphans: Vec<OrphanEntry>,
    /// The claims absent from the new network with no orphan reason, sorted.
    removed: Vec<RecordId>,
}

/// Judges the claims of `base_network` against `records` at the new revision, with decision's rules. Any `succeeds`
/// edges in `records` are replaced by the ones this judgement builds, so a stored network and a fresh one give the same
/// edges. `errors` are the checks that did not produce a result, and each orphan carries the errors of the checks it
/// names. Fails when the edges built do not verify, which would be a bug.
fn judge(
    base_network: &Network,
    records: Vec<Record>,
    symbols: &SymbolChanges,
    resolving: BTreeSet<Symbol>,
    runs: BTreeMap<RecordId, CheckResult>,
    errors: &[CheckError],
) -> Result<Judged, ReviseError> {
    let mut records: Vec<Record> = records
        .into_iter()
        .filter(|record| !matches!(record, Record::Succeeds(_)))
        .collect();
    let candidate = network_of(&records)?;
    let facts = RevisionFacts { resolving, runs };
    let carry = carry_over(base_network, &candidate, symbols, &facts)?;
    records.extend(succeeds_edges(base_network, &carry)?);
    let linked = network_of(&records)?;
    let success = check_succeeds(&linked, base_network, &carry)?;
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
                check_errors: errors
                    .iter()
                    .filter(|error| names_check(reasons, &error.check))
                    .cloned()
                    .collect(),
            }),
            CarryClass::Removed => removed.push(claim.claim.clone()),
            _ => {}
        }
    }
    Ok(Judged {
        records,
        carried: success.verified,
        findings,
        orphans,
        removed,
    })
}

/// Whether an orphan reason names `check` as not run or errored.
fn names_check(reasons: &[OrphanReason], check: &RecordId) -> bool {
    reasons.iter().any(|reason| {
        matches!(
            reason,
            OrphanReason::NotRun(id) | OrphanReason::Errored(id) if id == check
        )
    })
}

/// Whether a record belongs to one run of the checks: a result, or the edge that joins it to its check. Each run writes
/// these again, so they are never re-stamped.
fn is_per_run(record: &Record) -> bool {
    matches!(record, Record::Result(_) | Record::Evidences(_))
}

/// The result of each check, read from the `evidences` edges of a stored network. A check with no edge has no result.
fn runs_of(records: &[Record]) -> BTreeMap<RecordId, CheckResult> {
    let results: BTreeMap<&RecordId, &CheckResult> = records
        .iter()
        .filter_map(|record| match record {
            Record::Result(result) => Some((&result.common.id, result)),
            _ => None,
        })
        .collect();
    records
        .iter()
        .filter_map(|record| match record {
            Record::Evidences(edge) => results
                .get(edge.from.id())
                .map(|result| (edge.to.id().clone(), (**result).clone())),
            _ => None,
        })
        .collect()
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

/// The identifiers of the corroborated claims of `records`.
fn corroborated_ids(records: &[Record]) -> BTreeSet<RecordId> {
    records
        .iter()
        .filter_map(|record| match record {
            Record::Claim(claim) if claim.status() == ClaimStatus::Corroborated => {
                Some(claim.common.id.clone())
            }
            _ => None,
        })
        .collect()
}

/// The claims corroborated in `before` that are not corroborated in `after`, sorted.
fn downgraded(before: &[Record], after: &[Record]) -> Vec<RecordId> {
    let now = corroborated_ids(after);
    corroborated_ids(before)
        .into_iter()
        .filter(|id| !now.contains(id))
        .collect()
}

/// The sources of `records` whose file is not in `snapshot`, or whose cited lines are not in it. Each is returned with its
/// identifier, and the claims that cite it are named in its entry, sorted. A source that cannot be read for another reason
/// is `Unreadable`.
fn missing_sources(records: &[Record], snapshot: &Snapshot) -> Vec<(RecordId, MissingSourceEntry)> {
    let mut found = Vec::new();
    for record in records {
        let Record::Source(source) = record else {
            continue;
        };
        let path = source.path.to_string();
        let reason = if snapshot.file(&source.path).is_none() {
            MissingReason::FileMissing
        } else {
            match snapshot.read_source(&path, Some(source.lines)) {
                Ok(_) => continue,
                Err(RepositoryError::LinesOutOfRange { .. }) => MissingReason::LinesMissing,
                Err(_) => MissingReason::Unreadable,
            }
        };
        let mut claims: Vec<RecordId> = records
            .iter()
            .filter_map(|other| match other {
                Record::Cites(edge) if edge.to.id() == &source.common.id => {
                    Some(edge.from.id().clone())
                }
                _ => None,
            })
            .collect();
        claims.sort();
        found.push((
            source.common.id.clone(),
            MissingSourceEntry {
                path,
                reason,
                claims,
            },
        ));
    }
    found.sort_by(|a, b| a.1.cmp(&b.1));
    found
}

fn missing_ids(missing: &[(RecordId, MissingSourceEntry)]) -> BTreeSet<RecordId> {
    missing.iter().map(|(id, _)| id.clone()).collect()
}

fn missing_entries(missing: Vec<(RecordId, MissingSourceEntry)>) -> Vec<MissingSourceEntry> {
    missing.into_iter().map(|(_, entry)| entry).collect()
}

/// The claims that may not be corroborated: those citing a missing source, and those whose subject does not resolve in
/// `index`. Orphans from carry-over are added by the caller.
fn held_claims(
    records: &[Record],
    index: &SymbolIndex,
    missing: &[(RecordId, MissingSourceEntry)],
) -> BTreeSet<RecordId> {
    let mut held: BTreeSet<RecordId> = missing
        .iter()
        .flat_map(|(_, entry)| entry.claims.iter().cloned())
        .collect();
    for record in records {
        if let Record::Claim(claim) = record
            && !symbols::is_defined(index, claim.subject())
        {
            held.insert(claim.common.id.clone());
        }
    }
    held
}

/// The fault entries of `faults`, sorted.
fn fault_entries<'a>(faults: impl Iterator<Item = &'a FileFault>) -> Vec<FaultEntry> {
    let mut entries: Vec<FaultEntry> = faults
        .map(|fault| FaultEntry {
            path: fault.path.to_string(),
            line: fault.line,
            message: fault.message.clone(),
        })
        .collect();
    entries.sort();
    entries.dedup();
    entries
}

/// Applies the status rule at `revision` and returns the records with each corroborated claim replaced by its new record,
/// with the identifiers of the claims that moved. A held claim is never corroborated: its record stays observed.
fn corroborate(
    records: Vec<Record>,
    revision: &Revision,
    universe: &BTreeSet<Symbol>,
    index: &SymbolIndex,
    held: &BTreeSet<RecordId>,
) -> Result<(Vec<Record>, Vec<RecordId>), ReviseError> {
    let network = network_of(&records)?;
    let symbols = symbols::same_at(revision, universe.clone(), index);
    let outcomes = corroborate_all(&network, &network, &symbols)?;
    let mut records = records;
    let mut moved = Vec::new();
    for (id, outcome) in outcomes {
        if let Corroboration::Moved(claim) = outcome {
            if held.contains(&id) {
                continue;
            }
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

/// The gaps of the evidence of `records`, judged at `revision` against `index`. `inventory` is the symbols of the code the
/// gaps are measured against.
fn gaps_of(
    records: &[Record],
    revision: &Revision,
    universe: &BTreeSet<Symbol>,
    inventory: &BTreeSet<Symbol>,
    index: &SymbolIndex,
) -> Result<Vec<GapEntry>, ReviseError> {
    let network = network_of(records)?;
    let symbols = symbols::same_at(revision, universe.clone(), index);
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

/// Whether [`commit`] may replace the head of its revision. [`check`] replaces its own head. [`revise`] never does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Head {
    /// The head of the revision may already exist and is replaced.
    Replace,
    /// The head of the revision must not exist yet.
    Fresh,
}

/// Stores the records and the manifest that names them, then moves the head of `revision` to it. Every record is stored
/// before the manifest, and the manifest before the head. With [`Head::Fresh`], a head that exists when the commit starts
/// is refused before anything is written, and the head is not moved.
fn commit(
    ledger: &dyn Ledger,
    records: Vec<Record>,
    revision: &Revision,
    origin: NetworkOrigin,
    snapshot_digest: Digest,
    previous: Option<Previous>,
    head: Head,
) -> Result<Digest, ReviseError> {
    if head == Head::Fresh && ledger.head(revision)?.is_some() {
        return Err(ReviseError::Base {
            reason: format!("revision {revision} already has a head; it is not replaced"),
        });
    }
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
