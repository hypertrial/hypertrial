//! The check and revision loops of the v2 engine, for one target and without model calls.
//!
//! - [`check`] runs every check of one network against a snapshot of its own revision, judges its claims with the
//!   status rule (`corroborate_built`), and commits the network at that revision in place of the old one. It refuses a
//!   revision that a stored network names as its previous.
//! - [`revise`] applies a change to the base revision's snapshot, re-stamps the base network at the changed revision, runs
//!   every check there, carries the claims over, judges them with the status rule (`corroborate_all`), and commits the
//!   network. A change whose snapshot digest equals the base's runs nothing and writes nothing. A change whose revision
//!   already has a head from the same base runs nothing either: its report is recomputed from the stored results, and it is
//!   marked `already_applied`. A head is never replaced by `revise`.
//!
//! Every verdict, status, orphan, finding and gap comes from the `decision` and `evidence` crates. This module arranges
//! their inputs and writes the records they return, as they return them. Every check runs through the [`CheckRunner`]
//! port, and every identifier comes from the store's allocator.
//!
//! # What decides a status
//!
//! Decision's `corroborate_all` and `corroborate_built` return one outcome per claim, and the loop writes it:
//!
//! - `Moved`: corroborated at the judged revision.
//! - `Stays`: not corroborated and left as it was (an `observed` claim held back, or a `proposed` one).
//! - `Lapsed`: a corroborated claim that no longer qualifies, written `observed`. The report lists these as `downgraded`.
//! - `Orphaned`: an orphan of carry-over, written `observed` (or with its status unchanged when it was `proposed`). It is
//!   listed in `identity.orphans` with its reasons, and it is never corroborated.
//!
//! The holds a claim can have are decision's: a failed check, an unresolved subject, an obligation without an accepted
//! chain, or no obligation. Decision has no hold for a cited source that is missing. Such a claim is judged on its checks
//! like any other, and `missing_sources` lists it so the owner can see it (open decision O24).
//!
//! # Symbols
//!
//! The change from the base to the new revision is given to `carry_over`, as decision's contract names it: the symbol
//! states go from the base revision to the new one. The status rule judges the new network against itself, so
//! `corroborate_all` and the gaps get the states from the new revision to itself. A symbol there is `Same` when it
//! resolves and `Changed` when it does not. See the `symbols` module docs for why `Unknown` is safe.
//!
//! # Commit
//!
//! A run commits in the order the store gives: records and logs, then the manifest, then the head. A run that fails before
//! the head moves leaves the base head in force. [`revise`] refuses to write a head that exists already. [`check`] refuses
//! a head that a stored network names as its previous.

mod checks;
mod error;
mod ledger;
mod report;
mod restamp;
mod symbols;

pub use error::ReviseError;
pub use ledger::Ledger;
pub use report::{
    AmbiguityEntry, CheckError, CheckReport, FaultEntry, FindingEntry, GapEntry, Identity,
    MissingReason, MissingSourceEntry, OrphanEntry, OrphanReasonEntry, ReviseReport,
};

