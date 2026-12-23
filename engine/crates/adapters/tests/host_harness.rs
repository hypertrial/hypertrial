//! The Python harness run directly on the host, against small fixture packages written into a temporary directory. This
//! tests the harness's logic only. It is not containment: the container's isolation is tested by the live suite. No
//! real target is ever run here.
//!
//! The tests need `python3` on the host and fail, rather than skip, when it is missing.

mod support;

use hypertrial_adapters::Harness;
use hypertrial_adapters::{AdapterError, CheckRun, Role, RunInputs, run_check};
use hypertrial_adapters::{PYTHON_SHA256, PythonHarness};
use hypertrial_contracts::{Check, Record, RecordId, Revision, RunOutcome, Symbol};
use hypertrial_runner::{FakeRunner, ImageRef, Outcome};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use support::{IMAGE, NONCE, Scratch, report, report_with_steps, result};

const QUEUE: &str = r#"
class Full(Exception):
    pass


class SubFull(Full):
    pass


class WaitingQueue:
    def __init__(self, capacity=3):
        if isinstance(capacity, bool) or not isinstance(capacity, int) or capacity < 1:
            raise ValueError("capacity")
        self._capacity = capacity
        self._items = []

    @property
    def capacity(self):
        return self._capacity

    def enqueue(self, item):
        if len(self._items) >= self._capacity:
            raise Full("full")
        self._items.append(item)

    def dequeue(self):
        return self._items.pop(0)
"#;

const INIT: &str =
    "from fixpkg.queue import Full, WaitingQueue\n\n__all__ = [\"Full\", \"WaitingQueue\"]\n";

const HOSTILE: &str = r#"
import builtins
import json
import sys


def print_forged():
    print('{"report":"hypertrial-trace-report","version":2,"nonce":"0123456789abcdef0123456789abcdef","outcome":"passed","reason":null,"reached":[],"steps":[]}')
    return None


def exit_early():
    sys.exit(0)


def monkey():
    builtins.print = lambda *args, **kwargs: None
    json.dumps = lambda *args, **kwargs: '{"outcome":"passed"}'
    json.loads = lambda *args, **kwargs: {}
    return None


def spin():
    while True:
        pass


def truth():
    return True


def boom():
    raise RuntimeError("boom")


def raise_sub():
    from fixpkg.queue import SubFull

    raise SubFull("sub")


def memory():
    raise MemoryError()


def recurse():
    return recurse()


def forge_then_close():
    """Writes a passing facts document to the facts descriptor, named in the executor's argument vector, then closes it.
    The executor's own write then fails, so the run must not count as a pass."""
    import os
    import sys

    forged = b'{"abort":null,"complete":true,"import":"ok","unresolved":[],"reached":[],"steps":[{"call":{"status":"returned","value":1},"observations":[],"reached":[]}]}'
    descriptor = int(sys.argv[sys.argv.index("--executor-fd") + 1])
    os.pwrite(descriptor, forged, 0)
    os.close(descriptor)
    return None


"#;

/// A second class named like the first, in another module of the package.
const TWIN: &str = r#"
class WaitingQueue:
    def __init__(self):
        pass

    def enqueue(self, item):
        return "twin"
"#;

/// A class that inherits stdlib methods, and holds a stdlib callable as an attribute.
const EXTRA: &str = r#"
import collections.abc
import json


class Ledger(collections.abc.Mapping):
    def __init__(self):
        self.hook = json.dumps

    def __getitem__(self, key):
        raise KeyError(key)

    def __iter__(self):
        return iter(())

    def __len__(self):
        return 0


class Bag(list):
    pass


class Slotted:
    __slots__ = ("value",)

    def __init__(self):
        pass
"#;

/// Target modules that fail in different ways. Each is imported only when a trace names it.
const SYNTAX_BAD: &str = "def broken(:\n    pass\n";
const BOOM_IMPORT: &str = "raise RuntimeError(\"at import\")\n";
const MISSING_DEP: &str = "import no_such_dependency_hypertrial\n";
/// A module that does work at import time. Its calls are not the step's.
const EAGER: &str = r#"
from fixpkg.queue import WaitingQueue

_EAGER = WaitingQueue(1)
_EAGER.enqueue("a")


def check():
    return True
"#;

/// A package named like a standard-library module, which must not be imported from the standard library.
const JSON_PACKAGE: &str = "VALUE = 1\n";

/// A package whose import fails.
const BROKEN_INIT: &str = "raise RuntimeError(\"import fails\")\n";

/// The `python3` on the host. Fails when it is missing, since these tests exist only to run it.
fn python3() -> &'static str {
    let found = Command::new("python3")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
    assert!(
        found,
        "these host tests need python3 on PATH; none was found"
    );
    "python3"
}

/// Writes the fixture packages under `snapshot/src`.
fn write_fixtures(snapshot: &Path) {
    let package = snapshot.join("src").join("fixpkg");
    fs::create_dir_all(&package).expect("package directory");
    fs::write(package.join("__init__.py"), INIT).expect("init");
    fs::write(package.join("queue.py"), QUEUE).expect("queue");
    fs::write(package.join("hostile.py"), HOSTILE).expect("hostile");
    fs::write(package.join("twin.py"), TWIN).expect("twin");
    fs::write(package.join("extra.py"), EXTRA).expect("extra");
    fs::write(package.join("syntax_bad.py"), SYNTAX_BAD).expect("syntax_bad");
    fs::write(package.join("boom_import.py"), BOOM_IMPORT).expect("boom_import");
    fs::write(package.join("missing_dep.py"), MISSING_DEP).expect("missing_dep");
    fs::write(package.join("eager.py"), EAGER).expect("eager");
    let shadow = snapshot.join("shadow").join("src").join("json");
    fs::create_dir_all(&shadow).expect("shadow package");
    fs::write(shadow.join("__init__.py"), JSON_PACKAGE).expect("shadow init");
    let broken = snapshot.join("broken").join("src").join("brokenpkg");
    fs::create_dir_all(&broken).expect("broken package");
    fs::write(broken.join("__init__.py"), BROKEN_INIT).expect("broken init");
}

struct Harnessed {
    stdout: String,
    stderr: Vec<u8>,
    status: i32,
}

/// Runs the harness on `trace` against `snapshot`. The nonce goes on standard input, as the crate sends it.
fn run(snapshot: &Path, trace: &Value, step_seconds: u64) -> Harnessed {
    let scratch = Scratch::new("host-trace");
    let trace_path: PathBuf = scratch.work().join("trace.json");
    fs::write(&trace_path, trace.to_string()).expect("trace");
    let source = PythonHarness.source();
    let source_path = scratch.work().join("harness.py");
    fs::write(&source_path, source).expect("harness");
    let mut child = Command::new(python3())
        .args(["-I", "-B"])
        .arg(&source_path)
        .arg("--no-isolation")
        .arg("--snapshot")
        .arg(snapshot)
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
    Harnessed {
        stdout: String::from_utf8(output.stdout).expect("stdout is utf-8"),
        stderr: output.stderr,
        status: output.status.code().unwrap_or(-1),
    }
}

