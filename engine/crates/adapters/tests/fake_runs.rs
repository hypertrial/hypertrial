//! `run_check` against the runner's fake: every mapping from a run to a result, the runner errors that make no record,
//! what the three runs are given, and the log. No container runs; the fake returns scripted results.

mod support;

use hypertrial_adapters::{
    AdapterError, CONTROL_OUTSIDE_SUBJECTS, PYTHON_SHA256, PYTHON_SOURCE, Purpose, PythonHarness,
    Role, RunInputs, run_check,
};
use hypertrial_contracts::{
    Check, Correspondence, CoverageDegree, Method, Record, RecordId, Revision, RunOutcome, Symbol,
};
use hypertrial_runner::{
    FakeRunner, ImageRef, Outcome, RunError, RunRequest, RunResult, Runner, Unavailable, log_digest,
};
use serde_json::Value;
use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;
use support::{IMAGE, NONCE, Scratch, report, report_with_steps, result};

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

/// Runs the check on the fake with the given subjects, at the base, in a fresh work directory the test removes.
fn run(
    fake: &FakeRunner,
    check: &Check,
    subjects: &[Symbol],
    scratch: &Scratch,
) -> Result<hypertrial_adapters::CheckRun, AdapterError> {
    run_as(fake, check, subjects, scratch, Purpose::Base)
}

