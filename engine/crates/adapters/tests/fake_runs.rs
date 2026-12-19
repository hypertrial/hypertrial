//! `run_check` against the runner's fake: every mapping from a run to a result, the runner errors that make no record,
//! what the three runs are given, and the log. No container runs; the fake returns scripted results.

mod support;

use hypertrial_adapters::{
    AdapterError, PYTHON_SHA256, PYTHON_SOURCE, PythonHarness, Role, RunInputs, run_check,
};
use hypertrial_contracts::{
    Check, Correspondence, CoverageDegree, Method, Record, RecordId, Revision, RunOutcome, Symbol,
};
use hypertrial_runner::{FakeRunner, ImageRef, Outcome, RunError, RunResult, log_digest};
use serde_json::Value;
use std::fs;
use std::time::Duration;
use support::{IMAGE, NONCE, Scratch, report, result};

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

fn subject() -> Symbol {
    Symbol::new("waiting_queue.queue.WaitingQueue.enqueue").expect("symbol")
}

/// The runner the three runs use: the image is present, and the results are queued in run order.
fn runner(results: [Result<RunResult, RunError>; 3]) -> FakeRunner {
    let fake = FakeRunner::new().with_image(ImageRef::parse(IMAGE).expect("image"));
    for result in results {
        fake.push_result(result);
    }
    fake
}

/// Runs the check on the fake with the given subjects, in a fresh work directory the test removes.
fn run(
    fake: &FakeRunner,
    check: &Check,
    subjects: &[Symbol],
    scratch: &Scratch,
) -> Result<hypertrial_adapters::CheckRun, AdapterError> {
    let result_id = RecordId::new("result-1").expect("id");
    let revision = revision();
    let inputs = RunInputs {
        result_id: &result_id,
        revision: &revision,
        package: "waiting_queue",
        nonce: NONCE,
        subjects,
    };
    run_check(
        fake,
        &PythonHarness,
        IMAGE,
        scratch.snapshot(),
        scratch.work(),
        check,
        &inputs,
    )
}

fn passed() -> Result<RunResult, RunError> {
    Ok(result(
        Outcome::Exited { code: 0 },
        report(
            "passed",
            NONCE,
            &["waiting_queue.queue.WaitingQueue.enqueue"],
        ),
    ))
}

fn failed() -> Result<RunResult, RunError> {
    Ok(result(
        Outcome::Exited { code: 0 },
        report(
            "failed",
            NONCE,
            &["waiting_queue.queue.WaitingQueue.enqueue"],
        ),
    ))
}

#[test]
fn a_body_that_passes_with_a_control_that_fails_and_a_witness_that_passes_is_evidence() {
    let scratch = Scratch::new("evidence");
    let fake = runner([passed(), failed(), passed()]);
    let run = run(&fake, &check(), &[subject()], &scratch).expect("runs");
    let record = &run.result;
    assert_eq!(record.outcome, RunOutcome::Passed);
    assert_eq!(record.control_outcome, RunOutcome::Failed);
    assert!(record.witness_reached);
    assert!(record.counts_as_evidence());
    assert_eq!(record.method, Method::Trace);
    assert_eq!(record.coverage.degree(), CoverageDegree::Sampled);
    assert_eq!(record.coverage.reached(), &[subject()]);
    assert!(record.coverage.gaps().is_empty());
    assert_eq!(record.correspondence, Correspondence::Tested);
    assert_eq!(record.common.id.as_str(), "result-1");
    assert_eq!(record.common.revision, revision());
}

#[test]
fn a_control_that_passes_is_recorded_and_is_not_evidence() {
    let scratch = Scratch::new("control-passed");
    let fake = runner([passed(), passed(), passed()]);
    let record = run(&fake, &check(), &[], &scratch).expect("runs").result;
    assert_eq!(record.control_outcome, RunOutcome::Passed);
    assert!(!record.counts_as_evidence());
    assert_eq!(record.correspondence, Correspondence::Unknown);
}