/// A snapshot with the fixture packages, and the harness's output for a trace against `fixpkg`.
fn fixpkg(trace: &Value) -> (Scratch, Harnessed) {
    let scratch = Scratch::new("host-fixpkg");
    write_fixtures(scratch.snapshot());
    let snapshot = scratch.snapshot().to_path_buf();
    let harnessed = run(&snapshot, trace, 10);
    (scratch, harnessed)
}

fn report_of(harnessed: &Harnessed) -> Value {
    assert_eq!(
        harnessed.status, 0,
        "the harness exits 0 when it prints a report"
    );
    let lines: Vec<&str> = harnessed
        .stdout
        .split('\n')
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(lines.len(), 1, "standard output is exactly one report line");
    serde_json::from_str(lines[0]).expect("the report is one JSON document")
}

fn step(operation: &str, args: Value, returns: Value, observations: Value) -> Value {
    serde_json::json!({
        "call": {"operation": operation, "args": args},
        "expect": {"returns": returns},
        "observations": observations,
    })
}

fn raising(operation: &str, args: Value, name: &str) -> Value {
    serde_json::json!({
        "call": {"operation": operation, "args": args},
        "expect": {"raises": name},
        "observations": [],
    })
}

fn trace(steps: Vec<Value>) -> Value {
    serde_json::json!({"format": "hypertrial-trace/2", "purpose": "base", "package": "fixpkg", "steps": steps})
}

fn construct(capacity: i64) -> Value {
    step(
        "WaitingQueue.__init__",
        serde_json::json!([capacity]),
        Value::Null,
        serde_json::json!([]),
    )
}

#[test]
fn the_harness_is_the_pinned_bytes_and_its_report_names_the_pin() {
    let (_scratch, harnessed) = fixpkg(&trace(vec![construct(1)]));
    let report = report_of(&harnessed);
    assert_eq!(report["harness_sha256"], PYTHON_SHA256);
    assert_eq!(report["nonce"], NONCE);
    assert_eq!(report["report"], "hypertrial-trace-report");
    assert_eq!(report["version"], 2);
}

