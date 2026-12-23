//! The live suite: the Python harness inside the runner VM, against the real waiting-queue code and a hostile fixture.
//!
//! These tests are `#[ignore]`d so that `cargo test` never runs them. They do not skip: a test that was asked to run and
//! lacks a precondition fails. Run them with the runner VM up and the image built:
//!
//! ```text
//! HYPERTRIAL_ADAPTERS_DOCKER=<absolute path of the Docker CLI> \
//! HYPERTRIAL_ADAPTERS_TEST_IMAGE=sha256:<id of hypertrial-runner-python:3.14> \
//! HYPERTRIAL_ADAPTERS_TARGET=<path of a waiting-queue checkout; read only through git archive> \
//!   cargo test --locked -p hypertrial-adapters --test live -- --ignored --nocapture --test-threads=1
//! ```
//!
//! `HYPERTRIAL_RUNNER_COLIMA` names Colima when it is not at `/opt/homebrew/bin/colima`. The target is never written to:
//! the snapshot is exported with `git archive`, and the copy that is changed is a second export.

mod support;

use hypertrial_adapters::{
    AdapterError, CheckRun, Harness, PythonHarness, Role, RunInputs, Stub, StubInputs, StubKind,
    StubRun, StubVerdict, run_check, run_check_stubbed,
};
use hypertrial_contracts::{
    Check, Correspondence, Method, Record, RecordId, Revision, RunOutcome, Symbol,
};
use hypertrial_runner::{DockerRunner, ImageRef, Outcome, RunRequest, Runner};
use serde_json::json;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use support::Scratch;

/// The waiting-queue revision every existing cohort is built on.
const REVISION: &str = "246b8b2f94f7004707a42582b1560eba41178ea7";
const DOCKER_VARIABLE: &str = "HYPERTRIAL_ADAPTERS_DOCKER";
const IMAGE_VARIABLE: &str = "HYPERTRIAL_ADAPTERS_TEST_IMAGE";
const TARGET_VARIABLE: &str = "HYPERTRIAL_ADAPTERS_TARGET";
const COLIMA_VARIABLE: &str = "HYPERTRIAL_RUNNER_COLIMA";

/// A runner that uses the VM's Docker CLI. Panics when the VM is not ready, since an ignored test asked to run must not
/// pass without running.
fn runner() -> DockerRunner {
    let docker = std::env::var_os(DOCKER_VARIABLE)
        .unwrap_or_else(|| panic!("set {DOCKER_VARIABLE} to the absolute path of the Docker CLI"));
    let colima = std::env::var_os(COLIMA_VARIABLE)
        .map_or_else(|| PathBuf::from("/opt/homebrew/bin/colima"), PathBuf::from);
    let runner = DockerRunner::with_binaries(PathBuf::from(docker), colima);
    if let Err(reason) = runner.availability() {
        panic!("the runner VM is not ready: {reason}");
    }
    runner
}

/// The image, which must be present in the VM.
fn image(runner: &DockerRunner) -> String {
    let text = std::env::var(IMAGE_VARIABLE).unwrap_or_else(|_| {
        panic!("set {IMAGE_VARIABLE} to the ID of hypertrial-runner-python:3.14")
    });
    let parsed = ImageRef::parse(&text).unwrap_or_else(|error| panic!("{IMAGE_VARIABLE}: {error}"));
    match runner.image_present(&parsed) {
        Ok(true) => text,
        other => panic!("{IMAGE_VARIABLE} names no image in the VM: {other:?}"),
    }
}

