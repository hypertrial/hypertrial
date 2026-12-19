//! `run_check_stubbed` against the runner's fake: what is staged, what is refused before any container starts, how each
//! scripted report maps to a stubbed verdict, and which odd or forged echoes of a stub are refused. No container runs. The
//! harness itself runs only in the live suite.

mod support;

use hypertrial_adapters::{
    AdapterError, PYTHON_SHA256, PythonHarness, Role, RunInputs, STUB_LOG_FORMAT, Stub, StubInputs,
    StubKind, StubRun, StubVerdict, run_check, run_check_stubbed,
};
use hypertrial_contracts::{Check, Digest, Record, RecordId, Revision, RunOutcome, Symbol};
use hypertrial_runner::{FakeRunner, ImageRef, Outcome, RunError, RunResult};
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

/// A runner with the image present. Results are queued in run order: body, control, witness.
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

/// The echo a stubbed report carries for `kind` on `subject`, with `status`.
fn echo(kind: &str, subject: &str, status: &str) -> Value {
    json!({"kind": kind, "subject": subject, "status": status})
}

/// The echo a report carries for the stub this file's tests use, applied.
fn applied() -> Value {
    echo("constant", SUBJECT, "applied")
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
    let steps: Vec<Value> = steps
        .iter()
        .enumerate()
        .map(|(index, (status, entered))| {
            json!({
                "index": index,
                "status": status,
                "call": {"status": "returned", "value": null},
                "observations": [],
                "reached": entered,
            })
        })
        .collect();
    let mut document = json!({
        "report": "hypertrial-trace-report",
        "version": 1,
        "nonce": nonce,
        "harness_sha256": PYTHON_SHA256,
        "isolation": "non-dumpable",
        "outcome": outcome,
        "reason": reason,
        "reached": reached,
        "steps": steps,
        "target": null,
        "interpreter": "3.14.5",
    });
    if let Some(echo) = echo {
        document["stub"] = echo;
    }
    Ok(result(Outcome::Exited { code: 0 }, format!("{document}\n")))
}

/// A body that passed and entered the subject under the stub.
fn body_passed(nonce: &str, echo: Option<Value>) -> Result<RunResult, RunError> {
    reply(
        nonce,
        "passed",
        None,
        &[SUBJECT],
        &[("matched", &[SUBJECT])],
        echo,
    )
}

/// A control that failed at a step that entered the subject under the stub.
fn control_failed(nonce: &str, echo: Option<Value>) -> Result<RunResult, RunError> {
    reply(
        nonce,
        "failed",
        None,
        &[SUBJECT],
        &[("mismatched", &[SUBJECT])],
        echo,
    )
}

/// A witness that passed and entered the subject under the stub.
fn witness_passed(nonce: &str, echo: Option<Value>) -> Result<RunResult, RunError> {
    body_passed(nonce, echo)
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
    for name in [
        "",
        "Empty",
        "exec",
        "always_abort ",
        "always-abort",
        "__init__",
    ] {
        match StubKind::from_name(name) {
            Err(AdapterError::InvalidInput { what, .. }) => assert_eq!(what, "stub kind"),
            other => panic!("{name:?} must be refused, got {other:?}"),
        }
    }
}

#[test]
fn a_subject_outside_the_package_is_refused_before_any_container_starts() {
    let scratch = Scratch::new("subject-outside");
    for subject in [
        "other.queue.WaitingQueue.enqueue",
        "waiting_queue",
        "wait.enqueue",
    ] {
        let fake = runner(vec![]);
        let stub = Stub {
            subject: Symbol::new(subject).expect("symbol"),
            kind: StubKind::Empty,
        };
        match run_stubbed(&fake, &stub, NONCE, &scratch) {
            Err(AdapterError::InvalidInput { what, .. }) => assert_eq!(what, "stub subject"),
            other => panic!("{subject} must be refused, got {other:?}"),
        }
        assert!(
            fake.requests().is_empty(),
            "{subject} must not reach the runner"
        );
    }
}

#[test]
fn a_nonce_that_breaks_its_rule_is_refused_before_any_container_starts() {
    let scratch = Scratch::new("stub-nonce");
    let fake = runner(vec![]);
    let outcome = run_stubbed(&fake, &stub(StubKind::Empty), "not-hex", &scratch);
    assert!(matches!(
        outcome,
        Err(AdapterError::InvalidInput { what: "nonce", .. })
    ));
    assert!(fake.requests().is_empty());
}

