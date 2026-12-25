//! The logs of the changed checks, read for the blocked-check rule of O108. The facts that `decision` decides from (a `Trail`
//! for each changed check) are read here from the two harness logs of the check and from its trace. `decision` reads no log.
//!
//! A check gets no trail when a log is missing or does not parse, when a log has another number of steps than the trace, or
//! when the changed log has no mismatched step that the trace places. Such a check is direct.

use crate::validate::contract::{Hierarchy, resolve_call, resolve_observation_in};
use hypertrial_contracts::{
    AssignStep, CallStep, CheckResult, Digest, Expectation, Network, Observation, Record, RecordId,
    RepeatItem, Scalar, Step, Symbol, Trace, Value as Literal,
};
use hypertrial_decision::{
    CallOutcome, CarryoverReport, Change, Expect, Mismatch, Observed, Trail, change_of,
};
use hypertrial_repository::{Resolution, SymbolIndex};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// What a changed check's logs show beyond its trail: the steps, expectation and outcome that a `step_changed` finding gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Shown {
    /// The steps of the trace as written, up to and including the one that holds the mismatch.
    pub steps: Vec<Value>,
    /// The mismatched step's expectation as written, or for `reading` the first mismatched observation as written.
    pub expected: Value,
    /// The call's outcome as the log gives it, or for `reading` the first mismatched observation's outcome.
    pub got: Value,
}

/// The trails of the changed checks, and what each shows. A check that has no trail is direct.
#[derive(Debug, Default)]
pub(super) struct Readings {
    /// The trail of each check whose logs were read.
    pub trails: BTreeMap<RecordId, Trail>,
    /// What each of those trails shows.
    pub shown: BTreeMap<RecordId, Shown>,
}

/// Reads the logs of each check that `carry` says changed. A check takes the package of the first claim, in the order of the
/// carry-over, that holds it: the first dotted part of that claim's subject. `base_runs` and `changed_runs` give each check's
/// result at the base and at the changed revision, and `base_index` is the symbol index of the base snapshot. `log` gives the
/// bytes of a log by its digest, or `None` when it cannot be read: such a check is direct.
pub(super) fn read(
    log: &dyn Fn(&Digest) -> Option<Vec<u8>>,
    base_network: &Network,
    base_index: &SymbolIndex,
    carry: &CarryoverReport,
    base_runs: &BTreeMap<RecordId, CheckResult>,
    changed_runs: &BTreeMap<RecordId, CheckResult>,
) -> Readings {
    let mut readings = Readings::default();
    let mut seen = BTreeSet::new();
    for claim in carry.claims() {
        let package = claim.subject.as_str().split('.').next().unwrap_or_default();
        for check in &claim.behavior_changed {
            if !seen.insert(check.clone()) {
                continue;
            }
            let (Some(base_run), Some(changed_run), Some(body)) = (
                base_runs.get(check),
                changed_runs.get(check),
                check_body(base_network, check),
            ) else {
                continue;
            };
            let (Some(base_log), Some(changed_log)) =
                (log(&base_run.log_digest), log(&changed_run.log_digest))
            else {
                continue;
            };
            let resolve = |operation: &str| resolved(base_index, package, operation);
            let properties = |attribute: &str| read_properties(base_index, package, attribute);
            if let Some((trail, shown)) =
                read_check(body, &base_log, &changed_log, &resolve, &properties)
            {
                readings.trails.insert(check.clone(), trail);
                readings.shown.insert(check.clone(), shown);
            }
        }
    }
    readings
}

/// The body of the check `check` in `network`.
fn check_body<'a>(network: &'a Network, check: &RecordId) -> Option<&'a Trace> {
    network.records().find_map(|record| match record {
        Record::Check(found) if &found.common.id == check => Some(&found.body),
        _ => None,
    })
}

/// The first symbol that `operation` resolves to in `index`, or the operation as written when it resolves to none (O108).
fn resolved(index: &SymbolIndex, package: &str, operation: &str) -> String {
    match resolve_call(index, package, operation) {
        Ok(named) => named
            .symbols
            .first()
            .cloned()
            .unwrap_or_else(|| operation.to_owned()),
        Err(_) => operation.to_owned(),
    }
}

/// The symbols that an observation of `attribute` reads as a property of `package` (O79), as `resolve_observation_in` names
/// them. A read that names no property, a read that is not settled, and a cached property give none, so they do not block a
/// check (O108): a cached property's getter runs once per instance, so its read does not certainly run it.
fn read_properties(index: &SymbolIndex, package: &str, attribute: &str) -> Vec<String> {
    let mut hierarchy = Hierarchy::new(index, package);
    let Some(named) = resolve_observation_in(&mut hierarchy, attribute) else {
        return Vec::new();
    };
    let cached = named.symbols.iter().any(|symbol| {
        Symbol::new(symbol).is_ok_and(|symbol| {
            matches!(index.resolve(&symbol), Resolution::Defined(found) if found.cached_property)
        })
    });
    // An unsettled read has no symbols (`Named::unsettled`), so it counts for nothing here, as a cached one does.
    if cached { Vec::new() } else { named.symbols }
}

/// The trail of one changed check, and what it shows, or `None` when the check is direct. `resolve` gives the operation of a
/// call and `properties` the properties that an observation reads (O108).
fn read_check(
    body: &Trace,
    base_log: &[u8],
    changed_log: &[u8],
    resolve: &dyn Fn(&str) -> String,
    properties: &dyn Fn(&str) -> Vec<String>,
) -> Option<(Trail, Shown)> {
    let (slots, written) = slots_of(body);
    let base = report_of(base_log)?;
    let changed = report_of(changed_log)?;
    if base.steps.len() != written || changed.steps.len() != written {
        return None;
    }
    // The first mismatch: the mismatched step with the lowest position, found by its written index and round.
    let mut first: Option<(usize, &Value, usize)> = None;
    for entry in &changed.steps {
        if entry.get("last_mismatch").is_none_or(Value::is_null) {
            continue;
        }
        let index = usize::try_from(entry.get("index")?.as_u64()?).ok()?;
        let round = round_of(entry.get("round")?)?;
        let position = slots
            .iter()
            .position(|slot| slot.written == index && slot.round == round)?;
        if first.is_none_or(|(lowest, _, _)| position < lowest) {
            first = Some((position, entry, index));
        }
    }
    let (position, entry, index) = first?;
    let slot = &slots[position];
    let call_fact = entry.get("call")?;
    let call = match call_fact.get("status")?.as_str()? {
        "returned" => CallOutcome::Returned,
        "raised" => CallOutcome::Raised {
            name: call_fact.get("name")?.as_str()?.to_owned(),
            matches: strings(call_fact.get("matches")?)?,
        },
        "missing" => CallOutcome::Missing,
        _ => return None,
    };
    let observed_facts = entry.get("observations")?.as_array()?;
    let observations = slot.observations();
    if observed_facts.len() != observations.len() {
        return None;
    }
    let first_mismatched = observed_facts
        .iter()
        .position(|fact| fact.get("status").and_then(Value::as_str) == Some("mismatched"));
    let reads = observations
        .iter()
        .filter_map(|observation| match &observation.read {
            hypertrial_contracts::Observed::Attribute(attribute) => Some(attribute.as_str()),
            _ => None,
        })
        .flat_map(properties)
        .collect();
    let assignment = matches!(slot.item, Item::Assign(_));
    let mismatch = Mismatch {
        position,
        operation: slot.operation(resolve),
        expect: expect_of(slot),
        observations: observations.len(),
        call,
        observed: if first_mismatched.is_some() {
            Observed::Mismatched
        } else {
            Observed::Clean
        },
        reads,
        assignment,
    };
    let (change, _) = change_of(&mismatch);
    let (expected, got) = match (change, first_mismatched) {
        (Change::Reading, Some(at)) => (
            serde_json::to_value(&observations[at]).ok()?,
            observed_facts[at].get("outcome")?.clone(),
        ),
        _ => (
            serde_json::to_value(slot.expectation()).ok()?,
            call_fact.clone(),
        ),
    };
    let steps = shown_steps(body, index)?;
    let last = slots.len().checked_sub(1)?;
    Some((
        Trail {
            base_entered: base.entered,
            entered: changed.entered,
            mismatch,
            last,
        },
        Shown {
            steps,
            expected,
            got,
        },
    ))
}

