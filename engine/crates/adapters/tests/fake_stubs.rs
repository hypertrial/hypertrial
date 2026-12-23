//! `run_check_stubbed` against the runner's fake: what is staged, what is refused before any container starts, how each
//! scripted report maps to a stubbed verdict, and which odd or forged echoes of a stub are refused. A stubbed run makes
//! exactly one run, of the body. No container runs. The harness itself runs only in the host suite and the live suite.

mod support;

use hypertrial_adapters::{
    AdapterError, PYTHON_SHA256, PythonHarness, Role, RunInputs, STUB_LOG_FORMAT, Stub, StubInputs,
    StubKind, StubRun, StubVerdict, run_check, run_check_stubbed,
};
use hypertrial_contracts::{Check, Digest, Record, RecordId, Revision, RunOutcome, Symbol};
use hypertrial_runner::{
    FakeRunner, ImageRef, Outcome, RunError, RunRequest, RunResult, Runner, Unavailable,
};
use serde_json::{Value, json};
use std::fs;
use support::{IMAGE, NONCE, Scratch, result};

const PACKAGE: &str = "waiting_queue";
const SUBJECT: &str = "waiting_queue.queue.WaitingQueue.enqueue";
const OTHER_NONCE: &str = "fedcba9876543210fedcba9876543210";

fn check() -> Check {
    match Record::from_json(include_str!("fixtures/full_queue_check.json"))
        .expect("the fixture parses")
    {
        Record::Check(check) => check,
        _ => panic!("the fixture is not a check"),
    }
}

fn revision() -> Revision {
    Revision::new("246b8b2f94f7004707a42582b1560eba41178ea7").expect("revision")
}

fn stub(kind: StubKind) -> Stub {
    Stub {
        subject: Symbol::new(SUBJECT).expect("symbol"),
        kind,
    }
}

/// A runner with the image present. Results are queued in run order, and a stubbed run makes only the body's.
fn runner(results: Vec<Result<RunResult, RunError>>) -> FakeRunner {
    let fake = FakeRunner::new().with_image(ImageRef::parse(IMAGE).expect("image"));
    for result in results {
        fake.push_result(result);
    }
    fake
}

fn run_stubbed(
    fake: &FakeRunner,
    stub: &Stub,
    nonce: &str,
    scratch: &Scratch,
) -> Result<StubRun, AdapterError> {
    let revision = revision();
    let inputs = StubInputs {
        revision: &revision,
        package: PACKAGE,
        nonce,
        stub,
    };
    run_check_stubbed(
        fake,
        &PythonHarness,
        IMAGE,
        scratch.snapshot(),
        scratch.work(),
        &check(),
        &inputs,
    )
}

/// The echo a stubbed report carries: its kind, subject, status and the number of calls the stub received.
fn echo(kind: &str, subject: &str, status: &str, calls: u64) -> Value {
    json!({"kind": kind, "subject": subject, "status": status, "calls": calls})
}

/// The echo of the constant stub this file's tests use, applied and called `calls` times.
fn applied(calls: u64) -> Value {
    echo("constant", SUBJECT, "applied", calls)
}

/// One run's result: a report in the harness's shape, with `nonce`, the given outcome, reason, reached symbols, steps and
/// an optional stub echo.
fn reply(
    nonce: &str,
    outcome: &str,
    reason: Option<&str>,
    reached: &[&str],
    steps: &[(&str, &[&str])],
    echo: Option<Value>,
) -> Result<RunResult, RunError> {
    let entered: serde_json::Map<String, Value> = reached
        .iter()
        .map(|symbol| {
            let position = steps
                .iter()
                .position(|(_, names)| names.contains(symbol))
                .unwrap_or(0);
            ((*symbol).to_owned(), json!(position))
        })
        .collect();
    let steps: Vec<Value> = steps
        .iter()
        .enumerate()
        .map(|(index, (status, names))| {
            let mismatched = *status == "mismatched";
            json!({
                "index": index,
                "rounds": 1,
                "round": null,
                "status": status,
                "call": {"status": "returned", "value": null},
                "observations": [],
                "reached": names,
                "mismatch_reached": if mismatched { *names } else { &[] as &[&str] },
                "last_mismatch": if mismatched { json!(index) } else { Value::Null },
            })
        })
        .collect();
    let mut document = json!({
        "report": "hypertrial-trace-report",
        "version": 2,
        "nonce": nonce,
        "harness_sha256": PYTHON_SHA256,
        "isolation": "non-dumpable",
        "outcome": outcome,
        "reason": reason,
        "reached": reached,
        "entered": entered,
        "steps": steps,
        "target": null,
        "interpreter": "3.14.5",
    });
    if let Some(echo) = echo {
        document["stub"] = echo;
    }
    Ok(result(Outcome::Exited { code: 0 }, format!("{document}\n")))
}