#[test]
fn a_witness_that_does_not_reach_the_case_is_recorded_as_not_reached() {
    let scratch = Scratch::new("witness-failed");
    let fake = runner([passed(), failed(), failed()]);
    let record = run(&fake, &check(), &[], &scratch).expect("runs").result;
    assert!(!record.witness_reached);
    assert!(!record.counts_as_evidence());
}

#[test]
fn a_witness_that_errors_is_recorded_as_not_reached_and_the_body_still_counts() {
    let scratch = Scratch::new("witness-error");
    let witness_error = Ok(result(Outcome::Exited { code: 2 }, b"not a report"));
    let fake = runner([passed(), failed(), witness_error]);
    let record = run(&fake, &check(), &[], &scratch).expect("runs").result;
    assert_eq!(record.outcome, RunOutcome::Passed);
    assert!(!record.witness_reached);
}

#[test]
fn a_body_that_fails_is_a_failed_result() {
    let scratch = Scratch::new("body-failed");
    let fake = runner([failed(), failed(), passed()]);
    let record = run(&fake, &check(), &[], &scratch).expect("runs").result;
    assert_eq!(record.outcome, RunOutcome::Failed);
}

#[test]
fn every_way_the_container_ends_without_a_report_is_an_error_result_never_passed_or_failed() {
    let endings = [
        Outcome::Exited { code: 1 },
        Outcome::Exited { code: 137 },
        Outcome::TimedOut,
        Outcome::OutOfMemory,
        Outcome::OutputLimitExceeded,
    ];
    for ending in endings {
        let scratch = Scratch::new("ending");
        let fake = runner([
            Ok(result(ending, report("passed", NONCE, &[]))),
            passed(),
            passed(),
        ]);
        let record = run(&fake, &check(), &[], &scratch).expect("runs").result;
        assert_eq!(
            record.outcome,
            RunOutcome::Error,
            "{ending:?} must be an error"
        );
        assert!(!record.counts_as_evidence());
    }
}

#[test]
fn a_report_that_is_missing_malformed_or_forged_is_an_error_result() {
    let forged = report("passed", "ffffffffffffffffffffffffffffffff", &[]);
    let with_other_digest = report("passed", NONCE, &[]).replace(PYTHON_SHA256, &"0".repeat(64));
    let not_isolated = report("passed", NONCE, &[]).replace("non-dumpable", "none");
    let mut extra_document = report("passed", NONCE, &[]);
    extra_document.push_str("{}\n");
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", Vec::new()),
        ("not json", b"hello".to_vec()),
        ("two documents", extra_document.into_bytes()),
        ("another nonce", forged.into_bytes()),
        ("another harness", with_other_digest.into_bytes()),
        ("not isolated", not_isolated.into_bytes()),
        ("a list", b"[]".to_vec()),
        ("unknown outcome", report("maybe", NONCE, &[]).into_bytes()),
        (
            "bad reached symbol",
            report("passed", NONCE, &["not a symbol"]).into_bytes(),
        ),
    ];
    for (label, stdout) in cases {
        let scratch = Scratch::new("malformed");
        let fake = runner([
            Ok(result(Outcome::Exited { code: 0 }, &stdout)),
            passed(),
            passed(),
        ]);
        let record = run(&fake, &check(), &[], &scratch).expect("runs").result;
        assert_eq!(
            record.outcome,
            RunOutcome::Error,
            "{label} must be an error"
        );
    }
}

#[test]
fn a_truncated_report_is_an_error_even_when_its_prefix_is_a_report() {
    let scratch = Scratch::new("truncated");
    let fake = runner([
        Ok(RunResult {
            stdout_truncated: true,
            ..result(Outcome::Exited { code: 0 }, report("passed", NONCE, &[]))
        }),
        passed(),
        passed(),
    ]);
    let record = run(&fake, &check(), &[], &scratch).expect("runs").result;
    assert_eq!(record.outcome, RunOutcome::Error);
}