#[test]
fn a_stubbed_run_stages_the_stub_in_each_trace_and_a_normal_run_stages_none() {
    let scratch = Scratch::new("stub-staged");
    let fake = runner(vec![
        body_passed(NONCE, Some(applied())),
        control_failed(NONCE, Some(applied())),
        witness_passed(NONCE, Some(applied())),
    ]);
    run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
    for role in ["body", "control", "witness"] {
        let staged: Value = serde_json::from_slice(
            &fs::read(scratch.work().join(role).join("trace.json")).expect("the trace is staged"),
        )
        .expect("json");
        assert_eq!(
            staged["replace"],
            json!({"symbol": SUBJECT, "with": "constant"}),
            "the {role} trace names the stub"
        );
        assert_eq!(staged["package"], PACKAGE);
        let harness = fs::read(scratch.work().join(role).join("harness.py")).expect("harness");
        assert_eq!(Digest::of_bytes(&harness).to_string(), PYTHON_SHA256);
    }

    let normal_scratch = Scratch::new("normal-staged");
    let normal = runner(vec![
        body_passed(NONCE, None),
        control_failed(NONCE, None),
        witness_passed(NONCE, None),
    ]);
    let result_id = RecordId::new("result-1").expect("id");
    let revision = revision();
    let inputs = RunInputs {
        result_id: &result_id,
        revision: &revision,
        package: PACKAGE,
        nonce: NONCE,
        subjects: &[Symbol::new(SUBJECT).expect("symbol")],
    };
    run_check(
        &normal,
        &PythonHarness,
        IMAGE,
        normal_scratch.snapshot(),
        normal_scratch.work(),
        &check(),
        &inputs,
    )
    .expect("the normal run completes");
    let staged: Value = serde_json::from_slice(
        &fs::read(normal_scratch.work().join("body").join("trace.json")).expect("staged"),
    )
    .expect("json");
    assert!(
        staged.get("replace").is_none(),
        "a normal trace has no replace"
    );
}

#[test]
fn a_survivor_is_a_passing_body_with_a_counting_control_and_witness() {
    let scratch = Scratch::new("survives");
    let fake = runner(vec![
        body_passed(NONCE, Some(applied())),
        control_failed(NONCE, Some(applied())),
        witness_passed(NONCE, Some(applied())),
    ]);
    let run = run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
    assert_eq!(
        run.verdict,
        StubVerdict::Survives {
            control: RunOutcome::Failed,
            witness_reached: true
        }
    );
    assert!(run.verdict.counts_as_evidence());
    assert_eq!(run.verdict.name(), "survives");
    assert_eq!(run.stub, stub(StubKind::Constant));
    assert_eq!(
        fake.requests().len(),
        3,
        "all three traces run under the stub"
    );

    let log = log_of(&run);
    assert_eq!(log["format"], STUB_LOG_FORMAT);
    assert_eq!(log["verdict"], "survives");
    assert_eq!(log["stub"], json!({"kind": "constant", "subject": SUBJECT}));
    assert_eq!(log["harness"]["sha256"], PYTHON_SHA256);
    assert_eq!(log["runs"].as_array().expect("runs").len(), 3);
    assert_eq!(log["runs"][0]["report"]["stub"], applied());
    assert_eq!(log["runs"][0]["role"], "body");
    assert!(
        !String::from_utf8_lossy(&run.log).contains(NONCE),
        "the stub log holds no nonce"
    );
}

#[test]
fn a_body_that_fails_under_the_stub_is_killed() {
    let scratch = Scratch::new("killed");
    let fake = runner(vec![
        reply(
            NONCE,
            "failed",
            None,
            &[SUBJECT],
            &[("mismatched", &[SUBJECT])],
            Some(echo("empty", SUBJECT, "applied")),
        ),
        control_failed(NONCE, Some(echo("empty", SUBJECT, "applied"))),
        witness_passed(NONCE, Some(echo("empty", SUBJECT, "applied"))),
    ]);
    let run = run_stubbed(&fake, &stub(StubKind::Empty), NONCE, &scratch).expect("runs");
    assert_eq!(
        run.verdict,
        StubVerdict::Killed {
            control: RunOutcome::Failed,
            witness_reached: true
        }
    );
    assert!(run.verdict.counts_as_evidence());
    assert_eq!(log_of(&run)["verdict"], "killed");
}