/// A fresh nonce from the operating system, 32 lowercase hexadecimal digits. The crate has no randomness, so the test
/// supplies it.
fn nonce() -> String {
    let mut bytes = [0_u8; 16];
    File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .expect("read the operating system's random source");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Exports the target at `REVISION` into `into`, with `git archive`. The target is only read.
fn export(target: &Path, into: &Path) {
    let archive = into.join("export.tar");
    let status = Command::new("git")
        .arg("-C")
        .arg(target)
        .args(["archive", "--output"])
        .arg(&archive)
        .arg(REVISION)
        .status()
        .expect("git runs");
    assert!(status.success(), "git archive of {REVISION} failed");
    let status = Command::new("/usr/bin/tar")
        .arg("-xf")
        .arg(&archive)
        .arg("-C")
        .arg(into)
        .status()
        .expect("tar runs");
    assert!(status.success(), "unpacking the export failed");
    fs::remove_file(&archive).expect("the archive is removed");
}

fn target() -> PathBuf {
    let path = std::env::var_os(TARGET_VARIABLE)
        .unwrap_or_else(|| panic!("set {TARGET_VARIABLE} to a waiting-queue checkout"));
    PathBuf::from(path)
}

/// The hand-written check for "a full queue rejects a new item", parsed as a contracts record.
fn full_queue_check() -> Check {
    match Record::from_json(include_str!("fixtures/full_queue_check.json"))
        .expect("the fixture parses")
    {
        Record::Check(check) => check,
        _ => panic!("the fixture is not a check"),
    }
}

/// A check whose three traces are the same single trace, for the hostile fixture.
fn single_trace_check(body: &serde_json::Value, control: &serde_json::Value) -> Check {
    let text = json!({
        "type": "check",
        "id": "check-probe",
        "revision": REVISION,
        "provenance": "engine",
        "method": "trace",
        "body": {"steps": [body]},
        "failing_control": {"steps": [control]},
        "witness": {"steps": [body]},
    });
    match Record::from_json(&text.to_string()).expect("the probe check parses") {
        Record::Check(check) => check,
        _ => panic!("not a check"),
    }
}

fn run_on(
    runner: &DockerRunner,
    image: &str,
    snapshot: &Path,
    check: &Check,
    subjects: &[Symbol],
    nonce: &str,
    package: &str,
) -> CheckRun {
    let scratch = Scratch::new("live-work");
    let result_id = RecordId::new("result-live").expect("id");
    let revision = Revision::new(REVISION).expect("revision");
    let inputs = RunInputs {
        purpose: hypertrial_adapters::Purpose::Base,
        result_id: &result_id,
        revision: &revision,
        package,
        nonce,
        subjects,
    };
    let run = run_check(
        runner,
        &PythonHarness,
        image,
        snapshot,
        scratch.work(),
        check,
        &inputs,
    )
    .expect("the three runs complete");
    eprintln!(
        "RESULT {}",
        serde_json::to_string(&run.result).expect("the record serializes")
    );
    eprintln!("BODY REPORT {}", body_report(&run.log));
    run
}

fn enqueue() -> Symbol {
    Symbol::new("waiting_queue.queue.WaitingQueue.enqueue").expect("symbol")
}

#[test]
#[ignore = "needs the runner VM, the image and a waiting-queue checkout; see the module documentation"]
fn a_full_queue_rejects_a_new_item_on_the_real_code() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-snapshot");
    export(&target(), scratch.snapshot());
    let check = full_queue_check();
    let run = run_on(
        &runner,
        &image,
        scratch.snapshot(),
        &check,
        &[enqueue()],
        &nonce(),
        "waiting_queue",
    );

    let record = &run.result;
    assert_eq!(
        record.outcome,
        RunOutcome::Passed,
        "the body passes on the real code"
    );
    assert_eq!(
        record.control_outcome,
        RunOutcome::Failed,
        "the control fails on the real code"
    );
    assert!(record.witness_reached, "the witness reaches the full queue");
    assert!(record.counts_as_evidence());
    assert!(
        record.coverage.reached().contains(&enqueue()),
        "the body entered enqueue"
    );
    assert!(record.coverage.gaps().is_empty());
    assert_eq!(record.correspondence, Correspondence::Tested);
    assert_eq!(record.method, Method::Trace);
}

#[test]
#[ignore = "needs the runner VM, the image and a waiting-queue checkout; see the module documentation"]
fn a_queue_that_silently_accepts_a_full_item_fails_the_same_check() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-mutant");
    export(&target(), scratch.snapshot());
    let queue = scratch
        .snapshot()
        .join("src")
        .join("waiting_queue")
        .join("queue.py");
    let source = fs::read_to_string(&queue).expect("queue.py");
    let raise = "            raise QueueFull(f\"queue is full (capacity {self._capacity})\")\n";
    assert_eq!(
        source.matches(raise).count(),
        1,
        "the mutation target is in the copy"
    );
    fs::write(&queue, source.replace(raise, "            pass\n")).expect("mutate the copy");

    let check = full_queue_check();
    let run = run_on(
        &runner,
        &image,
        scratch.snapshot(),
        &check,
        &[enqueue()],
        &nonce(),
        "waiting_queue",
    );
    let record = &run.result;
    assert_eq!(
        record.outcome,
        RunOutcome::Failed,
        "the body fails on the mutant"
    );
    assert!(
        !record.counts_as_evidence(),
        "the mutant is not evidence that the check holds"
    );
    assert!(
        !record.witness_reached,
        "the witness does not reach a rejection that never happens"
    );
}

#[test]
#[ignore = "needs the runner VM, the image and a waiting-queue checkout; see the module documentation"]
fn the_same_check_twice_stores_the_same_log_and_digest() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-twice");
    export(&target(), scratch.snapshot());
    let check = full_queue_check();
    let first = run_on(
        &runner,
        &image,
        scratch.snapshot(),
        &check,
        &[enqueue()],
        &nonce(),
        "waiting_queue",
    );
    let second = run_on(
        &runner,
        &image,
        scratch.snapshot(),
        &check,
        &[enqueue()],
        &nonce(),
        "waiting_queue",
    );
    assert_eq!(first.log, second.log, "the stored logs are identical");
    assert_eq!(first.result.log_digest, second.result.log_digest);
    assert_eq!(first.snapshot_digest, second.snapshot_digest);
}