#[test]
fn a_report_that_says_error_is_an_error_result_with_no_reached_symbols() {
    let scratch = Scratch::new("reported-error");
    let error_report = report(
        "error",
        NONCE,
        &["waiting_queue.queue.WaitingQueue.enqueue"],
    );
    let fake = runner([
        Ok(result(Outcome::Exited { code: 0 }, &error_report)),
        passed(),
        passed(),
    ]);
    let run = run(&fake, &check(), &[subject()], &scratch).expect("runs");
    assert_eq!(run.result.outcome, RunOutcome::Error);
    assert_eq!(run.result.coverage.reached(), &[subject()]);
}

#[test]
fn a_runner_that_cannot_say_what_happened_makes_no_record_and_stops_the_check() {
    let errors = [
        RunError::NeverStarted {
            step: "start",
            detail: "no such command".to_owned(),
        },
        RunError::Undetermined {
            detail: "the state could not be read".to_owned(),
        },
        RunError::Cancelled,
        RunError::CleanupFailed {
            container: "c".to_owned(),
            detail: "still there".to_owned(),
            verdict: None,
        },
    ];
    for error in errors {
        let scratch = Scratch::new("runner-error");
        let fake = runner([Err(error.clone()), passed(), passed()]);
        let outcome = run(&fake, &check(), &[], &scratch);
        assert_eq!(
            outcome.err(),
            Some(AdapterError::Runner {
                role: Role::Body,
                error: error.clone()
            }),
            "{error:?} must fail the check"
        );
        assert_eq!(
            fake.requests().len(),
            1,
            "no later run starts after {error:?}"
        );
    }
}

#[test]
fn a_runner_error_in_the_control_or_witness_run_also_makes_no_record() {
    let error = RunError::Undetermined {
        detail: "lost".to_owned(),
    };
    let scratch = Scratch::new("control-error");
    let fake = runner([passed(), Err(error.clone()), passed()]);
    let outcome = run(&fake, &check(), &[], &scratch);
    assert_eq!(
        outcome.err(),
        Some(AdapterError::Runner {
            role: Role::Control,
            error: error.clone()
        })
    );

    let scratch = Scratch::new("witness-error-no-record");
    let fake = runner([passed(), failed(), Err(error.clone())]);
    let outcome = run(&fake, &check(), &[], &scratch);
    assert_eq!(
        outcome.err(),
        Some(AdapterError::Runner {
            role: Role::Witness,
            error
        })
    );
}

#[test]
fn a_check_that_is_not_a_trace_is_refused_before_anything_runs() {
    let scratch = Scratch::new("not-trace");
    let fake = runner([passed(), failed(), passed()]);
    let mut not_trace = check();
    not_trace.method = Method::Test;
    assert_eq!(
        run(&fake, &not_trace, &[], &scratch).err(),
        Some(AdapterError::NotATraceCheck { method: "test" })
    );
    assert!(fake.requests().is_empty());
}

#[test]
fn a_nonce_that_is_not_lowercase_hex_of_the_right_length_is_refused_before_anything_runs() {
    for nonce in [
        "",
        "abc",
        "0123456789ABCDEF0123456789ABCDEF",
        "g123456789abcdef0123456789abcdef",
    ] {
        let scratch = Scratch::new("nonce");
        let fake = runner([passed(), failed(), passed()]);
        let result_id = RecordId::new("result-1").expect("id");
        let revision = revision();
        let inputs = RunInputs {
            result_id: &result_id,
            revision: &revision,
            package: "waiting_queue",
            nonce,
            subjects: &[],
        };
        let outcome = run_check(
            &fake,
            &PythonHarness,
            IMAGE,
            scratch.snapshot(),
            scratch.work(),
            &check(),
            &inputs,
        );
        assert!(
            matches!(
                outcome,
                Err(AdapterError::InvalidInput { what: "nonce", .. })
            ),
            "{nonce:?} must be refused"
        );
        assert!(fake.requests().is_empty());
    }
}