/// A body that passed, called the stub `calls` times, and never entered the real subject.
fn passed_body(nonce: &str, calls: u64) -> Result<RunResult, RunError> {
    reply(
        nonce,
        "passed",
        None,
        &[],
        &[("matched", &[])],
        Some(applied(calls)),
    )
}

/// A body that failed, called the stub `calls` times, and never entered the real subject.
fn failed_body(nonce: &str, calls: u64) -> Result<RunResult, RunError> {
    reply(
        nonce,
        "failed",
        None,
        &[],
        &[("mismatched", &[])],
        Some(applied(calls)),
    )
}

/// A body that passed without entering the subject and without a call to the stub.
fn passed_unreached(nonce: &str) -> Result<RunResult, RunError> {
    reply(
        nonce,
        "passed",
        None,
        &[],
        &[("matched", &[])],
        Some(applied(0)),
    )
}

/// A body that failed before it entered the subject, and without a call to the stub.
fn failed_unreached(nonce: &str) -> Result<RunResult, RunError> {
    reply(
        nonce,
        "failed",
        None,
        &[],
        &[("mismatched", &[])],
        Some(applied(0)),
    )
}

/// A body that passed and entered the real subject without a call to the stub: a copy of it was called.
fn passed_through_a_copy(nonce: &str) -> Result<RunResult, RunError> {
    reply(
        nonce,
        "passed",
        None,
        &[SUBJECT],
        &[("matched", &[SUBJECT])],
        Some(applied(0)),
    )
}

/// The reason of an `Incomplete` error, with its role. Panics on any other error.
fn incomplete(error: AdapterError) -> (Role, String) {
    match error {
        AdapterError::Incomplete { role, reason } => (role, reason),
        other => panic!("expected an Incomplete error, got {other}"),
    }
}

fn log_of(run: &StubRun) -> Value {
    serde_json::from_slice(&run.log).expect("the stub log is json")
}

#[test]
fn the_five_kinds_are_named_and_no_other_name_is_accepted() {
    let names: Vec<&str> = StubKind::ALL.iter().map(|kind| kind.name()).collect();
    assert_eq!(
        names,
        [
            "empty",
            "constant",
            "identity",
            "always_reject",
            "always_abort"
        ]
    );
    for kind in StubKind::ALL {
        assert_eq!(
            StubKind::from_name(kind.name()).expect("a known name"),
            kind
        );
    }
    for name in ["Empty", "always-reject", "", "stub", "identity "] {
        assert!(
            matches!(
                StubKind::from_name(name),
                Err(AdapterError::InvalidInput {
                    what: "stub kind",
                    ..
                })
            ),
            "{name:?} is not a kind"
        );
    }
}

#[test]
fn a_subject_outside_the_package_is_refused_before_any_container_starts() {
    let scratch = Scratch::new("stub-outside");
    let fake = runner(vec![]);
    let foreign = Stub {
        subject: Symbol::new("other.queue.WaitingQueue.enqueue").expect("symbol"),
        kind: StubKind::Empty,
    };
    let error = run_stubbed(&fake, &foreign, NONCE, &scratch).expect_err("refused");
    assert!(
        matches!(
            error,
            AdapterError::InvalidInput {
                what: "stub subject",
                ..
            }
        ),
        "{error}"
    );
    assert!(fake.requests().is_empty(), "no container was asked for");
}

#[test]
fn a_nonce_that_breaks_its_rule_is_refused_before_any_container_starts() {
    let scratch = Scratch::new("stub-nonce");
    let fake = runner(vec![]);
    for nonce in ["abc", &"A".repeat(32), &"0".repeat(129)] {
        let error =
            run_stubbed(&fake, &stub(StubKind::Empty), nonce, &scratch).expect_err("refused");
        assert!(
            matches!(error, AdapterError::InvalidInput { .. }),
            "{error}"
        );
    }
    assert!(fake.requests().is_empty(), "no container was asked for");
}