#[test]
fn a_witness_that_does_not_pass_under_the_stub_makes_the_run_not_count() {
    let scratch = Scratch::new("witness-not-counted");
    let failed_witness = reply(
        NONCE,
        "failed",
        None,
        &[SUBJECT],
        &[("mismatched", &[SUBJECT])],
        Some(applied()),
    );
    let fake = runner(vec![
        reply(
            NONCE,
            "failed",
            None,
            &[SUBJECT],
            &[("mismatched", &[SUBJECT])],
            Some(applied()),
        ),
        control_failed(NONCE, Some(applied())),
        failed_witness,
    ]);
    let run = run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
    assert_eq!(
        run.verdict,
        StubVerdict::Killed {
            control: RunOutcome::Failed,
            witness_reached: false
        }
    );
    assert!(!run.verdict.counts_as_evidence());
}

#[test]
fn a_stub_the_harness_cannot_apply_is_not_applicable_and_runs_nothing_else() {
    let scratch = Scratch::new("not-applicable");
    let reason = "the stub is not applicable: waiting_queue.queue.WaitingQueue is a class, and a class cannot be stubbed";
    let fake = runner(vec![reply(
        NONCE,
        "error",
        Some(reason),
        &[],
        &[],
        Some(echo("constant", SUBJECT, "not_applicable")),
    )]);
    let run = run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
    assert_eq!(
        run.verdict,
        StubVerdict::NotApplicable {
            reason: reason.to_owned()
        }
    );
    assert!(!run.verdict.counts_as_evidence());
    assert_eq!(fake.requests().len(), 1, "only the body is run");
    let log = log_of(&run);
    assert_eq!(log["verdict"], "not_applicable");
    assert_eq!(log["runs"].as_array().expect("runs").len(), 1);
    assert_eq!(log["runs"][0]["outcome"], "error");
    assert_eq!(log["runs"][0]["reason"], reason);
}

#[test]
fn a_body_that_never_enters_the_subject_is_not_reached_and_runs_nothing_else() {
    let scratch = Scratch::new("not-reached");
    let fake = runner(vec![reply(
        NONCE,
        "passed",
        None,
        &["stubpkg.core.double"],
        &[("matched", &["stubpkg.core.double"])],
        Some(applied()),
    )]);
    let run = run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect("runs");
    assert_eq!(run.verdict, StubVerdict::NotReached);
    assert_eq!(
        fake.requests().len(),
        1,
        "the control and witness are not run"
    );
    assert_eq!(log_of(&run)["verdict"], "not_reached");
}

#[test]
fn an_error_in_the_body_is_an_error_of_the_check_not_a_verdict() {
    let scratch = Scratch::new("body-error");
    let fake = runner(vec![reply(
        NONCE,
        "error",
        Some("the target did not import"),
        &[],
        &[],
        Some(echo("empty", SUBJECT, "applied")),
    )]);
    let (role, reason) = incomplete(
        run_stubbed(&fake, &stub(StubKind::Empty), NONCE, &scratch).expect_err("errors"),
    );
    assert_eq!(role, Role::Body);
    assert_eq!(reason, "the target did not import");
}

#[test]
fn a_control_that_fails_outside_the_subject_is_an_error_under_the_stub_too() {
    let scratch = Scratch::new("control-outside");
    let fake = runner(vec![
        body_passed(NONCE, Some(applied())),
        reply(
            NONCE,
            "failed",
            None,
            &[],
            &[("mismatched", &[])],
            Some(applied()),
        ),
    ]);
    let (role, _) = incomplete(
        run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect_err("errors"),
    );
    assert_eq!(role, Role::Control);
}

#[test]
fn a_witness_error_under_the_stub_is_an_error_of_the_check() {
    let scratch = Scratch::new("witness-error");
    let fake = runner(vec![
        body_passed(NONCE, Some(applied())),
        control_failed(NONCE, Some(applied())),
        reply(NONCE, "error", Some("scripted"), &[], &[], Some(applied())),
    ]);
    let (role, _) = incomplete(
        run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect_err("errors"),
    );
    assert_eq!(role, Role::Witness);
}