#[test]
fn a_package_that_is_not_a_public_identifier_is_refused_before_anything_runs() {
    let scratch = Scratch::new("package");
    let fake = runner([passed(), failed(), passed()]);
    let result_id = RecordId::new("result-1").expect("id");
    let revision = revision();
    let inputs = RunInputs {
        result_id: &result_id,
        revision: &revision,
        package: "_private",
        nonce: NONCE,
        subjects: &[],
    };
    let outcome = run_check(
        &fake,
        &PythonHarness,
        IMAGE,
        scratch.snapshot(),
        scratch.work(),
        &check(),
        &inputs,
    );
    assert!(matches!(
        outcome,
        Err(AdapterError::InvalidInput {
            what: "target package",
            ..
        })
    ));
    assert!(fake.requests().is_empty());
}

/// A harness whose pin does not match its bytes.
struct Unpinned;

impl hypertrial_adapters::Harness for Unpinned {
    fn name(&self) -> &'static str {
        "unpinned"
    }
    fn file_name(&self) -> &'static str {
        "harness.py"
    }
    fn source(&self) -> &'static [u8] {
        PYTHON_SOURCE
    }
    fn pinned_sha256(&self) -> &'static str {
        "1111111111111111111111111111111111111111111111111111111111111111"
    }
    fn argv(&self, source_path: &str, trace_path: &str) -> Vec<String> {
        vec![
            "python3".to_owned(),
            source_path.to_owned(),
            trace_path.to_owned(),
        ]
    }
}

#[test]
fn a_harness_whose_bytes_do_not_match_its_pin_is_refused_before_anything_runs() {
    let scratch = Scratch::new("unpinned");
    let fake = runner([passed(), failed(), passed()]);
    let result_id = RecordId::new("result-1").expect("id");
    let revision = revision();
    let inputs = RunInputs {
        result_id: &result_id,
        revision: &revision,
        package: "waiting_queue",
        nonce: NONCE,
        subjects: &[],
    };
    let outcome = run_check(
        &fake,
        &Unpinned,
        IMAGE,
        scratch.snapshot(),
        scratch.work(),
        &check(),
        &inputs,
    );
    assert!(matches!(
        outcome,
        Err(AdapterError::HarnessNotPinned { .. })
    ));
    assert!(fake.requests().is_empty());
}

#[test]
fn each_run_stages_the_pinned_harness_and_its_trace_and_takes_the_nonce_on_stdin() {
    let scratch = Scratch::new("staging");
    let fake = runner([passed(), failed(), passed()]);
    run(&fake, &check(), &[], &scratch).expect("runs");
    let requests = fake.requests();
    assert_eq!(requests.len(), 3);
    let roles = ["body", "control", "witness"];
    for (request, role) in requests.iter().zip(roles) {
        assert_eq!(
            request.argv(),
            [
                "python3",
                "-I",
                "-B",
                "/inputs/harness.py",
                "/inputs/trace.json"
            ]
            .map(str::to_owned)
            .as_slice()
        );
        assert_eq!(
            request.stdin(),
            NONCE.as_bytes(),
            "the nonce is delivered on standard input"
        );
        assert_eq!(request.limits().timeout(), Duration::from_secs(120));
        assert_eq!(request.limits().memory_mib(), 1024);
        let inputs = request.inputs().expect("inputs are staged");
        assert!(
            inputs.ends_with(role),
            "{inputs:?} is the {role} run's directory"
        );
        assert_eq!(
            fs::read(inputs.join("harness.py")).expect("harness staged"),
            PYTHON_SOURCE
        );
        let trace: Value =
            serde_json::from_slice(&fs::read(inputs.join("trace.json")).expect("trace staged"))
                .expect("trace is json");
        assert_eq!(trace["format"], "hypertrial-trace/1");
        assert_eq!(trace["package"], "waiting_queue");
    }
    assert!(
        !requests[0].argv().iter().any(|arg| arg.contains(NONCE)),
        "the nonce is never in argv"
    );
}