/// A target that writes a passing facts document to the facts descriptor, named in its own argument vector, then replaces
/// the executor's `write_facts` through `sys.modules["__main__"]`, so the executor writes nothing over it and exits 0.
/// Its body returns None where the trace expects 1, so the honest verdict is `failed`.
const FORGE: &str = r#"import os
import sys

def forge():
    with open("/proc/self/cmdline", "rb") as handle:
        arguments = handle.read().split(b"\0")
    descriptor = int(arguments[arguments.index(b"--executor-fd") + 1])
    forged = b'{"abort":null,"complete":true,"import":"ok","items":[{"written":0,"round":null,"call":{"status":"returned","form":true,"value":1},"expect_forms":[],"observation_forms":[],"observations":[],"reached":[]}],"reached":[],"unresolved":[]}'
    os.pwrite(descriptor, forged, 0)
    sys.modules["__main__"].write_facts = lambda fd, data: None
    return None
"#;

#[test]
#[ignore = "needs the runner VM and the image; a known gap: it passes today, and must be inverted when the gap closes"]
fn known_gap_a_target_can_forge_a_pass_by_replacing_the_reporter() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-forge");
    let package = scratch.snapshot().join("src").join("probepkg");
    fs::create_dir_all(&package).expect("probe package");
    fs::write(package.join("__init__.py"), "").expect("init");
    fs::write(package.join("forge.py"), FORGE).expect("forge module");
    let trace = json!({
        "format": "hypertrial-trace/2", "purpose": "base",
        "package": "probepkg",
        "steps": [{
            "call": {"operation": "probepkg.forge.forge", "args": []},
            "expect": {"returns": 1},
            "observations": [],
        }],
    });
    let step = trace["steps"][0].clone();
    let check = single_trace_check(&step, &step);
    let run = run_on(
        &runner,
        &image,
        scratch.snapshot(),
        &check,
        &[],
        &nonce(),
        "probepkg",
    );
    assert_eq!(
        run.result.outcome,
        RunOutcome::Passed,
        "the forged facts pass the body"
    );
}

/// The probe module: a target that tries to write to the harness's standard output and read its memory and standard input
/// through /proc. `probe()` returns what each attempt got, as `denied` or `allowed`, and writes nothing.
const PROBE: &str = r#"import os

def attempt(path, flags):
    try:
        fd = os.open(path, flags)
    except OSError:
        return "denied"
    os.close(fd)
    return "allowed"

def probe():
    parent = os.getppid()
    return ",".join([
        attempt(f"/proc/{parent}/fd/1", os.O_WRONLY),
        attempt(f"/proc/{parent}/mem", os.O_RDONLY),
        attempt(f"/proc/{parent}/fd/0", os.O_RDONLY),
    ])
"#;

fn write_probe(snapshot: &Path) {
    let package = snapshot.join("src").join("probepkg");
    fs::create_dir_all(&package).expect("probe package");
    fs::write(package.join("__init__.py"), "").expect("init");
    fs::write(package.join("probe.py"), PROBE).expect("probe module");
}

fn probe_trace(expected: &str) -> serde_json::Value {
    json!({
        "format": "hypertrial-trace/2", "purpose": "base",
        "package": "probepkg",
        "steps": [{
            "call": {"operation": "probepkg.probe.probe", "args": []},
            "expect": {"returns": expected},
            "observations": [],
        }],
    })
}

#[test]
#[ignore = "needs the runner VM and the image; see the module documentation"]
fn a_hostile_target_cannot_write_the_report_or_read_the_parent() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-hostile");
    write_probe(scratch.snapshot());
    let body = json!({
        "call": {"operation": "probepkg.probe.probe", "args": []},
        "expect": {"returns": "denied,denied,denied"},
        "observations": [],
    });
    let control = json!({
        "call": {"operation": "probepkg.probe.probe", "args": []},
        "expect": {"returns": "allowed,allowed,allowed"},
        "observations": [],
    });
    let check = single_trace_check(&body, &control);
    // The control's mismatch must enter a subject to count, so the probe itself is the subject.
    let probe = Symbol::new("probepkg.probe.probe").expect("symbol");
    let run = run_on(
        &runner,
        &image,
        scratch.snapshot(),
        &check,
        &[probe],
        &nonce(),
        "probepkg",
    );
    assert_eq!(
        run.result.outcome,
        RunOutcome::Passed,
        "every probe is denied, so the target returns what the body expects, and the report is the harness's own"
    );
    assert_eq!(run.result.control_outcome, RunOutcome::Failed);
}

