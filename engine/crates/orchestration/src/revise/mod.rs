//! The check and revision loops of the v2 engine, for one target and without model calls.
//!
//! - [`check`] runs every check of one network against a snapshot of its own revision, judges its claims with the
//!   status rule (`corroborate_built`), and commits the network at that revision in place of the old one. It refuses a
//!   revision that a stored network names as its previous.
//! - [`revise`] applies a change to the base revision's snapshot, re-stamps the base network at the changed revision, runs
//!   every check there, carries the claims over, judges them with the status rule (`corroborate_all`), and commits the
//!   network. A change whose revision and snapshot both equal the base's runs nothing and writes nothing. Distinct commits
//!   have separate heads even when their trees are identical. A change whose revision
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
//! The status rule holds claims for failed checks and unsupported obligations. The orchestration layer additionally holds
//! claims whose cited files or lines are absent, unreadable or changed, and claims that depend on them. Passing checks stay
//! visible as behavioral evidence but cannot restore the earlier source of intent.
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

mod blocked;
mod checks;
mod error;
mod extend;
mod ledger;
mod report;
mod restamp;
mod select;
mod symbols;

pub use error::{ReviseError, STEP_RESUME_FLAGS, STEP_RESUME_FLAGS_OPENAI, step_resume_flags};
pub use extend::Extend;
pub use ledger::Ledger;
pub use report::{
    AmbiguityEntry, CheckError, CheckReport, DroppedEntry, FaultEntry, FindingEntry, GapEntry,
    Identity, InexpressibleEntry, KeptEntry, MissingReason, MissingSourceEntry, NewChecksReport,
    OrphanEntry, OrphanReasonEntry, ReviseReport, SelectedEntry, StoppedEntry, UncheckedEntry,
};

use crate::build::inventory::Inventory as BuildInventory;
use crate::build::{Halt, Run};
use crate::ports::{CheckRunner, ModelProvider, NonceSource};
use crate::report::{EngineReport, Environment};
use crate::store::{NetworkManifest, NetworkOrigin, Previous, RecordRef};
use extend::Extension;
use hypertrial_contracts::{
    Check, CheckResult, Claim, Cost, Digest, Network, Obligation, Purpose, Record, RecordId,
    Revision, Symbol,
};
use hypertrial_decision::{
    Ambiguity, CarryClass, Corroboration, Finding, OrphanReason, RevisionFacts, Unchecked,
    blocked_findings, carry_over, check_succeeds, corroborate_all, corroborate_built,
    succeeds_edges,
};
use hypertrial_evidence::{Gap, SymbolChanges, evidence};
use hypertrial_repository::{
    ChangeSource, FileFault, Language, Origin, RepositoryError, Snapshot, SymbolIndex, apply_change,
};
use serde_json::Value;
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

/// What `revise` returns (O96).
#[derive(Debug)]
pub enum Revised {
    /// A revise that ran, or whose head was made without the new checks: its report.
    Made(Box<ReviseReport>),
    /// A head made with the new checks, returned as stored. Nothing was run or written.
    Stored(StoredRevise),
}

/// A stored revise report, returned as it was made (O96).
#[derive(Debug)]
pub struct StoredRevise {
    /// The engine report, as its canonical bytes.
    pub report: Vec<u8>,
    /// Places in the base that the repository could not read, in path order.
    pub base_faults: Vec<FaultEntry>,
    /// Places in the changed tree that the repository could not read, in path order.
    pub changed_faults: Vec<FaultEntry>,
    /// The run of the new checks and its provider, when its `complete` entry is not written yet: `--resume` with it
    /// finishes the revise.
    pub unfinished: Option<(RecordId, ModelProvider)>,
}

