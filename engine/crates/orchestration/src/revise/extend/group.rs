//! Steps 3 to 6 of the step for one group: the obligations of one subject, at most five (O96). The group's checks are written by
//! the `checks-change` stage, run on the base, reviewed by `check-review`, and run on the changed revision. What the group
//! makes is held in a [`GroupOut`] until the group is finished, so a stop loses only the group that was running.

use super::runs::{At, Ran, Trace, run_once};
use super::{Dropped, Ended, Kept, Sides, Why};
use crate::build::call::{Gathered, ask_group};
use crate::build::checks::{Asking, CHECKS_PER_CALL, INEXPRESSIBLE, ask_once, settle};
use crate::build::claims::common;
use crate::build::inventory::role_of;
use crate::build::state::{Rejected, StageOut, State};
use crate::build::{Halt, Run, Step};
use crate::ports::{Included, Part};
use crate::prompt::diff::{Unified, unified};
use crate::prompt::{check_review, checks_change};
use crate::validate::traces::StubSearch;
use hypertrial_contracts::{
    Check, CheckRef, Evidences, Obligation, Provenance, Purpose, Record, RecordId, RelPath,
    ResultRef, Revision, RunOutcome, SourceRole, Symbol,
};
use hypertrial_repository::FileChange;
use std::collections::{BTreeMap, BTreeSet};

/// The reason of a check whose review gave no accepted answer.
pub(super) const NOT_REVIEWED: &str = "the review gave no accepted answer for this check";
/// The reason a review gives when its answer reached the output limit.
const CUT: &str = "the answer reached the output limit";
/// The stage's suffix for a check with no accepted review, which tells it from a refused one.
const MISSING: &str = "not-reviewed";
/// The stage's suffix for the obligations of a part of a request whose reply is malformed after its repair (O96, S1).
const MALFORMED: &str = "malformed";
/// The stage's suffix for a check that `settle` refuses. Only `settle`'s refusals carry it, so a reading that is refused as a
/// label (a duplicate, say) never drops a check that was approved.
const REFUSED: &str = "refused";
/// The text the second request adds, before the obligations it names (O96, step 4).
const SECOND_REQUEST: &str = "A check was written for each of these obligations before, and it was run on version A. None of them qualified. A check qualifies when version A passes its body, fails its failing control, and passes its witness. The list gives, for each obligation, why its check did not qualify, and the trace that was at fault. The reason does not give the value the code returned: work it out again from the code of version A. Write a new check for each obligation, by the same rules.\n";

/// One group: the obligations of one subject, in rank order, and the file that defines the subject.
#[derive(Debug)]
pub(super) struct Group<'a> {
    /// The subject.
    pub(super) subject: Symbol,
    /// The code file of the base that defines the subject.
    pub(super) file: RelPath,
    /// The obligations, in rank order, at most `CHECKS_PER_CALL`.
    pub(super) obligations: Vec<&'a Obligation>,
}

/// What a finished group adds to the extension (O96). Nothing here is kept until the group is finished.
#[derive(Debug, Default)]
pub(super) struct GroupOut {
    /// The kept checks' records at the base: the check, its discharge, its result and the `evidences` edge.
    pub(super) base: Vec<Record>,
    /// The kept checks' results at the changed revision, with their `evidences` edges.
    pub(super) changed: Vec<Record>,
    pub(super) kept: Vec<Kept>,
    pub(super) dropped: Vec<Dropped>,
    pub(super) inexpressible: Vec<(RecordId, String)>,
    pub(super) malformed: Vec<String>,
    /// Runs asked of the runner in this group, restored or not.
    pub(super) check_runs: usize,
}

/// A check that did not qualify on the base: the check, and the reason and the trace the second request names.
#[derive(Debug, Clone)]
struct Failure {
    check: Check,
    reason: String,
    trace: String,
}

/// A check that passes and counts on the base and is approved by its review.
struct Approved {
    obligation: RecordId,
    check: Check,
    discharge: Record,
    base: CheckRunInfo,
}

/// The base run that qualified a check: its result, and the identifier of the result.
#[derive(Debug, Clone)]
struct CheckRunInfo {
    result: hypertrial_contracts::CheckResult,
}