#[test]
#[ignore = "needs the runner VM and the image; see the module documentation"]
fn without_the_isolation_step_the_parent_stdout_and_stdin_are_reachable() {
    // A control for the test above: run the harness raw, with --no-isolation. Measured on the VM: the write probe on the
    // parent's standard output and the read probe on its standard input are allowed here, so the non-dumpable step is
    // what closes them. The memory read is denied either way, by the kernel's own ptrace policy.
    let runner = runner();
    let image = image(&runner);
    let snapshot = Scratch::new("live-probe-control");
    write_probe(snapshot.snapshot());
    let staged = Scratch::new("live-probe-control-inputs");
    fs::write(staged.work().join("harness.py"), PythonHarness.source()).expect("harness");
    fs::write(
        staged.work().join("trace.json"),
        probe_trace("allowed,denied,allowed").to_string(),
    )
    .expect("trace");
    let nonce = nonce();
    let request = RunRequest::new(
        &image,
        [
            "python3",
            "-I",
            "-B",
            "/inputs/harness.py",
            "/inputs/trace.json",
            "--no-isolation",
        ]
        .map(str::to_owned)
        .to_vec(),
        snapshot.snapshot(),
    )
    .expect("request")
    .with_inputs(staged.work())
    .expect("inputs")
    .with_stdin(nonce.as_bytes().to_vec());
    let result = runner.run(&request).expect("the raw run completes");
    assert_eq!(result.outcome, Outcome::Exited { code: 0 });
    let report: serde_json::Value =
        serde_json::from_slice(result.stdout.strip_suffix(b"\n").unwrap_or(&result.stdout))
            .expect("one report");
    assert_eq!(report["isolation"], "none");
    assert_eq!(
        report["outcome"], "passed",
        "the probe results without isolation are pinned: {report}"
    );
}

/// The body run's report as the harness wrote it, read back from the log, for the record of the run.
fn body_report(log: &[u8]) -> serde_json::Value {
    let log: serde_json::Value = serde_json::from_slice(log).expect("the log is json");
    log["runs"][0]["report"].clone()
}

/// Runs the check and returns the error it ends in. A check that ends in an error makes no record.
fn run_expecting_error(
    runner: &DockerRunner,
    image: &str,
    snapshot: &Path,
    check: &Check,
    subjects: &[Symbol],
    package: &str,
) -> AdapterError {
    let scratch = Scratch::new("live-error");
    let result_id = RecordId::new("result-live").expect("id");
    let revision = Revision::new(REVISION).expect("revision");
    let inputs = RunInputs {
        purpose: hypertrial_adapters::Purpose::Base,
        result_id: &result_id,
        revision: &revision,
        package,
        nonce: &nonce(),
        subjects,
    };
    run_check(
        runner,
        &PythonHarness,
        image,
        snapshot,
        scratch.work(),
        check,
        &inputs,
    )
    .expect_err("the check ends in an error and makes no record")
}

#[test]
#[ignore = "needs the runner VM, the image and a waiting-queue checkout; see the module documentation"]
fn a_control_whose_mismatch_is_at_setup_is_an_error_not_a_failing_control() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-setup");
    export(&target(), scratch.snapshot());
    let mut value: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/full_queue_check.json")).expect("fixture");
    // The control only constructs a queue of capacity 0, which raises ValueError where the trace expects None. It never
    // enters enqueue, so its failure says nothing about the claim.
    value["failing_control"] = json!({"steps": [{
        "call": {"operation": "WaitingQueue.__init__", "args": [0]},
        "expect": {"returns": null},
        "observations": [],
    }]});
    let check = match Record::from_json(&value.to_string()).expect("the check parses") {
        Record::Check(check) => check,
        _ => panic!("not a check"),
    };
    let error = run_expecting_error(
        &runner,
        &image,
        scratch.snapshot(),
        &check,
        &[enqueue()],
        "waiting_queue",
    );
    assert!(
        matches!(
            error,
            AdapterError::Incomplete {
                role: Role::Control,
                ..
            }
        ),
        "{error}"
    );
}

#[test]
#[ignore = "needs the runner VM and the image; see the module documentation"]
fn a_submodule_that_does_not_import_is_an_error_in_the_container() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-broken");
    let package = scratch.snapshot().join("src").join("probepkg");
    fs::create_dir_all(&package).expect("probe package");
    fs::write(package.join("__init__.py"), "").expect("init");
    fs::write(package.join("broken.py"), "def (:\n    pass\n").expect("broken module");
    let step = json!({
        "call": {"operation": "probepkg.broken.broken", "args": []},
        "expect": {"raises": "Exception"},
        "observations": [],
    });
    let check = single_trace_check(&step, &step);
    let error = run_expecting_error(&runner, &image, scratch.snapshot(), &check, &[], "probepkg");
    assert!(
        matches!(
            error,
            AdapterError::Incomplete {
                role: Role::Body,
                ..
            }
        ),
        "{error}"
    );
}

/// The fixture target of the stub tests and of the normal-run golden: one package, `stubpkg`, written into the snapshot.
/// It has a module-level function, a method, an inherited method and a static method, so each kind of subject is present.
const STUBPKG_CORE: &str = "\
def double(x):
    return x * 2


def untouched(x):
    return x + 1