#[test]
fn a_runner_that_cannot_say_what_happened_makes_no_stubbed_verdict() {
    let scratch = Scratch::new("runner-error");
    let fake = runner(vec![Err(RunError::Undetermined {
        detail: "the state could not be read".to_owned(),
    })]);
    match run_stubbed(&fake, &stub(StubKind::Empty), NONCE, &scratch) {
        Err(AdapterError::Runner {
            role: Role::Body,
            error: RunError::Undetermined { .. },
        }) => {}
        other => panic!("expected a runner error for the body, got {other:?}"),
    }
}

#[test]
fn a_report_without_the_stub_echo_is_refused_for_a_stubbed_run() {
    let scratch = Scratch::new("no-echo");
    let fake = runner(vec![body_passed(NONCE, None)]);
    let (role, reason) = incomplete(
        run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect_err("errors"),
    );
    assert_eq!(role, Role::Body);
    assert!(reason.contains("does not carry the stub"), "{reason}");
}

#[test]
fn a_report_that_names_another_stub_is_refused_for_a_stubbed_run() {
    let cases: [(&str, Value, &str); 4] = [
        (
            "another kind",
            echo("empty", SUBJECT, "applied"),
            "not the kind",
        ),
        (
            "another subject",
            echo(
                "constant",
                "waiting_queue.queue.WaitingQueue.dequeue",
                "applied",
            ),
            "not the subject",
        ),
        (
            "an extra field",
            json!({"kind": "constant", "subject": SUBJECT, "status": "applied", "extra": 1}),
            "other than kind, subject and status",
        ),
        (
            "an unknown status",
            echo("constant", SUBJECT, "maybe"),
            "no known status",
        ),
    ];
    for (label, bad, expected) in cases {
        let scratch = Scratch::new("bad-echo");
        let fake = runner(vec![body_passed(NONCE, Some(bad))]);
        let (role, reason) = incomplete(
            run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect_err("errors"),
        );
        assert_eq!(role, Role::Body, "{label}");
        assert!(reason.contains(expected), "{label}: {reason}");
    }
}

#[test]
fn a_stub_echo_that_is_not_an_object_is_refused() {
    let scratch = Scratch::new("echo-string");
    let fake = runner(vec![body_passed(NONCE, Some(json!("applied")))]);
    let (_, reason) = incomplete(
        run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect_err("errors"),
    );
    assert!(reason.contains("not an object"), "{reason}");
}

#[test]
fn a_not_applicable_echo_with_a_passing_outcome_is_refused() {
    let scratch = Scratch::new("na-passed");
    let fake = runner(vec![body_passed(
        NONCE,
        Some(echo("constant", SUBJECT, "not_applicable")),
    )]);
    let (role, reason) = incomplete(
        run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect_err("errors"),
    );
    assert_eq!(role, Role::Body);
    assert!(reason.contains("did not end in error"), "{reason}");
}

#[test]
fn a_stub_reported_as_not_run_with_a_passing_outcome_is_refused() {
    let scratch = Scratch::new("not-run-passed");
    let fake = runner(vec![body_passed(
        NONCE,
        Some(echo("constant", SUBJECT, "not_run")),
    )]);
    let (role, reason) = incomplete(
        run_stubbed(&fake, &stub(StubKind::Constant), NONCE, &scratch).expect_err("errors"),
    );
    assert_eq!(role, Role::Body);
    assert!(reason.contains("was not applied"), "{reason}");
}

#[test]
fn a_normal_run_whose_report_carries_a_stub_is_refused() {
    let scratch = Scratch::new("normal-with-echo");
    let fake = runner(vec![body_passed(NONCE, Some(applied()))]);
    let result_id = RecordId::new("result-1").expect("id");
    let revision = revision();
    let inputs = RunInputs {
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
fn the_same_stubbed_run_gives_the_same_log_whatever_nonce_it_used() {
    let first_scratch = Scratch::new("same-first");
    let second_scratch = Scratch::new("same-second");
    let script = |nonce: &str| {
        runner(vec![
            body_passed(nonce, Some(applied())),
            control_failed(nonce, Some(applied())),
            witness_passed(nonce, Some(applied())),
        ])
    };
    let first = run_stubbed(
        &script(NONCE),
        &stub(StubKind::Constant),
        NONCE,
        &first_scratch,
    )
    .expect("runs");
    let second = run_stubbed(
        &script(OTHER_NONCE),
        &stub(StubKind::Constant),
        OTHER_NONCE,
        &second_scratch,
    )
    .expect("runs");
    assert_eq!(first.log, second.log);
    assert_eq!(first.verdict, second.verdict);
}
