//! Provenance for the records a completed call wrote.

use crate::gateway::Completion;
use hypertrial_contracts::{Cost, Provenance, RecordId, Text};
use std::collections::BTreeMap;
use std::fmt;

impl Completion {
    /// The provenance for a record this call wrote: its model, prompt version, call identifier and the call's cost.
    ///
    /// Every record a call writes gets the same provenance, so the cost is the call's, not a share of it. Totals must
    /// count each call once, which [`total_cost`] does.
    pub fn provenance(&self) -> Provenance {
        Provenance::Model {
            model: self.model.clone(),
            prompt_version: self.prompt_version.clone(),
            call: self.call_id.clone(),
            cost: self.cost,
        }
    }
}

/// Records that cannot be summed as a total of calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttributionError {
    /// Two records name the same call but disagree about its model, prompt version or cost.
    Conflict {
        /// The call the two records disagree about.
        call: RecordId,
    },
    /// The total does not fit in the integer type.
    Overflow,
}

impl fmt::Display for AttributionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict { call } => {
                write!(f, "records of call {call} disagree about its provenance")
            }
            Self::Overflow => f.write_str("the total cost is too large to represent"),
        }
    }
}

impl std::error::Error for AttributionError {}

/// The total cost of the calls behind `provenances`, counting each call once.
///
/// Records that name the same call must agree on its model, prompt version and cost; a disagreement is an error.
/// Records with engine provenance cost nothing.
pub fn total_cost<'a>(
    provenances: impl IntoIterator<Item = &'a Provenance>,
) -> Result<Cost, AttributionError> {
    let mut calls: BTreeMap<&RecordId, (&Text, &Text, Cost)> = BTreeMap::new();
    for provenance in provenances {
        let Provenance::Model {
            model,
            prompt_version,
            call,
            cost,
        } = provenance
        else {
            continue;
        };
        let seen = (model, prompt_version, *cost);
        match calls.get(call) {
            Some(existing) if *existing != seen => {
                return Err(AttributionError::Conflict { call: call.clone() });
            }
            Some(_) => {}
            None => {
                calls.insert(call, seen);
            }
        }
    }
    let total = calls
        .values()
        .try_fold(0_u64, |sum, (_, _, cost)| {
            sum.checked_add(cost.micro_dollars())
        })
        .ok_or(AttributionError::Overflow)?;
    Ok(Cost::from_micro_dollars(total))
}