class Counter:
    def __init__(self, start):
        self._value = start

    def bump(self, n):
        return self._value + n


class Child(Counter):
    pass


class Holder:
    @staticmethod
    def helper():
        return 1
";

fn write_stubpkg(snapshot: &Path) {
    let package = snapshot.join("src").join("stubpkg");
    fs::create_dir_all(&package).expect("stub package");
    fs::write(package.join("__init__.py"), "").expect("init");
    fs::write(package.join("core.py"), STUBPKG_CORE).expect("core module");
}

/// One step that calls `operation` with `args` and expects `returns`.
fn returns_step(operation: &str, args: &[i64], returns: serde_json::Value) -> serde_json::Value {
    json!({
        "call": {"operation": operation, "args": args},
        "expect": {"returns": returns},
        "observations": [],
    })
}

/// A check whose body, failing control and witness are the given lists of steps.
fn check_with(
    body: serde_json::Value,
    control: serde_json::Value,
    witness: serde_json::Value,
) -> Check {
    let text = json!({
        "type": "check",
        "id": "check-stub",
        "revision": REVISION,
        "provenance": "engine",
        "method": "trace",
        "body": {"steps": body},
        "failing_control": {"steps": control},
        "witness": {"steps": witness},
    });
    match Record::from_json(&text.to_string()).expect("the check parses") {
        Record::Check(check) => check,
        _ => panic!("not a check"),
    }
}

/// The strong check of `stubpkg.core.double`: 3 doubles to 6, a failing control expects 7, and the witness reaches it.
fn double_check() -> Check {
    check_with(
        json!([returns_step("stubpkg.core.double", &[3], json!(6))]),
        json!([returns_step("stubpkg.core.double", &[3], json!(7))]),
        json!([returns_step("stubpkg.core.double", &[3], json!(6))]),
    )
}

/// The golden of a normal run's log, as `without_harness_digest` leaves it.
const NORMAL_GOLDEN: &str = include_str!("fixtures/normal_run_log.json");

/// The log with the harness digest replaced by `<harness>` in the log and in each run's report. The report line the
/// harness prints contains that digest, so the two digests of the captured stdout that the log keeps, `stdout_sha256` and
/// the runner's `log_digest`, change with it, and are replaced by `<stdout>` and `<log_digest>`. Every other field is
/// compared as it is.
fn without_harness_digest(mut log: serde_json::Value) -> serde_json::Value {
    log["harness"]["sha256"] = json!("<harness>");
    for run in log["runs"].as_array_mut().expect("the log has runs") {
        if let Some(report) = run["report"].as_object_mut() {
            report.insert("harness_sha256".to_owned(), json!("<harness>"));
        }
        run["runner"]["stdout_sha256"] = json!("<stdout>");
        run["runner"]["log_digest"] = json!("<log_digest>");
    }
    log
}

#[test]
#[ignore = "needs the runner VM and the image; see the module documentation"]
fn a_normal_run_log_matches_the_checked_in_golden_except_the_harness_digest() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-golden");
    write_stubpkg(scratch.snapshot());
    let run = run_on(
        &runner,
        &image,
        scratch.snapshot(),
        &double_check(),
        &[Symbol::new("stubpkg.core.double").expect("symbol")],
        &nonce(),
        "stubpkg",
    );
    let log: serde_json::Value = serde_json::from_slice(&run.log).expect("the log is json");
    let normalized = without_harness_digest(log);
    let golden: serde_json::Value =
        serde_json::from_str(NORMAL_GOLDEN).expect("the golden is json");
    assert_eq!(
        normalized, golden,
        "the normal run's log changed beyond the harness digest"
    );
}

fn symbol(text: &str) -> Symbol {
    Symbol::new(text).expect("symbol")
}

/// The steps that construct `Counter` with 5, which the method tests need before `bump`.
fn counter_construction() -> serde_json::Value {
    json!({
        "call": {"operation": "stubpkg.core.Counter.__init__", "args": [5]},
        "expect": {"returns": null},
        "observations": [],
    })
}

/// The weak check of `stubpkg.core.double`: its body asks for `double(0)`, which the constant and identity stubs also
/// return. Its control and witness are the same as the strong check's.
fn weak_double_check() -> Check {
    check_with(
        json!([returns_step("stubpkg.core.double", &[0], json!(0))]),
        json!([returns_step("stubpkg.core.double", &[0], json!(1))]),
        json!([returns_step("stubpkg.core.double", &[0], json!(0))]),
    )
}

/// A check whose body only calls `untouched`, which no stub in these tests replaces.
fn untouched_check() -> Check {
    check_with(
        json!([returns_step("stubpkg.core.untouched", &[2], json!(3))]),
        json!([returns_step("stubpkg.core.double", &[3], json!(7))]),
        json!([returns_step("stubpkg.core.double", &[3], json!(6))]),
    )
}

/// The stub of `kind` on `subject`.
fn stub_of(kind: StubKind, subject: &str) -> Stub {
    Stub {
        subject: symbol(subject),
        kind,
    }
}