/// Runs the check on the fake for `purpose`, with the given subjects, in a fresh work directory the test removes.
fn run_as(
    fake: &FakeRunner,
    check: &Check,
    subjects: &[Symbol],
    scratch: &Scratch,
    purpose: Purpose,
) -> Result<hypertrial_adapters::CheckRun, AdapterError> {
    let result_id = RecordId::new("result-1").expect("id");
    let revision = revision();
    let inputs = RunInputs {
        purpose,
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

/// A run whose harness reported an error.
fn errored() -> Result<RunResult, RunError> {
    Ok(result(
        Outcome::Exited { code: 0 },
        report("error", NONCE, &[]),
    ))
}

/// A body whose mismatch is at a step that enters nothing the check is about.
fn failed_outside() -> Result<RunResult, RunError> {
    Ok(result(
        Outcome::Exited { code: 0 },
        report_with_steps("failed", NONCE, &[], &[("mismatched", &[])]),
    ))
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
        report_with_steps(
            "failed",
            NONCE,
            &["waiting_queue.queue.WaitingQueue.enqueue"],
            &[("mismatched", &["waiting_queue.queue.WaitingQueue.enqueue"])],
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
    let record = run(&fake, &check(), &[subject()], &scratch)
        .expect("runs")
        .result;
    assert!(!record.witness_reached);
    assert!(!record.counts_as_evidence());
}

#[test]
fn a_witness_that_errors_makes_no_record_because_the_check_did_not_run() {
    let scratch = Scratch::new("witness-error");
    let witness_error = Ok(result(Outcome::Exited { code: 2 }, b"not a report"));
    let fake = runner([passed(), failed(), witness_error]);
    let error = run(&fake, &check(), &[subject()], &scratch).expect_err("no record");
    assert!(matches!(
        error,
        AdapterError::Incomplete {
            role: Role::Witness,
            ..
        }
    ));
}

#[test]
fn a_body_that_fails_is_a_failed_result() {
    let scratch = Scratch::new("body-failed");
    let fake = runner([failed(), failed(), passed()]);
    let record = run(&fake, &check(), &[subject()], &scratch)
        .expect("runs")
        .result;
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
        let error = run(&fake, &check(), &[], &scratch).expect_err("no record");
        assert!(
            matches!(
                error,
                AdapterError::Incomplete {
                    role: Role::Body,
                    ..
                }
            ),
            "{ending:?} must be an error with no record: {error}"
        );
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
        let error = run(&fake, &check(), &[], &scratch).expect_err("no record");
        assert!(
            matches!(
                error,
                AdapterError::Incomplete {
                    role: Role::Body,
                    ..
                }
            ),
            "{label} must be an error with no record: {error}"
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
    let error = run(&fake, &check(), &[], &scratch).expect_err("no record");
    assert!(matches!(
        error,
        AdapterError::Incomplete {
            role: Role::Body,
            ..
        }
    ));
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
    let error = run(&fake, &check(), &[subject()], &scratch).expect_err("no record");
    assert!(matches!(
        error,
        AdapterError::Incomplete {
            role: Role::Body,
            ..
        }
    ));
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
            purpose: hypertrial_adapters::Purpose::Base,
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
        purpose: hypertrial_adapters::Purpose::Base,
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

#[test]
fn each_run_stages_the_pinned_harness_and_its_trace_and_takes_the_nonce_on_stdin() {
    let scratch = Scratch::new("staging");
    let fake = runner([passed(), failed(), passed()]);
    run(&fake, &check(), &[subject()], &scratch).expect("runs");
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
        assert_eq!(trace["format"], "hypertrial-trace/2");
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
    assert_eq!(log["format"], "hypertrial-adapter-log/2");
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
    let redacted = body_stdout.replace(NONCE, "<nonce>");
    assert_eq!(
        runs[0]["runner"]["log_digest"],
        log_digest(redacted.as_bytes(), false, b"", false).to_string()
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
    let control_reached = report_with_steps(
        "failed",
        NONCE,
        &["waiting_queue.queue.WaitingQueue.dequeue"],
        &[("mismatched", &["waiting_queue.queue.WaitingQueue.enqueue"])],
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
    let record = run(&fake, &check(), &[subject()], &scratch)
        .expect("runs")
        .result;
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

const ENQUEUE: &str = "waiting_queue.queue.WaitingQueue.enqueue";
const CONSTRUCT: &str = "waiting_queue.queue.WaitingQueue.__init__";
const DEQUEUE: &str = "waiting_queue.queue.WaitingQueue.dequeue";
const NONCE_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const NONCE_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// A control run that fails at a step which entered `symbol`.
fn failing_at(symbol: &str) -> Result<RunResult, RunError> {
    Ok(result(
        Outcome::Exited { code: 0 },
        report_with_steps("failed", NONCE, &[symbol], &[("mismatched", &[symbol])]),
    ))
}

/// A witness run that passes and reaches `reached`.
fn witness_reaching(reached: &[&str]) -> Result<RunResult, RunError> {
    Ok(result(
        Outcome::Exited { code: 0 },
        report("passed", NONCE, reached),
    ))
}

#[test]
fn the_witness_reaches_the_case_only_by_entering_a_subject() {
    let cases: [(&[&str], bool); 4] = [
        (&[], false),
        (&[CONSTRUCT], false),
        (&[ENQUEUE], true),
        (&[CONSTRUCT, ENQUEUE], true),
    ];
    for (reached, expected) in cases {
        let scratch = Scratch::new("witness-subject");
        let fake = runner([passed(), failed(), witness_reaching(reached)]);
        let record = run(&fake, &check(), &[subject()], &scratch)
            .expect("runs")
            .result;
        assert_eq!(
            record.witness_reached, expected,
            "witness reached {reached:?}"
        );
    }
}

#[test]
fn a_constructor_witness_reaches_a_constructor_subject_and_no_subject_means_not_reached() {
    let scratch = Scratch::new("witness-constructor");
    let constructor = Symbol::new(CONSTRUCT).expect("symbol");
    let fake = runner([
        passed(),
        failing_at(CONSTRUCT),
        witness_reaching(&[CONSTRUCT]),
    ]);
    let record = run(
        &fake,
        &check(),
        std::slice::from_ref(&constructor),
        &scratch,
    )
    .expect("runs")
    .result;
    assert!(record.witness_reached);

    let scratch = Scratch::new("witness-no-subject");
    let fake = runner([passed(), passed(), witness_reaching(&[ENQUEUE])]);
    let record = run(&fake, &check(), &[], &scratch).expect("runs").result;
    assert!(!record.witness_reached);
}

#[test]
fn a_control_whose_harness_reports_an_error_makes_no_record() {
    let scratch = Scratch::new("control-error");
    let control_error = Ok(result(
        Outcome::Exited { code: 0 },
        report("error", NONCE, &[]),
    ));
    let fake = runner([passed(), control_error, passed()]);
    let error = run(&fake, &check(), &[], &scratch).expect_err("no record");
    assert!(matches!(
        error,
        AdapterError::Incomplete {
            role: Role::Control,
            ..
        }
    ));
}

#[test]
fn a_body_that_did_not_finish_stops_the_check_before_the_other_runs() {
    let scratch = Scratch::new("body-timeout");
    let fake = runner([Ok(result(Outcome::TimedOut, b"")), passed(), passed()]);
    let error = run(&fake, &check(), &[], &scratch).expect_err("no record");
    assert!(matches!(
        error,
        AdapterError::Incomplete {
            role: Role::Body,
            ..
        }
    ));
    assert_eq!(fake.requests().len(), 1);
}

#[test]
fn coverage_is_none_without_a_reached_symbol_and_sampled_with_one() {
    let scratch = Scratch::new("coverage-none");
    let fake = runner([
        Ok(result(
            Outcome::Exited { code: 0 },
            report("passed", NONCE, &[]),
        )),
        passed(),
        passed(),
    ]);
    let record = run(&fake, &check(), &[subject()], &scratch)
        .expect("runs")
        .result;
    assert_eq!(record.coverage.degree(), CoverageDegree::None);
    assert!(record.coverage.reached().is_empty());
    assert_eq!(record.coverage.gaps(), &[subject()]);

    let scratch = Scratch::new("coverage-sampled");
    let fake = runner([passed(), passed(), passed()]);
    let record = run(&fake, &check(), &[subject()], &scratch)
        .expect("runs")
        .result;
    assert_eq!(record.coverage.degree(), CoverageDegree::Sampled);
}

/// Runs the check with `nonce` in every report the fake gives, in a fresh work directory.
fn run_with_nonce(nonce: &str, scratch: &Scratch) -> hypertrial_adapters::CheckRun {
    let fake = runner([
        Ok(result(
            Outcome::Exited { code: 0 },
            report("passed", nonce, &[ENQUEUE]),
        )),
        Ok(result(
            Outcome::Exited { code: 0 },
            report_with_steps("failed", nonce, &[ENQUEUE], &[("mismatched", &[ENQUEUE])]),
        )),
        Ok(result(
            Outcome::Exited { code: 0 },
            report("passed", nonce, &[ENQUEUE]),
        )),
    ]);
    let result_id = RecordId::new("result-1").expect("id");
    let revision = revision();
    let inputs = RunInputs {
        purpose: hypertrial_adapters::Purpose::Base,
        result_id: &result_id,
        revision: &revision,
        package: "waiting_queue",
        nonce,
        subjects: &[subject()],
    };
    run_check(
        &fake,
        &PythonHarness,
        IMAGE,
        scratch.snapshot(),
        scratch.work(),
        &check(),
        &inputs,
    )
    .expect("runs")
}

#[test]
fn two_runs_with_different_nonces_store_the_same_log_and_digest() {
    let first_scratch = Scratch::new("nonce-a");
    let second_scratch = Scratch::new("nonce-b");
    let first = run_with_nonce(NONCE_A, &first_scratch);
    let second = run_with_nonce(NONCE_B, &second_scratch);
    assert_eq!(first.log, second.log);
    assert_eq!(first.result.log_digest, second.result.log_digest);
    let text = String::from_utf8(first.log).expect("utf-8");
    assert!(!text.contains(NONCE_A), "the log holds no nonce");
    assert!(!text.contains(NONCE_B), "the log holds no other nonce");
}

#[test]
fn the_log_names_the_snapshot_tree_and_changes_when_the_tree_does() {
    let scratch = Scratch::new("tree-log");
    fs::write(scratch.snapshot().join("module.py"), "VALUE = 1\n").expect("write");
    let before = run_with_nonce(NONCE, &scratch);
    let expected = hypertrial_adapters::snapshot_digest(scratch.snapshot()).expect("digest");
    assert_eq!(before.snapshot_digest, expected);
    let log: Value = serde_json::from_slice(&before.log).expect("json");
    assert_eq!(log["snapshot"]["tree_sha256"], expected.to_string());

    let changed = Scratch::new("tree-log-2");
    fs::write(changed.snapshot().join("module.py"), "VALUE = 2\n").expect("write");
    let after = run_with_nonce(NONCE, &changed);
    assert_ne!(after.snapshot_digest, before.snapshot_digest);
    assert_ne!(after.result.log_digest, before.result.log_digest);
}

#[test]
fn a_snapshot_with_a_symbolic_link_is_refused_before_anything_runs() {
    let scratch = Scratch::new("tree-link");
    std::os::unix::fs::symlink("/etc/hosts", scratch.snapshot().join("link")).expect("link");
    let fake = runner([passed(), failed(), passed()]);
    let error = run(&fake, &check(), &[], &scratch).expect_err("refused");
    assert!(matches!(error, AdapterError::Snapshot { .. }));
    assert!(fake.requests().is_empty());
}

#[test]
fn a_control_that_fails_at_setup_entering_no_subject_is_an_error_not_a_failing_control() {
    let scratch = Scratch::new("control-setup");
    let fake = runner([passed(), failing_at(CONSTRUCT), passed()]);
    let error = run(&fake, &check(), &[subject()], &scratch).expect_err("no record");
    assert!(matches!(
        error,
        AdapterError::Incomplete {
            role: Role::Control,
            ..
        }
    ));
}

#[test]
fn a_control_that_fails_at_the_constructor_counts_when_the_constructor_is_the_subject() {
    let scratch = Scratch::new("control-constructor");
    let constructor = Symbol::new(CONSTRUCT).expect("symbol");
    let fake = runner([
        passed(),
        failing_at(CONSTRUCT),
        witness_reaching(&[CONSTRUCT]),
    ]);
    let record = run(&fake, &check(), &[constructor], &scratch)
        .expect("runs")
        .result;
    assert_eq!(record.control_outcome, RunOutcome::Failed);
    assert!(record.witness_reached);
    assert!(record.counts_as_evidence());
}

// The body rule (O76): a failing body counts only when a mismatch is at or after the first step that entered a subject. The
// control rule is per step and is unchanged. The report shape is the same for a call mismatch and an observation mismatch:
// the harness marks the step `mismatched` for either, and the adapter reads only that status. So the two tests below that
// name a step's mismatch are generic: they hold for a call mismatch and for an observation mismatch alike.

#[test]
fn a_body_mismatch_after_a_subject_step_counts_across_steps() {
    // The subject enqueue runs at step 0 and matches. A later step, dequeue, mismatches: the subject's bad state shows there.
    let scratch = Scratch::new("body-cross-step");
    let cross_step = Ok(result(
        Outcome::Exited { code: 0 },
        report_with_steps(
            "failed",
            NONCE,
            &[ENQUEUE, DEQUEUE],
            &[("matched", &[ENQUEUE]), ("mismatched", &[DEQUEUE])],
        ),
    ));
    let fake = runner([cross_step, failed(), passed()]);
    let record = run(&fake, &check(), &[subject()], &scratch)
        .expect("runs")
        .result;
    assert_eq!(record.outcome, RunOutcome::Failed);
    assert!(record.counts_as_evidence());
}

#[test]
fn a_body_mismatch_before_the_first_subject_step_does_not_count() {
    // The mismatch is at setup, before the subject runs at step 1. It says nothing about the subject.
    let scratch = Scratch::new("body-before-subject");
    let before = Ok(result(
        Outcome::Exited { code: 0 },
        report_with_steps(
            "failed",
            NONCE,
            &[CONSTRUCT, ENQUEUE],
            &[("mismatched", &[CONSTRUCT]), ("matched", &[ENQUEUE])],
        ),
    ));
    let fake = runner([before, failed(), passed()]);
    let error = run(&fake, &check(), &[subject()], &scratch).expect_err("no record");
    assert!(matches!(
        error,
        AdapterError::Incomplete {
            role: Role::Body,
            ..
        }
    ));
}

#[test]
fn a_failed_body_whose_mismatch_entered_the_subject_counts_as_a_failed_result() {
    let scratch = Scratch::new("body-entered");
    let fake = runner([failed(), failed(), passed()]);
    let record = run(&fake, &check(), &[subject()], &scratch)
        .expect("runs")
        .result;
    assert_eq!(record.outcome, RunOutcome::Failed);
    assert!(record.counts_as_evidence());
}

#[test]
fn a_failed_body_whose_mismatch_is_before_any_subject_step_is_an_error_with_role_body() {
    let scratch = Scratch::new("body-unentered");
    let fake = runner([failing_at(CONSTRUCT), failed(), passed()]);
    let error = run(&fake, &check(), &[subject()], &scratch).expect_err("no record");
    assert!(matches!(
        error,
        AdapterError::Incomplete {
            role: Role::Body,
            ..
        }
    ));
}

#[test]
fn a_failed_body_before_any_subject_step_is_an_error_even_when_the_control_passes() {
    let scratch = Scratch::new("body-unentered-control-passed");
    let fake = runner([failing_at(CONSTRUCT), passed(), passed()]);
    let error = run(&fake, &check(), &[subject()], &scratch).expect_err("no record");
    assert!(matches!(
        error,
        AdapterError::Incomplete {
            role: Role::Body,
            ..
        }
    ));
}

#[test]
fn a_mismatched_step_at_a_subject_step_counts_whether_the_mismatch_is_a_call_or_an_observation() {
    let scratch = Scratch::new("mismatch-entered");
    let constructor = Symbol::new(CONSTRUCT).expect("symbol");
    // The body's step enters the constructor, which is the subject, and the step is mismatched.
    let fake = runner([
        failing_at(CONSTRUCT),
        failing_at(CONSTRUCT),
        witness_reaching(&[CONSTRUCT]),
    ]);
    let record = run(&fake, &check(), &[constructor], &scratch)
        .expect("runs")
        .result;
    assert_eq!(record.outcome, RunOutcome::Failed);
    assert!(record.counts_as_evidence());
}

#[test]
fn a_mismatched_step_before_any_subject_step_is_an_error_whether_the_mismatch_is_a_call_or_an_observation()
 {
    let scratch = Scratch::new("mismatch-unentered");
    // The body's only step enters the constructor, not the subject `enqueue`, and the step is mismatched.
    let fake = runner([failing_at(CONSTRUCT), failed(), passed()]);
    let error = run(&fake, &check(), &[subject()], &scratch).expect_err("no record");
    assert!(matches!(
        error,
        AdapterError::Incomplete {
            role: Role::Body,
            ..
        }
    ));
}

#[test]
fn a_control_outside_every_subject_is_reported_as_the_control_when_the_body_also_fails() {
    let scratch = Scratch::new("control-and-body-unentered");
    let fake = runner([failing_at(CONSTRUCT), failing_at(CONSTRUCT), passed()]);
    let error = run(&fake, &check(), &[subject()], &scratch).expect_err("no record");
    assert!(matches!(
        error,
        AdapterError::Incomplete {
            role: Role::Control,
            ..
        }
    ));
}

#[test]
fn a_control_with_a_later_mismatch_outside_the_subject_is_an_error_after_a_subject_step() {
    // The control enters the subject at step 0 and matches. A later step, at the constructor, mismatches. The control rule
    // is per step (O76): that mismatch did not enter the subject, so the control is an error. A causal rule would count it,
    // because it comes after the subject step, so this test pins the per-step control rule.
    let scratch = Scratch::new("control-later-mismatch");
    let control = Ok(result(
        Outcome::Exited { code: 0 },
        report_with_steps(
            "failed",
            NONCE,
            &[ENQUEUE, CONSTRUCT],
            &[("matched", &[ENQUEUE]), ("mismatched", &[CONSTRUCT])],
        ),
    ));
    let fake = runner([passed(), control, passed()]);
    let error = run(&fake, &check(), &[subject()], &scratch).expect_err("no record");
    match error {
        AdapterError::Incomplete { role, reason } => {
            assert_eq!(role, Role::Control);
            assert_eq!(reason, CONTROL_OUTSIDE_SUBJECTS);
        }
        other => panic!("expected an incomplete control, got {other}"),
    }
}

/// A runner that changes a file in the snapshot after its first run, as a host-side edit during a check would.
struct Tamper<'a> {
    inner: &'a FakeRunner,
    snapshot: PathBuf,
    calls: Cell<usize>,
}

impl Runner for Tamper<'_> {
    fn availability(&self) -> Result<(), Unavailable> {
        Ok(())
    }

    fn image_present(&self, _image: &ImageRef) -> Result<bool, RunError> {
        Ok(true)
    }

    fn run(&self, request: &RunRequest) -> Result<RunResult, RunError> {
        if self.calls.get() == 1 {
            fs::write(self.snapshot.join("edited.py"), "EDITED = 1\n").expect("edit");
        }
        self.calls.set(self.calls.get() + 1);
        self.inner.run(request)
    }
}

#[test]
fn a_snapshot_that_changes_during_the_check_makes_no_record() {
    let scratch = Scratch::new("tamper");
    let fake = runner([passed(), failed(), passed()]);
    let tamper = Tamper {
        inner: &fake,
        snapshot: scratch.snapshot().to_path_buf(),
        calls: Cell::new(0),
    };
    let result_id = RecordId::new("result-1").expect("id");
    let revision = revision();
    let inputs = RunInputs {
        purpose: hypertrial_adapters::Purpose::Base,
        result_id: &result_id,
        revision: &revision,
        package: "waiting_queue",
        nonce: NONCE,
        subjects: &[subject()],
    };
    let outcome = run_check(
        &tamper,
        &PythonHarness,
        IMAGE,
        scratch.snapshot(),
        scratch.work(),
        &check(),
        &inputs,
    );
    assert!(
        matches!(outcome, Err(AdapterError::Snapshot { .. })),
        "{outcome:?}"
    );
}

#[test]
fn at_changed_a_control_error_is_recorded_and_does_not_withhold_the_result() {
    let scratch = Scratch::new("changed-control-error");
    let fake = runner([passed(), errored(), passed()]);
    let record = run_as(&fake, &check(), &[subject()], &scratch, Purpose::Changed)
        .expect("the result is made")
        .result;
    assert_eq!(record.outcome, RunOutcome::Passed);
    assert_eq!(record.control_outcome, RunOutcome::Error);
    assert!(record.witness_reached);
}

#[test]
fn at_base_a_control_error_still_makes_no_record() {
    let scratch = Scratch::new("base-control-error");
    let fake = runner([passed(), errored(), passed()]);
    let error = run(&fake, &check(), &[subject()], &scratch).expect_err("no record");
    assert!(matches!(
        error,
        AdapterError::Incomplete {
            role: Role::Control,
            ..
        }
    ));
}

#[test]
fn at_changed_a_witness_error_is_recorded_as_not_reached() {
    let scratch = Scratch::new("changed-witness-error");
    let fake = runner([passed(), failed(), errored()]);
    let record = run_as(&fake, &check(), &[subject()], &scratch, Purpose::Changed)
        .expect("the result is made")
        .result;
    assert_eq!(record.outcome, RunOutcome::Passed);
    assert!(!record.witness_reached);
}

#[test]
fn at_changed_a_failing_control_outside_the_subjects_is_recorded_not_withheld() {
    let scratch = Scratch::new("changed-control-outside");
    let other = Symbol::new("waiting_queue.queue.WaitingQueue.dequeue").expect("symbol");
    let fake = runner([passed(), failed(), passed()]);
    let record = run_as(&fake, &check(), &[other], &scratch, Purpose::Changed)
        .expect("the result is made")
        .result;
    assert_eq!(record.control_outcome, RunOutcome::Failed);
    assert!(!record.counts_as_evidence());
    let scratch = Scratch::new("base-control-outside");
    let fake = runner([passed(), failed(), passed()]);
    let error = run(
        &fake,
        &check(),
        &[Symbol::new("waiting_queue.queue.WaitingQueue.dequeue").expect("symbol")],
        &scratch,
    )
    .expect_err("at base the same control withholds the result");
    assert!(matches!(
        error,
        AdapterError::Incomplete {
            role: Role::Control,
            ..
        }
    ));
}

#[test]
fn at_changed_a_failing_body_counts_wherever_its_mismatch_is() {
    let scratch = Scratch::new("changed-body-outside");
    let fake = runner([failed_outside(), passed(), passed()]);
    let record = run_as(&fake, &check(), &[subject()], &scratch, Purpose::Changed)
        .expect("the result is made")
        .result;
    assert_eq!(record.outcome, RunOutcome::Failed);
    let scratch = Scratch::new("base-body-outside");
    let fake = runner([failed_outside(), passed(), passed()]);
    let error = run(&fake, &check(), &[subject()], &scratch)
        .expect_err("at base it is not a failed result");
    assert!(matches!(
        error,
        AdapterError::Incomplete {
            role: Role::Body,
            ..
        }
    ));
}

#[test]
fn a_subject_is_entered_when_one_of_its_members_is() {
    let scratch = Scratch::new("member-subject");
    let class = Symbol::new("waiting_queue.queue.WaitingQueue").expect("symbol");
    let fake = runner([passed(), failed(), passed()]);
    let record = run(&fake, &check(), std::slice::from_ref(&class), &scratch)
        .expect("the control's mismatch entered a member of the class")
        .result;
    assert!(record.coverage.gaps().is_empty());
    assert_eq!(record.correspondence, Correspondence::Tested);
    assert!(record.witness_reached);
}

#[test]
fn the_log_records_the_purpose_and_its_format() {
    let scratch = Scratch::new("log-purpose");
    let fake = runner([passed(), passed(), passed()]);
    let run = run_as(&fake, &check(), &[subject()], &scratch, Purpose::Changed).expect("runs");
    let log: serde_json::Value = serde_json::from_slice(&run.log).expect("the log is JSON");
    assert_eq!(log["format"], "hypertrial-adapter-log/2");
    assert_eq!(log["purpose"], "changed");
}

#[test]
fn a_shared_receipt_preserves_python_evidence_and_tracks_changed_inputs() {
    use hypertrial_adapters::checker::{Checker, Pins, PythonTrace};
    let scratch = Scratch::new("receipt");
    let fake = runner([passed(), failed(), passed()]);
    let check = check();
    let observed = PythonTrace {
        image: IMAGE,
        snapshot: scratch.snapshot(),
        work: scratch.work(),
        check: &check,
        inputs: RunInputs {
            purpose: Purpose::Base,
            result_id: &RecordId::new("result-1").unwrap(),
            revision: &revision(),
            package: "waiting_queue",
            nonce: NONCE,
            subjects: &[subject()],
        },
    }
    .execute(&fake)
    .unwrap();
    let reference = run(
        &runner([passed(), failed(), passed()]),
        &check,
        &[subject()],
        &Scratch::new("native"),
    )
    .unwrap();
    assert_eq!(&reference, observed.evidence());
    let receipt = observed.receipt();
    let value = serde_json::to_value(receipt).unwrap();
    assert_eq!(value["artifact"], "source");
    assert_eq!(value["correspondence"], "tested");
    assert_eq!(
        value["evidence_sha256"],
        reference.result.log_digest.to_string()
    );
    assert!(!value.to_string().contains(NONCE));
    let mut pins: Pins = serde_json::from_value(value["pins"].clone()).unwrap();
    assert!(receipt.changed_inputs(&pins).is_empty());
    let assessment = observed.assess_inputs(&pins);
    assert!(assessment.inputs_match && assessment.evidence_matches);
    assert!(!assessment.runner_configuration_digest_present && !assessment.reusable);
    assert_eq!(value["freshness"], "unassessed");
    assert_eq!(pins["runner_configuration"], "unattested");
    for key in [
        "run.rs",
        "report.rs",
        "trace_file.rs",
        "harness.rs",
        "tree.rs",
        "adapter_interface",
        "dependency_lock",
        "runner_configuration",
    ] {
        let old = pins.insert(key.into(), "altered".to_owned()).unwrap();
        assert_eq!(receipt.changed_inputs(&pins), [key]);
        pins.insert(key.into(), old);
    }
    pins.insert("image".into(), "different".into());
    pins.remove("checker");
    pins.insert("assumption".into(), "new".into());
    let assessment = observed.assess_inputs(&pins);
    assert_eq!(assessment.added, ["assumption"]);
    assert_eq!(assessment.missing, ["checker"]);
    assert_eq!(assessment.changed, ["image"]);
    assert!(!assessment.inputs_match && assessment.evidence_matches && !assessment.reusable);
    assert_eq!(
        receipt.changed_inputs(&pins),
        ["assumption", "checker", "image"]
    );
    assert_eq!(
        receipt.digest().unwrap(),
        hypertrial_contracts::Digest::of_bytes(&serde_json_canonicalizer::to_vec(&value).unwrap())
    );
}

#[test]
fn a_changed_run_may_record_a_bad_control_but_the_receipt_must_say_so() {
    use hypertrial_adapters::checker::{Checker, Job, NativeEvidence, PythonTrace};
    let scratch = Scratch::new("bad-control");
    let observed = Job::Python(PythonTrace {
        image: IMAGE,
        snapshot: scratch.snapshot(),
        work: scratch.work(),
        check: &check(),
        inputs: RunInputs {
            purpose: Purpose::Changed,
            result_id: &RecordId::new("result-1").unwrap(),
            revision: &revision(),
            package: "waiting_queue",
            nonce: NONCE,
            subjects: &[subject()],
        },
    })
    .execute(&runner([passed(), passed(), passed()]))
    .unwrap();
    let value = serde_json::to_value(observed.receipt()).unwrap();
    assert_eq!(value["control_outcome"], "passed");
    let NativeEvidence::Python(run) = observed.evidence() else {
        panic!("expected Python evidence")
    };
    assert!(!run.result.counts_as_evidence());
}