/// The check loop: runs every check of the network at `revision` against `snapshot`, judges the claims with the status
/// rule, and commits a new network at `revision` in place of the old one, with the old one as its `previous`. The
/// previous run's results are replaced, and the report is stored under `reports/` before the head moves.
///
/// Fails with [`ReviseError::Base`] when `snapshot` is not the snapshot the network was made from, and with
/// [`ReviseError::Superseded`] when a stored network names this network as its previous: rewriting the head would change
/// the network that one was built from. Fails with [`ReviseError::Store`] when an earlier network of the revision cannot be
/// read, since the base cannot be found (O93). Nothing is written in any of these cases.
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
    // The new checks of a head are recorded by their run's `complete` entry. Until it is written, `check` is refused, so the
    // report of this revision is not replaced while the run is unfinished (O96).
    if let Some(bytes) = ledger.head_report(revision)?
        && let Some(run) = new_checks_run(&bytes)?
        && ledger.completed_run(&head)?.is_none()
    {
        let provider = ledger.run_provider(&run)?;
        return Err(ReviseError::StepIncomplete {
            revision: revision.clone(),
            run,
            provider,
        });
    }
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
    let missing_ids = missing_id_set(&missing);
    let mut records = Vec::new();
    for record in &network_records {
        if !is_per_run(record) {
            records.push(restamp::restamp(record, revision, snapshot, &missing_ids)?);
        }
    }
    // Read before any check runs, so an unreadable ancestor stops the check before anything is run or written (O93).
    let has_base = base_of(ledger, &manifest)?.is_some();
    let checks = checks_of(&records);
    let purpose = if has_base {
        Purpose::Changed
    } else {
        Purpose::Base
    };
    let round = checks::run_all(ledger, snapshot, revision, purpose, &checks, ports)?;
    records.extend(round.records);
    let environment = Environment::from(ports.runner.environment());
    let resolving = symbols::resolving(&index, claim_subjects(&records).iter());
    let judged = network_of(&records)?;
    let outcomes = corroborate_built(&judged, &judged, &resolving, has_base)?;
    let (records, applied) = apply(records, outcomes, &missing)?;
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
                environment,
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
/// - When the changed revision and snapshot are the base, nothing is written, no check runs and no model is called.
///   The report then names the base revision and network, carries every claim, and sets `already_applied`. `extend` is not
///   used then.
/// - When the changed revision already has a head committed from this base, nothing runs and nothing is written. The
///   report is recomputed from the stored results, and `already_applied` is set. If the recomputation does not give the
///   stored network, the loop refuses with [`ReviseError::Internal`]: the store was changed after it was made, or an engine
///   with other judging rules made it, and then the change must be revised into a new store.
/// - Otherwise every check of the base network runs at the new revision, the claims are carried over, and decision's
///   status rule judges them. Orphans are kept in the network and listed.
///
/// With `extend` (O96), the new checks of the change are added to the base as well. Their run is opened before any check
/// runs, the stored checks run, the new checks are judged in their groups, and the changed network is committed with them.
/// The head of a revision made with the new checks is returned as stored, and its run is completed when `extend` resumes it.
/// A head made without them is refused when they are asked for, and so is a head that `check` moved after them.
///
/// Fails before any head moves when a check outcome is refused, the changed revision is committed from another base, the
/// base's checks ran under another environment or theirs is not recorded (`ReviseError::Environment`), or an internal
/// invariant fails. A cited file that is gone holds its claims but does not fail the revision. For commit inputs the base
/// must be the changed commit's first parent; a different parent or skipped commit is refused.
pub fn revise(
    ledger: &dyn Ledger,
    base_revision: &Revision,
    base: &Snapshot,
    change: ChangeSource<'_>,
    out: &Path,
    ports: &Ports<'_>,
    extend: Option<&Extend<'_>>,
) -> Result<Revised, ReviseError> {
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
    if let ChangeSource::Commit {
        repository,
        revision,
    } = change
    {
        if base_manifest.origin != NetworkOrigin::Commit
            || base.origin() != &Origin::Commit(base_revision.clone())
        {
            return Err(ReviseError::Base {
                reason: format!("revision {base_revision} requires its own commit snapshot"),
            });
        }
        let changed_commit = repository.pin(revision)?;
        if &changed_commit != base_revision
            && repository.parents(&changed_commit)?.first() != Some(base_revision)
        {
            return Err(ReviseError::Base {
                reason: format!(
                    "revision {base_revision} is not the first parent of {changed_commit}"
                ),
            });
        }
    }
    let changed = apply_change(base, change, out, ports.languages)?;
    let base_faults = fault_entries(changed.base_faults.iter());
    let changed_faults = fault_entries(changed.changed_faults.iter());
    let base_index = SymbolIndex::build(base, ports.languages)?;
    let base_inventory = symbols::inventory(&base_index);
    let base_records: Vec<Record> = base_network.records().cloned().collect();
    let previous = claim_ids(&base_records);

    let revision = revision_of(&changed.changed)?;
    if changed.changed.digest() == base.digest() && &revision == base_revision {
        let universe = symbols::universe(&base_records, &base_inventory);
        let gaps = gaps_of(
            &base_records,
            base_revision,
            &universe,
            &base_inventory,
            &base_index,
        )?;
        let missing = missing_sources(&base_records, &changed.changed);
        return Ok(Revised::Made(Box::new(ReviseReport {
            base: base_revision.clone(),
            revision: base_revision.clone(),
            network: base_digest,
            environment: ledger.environment(base_revision)?,
            identity: Identity {
                previous: previous.clone(),
                carried: previous,
                orphans: Vec::new(),
                removed: Vec::new(),
            },
            findings: Vec::new(),
            unchecked: Vec::new(),
            gaps,
            check_runs: 0,
            check_errors: Vec::new(),
            model_cost: Cost::from_micro_dollars(0),
            already_applied: true,
            missing_sources: missing_entries(missing),
            downgraded: Vec::new(),
            base_faults,
            changed_faults,
            new_checks: None,
            suspected: Vec::new(),
        })));
    }

    if &revision == base_revision {
        return Err(ReviseError::SameRevision(revision));
    }
    if extend.is_none_or(|step| step.resume.is_none())
        && let Some(run) = ledger.unfinished_revision(base_revision, &revision)?
    {
        return Err(ReviseError::Resume {
            reason: format!(
                "run {run} already started this change; resume explicitly with --resume {run}"
            ),
        });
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
    let missing_ids = missing_id_set(&missing);
    let restamped = restamp_base(&base_records, &revision, &changed.changed, &missing_ids)?;
    let step_key = match extend {
        Some(extend) => Some(extend::key(
            base_revision,
            &base_digest,
            &revision,
            &changed.changed.digest(),
            extend.package,
            extend.max_new_obligations,
        )?),
        None => None,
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
        // A head made with the new checks is returned as stored. Nothing is run, and a resume of its run writes only the
        // `complete` entry the head's commit did not reach.
        let report = ledger.head_report(&revision)?;
        if let Some(bytes) = report
            && let Some(run) = new_checks_run(&bytes)?
        {
            if let (Some(extend), Some(key)) = (extend, step_key.as_deref())
                && let Some(resume) = extend.resume
            {
                if resume != &run {
                    return Err(ReviseError::Resume {
                        reason: format!(
                            "run {resume} is not the run of revision {revision}, which is {run}"
                        ),
                    });
                }
                if ledger.completed_run(&existing)?.is_none() {
                    let mut open = extend::open(
                        extend,
                        base_revision,
                        &revision,
                        key,
                        ports.runner,
                        ports.nonces,
                    )?;
                    let changed_inventory =
                        inventory_of(&revision, &changed.changed, extend.package)?;
                    let sources = extend::logged(&open)?.is_some_and(|logged| logged.sources);
                    extend::finish(&mut open, key, &changed_inventory, &existing, sources)?;
                }
            }
            let unfinished = match ledger.completed_run(&existing)? {
                Some(_) => None,
                None => {
                    let provider = ledger.run_provider(&run)?;
                    Some((run, provider))
                }
            };
            return Ok(Revised::Stored(StoredRevise {
                report: bytes,
                base_faults,
                changed_faults,
                unfinished,
            }));
        }
        if after_step(ledger, &revision, &existing)? {
            return Err(ReviseError::RecheckedAfterStep {
                revision: revision.clone(),
            });
        }
        if extend.is_some() {
            return Err(ReviseError::StepMissing {
                revision: revision.clone(),
            });
        }
        let change_view = Transition {
            base_network: &base_network,
            from: base_revision,
            to: &revision,
            symbol_changes: &symbol_changes,
            index: &index,
            inventory: &inventory,
            base_index: &base_index,
            ledger,
        };
        let per_run: Vec<Record> = stored
            .records()
            .filter(|record| is_per_run(record))
            .cloned()
            .collect();
        let assembled = assemble(
            &change_view,
            restamped,
            per_run,
            &[],
            &previous.iter().cloned().collect(),
            &missing,
        )?;
        if network_of(&assembled.records)? != stored {
            return Err(ReviseError::Internal(format!(
                "the stored network of revision {revision} is not the one this change makes: the store was changed after it was made, or an engine with other judging rules made it; in the second case, revise into a new store"
            )));
        }
        return Ok(Revised::Made(Box::new(ReviseReport {
            base: base_revision.clone(),
            environment: ledger.environment(&revision)?,
            revision,
            network: existing,
            identity: Identity {
                previous,
                carried: assembled.carried,
                orphans: assembled.orphans,
                removed: assembled.removed,
            },
            findings: assembled.findings,
            unchecked: assembled.unchecked,
            gaps: assembled.gaps,
            check_runs: 0,
            check_errors: Vec::new(),
            model_cost: Cost::from_micro_dollars(0),
            already_applied: true,
            missing_sources: missing_entries(missing),
            downgraded: assembled.downgraded,
            base_faults,
            changed_faults,
            new_checks: None,
            suspected: Vec::new(),
        })));
    }

    // Behavior Changed compares the base's results with the new ones, so the base must have been checked under this runner.
    // Refused before any check runs, so nothing is written.
    let runner = Environment::from(ports.runner.environment());
    let recorded = ledger.environment(base_revision)?;
    if recorded.as_ref() != Some(&runner) {
        return Err(ReviseError::Environment {
            base: base_revision.clone(),
            recorded: recorded.map(Box::new),
            runner: Box::new(runner),
            successor: ledger.successors(&base_digest)?.into_iter().next(),
        });
    }
    // The step's run is opened before any check runs, so a resume that is refused writes nothing.
    let mut step = match (extend, step_key.as_deref()) {
        (Some(extend), Some(key)) => {
            let mut run = extend::open(
                extend,
                base_revision,
                &revision,
                key,
                ports.runner,
                ports.nonces,
            )?;
            let logged = extend::logged(&run)?;
            let base_inventory = inventory_of(base_revision, base, extend.package)?;
            let planned = extend::plan(
                extend,
                &mut run,
                &base_inventory,
                base,
                &base_records,
                &base_network,
                &changed,
                ports.languages,
                logged.as_ref(),
            )?;
            Some(Stepped {
                run_id: run.dir.id().clone(),
                run,
                key,
                planned,
                logged,
            })
        }
        _ => None,
    };
    if let Some(stepped) = &step
        && let Some(stopped) = &stepped.planned.stopped
    {
        return Err(ReviseError::Stopped {
            run: stepped.run_id.clone(),
            stage: stopped.stage.clone(),
            reason: stopped.reason.clone(),
            provider: stepped.run.models.identity().provider,
        });
    }
    let checks = checks_of(&restamped);
    let mut round = checks::run_all(
        ledger,
        &changed.changed,
        &revision,
        Purpose::Changed,
        &checks,
        ports,
    )
    .map_err(|error| match (error, &step) {
        (
            ReviseError::Unavailable {
                check,
                reason,
                run: None,
            },
            Some(stepped),
        ) => ReviseError::Unavailable {
            check,
            reason,
            run: Some(stepped.run_id.clone()),
        },
        (error, _) => error,
    })?;
    let mut per_run = std::mem::take(&mut round.records);
    let mut extension = Extension::default();
    if let Some(stepped) = step.as_mut() {
        let planned = &stepped.planned;
        let asked = if planned.stopped.is_some() {
            Vec::new()
        } else {
            extend::asked(
                planned.network.as_ref().unwrap_or(&base_network),
                &planned.selection,
            )
        };
        let base_inventory_build = inventory_of(base_revision, base, extend_package(extend)?)?;
        let fill: Vec<Record> = base_records
            .iter()
            .chain(planned.fill.iter())
            .cloned()
            .collect();
        let claims = claims_of(&fill);
        let sides = extend::Sides {
            base,
            inventory: &base_inventory_build,
            changed: &changed.changed,
            revision: &revision,
            files: &changed.files,
            claims: &claims,
        };
        let run_id = stepped.run_id.clone();
        let provider = stepped.run.models.identity().provider;
        extension = extend::run(
            &mut stepped.run,
            &sides,
            &asked,
            extend::begin(planned),
            stepped.logged.as_ref(),
        )
        .map_err(|ended| extend::failed(ended, &run_id, provider))?;
    }
    if let Some(stepped) = &step
        && let Some(stopped) = &extension.report.stopped
    {
        return Err(ReviseError::Stopped {
            run: stepped.run_id.clone(),
            stage: stopped.stage.clone(),
            reason: stopped.reason.clone(),
            provider: stepped.run.models.identity().provider,
        });
    }
    // The new checks join the base only for the judgement: their base records are not in the stored network until the
    // commit, and their results at the base are stored by the step's `step` line.
    let (judged_network, judged_base, missing) = if extension.base.is_empty() {
        (None, restamped, missing)
    } else {
        let joined: Vec<Record> = base_records
            .iter()
            .chain(extension.base.iter())
            .cloned()
            .collect();
        // The sources of the new records can be missing too (O97).
        let missing = missing_sources(&joined, &changed.changed);
        let restamped = restamp_base(
            &joined,
            &revision,
            &changed.changed,
            &missing_id_set(&missing),
        )?;
        (Some(network_of(&joined)?), restamped, missing)
    };
    // Sources Disagree (O97) judges the pairs at the changed revision, so it runs after the join and before the step's line.
    if let Some(stepped) = step.as_mut() {
        // A stopped step skips Sources Disagree, unless the stop is in it: then its own log is replayed, and its kept pairs with
        // it (O97).
        let stopped_in_sources = extension
            .report
            .stopped
            .as_ref()
            .is_some_and(|stopped| stopped.stage == crate::prompt::sources_disagree::STAGE);
        let changed_inventory = if extension.report.stopped.is_none() || stopped_in_sources {
            Some(inventory_of(
                &revision,
                &changed.changed,
                extend_package(extend)?,
            )?)
        } else {
            None
        };
        let wanted = changed_inventory
            .as_ref()
            .is_some_and(|inventory| extend::sources_wanted(inventory, &changed.files));
        // A line that says whether Sources Disagree ran must say what this change does, before anything is asked (O97).
        if let Some(logged) = &stepped.logged
            && logged.sources != wanted
        {
            return Err(ReviseError::Resume {
                reason: format!(
                    "the step line says Sources Disagree {}, which this change does not match; it was written by another build of the step",
                    if logged.sources { "ran" } else { "did not run" }
                ),
            });
        }
        let sources = match &changed_inventory {
            Some(inventory) => extend::sources(
                &mut stepped.run,
                inventory,
                &judged_base,
                &changed.files,
                &unreadable_id_set(&missing),
            )?,
            None => None,
        };
        if let Some(sources) = sources {
            // Sources Disagree ran, with or without a stop: what it judged is kept, and its stop ends the step (O97).
            extension.sources = true;
            extension.suspected = sources.suspected;
            extension.sources_judged = sources.judged;
            extension.sources_not_judged = sources.not_judged + sources.cut_off.len();
            extension.sources_cut_off = sources.cut_off;
            if sources.not_judged > 0 {
                extension
                    .report
                    .malformed
                    .push(crate::prompt::sources_disagree::STAGE.to_owned());
            }
            if let Some(stopped) = sources.stopped {
                extension.report.stopped = Some(stopped);
            }
        }
        extend::record(&mut stepped.run, &extension)?;
        per_run.extend(extension.changed.iter().cloned());
    }
    let base_claims: BTreeSet<RecordId> = previous.iter().cloned().collect();
    let change_view = Transition {
        base_network: judged_network.as_ref().unwrap_or(&base_network),
        from: base_revision,
        to: &revision,
        symbol_changes: &symbol_changes,
        index: &index,
        inventory: &inventory,
        base_index: &base_index,
        ledger,
    };
    let assembled = assemble(
        &change_view,
        judged_base,
        per_run,
        &round.errors,
        &base_claims,
        &missing,
    )?;
    let origin = origin_of(&changed.changed)?;
    let spent = match &step {
        Some(stepped) => {
            stepped
                .run
                .ledger()
                .map_err(|halt| ReviseError::Internal(describe_halt(halt)))?
                .spent
        }
        None => Cost::from_micro_dollars(0),
    };
    let new_checks = step.as_ref().map(|stepped| {
        let mut report = NewChecksReport::of(
            &stepped.run_id,
            &stepped.planned.selection,
            stepped.planned.not_filled,
            &extension.report,
            &assembled.downgraded,
            spent,
        );
        report.added_claims = claim_ids(&extension.base);
        for check in &mut report.checks {
            check.added_claim = report.added_claims.contains(&check.claim);
        }
        report.sources_judged = extension.sources_judged;
        report.sources_not_judged = extension.sources_not_judged;
        report.sources_cut_off = extension.sources_cut_off.clone();
        report
    });
    let changed_inventory = match &step {
        Some(_) => Some(inventory_of(
            &revision,
            &changed.changed,
            extend_package(extend)?,
        )?),
        None => None,
    };
    let made = commit(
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
                environment: Some(runner),
                identity: Identity {
                    previous,
                    carried: assembled.carried,
                    orphans: assembled.orphans,
                    removed: assembled.removed,
                },
                findings: assembled.findings,
                unchecked: assembled.unchecked,
                gaps: assembled.gaps,
                check_runs: round.check_runs + extension.check_runs,
                check_errors: round.errors,
                model_cost: spent,
                already_applied: false,
                missing_sources: missing_entries(missing),
                downgraded: assembled.downgraded,
                base_faults,
                changed_faults,
                new_checks,
                suspected: extension.suspected.clone(),
            };
            let bytes =
                EngineReport::from_revise(&report).and_then(|engine| engine.canonical_json());
            Ok((report, report_bytes(bytes)?))
        },
    )?;
    // The run is completed once its network is committed: its manifest names the network, and the `complete` entry names
    // the manifest. A crash before this line is repaired by a resume that writes only this entry (O96).
    if let (Some(stepped), Some(inventory)) = (step.as_mut(), changed_inventory.as_ref()) {
        extend::finish(
            &mut stepped.run,
            stepped.key,
            inventory,
            &made.network,
            extension.sources,
        )?;
    }
    Ok(Revised::Made(Box::new(made)))
}

