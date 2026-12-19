//! What a build carries from stage to stage: the records written so far, the records held for a later stage, and the
//! counts and lists the report needs. A stage returns a [`StageOut`]; the build journals it and then absorbs it.

use super::BuildError;
use hypertrial_contracts::{Claim, Record, RecordId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A refused item, with the stage that refused it and the reason in words. The rejected list of the report is these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rejected {
    /// The stage that refused the item.
    pub stage: String,
    /// The item: a position in the reply, such as `claims[2]`, or a whole reply.
    pub item: String,
    /// Why it was refused.
    pub reason: String,
}

/// The output of one stage. Written records are stored and joined to the network. Held records wait for a later stage.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StageOut {
    /// Records the stage writes.
    pub written: Vec<Record>,
    /// Records the stage holds, not written, for a later stage.
    pub held: Vec<Record>,
    /// Items the stage refused.
    pub rejected: Vec<Rejected>,
    /// Counts the stage adds to the report, by name.
    pub counts: BTreeMap<String, u64>,
    /// Claims the stage listed as not covered by their obligations.
    pub uncovered: Vec<String>,
}

/// A failing check whose claim is stated: the report lists it as an input to Sources Disagree, and the check is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DisagreeInput {
    /// The claim, which is stated.
    pub claim: RecordId,
    /// The obligation the check discharges.
    pub obligation: RecordId,
    /// The check.
    pub check: RecordId,
    /// The result of its run, whose outcome is `failed`.
    pub result: RecordId,
    /// The files the claim cites.
    pub sources: Vec<String>,
}

/// The build's state. Records are keyed by identifier, so a lookup is by id and the order is the identifier order.
#[derive(Debug, Default)]
pub struct State {
    /// Records written so far, by identifier.
    pub records: BTreeMap<RecordId, Record>,
    /// Records held for a later stage.
    pub held: Vec<Record>,
    /// Refused items, in the order they were refused.
    pub rejected: Vec<Rejected>,
    /// Counts, by name.
    pub counts: BTreeMap<String, u64>,
    /// Claims listed as not covered.
    pub uncovered: Vec<String>,
    /// The check runs that feed Sources Disagree.
    pub disagree: Vec<DisagreeInput>,
    /// Claims the status rule holds back, with the reasons, in claim order.
    pub holds: Vec<HeldClaim>,
}

/// A claim the status rule does not corroborate, with each reason it is held, in words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HeldClaim {
    /// The claim.
    pub claim: RecordId,
    /// Why it is held: each obligation without an accepted chain, each failed check, or an unresolved subject.
    pub reasons: Vec<String>,
}

impl State {
    /// Adds a stage's output. A written record whose identifier is already present is an error, since ids are never
    /// reused.
    pub fn absorb(&mut self, out: StageOut) -> Result<(), BuildError> {
        for record in out.written {
            let id = record.id().clone();
            if self.records.insert(id.clone(), record).is_some() {
                return Err(BuildError::Invariant(format!(
                    "record {id} was written twice"
                )));
            }
        }
        self.held = out.held;
        self.rejected.extend(out.rejected);
        for (name, count) in out.counts {
            self.count(&name, count);
        }
        self.uncovered.extend(out.uncovered);
        Ok(())
    }

    /// Adds `by` to the count `name`.
    pub fn count(&mut self, name: &str, by: u64) {
        let entry = self.counts.entry(name.to_owned()).or_insert(0);
        *entry = entry.saturating_add(by);
    }

    /// The claims written so far, in identifier order.
    pub fn claims(&self) -> Vec<&Claim> {
        self.records
            .values()
            .filter_map(|record| match record {
                Record::Claim(claim) => Some(claim),
                _ => None,
            })
            .collect()
    }

    /// The claim records written so far, in identifier order.
    pub fn claim_records(&self) -> Vec<Record> {
        self.records
            .values()
            .filter(|record| matches!(record, Record::Claim(_)))
            .cloned()
            .collect()
    }
}

impl StageOut {
    /// Adds `by` to the count `name`.
    pub fn count(&mut self, name: &str, by: u64) {
        let entry = self.counts.entry(name.to_owned()).or_insert(0);
        *entry = entry.saturating_add(by);
    }
}