#[test]
fn a_stubbed_run_stages_only_the_body_with_its_stub_and_a_normal_run_stages_none() {
    let scratch = Scratch::new("stub-staged");
    let fake = runner(vec![passed_body(NONCE, 1)]);
    run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
    assert_eq!(
        fake.requests().len(),
        1,
        "a stubbed run makes one run, of the body"
    );
    assert!(
        !scratch.work().join("control").exists() && !scratch.work().join("witness").exists(),
        "the control and the witness are not staged"
    );
    let staged: Value = serde_json::from_slice(
        &fs::read(scratch.work().join("body").join("trace.json")).expect("the trace is staged"),
    )
    .expect("json");
    assert_eq!(
        staged["replace"],
        json!({"symbol": SUBJECT, "with": "constant"}),
        "the body trace names the stub"
    );
    assert_eq!(staged["package"], PACKAGE);
    let harness = fs::read(scratch.work().join("body").join("harness.py")).expect("harness");
    assert_eq!(Digest::of_bytes(&harness).to_string(), PYTHON_SHA256);

    let normal_scratch = Scratch::new("normal-staged");
    let normal = runner(vec![passed_body(NONCE, 0)]);
    let result_id = RecordId::new("result-1").expect("id");
    let revision = revision();
    let inputs = RunInputs {
        purpose: hypertrial_adapters::Purpose::Base,
        result_id: &result_id,
        revision: &revision,
        package: PACKAGE,
        nonce: NONCE,
        subjects: &[Symbol::new(SUBJECT).expect("symbol")],
    };
    let _ = run_check(
        &normal,
        &PythonHarness,
        IMAGE,
        normal_scratch.snapshot(),
        normal_scratch.work(),
        &check(),
        &inputs,
    );
    let normal_body: Value = serde_json::from_slice(
        &fs::read(normal_scratch.work().join("body").join("trace.json")).expect("staged"),
    )
    .expect("json");
    assert!(
        normal_body.get("replace").is_none(),
        "a normal trace names no stub"
    );
}

#[test]
fn a_passing_body_that_called_the_stub_survives_with_its_call_count() {
    let scratch = Scratch::new("stub-survives");
    let fake = runner(vec![passed_body(NONCE, 3)]);
    let run = run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
    assert_eq!(run.verdict, StubVerdict::Survives { stub_calls: 3 });
    assert_eq!(run.verdict.name(), "survives");
    assert_eq!(run.body, RunOutcome::Passed);
}

#[test]
fn a_failing_body_that_called_the_stub_is_killed() {
    let scratch = Scratch::new("stub-killed");
    let fake = runner(vec![failed_body(NONCE, 1)]);
    let run = run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
    assert_eq!(run.verdict, StubVerdict::Killed { stub_calls: 1 });
    assert_eq!(run.verdict.name(), "killed");
    assert_eq!(run.body, RunOutcome::Failed);
}

#[test]
fn a_failing_body_that_never_called_the_stub_is_not_reached_and_not_a_kill() {
    let scratch = Scratch::new("stub-failing-unreached");
    let fake = runner(vec![failed_unreached(NONCE)]);
    let run = run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
    assert_eq!(run.verdict, StubVerdict::NotReached);
    assert_eq!(run.body, RunOutcome::Failed);
    assert_eq!(fake.requests().len(), 1);
}

#[test]
fn a_passing_body_that_never_called_the_stub_is_not_reached() {
    let scratch = Scratch::new("stub-passing-unreached");
    let fake = runner(vec![passed_unreached(NONCE)]);
    let run = run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
    assert_eq!(run.verdict, StubVerdict::NotReached);
    assert_eq!(run.verdict.name(), "not_reached");
}