/// The step of a revise that is running (O96): its open run, what step 1 selected, and what its groups made.
struct Stepped<'a> {
    /// The run, open at the base revision.
    run: Run<'a>,
    /// The identifier of the run, which the report names.
    run_id: RecordId,
    /// The step's key, which the run's `run` line names.
    key: &'a str,
    /// What steps 1 and 2 gave: the selection, and the fill.
    planned: extend::Planned,
    /// The `step` line the run already has, when a resume reads one.
    logged: Option<extend::Logged>,
}

/// The run's identifier of a stored report that was made with the new checks, or `None` for a report without them.
fn new_checks_run(report: &[u8]) -> Result<Option<RecordId>, ReviseError> {
    let value: Value = serde_json::from_slice(report)
        .map_err(|error| ReviseError::Internal(format!("the stored report: {error}")))?;
    let Some(run) = value.get("new_checks").and_then(|checks| checks.get("run")) else {
        return Ok(None);
    };
    let run = run.as_str().ok_or_else(|| {
        ReviseError::Internal("the stored report's new checks name no run".to_owned())
    })?;
    RecordId::new(run)
        .map(Some)
        .map_err(|error| ReviseError::Internal(format!("the stored report's run: {error}")))
}

/// Whether a network at `revision`, or one of the networks of that revision that it was made from by `check`, has a
/// completed run of the new checks. A head that `check` moved after the new checks is refused by `revise` (O96).
fn after_step(
    ledger: &dyn Ledger,
    revision: &Revision,
    network: &Digest,
) -> Result<bool, ReviseError> {
    let mut current = *network;
    loop {
        if ledger.completed_run(&current)?.is_some() {
            return Ok(true);
        }
        match ledger.network_manifest(&current)?.previous {
            Some(link) if &link.revision == revision => current = link.network,
            _ => return Ok(false),
        }
    }
}

