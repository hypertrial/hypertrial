//! Stage S8: missing claims. One `missing-claim/2` call is made for each survivor of the search (S7), whose reply passes the
//! same validation as a stated claim (S1). An accepted claim is written with status `proposed`, the only use of that
//! status, and it is about the survivor's own subject. A survivor is listed as a gap with the claims proposed for it.
//!
//! This stage also lists each stated claim that derives no obligation as a suspected item (open decision O2). No
//! implementation can fail such a claim, so the build cannot test it.

use super::claims;
use super::execute::cited_paths;
use super::inventory::Inventory;
use super::state::{Gap, StageOut, State, Suspected};
use super::{BuildError, Halt, Run, Step};
use crate::prompt::missing_claim;
use hypertrial_contracts::{Basis, Claim, ClaimStatus, Record, RecordId};
use std::collections::BTreeSet;

/// Asks the model for each survivor's missing claims, writes the accepted ones as proposed claims, and lists the gaps.
pub(crate) fn run(run: &mut Run<'_>, inventory: &Inventory, state: &State) -> Step<StageOut> {
    let mut out = StageOut::default();
    let files = inventory.document_and_test_files();
    for survivor in &state.survivors {
        let Some(Record::Claim(claim)) = state.records.get(&survivor.claim) else {
            return Err(Halt::Failed(BuildError::Invariant(format!(
                "survivor {} is not a claim of the network",
                survivor.claim
            ))));
        };
        let subject = claim.subject().clone();
        let prompt = missing_claim::prompt(
            inventory.snapshot,
            &inventory.index,
            &inventory.package,
            &Record::Claim(claim.clone()),
            &survivor.implementation,
            &files,
        )?;
        let items = run
            .gather(missing_claim::STAGE, &prompt, &mut out, &|value, info| {
                let checked = claims::validate_reply(inventory, Basis::Stated, None, value, info)?;
                Ok(checked
                    .into_iter()
                    .map(|(label, item)| match item {
                        Ok(candidate) if candidate.subject != subject => (
                            label,
                            Err(format!(
                                "the subject is {}, not the survivor's subject {subject}",
                                candidate.subject
                            )),
                        ),
                        other => (label, other),
                    })
                    .collect())
            })?
            .items(missing_claim::STAGE)?;
        let proposed = claims::write(
            run,
            inventory,
            state,
            Basis::Stated,
            ClaimStatus::Proposed,
            items,
            &mut out,
        )?;
        out.gaps.push(Gap {
            claim: survivor.claim.clone(),
            implementation: survivor.implementation.clone(),
            proposed: sorted(proposed),
        });
    }
    out.suspected = no_obligation(state);
    Ok(out)
}

/// The stated claims of the state that derive no obligation, each listed once, in claim order.
fn no_obligation(state: &State) -> Vec<Suspected> {
    let derived: BTreeSet<&RecordId> = state
        .records
        .values()
        .filter_map(|record| match record {
            Record::Derives(edge) => Some(edge.from.id()),
            _ => None,
        })
        .collect();
    state
        .records
        .values()
        .filter_map(|record| match record {
            Record::Claim(claim)
                if claim.basis() == Basis::Stated
                    && claim.status() == ClaimStatus::Observed
                    && !derived.contains(&claim.common.id) =>
            {
                Some(unobligated(state, claim))
            }
            _ => None,
        })
        .collect()
}

/// The listing of one stated claim with no obligation.
fn unobligated(state: &State, claim: &Claim) -> Suspected {
    Suspected {
        question: format!(
            "{} derives no obligation, so no implementation can fail it: is the requirement tested?",
            claim.common.id
        ),
        claims: vec![claim.common.id.clone()],
        sources: cited_paths(state, claim),
        reasons: vec!["the claim derives no obligation".to_owned()],
    }
}

fn sorted(mut ids: Vec<RecordId>) -> Vec<RecordId> {
    ids.sort();
    ids
}