/// Puts the asked obligations in groups of one subject, at most `CHECKS_PER_CALL` each, in the order of their best rank (O96).
/// An obligation whose subject no code file of the base defines is not asked for, and is listed as dropped.
pub(super) fn groups<'a>(
    sides: &Sides<'_>,
    asked: &[&'a Obligation],
) -> (Vec<Group<'a>>, Vec<Dropped>) {
    let code = sides.inventory.code_files();
    let mut groups: Vec<Group<'a>> = Vec::new();
    let mut open: BTreeMap<Symbol, usize> = BTreeMap::new();
    let mut dropped = Vec::new();
    for &obligation in asked {
        let subject = obligation.statement().subject.clone();
        let Some(file) = sides
            .inventory
            .file_of(&subject)
            .filter(|file| code.contains(file))
        else {
            dropped.push(Dropped {
                obligation: obligation.common.id.clone(),
                check: None,
                why: Why::NoCodeFile,
                reason: format!("no code file of the base defines {subject}"),
            });
            continue;
        };
        let full = open
            .get(&subject)
            .is_none_or(|&index| groups[index].obligations.len() == CHECKS_PER_CALL);
        if full {
            open.insert(subject.clone(), groups.len());
            groups.push(Group {
                subject: subject.clone(),
                file,
                obligations: Vec::new(),
            });
        }
        groups[open[&subject]].obligations.push(obligation);
    }
    (groups, dropped)
}

/// The diff of each changed file that is code of the package, on either side, as the request sends it (O96). A file with
/// no text on one side has no diff, and is listed by path.
pub(super) fn diffs(sides: &Sides<'_>) -> Result<(Vec<Included>, Vec<String>), Ended> {
    let package = sides.inventory.package.as_str();
    let mut parts = Vec::new();
    let mut no_diff = Vec::new();
    for change in sides.files {
        let code = paths_of(change)
            .into_iter()
            .any(|path| role_of(package, &path) == Some(SourceRole::Code));
        if !code {
            continue;
        }
        match unified(sides.base, sides.changed, change)? {
            Unified::Diff(part) => parts.push(part),
            Unified::Unchanged => {}
            Unified::NotText(path) => no_diff.push(path.to_string()),
        }
    }
    Ok((parts, no_diff))
}

/// The paths a change names on the base or the changed side.
pub(super) fn paths_of(change: &FileChange) -> Vec<RelPath> {
    match change {
        FileChange::Added(path) | FileChange::Removed(path) | FileChange::Modified(path) => {
            vec![path.clone()]
        }
        FileChange::Renamed { from, to } => vec![from.clone(), to.clone()],
        _ => Vec::new(),
    }
}

