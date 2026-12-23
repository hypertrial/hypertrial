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
use crate::validate::contract::{Hierarchy, Unsearchable, echo};
use crate::validate::traces::{StubSearch, check_rules, parse_check};
use crate::validate::{array, exact_keys, string};
use hypertrial_contracts::{
    Check, CheckRef, Discharges, Obligation, ObligationRef, Record, RecordId, Symbol,
};
use serde_json::{Map, Value};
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

/// One answer the model gave to an obligation (O94): a check, parsed and checked, or the reason the obligation cannot be
/// expressed. The reason is an answer, so it is never repaired.
#[derive(Debug, Clone)]
pub(crate) enum Answer {
    /// A check, not yet numbered. Boxed, so the reason variant is not sized to it.
    Check(Box<Proposal>),
    /// An obligation the model listed as inexpressible, with the model's reason.
    Inexpressible {
        obligation: RecordId,
        reason: String,
    },
}

impl Answer {
    fn obligation(&self) -> &RecordId {
        match self {
            Self::Check(proposal) => &proposal.obligation,
            Self::Inexpressible { obligation, .. } => obligation,
        }
    }
}

impl Keyed for Answer {
    /// The obligation first, so the answers to one obligation sort together, then the answer itself.
    fn key(&self) -> String {
        match self {
            Self::Check(proposal) => proposal.key(),
            Self::Inexpressible { obligation, reason } => {
                format!("{obligation}\u{1f}inexpressible\u{1f}{reason}")
            }
        }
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
    let mut answers = Vec::new();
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
            answers.extend(ask_group(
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
    answers.sort_by_key(|answer| answer.key());
    answers.dedup_by(|a, b| a.key() == b.key());
    // Exactly one answer per obligation: one check, or one reason (O94). The first in key order is kept, and each other is
    // refused and listed.
    let mut answered: BTreeSet<RecordId> = BTreeSet::new();
    let mut kept = Vec::new();
    for answer in answers {
        if answered.insert(answer.obligation().clone()) {
            kept.push(answer);
        } else {
            let reason = match answer {
                Answer::Check(_) => "a second check for this obligation, which is refused",
                Answer::Inexpressible { .. } => {
                    "a second answer for this obligation, which is refused"
                }
            };
            out.rejected.push(Rejected {
                stage: prompt_checks::STAGE.to_owned(),
                item: format!("obligation {}", answer.obligation()),
                reason: reason.to_owned(),
                record: None,
            });
            out.count("checks.refused_extra", 1);
        }
    }
    let revision = run.revision.clone();
    for answer in kept {
        let proposal = match answer {
            Answer::Check(proposal) => proposal,
            // The reason is listed as it is, and counted. No check is written, so the obligation stays a gap (O94).
            Answer::Inexpressible { obligation, reason } => {
                out.count("checks.inexpressible", 1);
                out.rejected.push(Rejected {
                    stage: prompt_checks::STAGE.to_owned(),
                    item: format!("obligation {obligation}"),
                    reason: format!("cannot be expressed: {}", echo(&reason)),
                    record: None,
                });
                continue;
            }
        };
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

/// Which list of the reply an entry is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Check,
    Inexpressible,
}

/// One entry of the reply, from either list: its kind, the obligation number it names, its label, and its reading.
struct Entry {
    kind: Kind,
    number: Option<i64>,
    label: String,
    reading: Result<Answer, String>,
}

/// The shape of the reply (O94): `checks` and `inexpressible`, each a list. Each obligation the request numbers is answered in
/// exactly one of the two. An obligation in both lists is refused, with its entries, and so is one that no list names. Each
/// item is labelled `check N` for the obligation N it names, so a repair's answer to N is the same label as the refusal. An
/// entry that names no obligation in the request is labelled by its position.
fn validate_reply(
    inventory: &Inventory,
    numbered: &[(RecordId, Symbol)],
    value: &Value,
    info: &CallInfo,
) -> Checked<Answer> {
    let object = value.as_object().ok_or("the reply is not a JSON object")?;
    exact_keys(object, &["checks", "inexpressible"], "the reply")?;
    let read = |kind: Kind, index: usize, item: &Value| -> Entry {
        let number = item.get("obligation").and_then(Value::as_i64);
        let label = match number {
            Some(number) => format!("check {number}"),
            None => match kind {
                Kind::Check => format!("checks[{index}]"),
                Kind::Inexpressible => format!("inexpressible[{index}]"),
            },
        };
        let reading = match kind {
            Kind::Check => check_item(inventory, numbered, item, info),
            Kind::Inexpressible => inexpressible_item(numbered, item),
        };
        Entry {
            kind,
            number,
            label,
            reading,
        }
    };
    let mut entries: Vec<Entry> = Vec::new();
    for (index, item) in array(object, "checks")?.iter().enumerate() {
        entries.push(read(Kind::Check, index, item));
    }
    for (index, item) in array(object, "inexpressible")?.iter().enumerate() {
        entries.push(read(Kind::Inexpressible, index, item));
    }
    let count = i64::try_from(numbered.len()).unwrap_or(i64::MAX);
    let in_request =
        |number: Option<i64>| number.is_some_and(|number| (1..=count).contains(&number));
    let mut items: Vec<(String, Result<Answer, String>)> = Vec::new();
    for number in 1..=count {
        let label = format!("check {number}");
        let mine: Vec<&Entry> = entries
            .iter()
            .filter(|entry| entry.number == Some(number))
            .collect();
        let checked = mine.iter().any(|entry| entry.kind == Kind::Check);
        let listed = mine.iter().any(|entry| entry.kind == Kind::Inexpressible);
        if mine.is_empty() {
            items.push((
                label,
                Err(format!("no check or reason for obligation {number}")),
            ));
        } else if checked && listed {
            items.push((
                label,
                Err(format!(
                    "obligation {number} is both checked and listed as inexpressible: give one of them"
                )),
            ));
        } else {
            items.extend(
                mine.iter()
                    .map(|entry| (label.clone(), entry.reading.clone())),
            );
        }
    }
    items.extend(
        entries
            .iter()
            .filter(|entry| !in_request(entry.number))
            .map(|entry| (entry.label.clone(), entry.reading.clone())),
    );
    Ok(items)
}

/// The obligation an entry names: its number must be one the request numbers (O94).
fn named_obligation<'n>(
    numbered: &'n [(RecordId, Symbol)],
    object: &Map<String, Value>,
) -> Result<&'n (RecordId, Symbol), String> {
    let number = object
        .get("obligation")
        .and_then(Value::as_i64)
        .ok_or_else(|| "`obligation` is not a whole number".to_owned())?;
    usize::try_from(number)
        .ok()
        .and_then(|number| number.checked_sub(1))
        .and_then(|index| numbered.get(index))
        .ok_or_else(|| format!("obligation {number} is not in the list"))
}

/// One check: its three traces, each the text of its JSON, read by the contracts parser and checked by the engine's rules (O94).
/// The subject is one the search can use, as the build requires (O75).
fn check_item(
    inventory: &Inventory,
    numbered: &[(RecordId, Symbol)],
    value: &Value,
    info: &CallInfo,
) -> Result<Answer, String> {
    let object = value.as_object().ok_or("the check is not an object")?;
    exact_keys(
        object,
        &["obligation", "body", "failing_control", "witness"],
        "the check",
    )?;
    let (obligation, subject) = named_obligation(numbered, object)?;
    let check = parse_check(
        &inventory.revision,
        &model(info),
        string(object, "body")?,
        string(object, "failing_control")?,
        string(object, "witness")?,
    )?;
    check_rules(
        &inventory.index,
        &inventory.package,
        subject,
        &check,
        StubSearch::Required,
    )?;
    Ok(Answer::Check(Box::new(Proposal {
        obligation: obligation.clone(),
        check,
        info: info.clone(),
    })))
}

/// One obligation the model cannot express, with its reason (O94). The reason is required and not empty, so it can say why.
fn inexpressible_item(numbered: &[(RecordId, Symbol)], value: &Value) -> Result<Answer, String> {
    let object = value.as_object().ok_or("the entry is not an object")?;
    exact_keys(object, &["obligation", "reason"], "the entry")?;
    let (obligation, _) = named_obligation(numbered, object)?;
    let reason = string(object, "reason")?;
    if reason.trim().is_empty() {
        return Err("the reason is empty: say why the obligation cannot be expressed".to_owned());
    }
    Ok(Answer::Inexpressible {
        obligation: obligation.clone(),
        reason: reason.to_owned(),
    })
}
