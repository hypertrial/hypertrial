//! Step 2, the fill (O95): inferred claims for the changed symbols that have none, read from the base snapshot. Its stages are
//! `claims-inferred`, `obligations` and `fidelity`, once each. A claim with no obligation after `fidelity` is not kept, so it
//! neither counts as a claim here nor fills its symbol.

use super::{Ended, Stopped};
use crate::build::claims;
use crate::build::inventory::Inventory;
use crate::build::state::{StageOut, State};
use crate::build::{Halt, Refusal, Run, obligations};
use crate::prompt;
use hypertrial_contracts::{Record, RecordId, Symbol};
use std::collections::BTreeSet;

/// What the fill made.
#[derive(Debug, Default)]
pub(super) struct Filled {
    /// The claims with an obligation, their obligations and derives edges, and the sources the stages wrote. The base's
    /// sources are not among them.
    pub(super) records: Vec<Record>,
    /// The symbols that gained a claim with an obligation.
    pub(super) filled: BTreeSet<Symbol>,
    /// Set when a budget stop ended the fill. Nothing of the fill is kept then, and the step asks no stored claim.
    pub(super) stopped: Option<Stopped>,
    /// The stage whose reply was malformed after its repair, when one ended the fill.
    pub(super) malformed: Vec<String>,
}

/// Whether a stage of the fill went through, or its reply was malformed, which ends the fill.
enum Next {
    Go,
    Malformed,
}

/// Runs the fill over `symbols`, which the selection gave, with the base's `records`. A malformed reply of `claims-inferred`
/// or `obligations` ends the fill; a malformed `fidelity` reply, or one of its re-derivations, leaves only its claim uncovered
/// (O97). A budget stop is reported in [`Filled::stopped`], and other faults end the step.
pub(super) fn run(
    run: &mut Run<'_>,
    inventory: &Inventory,
    base_records: &[Record],
    symbols: &BTreeSet<Symbol>,
    unfinished: usize,
) -> Result<Filled, Ended> {
    let mut state = State::default();
    let mut malformed = Vec::new();
    // The base's sources, so that `known_sources` reuses them; `derive` and `judge` read only the new claims.
    for record in base_records {
        if let Record::Source(_) = record {
            state.records.insert(record.id().clone(), record.clone());
        }
    }
    let base: BTreeSet<RecordId> = state.records.keys().cloned().collect();
    let claims = stage(
        run,
        &mut state,
        &mut malformed,
        prompt::claims_inferred::STAGE,
        |run, state| claims::inferred(run, inventory, state, Some(symbols)),
    );
    let mut next = claims;
    if let Ok(Next::Go) = next {
        next = stage(
            run,
            &mut state,
            &mut malformed,
            prompt::obligations::STAGE,
            |run, state| obligations::derive(run, inventory, state),
        );
    }
    if let Ok(Next::Go) = next {
        next = stage(
            run,
            &mut state,
            &mut malformed,
            prompt::fidelity::STAGE,
            |run, state| obligations::judge_with(run, inventory, state, Refusal::Step),
        );
    }
    match next {
        Ok(_) => {
            // The claims whose judgement a refused reply left uncovered, by the stage that got the reply (the counts of the
            // stage, which a resume replays too).
            // A stage is listed once: a stage that halts is named by `stage`, and only the fidelity judgement is counted here, one
            // key per stage, and it never halts (a refused reply leaves its claim uncovered).
            for (name, count) in &state.counts {
                if let Some(stage) = name.strip_prefix("fill.malformed.")
                    && *count > 0
                {
                    malformed.push(stage.to_owned());
                }
            }
            Ok(Filled {
                malformed,
                ..kept(&state, &base)
            })
        }
        // A budget stop ends the step, and nothing of the fill is kept.
        Err(Ended::Stop { stage, reason }) => Ok(Filled {
            stopped: Some(Stopped {
                stage,
                reason,
                unfinished,
            }),
            ..Filled::default()
        }),
        Err(other) => Err(other),
    }
}

/// Runs one stage of the fill. A malformed reply is named in `malformed` and reported as [`Next::Malformed`]; the other halts
/// become [`Ended`].
fn stage(
    run: &mut Run<'_>,
    state: &mut State,
    malformed: &mut Vec<String>,
    name: &str,
    work: impl FnOnce(&mut Run<'_>, &State) -> crate::build::Step<StageOut>,
) -> Result<Next, Ended> {
    match run.stage(name, state, work) {
        Ok(()) => Ok(Next::Go),
        Err(Halt::Malformed { .. }) => {
            malformed.push(name.to_owned());
            Ok(Next::Malformed)
        }
        Err(halt) => Err(halt.into()),
    }
}

/// The new records that have an obligation, and the symbols they fill.
pub(super) fn kept(state: &State, base: &BTreeSet<RecordId>) -> Filled {
    let with_obligation: BTreeSet<&RecordId> = state
        .records
        .values()
        .filter_map(|record| match record {
            Record::Derives(edge) => Some(edge.from.id()),
            _ => None,
        })
        .collect();
    // A claim without an obligation is not kept, so an edge that names it is not kept either.
    let dropped: BTreeSet<&RecordId> = state
        .records
        .iter()
        .filter(|(id, record)| {
            matches!(record, Record::Claim(_))
                && !base.contains(*id)
                && !with_obligation.contains(*id)
        })
        .map(|(id, _)| id)
        .collect();
    let mut records = Vec::new();
    let mut filled = BTreeSet::new();
    for (id, record) in &state.records {
        if base.contains(id) {
            continue;
        }
        match record {
            Record::Claim(claim) => {
                if with_obligation.contains(id) {
                    filled.insert(claim.subject().clone());
                    records.push(record.clone());
                }
            }
            _ if names_any(record, &dropped) => {}
            _ => records.push(record.clone()),
        }
    }
    // A source or an assumption that no kept edge names was written for a claim that is not kept, or for none: it is dropped
    // with that claim, so it is neither stored nor reported missing (O97).
    let named: BTreeSet<RecordId> = records
        .iter()
        .filter_map(|record| match record {
            Record::Cites(edge) => Some(edge.to.id().clone()),
            Record::RestsOn(edge) => Some(edge.to.id().clone()),
            _ => None,
        })
        .collect();
    records.retain(|record| match record {
        Record::Source(_) | Record::Assumption(_) => named.contains(record.id()),
        _ => true,
    });
    Filled {
        records,
        filled,
        stopped: None,
        malformed: Vec::new(),
    }
}

/// Whether an edge of the fill names one of the claims in `claims` as its `from`, or as the `to` of a `DependsOn`.
fn names_any(record: &Record, claims: &BTreeSet<&RecordId>) -> bool {
    let (from, to) = match record {
        Record::Cites(edge) => (Some(edge.from.id()), None),
        Record::RestsOn(edge) => (Some(edge.from.id()), None),
        Record::Derives(edge) => (Some(edge.from.id()), None),
        Record::DependsOn(edge) => (Some(edge.from.id()), Some(edge.to.id())),
        _ => return false,
    };
    from.into_iter().chain(to).any(|id| claims.contains(id))
}