#[test]
fn a_body_that_enters_the_real_subject_without_a_stub_call_is_not_applicable() {
    for (label, result) in [
        ("passed", passed_through_a_copy(NONCE)),
        (
            "failed",
            reply(
                NONCE,
                "failed",
                None,
                &[SUBJECT],
                &[("mismatched", &[SUBJECT])],
                Some(applied(0)),
            ),
        ),
    ] {
        let scratch = Scratch::new("stub-alias");
        let fake = runner(vec![result]);
        let run = run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
        match &run.verdict {
            StubVerdict::NotApplicable { reason } => assert!(
                reason.contains("a copy the stub does not replace") && reason.contains(SUBJECT),
                "{label}: {reason}"
            ),
            other => panic!("{label}: expected NotApplicable, got {other:?}"),
        }
        assert_eq!(fake.requests().len(), 1, "{label}: only the body runs");
    }
}

#[test]
fn a_stub_the_harness_cannot_apply_is_not_applicable_with_the_harness_reason() {
    let scratch = Scratch::new("stub-not-applicable");
    let fake = runner(vec![reply(
        NONCE,
        "error",
        Some(
            "the stub is not applicable: waiting_queue.queue.WaitingQueue is a class, and a class cannot be stubbed",
        ),
        &[],
        &[],
        Some(echo("constant", SUBJECT, "not_applicable", 0)),
    )]);
    let run = run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
    match &run.verdict {
        StubVerdict::NotApplicable { reason } => {
            assert!(reason.contains("a class cannot be stubbed"), "{reason}");
        }
        other => panic!("expected NotApplicable, got {other:?}"),
    }
    assert_eq!(run.body, RunOutcome::Error);
    assert_eq!(fake.requests().len(), 1, "no further run");
}

#[test]
fn an_error_in_the_body_is_an_error_of_the_check_not_a_verdict() {
    let scratch = Scratch::new("stub-body-error");
    let fake = runner(vec![reply(
        NONCE,
        "error",
        Some("step 0 could not be judged"),
        &[],
        &[],
        Some(applied(0)),
    )]);
    let (role, reason) = incomplete(
        run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch)
            .expect_err("no verdict for a body error"),
    );
    assert_eq!(role, Role::Body);
    assert!(reason.contains("could not be judged"), "{reason}");
}

#[test]
fn a_runner_that_cannot_say_what_happened_makes_no_stubbed_verdict() {
    let scratch = Scratch::new("stub-undetermined");
    let fake = runner(vec![Err(RunError::Undetermined {
        detail: "the container's state is unknown".to_owned(),
    })]);
    let error =
        run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect_err("no verdict");
    assert!(
        matches!(
            error,
            AdapterError::Runner {
                role: Role::Body,
                ..
            }
        ),
        "{error}"
    );
}

#[test]
fn a_harness_refusal_without_an_echo_gives_the_harness_reason() {
    let scratch = Scratch::new("stub-refused-by-harness");
    let fake = runner(vec![reply(
        NONCE,
        "error",
        Some("the trace is refused: replace.with is not one of empty, constant"),
        &[],
        &[],
        None,
    )]);
    let (role, reason) = incomplete(
        run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect_err("refused"),
    );
    assert_eq!(role, Role::Body);
    assert_eq!(
        reason,
        "the trace is refused: replace.with is not one of empty, constant"
    );
}

#[test]
fn a_report_without_the_stub_echo_is_refused_for_a_stubbed_run() {
    let scratch = Scratch::new("stub-no-echo");
    let fake = runner(vec![reply(
        NONCE,
        "passed",
        None,
        &[SUBJECT],
        &[("matched", &[SUBJECT])],
        None,
    )]);
    let (role, reason) = incomplete(
        run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect_err("refused"),
    );
    assert_eq!(role, Role::Body);
    assert!(reason.contains("does not carry the stub"), "{reason}");
}

#[test]
fn a_report_whose_echo_names_another_stub_is_refused() {
    let cases = [
        ("another kind", echo("empty", SUBJECT, "applied", 1)),
        (
            "another subject",
            echo(
                "constant",
                "waiting_queue.queue.WaitingQueue.dequeue",
                "applied",
                1,
            ),
        ),
    ];
    for (label, bad) in cases {
        let scratch = Scratch::new("stub-other");
        let fake = runner(vec![reply(
            NONCE,
            "passed",
            None,
            &[SUBJECT],
            &[("matched", &[SUBJECT])],
            Some(bad),
        )]);
        let (_, reason) = incomplete(
            run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect_err("refused"),
        );
        assert!(
            reason.contains("not the kind") || reason.contains("not the subject"),
            "{label}: {reason}"
        );
    }
}

