//! Stage S4: checks. For each obligation of a code file's claims, the model proposes one check: a body, a failing control and
//! a witness, each a trace. A check is parsed by the contracts crate and checked against the symbol index. Checks are held,
//! not written, until the execute stage (S5) runs them.

use super::call::{Checked, Gathered, Keyed, ask_group};
use super::claims::{common, model};
use super::inventory::Inventory;
use super::journal::CallInfo;
use super::state::{Rejected, StageOut, State};
use super::{Run, Step};
use crate::ports::IdKind;
use crate::prompt::Prompt;
use crate::prompt::checks as prompt_checks;
use crate::validate::contract::{Hierarchy, Unsearchable, echo};
use crate::validate::traces::{StubSearch, check_rules, parse_check};
use crate::validate::{array, exact_keys, string};
use hypertrial_contracts::{
    Check, CheckRef, Discharges, Obligation, ObligationRef, Record, RecordId, Revision, Symbol,
};
use hypertrial_repository::SymbolIndex;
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

    /// The order the answers are kept in (O94): by obligation, then a check before a reason, then a check by its key. A reason
    /// has no key of its own, so a stable sort keeps the reasons of one obligation in the order they were given, and the first
    /// given is kept. The reason's text is not part of the order.
    fn order(&self) -> (RecordId, u8, String) {
        match self {
            Self::Check(proposal) => (proposal.obligation.clone(), 0, proposal.key()),
            Self::Inexpressible { obligation, .. } => (obligation.clone(), 1, String::new()),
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

/// The start of the reason a rejected inexpressible obligation carries, so a step can tell it from a refusal.
pub(crate) const INEXPRESSIBLE: &str = "cannot be expressed: ";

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
    let asking = Asking {
        index: &inventory.index,
        package: &inventory.package,
        stubs: StubSearch::Required,
    };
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
                    let prompt = prompt_checks::prompt(
                        inventory.snapshot,
                        &file,
                        &records,
                        &inventory.package,
                    )?;
                    ask_once(run, &asking, &prompt, group, out)
                },
            )?);
        }
    }
    settle(run, prompt_checks::STAGE, answers, &mut out)?;
    Ok(out)
}

/// What a `checks` request is asked with (O75 and O94): the index the check is read against, the package, and whether the
/// stub search is required. The build requires it; the `checks-change` step does not.
pub(crate) struct Asking<'a> {
    pub index: &'a SymbolIndex,
    pub package: &'a str,
    pub stubs: StubSearch,
}

/// One request for a group of obligations, with its repair: its answers, parsed and checked (O94). Its refusals go to `out`.
/// The revision is `run.revision`.
pub(crate) fn ask_once(
    run: &mut Run<'_>,
    asking: &Asking<'_>,
    prompt: &Prompt,
    group: &[&Obligation],
    out: &mut StageOut,
) -> Step<Gathered<Answer>> {
    let revision = run.revision.clone();
    let numbered: Vec<(RecordId, Symbol)> = group
        .iter()
        .map(|obligation| {
            (
                obligation.common.id.clone(),
                obligation.statement().subject.clone(),
            )
        })
        .collect();
    run.gather(prompt.stage, prompt, out, &|value, info| {
        validate_reply(
            asking.index,
            asking.package,
            &revision,
            &numbered,
            value,
            info,
            asking.stubs,
        )
    })
}