/// One item of the trace as the harness runs it: its written index (the flattened index of its step, a repeat's items once
/// each) and its round (`None` outside a repeat), in the order of the run.
struct Slot<'a> {
    written: usize,
    round: Option<u64>,
    item: Item<'a>,
}

enum Item<'a> {
    Call(&'a CallStep),
    Assign(&'a AssignStep),
}

impl Slot<'_> {
    fn expectation(&self) -> &Expectation {
        match self.item {
            Item::Call(call) => &call.expect,
            Item::Assign(assign) => &assign.expect,
        }
    }

    fn observations(&self) -> &[Observation] {
        match self.item {
            Item::Call(call) => &call.observations,
            Item::Assign(assign) => &assign.observations,
        }
    }

    /// Whether the item is a constructor call or an assignment, whose null return only has to end (O96, step 5).
    fn constructs(&self) -> bool {
        match self.item {
            Item::Call(call) => call.call.operation.as_str().ends_with("__init__"),
            Item::Assign(_) => true,
        }
    }

    /// The operation of the item: the first symbol it resolves to, or as written. An assignment's is the attribute as written.
    fn operation(&self, resolve: &dyn Fn(&str) -> String) -> String {
        match self.item {
            Item::Call(call) => resolve(call.call.operation.as_str()),
            Item::Assign(assign) => assign.assign.name.as_str().to_owned(),
        }
    }
}

/// The items of the trace in the order the harness runs them, and the number of written steps (O108).
fn slots_of(body: &Trace) -> (Vec<Slot<'_>>, usize) {
    let mut slots = Vec::new();
    let mut written = 0;
    for step in body.steps() {
        match step {
            Step::Call(call) => {
                slots.push(Slot {
                    written,
                    round: None,
                    item: Item::Call(call),
                });
                written += 1;
            }
            Step::Assign(assign) => {
                slots.push(Slot {
                    written,
                    round: None,
                    item: Item::Assign(assign),
                });
                written += 1;
            }
            Step::Repeat(repeat) => {
                for round in 0..u64::from(repeat.times) {
                    for (offset, item) in repeat.steps.iter().enumerate() {
                        let item = match item {
                            RepeatItem::Call(call) => Item::Call(call),
                            RepeatItem::Assign(assign) => Item::Assign(assign),
                        };
                        slots.push(Slot {
                            written: written + offset,
                            round: Some(round),
                            item,
                        });
                    }
                }
                written += repeat.steps.len();
            }
        }
    }
    (slots, written)
}

/// The expectation of an item as `decision` reads it.
fn expect_of(slot: &Slot<'_>) -> Expect {
    match slot.expectation() {
        Expectation::Returns(value) => Expect::Returns {
            no_more: matches!(value, Literal::Scalar(Scalar::Null)) && slot.constructs(),
        },
        Expectation::Completes => Expect::Completes,
        Expectation::Raises(name) => Expect::Raises(name.as_str().to_owned()),
    }
}

/// The steps of the trace as written, up to and including the top-level step that holds the written step `index`. A repeat
/// is given whole.
fn shown_steps(body: &Trace, index: usize) -> Option<Vec<Value>> {
    let mut start = 0;
    for (at, step) in body.steps().iter().enumerate() {
        let len = match step {
            Step::Repeat(repeat) => repeat.steps.len(),
            Step::Call(_) | Step::Assign(_) => 1,
        };
        if index < start + len {
            return body.steps()[..=at]
                .iter()
                .map(|step| serde_json::to_value(step).ok())
                .collect();
        }
        start += len;
    }
    None
}

/// A harness log, read for its body run: the first position at which each symbol was entered, and the steps of its report.
struct Report {
    entered: BTreeMap<String, usize>,
    steps: Vec<Value>,
}

fn report_of(log: &[u8]) -> Option<Report> {
    let value: Value = serde_json::from_slice(log).ok()?;
    let runs = value.get("runs")?.as_array()?;
    let body = runs
        .iter()
        .find(|run| run.get("role").and_then(Value::as_str) == Some("body"))?;
    let report = body.get("report")?;
    let entered = report
        .get("entered")?
        .as_object()?
        .iter()
        .map(|(name, position)| Some((name.clone(), usize::try_from(position.as_u64()?).ok()?)))
        .collect::<Option<BTreeMap<_, _>>>()?;
    let steps = report.get("steps")?.as_array()?.clone();
    Some(Report { entered, steps })
}

