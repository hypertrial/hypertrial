//! Stage S4: checks. For each obligation of a code file's claims, the model proposes one check: a body, a failing control and
//! a witness, each a trace. A check is parsed by the contracts crate and checked against the symbol index. Checks are held,
//! not written, until the execute stage (S5) runs them.

use super::call::{Checked, Keyed, ask_group};
use super::claims::{common, model};
use super::inventory::Inventory;
use super::journal::CallInfo;
use super::state::{Rejected, StageOut, State};
use super::{Run, Step};
use crate::ports::IdKind;
use crate::prompt::checks as prompt_checks;
use crate::validate::contract::{Hierarchy, Unsearchable};
use crate::validate::traces::{check_rules, decode_trace, parse_check};
use crate::validate::{array, exact_keys, integer};
use hypertrial_contracts::{
    Check, CheckRef, Discharges, Obligation, ObligationRef, Record, RecordId, Symbol,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::collections::BTreeSet;

/// A check the model proposed, parsed and checked, with its obligation, and not yet numbered.
#[derive(Debug, Clone)]
pub(crate) struct Proposal {
    obligation: RecordId,
    check: Check,
    info: CallInfo,
}

impl Keyed for Proposal {
    /// The obligation and the three traces. The provenance is left out, so a check the model repeats in a repair is the
    /// same item, and it is not a second check.
    fn key(&self) -> String {
        format!(
            "{}\u{1f}{:?}\u{1f}{:?}\u{1f}{:?}",
            self.obligation, self.check.body, self.check.failing_control, self.check.witness
        )
    }
}

/// The most obligations one `checks` call carries. A subject's obligations are split into consecutive calls of at most this
/// many, because one reply for more than that can exceed the output limit (O73).
pub(crate) const CHECKS_PER_CALL: usize = 5;

/// Stage S4. One call per group of at most `CHECKS_PER_CALL` obligations of one subject, in each code file that defines
/// the subject of a written obligation.
pub(crate) fn propose(run: &mut Run<'_>, inventory: &Inventory, state: &State) -> Step<StageOut> {
    let mut out = StageOut::default();
    let subjects = subjects_of_obligations(state);
    let mut proposals = Vec::new();
    // One hierarchy for the stage, so each class's order is computed once (O75).
    let mut hierarchy = Hierarchy::new(&inventory.index, &inventory.package);
    for file in inventory.code_files() {
        let candidates: Vec<&Obligation> = state
            .records
            .values()
            .filter_map(|record| match record {
                Record::Obligation(obligation) => Some(obligation),
                _ => None,
            })
            .filter(|obligation| {
                subjects
                    .get(&obligation.common.id)
                    .and_then(|subject| inventory.file_of(subject))
                    .as_ref()
                    == Some(&file)
            })
            .collect();
        // An obligation whose subject no check can search is not asked (O75 and the stub search). It is listed with its rule
        // and kept in the report as unchecked, and the search reads the rule. An `__init__` whose constructor is the package's is
        // asked, and is marked, since the stub search cannot stub it. Every other obligation is asked.
        let mut owned = Vec::new();
        for obligation in candidates {
            let id = &obligation.common.id;
            match hierarchy.unsearchable(&obligation.statement().subject) {
                Some(Unsearchable::Init) => {
                    out.unsearchable.push((id.clone(), Unsearchable::Init));
                    owned.push(obligation);
                }
                Some(rule) => {
                    let reason = rule.reason().unwrap_or_default().to_owned();
                    out.rejected.push(Rejected {
                        stage: prompt_checks::STAGE.to_owned(),
                        item: format!("obligation {id}"),
                        reason: format!("not checkable: {reason}"),
                        record: None,
                    });
                    out.count("checks.not_checkable", 1);
                    out.unsearchable.push((id.clone(), rule));
                }
                None => owned.push(obligation),
            }
        }
        if owned.is_empty() {
            continue;
        }
        for group in groups(&owned) {
            proposals.extend(ask_group(
                run,
                prompt_checks::STAGE,
                &mut out,
                &group,
                &|obligation: &&Obligation| format!("obligation {}", obligation.common.id),
                &|run, group, out| {
                    let records: Vec<Record> = group
                        .iter()
                        .map(|obligation| Record::Obligation((*obligation).clone()))
                        .collect();
                    let numbered: Vec<(RecordId, Symbol)> = group
                        .iter()
                        .map(|obligation| {
                            (
                                obligation.common.id.clone(),
                                obligation.statement().subject.clone(),
                            )
                        })
                        .collect();
                    let prompt = prompt_checks::prompt(
                        &inventory.snapshot,
                        &file,
                        &records,
                        &inventory.package,
                    )?;
                    run.gather(prompt_checks::STAGE, &prompt, out, &|value, info| {
                        validate_reply(inventory, &numbered, value, info)
                    })
                },
            )?);
        }
    }
    proposals.sort_by_key(|proposal| proposal.key());
    proposals.dedup_by(|a, b| a.key() == b.key());
    // Exactly one check per obligation. The first in key order is kept, and each other is refused and listed.
    let mut tested: BTreeSet<RecordId> = BTreeSet::new();
    let mut kept = Vec::new();
    for proposal in proposals {
        if tested.insert(proposal.obligation.clone()) {
            kept.push(proposal);
        } else {
            out.rejected.push(Rejected {
                stage: prompt_checks::STAGE.to_owned(),
                item: format!("obligation {}", proposal.obligation),
                reason: "a second check for this obligation, which is refused".to_owned(),
                record: None,
            });
            out.count("checks.refused_extra", 1);
        }
    }
    let revision = run.revision.clone();
    for proposal in kept {
        let id = run.store.allocate_id(IdKind::Check)?;
        let provenance = model(&proposal.info);
        let mut check = proposal.check;
        check.common.id = id.clone();
        let edge = Discharges {
            common: common(
                RecordId::new(&format!("discharges-{id}-{}", proposal.obligation))?,
                &revision,
                provenance,
            ),
            from: CheckRef::new(id),
            to: ObligationRef::new(proposal.obligation),
        };
        out.held.push(Record::Check(check));
        out.held.push(Record::Discharges(edge));
    }
    Ok(out)
}

/// The obligations of one file, in the order they are asked: grouped by subject, subjects in order, and each subject's
/// obligations in identifier order (the order `owned` holds them in), split into consecutive groups of at most
/// `CHECKS_PER_CALL`. Every obligation is in exactly one group.
fn groups<'a>(owned: &[&'a Obligation]) -> Vec<Vec<&'a Obligation>> {
    let mut by_subject: BTreeMap<Symbol, Vec<&'a Obligation>> = BTreeMap::new();
    for &obligation in owned {
        by_subject
            .entry(obligation.statement().subject.clone())
            .or_default()
            .push(obligation);
    }
    by_subject
        .values()
        .flat_map(|subject| subject.chunks(CHECKS_PER_CALL).map(<[_]>::to_vec))
        .collect()
}

