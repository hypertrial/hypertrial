//! Stage S2: `depends_on` edges between claims. Both ends are claims of this build and differ. An edge that would close a
//! cycle is dropped, in identifier order, so the result is a valid network whatever order the model listed its edges in.

use super::call::{Checked, Keyed};
use super::claims::{common, model};
use super::journal::CallInfo;
use super::state::{StageOut, State};
use super::{Run, Step};
use crate::prompt;
use crate::validate::{array, exact_keys, integer};
use hypertrial_contracts::{ClaimRef, DependsOn, Record, RecordId};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// A dependency the model proposed, validated and not yet written. `from` depends on `to`.
#[derive(Debug, Clone)]
pub(crate) struct Edge {
    from: RecordId,
    to: RecordId,
    info: CallInfo,
}

impl Keyed for Edge {
    fn key(&self) -> String {
        format!("{}\u{1f}{}", self.from, self.to)
    }
}

/// Stage S2. Makes one call when there are at least two claims.
pub(crate) fn derive(run: &mut Run<'_>, state: &State) -> Step<StageOut> {
    let mut out = StageOut::default();
    let claims = state.claim_records();
    if claims.len() < 2 {
        return Ok(out);
    }
    let numbered: Vec<RecordId> = claims.iter().map(|claim| claim.id().clone()).collect();
    let prompt = prompt::edges::prompt(&claims)?;
    let mut items = run
        .gather(prompt::edges::STAGE, &prompt, &mut out, &|value, info| {
            validate_reply(&numbered, value, info)
        })?
        .items(prompt::edges::STAGE)?;
    items.sort_by_key(|edge| edge.key());
    let mut accepted: BTreeMap<RecordId, BTreeSet<RecordId>> = BTreeMap::new();
    for edge in items {
        if reaches(&accepted, &edge.to, &edge.from) {
            out.rejected.push(super::state::Rejected {
                stage: prompt::edges::STAGE.to_owned(),
                item: format!("{} -> {}", edge.from, edge.to),
                reason: "the edge would close a dependency cycle".to_owned(),
                record: None,
            });
            continue;
        }
        let id = RecordId::new(&format!("depends_on-{}-{}", edge.from, edge.to))?;
        let record = DependsOn {
            common: common(id, &run.revision, model(&edge.info)),
            from: ClaimRef::new(edge.from.clone()),
            to: ClaimRef::new(edge.to.clone()),
        };
        accepted
            .entry(edge.from.clone())
            .or_default()
            .insert(edge.to.clone());
        out.written.push(Record::DependsOn(record));
    }
    let count = u64::try_from(out.written.len()).unwrap_or(u64::MAX);
    if count > 0 {
        out.counts.insert("edges.depends_on".to_owned(), count);
    }
    Ok(out)
}

/// The shape of a reply: a list of edges between claim numbers.
fn validate_reply(numbered: &[RecordId], value: &Value, info: &CallInfo) -> Checked<Edge> {
    let object = value.as_object().ok_or("the reply is not a JSON object")?;
    exact_keys(object, &["edges"], "the reply")?;
    let edges = array(object, "edges")?;
    Ok(edges
        .iter()
        .enumerate()
        .map(|(index, item)| (format!("edges[{index}]"), check_edge(numbered, item, info)))
        .collect())
}

fn check_edge(numbered: &[RecordId], value: &Value, info: &CallInfo) -> Result<Edge, String> {
    let object = value.as_object().ok_or("the edge is not an object")?;
    exact_keys(object, &["from", "to"], "the edge")?;
    let from = pick(numbered, integer(object, "from")?)?;
    let to = pick(numbered, integer(object, "to")?)?;
    if from == to {
        return Err("a claim does not depend on itself".to_owned());
    }
    Ok(Edge {
        from,
        to,
        info: info.clone(),
    })
}

/// The claim with the given number, counted from 1.
fn pick(numbered: &[RecordId], number: u32) -> Result<RecordId, String> {
    usize::try_from(number)
        .ok()
        .and_then(|number| number.checked_sub(1))
        .and_then(|index| numbered.get(index))
        .cloned()
        .ok_or_else(|| format!("claim {number} is not in the list"))
}

/// Whether `target` is reachable from `start` along accepted edges.
fn reaches(
    accepted: &BTreeMap<RecordId, BTreeSet<RecordId>>,
    start: &RecordId,
    target: &RecordId,
) -> bool {
    let mut seen: BTreeSet<&RecordId> = BTreeSet::new();
    let mut stack = vec![start];
    while let Some(node) = stack.pop() {
        if node == target {
            return true;
        }
        if !seen.insert(node) {
            continue;
        }
        if let Some(next) = accepted.get(node) {
            stack.extend(next.iter());
        }
    }
    false
}