/// The derivation of each obligation of `records` from its claim, by the obligation's identifier.
fn claims_of(records: &[Record]) -> BTreeMap<RecordId, RecordId> {
    records
        .iter()
        .filter_map(|record| match record {
            Record::Derives(edge) => Some((edge.to.id().clone(), edge.from.id().clone())),
            _ => None,
        })
        .collect()
}

/// The package of the step, as a symbol.
fn extend_package<'a>(extend: Option<&Extend<'a>>) -> Result<&'a str, ReviseError> {
    extend
        .map(|extend| extend.package)
        .ok_or_else(|| ReviseError::Internal("the step has no package".to_owned()))
}

/// The inventory of `snapshot` at `revision`, for the package. The build's inventory, which the step reads its sides with.
fn inventory_of<'a>(
    revision: &Revision,
    snapshot: &'a Snapshot,
    package: &str,
) -> Result<BuildInventory<'a>, ReviseError> {
    let package =
        Symbol::new(package).map_err(|error| ReviseError::Contracts(error.to_string()))?;
    BuildInventory::of(revision.clone(), snapshot, &package)
        .map_err(|error| ReviseError::Internal(error.to_string()))
}

fn describe_halt(halt: Halt) -> String {
    match halt {
        Halt::Failed(error) => error.to_string(),
        Halt::Stop { stage, reason } => format!("stage {stage} stopped: {reason}"),
        Halt::Malformed { stage, reason } => format!("stage {stage} is malformed: {reason}"),
    }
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
    /// The symbol index of the base snapshot, which the blocked checks resolve their operations in (O108).
    base_index: &'a SymbolIndex,
    /// The ledger, which holds the logs of the checks (O108).
    ledger: &'a dyn Ledger,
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
    /// The blocked checks of the claims that pass the gate, by claim, then cause (O108).
    unchecked: Vec<UncheckedEntry>,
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
    base_claims: &BTreeSet<RecordId>,
    missing: &[(RecordId, MissingSourceEntry)],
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
    let (records, applied) = apply(records, outcomes, missing)?;
    let gaps = gaps_of(
        &records,
        change.to,
        &universe,
        change.inventory,
        change.index,
    )?;

    let base_runs = runs_of(&base_records);
    let readings = blocked::read(
        &|digest| change.ledger.log(digest).ok(),
        change.base_network,
        change.base_index,
        &carry,
        &base_runs,
        facts.runs(),
    );
    let outcome = blocked_findings(change.base_network, &carry, &readings.trails)?;
    let findings = findings_of(
        outcome.findings,
        change.base_network,
        &readings.shown,
        base_claims,
    )?;
    let unchecked = unchecked_of(outcome.unchecked, change.base_network, base_claims)?;
    let mut orphans = Vec::new();
    let mut removed = Vec::new();
    for claim in carry.claims() {
        if !base_claims.contains(&claim.claim) {
            continue;
        }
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
        carried: success
            .verified
            .into_iter()
            .filter(|claim| base_claims.contains(claim))
            .collect(),
        findings,
        orphans,
        removed,
        downgraded: applied.lapsed,
        gaps,
        unchecked,
    })
}