/// The subject of each obligation in the state, by obligation identifier. An obligation's subject is its claim's.
fn subjects_of_obligations(state: &State) -> BTreeMap<RecordId, Symbol> {
    state
        .records
        .values()
        .filter_map(|record| match record {
            Record::Obligation(obligation) => Some((
                obligation.common.id.clone(),
                obligation.statement().subject.clone(),
            )),
            _ => None,
        })
        .collect()
}

/// The shape of a check reply: one check per numbered obligation it names.
fn validate_reply(
    inventory: &Inventory,
    numbered: &[(RecordId, Symbol)],
    value: &Value,
    info: &CallInfo,
) -> Checked<Proposal> {
    let object = value.as_object().ok_or("the reply is not a JSON object")?;
    exact_keys(object, &["checks"], "the reply")?;
    let checks = array(object, "checks")?;
    let mut items: Vec<(String, Result<Proposal, String>)> = checks
        .iter()
        .enumerate()
        .map(|(index, item)| {
            // The label names the group number when the item gives one, so a repair's item keeps its label, and a refusal of
            // the same obligation is compared by that label. The group numbers are `check N`, distinct from the record
            // identifiers of `obligation <id>`.
            let label = match item.get("obligation").and_then(Value::as_i64) {
                Some(number) => format!("check {number}"),
                None => format!("checks[{index}]"),
            };
            (label, check_item(inventory, numbered, item, info))
        })
        .collect();
    // An obligation the reply does not number gets no check. It is refused, so the repair asks for it.
    let named: BTreeSet<i64> = checks
        .iter()
        .filter_map(|item| item.get("obligation").and_then(Value::as_i64))
        .collect();
    for index in 0..numbered.len() {
        let number = i64::try_from(index + 1).unwrap_or(i64::MAX);
        if !named.contains(&number) {
            items.push((
                format!("check {number}"),
                Err(format!("no check for obligation {number}")),
            ));
        }
    }
    Ok(items)
}

fn check_item(
    inventory: &Inventory,
    numbered: &[(RecordId, Symbol)],
    value: &Value,
    info: &CallInfo,
) -> Result<Proposal, String> {
    let object = value.as_object().ok_or("the check is not an object")?;
    exact_keys(
        object,
        &["obligation", "body", "failing_control", "witness"],
        "the check",
    )?;
    let number = integer(object, "obligation")?;
    let (obligation, subject) = usize::try_from(number)
        .ok()
        .and_then(|number| number.checked_sub(1))
        .and_then(|index| numbered.get(index))
        .ok_or_else(|| format!("obligation {number} is not in the list"))?;
    let trace = |name: &str| -> Result<&Value, String> {
        object
            .get(name)
            .ok_or_else(|| format!("the check lacks `{name}`"))
    };
    let check = parse_check(
        &inventory.revision,
        &model(info),
        &decode_trace(trace("body")?)?,
        &decode_trace(trace("failing_control")?)?,
        &decode_trace(trace("witness")?)?,
    )?;
    check_rules(&inventory.index, &inventory.package, subject, &check)?;
    Ok(Proposal {
        obligation: obligation.clone(),
        check,
        info: info.clone(),
    })
}