/// Runs steps 3 to 6 for one group, `number` being its place in the step (from 1). What the group makes is added to `out`,
/// which the caller keeps only when the group finishes.
pub(super) fn finish(
    run: &mut Run<'_>,
    sides: &Sides<'_>,
    diffs: &[Included],
    number: usize,
    group: &Group<'_>,
    out: &mut GroupOut,
) -> Result<(), Ended> {
    let base_revision = run.revision.clone();
    let base = At {
        snapshot: sides.base,
        revision: &base_revision,
        purpose: Purpose::Base,
    };
    let file = &group.file;
    let position: BTreeMap<RecordId, usize> = group
        .obligations
        .iter()
        .enumerate()
        .map(|(index, obligation)| (obligation.common.id.clone(), index))
        .collect();

    // Step 3, first request: the checks that the group's obligations get.
    let name = format!("checks-change/{number}/1");
    let Some(first) = staged(run, &name, out, |run, _| {
        checks_stage(run, sides, diffs, file, &group.obligations, None)
    })?
    else {
        malformed(group, out, "the first request of the group is malformed");
        return Ok(());
    };
    let (checks, mut discharges) = checks_of(&first);
    refusals(group, &first, out);

    // Step 4: each check runs on the base. A check that does not qualify is asked for once more, with its reason.
    let mut qualifying: BTreeMap<RecordId, (Check, CheckRunInfo)> = BTreeMap::new();
    let mut failing: BTreeMap<RecordId, Failure> = BTreeMap::new();
    for obligation in &group.obligations {
        let id = &obligation.common.id;
        let Some(check) = checks.get(id) else {
            continue;
        };
        let subject = obligation.statement().subject.clone();
        let ran = run_once(run, &base, check, &subject, 1)?;
        out.check_runs += 1;
        match judged(check, ran)? {
            Ok(info) => {
                qualifying.insert(id.clone(), (check.clone(), info));
            }
            Err(failure) => {
                failing.insert(id.clone(), failure);
            }
        }
    }
    if !failing.is_empty() {
        let again: Vec<&Obligation> = group
            .obligations
            .iter()
            .copied()
            .filter(|obligation| failing.contains_key(&obligation.common.id))
            .collect();
        let name = format!("checks-change/{number}/2");
        match staged(run, &name, out, |run, _| {
            checks_stage(run, sides, diffs, file, &again, Some(&failing))
        })? {
            Some(second) => {
                let (checks2, discharges2) = checks_of(&second);
                discharges.extend(discharges2);
                let unanswered2 = unanswered(&again, &second);
                for obligation in &again {
                    let id = &obligation.common.id;
                    let failure = &failing[id];
                    let Some(check) = checks2.get(id) else {
                        // Why the second request gave no check: its own reason, beside the first check's fault (O96, S2).
                        let first_fault = Some(failure.check.common.id.clone());
                        match unanswered2.get(id) {
                            Some(Unanswered::Inexpressible(reason)) => {
                                out.inexpressible.push((id.clone(), reason.clone()));
                            }
                            Some(Unanswered::Refused(reason)) => dropped(
                                out,
                                id,
                                first_fault,
                                Why::Refused,
                                format!("{reason}; the first check's fault: {}", failure.reason),
                            ),
                            Some(Unanswered::Malformed(reason)) => {
                                dropped(out, id, first_fault, Why::Malformed, reason.clone());
                            }
                            Some(Unanswered::NoAnswer) | None => {
                                dropped(out, id, first_fault, Why::Base, failure.reason.clone())
                            }
                        }
                        continue;
                    };
                    let subject = obligation.statement().subject.clone();
                    let ran = run_once(run, &base, check, &subject, 1)?;
                    out.check_runs += 1;
                    match judged(check, ran)? {
                        Ok(info) => {
                            qualifying.insert(id.clone(), (check.clone(), info));
                        }
                        Err(second_failure) => dropped(
                            out,
                            id,
                            Some(check.common.id.clone()),
                            Why::Base,
                            second_failure.reason,
                        ),
                    }
                }
            }
            // A malformed second request leaves the checks that already count, and drops the others (O96).
            None => {
                for obligation in &again {
                    let id = &obligation.common.id;
                    let failure = &failing[id];
                    dropped(
                        out,
                        id,
                        Some(failure.check.common.id.clone()),
                        Why::Malformed,
                        "the second request of the group is malformed".to_owned(),
                    );
                }
            }
        }
    }
    if qualifying.is_empty() {
        return Ok(());
    }

    // Step 5: the review of the checks that qualify, in the order of the obligations.
    let mut ordered: Vec<(RecordId, (Check, CheckRunInfo))> = qualifying.into_iter().collect();
    ordered.sort_by_key(|(id, _)| position[id]);
    let reviewed: Vec<&Obligation> = ordered
        .iter()
        .filter_map(|(id, _)| {
            group
                .obligations
                .iter()
                .copied()
                .find(|o| &o.common.id == id)
        })
        .collect();
    let traces: Vec<String> = ordered
        .iter()
        .map(|(_, (check, _))| trace_text(&check.body))
        .collect::<Result<_, _>>()?;
    let name = format!("check-review/{number}");
    let Some(review) = staged(run, &name, out, |run, _| {
        review_stage(run, sides, file, &reviewed, &traces, &name)
    })?
    else {
        for (id, (check, _)) in &ordered {
            dropped(
                out,
                id,
                Some(check.common.id.clone()),
                Why::Malformed,
                "the review's reply is malformed".to_owned(),
            );
        }
        return Ok(());
    };
    let mut approved: Vec<Approved> = Vec::new();
    for (id, (check, info)) in ordered {
        // Only `settle`'s refusals and the checks it left without an answer drop a check here. A reading that is refused as a
        // label is reported and never drops its check, since `settle` decides from the readings that stand.
        let refused_stage = format!("{name}/{REFUSED}");
        let missing_stage = format!("{name}/{MISSING}");
        let verdict = review.rejected.iter().find(|r| {
            r.item == format!("obligation {id}")
                && (r.stage == refused_stage || r.stage == missing_stage)
        });
        match verdict {
            Some(r) if r.stage == refused_stage => dropped(
                out,
                &id,
                Some(check.common.id.clone()),
                Why::Review,
                r.reason.clone(),
            ),
            Some(r) => dropped(
                out,
                &id,
                Some(check.common.id.clone()),
                Why::NotReviewed,
                r.reason.clone(),
            ),
            None => {
                let discharge = discharges.remove(&id).ok_or_else(|| {
                    Ended::Failed(crate::build::BuildError::Invariant(format!(
                        "check {} has no discharge",
                        check.common.id
                    )))
                })?;
                approved.push(Approved {
                    obligation: id,
                    check,
                    discharge,
                    base: info,
                });
            }
        }
    }

    // Step 6: each approved check runs on the changed revision. A failure there is run once more on both revisions, and
    // kept only when the base passes and counts and the change fails again.
    let changed = At {
        snapshot: sides.changed,
        revision: sides.revision,
        purpose: Purpose::Changed,
    };
    for item in approved {
        let subject = obligation_subject(group, &item.obligation);
        let first = run_once(run, &changed, &item.check, &subject, 1)?;
        out.check_runs += 1;
        let verdict: Result<(), (Why, String)> = match &first {
            Ran::None { reason } => Err((Why::NoResult, reason.clone())),
            Ran::Result { result, .. } if result.outcome == RunOutcome::Passed => Ok(()),
            Ran::Result { .. } => {
                let base_again = run_once(run, &base, &item.check, &subject, 2)?;
                let changed_again = run_once(run, &changed, &item.check, &subject, 2)?;
                out.check_runs += 2;
                if !base_again.qualifies() {
                    Err((Why::Unstable, "the base does not pass again".to_owned()))
                } else if !changed_again
                    .result()
                    .is_some_and(|result| result.outcome == RunOutcome::Failed)
                {
                    Err((Why::Unstable, "the change does not fail again".to_owned()))
                } else {
                    Ok(())
                }
            }
        };
        match verdict {
            Ok(()) => keep_check(out, sides, &item, &first, &base_revision)?,
            Err((why, reason)) => dropped(
                out,
                &item.obligation,
                Some(item.check.common.id.clone()),
                why,
                reason,
            ),
        }
    }
    Ok(())
}