/// The sentences of the claims and the obligations of `base`, by identifier. `findings_of` and `unchecked_of` copy from them.
fn sentences_of(
    base: &Network,
) -> (
    BTreeMap<&RecordId, &Claim>,
    BTreeMap<&RecordId, &Obligation>,
) {
    let mut claims: BTreeMap<&RecordId, &Claim> = BTreeMap::new();
    let mut obligations: BTreeMap<&RecordId, &Obligation> = BTreeMap::new();
    for record in base.records() {
        match record {
            Record::Claim(claim) => {
                claims.insert(&claim.common.id, claim);
            }
            Record::Obligation(obligation) => {
                obligations.insert(&obligation.common.id, obligation);
            }
            _ => {}
        }
    }
    (claims, obligations)
}

/// The sentence of the obligation that `changed` stands for, for `claim`, read in `obligations` (O81).
fn obligation_sentence(
    obligations: &BTreeMap<&RecordId, &Obligation>,
    claim: &RecordId,
    changed: &hypertrial_decision::ChangedCheck,
) -> Result<String, ReviseError> {
    let obligation = obligations.get(&changed.obligation).ok_or_else(|| {
        ReviseError::Internal(format!(
            "the obligation {} of a changed check of {claim} is not in the network",
            changed.obligation
        ))
    })?;
    Ok(obligation.sentence().as_str().to_owned())
}

