//! Step 2, the fill (O95): inferred claims for the changed symbols that have none, read from the base snapshot. Its stages are
//! `claims-inferred`, `obligations` and `fidelity`, once each. A claim with no obligation after `fidelity` is not kept, so it
//! neither counts as a claim here nor fills its symbol.

use super::{Ended, Stopped};
use crate::build::claims;
use crate::build::inventory::Inventory;
use crate::build::state::{StageOut, State};
use crate::build::{Halt, Run, obligations};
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
}

/// Whether a stage of the fill went through, or its reply was malformed, which ends the fill.
enum Next {
    Go,
    Malformed,
}

/// Runs the fill over `symbols`, which the selection gave, with the base's `records`. A malformed reply of `claims-inferred`
/// or `obligations` ends the fill; a malformed `fidelity` reply is counted by the build's judgement. A budget stop is reported in
/// [`Filled::stopped`], and other faults end the step.
pub(super) fn run(
    run: &mut Run<'_>,
    inventory: &Inventory,
    base_records: &[Record],
    symbols: &BTreeSet<Symbol>,
    unfinished: usize,
) -> Result<Filled, Ended> {
    let mut state = State::default();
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
        prompt::claims_inferred::STAGE,
        |run, state| claims::inferred(run, inventory, state, Some(symbols)),
    );
    let mut next = claims;
    if let Ok(Next::Go) = next {
        next = stage(run, &mut state, prompt::obligations::STAGE, |run, state| {
            obligations::derive(run, inventory, state)
        });
    }
    if let Ok(Next::Go) = next {
        next = stage(run, &mut state, prompt::fidelity::STAGE, |run, state| {
            obligations::judge(run, inventory, state)
        });
    }
    match next {
        Ok(_) => Ok(kept(&state, &base)),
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

/// Runs one stage of the fill. A malformed reply is reported as [`Next::Malformed`]; the other halts become [`Ended`].
fn stage(
    run: &mut Run<'_>,
    state: &mut State,
    name: &str,
    work: impl FnOnce(&mut Run<'_>, &State) -> crate::build::Step<StageOut>,
) -> Result<Next, Ended> {
    match run.stage(name, state, work) {
        Ok(()) => Ok(Next::Go),
        Err(Halt::Malformed { .. }) => Ok(Next::Malformed),
        Err(halt) => Err(halt.into()),
    }
}

/// The new records that have an obligation, and the symbols they fill.
fn kept(state: &State, base: &BTreeSet<RecordId>) -> Filled {
    let with_obligation: BTreeSet<&RecordId> = state
        .records
        .values()
        .filter_map(|record| match record {
            Record::Derives(edge) => Some(edge.from.id()),
            _ => None,
        })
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
            _ => records.push(record.clone()),
        }
    }
    Filled {
        records,
        filled,
        stopped: None,
    }
}
