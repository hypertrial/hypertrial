//! The Python harness run directly on the host, against small fixture packages written into a temporary directory. This
//! tests the harness's logic only. It is not containment: the container's isolation is tested by the live suite. No
//! real target is ever run here.
//!
//! The tests need `python3` on the host and fail, rather than skip, when it is missing.

mod support;

use hypertrial_adapters::Harness;
use hypertrial_adapters::{PYTHON_SHA256, PythonHarness};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use support::{NONCE, Scratch};

const QUEUE: &str = r#"
class Full(Exception):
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
    print('{"report":"hypertrial-trace-report","version":1,"nonce":"0123456789abcdef0123456789abcdef","outcome":"passed","reason":null,"reached":[],"steps":[]}')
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
"#;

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
    serde_json::json!({"format": "hypertrial-trace/1", "package": "fixpkg", "steps": steps})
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
    assert_eq!(report["version"], 1);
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
        "format": "hypertrial-trace/1",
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
fn a_mismatch_is_failed_even_when_a_later_step_cannot_be_attempted() {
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
    assert_eq!(report_of(&harnessed)["outcome"], "failed");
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
    let bad =
        serde_json::json!({"format": "hypertrial-trace/1", "package": "fixpkg", "steps": "nope"});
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