/// The counted findings of `carry`, each with the sentence of its claim and, for each changed check, the sentence of the
/// obligation that check stands for (O81). Decision names that obligation (O89); this only copies sentences, from the
/// records of the base network, `base`, which are never re-rendered. A finding raised for an orphan names a base claim, so
/// the base network covers both kinds of finding. A `step_changed` finding takes what its check's logs show (O108). A claim
/// the step added is not in `base_claims`, and its findings are marked (O97).
fn findings_of(
    findings: Vec<Finding>,
    base: &Network,
    shown: &BTreeMap<RecordId, blocked::Shown>,
    base_claims: &BTreeSet<RecordId>,
) -> Result<Vec<FindingEntry>, ReviseError> {
    let (claims, obligations) = sentences_of(base);
    findings
        .into_iter()
        .map(|finding| match finding {
            Finding::BehaviorChanged { claim, checks } => {
                let record = claims.get(&claim).ok_or_else(|| {
                    ReviseError::Internal(format!(
                        "the claim {claim} of a finding is not in the network"
                    ))
                })?;
                let mut check_ids = Vec::with_capacity(checks.len());
                let mut obligation_sentences = Vec::with_capacity(checks.len());
                for changed in &checks {
                    obligation_sentences.push(obligation_sentence(&obligations, &claim, changed)?);
                    check_ids.push(changed.check.clone());
                }
                Ok(FindingEntry::BehaviorChanged {
                    added_claim: !base_claims.contains(&claim),
                    claim: claim.clone(),
                    sentence: record.sentence().as_str().to_owned(),
                    checks: check_ids,
                    obligations: obligation_sentences,
                })
            }
            Finding::StepChanged {
                cause,
                check,
                claims: members,
            } => {
                let shown = shown.get(&check).ok_or_else(|| {
                    ReviseError::Internal(format!(
                        "the check {check} of a step_changed finding has no logs read"
                    ))
                })?;
                Ok(FindingEntry::StepChanged {
                    operation: cause.operation,
                    change: cause.change.name().to_owned(),
                    exception: cause.exception,
                    check,
                    steps: shown.steps.clone(),
                    expected: shown.expected.clone(),
                    got: shown.got.clone(),
                    added_claim: !members.is_empty()
                        && members.iter().all(|claim| !base_claims.contains(claim)),
                })
            }
            _ => Err(ReviseError::Internal(
                "a finding kind this loop does not know".to_owned(),
            )),
        })
        .collect()
}