/// Stores what a kept check adds: its record and discharge, its base result, and the changed result. The changed result is
/// the first run's, which is the one the finding compares.
fn keep_check(
    out: &mut GroupOut,
    sides: &Sides<'_>,
    item: &Approved,
    first_changed: &Ran,
    base_revision: &Revision,
) -> Result<(), Ended> {
    let Ran::Result {
        result: changed, ..
    } = first_changed
    else {
        return Ok(());
    };
    let base_result = &item.base.result;
    let claim = sides.claims.get(&item.obligation).cloned().ok_or_else(|| {
        Ended::Failed(crate::build::BuildError::Invariant(format!(
            "obligation {} has no claim",
            item.obligation
        )))
    })?;
    out.base.push(Record::Check(item.check.clone()));
    out.base.push(item.discharge.clone());
    out.base.push(Record::Result(base_result.clone()));
    out.base.push(Record::Evidences(evidences(
        base_result.common.id.clone(),
        item.check.common.id.clone(),
        base_revision,
    )?));
    out.changed.push(Record::Result((**changed).clone()));
    out.changed.push(Record::Evidences(evidences(
        changed.common.id.clone(),
        item.check.common.id.clone(),
        sides.revision,
    )?));
    out.kept.push(Kept {
        check: item.check.common.id.clone(),
        obligation: item.obligation.clone(),
        claim,
        base_result: base_result.common.id.clone(),
        result: changed.common.id.clone(),
    });
    Ok(())
}

fn evidences(result: RecordId, check: RecordId, revision: &Revision) -> Result<Evidences, Ended> {
    let id = RecordId::new(&format!("evidences-{result}-{check}"))
        .map_err(|error| Ended::Failed(crate::build::BuildError::Record(error.to_string())))?;
    Ok(Evidences {
        common: common(id, revision, Provenance::Engine),
        from: ResultRef::new(result),
        to: CheckRef::new(check),
    })
}