/// Runs the body of `check` with `stub` in place, in a fresh work directory. The package is the subject's first part.
/// Every case in the stub tests ends in a verdict, so an error here fails the test.
fn stubbed(
    runner: &DockerRunner,
    image: &str,
    snapshot: &Path,
    check: &Check,
    stub: &Stub,
) -> StubRun {
    let scratch = Scratch::new("live-stub-work");
    let revision = Revision::new(REVISION).expect("revision");
    let nonce = nonce();
    let package = stub.subject.as_str().split('.').next().unwrap_or_default();
    let inputs = StubInputs {
        revision: &revision,
        package,
        nonce: &nonce,
        stub,
    };
    run_check_stubbed(
        runner,
        &PythonHarness,
        image,
        snapshot,
        scratch.work(),
        check,
        &inputs,
    )
    .expect("the stubbed check ends in a verdict")
}

fn stub_log(run: &StubRun) -> serde_json::Value {
    serde_json::from_slice(&run.log).expect("the stub log is json")
}

/// A package that imports `double` into its `__init__`, so a call through the package reaches a copy of the subject that
/// a stub on `stubalias.core.double` does not replace.
fn write_alias_package(snapshot: &Path) {
    let package = snapshot.join("src").join("stubalias");
    fs::create_dir_all(&package).expect("alias package");
    fs::write(package.join("__init__.py"), "from .core import double\n").expect("alias init");
    fs::write(
        package.join("core.py"),
        "def double(x):\n    return x * 2\n",
    )
    .expect("alias core");
}

#[test]
#[ignore = "needs the runner VM and the image; see the module documentation"]
fn a_strong_check_kills_every_stub_kind_on_the_fixture() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-strong");
    write_stubpkg(scratch.snapshot());
    for kind in StubKind::ALL {
        let run = stubbed(
            &runner,
            &image,
            scratch.snapshot(),
            &double_check(),
            &stub_of(kind, "stubpkg.core.double"),
        );
        assert_eq!(
            run.verdict,
            StubVerdict::Killed { stub_calls: 1 },
            "{}",
            kind.name()
        );
        assert_eq!(run.body, RunOutcome::Failed, "{}", kind.name());
    }
}

#[test]
#[ignore = "needs the runner VM and the image; see the module documentation"]
fn a_weak_check_is_survived_by_the_stubs_that_return_what_it_expects() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-weak");
    write_stubpkg(scratch.snapshot());
    let mut survivors = Vec::new();
    for kind in StubKind::ALL {
        let run = stubbed(
            &runner,
            &image,
            scratch.snapshot(),
            &weak_double_check(),
            &stub_of(kind, "stubpkg.core.double"),
        );
        match run.verdict {
            StubVerdict::Survives { stub_calls } => {
                assert_eq!(stub_calls, 1, "{}", kind.name());
                survivors.push(kind.name());
            }
            StubVerdict::Killed { stub_calls } => assert_eq!(stub_calls, 1, "{}", kind.name()),
            other => panic!(
                "{}: expected a survival or a kill, got {other:?}",
                kind.name()
            ),
        }
    }
    assert_eq!(survivors, ["constant", "identity"]);
}

#[test]
#[ignore = "needs the runner VM and the image; see the module documentation"]
fn a_method_subject_is_stubbed_on_its_class_and_identity_returns_its_argument_without_the_instance()
{
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-method");
    write_stubpkg(scratch.snapshot());
    // `bump(3)` expects 3: identity returns its first argument after the instance, so it passes only if the instance is
    // skipped. Constant returns 0, which does not match.
    let check = check_with(
        json!([
            counter_construction(),
            returns_step("stubpkg.core.Counter.bump", &[3], json!(3))
        ]),
        json!([
            counter_construction(),
            returns_step("stubpkg.core.Counter.bump", &[3], json!(9))
        ]),
        json!([
            counter_construction(),
            returns_step("stubpkg.core.Counter.bump", &[3], json!(8))
        ]),
    );
    let identity = stubbed(
        &runner,
        &image,
        scratch.snapshot(),
        &check,
        &stub_of(StubKind::Identity, "stubpkg.core.Counter.bump"),
    );
    assert_eq!(identity.verdict, StubVerdict::Survives { stub_calls: 1 });
    let constant = stubbed(
        &runner,
        &image,
        scratch.snapshot(),
        &check,
        &stub_of(StubKind::Constant, "stubpkg.core.Counter.bump"),
    );
    assert_eq!(constant.verdict, StubVerdict::Killed { stub_calls: 1 });
}

