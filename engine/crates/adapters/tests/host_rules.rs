//! The harness's judgement rules, run on the host against a fixture package. Each class and function in the fixture is one
//! rule's case. This tests the harness's logic only, as `host_harness.rs` does: it is not containment, and no real target
//! runs here. The tests need `python3` on the host.

mod support;

use hypertrial_adapters::{
    AdapterError, CheckRun, Harness, Purpose, PythonHarness, Role, RunInputs, run_check,
};
use hypertrial_contracts::{Check, Record, RecordId, Revision, RunOutcome, Symbol};
use hypertrial_runner::{FakeRunner, ImageRef, Outcome};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use support::{IMAGE, NONCE, Scratch, report, result};

const CORE: &str = r#"import sqlite3


class Ledger:
    def __init__(self, start=0):
        if start < 0:
            raise ValueError("start is negative")
        self.size = start

    def feed(self, amount):
        self.size += amount
        return self.size


class Holder:
    def __init__(self):
        self.v = 1


class Sized:
    __len__ = len

    def __init__(self):
        self.items = [1]


class Slotted:
    __slots__ = ("a",)

    def __init__(self, set_a=False):
        if set_a:
            self.a = 1


class Dynamic:
    def __init__(self):
        self._d = {"size": 3}

    def __getattr__(self, name):
        try:
            return self.__dict__["_d"][name]
        except KeyError:
            raise AttributeError(name) from None


class Guarded:
    def __init__(self):
        self.x = 1

    def __getattribute__(self, name):
        if name == "secret":
            raise AttributeError(name)
        return object.__getattribute__(self, name)


class Caller:
    def __call__(self):
        raise RuntimeError("the harness must not call a kept object")


class Spinner:
    def __init__(self):
        self.k = 1

    @property
    def spin(self):
        while True:
            pass


class Conn:
    def __new__(cls):
        return sqlite3.connect(":memory:")


class MyList(list):
    pass


def _factory():
    class Inner:
        def __init__(self):
            self.v = 0

    return Inner


Made = _factory()


def helper_a():
    return "a"


def helper_b():
    return "b"


def branchy(n):
    if n == 0:
        return helper_a()
    return helper_b()


def hand():
    return len


def give_module():
    import json

    return json


def give_class():
    return Ledger


def give_fn():
    return helper_a


def make_callable():
    return Caller()


def accept(*args):
    return None


def boom():
    raise ValueError("boom")


def mutate_list(xs):
    xs.append(1)
    return len(xs)


def subclassed():
    return MyList([1])


def dollar():
    return {"$a": 1}


def nested(depth):
    value = 0
    for _ in range(depth):
        value = [value]
    return value


def surrogate():
    return "\udcff"


def blob():
    return "x" * 8000
"#;

const INIT: &str = "from .core import Caller, Conn, Dynamic, Guarded, Holder, Ledger, Made, MyList, Sized, Slotted, Spinner\n";

/// Writes the fixture package under `snapshot/src`.
fn write_rules(snapshot: &Path) {
    let package = snapshot.join("src").join("rulespkg");
    fs::create_dir_all(&package).expect("package directory");
    fs::write(package.join("__init__.py"), INIT).expect("init");
    fs::write(package.join("core.py"), CORE).expect("core");
}

fn document(purpose: &str, steps: Vec<Value>) -> Value {
    json!({"format": "hypertrial-trace/2", "package": "rulespkg", "purpose": purpose, "steps": steps})
}

fn call(operation: &str, args: Value, expect: Value, observations: Value) -> Value {
    json!({"call": {"operation": operation, "args": args}, "expect": expect, "observations": observations})
}

fn saving(operation: &str, args: Value, expect: Value, observations: Value, name: &str) -> Value {
    let mut step = call(operation, args, expect, observations);
    step["save"] = json!(name);
    step
}

fn assign(name: &str, value: Value, expect: Value) -> Value {
    json!({"assign": {"name": name, "value": value}, "expect": expect, "observations": []})
}

fn repeat(times: u32, steps: Vec<Value>) -> Value {
    json!({"repeat": {"times": times, "steps": steps}})
}

fn returns(value: Value) -> Value {
    json!({"returns": value})
}

fn raises(name: &str) -> Value {
    json!({"raises": name})
}

fn saved(reference: &str) -> Value {
    json!({"$saved": reference})
}

fn observe(name: &str, value: Value) -> Value {
    json!({"name": name, "value": value})
}

fn observe_saved(reference: &str, value: Value) -> Value {
    json!({"saved": reference, "value": value})
}

fn round(plus: i64, times: i64) -> Value {
    json!({"$round": {"plus": plus, "times": times}})
}

/// Runs the real harness on `doc` against the fixture package. The nonce goes on standard input, as the crate sends it.
/// Returns the standard output and the exit status.
fn run_harness(doc: &Value, step_seconds: u64) -> (String, i32) {
    run_harness_with(doc, step_seconds, &[])
}