use crate::ports::{CheckRunner, NonceSource};
use crate::report::EngineReport;
use crate::store::{NetworkManifest, NetworkOrigin, Previous, RecordRef};
use hypertrial_contracts::{
    Check, CheckResult, Claim, Cost, Digest, Network, Obligation, Record, RecordId, Revision,
    Symbol,
};
use hypertrial_decision::{
    Ambiguity, CarryClass, Corroboration, Finding, OrphanReason, RevisionFacts, carry_findings,
    carry_over, check_succeeds, corroborate_all, corroborate_built, succeeds_edges,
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

/// The check loop: runs every check of the network at `revision` against `snapshot`, judges the claims with the status
/// rule, and commits a new network at `revision` in place of the old one, with the old one as its `previous`. The
/// previous run's results are replaced, and the report is stored under `reports/` before the head moves.
///
/// Fails with [`ReviseError::Base`] when `snapshot` is not the snapshot the network was made from, and with
/// [`ReviseError::Superseded`] when a stored network names this network as its previous: rewriting the head would change
/// the network that one was built from. Nothing is written in either case.
pub fn check(
    ledger: &dyn Ledger,
    revision: &Revision,
    snapshot: &Snapshot,
    ports: &Ports<'_>,
) -> Result<CheckReport, ReviseError> {
    let (network, manifest) = ledger.load_network(revision)?;
    let head = ledger.head(revision)?.ok_or_else(|| ReviseError::Base {
        reason: format!("revision {revision} has no head"),
    })?;
    if snapshot.digest() != manifest.snapshot_digest {
        return Err(ReviseError::Base {
            reason: format!("the snapshot is not the one revision {revision} was made from"),
        });
    }
    if let Some(successor) = ledger.successors(&head)?.into_iter().next() {
        return Err(ReviseError::Superseded {
            revision: revision.clone(),
            successor,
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
    let resolving = symbols::resolving(&index, claim_subjects(&records).iter());
    let judged = network_of(&records)?;
    let outcomes = corroborate_built(&judged, &judged, &resolving)?;
    let (records, applied) = apply(records, outcomes)?;
    let universe = symbols::universe(&records, &inventory);
    let gaps = gaps_of(&records, revision, &universe, &inventory, &index)?;
    commit(
        ledger,
        records,
        NetworkManifest {
            revision: revision.clone(),
            origin: manifest.origin,
            snapshot_digest: manifest.snapshot_digest,
            previous: Some(Previous {
                revision: revision.clone(),
                network: head,
            }),
            records: Vec::new(),
        },
        Head::Replace,
        |network| {
            let report = CheckReport {
                revision: revision.clone(),
                network: *network,
                check_runs: round.check_runs,
                check_errors: round.errors,
                corroborated: applied.moved,
                downgraded: applied.lapsed,
                gaps,
                missing_sources: missing_entries(missing),
            };
            let bytes =
                EngineReport::from_check(&report).and_then(|engine| engine.canonical_json());
            Ok((report, report_bytes(bytes)?))
        },
    )
}

/// The revision loop: applies `change` to `base`, the snapshot of `base_revision`, and commits the network at the changed
/// revision. `out` must be an empty directory for the changed tree.
///
/// - When the changed snapshot has the same digest as the base, nothing is written, no check runs and no model is called.
///   The report then names the base revision and network, carries every claim, and sets `already_applied`.
/// - When the changed revision already has a head committed from this base, nothing runs and nothing is written. The
///   report is recomputed from the stored results, and `already_applied` is set. If the recomputation does not give the
///   stored network, the loop refuses with [`ReviseError::Internal`] (the stored network was changed after it was made).
/// - Otherwise every check of the base network runs at the new revision, the claims are carried over, and decision's
///   status rule judges them. Orphans are kept in the network and listed.
///
/// Fails before any head moves when a check outcome is refused, the changed revision is committed from another base, or an
/// internal invariant fails. A cited file that is gone does not fail the revision.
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
    let base_faults = fault_entries(changed.base_faults.iter());
    let changed_faults = fault_entries(changed.changed_faults.iter());
    let base_index = SymbolIndex::build(base, ports.languages)?;
    let base_inventory = symbols::inventory(&base_index);
    let base_records: Vec<Record> = base_network.records().cloned().collect();
    let previous = claim_ids(&base_records);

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
    let from_base = Previous {
        revision: base_revision.clone(),
        network: base_digest,
    };
    let missing = missing_sources(&base_records, &changed.changed);
    let missing_ids = missing_ids(&missing);
    let restamped = restamp_base(&base_records, &revision, &changed.changed, &missing_ids)?;
    let change_view = Transition {
        base_network: &base_network,
        from: base_revision,
        to: &revision,
        symbol_changes: &symbol_changes,
        index: &index,
        inventory: &inventory,
    };

    if let Some(existing) = ledger.head(&revision)? {
        let (stored, stored_manifest) = ledger.load_network(&revision)?;
        if base_of(ledger, &stored_manifest)? != Some(from_base.clone())
            || stored_manifest.snapshot_digest != changed.changed.digest()
        {
            return Err(ReviseError::Base {
                reason: format!("revision {revision} is already committed from another base"),
            });
        }
        let per_run: Vec<Record> = stored
            .records()
            .filter(|record| is_per_run(record))
            .cloned()
            .collect();
        let assembled = assemble(&change_view, restamped, per_run, &[])?;
        if network_of(&assembled.records)? != stored {
            return Err(ReviseError::Internal(format!(
                "the stored network of revision {revision} is not the one this change makes; it was changed after it was made"
            )));
        }
        return Ok(ReviseReport {
            base: base_revision.clone(),
            revision,
            network: existing,
            identity: Identity {
                previous,
                carried: assembled.carried,
                orphans: assembled.orphans,
                removed: assembled.removed,
            },
            findings: assembled.findings,
            gaps: assembled.gaps,
            check_runs: 0,
            check_errors: Vec::new(),
            model_cost: Cost::from_micro_dollars(0),
            already_applied: true,
            missing_sources: missing_entries(missing),
            downgraded: assembled.downgraded,
            base_faults,
            changed_faults,
        });
    }

    let checks = checks_of(&restamped);
    let round = checks::run_all(ledger, &changed.changed, &revision, &checks, ports)?;
    let assembled = assemble(&change_view, restamped, round.records, &round.errors)?;
    let origin = origin_of(&changed.changed)?;
    commit(
        ledger,
        assembled.records,
        NetworkManifest {
            revision: revision.clone(),
            origin,
            snapshot_digest: changed.changed.digest(),
            previous: Some(from_base),
            records: Vec::new(),
        },
        Head::Fresh,
        |network| {
            let report = ReviseReport {
                base: base_revision.clone(),
                revision: revision.clone(),
                network: *network,
                identity: Identity {
                    previous,
                    carried: assembled.carried,
                    orphans: assembled.orphans,
                    removed: assembled.removed,
                },
                findings: assembled.findings,
                gaps: assembled.gaps,
                check_runs: round.check_runs,
                check_errors: round.errors,
                model_cost: Cost::from_micro_dollars(0),
                already_applied: false,
                missing_sources: missing_entries(missing),
                downgraded: assembled.downgraded,
                base_faults,
                changed_faults,
            };
            let bytes =
                EngineReport::from_revise(&report).and_then(|engine| engine.canonical_json());
            Ok((report, report_bytes(bytes)?))
        },
    )
}

/// The base network and the change to the new revision, as the judgement needs them.
struct Transition<'a> {
    /// The network the change starts from.
    base_network: &'a Network,
    /// The base revision.
    from: &'a Revision,
    /// The new revision.
    to: &'a Revision,
    /// The symbol states from `from` to `to`, as `carry_over` takes them.
    symbol_changes: &'a SymbolChanges,
    /// The symbol index of the new snapshot.
    index: &'a SymbolIndex,
    /// The inventory of the new snapshot.
    inventory: &'a BTreeSet<Symbol>,
}

/// The result of one judgement at the new revision.
struct Assembled {
    /// The records of the new network, with the `succeeds` edges that carry the claims over.
    records: Vec<Record>,
    /// The claims that carried over with a correct `succeeds` edge, sorted.
    carried: Vec<RecordId>,
    /// The counted findings, from decision.
    findings: Vec<FindingEntry>,
    /// The orphans, sorted by claim, with the status decision gave them.
    orphans: Vec<OrphanEntry>,
    /// The claims absent from the new network with no orphan reason, sorted.
    removed: Vec<RecordId>,
    /// The claims the status rule lapsed, sorted.
    downgraded: Vec<RecordId>,
    /// The gaps of the new network's evidence.
    gaps: Vec<GapEntry>,
}

/// Judges the change: carries the claims of the base network over, builds the `succeeds` edges, and applies decision's
/// status rule to the new network. `restamped` holds the base's records at the new revision, without their results and
/// succeeds edges. `per_run` holds the results and `evidences` edges of the new revision's checks: the fresh ones, or the
/// stored ones when the revision is already applied. `errors` are the checks that did not produce a result.
fn assemble(
    change: &Transition<'_>,
    mut records: Vec<Record>,
    per_run: Vec<Record>,
    errors: &[CheckError],
) -> Result<Assembled, ReviseError> {
    records.extend(per_run);
    let base_records: Vec<Record> = change.base_network.records().cloned().collect();
    let runs = runs_of(&records);
    let resolving = symbols::resolving(
        change.index,
        claim_subjects(&base_records)
            .iter()
            .chain(claim_subjects(&records).iter()),
    );
    let ambiguous = symbols::ambiguous(
        change.index,
        claim_subjects(&base_records)
            .iter()
            .chain(claim_subjects(&records).iter()),
    );
    let facts = RevisionFacts::new(change.from.clone(), change.to.clone(), resolving, runs)
        .with_ambiguous(ambiguous);
    let candidate = network_of(&records)?;
    let carry = carry_over(
        change.base_network,
        &candidate,
        change.symbol_changes,
        &facts,
    )?;
    records.extend(succeeds_edges(change.base_network, &carry)?);
    let linked = network_of(&records)?;
    let success = check_succeeds(&linked, change.base_network, &carry)?;
    if !success.discrepancies.is_empty() {
        return Err(ReviseError::Internal(format!(
            "the succeeds edges do not match the carry-over: {:?}",
            success.discrepancies
        )));
    }
    let universe = symbols::universe(&records, change.inventory);
    let same = symbols::same_at(change.to, universe.clone(), change.index);
    let outcomes = corroborate_all(change.base_network, &linked, &linked, &same, &facts)?;
    let (records, applied) = apply(records, outcomes)?;
    let gaps = gaps_of(
        &records,
        change.to,
        &universe,
        change.inventory,
        change.index,
    )?;

    let findings = findings_of(carry_findings(&carry), change.base_network)?;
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
    Ok(Assembled {
        records,
        carried: success.verified,
        findings,
        orphans,
        removed,
        downgraded: applied.lapsed,
        gaps,
    })
}

/// The counted findings of `carry`, each with the sentence of its claim and, for each changed check, the sentence of the
/// obligation that check discharges (O81). Sentences are copied from the records of the base network, `base`, and are
/// never re-rendered. A finding raised for an orphan names a base claim, so the base network covers both kinds of finding.
///
/// The obligation given for a check is one of the claim's own: the obligations the claim derives (`derives` edges) that
/// the check discharges (`discharges` edges). When a check discharges several of them, the one with the lowest identifier
/// is given, so the choice is deterministic; the others are not listed. Decision lists a changed check only when it
/// discharges an obligation the claim derives, so a check with none of them is an internal error.
fn findings_of(findings: Vec<Finding>, base: &Network) -> Result<Vec<FindingEntry>, ReviseError> {
    let mut claims: BTreeMap<&RecordId, &Claim> = BTreeMap::new();
    let mut obligations: BTreeMap<&RecordId, &Obligation> = BTreeMap::new();
    let mut derives: BTreeMap<&RecordId, BTreeSet<&RecordId>> = BTreeMap::new();
    let mut discharges: BTreeMap<&RecordId, BTreeSet<&RecordId>> = BTreeMap::new();
    for record in base.records() {
        match record {
            Record::Claim(claim) => {
                claims.insert(&claim.common.id, claim);
            }
            Record::Obligation(obligation) => {
                obligations.insert(&obligation.common.id, obligation);
            }
            Record::Derives(edge) => {
                derives
                    .entry(edge.from.id())
                    .or_default()
                    .insert(edge.to.id());
            }
            Record::Discharges(edge) => {
                discharges
                    .entry(edge.from.id())
                    .or_default()
                    .insert(edge.to.id());
            }
            _ => {}
        }
    }
    findings
        .into_iter()
        .map(|finding| match finding {
            Finding::BehaviorChanged { claim, checks } => {
                let record = claims.get(&claim).ok_or_else(|| {
                    ReviseError::Internal(format!("the claim {claim} of a finding is not in the network"))
                })?;
                let own = derives.get(&claim).cloned().unwrap_or_default();
                let mut obligation_sentences = Vec::with_capacity(checks.len());
                for check in &checks {
                    let obligation = discharges
                        .get(check)
                        .into_iter()
                        .flatten()
                        .find(|obligation| own.contains(*obligation))
                        .and_then(|obligation| obligations.get(obligation))
                        .ok_or_else(|| {
                            ReviseError::Internal(format!(
                                "the check {check} of a finding on {claim} discharges no obligation of that claim"
                            ))
                        })?;
                    obligation_sentences.push(obligation.sentence().as_str().to_owned());
                }
                Ok(FindingEntry::BehaviorChanged {
                    claim: claim.clone(),
                    sentence: record.sentence().as_str().to_owned(),
                    checks,
                    obligations: obligation_sentences,
                })
            }
            _ => Err(ReviseError::Internal(
                "a finding kind this loop does not know".to_owned(),
            )),
        })
        .collect()
}

/// The claims whose outcome was counted, and the lapsed ones. Both are sorted, as decision sorts its outcomes.
struct Applied {
    /// The claims corroborated at the judged revision.
    moved: Vec<RecordId>,
    /// The claims lapsed at the judged revision.
    lapsed: Vec<RecordId>,
}

/// Writes each claim's outcome into `records`: a `Moved`, `Lapsed` or `Orphaned` claim is replaced by the claim decision
/// returned, and a `Stays` claim is left as it was. Fails on an outcome kind this loop does not know.
fn apply(
    mut records: Vec<Record>,
    outcomes: Vec<(RecordId, Corroboration)>,
) -> Result<(Vec<Record>, Applied), ReviseError> {
    let mut replaced: BTreeMap<RecordId, Claim> = BTreeMap::new();
    let mut applied = Applied {
        moved: Vec::new(),
        lapsed: Vec::new(),
    };
    for (id, outcome) in outcomes {
        match outcome {
            Corroboration::Moved(claim) => {
                applied.moved.push(id.clone());
                replaced.insert(id, *claim);
            }
            Corroboration::Stays(_) => {}
            Corroboration::Lapsed { claim, .. } => {
                applied.lapsed.push(id.clone());
                replaced.insert(id, *claim);
            }
            Corroboration::Orphaned { claim, .. } => {
                replaced.insert(id, *claim);
            }
            _ => {
                return Err(ReviseError::Internal(
                    "a corroboration outcome this loop does not know".to_owned(),
                ));
            }
        }
    }
    for record in records.iter_mut() {
        if let Record::Claim(claim) = record
            && let Some(next) = replaced.remove(&claim.common.id)
        {
            *record = Record::Claim(next);
        }
    }
    Ok((records, applied))
}

/// Whether a record belongs to one run of the checks: a result, or the edge that joins it to its check. Each run writes
/// these again, so they are never re-stamped.
fn is_per_run(record: &Record) -> bool {
    matches!(record, Record::Result(_) | Record::Evidences(_))
}

/// The base records at `revision`: every record but the results, their edges and the succeeds edges, which the judgement
/// builds again.
fn restamp_base(
    base_records: &[Record],
    revision: &Revision,
    snapshot: &Snapshot,
    missing: &BTreeSet<RecordId>,
) -> Result<Vec<Record>, ReviseError> {
    let mut records = Vec::new();
    for record in base_records {
        if !is_per_run(record) && !matches!(record, Record::Succeeds(_)) {
            records.push(restamp::restamp(record, revision, snapshot, missing)?);
        }
    }
    Ok(records)
}

/// The result of each check, read from the `evidences` edges of a network's records. A check with no edge has no result.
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

/// The checks of `records`, sorted by identifier, each with the symbols it is about: the subjects of the claims whose
/// obligations it discharges, sorted and without repeats.
fn checks_of(records: &[Record]) -> Vec<(Check, Vec<Symbol>)> {
    let subject: BTreeMap<&RecordId, &Symbol> = records
        .iter()
        .filter_map(|record| match record {
            Record::Claim(claim) => Some((&claim.common.id, claim.subject())),
            _ => None,
        })
        .collect();
    let mut about: BTreeMap<&RecordId, BTreeSet<Symbol>> = BTreeMap::new();
    let mut discharged: BTreeMap<&RecordId, Vec<&RecordId>> = BTreeMap::new();
    for record in records {
        match record {
            Record::Derives(edge) => {
                if let Some(symbol) = subject.get(edge.from.id()) {
                    about
                        .entry(edge.to.id())
                        .or_default()
                        .insert((*symbol).clone());
                }
            }
            Record::Discharges(edge) => {
                discharged
                    .entry(edge.from.id())
                    .or_default()
                    .push(edge.to.id());
            }
            _ => {}
        }
    }
    let mut checks: Vec<(Check, Vec<Symbol>)> = records
        .iter()
        .filter_map(|record| match record {
            Record::Check(check) => {
                let subjects: BTreeSet<Symbol> = discharged
                    .get(&check.common.id)
                    .into_iter()
                    .flatten()
                    .filter_map(|obligation| about.get(obligation))
                    .flatten()
                    .cloned()
                    .collect();
                Some((check.clone(), subjects.into_iter().collect()))
            }
            _ => None,
        })
        .collect();
    checks.sort_by(|a, b| a.0.common.id.cmp(&b.0.common.id));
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

/// The subjects of the claims of `records`, sorted and without repeats.
fn claim_subjects(records: &[Record]) -> Vec<Symbol> {
    let subjects: BTreeSet<Symbol> = records
        .iter()
        .filter_map(|record| match record {
            Record::Claim(claim) => Some(claim.subject().clone()),
            _ => None,
        })
        .collect();
    subjects.into_iter().collect()
}

/// The sources of `records` whose file is not in `snapshot`, or whose cited lines are not in it. Each is returned with its
/// identifier, and the claims that cite it are named in its entry, sorted by path.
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

/// Whether an orphan reason names `check` as not run or errored.
fn names_check(reasons: &[OrphanReason], check: &RecordId) -> bool {
    reasons.iter().any(|reason| {
        matches!(
            reason,
            OrphanReason::NotRun(id) | OrphanReason::Errored(id) if id == check
        )
    })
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

fn ambiguity(cause: &Ambiguity) -> Result<AmbiguityEntry, ReviseError> {
    Ok(match cause {
        Ambiguity::DynamicModule { path } => AmbiguityEntry::DynamicModule { path: path.clone() },
        Ambiguity::TooManyHops => AmbiguityEntry::TooManyHops,
        _ => {
            return Err(ReviseError::Internal(
                "an ambiguity this loop does not know".to_owned(),
            ));
        }
    })
}

fn orphan_reason(reason: &OrphanReason) -> Result<OrphanReasonEntry, ReviseError> {
    Ok(match reason {
        OrphanReason::SubjectUnresolved => OrphanReasonEntry::SubjectUnresolved,
        OrphanReason::SubjectAmbiguous(cause) => OrphanReasonEntry::SubjectAmbiguous {
            cause: ambiguity(cause)?,
        },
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
/// is refused before anything is written.
///
/// `manifest` names the network's revision, origin, snapshot and previous network; its `records` are filled in here.
fn commit<R>(
    ledger: &dyn Ledger,
    records: Vec<Record>,
    mut manifest: NetworkManifest,
    head: Head,
    report: impl FnOnce(&Digest) -> Result<(R, Vec<u8>), ReviseError>,
) -> Result<R, ReviseError> {
    let revision = manifest.revision.clone();
    if head == Head::Fresh && ledger.head(&revision)?.is_some() {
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
    manifest.records = refs;
    let digest = ledger.write_network(&manifest)?;
    // The report is stored before the head moves, so a head never names a network with no report.
    let (value, bytes) = report(&digest)?;
    let report_digest = ledger.put_report(&bytes)?;
    ledger.set_head_reported(&revision, &digest, &report_digest)?;
    Ok(value)
}

/// The earlier network that a stored network was built from. A check keeps the network it re-checked as `previous`, so a
/// network at a revision can name the network of the same revision. This follows those links to the first `previous` at
/// another revision, which is the base the revision was committed from.
fn base_of(
    ledger: &dyn Ledger,
    manifest: &NetworkManifest,
) -> Result<Option<Previous>, ReviseError> {
    let mut base = manifest.previous.clone();
    loop {
        match base {
            Some(link) if link.revision == manifest.revision => {
                base = ledger.network_manifest(&link.network)?.previous;
            }
            other => return Ok(other),
        }
    }
}

/// The canonical bytes of an engine report, or the error that a report which does not serialise gives.
fn report_bytes(bytes: Result<Vec<u8>, serde_json::Error>) -> Result<Vec<u8>, ReviseError> {
    bytes.map_err(|source| ReviseError::Internal(format!("the engine report: {source}")))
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

#[cfg(test)]
mod tests {
    use super::*;
    use hypertrial_contracts::{
        Basis, CheckRef, ClaimRef, ClaimStatus, Common, Derives, Discharges, ObligationRef,
        Provenance, RelPath, Statement, Text,
    };

    #[test]
    fn a_subject_too_many_hops_to_settle_is_a_subject_ambiguous_orphan_reason() {
        let reason = orphan_reason(&OrphanReason::SubjectAmbiguous(Ambiguity::TooManyHops))
            .expect("the reason is mapped");
        assert_eq!(
            reason,
            OrphanReasonEntry::SubjectAmbiguous {
                cause: AmbiguityEntry::TooManyHops
            }
        );
    }

    #[test]
    fn a_star_import_subject_is_a_subject_ambiguous_orphan_reason_naming_its_module() {
        let path = RelPath::new("waiting_queue/queue.py").expect("a path");
        let reason = orphan_reason(&OrphanReason::SubjectAmbiguous(Ambiguity::DynamicModule {
            path: path.clone(),
        }))
        .expect("the reason is mapped");
        assert_eq!(
            reason,
            OrphanReasonEntry::SubjectAmbiguous {
                cause: AmbiguityEntry::DynamicModule { path }
            }
        );
    }

    const CLAIM_A: &str = "pkg.a: when the queue is full, enqueue rejects the item.";
    const OBLIGATION_2: &str = "Obligation for pkg.a: when the queue is full, the size is kept.";
    const OBLIGATION_3: &str = "Obligation for pkg.a: when the queue is full, the item is held.";

    fn id(text: &str) -> RecordId {
        RecordId::new(text).expect("id")
    }

    fn common(text: &str, revision: &Revision) -> Common {
        Common {
            id: id(text),
            revision: revision.clone(),
            provenance: Provenance::Engine,
        }
    }

    fn statement(subject: &str, guarantee: &str) -> Statement {
        Statement {
            subject: Symbol::new(subject).expect("symbol"),
            condition: Text::new("the queue is full").expect("text"),
            guarantee: Text::new(guarantee).expect("text"),
        }
    }

    /// A check record from the contracts fixture, with identifier `text` at `revision`.
    fn check_at(text: &str, revision: &Revision) -> Record {
        let fixture = include_str!("../../../contracts/tests/fixtures/waiting_queue.json");
        let values: Vec<serde_json::Value> = serde_json::from_str(fixture).expect("fixture");
        let mut value = values
            .into_iter()
            .find(|value| value["type"] == "check")
            .expect("fixture check");
        value["id"] = text.into();
        value["revision"] = revision.as_str().into();
        value["provenance"] = "engine".into();
        Record::from_value(&value).expect("check record")
    }

    /// Claim `clm-a` (subject `pkg.a`) derives `obl-0002` and `obl-0003`. Claim `clm-b` (subject `pkg.b`) derives `obl-0001`,
    /// which has the lowest identifier. Check `chk-c` discharges `obl-0001` and `obl-0002`; `chk-d` discharges `obl-0002`
    /// and `obl-0003`; `chk-e` discharges `obl-0003`; `chk-f` discharges only `obl-0001`, which is not a claim-a obligation.
    fn two_claims() -> Network {
        let revision = Revision::new(&"a".repeat(40)).expect("revision");
        let claim = |text: &str, subject: &str| {
            Record::Claim(
                Claim::new(
                    common(text, &revision),
                    Symbol::new(subject).expect("symbol"),
                    Basis::Stated,
                    ClaimStatus::Observed,
                    statement(subject, "enqueue rejects the item"),
                )
                .expect("claim"),
            )
        };
        let obligation = |text: &str, subject: &str, guarantee: &str| {
            Record::Obligation(Obligation::new(
                common(text, &revision),
                statement(subject, guarantee),
            ))
        };
        let derives = |text: &str, from: &str, to: &str| {
            Record::Derives(Derives {
                common: common(text, &revision),
                from: ClaimRef::new(id(from)),
                to: ObligationRef::new(id(to)),
            })
        };
        let discharges = |text: &str, from: &str, to: &str| {
            Record::Discharges(Discharges {
                common: common(text, &revision),
                from: CheckRef::new(id(from)),
                to: ObligationRef::new(id(to)),
            })
        };
        Network::new(vec![
            claim("clm-a", "pkg.a"),
            claim("clm-b", "pkg.b"),
            obligation("obl-0001", "pkg.b", "the size is kept"),
            obligation("obl-0002", "pkg.a", "the size is kept"),
            obligation("obl-0003", "pkg.a", "the item is held"),
            derives("der-b1", "clm-b", "obl-0001"),
            derives("der-a2", "clm-a", "obl-0002"),
            derives("der-a3", "clm-a", "obl-0003"),
            check_at("chk-c", &revision),
            check_at("chk-d", &revision),
            check_at("chk-e", &revision),
            check_at("chk-f", &revision),
            discharges("dis-c1", "chk-c", "obl-0001"),
            discharges("dis-c2", "chk-c", "obl-0002"),
            discharges("dis-d2", "chk-d", "obl-0002"),
            discharges("dis-d3", "chk-d", "obl-0003"),
            discharges("dis-e3", "chk-e", "obl-0003"),
            discharges("dis-f1", "chk-f", "obl-0001"),
        ])
        .expect("network")
    }

    fn finding(checks: &[&str]) -> Finding {
        Finding::BehaviorChanged {
            claim: id("clm-a"),
            checks: checks.iter().map(|check| id(check)).collect(),
        }
    }

    #[test]
    fn a_check_that_also_discharges_another_claims_lower_id_obligation_gives_the_claims_own() {
        // chk-c discharges obl-0001, which belongs to clm-b and has the lower identifier. The claim's own obligation is
        // given.
        let findings = findings_of(vec![finding(&["chk-c"])], &two_claims()).expect("findings");
        assert_eq!(
            findings,
            vec![FindingEntry::BehaviorChanged {
                claim: id("clm-a"),
                sentence: CLAIM_A.to_owned(),
                checks: vec![id("chk-c")],
                obligations: vec![OBLIGATION_2.to_owned()],
            }]
        );
    }

    #[test]
    fn a_check_that_discharges_two_of_its_claims_obligations_gives_the_lowest_identifier() {
        // chk-d discharges obl-0002 and obl-0003, both of clm-a. The lower identifier is given.
        let findings = findings_of(vec![finding(&["chk-d"])], &two_claims()).expect("findings");
        let [FindingEntry::BehaviorChanged { obligations, .. }] = findings.as_slice() else {
            panic!("one finding, got {findings:?}");
        };
        assert_eq!(obligations, &[OBLIGATION_2.to_owned()]);
    }

    #[test]
    fn obligations_line_up_with_checks_in_their_order() {
        let findings =
            findings_of(vec![finding(&["chk-c", "chk-e"])], &two_claims()).expect("findings");
        let [
            FindingEntry::BehaviorChanged {
                checks,
                obligations,
                ..
            },
        ] = findings.as_slice()
        else {
            panic!("one finding, got {findings:?}");
        };
        assert_eq!(checks, &vec![id("chk-c"), id("chk-e")]);
        assert_eq!(
            obligations,
            &vec![OBLIGATION_2.to_owned(), OBLIGATION_3.to_owned()]
        );
    }

    #[test]
    fn a_changed_check_with_no_obligation_of_its_claim_is_an_internal_error() {
        // chk-f discharges only obl-0001, which clm-b derives, not clm-a.
        let error = findings_of(vec![finding(&["chk-f"])], &two_claims())
            .expect_err("no obligation of the claim");
        assert!(matches!(error, ReviseError::Internal(_)), "{error:?}");
    }
}