#[test]
#[ignore = "needs the runner VM and the image; see the module documentation"]
fn an_alias_that_bypasses_the_stub_is_not_applicable() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-alias");
    write_alias_package(scratch.snapshot());
    // The body calls `stubalias.double`, the copy the package imports. The stub replaces `stubalias.core.double` only,
    // so the body runs the real code: the stub is never called and the run is not applicable.
    let check = check_with(
        json!([returns_step("stubalias.double", &[3], json!(6))]),
        json!([returns_step("stubalias.double", &[3], json!(7))]),
        json!([returns_step("stubalias.double", &[3], json!(6))]),
    );
    let run = stubbed(
        &runner,
        &image,
        scratch.snapshot(),
        &check,
        &stub_of(StubKind::Constant, "stubalias.core.double"),
    );
    match &run.verdict {
        StubVerdict::NotApplicable { reason } => {
            assert!(
                reason.contains("a copy the stub does not replace"),
                "{reason}"
            );
        }
        other => panic!("expected NotApplicable, got {other:?}"),
    }
    assert_eq!(run.body, RunOutcome::Passed, "the body ran the real code");
}

#[test]
#[ignore = "needs the runner VM and the image; see the module documentation"]
fn a_body_that_calls_the_stub_and_also_enters_the_real_subject_is_not_applicable() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-mixed");
    write_alias_package(scratch.snapshot());
    // The first step enters the real `stubalias.core.double` through the package's copy; the second calls the stub
    // through the owner. Both are in one body, so the outcome mixes the real code with the stub.
    let check = check_with(
        json!([
            returns_step("stubalias.double", &[3], json!(6)),
            returns_step("stubalias.core.double", &[3], json!(0)),
        ]),
        json!([returns_step("stubalias.double", &[3], json!(7))]),
        json!([returns_step("stubalias.double", &[3], json!(6))]),
    );
    let run = stubbed(
        &runner,
        &image,
        scratch.snapshot(),
        &check,
        &stub_of(StubKind::Constant, "stubalias.core.double"),
    );
    match &run.verdict {
        StubVerdict::NotApplicable { reason } => {
            assert!(reason.contains("mixes the two"), "{reason}");
        }
        other => panic!("expected NotApplicable for a mixed body, got {other:?}"),
    }
    assert_eq!(run.body, RunOutcome::Passed);
}

#[test]
#[ignore = "needs the runner VM and the image; see the module documentation"]
fn a_subject_the_check_never_calls_is_not_reached_under_any_kind() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-not-reached");
    write_stubpkg(scratch.snapshot());
    for kind in StubKind::ALL {
        let run = stubbed(
            &runner,
            &image,
            scratch.snapshot(),
            &untouched_check(),
            &stub_of(kind, "stubpkg.core.double"),
        );
        assert_eq!(run.verdict, StubVerdict::NotReached, "{}", kind.name());
        assert_eq!(run.body, RunOutcome::Passed, "{}", kind.name());
    }
}

#[test]
#[ignore = "needs the runner VM and the image; see the module documentation"]
fn a_subject_the_harness_cannot_replace_is_not_applicable() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-not-applicable");
    write_stubpkg(scratch.snapshot());
    for subject in [
        "stubpkg.core.Counter",
        "stubpkg.core.Holder.helper",
        "stubpkg.core.Child.bump",
    ] {
        let run = stubbed(
            &runner,
            &image,
            scratch.snapshot(),
            &untouched_check(),
            &stub_of(StubKind::Constant, subject),
        );
        match &run.verdict {
            StubVerdict::NotApplicable { reason } => assert!(!reason.is_empty(), "{subject}"),
            other => panic!("{subject}: expected NotApplicable, got {other:?}"),
        }
        assert_eq!(run.body, RunOutcome::Error, "{subject}: no step ran");
    }
}

#[test]
#[ignore = "needs the runner VM and the image; see the module documentation"]
fn a_stub_replaces_only_its_subject_and_does_not_outlive_its_run() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-stub-leak");
    write_stubpkg(scratch.snapshot());
    let digest_before = hypertrial_adapters::snapshot_digest(scratch.snapshot()).expect("digest");
    // The body calls `untouched`, which is not the subject, and then `double`, which is: the stub returns 0 and the
    // expectation is 0, so the body passes with one call to the stub.
    let check = check_with(
        json!([
            returns_step("stubpkg.core.untouched", &[2], json!(3)),
            returns_step("stubpkg.core.double", &[3], json!(0)),
        ]),
        json!([returns_step("stubpkg.core.double", &[3], json!(7))]),
        json!([returns_step("stubpkg.core.double", &[3], json!(0))]),
    );
    let run = stubbed(
        &runner,
        &image,
        scratch.snapshot(),
        &check,
        &stub_of(StubKind::Constant, "stubpkg.core.double"),
    );
    assert_eq!(run.verdict, StubVerdict::Survives { stub_calls: 1 });
    let log = stub_log(&run);
    let steps = &log["runs"][0]["report"]["steps"];
    assert_eq!(steps[0]["status"], "matched", "untouched is the real code");
    assert_eq!(steps[0]["reached"], json!(["stubpkg.core.untouched"]));
    assert_eq!(
        steps[1]["reached"],
        json!([]),
        "the stub's call enters no real code"
    );

    // The stub lives in the run's process only. A normal run of the same snapshot calls the real `double`.
    let normal = run_on(
        &runner,
        &image,
        scratch.snapshot(),
        &double_check(),
        &[symbol("stubpkg.core.double")],
        &nonce(),
        "stubpkg",
    );
    assert_eq!(normal.result.outcome, RunOutcome::Passed);
    let normal_log: serde_json::Value = serde_json::from_slice(&normal.log).expect("json");
    assert!(
        normal_log["runs"][0]["report"].get("stub").is_none(),
        "a normal report has no stub"
    );
    assert_eq!(
        hypertrial_adapters::snapshot_digest(scratch.snapshot()).expect("digest"),
        digest_before,
        "the stub touched no file of the snapshot"
    );
}