/// As `run_harness`, with extra modules written into the fixture package before the run.
fn run_harness_with(doc: &Value, step_seconds: u64, extra: &[(&str, String)]) -> (String, i32) {
    let scratch = Scratch::new("host-rules");
    write_rules(scratch.snapshot());
    for (name, source) in extra {
        fs::write(
            scratch.snapshot().join("src").join("rulespkg").join(name),
            source,
        )
        .expect("extra module");
    }
    let trace_path = scratch.work().join("trace.json");
    fs::write(&trace_path, doc.to_string()).expect("trace");
    let harness_path = scratch.work().join("harness.py");
    fs::write(&harness_path, PythonHarness.source()).expect("harness");
    let mut child = Command::new("python3")
        .args(["-I", "-B"])
        .arg(&harness_path)
        .arg("--no-isolation")
        .arg("--snapshot")
        .arg(scratch.snapshot())
        .arg("--step-seconds")
        .arg(step_seconds.to_string())
        .arg(&trace_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("python3 starts");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(NONCE.as_bytes())
        .expect("nonce written");
    let output = child.wait_with_output().expect("harness ends");
    (
        String::from_utf8(output.stdout).expect("stdout is utf-8"),
        output.status.code().unwrap_or(-1),
    )
}

/// The one report the harness prints for `doc`, parsed.
fn judge(doc: &Value) -> Value {
    let (stdout, status) = run_harness(doc, 10);
    assert_eq!(status, 0, "the harness exits 0 when it prints a report");
    let lines: Vec<&str> = stdout.split('\n').filter(|line| !line.is_empty()).collect();
    assert_eq!(lines.len(), 1, "standard output is exactly one report line");
    serde_json::from_str(lines[0]).expect("the report is one JSON document")
}

fn outcome_of(report: &Value) -> &str {
    report["outcome"].as_str().expect("an outcome")
}

fn reason_of(report: &Value) -> &str {
    report["reason"].as_str().unwrap_or("")
}

fn status_of(report: &Value, index: usize) -> &str {
    report["steps"][index]["status"].as_str().expect("a status")
}

/// Judges `doc` at `purpose` and checks the outcome of the judgement.
fn judged_at(steps: Vec<Value>, purpose: &str) -> Value {
    judge(&document(purpose, steps))
}

#[test]
fn a_skipped_expectation_that_names_a_lost_value_skips_its_step_and_fails_the_run() {
    let steps = vec![
        saving(
            "Ledger.__init__",
            json!([-1]),
            returns(Value::Null),
            json!([]),
            "l",
        ),
        call("Ledger.feed", json!([1]), returns(saved("l")), json!([])),
    ];
    for purpose in ["base", "changed"] {
        let report = judged_at(steps.clone(), purpose);
        assert_eq!(outcome_of(&report), "failed", "{purpose}: {report}");
        assert_eq!(status_of(&report, 1), "skipped", "{purpose}: {report}");
    }
}

#[test]
fn a_lost_argument_skips_its_step() {
    let steps = vec![
        saving(
            "Ledger.__init__",
            json!([-1]),
            returns(Value::Null),
            json!([]),
            "l",
        ),
        call(
            "Ledger.feed",
            json!([saved("l")]),
            returns(Value::Null),
            json!([]),
        ),
    ];
    let report = judged_at(steps, "changed");
    assert_eq!(outcome_of(&report), "failed", "{report}");
    assert_eq!(status_of(&report, 1), "skipped", "{report}");
}

#[test]
fn a_missing_field_used_as_an_argument_is_a_mismatch_at_changed_and_an_error_at_base() {
    let steps = vec![
        call(
            "Ledger.__init__",
            json!([1]),
            returns(Value::Null),
            json!([]),
        ),
        saving(
            "Holder.__init__",
            json!([]),
            returns(Value::Null),
            json!([]),
            "h",
        ),
        call(
            "Ledger.feed",
            json!([saved("h.nothing")]),
            returns(Value::Null),
            json!([]),
        ),
    ];
    let changed = judged_at(steps.clone(), "changed");
    assert_eq!(outcome_of(&changed), "failed", "{changed}");
    assert_eq!(status_of(&changed, 2), "mismatched", "{changed}");
    let base = judged_at(steps, "base");
    assert_eq!(outcome_of(&base), "error", "{base}");
}

#[test]
fn a_lost_value_assigned_skips_the_assignment() {
    let steps = vec![
        saving(
            "Ledger.__init__",
            json!([-1]),
            returns(Value::Null),
            json!([]),
            "l",
        ),
        call(
            "Holder.__init__",
            json!([]),
            returns(Value::Null),
            json!([]),
        ),
        assign("Holder.v", saved("l"), returns(Value::Null)),
    ];
    let report = judged_at(steps, "changed");
    assert_eq!(outcome_of(&report), "failed", "{report}");
    assert_eq!(status_of(&report, 2), "skipped", "{report}");
}

#[test]
fn a_constructor_that_returns_when_a_raise_was_expected_keeps_its_instance() {
    let steps = vec![
        call(
            "Ledger.__init__",
            json!([1]),
            raises("ValueError"),
            json!([]),
        ),
        call("Ledger.feed", json!([1]), returns(json!(2)), json!([])),
    ];
    let report = judged_at(steps, "base");
    assert_eq!(outcome_of(&report), "failed", "{report}");
    assert_eq!(status_of(&report, 0), "mismatched", "{report}");
    assert_eq!(status_of(&report, 1), "matched", "{report}");
}

#[test]
fn a_skipped_call_does_not_read_its_observations() {
    let steps = vec![
        call(
            "Ledger.__init__",
            json!([-1]),
            returns(Value::Null),
            json!([]),
        ),
        call(
            "Holder.__init__",
            json!([]),
            returns(Value::Null),
            json!([]),
        ),
        call(
            "Ledger.feed",
            json!([1]),
            returns(Value::Null),
            json!([observe("Holder.v", json!(2))]),
        ),
    ];
    let report = judged_at(steps, "base");
    assert_eq!(outcome_of(&report), "failed", "{report}");
    assert_eq!(status_of(&report, 2), "skipped", "{report}");
    assert_eq!(
        report["steps"][2]["observations"][0]["status"], "skipped",
        "{report}"
    );
}

#[test]
fn a_method_read_as_an_attribute_is_a_mismatch_at_changed_and_an_error_at_base() {
    let steps = vec![call(
        "Ledger.__init__",
        json!([1]),
        returns(Value::Null),
        json!([observe("Ledger.feed", json!(1))]),
    )];
    let changed = judged_at(steps.clone(), "changed");
    assert_eq!(outcome_of(&changed), "failed", "{changed}");
    let base = judged_at(steps, "base");
    assert_eq!(outcome_of(&base), "error", "{base}");
}

#[test]
fn an_unset_slot_read_by_name_is_a_mismatch_at_changed_and_an_error_at_base() {
    let steps = vec![call(
        "Slotted.__init__",
        json!([false]),
        returns(Value::Null),
        json!([observe("Slotted.a", json!(1))]),
    )];
    let changed = judged_at(steps.clone(), "changed");
    assert_eq!(outcome_of(&changed), "failed", "{changed}");
    let base = judged_at(steps, "base");
    assert_eq!(outcome_of(&base), "error", "{base}");
}

#[test]
fn an_expected_saved_value_with_no_form_is_a_mismatch_at_changed_and_an_error_at_base() {
    let steps = vec![
        saving(
            "Holder.__init__",
            json!([]),
            returns(Value::Null),
            json!([]),
            "h",
        ),
        call(
            "Ledger.__init__",
            json!([1]),
            returns(Value::Null),
            json!([]),
        ),
        call("Ledger.feed", json!([1]), returns(saved("h")), json!([])),
    ];
    let changed = judged_at(steps.clone(), "changed");
    assert_eq!(outcome_of(&changed), "failed", "{changed}");
    assert_eq!(status_of(&changed, 2), "mismatched", "{changed}");
    let base = judged_at(steps, "base");
    assert_eq!(outcome_of(&base), "error", "{base}");
}

#[test]
fn an_unset_slot_used_as_a_saved_field_argument_is_a_mismatch_at_changed_and_an_error_at_base() {
    let steps = vec![
        saving(
            "Slotted.__init__",
            json!([false]),
            returns(Value::Null),
            json!([]),
            "s",
        ),
        call(
            "Ledger.__init__",
            json!([1]),
            returns(Value::Null),
            json!([]),
        ),
        call(
            "Ledger.feed",
            json!([saved("s.a")]),
            returns(Value::Null),
            json!([]),
        ),
    ];
    let changed = judged_at(steps.clone(), "changed");
    assert_eq!(outcome_of(&changed), "failed", "{changed}");
    let base = judged_at(steps, "base");
    assert_eq!(outcome_of(&base), "error", "{base}");
}

#[test]
fn an_attribute_served_by_getattr_or_getattribute_is_unattempted_at_both_purposes() {
    let dynamic = vec![call(
        "Dynamic.__init__",
        json!([]),
        returns(Value::Null),
        json!([observe("Dynamic.nothing", json!(1))]),
    )];
    let guarded = vec![call(
        "Guarded.__init__",
        json!([]),
        returns(Value::Null),
        json!([observe("Guarded.secret", json!(1))]),
    )];
    for steps in [dynamic, guarded] {
        for purpose in ["base", "changed"] {
            let report = judged_at(steps.clone(), purpose);
            assert_eq!(outcome_of(&report), "error", "{purpose}: {report}");
        }
    }
}

#[test]
fn a_spinning_property_read_for_an_argument_ends_at_the_step_limit() {
    let steps = vec![
        saving(
            "Spinner.__init__",
            json!([]),
            returns(Value::Null),
            json!([]),
            "s",
        ),
        call(
            "Ledger.__init__",
            json!([1]),
            returns(Value::Null),
            json!([]),
        ),
        call(
            "Ledger.feed",
            json!([saved("s.spin")]),
            returns(Value::Null),
            json!([]),
        ),
    ];
    let (stdout, status) = run_harness(&document("base", steps), 1);
    assert_eq!(status, 0);
    let report: Value = serde_json::from_str(stdout.trim()).expect("a report");
    assert_eq!(outcome_of(&report), "error", "{report}");
    assert!(reason_of(&report).contains("StepTimeout"), "{report}");
}

#[test]
fn a_constructor_whose_new_returns_a_foreign_object_cannot_be_assigned_to() {
    let steps = vec![
        call("Conn.__init__", json!([]), returns(Value::Null), json!([])),
        assign("Conn.x", json!(1), returns(Value::Null)),
    ];
    let report = judged_at(steps, "changed");
    assert_eq!(outcome_of(&report), "error", "{report}");
}

#[test]
fn an_attribute_of_a_class_made_in_a_function_is_entered_without_the_locals_part() {
    let steps = vec![
        call("Made.__init__", json!([]), returns(Value::Null), json!([])),
        assign("Made.v", json!(2), returns(Value::Null)),
    ];
    let report = judged_at(steps, "base");
    assert_eq!(outcome_of(&report), "passed", "{report}");
    let reached: Vec<&str> = report["reached"]
        .as_array()
        .expect("reached")
        .iter()
        .map(|v| v.as_str().expect("a symbol"))
        .collect();
    assert!(
        reached.contains(&"rulespkg.core._factory.Inner.v"),
        "{report}"
    );
}

#[test]
fn an_expected_round_is_computed_for_each_round() {
    let steps = vec![
        call(
            "Ledger.__init__",
            json!([0]),
            returns(Value::Null),
            json!([]),
        ),
        repeat(
            3,
            vec![call(
                "Ledger.feed",
                json!([1]),
                returns(round(1, 1)),
                json!([]),
            )],
        ),
    ];
    let report = judged_at(steps, "base");
    assert_eq!(outcome_of(&report), "passed", "{report}");
}

#[test]
fn an_expected_saved_field_is_composed_from_the_kept_value() {
    let steps = vec![
        saving(
            "Holder.__init__",
            json!([]),
            returns(Value::Null),
            json!([]),
            "h",
        ),
        call(
            "Ledger.__init__",
            json!([1]),
            returns(Value::Null),
            json!([]),
        ),
        call("Ledger.feed", json!([0]), returns(saved("h.v")), json!([])),
    ];
    let report = judged_at(steps, "base");
    assert_eq!(outcome_of(&report), "passed", "{report}");
}

#[test]
fn a_kept_function_builtin_module_or_class_refuses_the_run() {
    for operation in ["hand", "give_module", "give_class", "give_fn"] {
        let steps = vec![saving(
            &format!("rulespkg.core.{operation}"),
            json!([]),
            returns(Value::Null),
            json!([]),
            "k",
        )];
        let report = judged_at(steps, "base");
        assert_eq!(outcome_of(&report), "error", "{operation}: {report}");
        assert!(
            reason_of(&report).contains("a function, a method, a builtin, a module or a class"),
            "{operation}: {report}"
        );
    }
}

#[test]
fn a_kept_callable_instance_is_passed_back_and_never_called() {
    let steps = vec![
        saving(
            "rulespkg.core.make_callable",
            json!([]),
            json!({"completes": true}),
            json!([]),
            "c",
        ),
        call(
            "rulespkg.core.accept",
            json!([saved("c")]),
            returns(Value::Null),
            json!([]),
        ),
    ];
    let report = judged_at(steps, "base");
    assert_eq!(outcome_of(&report), "passed", "{report}");
}

#[test]
fn a_name_is_kept_only_when_the_call_ends_the_expected_way() {
    // The constructor returns where a raise was expected: the name is not kept, so a later use is skipped.
    let returned_for_a_raise = vec![
        saving(
            "Ledger.__init__",
            json!([1]),
            raises("ValueError"),
            json!([]),
            "l",
        ),
        call(
            "Ledger.feed",
            json!([saved("l")]),
            returns(Value::Null),
            json!([]),
        ),
    ];
    let report = judged_at(returned_for_a_raise, "base");
    assert_eq!(status_of(&report, 1), "skipped", "{report}");
    // A call that raises where a return was expected is not kept either.
    let raised_for_a_return = vec![
        saving(
            "rulespkg.core.boom",
            json!([]),
            returns(Value::Null),
            json!([]),
            "b",
        ),
        call(
            "rulespkg.core.accept",
            json!([saved("b")]),
            returns(Value::Null),
            json!([]),
        ),
    ];
    let report = judged_at(raised_for_a_return, "base");
    assert_eq!(status_of(&report, 1), "skipped", "{report}");
    // A raise the trace expected is kept, as the exception: its `args` is read.
    let kept_exception = vec![
        saving(
            "Ledger.__init__",
            json!([-1]),
            raises("ValueError"),
            json!([]),
            "e",
        ),
        call(
            "rulespkg.core.accept",
            json!([]),
            returns(Value::Null),
            json!([observe_saved("e.args", json!(["start is negative"]))]),
        ),
    ];
    let report = judged_at(kept_exception, "base");
    assert_eq!(outcome_of(&report), "passed", "{report}");
}

#[test]
fn a_save_name_is_cleared_when_its_step_runs_so_a_mismatch_leaves_it_empty() {
    let steps = vec![
        call(
            "Ledger.__init__",
            json!([1]),
            returns(Value::Null),
            json!([]),
        ),
        saving(
            "Holder.__init__",
            json!([]),
            returns(Value::Null),
            json!([]),
            "q",
        ),
        saving(
            "Ledger.feed",
            json!([1]),
            raises("ValueError"),
            json!([observe_saved("q", Value::Null)]),
            "q",
        ),
    ];
    let report = judged_at(steps, "base");
    assert_eq!(outcome_of(&report), "failed", "{report}");
    assert_eq!(
        report["steps"][2]["observations"][0]["status"], "skipped",
        "{report}"
    );
}

#[test]
fn a_save_argument_is_resolved_before_its_name_is_cleared() {
    let steps = vec![
        saving(
            "Holder.__init__",
            json!([]),
            returns(Value::Null),
            json!([]),
            "q",
        ),
        saving(
            "rulespkg.core.accept",
            json!([saved("q")]),
            returns(Value::Null),
            json!([observe_saved("q", Value::Null)]),
            "q",
        ),
    ];
    let report = judged_at(steps, "base");
    assert_eq!(outcome_of(&report), "passed", "{report}");
}

#[test]
fn a_literal_list_is_fresh_in_every_round() {
    let steps = vec![repeat(
        2,
        vec![call(
            "mutate_list",
            json!([[1]]),
            returns(json!(2)),
            json!([]),
        )]
        .into_iter()
        .map(|mut s| {
            s["call"]["operation"] = json!("rulespkg.core.mutate_list");
            s
        })
        .collect(),
    )];
    let report = judged_at(steps, "base");
    assert_eq!(outcome_of(&report), "passed", "{report}");
}

#[test]
fn a_container_subclass_and_a_map_with_a_dollar_key_have_no_form() {
    for operation in ["subclassed", "dollar"] {
        let steps = vec![call(
            &format!("rulespkg.core.{operation}"),
            json!([]),
            returns(Value::Null),
            json!([]),
        )];
        let changed = judged_at(steps.clone(), "changed");
        assert_eq!(outcome_of(&changed), "failed", "{operation}: {changed}");
        let base = judged_at(steps, "base");
        assert_eq!(outcome_of(&base), "error", "{operation}: {base}");
    }
}

#[test]
fn a_value_nested_sixteen_deep_has_a_form_and_seventeen_deep_has_none() {
    let mut sixteen = json!(0);
    for _ in 0..16 {
        sixteen = json!([sixteen]);
    }
    let steps = vec![call(
        "rulespkg.core.nested",
        json!([16]),
        returns(sixteen),
        json!([]),
    )];
    assert_eq!(outcome_of(&judged_at(steps, "base")), "passed");
    let steps = vec![call(
        "rulespkg.core.nested",
        json!([17]),
        returns(Value::Null),
        json!([]),
    )];
    let changed = judged_at(steps.clone(), "changed");
    assert_eq!(outcome_of(&changed), "failed", "{changed}");
    let base = judged_at(steps, "base");
    assert_eq!(outcome_of(&base), "error", "{base}");
}

#[test]
fn an_assignment_enters_the_attribute_it_sets() {
    let steps = vec![
        call(
            "Ledger.__init__",
            json!([1]),
            returns(Value::Null),
            json!([]),
        ),
        assign("Ledger.size", json!(5), returns(Value::Null)),
    ];
    let report = judged_at(steps, "base");
    assert_eq!(outcome_of(&report), "passed", "{report}");
    let reached: Vec<&str> = report["reached"]
        .as_array()
        .expect("reached")
        .iter()
        .map(|v| v.as_str().expect("a symbol"))
        .collect();
    assert!(reached.contains(&"rulespkg.core.Ledger.size"), "{report}");
}

#[test]
fn a_length_of_a_class_whose_len_is_not_the_packages_is_refused() {
    let steps = vec![call(
        "Sized.__init__",
        json!([]),
        returns(Value::Null),
        json!([{"length": "Sized", "value": 1}]),
    )];
    let report = judged_at(steps, "base");
    assert_eq!(outcome_of(&report), "error", "{report}");
    assert!(reason_of(&report).contains("__len__"), "{report}");
}

#[test]
fn a_skipped_round_ranks_below_a_mismatched_round_and_the_first_mismatched_round_is_shown() {
    let steps = vec![repeat(
        2,
        vec![
            call(
                "Ledger.__init__",
                json!([round(-1, 1)]),
                returns(Value::Null),
                json!([]),
            ),
            call("Ledger.feed", json!([1]), returns(json!(5)), json!([])),
        ],
    )];
    let report = judged_at(steps, "base");
    assert_eq!(report["steps"][1]["rounds"], 2, "{report}");
    assert_eq!(status_of(&report, 1), "mismatched", "{report}");
    assert_eq!(report["steps"][1]["round"], 1, "{report}");
}

#[test]
fn last_mismatch_is_the_position_of_the_last_mismatched_round() {
    let steps = vec![
        call(
            "Ledger.__init__",
            json!([0]),
            returns(Value::Null),
            json!([]),
        ),
        repeat(
            2,
            vec![call(
                "Ledger.feed",
                json!([1]),
                returns(json!(99)),
                json!([]),
            )],
        ),
    ];
    let report = judged_at(steps, "base");
    assert_eq!(report["steps"][1]["last_mismatch"], 2, "{report}");
    let mismatch_reached: Vec<&str> = report["steps"][1]["mismatch_reached"]
        .as_array()
        .expect("list")
        .iter()
        .map(|v| v.as_str().expect("symbol"))
        .collect();
    assert!(
        mismatch_reached.contains(&"rulespkg.core.Ledger.feed"),
        "{report}"
    );
}

#[test]
fn mismatch_reached_holds_only_what_mismatched_rounds_entered_and_entries_are_first_entries() {
    let steps = vec![repeat(
        2,
        vec![call(
            "rulespkg.core.branchy",
            json!([round(0, 1)]),
            returns(json!("a")),
            json!([]),
        )],
    )];
    let report = judged_at(steps, "base");
    let reached: Vec<&str> = report["steps"][0]["reached"]
        .as_array()
        .expect("list")
        .iter()
        .map(|v| v.as_str().expect("symbol"))
        .collect();
    let mismatch_reached: Vec<&str> = report["steps"][0]["mismatch_reached"]
        .as_array()
        .expect("list")
        .iter()
        .map(|v| v.as_str().expect("symbol"))
        .collect();
    assert!(reached.contains(&"rulespkg.core.helper_a"), "{report}");
    assert!(
        mismatch_reached.contains(&"rulespkg.core.helper_b"),
        "{report}"
    );
    assert!(
        !mismatch_reached.contains(&"rulespkg.core.helper_a"),
        "{report}"
    );
    assert_eq!(report["steps"][0]["round"], 1, "{report}");
    assert_eq!(report["entered"]["rulespkg.core.branchy"], 0, "{report}");
    assert_eq!(report["entered"]["rulespkg.core.helper_a"], 0, "{report}");
    assert_eq!(report["entered"]["rulespkg.core.helper_b"], 1, "{report}");
}

#[test]
fn completes_passes_when_the_call_returns_and_mismatches_when_it_raises() {
    let returns_ = vec![
        saving(
            "Ledger.__init__",
            json!([1]),
            json!({"completes": true}),
            json!([]),
            "l",
        ),
        call("Ledger.feed", json!([1]), returns(json!(2)), json!([])),
    ];
    assert_eq!(outcome_of(&judged_at(returns_, "base")), "passed");
    let raises_ = vec![saving(
        "Ledger.__init__",
        json!([-1]),
        json!({"completes": true}),
        json!([]),
        "l",
    )];
    let report = judged_at(raises_, "base");
    assert_eq!(outcome_of(&report), "failed", "{report}");
    assert_eq!(status_of(&report, 0), "mismatched", "{report}");
}

#[test]
fn a_report_of_trace_facts_over_32_mebibytes_is_an_error_with_no_facts() {
    let steps = vec![repeat(
        5000,
        vec![call(
            "rulespkg.core.blob",
            json!([]),
            returns(json!("x")),
            json!([]),
        )],
    )];
    let report = judged_at(steps, "base");
    assert_eq!(outcome_of(&report), "error", "{report}");
    assert!(reason_of(&report).contains("no facts"), "{report}");
}

#[test]
fn a_lone_surrogate_has_no_form_and_the_report_still_parses() {
    let steps = vec![call(
        "rulespkg.core.surrogate",
        json!([]),
        returns(json!("x")),
        json!([]),
    )];
    let changed = judged_at(steps.clone(), "changed");
    assert_eq!(outcome_of(&changed), "failed", "{changed}");
    let base = judged_at(steps, "base");
    assert_eq!(outcome_of(&base), "error", "{base}");
}

#[test]
fn a_report_still_over_the_limit_drops_each_steps_reached_list() {
    // One call enters about 2,500 symbols: 40 such steps put more than a mebibyte of reached lists in the report.
    let calls: Vec<String> = (0..2500).map(|index| format!("f{index}()")).collect();
    let mut source = String::new();
    for index in 0..2500 {
        source.push_str(&format!("def f{index}():\n    return {index}\n\n"));
    }
    source.push_str(&format!(
        "def touch():\n    [{}]\n    return None\n",
        calls.join(", ")
    ));
    let steps: Vec<Value> = (0..40)
        .map(|_| {
            json!({"call": {"operation": "rulespkg.many.touch", "args": []}, "expect": {"returns": null}, "observations": []})
        })
        .collect();
    let (stdout, status) = run_harness_with(&document("base", steps), 30, &[("many.py", source)]);
    assert_eq!(status, 0);
    assert!(
        stdout.len() < 1024 * 1024,
        "the report fits the limit: {} bytes",
        stdout.len()
    );
    let report: Value = serde_json::from_str(stdout.trim()).expect("a report");
    assert_eq!(outcome_of(&report), "passed", "{report}");
    assert!(
        report["steps"][0].get("reached").is_none(),
        "the step's reached list is dropped"
    );
    assert!(
        report["entered"].as_object().expect("entered").len() > 2500,
        "entered keeps every symbol"
    );
    // A value whose digest would be as long as it is stays as it is, even when the report is forced to shrink.
    assert!(report["steps"][0]["call"]["value"].is_null(), "{report}");
}

const ENTERED: &str = "rulespkg.core.Ledger.feed";

fn check_with(steps: &Value) -> Check {
    let mut fixture: Value =
        serde_json::from_str(include_str!("fixtures/full_queue_check.json")).expect("the fixture");
    fixture["body"] = json!({"steps": steps});
    match Record::from_json(&fixture.to_string()).expect("the check parses") {
        Record::Check(check) => check,
        _ => panic!("the fixture is not a check"),
    }
}

/// Runs `run_check` at base over the body and the control, each judged by the real harness, and a witness that reaches
/// the subject. Each report's isolation is set to its claim, as `host_harness.rs` does.
fn judged_through_run_check(
    body: &Value,
    control: &Value,
    subject: &str,
) -> Result<CheckRun, AdapterError> {
    let scratch = Scratch::new("host-rules-check");
    write_rules(scratch.snapshot());
    let mut body_report = judge(body);
    body_report["isolation"] = json!("non-dumpable");
    let mut control_report = judge(control);
    control_report["isolation"] = json!("non-dumpable");
    let subjects = [Symbol::new(subject).expect("symbol")];
    let fake = FakeRunner::new().with_image(ImageRef::parse(IMAGE).expect("image"));
    fake.push_result(Ok(result(
        Outcome::Exited { code: 0 },
        format!("{body_report}\n"),
    )));
    fake.push_result(Ok(result(
        Outcome::Exited { code: 0 },
        format!("{control_report}\n"),
    )));
    fake.push_result(Ok(result(
        Outcome::Exited { code: 0 },
        report("passed", NONCE, &[subject]),
    )));
    let result_id = RecordId::new("result-1").expect("id");
    let revision = Revision::new("246b8b2f94f7004707a42582b1560eba41178ea7").expect("revision");
    let inputs = RunInputs {
        purpose: Purpose::Base,
        result_id: &result_id,
        revision: &revision,
        package: "rulespkg",
        nonce: NONCE,
        subjects: &subjects,
    };
    run_check(
        &fake,
        &PythonHarness,
        IMAGE,
        scratch.snapshot(),
        scratch.work(),
        &check_with(&body["steps"]),
        &inputs,
    )
}

#[test]
fn a_body_mismatch_in_a_repeat_before_the_first_entry_is_not_counted() {
    let body = document(
        "base",
        vec![
            repeat(
                2,
                vec![call(
                    "Ledger.__init__",
                    json!([1]),
                    returns(json!(5)),
                    json!([]),
                )],
            ),
            call("Ledger.feed", json!([1]), returns(json!(2)), json!([])),
        ],
    );
    let control = document(
        "base",
        vec![call(
            "Ledger.__init__",
            json!([1]),
            returns(Value::Null),
            json!([]),
        )],
    );
    let error =
        judged_through_run_check(&body, &control, ENTERED).expect_err("the body is not judged");
    assert!(
        matches!(
            error,
            AdapterError::Incomplete {
                role: Role::Body,
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn a_body_mismatch_in_a_repeat_at_the_first_entry_is_counted() {
    let body = document(
        "base",
        vec![
            call(
                "Ledger.__init__",
                json!([1]),
                returns(Value::Null),
                json!([]),
            ),
            repeat(
                2,
                vec![call(
                    "Ledger.feed",
                    json!([1]),
                    returns(json!(99)),
                    json!([]),
                )],
            ),
        ],
    );
    let control = document(
        "base",
        vec![call(
            "Ledger.__init__",
            json!([1]),
            returns(Value::Null),
            json!([]),
        )],
    );
    let run = judged_through_run_check(&body, &control, ENTERED).expect("the body counts");
    assert_eq!(run.result.outcome, RunOutcome::Failed);
}

#[test]
fn a_control_mismatch_in_a_repeat_that_enters_the_subject_is_counted() {
    let body = document(
        "base",
        vec![
            call(
                "Ledger.__init__",
                json!([1]),
                returns(Value::Null),
                json!([]),
            ),
            call("Ledger.feed", json!([1]), returns(json!(2)), json!([])),
        ],
    );
    let control = document(
        "base",
        vec![
            call(
                "Ledger.__init__",
                json!([1]),
                returns(Value::Null),
                json!([]),
            ),
            repeat(
                2,
                vec![call(
                    "Ledger.feed",
                    json!([1]),
                    returns(json!(99)),
                    json!([]),
                )],
            ),
        ],
    );
    let run = judged_through_run_check(&body, &control, ENTERED).expect("the control counts");
    assert_eq!(run.result.control_outcome, RunOutcome::Failed);
}

#[test]
fn a_control_mismatch_in_a_repeat_that_never_enters_the_subject_is_an_error_with_role_control() {
    let body = document(
        "base",
        vec![
            call(
                "Ledger.__init__",
                json!([1]),
                returns(Value::Null),
                json!([]),
            ),
            call("Ledger.feed", json!([1]), returns(json!(2)), json!([])),
        ],
    );
    let control = document(
        "base",
        vec![
            repeat(
                2,
                vec![call(
                    "Ledger.__init__",
                    json!([1]),
                    returns(json!(5)),
                    json!([]),
                )],
            ),
            call("Ledger.feed", json!([1]), returns(json!(2)), json!([])),
        ],
    );
    let error =
        judged_through_run_check(&body, &control, ENTERED).expect_err("the control is not judged");
    assert!(
        matches!(
            error,
            AdapterError::Incomplete {
                role: Role::Control,
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn a_saved_field_missing_when_observed_is_a_mismatch_at_changed_and_unattempted_at_base() {
    let steps = vec![
        saving(
            "Holder.__init__",
            json!([]),
            returns(Value::Null),
            json!([]),
            "h",
        ),
        call(
            "Ledger.__init__",
            json!([1]),
            returns(Value::Null),
            json!([observe_saved("h.nothing", json!(1))]),
        ),
    ];
    let changed = judged_at(steps.clone(), "changed");
    assert_eq!(outcome_of(&changed), "failed", "{changed}");
    let base = judged_at(steps, "base");
    assert_eq!(outcome_of(&base), "error", "{base}");
}

#[test]
fn an_expected_value_composed_deeper_than_sixteen_levels_has_no_form() {
    let steps = vec![
        call(
            "Ledger.__init__",
            json!([1]),
            returns(Value::Null),
            json!([]),
        ),
        saving(
            "rulespkg.core.nested",
            json!([16]),
            json!({"completes": true}),
            json!([]),
            "h",
        ),
        call(
            "Ledger.feed",
            json!([1]),
            returns(json!([saved("h")])),
            json!([]),
        ),
    ];
    let changed = judged_at(steps.clone(), "changed");
    assert_eq!(outcome_of(&changed), "failed", "{changed}");
    assert_eq!(status_of(&changed, 2), "mismatched", "{changed}");
    let base = judged_at(steps, "base");
    assert_eq!(outcome_of(&base), "error", "{base}");
}

#[test]
fn a_repeat_shows_its_first_mismatched_round_not_its_last() {
    let steps = vec![
        call(
            "Ledger.__init__",
            json!([0]),
            returns(Value::Null),
            json!([]),
        ),
        repeat(
            3,
            vec![call(
                "Ledger.feed",
                json!([0]),
                returns(round(0, 1)),
                json!([]),
            )],
        ),
    ];
    let report = judged_at(steps, "base");
    assert_eq!(report["steps"][1]["rounds"], 3, "{report}");
    assert_eq!(report["steps"][1]["round"], 1, "{report}");
    assert_eq!(status_of(&report, 1), "mismatched", "{report}");
}

#[test]
fn a_facts_file_of_several_mebibytes_is_judged() {
    let text = "x".repeat(8000);
    let steps = vec![repeat(
        1000,
        vec![call(
            "rulespkg.core.blob",
            json!([]),
            returns(json!(text)),
            json!([]),
        )],
    )];
    let report = judged_at(steps, "base");
    assert_eq!(outcome_of(&report), "passed", "{report}");
}

/// Runs `code` with the harness loaded as `h` from its embedded source, and returns its standard output, trimmed.
fn with_harness(code: &str) -> String {
    let scratch = Scratch::new("host-rules-judge");
    let path = scratch.work().join("harness.py");
    fs::write(&path, PythonHarness.source()).expect("harness");
    let prelude = "import importlib.util, json, sys\nspec = importlib.util.spec_from_file_location('h', sys.argv[1])\nh = importlib.util.module_from_spec(spec)\nspec.loader.exec_module(h)\n";
    let output = Command::new("python3")
        .args(["-I", "-B", "-c", &format!("{prelude}{code}")])
        .arg(&path)
        .output()
        .expect("python3 starts");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("utf-8")
        .trim()
        .to_owned()
}

#[test]
fn the_judge_refuses_facts_whose_rounds_do_not_follow_the_trace() {
    let said = with_harness(
        r#"
doc = {"format": "hypertrial-trace/2", "package": "p", "purpose": "base", "steps": [
    {"repeat": {"times": 2, "steps": [{"call": {"operation": "A.f", "args": []}, "expect": {"returns": None}, "observations": []}]}}]}
def item(written, rnd):
    return {"written": written, "round": rnd, "call": {"status": "returned", "form": True, "value": None},
            "expect_forms": [], "observations": [], "observation_forms": [], "reached": []}
facts = {"import": "ok", "complete": True, "unresolved": [], "items": [item(0, 0), item(0, 0)]}
print(h.facts_problem(facts, doc))
facts["items"] = [item(0, 0), item(0, 1)]
print(h.facts_problem(facts, doc))
"#,
    );
    assert_eq!(
        said, "the executor's steps do not follow the trace\nNone",
        "{said}"
    );
}

#[test]
fn the_judge_refuses_observation_forms_that_do_not_fit_the_value_read() {
    let said = with_harness(
        r#"
doc = {"format": "hypertrial-trace/2", "package": "p", "purpose": "base", "steps": [
    {"call": {"operation": "A.f", "args": []}, "expect": {"returns": None},
     "observations": [{"name": "A.b", "value": {"$saved": "x"}}]}]}
def item(forms):
    return {"written": 0, "round": None, "call": {"status": "returned", "form": True, "value": None},
            "expect_forms": [], "observations": [{"status": "returned", "form": True, "value": 1}],
            "observation_forms": [forms], "reached": []}
facts = {"import": "ok", "complete": True, "unresolved": [], "items": [item([])]}
print(h.facts_problem(facts, doc))
facts["items"] = [item([{"form": True, "value": 1}])]
print(h.facts_problem(facts, doc))
"#,
    );
    assert_eq!(
        said, "a step's expected forms are malformed\nNone",
        "{said}"
    );
}