/// The blocked checks of the claims that pass the gate, each with its claim's sentence and the obligations of its checks, as
/// `findings_of` copies them (O108). An entry is not a finding.
fn unchecked_of(
    unchecked: Vec<Unchecked>,
    base: &Network,
    base_claims: &BTreeSet<RecordId>,
) -> Result<Vec<UncheckedEntry>, ReviseError> {
    let (claims, obligations) = sentences_of(base);
    unchecked
        .into_iter()
        .map(|entry| {
            let record = claims.get(&entry.claim).ok_or_else(|| {
                ReviseError::Internal(format!(
                    "the claim {} of an unchecked check is not in the network",
                    entry.claim
                ))
            })?;
            let mut check_ids = Vec::with_capacity(entry.checks.len());
            let mut obligation_sentences = Vec::with_capacity(entry.checks.len());
            for changed in &entry.checks {
                obligation_sentences.push(obligation_sentence(
                    &obligations,
                    &entry.claim,
                    changed,
                )?);
                check_ids.push(changed.check.clone());
            }
            Ok(UncheckedEntry {
                added_claim: !base_claims.contains(&entry.claim),
                claim: entry.claim.clone(),
                sentence: record.sentence().as_str().to_owned(),
                checks: check_ids,
                obligations: obligation_sentences,
                operation: entry.cause.operation.clone(),
                change: entry.cause.change.name().to_owned(),
                exception: entry.cause.exception.clone(),
            })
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
    missing: &[(RecordId, MissingSourceEntry)],
) -> Result<(Vec<Record>, Applied), ReviseError> {
    let held: BTreeSet<&RecordId> = missing
        .iter()
        .flat_map(|(_, entry)| entry.claims.iter())
        .collect();
    let prior: BTreeMap<RecordId, Claim> = records
        .iter()
        .filter_map(|record| match record {
            Record::Claim(claim) => Some((claim.common.id.clone(), claim.clone())),
            _ => None,
        })
        .collect();
    let mut replaced: BTreeMap<RecordId, Claim> = BTreeMap::new();
    let mut applied = Applied {
        moved: Vec::new(),
        lapsed: Vec::new(),
    };
    for (id, outcome) in outcomes {
        match outcome {
            Corroboration::Moved(claim) => {
                if held.contains(&id) {
                    let old = prior
                        .get(&id)
                        .ok_or_else(|| ReviseError::Internal(format!("missing claim {id}")))?;
                    if old.status() == hypertrial_contracts::ClaimStatus::Corroborated {
                        applied.lapsed.push(id.clone());
                    }
                    let held_claim = Claim::new(
                        old.common.clone(),
                        old.subject().clone(),
                        old.basis(),
                        hypertrial_contracts::ClaimStatus::Observed,
                        old.statement().clone(),
                    )
                    .map_err(|error| ReviseError::Contracts(error.to_string()))?;
                    replaced.insert(id, held_claim);
                    continue;
                }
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

/// The sources of `records` whose file or cited lines are unavailable, or whose original file bytes have changed. Each
/// entry identifies the directly and transitively dependent claims. Any file change is conservatively held until the
/// original source is restored or a later review can validate an updated source.
fn missing_sources(records: &[Record], snapshot: &Snapshot) -> Vec<(RecordId, MissingSourceEntry)> {
    let mut citations: BTreeMap<RecordId, BTreeSet<RecordId>> = BTreeMap::new();
    let mut dependents: BTreeMap<RecordId, Vec<RecordId>> = BTreeMap::new();
    for record in records {
        match record {
            Record::Cites(edge) => {
                citations
                    .entry(edge.to.id().clone())
                    .or_default()
                    .insert(edge.from.id().clone());
            }
            Record::DependsOn(edge) => {
                dependents
                    .entry(edge.to.id().clone())
                    .or_default()
                    .push(edge.from.id().clone());
            }
            _ => {}
        }
    }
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
                Ok(_)
                    if snapshot
                        .file(&source.path)
                        .is_some_and(|file| file.digest() == source.content_digest) =>
                {
                    continue;
                }
                Ok(_) => MissingReason::ContentChanged,
                Err(RepositoryError::LinesOutOfRange { .. }) => MissingReason::LinesMissing,
                Err(_) => MissingReason::Unreadable,
            }
        };
        let mut claims = citations
            .get(&source.common.id)
            .cloned()
            .unwrap_or_default();
        let mut pending: Vec<RecordId> = claims.iter().cloned().collect();
        while let Some(claim) = pending.pop() {
            if let Some(edges) = dependents.get(&claim) {
                for dependent in edges {
                    if claims.insert(dependent.clone()) {
                        pending.push(dependent.clone());
                    }
                }
            }
        }
        found.push((
            source.common.id.clone(),
            MissingSourceEntry {
                path,
                reason,
                claims: claims.into_iter().collect(),
            },
        ));
    }
    found.sort_by(|a, b| a.1.cmp(&b.1));
    found
}

fn missing_id_set(missing: &[(RecordId, MissingSourceEntry)]) -> BTreeSet<RecordId> {
    missing.iter().map(|(id, _)| id.clone()).collect()
}

/// Sources with changed bytes still exist and can be compared with another source, even though they no longer support an
/// earlier claim. Only missing or unreadable sources are excluded from that comparison.
fn unreadable_id_set(missing: &[(RecordId, MissingSourceEntry)]) -> BTreeSet<RecordId> {
    missing
        .iter()
        .filter(|(_, entry)| entry.reason != MissingReason::ContentChanged)
        .map(|(id, _)| id.clone())
        .collect()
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
    use hypertrial_contracts::{Basis, ClaimStatus, Common, Provenance, RelPath, Statement, Text};
    use hypertrial_decision::ChangedCheck;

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

    /// Claim `clm-a` (subject `pkg.a`) and claim `clm-b` (subject `pkg.b`), with obligations `obl-0002` and `obl-0003` of
    /// `pkg.a` and `obl-0001` of `pkg.b`. Decision names the obligation of each changed check, and this copies sentences.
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
        Network::new(vec![
            claim("clm-a", "pkg.a"),
            claim("clm-b", "pkg.b"),
            obligation("obl-0001", "pkg.b", "the size is kept"),
            obligation("obl-0002", "pkg.a", "the size is kept"),
            obligation("obl-0003", "pkg.a", "the item is held"),
        ])
        .expect("network")
    }

    fn changed(check: &str, obligation: &str) -> ChangedCheck {
        ChangedCheck {
            check: id(check),
            obligation: id(obligation),
        }
    }

    #[test]
    fn the_findings_copy_the_sentences_of_the_claim_and_of_each_changed_checks_obligation() {
        let finding = Finding::BehaviorChanged {
            claim: id("clm-a"),
            checks: vec![changed("chk-c", "obl-0002"), changed("chk-e", "obl-0003")],
        };
        let findings = findings_of(
            vec![finding],
            &two_claims(),
            &BTreeMap::new(),
            &BTreeSet::from([id("clm-a")]),
        )
        .expect("findings");
        assert_eq!(
            findings,
            vec![FindingEntry::BehaviorChanged {
                added_claim: false,
                claim: id("clm-a"),
                sentence: CLAIM_A.to_owned(),
                checks: vec![id("chk-c"), id("chk-e")],
                obligations: vec![OBLIGATION_2.to_owned(), OBLIGATION_3.to_owned()],
            }]
        );
    }

    #[test]
    fn an_obligation_the_base_network_does_not_hold_is_an_internal_error() {
        // Decision names only obligations of the base network, so this means the findings and the network disagree.
        let finding = Finding::BehaviorChanged {
            claim: id("clm-a"),
            checks: vec![changed("chk-c", "obl-9999")],
        };
        let error = findings_of(
            vec![finding],
            &two_claims(),
            &BTreeMap::new(),
            &BTreeSet::from([id("clm-a")]),
        )
        .expect_err("no such obligation");
        assert!(matches!(error, ReviseError::Internal(_)), "{error:?}");
    }

    #[test]
    fn a_step_changed_names_no_claim_and_is_added_only_when_every_claim_of_its_group_is_added() {
        let group = |members: Vec<&str>| Finding::StepChanged {
            cause: hypertrial_decision::Cause {
                operation: "WaitingQueue.__init__".to_owned(),
                change: hypertrial_decision::Change::Raised,
                exception: Some("ValueError".to_owned()),
            },
            check: id("chk-c"),
            claims: members.into_iter().map(id).collect(),
        };
        let shown = BTreeMap::from([(
            id("chk-c"),
            blocked::Shown {
                steps: vec![serde_json::json!({"call": "one"})],
                expected: serde_json::json!({"returns": null}),
                got: serde_json::json!({"status": "raised"}),
            },
        )]);
        let base_claims = BTreeSet::from([id("clm-a")]);
        let findings = findings_of(
            vec![group(vec!["clm-a", "clm-b"]), group(vec!["clm-b"])],
            &two_claims(),
            &shown,
            &base_claims,
        )
        .expect("findings");
        assert_eq!(
            findings,
            vec![
                FindingEntry::StepChanged {
                    operation: "WaitingQueue.__init__".to_owned(),
                    change: "raised".to_owned(),
                    exception: Some("ValueError".to_owned()),
                    check: id("chk-c"),
                    steps: vec![serde_json::json!({"call": "one"})],
                    expected: serde_json::json!({"returns": null}),
                    got: serde_json::json!({"status": "raised"}),
                    added_claim: false,
                },
                FindingEntry::StepChanged {
                    operation: "WaitingQueue.__init__".to_owned(),
                    change: "raised".to_owned(),
                    exception: Some("ValueError".to_owned()),
                    check: id("chk-c"),
                    steps: vec![serde_json::json!({"call": "one"})],
                    expected: serde_json::json!({"returns": null}),
                    got: serde_json::json!({"status": "raised"}),
                    added_claim: true,
                },
            ]
        );
    }

    #[test]
    fn an_unchecked_entry_of_a_claim_the_step_added_is_marked_added() {
        let entry = hypertrial_decision::Unchecked {
            claim: id("clm-a"),
            checks: vec![changed("chk-c", "obl-0002")],
            cause: hypertrial_decision::Cause {
                operation: "WaitingQueue.dequeue".to_owned(),
                change: hypertrial_decision::Change::Value,
                exception: None,
            },
        };
        let unchecked =
            unchecked_of(vec![entry], &two_claims(), &BTreeSet::new()).expect("entries");
        assert!(unchecked[0].added_claim, "{unchecked:?}");
    }

    #[test]
    fn an_unchecked_entry_copies_its_claim_and_obligation_sentences_and_names_its_cause() {
        let entry = hypertrial_decision::Unchecked {
            claim: id("clm-a"),
            checks: vec![changed("chk-c", "obl-0002")],
            cause: hypertrial_decision::Cause {
                operation: "WaitingQueue.dequeue".to_owned(),
                change: hypertrial_decision::Change::Value,
                exception: None,
            },
        };
        let unchecked = unchecked_of(vec![entry], &two_claims(), &BTreeSet::from([id("clm-a")]))
            .expect("entries");
        assert_eq!(
            unchecked,
            vec![UncheckedEntry {
                claim: id("clm-a"),
                sentence: CLAIM_A.to_owned(),
                checks: vec![id("chk-c")],
                obligations: vec![OBLIGATION_2.to_owned()],
                operation: "WaitingQueue.dequeue".to_owned(),
                change: "value".to_owned(),
                exception: None,
                added_claim: false,
            }]
        );
    }
}