/// Keeps one answer per obligation, and writes each kept check as held, with its discharge (O94). The first answer given
/// for an obligation is kept, and each other is refused and listed. A reason is listed and counted, and no check is written
/// for its obligation.
pub(crate) fn settle(
    run: &mut Run<'_>,
    stage: &str,
    mut answers: Vec<Answer>,
    out: &mut StageOut,
) -> Step<()> {
    // Identical checks are one answer already: gather keeps one item per key. Reasons with different text are not merged,
    // so each one is a second answer.
    answers.sort_by_key(Answer::order);
    // Exactly one answer per obligation: one check, or one reason (O94). The first given is kept, and each other is refused and
    // listed.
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
                stage: stage.to_owned(),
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
                    stage: stage.to_owned(),
                    item: format!("obligation {obligation}"),
                    reason: format!("{INEXPRESSIBLE}{}", echo(&reason)),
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
    Ok(())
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
    index: &SymbolIndex,
    package: &str,
    revision: &Revision,
    numbered: &[(RecordId, Symbol)],
    value: &Value,
    info: &CallInfo,
    stubs: StubSearch,
) -> Checked<Answer> {
    let object = value.as_object().ok_or("the reply is not a JSON object")?;
    exact_keys(object, &["checks", "inexpressible"], "the reply")?;
    let read = |kind: Kind, position: usize, item: &Value| -> Entry {
        let number = item.get("obligation").and_then(Value::as_i64);
        let label = match number {
            Some(number) => format!("check {number}"),
            None => match kind {
                Kind::Check => format!("checks[{position}]"),
                Kind::Inexpressible => format!("inexpressible[{position}]"),
            },
        };
        let reading = match kind {
            Kind::Check => check_item(index, package, revision, numbered, item, info, stubs),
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
    index: &SymbolIndex,
    package: &str,
    revision: &Revision,
    numbered: &[(RecordId, Symbol)],
    value: &Value,
    info: &CallInfo,
    stubs: StubSearch,
) -> Result<Answer, String> {
    let object = value.as_object().ok_or("the check is not an object")?;
    exact_keys(
        object,
        &["obligation", "body", "failing_control", "witness"],
        "the check",
    )?;
    let (obligation, subject) = named_obligation(numbered, object)?;
    let check = parse_check(
        revision,
        &model(info),
        string(object, "body")?,
        string(object, "failing_control")?,
        string(object, "witness")?,
    )?;
    check_rules(index, package, subject, &check, stubs)?;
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

#[cfg(test)]
mod tests {
    use super::{Answer, Asking, ask_once, settle, validate_reply};
    use crate::build::call::tests::{open, store};
    use crate::build::journal::CallInfo;
    use crate::build::state::StageOut;
    use crate::build::{Halt, Run};
    use crate::fake::{CounterNonce, FakeModel, FakeStubs};
    use crate::ports::IdKind;
    use crate::prompt::{Prompt, Repair, check_review, checks as prompt_checks};
    use crate::validate::traces::StubSearch;
    use hypertrial_contracts::Record;
    use hypertrial_contracts::{Cost, RecordId, Revision, Symbol, Text};
    use hypertrial_repository::{Python, Snapshot, SymbolIndex};
    use serde_json::{Value, json};

    const QUEUE: &str = "\
class WaitingQueue:
    def __init__(self, capacity):
        self._capacity = capacity

    def enqueue(self, item):
        self._capacity = item
";

    /// The index of a small package, written to a temporary source tree and read as the build reads it.
    fn index() -> SymbolIndex {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let source = dir.path().join("source");
        for (path, text) in [
            ("pkg/__init__.py", "from .queue import WaitingQueue\n"),
            ("pkg/queue.py", QUEUE),
        ] {
            let path = source.join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("the directory");
            std::fs::write(path, text).expect("the file");
        }
        let snapshot =
            Snapshot::copy_directory(&source, &dir.path().join("snapshot")).expect("the snapshot");
        SymbolIndex::build(&snapshot, &[&Python]).expect("the index")
    }

    fn info() -> CallInfo {
        CallInfo {
            call: RecordId::new("call-checks").expect("a call identifier"),
            model: Text::new("a-model").expect("a model"),
            cost: Cost::from_micro_dollars(5_000),
            prompt_version: Text::new("checks/15").expect("a prompt version"),
        }
    }

    /// A reply whose one check is on the class `pkg.queue.WaitingQueue`, with well-formed traces.
    fn class_reply() -> Value {
        let trace = json!({"steps": [{
            "call": {"operation": "WaitingQueue.__init__", "args": [1]},
            "expect": {"returns": null},
            "observations": [],
        }]});
        json!({
            "inexpressible": [],
            "checks": [{
                "obligation": 1,
                "body": trace.to_string(),
                "failing_control": json!({"steps": [{
                    "call": {"operation": "WaitingQueue.__init__", "args": [2]},
                    "expect": {"returns": null},
                    "observations": [],
                }]}).to_string(),
                "witness": trace.to_string(),
            }],
        })
    }

    #[test]
    fn a_reply_on_a_class_is_accepted_when_the_stub_search_is_not_required() {
        // The `checks-change` step runs without the stub search, so the same reply, which the build refuses (above), is accepted.
        let index = index();
        let revision = Revision::new(&"a".repeat(40)).expect("a revision");
        let numbered = vec![(
            RecordId::new("o1").expect("an identifier"),
            Symbol::new("pkg.queue.WaitingQueue").expect("a subject"),
        )];
        let items = validate_reply(
            &index,
            "pkg",
            &revision,
            &numbered,
            &class_reply(),
            &info(),
            StubSearch::NotRequired,
        )
        .expect("a reply that is an object");
        let (label, reading) = items.into_iter().next().expect("one item");
        assert_eq!(label, "check 1");
        assert!(reading.is_ok(), "{reading:?}");
    }

    #[test]
    fn a_reply_on_a_class_the_search_cannot_stub_is_refused_as_not_checkable() {
        // The build passes the stub switch Required (O75): a class is unstubbable, so its check is refused whatever the traces
        // do. The stage never asks a class, so this reply is the only path that reaches the rule.
        let index = index();
        let revision = Revision::new(&"a".repeat(40)).expect("a revision");
        let numbered = vec![(
            RecordId::new("o1").expect("an identifier"),
            Symbol::new("pkg.queue.WaitingQueue").expect("a subject"),
        )];
        let items = validate_reply(
            &index,
            "pkg",
            &revision,
            &numbered,
            &class_reply(),
            &info(),
            StubSearch::Required,
        )
        .expect("a reply that is an object");
        let (label, reading) = items.into_iter().next().expect("one item");
        assert_eq!(label, "check 1");
        match reading {
            Err(refusal) => assert!(refusal.contains("is not checkable"), "{refusal}"),
            Ok(_) => panic!("a class subject is refused under the build's stub switch"),
        }
    }

    /// A snapshot of the package the checks prompt names, for the index of the asking.
    fn index_of(files: &[(&str, &str)]) -> (tempfile::TempDir, SymbolIndex) {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let source = dir.path().join("source");
        for (path, text) in files {
            let path = source.join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("the directory");
            std::fs::write(path, text).expect("the file");
        }
        let snapshot =
            Snapshot::copy_directory(&source, &dir.path().join("snapshot")).expect("the snapshot");
        let index = SymbolIndex::build(&snapshot, &[&Python]).expect("the index");
        (dir, index)
    }

    /// The reasons of a settle name the stage they are given, so a stage that settles another stage's answers names its own
    /// (O94).
    #[test]
    fn settle_names_the_stage_it_is_given_in_each_refusal() {
        let (_dir, store) = store();
        let model = FakeModel::new();
        let checks = FakeStubs::new();
        let nonces = CounterNonce::default();
        let run_id = store.allocate_id(IdKind::Run).expect("a run");
        let mut run: Run<'_> = open(&store, &run_id, &model, &checks, &nonces, false);
        let obligation = RecordId::new("obl-0001").expect("an identifier");
        let answers = vec![
            Answer::Inexpressible {
                obligation: obligation.clone(),
                reason: "the condition cannot be set up".to_owned(),
            },
            Answer::Inexpressible {
                obligation: obligation.clone(),
                reason: "another reason".to_owned(),
            },
        ];
        let mut out = StageOut::default();
        settle(&mut run, "checks-change", answers, &mut out).expect("the settle");
        assert!(!out.rejected.is_empty(), "the second answer is refused");
        assert!(
            out.rejected
                .iter()
                .all(|entry| entry.stage == "checks-change"),
            "{:?}",
            out.rejected
        );
    }

    /// The asking gathers under the prompt's own stage, so a reply that stays malformed stops the stage under that name (O94).
    #[test]
    fn ask_once_asks_under_the_prompt_stage_and_a_malformed_reply_stops_that_stage() {
        let (_index_dir, index) = index_of(&[("pkg/queue.py", "class Queue:\n    pass\n")]);
        let asking = Asking {
            index: &index,
            package: "pkg",
            stubs: StubSearch::Required,
        };
        let prompt = Prompt {
            stage: "checks-change",
            prompt_version: "checks-change/1",
            instruction: "Write the checks.".to_owned(),
            parts: Vec::new(),
            schema: prompt_checks::schema(),
            repair: Repair::Complete,
        };
        let model = FakeModel::new();
        model.script(
            "checks-change",
            crate::build::call::tests::reply(json!({"bad": true})),
        );
        model.script(
            "checks-change",
            crate::build::call::tests::reply(json!({"bad": true})),
        );
        let checks = FakeStubs::new();
        let nonces = CounterNonce::default();
        let (_dir, store) = store();
        let run_id = store.allocate_id(IdKind::Run).expect("a run");
        let mut run = open(&store, &run_id, &model, &checks, &nonces, false);
        let obligation = match check_review::tests::obligation(1) {
            Record::Obligation(obligation) => obligation,
            _ => panic!("an obligation"),
        };
        let group = [&obligation];
        let answer = ask_once(&mut run, &asking, &prompt, &group, &mut StageOut::default());
        let Err(Halt::Stop { stage, .. }) = answer else {
            panic!("the malformed reply stops the stage");
        };
        assert_eq!(stage, "checks-change");
    }
}