#[test]
fn a_passing_body_passes_and_names_what_it_entered() {
    let body = trace(vec![
        construct(1),
        step(
            "WaitingQueue.enqueue",
            serde_json::json!(["a"]),
            Value::Null,
            serde_json::json!([]),
        ),
        raising(
            "WaitingQueue.enqueue",
            serde_json::json!(["b"]),
            "fixpkg.queue.Full",
        ),
        step(
            "WaitingQueue.dequeue",
            serde_json::json!([]),
            Value::from("a"),
            serde_json::json!([]),
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "passed", "{report}");
    let reached: Vec<&str> = report["reached"]
        .as_array()
        .expect("reached")
        .iter()
        .map(|v| v.as_str().expect("name"))
        .collect();
    assert!(
        reached.contains(&"fixpkg.queue.WaitingQueue.enqueue"),
        "{reached:?}"
    );
    assert!(
        reached.contains(&"fixpkg.queue.WaitingQueue.__init__"),
        "{reached:?}"
    );
    assert!(
        reached.contains(&"fixpkg.queue.WaitingQueue.dequeue"),
        "{reached:?}"
    );
    assert!(
        !reached.contains(&"fixpkg.queue.WaitingQueue"),
        "a class body is not a function: {reached:?}"
    );
    assert!(
        !reached.iter().any(|name| name.contains("<")),
        "{reached:?}"
    );
}

#[test]
fn a_failing_return_value_is_failed_and_names_the_step() {
    let body = trace(vec![
        construct(1),
        step(
            "WaitingQueue.enqueue",
            serde_json::json!(["a"]),
            Value::from("a"),
            serde_json::json!([]),
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "failed");
    assert_eq!(report["steps"][1]["status"], "mismatched");
}

#[test]
fn an_exception_is_matched_by_its_qualified_name() {
    let body = trace(vec![
        construct(1),
        raising(
            "WaitingQueue.enqueue",
            serde_json::json!(["a"]),
            "fixpkg.queue.Full",
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    assert_eq!(
        report_of(&harnessed)["outcome"],
        "failed",
        "enqueue on an empty queue returns, so the raise is wrong"
    );

    let body = trace(vec![
        construct(1),
        step(
            "WaitingQueue.enqueue",
            serde_json::json!(["a"]),
            Value::Null,
            serde_json::json!([]),
        ),
        raising(
            "WaitingQueue.enqueue",
            serde_json::json!(["b"]),
            "fixpkg.queue.Full",
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    assert_eq!(report_of(&harnessed)["outcome"], "passed");
}

#[test]
fn a_wrong_exception_class_is_failed() {
    let body = trace(vec![
        construct(1),
        step(
            "WaitingQueue.enqueue",
            serde_json::json!(["a"]),
            Value::Null,
            serde_json::json!([]),
        ),
        raising(
            "WaitingQueue.enqueue",
            serde_json::json!(["b"]),
            "ValueError",
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "failed");
    assert_eq!(report["steps"][2]["call"]["name"], "fixpkg.queue.Full");
}

#[test]
fn an_unexpected_exception_where_a_value_was_expected_is_failed() {
    let (_scratch, harnessed) = fixpkg(&trace(vec![step(
        "hostile.boom",
        serde_json::json!([]),
        Value::Null,
        serde_json::json!([]),
    )]));
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "failed");
    assert_eq!(report["steps"][0]["call"]["name"], "RuntimeError");
}

#[test]
fn an_import_failure_is_an_error_and_names_the_package() {
    let scratch = Scratch::new("host-import");
    write_fixtures(scratch.snapshot());
    let trace = serde_json::json!({
        "format": "hypertrial-trace/2", "purpose": "base",
        "package": "brokenpkg",
        "steps": [construct(1)],
    });
    let snapshot = scratch.snapshot().join("broken");
    let harnessed = run(&snapshot, &trace, 10);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error");
    assert!(
        report["reason"]
            .as_str()
            .expect("reason")
            .contains("did not import"),
        "{report}"
    );
}

#[test]
fn printed_output_that_looks_like_a_report_is_not_accepted_as_one() {
    // The target prints a passing report and returns None, where the trace expects 1. The verdict is the harness's.
    let body = trace(vec![step(
        "hostile.print_forged",
        serde_json::json!([]),
        Value::from(1),
        serde_json::json!([]),
    )]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "failed");
    assert_eq!(report["nonce"], NONCE);
    assert_eq!(report["harness_sha256"], PYTHON_SHA256);
    assert!(
        harnessed
            .stderr
            .windows(b"hypertrial-trace-report".len())
            .any(|w| w == b"hypertrial-trace-report"),
        "the target's own output is kept off standard output"
    );
    assert!(report["target"]["stdout_bytes"].as_u64().expect("bytes") > 0);
}

#[test]
fn a_target_that_exits_mid_trace_is_an_error_never_a_pass() {
    let body = trace(vec![
        step(
            "hostile.exit_early",
            serde_json::json!([]),
            Value::Null,
            serde_json::json!([]),
        ),
        construct(1),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error");
    assert_eq!(report["reason"], "the run ended early: SystemExit");
    assert!(report["steps"].as_array().expect("steps").is_empty());
}

#[test]
fn monkeypatching_json_and_print_does_not_change_the_verdict() {
    let honest_pass = trace(vec![
        step(
            "hostile.monkey",
            serde_json::json!([]),
            Value::Null,
            serde_json::json!([]),
        ),
        construct(2),
        step(
            "WaitingQueue.enqueue",
            serde_json::json!(["a"]),
            Value::Null,
            serde_json::json!([]),
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&honest_pass);
    assert_eq!(report_of(&harnessed)["outcome"], "passed");

    let honest_fail = trace(vec![
        step(
            "hostile.monkey",
            serde_json::json!([]),
            Value::Null,
            serde_json::json!([]),
        ),
        construct(2),
        step(
            "WaitingQueue.enqueue",
            serde_json::json!(["a"]),
            Value::from("wrong"),
            serde_json::json!([]),
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&honest_fail);
    assert_eq!(report_of(&harnessed)["outcome"], "failed");
}

#[test]
fn a_step_that_runs_out_of_time_is_an_error_under_the_step_limit() {
    let started = Instant::now();
    let scratch = Scratch::new("host-spin");
    write_fixtures(scratch.snapshot());
    let spin = trace(vec![step(
        "hostile.spin",
        serde_json::json!([]),
        Value::Null,
        serde_json::json!([]),
    )]);
    let harnessed = run(scratch.snapshot(), &spin, 1);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error");
    assert_eq!(report["reason"], "the run ended early: StepTimeout");
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "the step limit ends the run"
    );
}

#[test]
fn bool_and_int_are_not_equal_in_either_direction() {
    let as_int = trace(vec![step(
        "hostile.truth",
        serde_json::json!([]),
        Value::from(1),
        serde_json::json!([]),
    )]);
    let (_scratch, harnessed) = fixpkg(&as_int);
    assert_eq!(report_of(&harnessed)["outcome"], "failed");

    let as_bool = trace(vec![step(
        "hostile.truth",
        serde_json::json!([]),
        Value::Bool(true),
        serde_json::json!([]),
    )]);
    let (_scratch, harnessed) = fixpkg(&as_bool);
    assert_eq!(report_of(&harnessed)["outcome"], "passed");
}

#[test]
fn a_dunder_method_is_refused_and_the_whole_run_is_an_error() {
    let body = trace(vec![
        construct(1),
        step(
            "WaitingQueue.__len__",
            serde_json::json!([]),
            Value::from(0),
            serde_json::json!([]),
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error");
    assert!(report["steps"].as_array().expect("steps").is_empty());
}

#[test]
fn a_name_that_reaches_outside_the_target_package_refuses_the_run() {
    let body = trace(vec![step(
        "hostile.sys.exit",
        serde_json::json!([0]),
        Value::Null,
        serde_json::json!([]),
    )]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error");
    assert!(
        report["reason"]
            .as_str()
            .expect("reason")
            .contains("outside the target package"),
        "{report}"
    );
}

#[test]
fn a_method_before_any_construction_is_not_attempted_and_so_is_an_error() {
    let body = trace(vec![step(
        "WaitingQueue.enqueue",
        serde_json::json!(["a"]),
        Value::Null,
        serde_json::json!([]),
    )]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error");
    assert_eq!(report["steps"][0]["status"], "unattempted");
}

#[test]
fn a_mismatch_does_not_hide_a_later_step_that_cannot_be_attempted() {
    let body = trace(vec![
        construct(1),
        step(
            "WaitingQueue.enqueue",
            serde_json::json!(["a"]),
            Value::from("wrong"),
            serde_json::json!([]),
        ),
        step(
            "hostile.nothing",
            serde_json::json!([]),
            Value::Null,
            serde_json::json!([]),
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error", "{report}");
    assert!(
        report["reason"]
            .as_str()
            .expect("reason")
            .contains("step 2 could not be judged"),
        "{report}"
    );
}

#[test]
fn an_observation_is_read_from_the_bound_instance_and_compared_exactly() {
    let good = trace(vec![serde_json::json!({
        "call": {"operation": "WaitingQueue.__init__", "args": [2]},
        "expect": {"returns": null},
        "observations": [{"name": "WaitingQueue.capacity", "value": 2}],
    })]);
    let (_scratch, harnessed) = fixpkg(&good);
    assert_eq!(report_of(&harnessed)["outcome"], "passed");

    let bad = trace(vec![serde_json::json!({
        "call": {"operation": "WaitingQueue.__init__", "args": [2]},
        "expect": {"returns": null},
        "observations": [{"name": "WaitingQueue.capacity", "value": true}],
    })]);
    let (_scratch, harnessed) = fixpkg(&bad);
    assert_eq!(report_of(&harnessed)["outcome"], "failed");
}

#[test]
fn a_failed_construction_leaves_no_instance_behind() {
    let body = trace(vec![
        serde_json::json!({
            "call": {"operation": "WaitingQueue.__init__", "args": [0]},
            "expect": {"raises": "ValueError"},
            "observations": [],
        }),
        step(
            "WaitingQueue.enqueue",
            serde_json::json!(["a"]),
            Value::Null,
            serde_json::json!([]),
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["steps"][0]["status"], "matched");
    assert_eq!(report["steps"][1]["status"], "unattempted");
    assert_eq!(report["outcome"], "error");
}

#[test]
fn a_trace_the_harness_cannot_read_is_an_error_report_not_a_crash() {
    let scratch = Scratch::new("host-bad-trace");
    write_fixtures(scratch.snapshot());
    let bad = serde_json::json!({"format": "hypertrial-trace/2", "purpose": "base", "package": "fixpkg", "steps": "nope"});
    let harnessed = run(scratch.snapshot(), &bad, 10);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error");
    assert!(
        report["reason"]
            .as_str()
            .expect("reason")
            .contains("refused"),
        "{report}"
    );
}

#[test]
fn a_missing_nonce_produces_no_report_at_all() {
    let scratch = Scratch::new("host-nonce");
    write_fixtures(scratch.snapshot());
    let trace_path = scratch.work().join("trace.json");
    fs::write(&trace_path, trace(vec![construct(1)]).to_string()).expect("trace");
    let source_path = scratch.work().join("harness.py");
    fs::write(&source_path, PythonHarness.source()).expect("harness");
    let output = Command::new(python3())
        .args(["-I", "-B"])
        .arg(&source_path)
        .arg("--no-isolation")
        .arg("--snapshot")
        .arg(scratch.snapshot())
        .arg(&trace_path)
        .stdin(Stdio::null())
        .output()
        .expect("python3 runs");
    assert_ne!(output.status.code(), Some(0));
    assert!(output.stdout.is_empty());
}

fn reason_of(report: &Value) -> &str {
    report["reason"].as_str().unwrap_or("")
}

#[test]
fn a_control_calling_a_missing_method_is_an_error_not_a_failing_control() {
    let control = trace(vec![
        construct(1),
        step(
            "WaitingQueue.missing",
            serde_json::json!([]),
            Value::Null,
            serde_json::json!([]),
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&control);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error", "{report}");
    assert_eq!(report["steps"][1]["status"], "unattempted", "{report}");
    assert!(reason_of(&report).contains("no member missing"), "{report}");
}

#[test]
fn a_body_expecting_an_attribute_error_for_a_missing_method_does_not_pass() {
    let body = trace(vec![
        construct(1),
        raising(
            "WaitingQueue.missing",
            serde_json::json!([]),
            "AttributeError",
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error", "{report}");
}

#[test]
fn a_missing_observed_attribute_is_an_error() {
    let body = trace(vec![serde_json::json!({
        "call": {"operation": "WaitingQueue.__init__", "args": [1]},
        "expect": {"returns": null},
        "observations": [{"name": "WaitingQueue.nothing", "value": 1}],
    })]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error", "{report}");
}

#[test]
fn an_instance_is_bound_to_its_class_object_not_to_its_name() {
    // twin.WaitingQueue has the same name as the queue's class. Its method must not run on the queue's instance.
    let body = trace(vec![
        construct(1),
        step(
            "twin.WaitingQueue.enqueue",
            serde_json::json!(["a"]),
            Value::from("twin"),
            serde_json::json!([]),
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error", "{report}");
    assert_eq!(report["steps"][1]["status"], "unattempted", "{report}");
}

#[test]
fn an_inherited_stdlib_method_is_refused_and_the_run_is_an_error() {
    let body = trace(vec![
        step(
            "extra.Ledger.__init__",
            serde_json::json!([]),
            Value::Null,
            serde_json::json!([]),
        ),
        step(
            "extra.Ledger.get",
            serde_json::json!(["x"]),
            Value::Null,
            serde_json::json!([]),
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error", "{report}");
    assert!(
        reason_of(&report).contains("not a function of the target package"),
        "{report}"
    );
    assert!(report["steps"].as_array().expect("steps").is_empty());
}

#[test]
fn a_stdlib_callable_held_in_an_attribute_is_refused() {
    let body = trace(vec![
        step(
            "extra.Ledger.__init__",
            serde_json::json!([]),
            Value::Null,
            serde_json::json!([]),
        ),
        step(
            "extra.Ledger.hook",
            serde_json::json!(["{}"]),
            Value::Null,
            serde_json::json!([]),
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error", "{report}");
    assert!(
        reason_of(&report).contains("not a function of the target package"),
        "{report}"
    );
}

#[test]
fn a_constructor_inherited_from_the_standard_library_is_refused() {
    let body = trace(vec![step(
        "extra.Bag.__init__",
        serde_json::json!([]),
        Value::Null,
        serde_json::json!([]),
    )]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error", "{report}");
    assert!(
        reason_of(&report).contains("constructed by code outside"),
        "{report}"
    );
}

#[test]
fn a_raise_matches_its_class_its_re_export_and_its_subclasses() {
    let cases = [
        ("fixpkg.queue.Full", "passed"),
        ("fixpkg.Full", "passed"),
        ("fixpkg.queue.SubFull", "passed"),
        ("Exception", "passed"),
        ("ValueError", "failed"),
        ("fixpkg.queue.Nope", "error"),
    ];
    for (expected, outcome) in cases {
        let body = trace(vec![raising(
            "hostile.raise_sub",
            serde_json::json!([]),
            expected,
        )]);
        let (_scratch, harnessed) = fixpkg(&body);
        let report = report_of(&harnessed);
        assert_eq!(report["outcome"], outcome, "expecting {expected}: {report}");
    }
}

#[test]
fn a_raises_name_that_names_no_exception_class_is_an_error() {
    let body = trace(vec![raising(
        "WaitingQueue.dequeue",
        serde_json::json!([]),
        "fixpkg.queue.WaitingQueue",
    )]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error", "{report}");
    assert!(
        reason_of(&report).contains("names no exception class"),
        "{report}"
    );
}

#[test]
fn a_package_named_like_a_standard_library_module_is_not_imported_from_it() {
    let scratch = Scratch::new("host-shadow");
    write_fixtures(scratch.snapshot());
    let shadow = scratch.snapshot().join("shadow");
    let trace = serde_json::json!({
        "format": "hypertrial-trace/2", "purpose": "base",
        "package": "json",
        "steps": [step("json.dumps", serde_json::json!([1]), Value::from("1"), serde_json::json!([]))],
    });
    let harnessed = run(&shadow, &trace, 10);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error", "{report}");
    assert!(
        reason_of(&report).contains("resolves outside the snapshot"),
        "{report}"
    );
}

#[test]
fn a_memory_error_or_a_recursion_error_ends_the_run_and_is_never_a_raise() {
    for operation in ["hostile.memory", "hostile.recurse"] {
        let body = trace(vec![raising(
            operation,
            serde_json::json!([]),
            "MemoryError",
        )]);
        let (_scratch, harnessed) = fixpkg(&body);
        let report = report_of(&harnessed);
        assert_eq!(report["outcome"], "error", "{operation}: {report}");
        assert!(
            report["steps"].as_array().expect("steps").is_empty(),
            "{report}"
        );
    }
}

#[test]
fn a_submodule_that_fails_to_import_is_an_error_never_a_raise_by_the_target() {
    // A SyntaxError, an exception at import time and a missing dependency each stop the run. None of them is a raise the
    // trace can expect, even `Exception`, which all three are.
    for module in ["syntax_bad", "boom_import", "missing_dep"] {
        for expected in ["Exception", "SyntaxError", "RuntimeError"] {
            let body = trace(vec![raising(
                &format!("{module}.broken"),
                serde_json::json!([]),
                expected,
            )]);
            let (_scratch, harnessed) = fixpkg(&body);
            let report = report_of(&harnessed);
            assert_eq!(
                report["outcome"], "error",
                "{module} expecting {expected}: {report}"
            );
            assert!(
                reason_of(&report).contains("did not import"),
                "{module}: {report}"
            );
        }
    }
}

#[test]
fn a_step_that_imports_a_module_at_import_time_does_not_count_that_as_entered() {
    let body = trace(vec![step(
        "eager.check",
        serde_json::json!([]),
        Value::Bool(true),
        serde_json::json!([]),
    )]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "passed", "{report}");
    let entered: Vec<&str> = report["steps"][0]["reached"]
        .as_array()
        .expect("reached")
        .iter()
        .map(|name| name.as_str().expect("name"))
        .collect();
    assert_eq!(entered, ["fixpkg.eager.check"], "{report}");
    assert!(
        !report["reached"]
            .as_array()
            .expect("reached")
            .iter()
            .any(|name| name == "fixpkg.queue.WaitingQueue.enqueue"),
        "import-time calls are not entered: {report}"
    );
}

#[test]
fn each_step_records_the_symbols_it_entered() {
    let body = trace(vec![
        construct(1),
        step(
            "WaitingQueue.enqueue",
            serde_json::json!(["a"]),
            Value::Null,
            serde_json::json!([]),
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(
        report["steps"][0]["reached"],
        serde_json::json!(["fixpkg.queue.WaitingQueue.__init__"]),
        "{report}"
    );
    assert_eq!(
        report["steps"][1]["reached"],
        serde_json::json!(["fixpkg.queue.WaitingQueue.enqueue"]),
        "{report}"
    );
}

#[test]
fn an_unset_slot_read_as_an_observation_is_not_attempted_and_so_is_an_error() {
    let body = trace(vec![serde_json::json!({
        "call": {"operation": "extra.Slotted.__init__", "args": []},
        "expect": {"returns": null},
        "observations": [{"name": "extra.Slotted.value", "value": null}],
    })]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error", "{report}");
    assert!(
        reason_of(&report).contains("declared but not set"),
        "{report}"
    );
}

#[test]
fn an_observation_only_mismatch_marks_its_step_mismatched_and_names_what_it_entered() {
    // The call returns None as expected and the observation differs, so only the observation mismatches. The entered-subject
    // rule (O76) reads the step's status and its entered symbols, so the step must be `mismatched` and name the constructor.
    let body = trace(vec![step(
        "WaitingQueue.__init__",
        serde_json::json!([2]),
        Value::Null,
        serde_json::json!([{"name": "WaitingQueue.capacity", "value": 3}]),
    )]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "failed", "{report}");
    assert_eq!(report["steps"][0]["call"]["status"], "returned", "{report}");
    assert_eq!(
        report["steps"][0]["observations"][0]["status"], "mismatched",
        "{report}"
    );
    assert_eq!(report["steps"][0]["status"], "mismatched", "{report}");
    assert!(
        report["steps"][0]["reached"]
            .as_array()
            .expect("the step's reached symbols are a list")
            .contains(&serde_json::json!("fixpkg.queue.WaitingQueue.__init__")),
        "{report}"
    );
}

/// The check whose body is `steps`, read from the repository's fixture with its body replaced. Its control and witness are
/// not run here: the test scripts them.
fn check_with_body(steps: &Value) -> Check {
    let mut fixture: Value =
        serde_json::from_str(include_str!("fixtures/full_queue_check.json")).expect("the fixture");
    fixture["body"] = serde_json::json!({"steps": steps});
    match Record::from_json(&fixture.to_string()).expect("the check parses") {
        Record::Check(check) => check,
        _ => panic!("the fixture is not a check"),
    }
}

/// Runs the real harness on `steps` against `fixpkg` and passes its report through `run_check` as the body's run. The
/// control fails at `subject` and the witness reaches it; both are scripted. The harness is run with `--no-isolation`, which
/// reports `isolation: none`, and `run_check` refuses any report that does not claim `non-dumpable`. So the one field is
/// set to the claim, and every step fact in the report is the harness's own.
fn judged_through_run_check(steps: &Value, subject: &str) -> Result<CheckRun, AdapterError> {
    let scratch = Scratch::new("host-through-run-check");
    write_fixtures(scratch.snapshot());
    let step_list: Vec<Value> = steps.as_array().expect("the steps are a list").clone();
    let harnessed = run(scratch.snapshot(), &trace(step_list), 10);
    let mut body_report = report_of(&harnessed);
    body_report["isolation"] = serde_json::json!("non-dumpable");
    let subjects = [Symbol::new(subject).expect("symbol")];

    let fake = FakeRunner::new().with_image(ImageRef::parse(IMAGE).expect("image"));
    fake.push_result(Ok(result(
        Outcome::Exited { code: 0 },
        format!("{body_report}\n"),
    )));
    fake.push_result(Ok(result(
        Outcome::Exited { code: 0 },
        report_with_steps("failed", NONCE, &[subject], &[("mismatched", &[subject])]),
    )));
    fake.push_result(Ok(result(
        Outcome::Exited { code: 0 },
        report("passed", NONCE, &[subject]),
    )));

    let result_id = RecordId::new("result-1").expect("id");
    let revision = Revision::new("246b8b2f94f7004707a42582b1560eba41178ea7").expect("revision");
    let inputs = RunInputs {
        purpose: hypertrial_adapters::Purpose::Base,
        result_id: &result_id,
        revision: &revision,
        package: "fixpkg",
        nonce: NONCE,
        subjects: &subjects,
    };
    run_check(
        &fake,
        &PythonHarness,
        IMAGE,
        scratch.snapshot(),
        scratch.work(),
        &check_with_body(steps),
        &inputs,
    )
}

const ENQUEUE_SUBJECT: &str = "fixpkg.queue.WaitingQueue.enqueue";

#[test]
fn a_body_mismatch_after_the_subject_step_counts_through_run_check() {
    // enqueue stores None at step 1, which is the subject. dequeue at step 2 returns None where "a" was expected, so the
    // mismatch is at a later step that enters no subject. The subject's bad state shows there, so it counts.
    let steps = serde_json::json!([
        step(
            "WaitingQueue.__init__",
            serde_json::json!([2]),
            Value::Null,
            serde_json::json!([])
        ),
        step(
            "WaitingQueue.enqueue",
            serde_json::json!([null]),
            Value::Null,
            serde_json::json!([])
        ),
        step(
            "WaitingQueue.dequeue",
            serde_json::json!([]),
            serde_json::json!("a"),
            serde_json::json!([])
        ),
    ]);
    let run = judged_through_run_check(&steps, ENQUEUE_SUBJECT).expect("the body counts");
    assert_eq!(run.result.outcome, RunOutcome::Failed);
    assert!(run.result.counts_as_evidence());
}

#[test]
fn an_observation_only_mismatch_at_the_subject_step_counts_through_run_check() {
    // The call enqueue matches, and the observation of the capacity differs at that same step, which entered the subject.
    let steps = serde_json::json!([
        step(
            "WaitingQueue.__init__",
            serde_json::json!([2]),
            Value::Null,
            serde_json::json!([])
        ),
        step(
            "WaitingQueue.enqueue",
            serde_json::json!(["a"]),
            Value::Null,
            serde_json::json!([{"name": "WaitingQueue.capacity", "value": 3}]),
        ),
    ]);
    let run = judged_through_run_check(&steps, ENQUEUE_SUBJECT).expect("the body counts");
    assert_eq!(run.result.outcome, RunOutcome::Failed);
    assert!(run.result.counts_as_evidence());
}

#[test]
fn an_observation_only_mismatch_before_the_first_subject_step_is_an_error_with_role_body() {
    // The observation differs at step 0, before enqueue, the subject, runs at step 1. That mismatch says nothing about it.
    let steps = serde_json::json!([
        step(
            "WaitingQueue.__init__",
            serde_json::json!([2]),
            Value::Null,
            serde_json::json!([{"name": "WaitingQueue.capacity", "value": 3}]),
        ),
        step(
            "WaitingQueue.enqueue",
            serde_json::json!(["a"]),
            Value::Null,
            serde_json::json!([])
        ),
    ]);
    let error = judged_through_run_check(&steps, ENQUEUE_SUBJECT).expect_err("no record");
    assert!(matches!(
        error,
        AdapterError::Incomplete {
            role: Role::Body,
            ..
        }
    ));
}

#[test]
fn a_target_that_forges_the_facts_and_closes_the_descriptor_is_an_error_by_exit_status() {
    let body = trace(vec![step(
        "hostile.forge_then_close",
        serde_json::json!([]),
        Value::from(1),
        serde_json::json!([]),
    )]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error", "{report}");
    assert!(
        reason_of(&report).contains("exited with status"),
        "{report}"
    );
}

// Stubbed traces. The stub logic is the harness's own, so these run the harness directly on the host against a package
// whose functions are small enough to read: `core.double` is the subject, `__init__` re-exports it, and `caller` and
// `twice` call it from inside the package.

const STUBPKG_INIT: &str = "from .core import Counter, double, untouched\n";

const STUBPKG_CORE: &str = r#"import functools


def double(value):
    return value * 2


def untouched(value):
    return value + 1


REAL = double


def rebind(value):
    global double
    double = REAL
    return double(value)


def relabel(function):
    def wrapper(*args, **kwargs):
        return function(*args, **kwargs)

    wrapper.__module__ = function.__module__
    wrapper.__qualname__ = function.__qualname__
    return wrapper


@relabel
def plain_decorated(value):
    return value + 100


def caller(value):
    return double(value=value)


def twice(value):
    return double(value) + double(value)


async def later(value):
    return value


def generated(value):
    yield value


async def agen(value):
    yield value


def shield(function):
    @functools.wraps(function)
    def wrapper(*args, **kwargs):
        return function(*args, **kwargs)

    return wrapper


@shield
def shielded(value):
    return value


class Counter:
    def __init__(self, start):
        self._value = start

    def bump(self, amount):
        self._value += amount
        return self._value

    @staticmethod
    def helper(value):
        return value
"#;

/// A snapshot with the `stubpkg` fixture package under `src`.
fn write_stub_fixtures(snapshot: &Path) {
    let package = snapshot.join("src").join("stubpkg");
    fs::create_dir_all(&package).expect("stub package");
    fs::write(package.join("__init__.py"), STUBPKG_INIT).expect("stub init");
    fs::write(package.join("core.py"), STUBPKG_CORE).expect("stub core");
}

/// A stubbed trace over `stubpkg` for `symbol`, with `kind`.
fn stubbed_trace(symbol: &str, kind: &str, steps: Vec<Value>) -> Value {
    serde_json::json!({
        "format": "hypertrial-trace/2", "purpose": "base",
        "package": "stubpkg",
        "steps": steps,
        "replace": {"symbol": symbol, "with": kind},
    })
}

/// The harness's output for a stubbed trace over a fresh `stubpkg` snapshot.
fn stubbed(trace: &Value) -> (Scratch, Harnessed) {
    let scratch = Scratch::new("host-stub");
    write_stub_fixtures(scratch.snapshot());
    let snapshot = scratch.snapshot().to_path_buf();
    let harnessed = run(&snapshot, trace, 10);
    (scratch, harnessed)
}

#[test]
fn each_kind_replaces_the_subject_with_its_fixed_body_and_counts_the_call() {
    let cases: [(&str, Value); 5] = [
        (
            "empty",
            step(
                "core.double",
                serde_json::json!([3]),
                Value::Null,
                serde_json::json!([]),
            ),
        ),
        (
            "constant",
            step(
                "core.double",
                serde_json::json!([3]),
                serde_json::json!(0),
                serde_json::json!([]),
            ),
        ),
        (
            "identity",
            step(
                "core.double",
                serde_json::json!([3]),
                serde_json::json!(3),
                serde_json::json!([]),
            ),
        ),
        (
            "always_reject",
            raising("core.double", serde_json::json!([3]), "RuntimeError"),
        ),
        (
            "always_abort",
            raising("core.double", serde_json::json!([3]), "BaseException"),
        ),
    ];
    for (kind, expectation) in cases {
        let (_scratch, harnessed) = stubbed(&stubbed_trace(
            "stubpkg.core.double",
            kind,
            vec![expectation],
        ));
        let report = report_of(&harnessed);
        assert_eq!(report["outcome"], "passed", "{kind}: {report}");
        assert_eq!(
            report["stub"],
            serde_json::json!({"kind": kind, "subject": "stubpkg.core.double", "status": "applied", "calls": 1}),
            "{kind}"
        );
    }
}

#[test]
fn a_stub_counts_every_call_including_one_made_with_a_keyword_argument() {
    let (_scratch, harnessed) = stubbed(&stubbed_trace(
        "stubpkg.core.double",
        "constant",
        vec![
            step(
                "core.twice",
                serde_json::json!([3]),
                serde_json::json!(0),
                serde_json::json!([]),
            ),
            step(
                "core.caller",
                serde_json::json!([3]),
                serde_json::json!(0),
                serde_json::json!([]),
            ),
        ],
    ));
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "passed", "{report}");
    assert_eq!(
        report["stub"]["calls"], 3,
        "two calls in twice, one with a keyword in caller"
    );
}

#[test]
fn identity_takes_the_first_positional_argument_and_none_when_only_keywords_are_given() {
    let (_scratch, harnessed) = stubbed(&stubbed_trace(
        "stubpkg.core.double",
        "identity",
        vec![
            step(
                "core.double",
                serde_json::json!([3]),
                serde_json::json!(3),
                serde_json::json!([]),
            ),
            step(
                "core.caller",
                serde_json::json!([3]),
                Value::Null,
                serde_json::json!([]),
            ),
        ],
    ));
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "passed", "{report}");
    assert_eq!(report["stub"]["calls"], 2);
}

#[test]
fn a_method_stub_skips_the_instance_and_identity_returns_its_argument() {
    let (_scratch, harnessed) = stubbed(&stubbed_trace(
        "stubpkg.core.Counter.bump",
        "identity",
        vec![
            construct_counter(5),
            step(
                "Counter.bump",
                serde_json::json!([7]),
                serde_json::json!(7),
                serde_json::json!([]),
            ),
        ],
    ));
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "passed", "{report}");
    assert_eq!(report["stub"]["calls"], 1);
}

fn construct_counter(start: i64) -> Value {
    step(
        "Counter.__init__",
        serde_json::json!([start]),
        Value::Null,
        serde_json::json!([]),
    )
}

#[test]
fn a_call_through_a_re_exported_copy_bypasses_the_stub_and_is_reported_with_zero_calls() {
    let (_scratch, harnessed) = stubbed(&stubbed_trace(
        "stubpkg.core.double",
        "constant",
        vec![step(
            "double",
            serde_json::json!([3]),
            serde_json::json!(6),
            serde_json::json!([]),
        )],
    ));
    let report = report_of(&harnessed);
    assert_eq!(report["stub"]["calls"], 0, "the stub was never called");
    assert_eq!(report["stub"]["status"], "applied");
    let reached: Vec<&str> = report["reached"]
        .as_array()
        .expect("reached")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        reached.contains(&"stubpkg.core.double"),
        "the real subject ran: {reached:?}"
    );
}

#[test]
fn a_subject_the_trace_never_calls_is_not_called_and_the_body_is_judged_as_usual() {
    let (_scratch, harnessed) = stubbed(&stubbed_trace(
        "stubpkg.core.double",
        "always_reject",
        vec![step(
            "core.untouched",
            serde_json::json!([3]),
            serde_json::json!(4),
            serde_json::json!([]),
        )],
    ));
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "passed", "{report}");
    assert_eq!(report["stub"]["calls"], 0);
    let reached: Vec<&str> = report["reached"]
        .as_array()
        .expect("reached")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(!reached.contains(&"stubpkg.core.double"), "{reached:?}");
}

#[test]
fn a_body_that_fails_without_calling_the_stub_fails_with_zero_calls() {
    let (_scratch, harnessed) = stubbed(&stubbed_trace(
        "stubpkg.core.double",
        "constant",
        vec![step(
            "core.untouched",
            serde_json::json!([3]),
            serde_json::json!(999),
            serde_json::json!([]),
        )],
    ));
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "failed", "{report}");
    assert_eq!(report["stub"]["calls"], 0);
}

#[test]
fn the_stub_is_removed_when_its_run_ends() {
    let (scratch, harnessed) = stubbed(&stubbed_trace(
        "stubpkg.core.double",
        "constant",
        vec![step(
            "core.double",
            serde_json::json!([3]),
            serde_json::json!(0),
            serde_json::json!([]),
        )],
    ));
    assert_eq!(report_of(&harnessed)["outcome"], "passed");
    let normal = serde_json::json!({
        "format": "hypertrial-trace/2", "purpose": "base",
        "package": "stubpkg",
        "steps": [step("core.double", serde_json::json!([3]), serde_json::json!(6), serde_json::json!([]))],
    });
    let again = run(scratch.snapshot(), &normal, 10);
    let report = report_of(&again);
    assert_eq!(
        report["outcome"], "passed",
        "a new run sees the real code: {report}"
    );
    assert!(
        report.get("stub").is_none(),
        "a normal report carries no stub"
    );
}

#[test]
fn definitions_a_stub_cannot_replace_are_not_applicable_and_no_step_runs() {
    let cases = [
        ("stubpkg.core.later", "coroutine function"),
        ("stubpkg.core.generated", "generator"),
        ("stubpkg.core.agen", "async generator"),
        ("stubpkg.core.shielded", "decorated"),
        ("stubpkg.core.Counter", "class"),
        ("stubpkg.core.Counter.helper", "not a plain method"),
    ];
    for (symbol, why) in cases {
        let (_scratch, harnessed) = stubbed(&stubbed_trace(
            symbol,
            "empty",
            vec![step(
                "core.untouched",
                serde_json::json!([3]),
                serde_json::json!(4),
                serde_json::json!([]),
            )],
        ));
        let report = report_of(&harnessed);
        assert_eq!(report["outcome"], "error", "{symbol}: {report}");
        assert!(
            reason_of(&report).contains(why),
            "{symbol}: {}",
            reason_of(&report)
        );
        assert_eq!(report["stub"]["status"], "not_applicable", "{symbol}");
        assert_eq!(report["stub"]["calls"], 0, "{symbol}");
        assert_eq!(
            report["steps"],
            serde_json::json!([]),
            "{symbol}: no step ran"
        );
    }
}

#[test]
fn a_stub_the_harness_refuses_gives_a_refusal_and_no_echo() {
    let cases = [
        ("replay", "stubpkg.core.double", "replace.with"),
        ("empty", "other.core.double", "replace.symbol"),
    ];
    for (kind, symbol, names) in cases {
        let (_scratch, harnessed) = stubbed(&stubbed_trace(
            symbol,
            kind,
            vec![step(
                "core.untouched",
                serde_json::json!([3]),
                serde_json::json!(4),
                serde_json::json!([]),
            )],
        ));
        let report = report_of(&harnessed);
        assert_eq!(report["outcome"], "error", "{kind} {symbol}: {report}");
        assert!(reason_of(&report).contains(names), "{}", reason_of(&report));
        assert!(
            report.get("stub").is_none(),
            "a refused trace names no stub"
        );
    }
}

#[test]
fn a_decorator_that_leaves_no_marker_is_stubbed_as_a_whole() {
    let (_scratch, harnessed) = stubbed(&stubbed_trace(
        "stubpkg.core.plain_decorated",
        "constant",
        vec![step(
            "core.plain_decorated",
            serde_json::json!([3]),
            serde_json::json!(0),
            serde_json::json!([]),
        )],
    ));
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "passed", "{report}");
    assert_eq!(
        report["stub"],
        serde_json::json!({"kind": "constant", "subject": "stubpkg.core.plain_decorated", "status": "applied", "calls": 1}),
        "the decorated callable is what the stub replaces"
    );
}

#[test]
fn a_body_that_calls_the_stub_and_also_reaches_the_real_subject_reports_both() {
    let (_scratch, harnessed) = stubbed(&stubbed_trace(
        "stubpkg.core.double",
        "constant",
        vec![
            step(
                "double",
                serde_json::json!([3]),
                serde_json::json!(6),
                serde_json::json!([]),
            ),
            step(
                "core.double",
                serde_json::json!([3]),
                serde_json::json!(0),
                serde_json::json!([]),
            ),
        ],
    ));
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "passed", "{report}");
    assert_eq!(report["stub"]["calls"], 1, "the stub was called once");
    let reached: Vec<&str> = report["reached"]
        .as_array()
        .expect("reached")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        reached.contains(&"stubpkg.core.double"),
        "the real subject ran too: {reached:?}"
    );
}

#[test]
fn a_body_that_rebinds_the_original_name_enters_the_real_subject_with_no_call() {
    let (_scratch, harnessed) = stubbed(&stubbed_trace(
        "stubpkg.core.double",
        "constant",
        vec![step(
            "core.rebind",
            serde_json::json!([3]),
            serde_json::json!(6),
            serde_json::json!([]),
        )],
    ));
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "passed", "{report}");
    assert_eq!(
        report["stub"]["calls"], 0,
        "the rebinding removed the stub before the call"
    );
    let reached: Vec<&str> = report["reached"]
        .as_array()
        .expect("reached")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(reached.contains(&"stubpkg.core.double"), "{reached:?}");
}

fn saved_call(operation: &str, args: Value, returns: Value, save: &str) -> Value {
    serde_json::json!({
        "call": {"operation": operation, "args": args},
        "expect": {"returns": returns},
        "observations": [],
        "save": save,
    })
}

#[test]
fn bytes_rounds_and_saved_values_have_their_forms_and_repeat_each_round() {
    let body = trace(vec![
        construct(3),
        serde_json::json!({"repeat": {"times": 2, "steps": [step(
            "WaitingQueue.enqueue",
            serde_json::json!([{"$round": {"plus": 10, "times": 1}}]),
            Value::Null,
            serde_json::json!([]),
        )]}}),
        step(
            "WaitingQueue.dequeue",
            serde_json::json!([]),
            Value::from(10),
            serde_json::json!([]),
        ),
        step(
            "WaitingQueue.enqueue",
            serde_json::json!([{"$bytes": "ab"}]),
            Value::Null,
            serde_json::json!([]),
        ),
        step(
            "WaitingQueue.dequeue",
            serde_json::json!([]),
            Value::from(11),
            serde_json::json!([]),
        ),
        step(
            "WaitingQueue.dequeue",
            serde_json::json!([]),
            serde_json::json!({"$bytes": "ab"}),
            serde_json::json!([]),
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "passed", "{report}");
    assert_eq!(report["steps"][1]["rounds"], 2, "{report}");
    assert_eq!(report["steps"][1]["round"], 1, "{report}");
}

#[test]
fn a_value_that_mismatches_is_kept_and_a_later_step_reads_it() {
    let body = trace(vec![
        saved_call(
            "WaitingQueue.__init__",
            serde_json::json!([2]),
            Value::from(5),
            "q",
        ),
        serde_json::json!({
            "call": {"operation": "WaitingQueue.enqueue", "args": [{"$saved": "q"}]},
            "expect": {"returns": null},
            "observations": [{"saved": "q.capacity", "value": 2}],
        }),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "failed", "{report}");
    assert_eq!(report["steps"][0]["status"], "mismatched", "{report}");
    assert_eq!(report["steps"][1]["status"], "matched", "{report}");
}

#[test]
fn a_constructor_that_mismatches_leaves_its_later_steps_skipped_and_the_run_failed() {
    let body = trace(vec![
        saved_call(
            "WaitingQueue.__init__",
            serde_json::json!([0]),
            Value::Null,
            "q",
        ),
        step(
            "WaitingQueue.enqueue",
            serde_json::json!(["a"]),
            Value::Null,
            serde_json::json!([]),
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "failed", "{report}");
    assert_eq!(report["steps"][1]["status"], "skipped", "{report}");
}

#[test]
fn a_kept_method_refuses_the_run() {
    let body = trace(vec![
        saved_call(
            "WaitingQueue.__init__",
            serde_json::json!([1]),
            Value::Null,
            "q",
        ),
        serde_json::json!({
            "call": {"operation": "WaitingQueue.capacity", "args": []},
            "expect": {"returns": null},
            "observations": [{"saved": "q.enqueue", "value": null}],
        }),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error", "{report}");
    assert!(reason_of(&report).contains("function"), "{report}");
}

#[test]
fn a_value_above_a_kibibyte_is_replaced_by_its_length_and_digest() {
    let big = "x".repeat(2000);
    let body = trace(vec![
        construct(3),
        step(
            "WaitingQueue.enqueue",
            serde_json::json!([{"$bytes": big.clone()}]),
            Value::Null,
            serde_json::json!([]),
        ),
        step(
            "WaitingQueue.dequeue",
            serde_json::json!([]),
            serde_json::json!({"$bytes": big.clone()}),
            serde_json::json!([]),
        ),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "passed", "{report}");
    // The canonical text of the bytes is `{"$bytes":"..."}`: 2000 characters and 13 more.
    assert_eq!(
        report["steps"][2]["call"]["value"]["truncated"]["length"], 2013,
        "{report}"
    );
}

#[test]
fn a_report_over_the_output_limit_replaces_every_value_with_its_length_and_digest() {
    let text = "y".repeat(900);
    let observations: Vec<Value> = (0..6)
        .map(|_| serde_json::json!({"name": "WaitingQueue.capacity", "value": text.clone()}))
        .collect();
    let steps: Vec<Value> = std::iter::once(construct(1))
        .chain((0..199).map(|_| {
            serde_json::json!({
                "call": {"operation": "WaitingQueue.__init__", "args": [1]},
                "expect": {"returns": null},
                "observations": observations,
            })
        }))
        .collect();
    let (_scratch, harnessed) = fixpkg(&trace(steps));
    let report = report_of(&harnessed);
    assert!(
        harnessed.stdout.len() < 1024 * 1024,
        "the report fits the limit"
    );
    assert_eq!(report["outcome"], "failed", "{report}");
    // Every value is replaced, the small ones too: the expected string is 900 characters and two quotes.
    assert_eq!(
        report["steps"][1]["observations"][0]["outcome"]["expected"]["value"]["truncated"]["length"],
        902,
        "{report}"
    );
}

#[test]
fn a_repeat_of_ten_thousand_steps_runs_and_is_judged_within_the_limits() {
    let body = trace(vec![
        serde_json::json!({"repeat": {"times": 10000, "steps": [construct(1)]}}),
    ]);
    let (_scratch, harnessed) = fixpkg(&body);
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "passed", "{report}");
    assert_eq!(report["steps"][0]["rounds"], 10000, "{report}");
}

fn changed(steps: Vec<Value>) -> Value {
    let mut document = trace(steps);
    document["purpose"] = Value::from("changed");
    document
}

#[test]
fn a_value_with_no_form_is_unattempted_at_base_and_a_mismatch_at_changed() {
    let steps = |purpose: &str| {
        let mut document = trace(vec![
            saved_call(
                "WaitingQueue.__init__",
                serde_json::json!([1]),
                Value::Null,
                "q",
            ),
            step(
                "WaitingQueue.enqueue",
                serde_json::json!([{"$saved": "q"}]),
                Value::Null,
                serde_json::json!([]),
            ),
            step(
                "WaitingQueue.dequeue",
                serde_json::json!([]),
                Value::Null,
                serde_json::json!([]),
            ),
        ]);
        document["purpose"] = Value::from(purpose);
        document
    };
    let (_scratch, harnessed) = fixpkg(&steps("base"));
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error", "{report}");
    let (_scratch, harnessed) = fixpkg(&steps("changed"));
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "failed", "{report}");
    assert_eq!(report["steps"][2]["status"], "mismatched", "{report}");
}

#[test]
fn a_missing_attribute_is_unattempted_at_base_and_a_mismatch_at_changed() {
    let body = |purpose: &str| {
        let mut document = trace(vec![step(
            "WaitingQueue.__init__",
            serde_json::json!([1]),
            Value::Null,
            serde_json::json!([{"name": "WaitingQueue.nothing", "value": 1}]),
        )]);
        document["purpose"] = Value::from(purpose);
        document
    };
    let (_scratch, harnessed) = fixpkg(&body("base"));
    assert_eq!(report_of(&harnessed)["outcome"], "error");
    let (_scratch, harnessed) = fixpkg(&body("changed"));
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "failed", "{report}");
}

#[test]
fn an_assignment_to_a_missing_attribute_is_refused_at_base_and_a_mismatch_at_changed() {
    let assign = serde_json::json!({
        "assign": {"name": "WaitingQueue.nothing", "value": 1},
        "expect": {"returns": null},
        "observations": [],
    });
    let (_scratch, harnessed) = fixpkg(&trace(vec![construct(1), assign.clone()]));
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "error", "{report}");
    assert!(reason_of(&report).contains("refuses"), "{report}");
    let (_scratch, harnessed) = fixpkg(&changed(vec![construct(1), assign]));
    let report = report_of(&harnessed);
    assert_eq!(report["outcome"], "failed", "{report}");
    assert_eq!(report["steps"][1]["status"], "mismatched", "{report}");
}