fn obligation_subject(group: &Group<'_>, obligation: &RecordId) -> Symbol {
    group
        .obligations
        .iter()
        .find(|o| &o.common.id == obligation)
        .map(|o| o.statement().subject.clone())
        .unwrap_or_else(|| group.subject.clone())
}

/// Judges a base run: `Ok` with its result when the check passes and counts, else the failure the second request names.
fn judged(check: &Check, ran: Ran) -> Result<Result<CheckRunInfo, Failure>, Ended> {
    Ok(match ran {
        Ran::Result {
            result,
            fault: None,
            ..
        } => Ok(CheckRunInfo { result: *result }),
        Ran::Result {
            fault: Some(fault), ..
        } => Err(Failure {
            trace: trace_text(trace_of(check, fault.trace))?,
            check: check.clone(),
            reason: fault.reason,
        }),
        Ran::None { reason } => Err(Failure {
            trace: trace_text(&check.body)?,
            check: check.clone(),
            reason,
        }),
    })
}

fn trace_of(check: &Check, which: Trace) -> &hypertrial_contracts::Trace {
    match which {
        Trace::Body => &check.body,
        Trace::FailingControl => &check.failing_control,
        Trace::Witness => &check.witness,
    }
}

/// The canonical JSON text of a trace, as the second request and the review send it.
fn trace_text(trace: &hypertrial_contracts::Trace) -> Result<String, Ended> {
    let bytes = serde_json_canonicalizer::to_vec(trace)
        .map_err(|error| Ended::Failed(crate::build::BuildError::Invariant(error.to_string())))?;
    String::from_utf8(bytes)
        .map_err(|error| Ended::Failed(crate::build::BuildError::Invariant(error.to_string())))
}

fn dropped(
    out: &mut GroupOut,
    obligation: &RecordId,
    check: Option<RecordId>,
    why: Why,
    reason: String,
) {
    out.dropped.push(Dropped {
        obligation: obligation.clone(),
        check,
        why,
        reason,
    });
}

/// Every obligation of a group whose reply is malformed is dropped, with the stage's reason.
fn malformed(group: &Group<'_>, out: &mut GroupOut, reason: &str) {
    for obligation in &group.obligations {
        dropped(
            out,
            &obligation.common.id,
            None,
            Why::Malformed,
            reason.to_owned(),
        );
    }
}

/// Runs one stage of the group and returns its state, or `None` when the reply is malformed after its repair. A malformed
/// reply is final in this step: it is named in the report, and nothing else is asked of its stage.
fn staged(
    run: &mut Run<'_>,
    name: &str,
    out: &mut GroupOut,
    work: impl FnOnce(&mut Run<'_>, &State) -> Step<StageOut>,
) -> Result<Option<State>, Ended> {
    let mut state = State::default();
    match run.stage(name, &mut state, work) {
        Ok(()) => {
            // A repair that was malformed in final mode keeps the first reply's accepted items, and is named here (SF2).
            let repaired = [checks_change::STAGE, check_review::STAGE]
                .iter()
                .any(|stage| {
                    state
                        .counts
                        .contains_key(&format!("{stage}.repair_malformed"))
                });
            // A part of the request that was malformed names the stage too (S1).
            let halved = state
                .rejected
                .iter()
                .any(|rejected| rejected.stage == format!("{}/{MALFORMED}", checks_change::STAGE));
            if repaired || halved {
                out.malformed.push(name.to_owned());
            }
            Ok(Some(state))
        }
        Err(Halt::Malformed { .. }) => {
            out.malformed.push(name.to_owned());
            Ok(None)
        }
        Err(halt) => Err(halt.into()),
    }
}

/// The checks and their discharges of a stage's held records, by the obligation each discharges.
fn checks_of(state: &State) -> (BTreeMap<RecordId, Check>, BTreeMap<RecordId, Record>) {
    let mut by_id: BTreeMap<RecordId, Check> = BTreeMap::new();
    let mut discharges: BTreeMap<RecordId, Record> = BTreeMap::new();
    for record in &state.held {
        match record {
            Record::Check(check) => {
                by_id.insert(check.common.id.clone(), check.clone());
            }
            Record::Discharges(edge) => {
                discharges.insert(edge.to.id().clone(), record.clone());
            }
            _ => {}
        }
    }
    let mut checks = BTreeMap::new();
    for (obligation, record) in &discharges {
        if let Record::Discharges(edge) = record
            && let Some(check) = by_id.get(edge.from.id())
        {
            checks.insert(obligation.clone(), check.clone());
        }
    }
    (checks, discharges)
}

/// Why an obligation of a request has no check in its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Unanswered {
    /// The model said the obligation cannot be expressed as a check, with its reason.
    Inexpressible(String),
    /// The model's answer was refused, with the reason of the refusal.
    Refused(String),
    /// The part of the request that holds the obligation is malformed after its repair.
    Malformed(String),
    /// No answer named the obligation.
    NoAnswer,
}