/// A step's round as its entry gives it: `None` outside a repeat.
fn round_of(value: &Value) -> Option<Option<u64>> {
    match value {
        Value::Null => Some(None),
        other => Some(Some(other.as_u64()?)),
    }
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::ledger::Ledger;
    use super::super::{claim_subjects, network_of, runs_of};
    use super::*;
    use crate::store::Store;
    use hypertrial_contracts::Record;
    use hypertrial_contracts::Symbol;
    use hypertrial_decision::{
        Blocker, Change, Expect, Finding, RevisionFacts, blocked_findings, blocker, carry_findings,
        carry_over,
    };
    use hypertrial_evidence::{SymbolChange, SymbolChanges};
    use hypertrial_repository::{Python, Snapshot};
    use serde_json::json;
    use std::path::Path;

    /// The fixture's records: the waiting queue's claim, obligation and check, and their edges.
    const FIXTURE: &str = include_str!("../../../contracts/tests/fixtures/waiting_queue.json");

    /// The body of the fixture's check, or with `steps` in place of its steps.
    fn body(steps: Option<Value>) -> Trace {
        let records: Vec<Value> = serde_json::from_str(FIXTURE).expect("the fixture");
        let mut check = records
            .into_iter()
            .find(|record| record["id"] == "check-full-enqueue")
            .expect("the check");
        if let Some(steps) = steps {
            check["body"]["steps"] = steps;
        }
        match Record::from_value(&check).expect("a check") {
            Record::Check(found) => found.body,
            _ => panic!("the record is a check"),
        }
    }

    /// A harness log of one run, the body's, with the given entered positions and steps.
    fn log(entered: Value, steps: Vec<Value>) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "runs": [{"role": "body", "report": {"entered": entered, "steps": steps}}]
        }))
        .expect("a log")
    }

    fn matched(index: usize) -> Value {
        json!({
            "index": index, "rounds": 1, "round": null, "status": "matched",
            "call": {"status": "returned"}, "observations": [],
            "reached": [], "mismatch_reached": [], "last_mismatch": null
        })
    }

    /// A log entry whose first mismatch is at `last_mismatch`, with the call and observations as the log gives them.
    fn mismatched(
        index: usize,
        round: Value,
        last_mismatch: usize,
        call: Value,
        observations: Value,
    ) -> Value {
        json!({
            "index": index, "rounds": 1, "round": round, "status": "mismatched",
            "call": call, "observations": observations,
            "reached": [], "mismatch_reached": [], "last_mismatch": last_mismatch
        })
    }

    fn identity(operation: &str) -> String {
        operation.to_owned()
    }

    /// No observation reads a property, so only the calls decide, as they did before rule A held within a step.
    fn no_properties(_attribute: &str) -> Vec<String> {
        Vec::new()
    }

    fn all_matched(steps: usize) -> Vec<u8> {
        log(
            json!({"WaitingQueue.enqueue": 1}),
            (0..steps).map(matched).collect(),
        )
    }

    #[test]
    fn a_mismatch_in_a_repeat_is_placed_by_its_round() {
        // The run is the constructor, then twice an enqueue and a dequeue: positions 0 to 4, the enqueue of round 1 at 3.
        let trace = body(Some(json!([
            {"call": {"operation": "WaitingQueue.__init__", "args": [1]}, "expect": {"returns": null}, "observations": []},
            {"repeat": {"times": 2, "steps": [
                {"call": {"operation": "WaitingQueue.enqueue", "args": ["a"]}, "expect": {"returns": null}, "observations": []},
                {"call": {"operation": "WaitingQueue.dequeue", "args": []}, "expect": {"returns": null}, "observations": []}
            ]}}
        ])));
        let changed = log(
            json!({"WaitingQueue.__init__": 0}),
            vec![
                matched(0),
                mismatched(1, json!(1), 3, json!({"status": "returned"}), json!([])),
                matched(2),
            ],
        );
        let (read, _) = read_check(&trace, &all_matched(3), &changed, &identity, &no_properties)
            .expect("a trail");
        assert_eq!(read.mismatch.position, 3);
        assert_eq!(read.mismatch.operation, "WaitingQueue.enqueue");
        assert_eq!(read.last, 4);
    }

    #[test]
    fn a_log_that_does_not_parse_or_does_not_match_its_trace_gives_no_trail() {
        let trace = body(None);
        let good = all_matched(3);
        assert!(read_check(&trace, b"not json", &good, &identity, &no_properties).is_none());
        assert!(read_check(&trace, &good, b"{}", &identity, &no_properties).is_none());
        // Two steps in the log for three in the trace.
        assert!(read_check(&trace, &good, &all_matched(2), &identity, &no_properties).is_none());
        // No mismatched step in the changed log.
        assert!(read_check(&trace, &good, &good, &identity, &no_properties).is_none());
    }

    #[test]
    fn a_reading_is_a_mismatched_observation_and_its_expected_and_got_are_as_written() {
        let observed =
            json!([{"status": "mismatched", "outcome": {"status": "value", "value": 7}}]);
        let changed = log(
            json!({"WaitingQueue.__init__": 0}),
            vec![
                matched(0),
                mismatched(1, Value::Null, 1, json!({"status": "returned"}), observed),
                matched(2),
            ],
        );
        let (read, shown) = read_check(
            &body(None),
            &all_matched(3),
            &changed,
            &identity,
            &no_properties,
        )
        .expect("a trail");
        assert_eq!(read.mismatch.position, 1);
        assert_eq!(
            hypertrial_decision::change_of(&read.mismatch).0,
            Change::Reading
        );
        assert_eq!(shown.got, json!({"status": "value", "value": 7}));
        assert_eq!(shown.steps.len(), 2, "the steps up to the mismatch");
    }

    #[test]
    fn a_missing_call_is_missing_and_a_raise_of_another_exception_is_other_exception() {
        let missing = log(
            json!({"WaitingQueue.__init__": 0}),
            vec![
                matched(0),
                mismatched(
                    1,
                    Value::Null,
                    1,
                    json!({"status": "missing"}),
                    json!([{"status": "matched", "outcome": {}}]),
                ),
                matched(2),
            ],
        );
        let (read, _) = read_check(
            &body(None),
            &all_matched(3),
            &missing,
            &identity,
            &no_properties,
        )
        .expect("a trail");
        assert_eq!(
            hypertrial_decision::change_of(&read.mismatch).0,
            Change::Missing
        );

        let other = log(
            json!({"WaitingQueue.__init__": 0}),
            vec![
                matched(0),
                matched(1),
                mismatched(
                    2,
                    Value::Null,
                    2,
                    json!({"status": "raised", "name": "KeyError", "matches": [], "message": ""}),
                    json!([{"status": "mismatched", "outcome": {}}]),
                ),
            ],
        );
        let (read, shown) = read_check(
            &body(None),
            &all_matched(3),
            &other,
            &identity,
            &no_properties,
        )
        .expect("a trail");
        assert_eq!(read.mismatch.position, 2);
        assert_eq!(
            hypertrial_decision::change_of(&read.mismatch),
            (Change::OtherException, Some("KeyError".to_owned())),
        );
        assert_eq!(shown.steps.len(), 3);
    }

    #[test]
    fn a_repeat_is_shown_whole_up_to_the_step_that_holds_the_mismatch() {
        let trace = body(Some(json!([
            {"call": {"operation": "WaitingQueue.__init__", "args": [1]}, "expect": {"returns": null}, "observations": []},
            {"repeat": {"times": 2, "steps": [
                {"call": {"operation": "WaitingQueue.enqueue", "args": ["a"]}, "expect": {"returns": null}, "observations": []},
                {"call": {"operation": "WaitingQueue.dequeue", "args": []}, "expect": {"returns": null}, "observations": []}
            ]}}
        ])));
        let shown = shown_steps(&trace, 2).expect("the steps");
        assert_eq!(shown.len(), 2);
        assert!(shown[1].get("repeat").is_some(), "{shown:?}");
    }

    #[test]
    fn two_spellings_of_one_operation_resolve_to_one_symbol() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let source = dir.path().join("source");
        std::fs::create_dir_all(source.join("pkg")).expect("the package directory");
        std::fs::write(
            source.join("pkg/__init__.py"),
            "from .queue import WaitingQueue\n",
        )
        .expect("__init__.py");
        std::fs::write(
            source.join("pkg/queue.py"),
            "class WaitingQueue:\n    def enqueue(self, item):\n        pass\n",
        )
        .expect("queue.py");
        let snapshot =
            Snapshot::copy_directory(&source, &dir.path().join("snapshot")).expect("the snapshot");
        let index = SymbolIndex::build(&snapshot, &[&Python]).expect("the index");
        let short = resolved(&index, "pkg", "WaitingQueue.enqueue");
        let full = resolved(&index, "pkg", "pkg.queue.WaitingQueue.enqueue");
        assert_eq!(short, full);
        assert!(short.ends_with("WaitingQueue.enqueue"), "{short}");
        assert_eq!(
            resolved(&index, "pkg", "pkg.nothing.Here"),
            "pkg.nothing.Here"
        );
    }

    #[test]
    fn two_spellings_of_a_constructor_resolve_to_one_symbol() {
        // A normal class with an `__init__`, re-exported by its package as the real store's packages do: the bare name,
        // the name through its module and the full name are one symbol.
        let dir = tempfile::tempdir().expect("a temporary directory");
        let source = dir.path().join("source");
        std::fs::create_dir_all(source.join("pkg")).expect("the package directory");
        std::fs::write(
            source.join("pkg/__init__.py"),
            "from pkg.queue import WaitingQueue\n",
        )
        .expect("__init__.py");
        std::fs::write(
            source.join("pkg/queue.py"),
            "class WaitingQueue:\n    def __init__(self, capacity):\n        self.capacity = capacity\n",
        )
        .expect("queue.py");
        let snapshot =
            Snapshot::copy_directory(&source, &dir.path().join("snapshot")).expect("the snapshot");
        let index = SymbolIndex::build(&snapshot, &[&Python]).expect("the index");
        let bare = resolved(&index, "pkg", "WaitingQueue.__init__");
        let module = resolved(&index, "pkg", "queue.WaitingQueue.__init__");
        let full = resolved(&index, "pkg", "pkg.queue.WaitingQueue.__init__");
        assert_eq!(bare, "pkg.queue.WaitingQueue.__init__");
        assert_eq!(bare, module);
        assert_eq!(bare, full);
    }

    /// A harness log of one run whose role is `role`, with the given entered positions and steps.
    fn log_with_role(role: &str, entered: Value, steps: Vec<Value>) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "runs": [{"role": role, "report": {"entered": entered, "steps": steps}}]
        }))
        .expect("a log")
    }

    /// A trace of plain enqueue calls with no observation, in the order given.
    fn enqueues(count: usize) -> Value {
        Value::Array(
            (0..count)
                .map(|_| {
                    json!({"call": {"operation": "WaitingQueue.enqueue", "args": ["a"]},
                           "expect": {"returns": null}, "observations": []})
                })
                .collect(),
        )
    }

    /// A subject that no trail of these tests enters, so rule A never holds and only rule B can block.
    const NO_SUBJECT: &str = "waiting_queue.Nothing";

    #[test]
    fn a_null_from_an_ordinary_call_is_a_value_and_not_a_step_that_only_has_to_end() {
        // The step expects a null from an ordinary call, which is a value (O96, step 5). Its raise is not rule B.
        let trace = body(Some(enqueues(3)));
        let changed = log(
            json!({"WaitingQueue.enqueue": 1}),
            vec![
                matched(0),
                mismatched(
                    1,
                    Value::Null,
                    1,
                    json!({"status": "raised", "name": "KeyError", "matches": [], "message": ""}),
                    json!([]),
                ),
                matched(2),
            ],
        );
        let (read, _) = read_check(&trace, &all_matched(3), &changed, &identity, &no_properties)
            .expect("a trail");
        assert_eq!(read.mismatch.expect, Expect::Returns { no_more: false });
        assert_eq!(blocker(&read, NO_SUBJECT), None);
    }

    #[test]
    fn a_constructor_null_that_raises_is_a_step_that_only_has_to_end() {
        let trace = body(Some(json!([
            {"call": {"operation": "WaitingQueue.__init__", "args": [1]}, "expect": {"returns": null}, "observations": []},
            {"call": {"operation": "WaitingQueue.enqueue", "args": ["a"]}, "expect": {"returns": null}, "observations": []},
            {"call": {"operation": "WaitingQueue.enqueue", "args": ["b"]}, "expect": {"returns": null}, "observations": []}
        ])));
        let changed = log(
            json!({"WaitingQueue.__init__": 0}),
            vec![
                mismatched(
                    0,
                    Value::Null,
                    0,
                    json!({"status": "raised", "name": "ValueError", "matches": [], "message": ""}),
                    json!([]),
                ),
                matched(1),
                matched(2),
            ],
        );
        let (read, _) = read_check(&trace, &all_matched(3), &changed, &identity, &no_properties)
            .expect("a trail");
        assert_eq!(read.mismatch.expect, Expect::Returns { no_more: true });
        assert_eq!(blocker(&read, NO_SUBJECT), Some(Blocker::B));
    }

    #[test]
    fn an_assignment_null_that_raises_is_a_step_that_only_has_to_end() {
        let trace = body(Some(json!([
            {"assign": {"name": "WaitingQueue.capacity", "value": 1}, "expect": {"returns": null}, "observations": []},
            {"call": {"operation": "WaitingQueue.enqueue", "args": ["a"]}, "expect": {"returns": null}, "observations": []},
            {"call": {"operation": "WaitingQueue.enqueue", "args": ["b"]}, "expect": {"returns": null}, "observations": []}
        ])));
        let changed = log(
            json!({"WaitingQueue.capacity": 0}),
            vec![
                mismatched(
                    0,
                    Value::Null,
                    0,
                    json!({"status": "raised", "name": "KeyError", "matches": [], "message": ""}),
                    json!([]),
                ),
                matched(1),
                matched(2),
            ],
        );
        let (read, _) = read_check(&trace, &all_matched(3), &changed, &identity, &no_properties)
            .expect("a trail");
        assert_eq!(read.mismatch.expect, Expect::Returns { no_more: true });
        assert_eq!(blocker(&read, NO_SUBJECT), Some(Blocker::B));
    }

    #[test]
    fn the_first_mismatch_is_the_one_at_the_lowest_position_not_the_last() {
        let trace = body(Some(enqueues(3)));
        let raised = json!({"status": "raised", "name": "KeyError", "matches": [], "message": ""});
        let changed = log(
            json!({"WaitingQueue.enqueue": 1}),
            vec![
                matched(0),
                mismatched(1, Value::Null, 2, raised.clone(), json!([])),
                mismatched(2, Value::Null, 2, raised, json!([])),
            ],
        );
        let (read, _) = read_check(&trace, &all_matched(3), &changed, &identity, &no_properties)
            .expect("a trail");
        assert_eq!(read.mismatch.position, 1);
        assert_eq!(read.last, 2);
    }

    #[test]
    fn a_log_with_another_number_of_steps_gives_no_trail_whichever_of_the_two_it_is() {
        // Each log has a mismatch that would give a trail if the counts agreed, and is refused only for its count.
        let trace = body(None);
        let mismatch_at_one = |count: usize| {
            let mut steps = vec![
                matched(0),
                mismatched(
                    1,
                    Value::Null,
                    1,
                    json!({"status": "returned"}),
                    json!([{"status": "mismatched", "outcome": {}}]),
                ),
            ];
            steps.extend((2..count).map(matched));
            steps
        };
        let short = log(json!({"WaitingQueue.__init__": 0}), mismatch_at_one(2));
        let long = log(json!({"WaitingQueue.__init__": 0}), mismatch_at_one(3));
        assert!(
            read_check(&trace, &all_matched(3), &short, &identity, &no_properties).is_none(),
            "the changed log is short"
        );
        assert!(
            read_check(&trace, &all_matched(2), &long, &identity, &no_properties).is_none(),
            "the base log is short"
        );
        assert!(
            read_check(&trace, &all_matched(3), &long, &identity, &no_properties).is_some(),
            "the counts agree"
        );
    }

    #[test]
    fn only_the_body_run_of_a_log_is_read() {
        let trace = body(None);
        let mismatched_log = |role: &str| {
            log_with_role(
                role,
                json!({"WaitingQueue.__init__": 0}),
                vec![
                    matched(0),
                    mismatched(
                        1,
                        Value::Null,
                        1,
                        json!({"status": "returned"}),
                        json!([{"status": "mismatched", "outcome": {}}]),
                    ),
                    matched(2),
                ],
            )
        };
        assert!(
            read_check(
                &trace,
                &all_matched(3),
                &mismatched_log("control"),
                &identity,
                &no_properties,
            )
            .is_none()
        );
        assert!(
            read_check(
                &trace,
                &mismatched_log("witness"),
                &mismatched_log("body"),
                &identity,
                &no_properties,
            )
            .is_none()
        );
        assert!(
            read_check(
                &trace,
                &all_matched(3),
                &mismatched_log("body"),
                &identity,
                &no_properties
            )
            .is_some()
        );
    }

    /// A package whose `__init__.py` re-exports `WaitingQueue`, `Q` and `D`, and whose `queue.py` is `queue`: the index of
    /// the reader's resolutions.
    fn package_index(dir: &Path, queue: &str) -> SymbolIndex {
        let source = dir.join("source");
        std::fs::create_dir_all(source.join("pkg")).expect("the package directory");
        std::fs::write(
            source.join("pkg/__init__.py"),
            "from pkg.queue import D, Q, WaitingQueue\n",
        )
        .expect("__init__.py");
        std::fs::write(source.join("pkg/queue.py"), queue).expect("queue.py");
        let snapshot =
            Snapshot::copy_directory(&source, &dir.join("snapshot")).expect("the snapshot");
        SymbolIndex::build(&snapshot, &[&Python]).expect("the index")
    }

    /// A constructor that raises for a capacity of two, and a property `capacity` that it reads through an observation.
    const PROPERTY_QUEUE: &str = "class WaitingQueue:
    def __init__(self, capacity):
        if capacity == 2:
            raise ValueError(\"capacity 2 is not supported\")
        self._capacity = capacity

    @property
    def capacity(self):
        return self._capacity
";

    /// One step of a real-form log, as the harness writes it: the call returned or raised, and its one observation matched
    /// or was skipped. The field names are those of the adapter's log.
    fn real_step(index: usize, status: &str, call: Value, observation: &str) -> Value {
        json!({
            "call": call, "index": index, "last_mismatch": if status == "mismatched" { json!(index) } else { Value::Null },
            "mismatch_reached": [], "observations": [{"outcome": {"status": observation}, "status": observation}],
            "reached": [], "round": null, "rounds": 1, "status": status,
        })
    }

    /// The trace of one step: a call of `WaitingQueue.__init__` with `args`, reading `WaitingQueue.capacity` as `value`.
    fn constructor_reading_capacity(args: Value) -> Trace {
        body(Some(json!([{
            "call": {"operation": "WaitingQueue.__init__", "args": args},
            "expect": {"returns": null},
            "observations": [{"name": "WaitingQueue.capacity", "value": 2}],
        }])))
    }

    #[test]
    fn a_property_read_in_the_constructor_step_that_now_raises_is_blocked_in_a_real_form_log() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let index = package_index(dir.path(), PROPERTY_QUEUE);
        let trace = constructor_reading_capacity(json!([2]));
        let base = log(
            json!({"pkg.queue.WaitingQueue.__init__": 0, "pkg.queue.WaitingQueue.capacity": 0}),
            vec![real_step(
                0,
                "matched",
                json!({"form": true, "status": "returned", "value": null}),
                "matched",
            )],
        );
        let changed = log(
            json!({"pkg.queue.WaitingQueue.__init__": 0}),
            vec![real_step(
                0,
                "mismatched",
                json!({"matches": [], "message": "capacity 2 is not supported", "name": "ValueError", "status": "raised"}),
                "skipped",
            )],
        );
        let resolve = |operation: &str| resolved(&index, "pkg", operation);
        let properties = |attribute: &str| read_properties(&index, "pkg", attribute);
        let (read, _) =
            read_check(&trace, &base, &changed, &resolve, &properties).expect("a trail");
        assert_eq!(read.mismatch.operation, "pkg.queue.WaitingQueue.__init__");
        assert!(
            read.mismatch
                .reads
                .contains(&"pkg.queue.WaitingQueue.capacity".to_owned()),
            "{:?}",
            read.mismatch.reads
        );
        assert_eq!(
            blocker(&read, "pkg.queue.WaitingQueue.capacity"),
            Some(Blocker::A)
        );
        assert_eq!(blocker(&read, "pkg.queue.WaitingQueue"), None);
        assert_eq!(blocker(&read, "pkg.queue.WaitingQueue.__init__"), None);
    }

    #[test]
    fn an_inherited_property_read_as_the_derived_class_blocks_the_base_claim_in_a_real_form_log() {
        // `D(2)` calls `Q.__init__`, which now needs a second argument and raises. The observation reads `D.size`, which `Q`
        // defines; the log enters `Q.size`, and the claim on `Q.size` is blocked while the claims on `Q` and `D` are direct.
        let dir = tempfile::tempdir().expect("a temporary directory");
        let inherited = "class Q:
    def __init__(self, cap):
        self._cap = cap

    @property
    def size(self):
        return self._cap


class D(Q):
    def __init__(self, cap):
        super().__init__(cap)
";
        let index = package_index(dir.path(), inherited);
        let trace = body(Some(json!([{
            "call": {"operation": "D.__init__", "args": [2]},
            "expect": {"returns": null},
            "observations": [{"name": "D.size", "value": 2}],
        }])));
        let base = log(
            json!({"pkg.queue.D.__init__": 0, "pkg.queue.Q.size": 0}),
            vec![real_step(
                0,
                "matched",
                json!({"form": true, "status": "returned", "value": null}),
                "matched",
            )],
        );
        let changed = log(
            json!({"pkg.queue.D.__init__": 0}),
            vec![real_step(
                0,
                "mismatched",
                json!({"matches": [], "message": "", "name": "TypeError", "status": "raised"}),
                "skipped",
            )],
        );
        let resolve = |operation: &str| resolved(&index, "pkg", operation);
        let properties = |attribute: &str| read_properties(&index, "pkg", attribute);
        let (read, _) =
            read_check(&trace, &base, &changed, &resolve, &properties).expect("a trail");
        assert_eq!(blocker(&read, "pkg.queue.Q.size"), Some(Blocker::A));
        assert_eq!(blocker(&read, "pkg.queue.Q"), None);
        assert_eq!(blocker(&read, "pkg.queue.D"), None);
    }

    #[test]
    fn a_cached_property_read_in_the_constructor_step_does_not_block_its_claim() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let cached = PROPERTY_QUEUE.replace(
            "    @property\n    def capacity",
            "    @cached_property\n    def capacity",
        );
        let cached = format!("from functools import cached_property\n{cached}");
        let index = package_index(dir.path(), &cached);
        let trace = constructor_reading_capacity(json!([2]));
        let base = log(
            json!({"pkg.queue.WaitingQueue.__init__": 0, "pkg.queue.WaitingQueue.capacity": 0}),
            vec![real_step(
                0,
                "matched",
                json!({"form": true, "status": "returned", "value": null}),
                "matched",
            )],
        );
        let changed = log(
            json!({"pkg.queue.WaitingQueue.__init__": 0}),
            vec![real_step(
                0,
                "mismatched",
                json!({"matches": [], "message": "", "name": "ValueError", "status": "raised"}),
                "skipped",
            )],
        );
        let resolve = |operation: &str| resolved(&index, "pkg", operation);
        let properties = |attribute: &str| read_properties(&index, "pkg", attribute);
        let (read, _) =
            read_check(&trace, &base, &changed, &resolve, &properties).expect("a trail");
        assert!(read.mismatch.reads.is_empty(), "{:?}", read.mismatch.reads);
        assert_eq!(blocker(&read, "pkg.queue.WaitingQueue.capacity"), None);
    }

    #[test]
    fn a_property_of_a_class_with_an_unknown_decorator_does_not_block_its_claim() {
        // The decorator may replace the class, so the read is not settled, and an unsettled read counts for nothing.
        let dir = tempfile::tempdir().expect("a temporary directory");
        let decorated = format!("@register\n{PROPERTY_QUEUE}");
        let index = package_index(dir.path(), &decorated);
        let trace = constructor_reading_capacity(json!([2]));
        let base = log(
            json!({"pkg.queue.WaitingQueue.__init__": 0, "pkg.queue.WaitingQueue.capacity": 0}),
            vec![real_step(
                0,
                "matched",
                json!({"form": true, "status": "returned", "value": null}),
                "matched",
            )],
        );
        let changed = log(
            json!({"pkg.queue.WaitingQueue.__init__": 0}),
            vec![real_step(
                0,
                "mismatched",
                json!({"matches": [], "message": "", "name": "ValueError", "status": "raised"}),
                "skipped",
            )],
        );
        let resolve = |operation: &str| resolved(&index, "pkg", operation);
        let properties = |attribute: &str| read_properties(&index, "pkg", attribute);
        let (read, _) =
            read_check(&trace, &base, &changed, &resolve, &properties).expect("a trail");
        assert!(read.mismatch.reads.is_empty(), "{:?}", read.mismatch.reads);
        assert_eq!(blocker(&read, "pkg.queue.WaitingQueue.capacity"), None);
    }

    #[test]
    fn a_length_reading_gives_no_property_so_a_claim_on_len_is_still_blamed() {
        // The limit (O108): a `length` reading is not a property read, so `__len__` is not a reading of the step.
        let dir = tempfile::tempdir().expect("a temporary directory");
        let index = package_index(dir.path(), PROPERTY_QUEUE);
        let trace = body(Some(json!([{
            "call": {"operation": "WaitingQueue.__init__", "args": [2]},
            "expect": {"returns": null},
            "observations": [{"length": "WaitingQueue", "value": 2}],
        }])));
        let base = log(
            json!({"pkg.queue.WaitingQueue.__init__": 0, "pkg.queue.WaitingQueue.__len__": 0}),
            vec![real_step(
                0,
                "matched",
                json!({"form": true, "status": "returned", "value": null}),
                "matched",
            )],
        );
        let changed = log(
            json!({"pkg.queue.WaitingQueue.__init__": 0}),
            vec![real_step(
                0,
                "mismatched",
                json!({"matches": [], "message": "", "name": "ValueError", "status": "raised"}),
                "skipped",
            )],
        );
        let resolve = |operation: &str| resolved(&index, "pkg", operation);
        let properties = |attribute: &str| read_properties(&index, "pkg", attribute);
        let (read, _) =
            read_check(&trace, &base, &changed, &resolve, &properties).expect("a trail");
        assert!(read.mismatch.reads.is_empty(), "{:?}", read.mismatch.reads);
        assert_eq!(blocker(&read, "pkg.queue.WaitingQueue.__len__"), None);
    }

    #[test]
    fn a_property_that_the_constructor_sets_through_a_setter_is_listed_when_it_raises() {
        // The limit (O108): the setter runs in the constructor's step, and the constructor raises. The claim on the property
        // is blocked by the constructor, and the finding reports the constructor.
        let dir = tempfile::tempdir().expect("a temporary directory");
        let setter = "class WaitingQueue:
    def __init__(self, capacity):
        self.capacity = capacity

    @property
    def capacity(self):
        return self._capacity

    @capacity.setter
    def capacity(self, value):
        if value == 2:
            raise ValueError(\"capacity 2 is not supported\")
        self._capacity = value
";
        let index = package_index(dir.path(), setter);
        let trace = constructor_reading_capacity(json!([2]));
        let base = log(
            json!({"pkg.queue.WaitingQueue.__init__": 0, "pkg.queue.WaitingQueue.capacity": 0}),
            vec![real_step(
                0,
                "matched",
                json!({"form": true, "status": "returned", "value": null}),
                "matched",
            )],
        );
        let changed = log(
            json!({"pkg.queue.WaitingQueue.__init__": 0}),
            vec![real_step(
                0,
                "mismatched",
                json!({"matches": [], "message": "", "name": "ValueError", "status": "raised"}),
                "skipped",
            )],
        );
        let resolve = |operation: &str| resolved(&index, "pkg", operation);
        let properties = |attribute: &str| read_properties(&index, "pkg", attribute);
        let (read, _) =
            read_check(&trace, &base, &changed, &resolve, &properties).expect("a trail");
        assert_eq!(
            blocker(&read, "pkg.queue.WaitingQueue.capacity"),
            Some(Blocker::A)
        );
    }

    /// `PROPERTY_QUEUE` with a `size` property before `capacity`, so a step can read two properties.
    fn sized_queue() -> String {
        PROPERTY_QUEUE.replace(
            "    @property\n    def capacity",
            "    @property\n    def size(self):\n        return 0\n\n    @property\n    def capacity",
        )
    }

    #[test]
    fn a_call_whose_reading_of_its_property_mismatches_after_the_raise_is_direct_in_a_real_form_log()
     {
        // `put` raises because it reads `size`, which the change removed. The harness still takes the reading, which
        // mismatches with a missing outcome, and the property is never entered: the property is what broke, so the step
        // does not block the claim on it.
        let dir = tempfile::tempdir().expect("a temporary directory");
        let index = package_index(dir.path(), &sized_queue());
        let trace = body(Some(json!([{
            "call": {"operation": "WaitingQueue.put", "args": ["x"]},
            "expect": {"returns": null},
            "observations": [{"name": "WaitingQueue.size", "value": 0}],
        }])));
        let base = log(
            json!({"pkg.queue.WaitingQueue.size": 0}),
            vec![real_step(
                0,
                "matched",
                json!({"form": true, "status": "returned", "value": null}),
                "matched",
            )],
        );
        let changed = log(
            json!({}),
            vec![json!({
                "call": {"matches": [], "message": "WaitingQueue has no attribute size", "name": "AttributeError", "status": "raised"},
                "index": 0, "last_mismatch": 0, "mismatch_reached": [],
                "observations": [{
                    "outcome": {
                        "expected": {"form": true, "value": 0},
                        "reason": "WaitingQueue.size names no attribute of the instance",
                        "status": "missing",
                    },
                    "status": "mismatched",
                }],
                "reached": [], "round": null, "rounds": 1, "status": "mismatched",
            })],
        );
        let resolve = |operation: &str| resolved(&index, "pkg", operation);
        let properties = |attribute: &str| read_properties(&index, "pkg", attribute);
        let (read, _) =
            read_check(&trace, &base, &changed, &resolve, &properties).expect("a trail");
        assert!(
            read.mismatch
                .reads
                .contains(&"pkg.queue.WaitingQueue.size".to_owned()),
            "{:?}",
            read.mismatch.reads
        );
        assert_eq!(blocker(&read, "pkg.queue.WaitingQueue.size"), None);
    }

    /// The trace of one assignment of `WaitingQueue.capacity` to 3, reading the property as its observation.
    fn assignment_of_capacity() -> Trace {
        body(Some(json!([{
            "assign": {"name": "WaitingQueue.capacity", "value": 3},
            "expect": {"returns": null},
            "observations": [{"name": "WaitingQueue.capacity", "value": 3}],
        }])))
    }

    #[test]
    fn an_assignment_that_finds_its_property_gone_is_direct_in_a_real_form_log() {
        // The changed revision has no property to set: the assignment is missing, and the harness reads the property as a
        // mismatched reading with a reason. The property may be the thing that is gone, so the step does not block the claim.
        let dir = tempfile::tempdir().expect("a temporary directory");
        let index = package_index(dir.path(), PROPERTY_QUEUE);
        let trace = assignment_of_capacity();
        let base = log(
            json!({"pkg.queue.WaitingQueue.capacity": 0}),
            vec![real_step(
                0,
                "matched",
                json!({"form": true, "status": "returned", "value": null}),
                "matched",
            )],
        );
        let changed = log(
            json!({}),
            vec![json!({
                "call": {"reason": "WaitingQueue.capacity names no attribute of the instance", "status": "missing"},
                "index": 0, "last_mismatch": 0, "mismatch_reached": [],
                "observations": [{
                    "outcome": {
                        "expected": {"form": true, "value": 3},
                        "reason": "WaitingQueue.capacity names no attribute of the instance",
                        "status": "missing",
                    },
                    "status": "mismatched",
                }],
                "reached": [], "round": null, "rounds": 1, "status": "mismatched",
            })],
        );
        let resolve = |operation: &str| resolved(&index, "pkg", operation);
        let properties = |attribute: &str| read_properties(&index, "pkg", attribute);
        let (read, _) =
            read_check(&trace, &base, &changed, &resolve, &properties).expect("a trail");
        assert!(read.mismatch.assignment);
        assert!(
            read.mismatch
                .reads
                .contains(&"pkg.queue.WaitingQueue.capacity".to_owned()),
            "{:?}",
            read.mismatch.reads
        );
        assert_eq!(blocker(&read, "pkg.queue.WaitingQueue.capacity"), None);
    }

    #[test]
    fn an_assignment_whose_setter_was_removed_and_raises_is_direct_in_a_real_form_log() {
        // Only the setter is gone, so the assignment raises. The step is an assignment, so the one-step exception does not
        // hold for it, and the claim on the property is direct.
        let dir = tempfile::tempdir().expect("a temporary directory");
        let index = package_index(dir.path(), PROPERTY_QUEUE);
        let trace = assignment_of_capacity();
        let base = log(
            json!({"pkg.queue.WaitingQueue.capacity": 0}),
            vec![real_step(
                0,
                "matched",
                json!({"form": true, "status": "returned", "value": null}),
                "matched",
            )],
        );
        let changed = log(
            json!({"pkg.queue.WaitingQueue.capacity": 0}),
            vec![json!({
                "call": {"matches": [], "message": "property 'capacity' of 'WaitingQueue' object has no setter",
                         "name": "AttributeError", "status": "raised"},
                "index": 0, "last_mismatch": 0, "mismatch_reached": [],
                "observations": [{
                    "outcome": {
                        "expected": {"form": true, "value": 3},
                        "form": true,
                        "status": "returned",
                        "value": 0,
                    },
                    "status": "mismatched",
                }],
                "reached": [], "round": null, "rounds": 1, "status": "mismatched",
            })],
        );
        let resolve = |operation: &str| resolved(&index, "pkg", operation);
        let properties = |attribute: &str| read_properties(&index, "pkg", attribute);
        let (read, _) =
            read_check(&trace, &base, &changed, &resolve, &properties).expect("a trail");
        assert!(read.mismatch.assignment);
        assert_eq!(blocker(&read, "pkg.queue.WaitingQueue.capacity"), None);
    }

    #[test]
    fn a_step_with_two_property_readings_blocks_on_the_second_when_it_is_the_subject() {
        // The constructor reads `size` first and `capacity` second; it raises before either is read at the changed revision.
        // The claim on `capacity`, the second reading, is blocked: the reads are every observation of the step.
        let dir = tempfile::tempdir().expect("a temporary directory");
        let index = package_index(dir.path(), &sized_queue());
        let trace = body(Some(json!([{
            "call": {"operation": "WaitingQueue.__init__", "args": [2]},
            "expect": {"returns": null},
            "observations": [
                {"name": "WaitingQueue.size", "value": 0},
                {"name": "WaitingQueue.capacity", "value": 2},
            ],
        }])));
        let base = log(
            json!({
                "pkg.queue.WaitingQueue.__init__": 0,
                "pkg.queue.WaitingQueue.size": 0,
                "pkg.queue.WaitingQueue.capacity": 0,
            }),
            vec![real_step(
                0,
                "matched",
                json!({"form": true, "status": "returned", "value": null}),
                "matched",
            )],
        );
        let changed = log(
            json!({"pkg.queue.WaitingQueue.__init__": 0}),
            vec![json!({
                "call": {"matches": [], "message": "capacity 2 is not supported", "name": "ValueError", "status": "raised"},
                "index": 0, "last_mismatch": 0, "mismatch_reached": [],
                "observations": [
                    {"outcome": {"expected": {"form": true, "value": 0}, "reason": "the WaitingQueue instance was left absent by a mismatch", "status": "skipped"}, "status": "skipped"},
                    {"outcome": {"expected": {"form": true, "value": 2}, "reason": "the WaitingQueue instance was left absent by a mismatch", "status": "skipped"}, "status": "skipped"},
                ],
                "reached": [], "round": null, "rounds": 1, "status": "mismatched",
            })],
        );
        let resolve = |operation: &str| resolved(&index, "pkg", operation);
        let properties = |attribute: &str| read_properties(&index, "pkg", attribute);
        let (read, _) =
            read_check(&trace, &base, &changed, &resolve, &properties).expect("a trail");
        assert_eq!(
            blocker(&read, "pkg.queue.WaitingQueue.capacity"),
            Some(Blocker::A)
        );
        assert_eq!(
            blocker(&read, "pkg.queue.WaitingQueue.size"),
            Some(Blocker::A)
        );
    }

    /// Prints what the blocked-check rule decides for one practice store (O108), on the judged base that the revise judged:
    /// the base records, and the records the run's index names at the base revision (the new checks, their discharges, their
    /// base results and their evidence edges). Reads only: the store is opened read-only, the index and the objects are read as
    /// files, and the base source is indexed, never run. `HYPERTRIAL_PRACTICE_STORE` is a copy of a state folder,
    /// `HYPERTRIAL_PRACTICE_BASE_SOURCE` the base's source folder. Run by hand with `--ignored --nocapture`.
    #[test]
    #[ignore = "reads a practice store named by HYPERTRIAL_PRACTICE_STORE; run by hand"]
    fn the_practice_store_gives_the_blocked_checks_of_its_change() {
        let state = std::env::var("HYPERTRIAL_PRACTICE_STORE").expect("HYPERTRIAL_PRACTICE_STORE");
        let source = std::env::var("HYPERTRIAL_PRACTICE_BASE_SOURCE")
            .expect("HYPERTRIAL_PRACTICE_BASE_SOURCE");
        let target = Path::new(&state).join("targets").join("waiting-queue");
        let store = Store::open_read_only(Path::new(&state), "waiting-queue").expect("the store");
        // The changed revision is the one whose network names a previous revision, and the base is that revision.
        let mut pair = None;
        for (revision, _) in store.heads().expect("the heads") {
            let (_, manifest) = store.load_network(&revision).expect("a network");
            if let Some(previous) = manifest.previous {
                pair = Some((previous.revision, revision));
            }
        }
        let (base, changed) = pair.expect("a changed revision");
        let (base_network, _) = store.load_network(&base).expect("the base network");
        let (changed_network, _) = store.load_network(&changed).expect("the changed network");
        let base_records: Vec<Record> = base_network.records().cloned().collect();
        let base_ids: BTreeSet<String> = base_records
            .iter()
            .map(|record| {
                serde_json::to_value(record).expect("a record")["id"]
                    .as_str()
                    .expect("an id")
                    .to_owned()
            })
            .collect();
        // The new records: every digest that an index line of a run names in a `records` list, read as an object.
        let mut digests = BTreeSet::new();
        for run in std::fs::read_dir(target.join("runs")).expect("the runs") {
            let index = run.expect("a run").path().join("index.jsonl");
            let Ok(text) = std::fs::read_to_string(&index) else {
                continue;
            };
            for line in text.lines() {
                let value: Value = serde_json::from_str(line).expect("an index line");
                for digest in value
                    .get("records")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    digests.insert(digest.as_str().expect("a digest").to_owned());
                }
            }
        }
        // The new checks are the base-revision checks that the base network does not hold. Each comes with its discharge
        // edge, its result (the evidence edge names the result and the check) and that evidence edge. The base network
        // (the head at the base revision, which the changed network names as its previous) keeps its own results.
        let mut objects = Vec::new();
        for digest in &digests {
            let path = target
                .join("objects")
                .join(&digest[..2])
                .join(format!("{digest}.json"));
            let value: Value =
                serde_json::from_slice(&std::fs::read(&path).expect("an object")).expect("JSON");
            if value["revision"] == base.as_str() {
                objects.push(value);
            }
        }
        let new_checks: BTreeSet<String> = objects
            .iter()
            .filter(|value| value["type"] == "check")
            .map(|value| value["id"].as_str().expect("an id").to_owned())
            .filter(|id| !base_ids.contains(id))
            .collect();
        let mut new_results = BTreeSet::new();
        for value in &objects {
            if value["type"] == "evidences"
                && new_checks.contains(value["to"].as_str().expect("a target"))
            {
                new_results.insert(value["from"].as_str().expect("a source").to_owned());
            }
        }
        let mut judged = base_records.clone();
        let mut added = Vec::new();
        for value in &objects {
            let id = value["id"].as_str().expect("an id");
            let keep = match value["type"].as_str().expect("a type") {
                "check" => new_checks.contains(id),
                "result" => new_results.contains(id),
                "discharges" => new_checks.contains(value["from"].as_str().expect("a source")),
                "evidences" => new_checks.contains(value["to"].as_str().expect("a target")),
                _ => false,
            };
            if keep {
                added.push(id.to_owned());
                judged.push(Record::from_value(value).expect("a record"));
            }
        }
        println!("base {base} changed {changed}");
        println!(
            "new checks at the base: {}; records of them added to the judged base: {} of {} named",
            new_checks.len(),
            added.len(),
            digests.len()
        );
        let judged_base = network_of(&judged).expect("the judged base");
        let base_runs = runs_of(&judged);
        let changed_records: Vec<Record> = changed_network.records().cloned().collect();
        let changed_runs = runs_of(&changed_records);
        let subjects: BTreeSet<Symbol> = claim_subjects(&judged).into_iter().collect();
        let states = subjects
            .iter()
            .map(|subject| (subject.clone(), SymbolChange::Same))
            .collect();
        let symbols = SymbolChanges::new(base.clone(), changed.clone(), states);
        let facts = RevisionFacts::new(
            base.clone(),
            changed.clone(),
            subjects,
            changed_runs.clone(),
        );
        let carry = carry_over(&judged_base, &changed_network, &symbols, &facts).expect("carried");
        let scratch = tempfile::tempdir().expect("a temporary directory");
        let snapshot = Snapshot::copy_directory(Path::new(&source), &scratch.path().join("base"))
            .expect("the base source");
        let index = SymbolIndex::build(&snapshot, &[&Python]).expect("the index");
        let ledger: &dyn Ledger = &store;
        let readings = read(
            &|digest| ledger.log(digest).ok(),
            &judged_base,
            &index,
            &carry,
            &base_runs,
            &changed_runs,
        );
        let before = carry_findings(&judged_base, &carry).expect("the findings before");
        let after = blocked_findings(&judged_base, &carry, &readings.trails).expect("the findings");
        for claim in carry.claims() {
            for check in &claim.behavior_changed {
                let verdict = match readings.trails.get(check) {
                    None => "direct (no readable trail)".to_owned(),
                    Some(trail) => match blocker(trail, claim.subject.as_str()) {
                        None => "direct".to_owned(),
                        Some(Blocker::A) => "blocked by A".to_owned(),
                        Some(Blocker::B) => "blocked by B".to_owned(),
                    },
                };
                println!("check {check} for {}: {verdict}", claim.claim);
            }
        }
        println!("before: {} findings", before.len());
        for finding in &before {
            println!("  before {finding:?}");
        }
        println!("after: {} findings", after.findings.len());
        for finding in &after.findings {
            println!("  after {finding:?}");
        }
        let direct: BTreeSet<&RecordId> = after
            .findings
            .iter()
            .filter_map(|finding| match finding {
                Finding::BehaviorChanged { claim, .. } => Some(claim),
                _ => None,
            })
            .collect();
        let moved: BTreeSet<&RecordId> = after
            .unchecked
            .iter()
            .map(|entry| &entry.claim)
            .filter(|claim| !direct.contains(claim))
            .collect();
        println!(
            "claims that move to unchecked only: {} {moved:?}",
            moved.len()
        );
        println!("claims with a behavior_changed finding: {}", direct.len());
    }
}