#[test]
fn a_stub_echo_with_extra_fields_or_calls_that_are_not_a_count_is_refused() {
    let mut extra = applied(1);
    extra["extra"] = json!(true);
    let mut negative = applied(0);
    negative["calls"] = json!(-1);
    let mut text = applied(0);
    text["calls"] = json!("1");
    let mut missing = applied(0);
    missing.as_object_mut().expect("object").remove("calls");
    for (label, bad) in [
        ("an extra field", extra),
        ("a negative count", negative),
        ("a count that is text", text),
        ("no count", missing),
    ] {
        let scratch = Scratch::new("stub-bad-echo");
        let fake = runner(vec![reply(
            NONCE,
            "passed",
            None,
            &[SUBJECT],
            &[("matched", &[SUBJECT])],
            Some(bad),
        )]);
        let (_, reason) = incomplete(
            run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect_err("refused"),
        );
        assert!(!reason.is_empty(), "{label}");
    }
}

#[test]
fn a_stub_that_was_not_applied_cannot_report_calls_or_a_passing_outcome() {
    let scratch = Scratch::new("stub-not-applied-calls");
    let fake = runner(vec![reply(
        NONCE,
        "error",
        Some("the stub is not applicable: nothing"),
        &[],
        &[],
        Some(echo("constant", SUBJECT, "not_applicable", 2)),
    )]);
    let (_, reason) = incomplete(
        run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect_err("refused"),
    );
    assert!(reason.contains("cannot have calls"), "{reason}");

    let scratch = Scratch::new("stub-not-applicable-passed");
    let fake = runner(vec![reply(
        NONCE,
        "passed",
        None,
        &[SUBJECT],
        &[("matched", &[SUBJECT])],
        Some(echo("constant", SUBJECT, "not_applicable", 0)),
    )]);
    let (_, reason) = incomplete(
        run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect_err("refused"),
    );
    assert!(reason.contains("not applicable"), "{reason}");

    let scratch = Scratch::new("stub-not-run-passed");
    let fake = runner(vec![reply(
        NONCE,
        "passed",
        None,
        &[SUBJECT],
        &[("matched", &[SUBJECT])],
        Some(echo("constant", SUBJECT, "not_run", 0)),
    )]);
    let (_, reason) = incomplete(
        run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect_err("refused"),
    );
    assert!(reason.contains("not applied"), "{reason}");
}

#[test]
fn a_normal_run_whose_report_carries_a_stub_is_refused() {
    let scratch = Scratch::new("normal-with-echo");
    let fake = runner(vec![passed_body(NONCE, 1)]);
    let result_id = RecordId::new("result-1").expect("id");
    let revision = revision();
    let inputs = RunInputs {
        purpose: hypertrial_adapters::Purpose::Base,
        result_id: &result_id,
        revision: &revision,
        package: PACKAGE,
        nonce: NONCE,
        subjects: &[Symbol::new(SUBJECT).expect("symbol")],
    };
    let (role, reason) = incomplete(
        run_check(
            &fake,
            &PythonHarness,
            IMAGE,
            scratch.snapshot(),
            scratch.work(),
            &check(),
            &inputs,
        )
        .expect_err("a stubbed report is not a normal outcome"),
    );
    assert_eq!(role, Role::Body);
    assert!(reason.contains("was not given one"), "{reason}");
}

#[test]
fn the_log_records_the_verdict_its_calls_its_reason_and_the_body_outcome_and_no_nonce() {
    let scratch = Scratch::new("stub-log");
    let fake = runner(vec![failed_body(NONCE, 2)]);
    let run = run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
    let log = log_of(&run);
    assert_eq!(log["format"], STUB_LOG_FORMAT);
    assert_eq!(log["revision"], "246b8b2f94f7004707a42582b1560eba41178ea7");
    assert_eq!(log["package"], PACKAGE);
    assert_eq!(log["stub"], json!({"kind": "constant", "subject": SUBJECT}));
    assert_eq!(log["harness"]["sha256"], PYTHON_SHA256);
    assert_eq!(
        log["verdict"],
        json!({"name": "killed", "stub_calls": 2, "reason": null})
    );
    assert_eq!(log["body"], "failed");
    assert_eq!(log["runs"].as_array().map(Vec::len), Some(1));
    assert!(
        !String::from_utf8_lossy(&run.log).contains(NONCE),
        "the log holds no nonce"
    );
}