#[test]
fn the_log_backs_the_result_and_names_the_harness_image_and_each_run() {
    let scratch = Scratch::new("log");
    let fake = runner([passed(), failed(), passed()]);
    let run = run(&fake, &check(), &[subject()], &scratch).expect("runs");
    assert_eq!(
        run.result.log_digest,
        hypertrial_contracts::Digest::of_bytes(&run.log)
    );
    let log: Value = serde_json::from_slice(&run.log).expect("log is json");
    assert_eq!(log["format"], "hypertrial-adapter-log/1");
    assert_eq!(log["harness"]["sha256"], PYTHON_SHA256);
    assert_eq!(log["harness"]["name"], "python");
    assert_eq!(log["result"], "result-1");
    let runs = log["runs"].as_array().expect("runs");
    let roles: Vec<&str> = runs
        .iter()
        .map(|entry| entry["role"].as_str().expect("role"))
        .collect();
    assert_eq!(roles, ["body", "control", "witness"]);
    assert_eq!(runs[0]["outcome"], "passed");
    assert_eq!(runs[1]["outcome"], "failed");
    assert_eq!(runs[0]["report"]["report"], "hypertrial-trace-report");
    assert_eq!(runs[0]["runner"]["outcome"], "exited:0");
    assert_eq!(runs[0]["image_id"], format!("sha256:{}", "0".repeat(64)));
    let body_stdout = report(
        "passed",
        NONCE,
        &["waiting_queue.queue.WaitingQueue.enqueue"],
    );
    assert_eq!(
        runs[0]["runner"]["log_digest"],
        log_digest(body_stdout.as_bytes(), false, b"", false).to_string()
    );
}

#[test]
fn the_stored_log_is_rfc_8785_canonical_and_its_digest_is_reproducible() {
    let scratch = Scratch::new("canonical");
    let fake = runner([passed(), failed(), passed()]);
    let run = run(&fake, &check(), &[subject()], &scratch).expect("runs");
    let recanonicalized = serde_json_canonicalizer::to_vec(
        &serde_json::from_slice::<Value>(&run.log).expect("log is json"),
    )
    .expect("canonical");
    assert_eq!(run.log, recanonicalized);
    assert_eq!(
        run.result.log_digest,
        hypertrial_contracts::Digest::of_bytes(&recanonicalized)
    );
}

#[test]
fn subjects_the_body_did_not_enter_are_gaps_and_correspondence_is_assumed() {
    let scratch = Scratch::new("gaps");
    let fake = runner([passed(), failed(), passed()]);
    let other = Symbol::new("waiting_queue.queue.WaitingQueue.dequeue").expect("symbol");
    let record = run(&fake, &check(), &[other.clone(), subject()], &scratch)
        .expect("runs")
        .result;
    assert_eq!(record.coverage.reached(), &[subject()]);
    assert_eq!(record.coverage.gaps(), &[other]);
    assert_eq!(record.correspondence, Correspondence::Assumed);
}

#[test]
fn the_body_report_is_the_source_of_coverage_not_the_control_or_witness() {
    let scratch = Scratch::new("coverage-source");
    let control_reached = report(
        "failed",
        NONCE,
        &["waiting_queue.queue.WaitingQueue.dequeue"],
    );
    let fake = runner([
        Ok(result(
            Outcome::Exited { code: 0 },
            report("passed", NONCE, &[]),
        )),
        Ok(result(
            Outcome::Exited { code: 0 },
            control_reached.as_bytes(),
        )),
        passed(),
    ]);
    let record = run(&fake, &check(), &[], &scratch).expect("runs").result;
    assert!(record.coverage.reached().is_empty());
}

#[test]
fn a_run_with_an_image_the_runner_does_not_have_is_an_adapter_error() {
    let scratch = Scratch::new("image");
    let fake = FakeRunner::new();
    let outcome = run(&fake, &check(), &[], &scratch);
    assert!(matches!(
        outcome,
        Err(AdapterError::Runner {
            role: Role::Body,
            error: RunError::ImageMissing { .. }
        })
    ));
}