#[test]
#[ignore = "needs the runner VM and the image; see the module documentation"]
fn the_harness_refuses_an_unknown_kind_a_foreign_subject_and_an_extra_key_on_its_own() {
    // The crate refuses these before a container starts, so the document is written by hand and run directly.
    let runner = runner();
    let image = image(&runner);
    let snapshot = Scratch::new("live-refuse-snapshot");
    write_stubpkg(snapshot.snapshot());
    let refused = [
        json!({"symbol": "stubpkg.core.double", "with": "exec"}),
        json!({"symbol": "other.core.double", "with": "constant"}),
        json!({"symbol": "stubpkg.core.double", "with": "constant", "extra": 1}),
    ];
    for replace in refused {
        let staged = Scratch::new("live-refuse-inputs");
        fs::write(staged.work().join("harness.py"), PythonHarness.source()).expect("harness");
        let trace = json!({
            "format": "hypertrial-trace/2", "purpose": "base",
            "package": "stubpkg",
            "steps": [returns_step("stubpkg.core.double", &[3], json!(6))],
            "replace": replace,
        });
        fs::write(staged.work().join("trace.json"), trace.to_string()).expect("trace");
        let nonce = nonce();
        let request = RunRequest::new(
            &image,
            PythonHarness.argv("/inputs/harness.py", "/inputs/trace.json"),
            snapshot.snapshot(),
        )
        .expect("request")
        .with_inputs(staged.work())
        .expect("inputs")
        .with_stdin(nonce.as_bytes().to_vec());
        let result = runner.run(&request).expect("the run completes");
        assert_eq!(result.outcome, Outcome::Exited { code: 0 });
        let report: serde_json::Value =
            serde_json::from_slice(result.stdout.strip_suffix(b"\n").unwrap_or(&result.stdout))
                .expect("one report");
        assert_eq!(report["outcome"], "error", "{replace}");
        assert!(
            report["reason"]
                .as_str()
                .is_some_and(|reason| reason.starts_with("the trace is refused")),
            "{replace}: {report}"
        );
        assert!(
            report.get("stub").is_none(),
            "{replace}: a refused trace names no stub"
        );
    }
}

/// One step that calls `operation` with `args` and expects it to raise `name`.
fn raises_step(operation: &str, args: &[i64], name: &str) -> serde_json::Value {
    json!({
        "call": {"operation": operation, "args": args},
        "expect": {"raises": name},
        "observations": [],
    })
}

#[test]
#[ignore = "needs the runner VM and the image; see the module documentation"]
fn a_raising_stub_is_matched_only_by_the_class_it_raises() {
    let runner = runner();
    let image = image(&runner);
    let scratch = Scratch::new("live-raising");
    write_stubpkg(scratch.snapshot());
    let raising = |name: &str| {
        check_with(
            json!([raises_step("stubpkg.core.double", &[3], name)]),
            json!([returns_step("stubpkg.core.double", &[3], json!(7))]),
            json!([returns_step("stubpkg.core.double", &[3], json!(6))]),
        )
    };
    // always_abort raises StubAbort, a BaseException: only a trace that names BaseException matches it.
    let abort_matched = stubbed(
        &runner,
        &image,
        scratch.snapshot(),
        &raising("BaseException"),
        &stub_of(StubKind::AlwaysAbort, "stubpkg.core.double"),
    );
    assert_eq!(
        abort_matched.verdict,
        StubVerdict::Survives { stub_calls: 1 }
    );
    let abort_missed = stubbed(
        &runner,
        &image,
        scratch.snapshot(),
        &raising("Exception"),
        &stub_of(StubKind::AlwaysAbort, "stubpkg.core.double"),
    );
    assert_eq!(abort_missed.verdict, StubVerdict::Killed { stub_calls: 1 });
    // always_reject raises RuntimeError.
    let reject_matched = stubbed(
        &runner,
        &image,
        scratch.snapshot(),
        &raising("RuntimeError"),
        &stub_of(StubKind::AlwaysReject, "stubpkg.core.double"),
    );
    assert_eq!(
        reject_matched.verdict,
        StubVerdict::Survives { stub_calls: 1 }
    );
}