#[test]
fn a_not_applicable_or_not_reached_log_gives_its_reason_or_none() {
    let scratch = Scratch::new("stub-log-reason");
    let fake = runner(vec![reply(
        NONCE,
        "error",
        Some("the stub is not applicable: X is a class"),
        &[],
        &[],
        Some(echo("constant", SUBJECT, "not_applicable", 0)),
    )]);
    let run = run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
    assert_eq!(
        log_of(&run)["verdict"],
        json!({"name": "not_applicable", "stub_calls": 0, "reason": "the stub is not applicable: X is a class"})
    );

    let scratch = Scratch::new("stub-log-unreached");
    let fake = runner(vec![passed_unreached(NONCE)]);
    let run = run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
    assert_eq!(
        log_of(&run)["verdict"],
        json!({"name": "not_reached", "stub_calls": 0, "reason": null})
    );
}

#[test]
fn the_same_stubbed_run_gives_the_same_log_whatever_nonce_it_used() {
    let first_scratch = Scratch::new("same-first");
    let second_scratch = Scratch::new("same-second");
    let first = run_stubbed(
        &runner(vec![passed_body(NONCE, 1)]),
        &stub(StubKind::Constant),
        NONCE,
        &first_scratch,
    )
    .expect("runs");
    let second = run_stubbed(
        &runner(vec![passed_body(OTHER_NONCE, 1)]),
        &stub(StubKind::Constant),
        OTHER_NONCE,
        &second_scratch,
    )
    .expect("runs");
    assert_eq!(first.log, second.log);
    assert_eq!(first.verdict, second.verdict);
}

#[test]
fn a_body_that_calls_the_stub_and_also_enters_the_real_subject_is_not_applicable() {
    let scratch = Scratch::new("stub-mixed");
    let fake = runner(vec![reply(
        NONCE,
        "passed",
        None,
        &[SUBJECT],
        &[("matched", &[SUBJECT])],
        Some(applied(1)),
    )]);
    let run = run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
    match &run.verdict {
        StubVerdict::NotApplicable { reason } => {
            assert!(reason.contains("also entered the real"), "{reason}");
            assert!(reason.contains("mixes the two"), "{reason}");
        }
        other => panic!("expected NotApplicable for a mixed body, got {other:?}"),
    }
    assert_eq!(run.body, RunOutcome::Passed);
}

/// A runner that adds a file to the snapshot before it delegates the run to the fake.
struct SnapshotWriter<'a> {
    inner: &'a FakeRunner,
    snapshot: std::path::PathBuf,
}

impl Runner for SnapshotWriter<'_> {
    fn availability(&self) -> Result<(), Unavailable> {
        self.inner.availability()
    }

    fn image_present(&self, image: &ImageRef) -> Result<bool, RunError> {
        self.inner.image_present(image)
    }

    fn run(&self, request: &RunRequest) -> Result<RunResult, RunError> {
        fs::write(self.snapshot.join("changed.txt"), b"during the run")
            .expect("the snapshot is writable");
        self.inner.run(request)
    }
}

#[test]
fn a_snapshot_that_changes_during_the_run_makes_no_stubbed_run() {
    let scratch = Scratch::new("stub-snapshot-changed");
    let fake = runner(vec![passed_body(NONCE, 1)]);
    let writer = SnapshotWriter {
        inner: &fake,
        snapshot: scratch.snapshot().to_path_buf(),
    };
    let revision = revision();
    let stub = stub(StubKind::Constant);
    let inputs = StubInputs {
        revision: &revision,
        package: PACKAGE,
        nonce: NONCE,
        stub: &stub,
    };
    let error = run_check_stubbed(
        &writer,
        &PythonHarness,
        IMAGE,
        scratch.snapshot(),
        scratch.work(),
        &check(),
        &inputs,
    )
    .expect_err("the snapshot changed");
    assert!(matches!(error, AdapterError::Snapshot { .. }), "{error}");
}