/// The obligations of `obligations` that `state` gives no check, each with why. A rejection names its obligation by its label.
fn unanswered(obligations: &[&Obligation], state: &State) -> BTreeMap<RecordId, Unanswered> {
    let answered: BTreeSet<RecordId> = state
        .held
        .iter()
        .filter_map(|record| match record {
            Record::Discharges(edge) => Some(edge.to.id().clone()),
            _ => None,
        })
        .collect();
    let malformed = format!("{}/{MALFORMED}", checks_change::STAGE);
    let mut found: BTreeMap<RecordId, Unanswered> = BTreeMap::new();
    for rejected in &state.rejected {
        let Some(id) = rejected.item.strip_prefix("obligation ") else {
            continue;
        };
        let Ok(id) = RecordId::new(id) else {
            continue;
        };
        if answered.contains(&id) || !obligations.iter().any(|o| o.common.id == id) {
            continue;
        }
        let why = if rejected.stage == malformed {
            Unanswered::Malformed(rejected.reason.clone())
        } else {
            match rejected.reason.strip_prefix(INEXPRESSIBLE) {
                Some(reason) => Unanswered::Inexpressible(reason.to_owned()),
                None => Unanswered::Refused(rejected.reason.clone()),
            }
        };
        found.entry(id).or_insert(why);
    }
    for obligation in obligations {
        let id = &obligation.common.id;
        if !answered.contains(id) {
            found.entry(id.clone()).or_insert(Unanswered::NoAnswer);
        }
    }
    found
}

/// Lists the obligations of the first request that gave no check: an inexpressible one with its reason, and any other as
/// dropped with the reason its refusal gives, or that the reply gave no answer for it.
fn refusals(group: &Group<'_>, state: &State, out: &mut GroupOut) {
    for (id, why) in unanswered(&group.obligations, state) {
        match why {
            Unanswered::Inexpressible(reason) => out.inexpressible.push((id, reason)),
            Unanswered::Refused(reason) => dropped(out, &id, None, Why::Refused, reason),
            Unanswered::Malformed(reason) => dropped(out, &id, None, Why::Malformed, reason),
            Unanswered::NoAnswer => dropped(
                out,
                &id,
                None,
                Why::Refused,
                "the reply gave no answer for it".to_owned(),
            ),
        }
    }
}

/// One request for the group's obligations, with the second request's text when `again` is given (O96, step 4).
fn checks_stage(
    run: &mut Run<'_>,
    sides: &Sides<'_>,
    diffs: &[Included],
    file: &RelPath,
    obligations: &[&Obligation],
    again: Option<&BTreeMap<RecordId, Failure>>,
) -> Step<StageOut> {
    let mut out = StageOut::default();
    let asking = Asking {
        index: &sides.inventory.index,
        package: &sides.inventory.package,
        stubs: StubSearch::NotRequired,
    };
    let answers = ask_group(
        run,
        checks_change::STAGE,
        &mut out,
        obligations,
        &|obligation: &&Obligation| format!("obligation {}", obligation.common.id),
        &|run, group, out| {
            let records: Vec<Record> = group
                .iter()
                .map(|obligation| Record::Obligation((*obligation).clone()))
                .collect();
            let mut prompt = checks_change::prompt(
                sides.base,
                file,
                diffs.to_vec(),
                &records,
                &sides.inventory.package,
            )?;
            if let Some(again) = again {
                prompt
                    .parts
                    .push(Part::Instruction(second_request(group, again)));
            }
            let mut local = StageOut::default();
            let answer = ask_once(run, &asking, &prompt, group, &mut local)?;
            relabel(&mut local.rejected, group);
            out.rejected.append(&mut local.rejected);
            for (name, count) in local.counts {
                out.count(&name, count);
            }
            // A malformed part of the request drops its own obligations, and the other parts of a cut-off group go on (O96, S1).
            Ok(match answer {
                Gathered::Malformed(reason) => {
                    for obligation in group {
                        out.rejected.push(Rejected {
                            stage: format!("{}/{MALFORMED}", checks_change::STAGE),
                            item: format!("obligation {}", obligation.common.id),
                            reason: format!(
                                "the reply for its part of the request is malformed after its repair: {reason}"
                            ),
                            record: None,
                        });
                    }
                    Gathered::Items(Vec::new())
                }
                items => items,
            })
        },
    )?;
    settle(run, checks_change::STAGE, answers, &mut out)?;
    Ok(out)
}

/// The second request's text: each obligation of the request, with the reason its check did not qualify and the trace that
/// was at fault.
fn second_request(group: &[&Obligation], again: &BTreeMap<RecordId, Failure>) -> String {
    let mut text = String::from(SECOND_REQUEST);
    for (index, obligation) in group.iter().enumerate() {
        if let Some(failure) = again.get(&obligation.common.id) {
            text.push_str(&format!(
                "\nobligation {}: {}\ntrace: {}\n",
                index + 1,
                failure.reason,
                failure.trace
            ));
        }
    }
    text
}

/// Names a refusal by its obligation, when its label names a check of the request (`check N`). Other labels are kept.
fn relabel(rejected: &mut [Rejected], group: &[&Obligation]) {
    for entry in rejected {
        let Some(number) = entry
            .item
            .strip_prefix("check ")
            .and_then(|number| number.parse::<usize>().ok())
        else {
            continue;
        };
        if let Some(obligation) = number.checked_sub(1).and_then(|index| group.get(index)) {
            entry.item = format!("obligation {}", obligation.common.id);
        }
    }
}

/// The review of the qualifying checks (O96, step 5). Each refusal is listed under the review's stage, and each check with no
/// accepted answer under the same stage with the `not-reviewed` suffix.
fn review_stage(
    run: &mut Run<'_>,
    sides: &Sides<'_>,
    file: &RelPath,
    obligations: &[&Obligation],
    traces: &[String],
    name: &str,
) -> Step<StageOut> {
    let records: Vec<Record> = obligations
        .iter()
        .map(|obligation| Record::Obligation((*obligation).clone()))
        .collect();
    let prompt =
        check_review::prompt(sides.base, file, &records, traces, &sides.inventory.package)?;
    let mut out = StageOut::default();
    let count = obligations.len();
    let gathered = run.gather(check_review::STAGE, &prompt, &mut out, &|value, _info| {
        check_review::read_reviews(value, count)
    })?;
    for entry in out.rejected.iter_mut() {
        entry.stage = name.to_owned();
    }
    match gathered {
        Gathered::Items(reviews) => {
            let (kept, refusals) = check_review::settle(&reviews);
            for (index, obligation) in obligations.iter().enumerate() {
                let number = index + 1;
                if kept.iter().any(|review| review.check == number) {
                    continue;
                }
                let refused = refusals.iter().find(|refusal| refusal.check == number);
                match refused {
                    Some(refusal) => out.rejected.push(Rejected {
                        stage: format!("{name}/{REFUSED}"),
                        item: format!("obligation {}", obligation.common.id),
                        reason: refusal.reason.clone(),
                        record: None,
                    }),
                    None => out.rejected.push(Rejected {
                        stage: format!("{name}/{MISSING}"),
                        item: format!("obligation {}", obligation.common.id),
                        reason: NOT_REVIEWED.to_owned(),
                        record: None,
                    }),
                }
            }
        }
        Gathered::Cut(_) => {
            for obligation in obligations {
                out.rejected.push(Rejected {
                    stage: format!("{name}/{MISSING}"),
                    item: format!("obligation {}", obligation.common.id),
                    reason: CUT.to_owned(),
                    record: None,
                });
            }
        }
        Gathered::Malformed(reason) => {
            return Err(Halt::Malformed {
                stage: check_review::STAGE,
                reason,
            });
        }
    }
    relabel(&mut out.rejected, obligations);
    Ok(out)
}
