//! The ports, their fakes, the journal and the run manifest, offline.

mod common;

use common::*;
use hypertrial_contracts::Purpose;
use hypertrial_contracts::{
    Artifact, Check, CheckResult, Common, Correspondence, Cost, Coverage, CoverageDegree, Digest,
    Method, RecordId, RelPath, RunOutcome, Text, Trace,
};
use hypertrial_contracts::{Call, CallStep, Expectation, Scalar, Step, Symbol, Value};
use hypertrial_orchestration::Error;
use hypertrial_orchestration::fake::{CounterIds, CounterNonce, FakeChecks, FakeModel, FixedClock};
use hypertrial_orchestration::ports::{
    CheckInputs, CheckOutcome, CheckRunError, CheckRunner, Clock, IdKind, IdSource, Included,
    ModelCallError, ModelCalls, ModelReply, ModelRequest, NonceSource, Part, RunEnvironment,
    Timestamp,
};
use hypertrial_orchestration::store::{RunCalls, RunManifest};
use hypertrial_repository::Snapshot;
use serde_json::json;
use std::fs;
use tempfile::TempDir;

fn reply(stage_cost: u64) -> ModelReply {
    ModelReply {
        value: json!({"claims": []}),
        call: RecordId::new("call-0001").expect("call"),
        model: Text::new("claude-haiku-5-5").expect("model"),
        cost: Cost::from_micro_dollars(stage_cost),
    }
}

fn request(stage: &str) -> ModelRequest {
    ModelRequest {
        call: call_id(1),
        stage: Text::new(stage).expect("stage"),
        prompt_version: Text::new("claims-stated-1").expect("prompt"),
        parts: vec![
            Part::Instruction("list the claims".to_owned()),
            Part::Record {
                id: RecordId::new("claim-0001").expect("id"),
                json: "{}".to_owned(),
            },
        ],
        schema: json!({"type": "object"}),
        max_output_tokens: 8192,
    }
}

#[test]
fn timestamps_have_one_shape_and_valid_fields() {
    assert!(Timestamp::new("2026-12-19T10:00:00Z").is_ok());
    for bad in [
        "2026-13-01T00:00:00Z",
        "2026-12-19 10:00:00Z",
        "2026-12-19T10:00:00+00:00",
        "2026-12-19T24:00:00Z",
        "2026-12-19T10:60:00Z",
        "26-12-19T10:00:00Z",
    ] {
        assert!(Timestamp::new(bad).is_err(), "accepted {bad}");
    }
    let clock = FixedClock(Timestamp::new("2026-12-19T10:00:00Z").expect("ts"));
    assert_eq!(clock.now().as_str(), "2026-12-19T10:00:00Z");
}

#[test]
fn counter_nonces_never_repeat_and_counter_ids_count_per_kind() {
    let nonces = CounterNonce::default();
    assert_ne!(nonces.next_nonce(), nonces.next_nonce());
    let ids = CounterIds::default();
    assert_eq!(
        ids.allocate(IdKind::Claim).expect("id").as_str(),
        "clm-0001"
    );
    assert_eq!(
        ids.allocate(IdKind::Claim).expect("id").as_str(),
        "clm-0002"
    );
    assert_eq!(
        ids.allocate(IdKind::Source).expect("id").as_str(),
        "src-0001"
    );
}

#[test]
fn fake_model_replies_by_stage_and_records_every_request() {
    let model = FakeModel::new();
    model.script("claims-stated", Ok(reply(12_345)));
    model.script(
        "edges",
        Err(ModelCallError::Refused {
            call: call_id(9),
            charged: Cost::from_micro_dollars(7),
        }),
    );

    let first = model
        .call(&request("claims-stated"))
        .expect("scripted reply");
    assert_eq!(first.cost, Cost::from_micro_dollars(12_345));
    assert_eq!(
        model.call(&request("edges")),
        Err(ModelCallError::Refused {
            call: call_id(1),
            charged: Cost::from_micro_dollars(7)
        })
    );
    assert!(
        matches!(
            model.call(&request("claims-stated")),
            Err(ModelCallError::Failed { .. })
        ),
        "a script is used once"
    );
    assert_eq!(model.requests().len(), 3);
    assert_eq!(model.requests()[0].parts.len(), 2);
    assert!(matches!(model.requests()[0].parts[0], Part::Instruction(_)));
}

#[test]
fn a_budget_stop_is_a_distinct_error_that_reports_spend() {
    let model = FakeModel::new();
    model.script(
        "claims-stated",
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(900),
        }),
    );
    assert_eq!(
        model.call(&request("claims-stated")),
        Err(ModelCallError::BudgetStop {
            spent: Cost::from_micro_dollars(900)
        })
    );
}

#[test]
fn a_reply_and_a_refusal_echo_the_call_of_the_request_whatever_the_script_held() {
    let model = FakeModel::new();
    model.script("claims-stated", Ok(reply(1)));
    model.script(
        "edges",
        Err(ModelCallError::Failed {
            call: call_id(42),
            charged: Cost::from_micro_dollars(3),
            reason: "the provider was overloaded",
        }),
    );

    let answered = model.call(&request("claims-stated")).expect("reply");
    assert_eq!(answered.call, call_id(1), "the reply echoes the request");
    assert_eq!(
        model.call(&request("edges")),
        Err(ModelCallError::Failed {
            call: call_id(1),
            charged: Cost::from_micro_dollars(3),
            reason: "the provider was overloaded",
        })
    );
}

#[test]
fn a_script_keyed_by_call_takes_that_call_before_a_stage_script() {
    let model = FakeModel::new();
    model.script("claims-stated", Ok(reply(100)));
    model.script_call(
        &call_id(2),
        Err(ModelCallError::Refused {
            call: call_id(2),
            charged: Cost::from_micro_dollars(5),
        }),
    );

    let mut second = request("claims-stated");
    second.call = call_id(2);
    assert_eq!(
        model.call(&second),
        Err(ModelCallError::Refused {
            call: call_id(2),
            charged: Cost::from_micro_dollars(5)
        }),
        "the call's own script is used first"
    );
    let first = model
        .call(&request("claims-stated"))
        .expect("the stage script is still queued");
    assert_eq!(first.cost, Cost::from_micro_dollars(100));
}

#[test]
fn the_worst_case_is_reported_without_a_send() {
    let model = FakeModel::new();
    assert_eq!(
        model.worst_case(&request("claims-stated")),
        Ok(Cost::from_micro_dollars(0)),
        "zero until one is set"
    );
    model.set_worst_case(Cost::from_micro_dollars(20_000));
    assert_eq!(
        model.worst_case(&request("claims-stated")),
        Ok(Cost::from_micro_dollars(20_000))
    );
    assert!(model.requests().is_empty(), "a worst case sends nothing");
}

fn check_for(id: &str) -> Check {
    let trace = Trace::new(vec![Step::Call(CallStep {
        call: Call {
            operation: Symbol::new("waiting_queue.WaitingQueue.enqueue").expect("symbol"),
            args: vec![Value::Scalar(Scalar::Null)],
        },
        save: None,
        expect: Expectation::Returns(Value::Scalar(Scalar::Null)),
        observations: Vec::new(),
    })])
    .expect("trace");
    Check {
        common: Common {
            id: RecordId::new(id).expect("id"),
            revision: revision(),
            provenance: hypertrial_contracts::Provenance::Engine,
        },
        method: Method::Trace,
        body: trace.clone(),
        failing_control: trace.clone(),
        witness: trace,
    }
}

fn outcome(check_id: &str, log: &[u8], log_digest: Digest) -> CheckOutcome {
    CheckOutcome {
        result: CheckResult {
            common: Common {
                id: RecordId::new(&format!("res-{check_id}")).expect("id"),
                revision: revision(),
                provenance: hypertrial_contracts::Provenance::Engine,
            },
            outcome: RunOutcome::Passed,
            control_outcome: RunOutcome::Failed,
            witness_reached: true,
            artifact: Artifact::Source,
            method: Method::Trace,
            coverage: Coverage::new(CoverageDegree::None, vec![subject()], Vec::new())
                .expect("coverage"),
            correspondence: Correspondence::Unknown,
            log_digest,
        },
        log: log.to_vec(),
    }
}

/// The subject the outcomes reach and the inputs ask about.
fn subject() -> Symbol {
    Symbol::new("waiting_queue.WaitingQueue.enqueue").expect("symbol")
}

fn environment() -> RunEnvironment {
    RunEnvironment {
        harness_sha256: Digest::of_bytes(b"harness"),
        image_id: "sha256:0000".to_owned(),
    }
}

#[test]
fn a_log_matches_its_result_only_when_the_stored_bytes_hash_to_log_digest() {
    let log = b"canonical log bytes";
    let matching = outcome("chk-0001", log, Digest::of_bytes(log));
    assert!(matching.log_matches_result());
    let other = outcome("chk-0001", b"other", Digest::of_bytes(log));
    assert!(!other.log_matches_result());
}

#[test]
fn fake_checks_count_runs_and_a_check_without_a_script_does_not_run() {
    let dir = TempDir::new().expect("dir");
    let source = dir.path().join("src");
    fs::create_dir_all(&source).expect("src");
    fs::write(source.join("a.py"), b"x = 1\n").expect("file");
    let snapshot = Snapshot::copy_directory(&source, &dir.path().join("snap")).expect("snapshot");

    let log = b"ran";
    let checks = FakeChecks::new(environment());
    checks.script(
        "chk-0001",
        Ok(outcome("chk-0001", log, Digest::of_bytes(log))),
    );
    let inputs = CheckInputs {
        result_id: RecordId::new("res-1").expect("id"),
        revision: revision(),
        nonce: "nonce-000000".to_owned(),
        subjects: Vec::new(),
        purpose: Purpose::Base,
    };
    let ran = checks
        .run_check(&snapshot, &check_for("chk-0001"), &inputs)
        .expect("scripted outcome");
    assert!(ran.log_matches_result());
    let not_run = checks.run_check(&snapshot, &check_for("chk-0002"), &inputs);
    assert!(matches!(not_run, Err(CheckRunError { .. })));
    assert_eq!(checks.calls(), 2);
    assert_eq!(checks.environment(), environment());
}

fn inputs_for(result_id: &str) -> CheckInputs {
    CheckInputs {
        result_id: RecordId::new(result_id).expect("id"),
        revision: revision(),
        nonce: "nonce-000000".to_owned(),
        subjects: vec![subject()],
        purpose: Purpose::Base,
    }
}

#[test]
fn an_outcome_is_refused_when_it_is_not_the_one_its_inputs_asked_for() {
    let log = b"canonical log bytes";
    let good = outcome("chk-0001", log, Digest::of_bytes(log));
    assert!(good.validate_against(&inputs_for("res-chk-0001")).is_ok());

    let wrong_id = good.validate_against(&inputs_for("res-chk-0002"));
    assert!(
        wrong_id.is_err_and(|mismatch| mismatch.reason.contains("not res-chk-0002")),
        "the id is checked"
    );

    let mut moved = outcome("chk-0001", log, Digest::of_bytes(log));
    moved.result.common.revision = other_revision();
    let wrong_revision = moved.validate_against(&inputs_for("res-chk-0001"));
    assert!(
        wrong_revision.is_err_and(|mismatch| mismatch.reason.contains("revision")),
        "the revision is checked"
    );

    let other_log = outcome("chk-0001", b"other bytes", Digest::of_bytes(log));
    let wrong_log = other_log.validate_against(&inputs_for("res-chk-0001"));
    assert!(
        wrong_log.is_err_and(|mismatch| mismatch.reason.contains("log_digest")),
        "the log is checked"
    );
}

#[test]
fn a_result_names_the_hash_of_its_stored_log_not_the_runner_digest() {
    let runner = hypertrial_runner::log_digest(b"out", false, b"err", false);
    let log = format!("{{\"stream_digest\":\"{runner}\"}}").into_bytes();
    let named_by_runner = outcome("chk-0001", &log, runner);
    assert!(!named_by_runner.log_matches_result());
    let named_by_log = outcome("chk-0001", &log, Digest::of_bytes(&log));
    assert!(named_by_log.log_matches_result());
}

#[test]
fn an_included_part_carries_the_digest_of_the_bytes_it_sends() {
    let dir = TempDir::new().expect("dir");
    let source = dir.path().join("src");
    fs::create_dir_all(&source).expect("src");
    fs::write(source.join("a.py"), b"x = 1\n").expect("file");
    let snapshot = Snapshot::copy_directory(&source, &dir.path().join("snap")).expect("snapshot");

    let text = snapshot.read_source("a.py", None).expect("read");
    let part = Included::from_source(&text);
    assert_eq!(part.bytes(), b"x = 1\n");
    assert_eq!(part.digest(), Digest::of_bytes(b"x = 1\n"));
    assert_eq!(part.path(), &text.path);
    assert_eq!(part.lines(), text.lines);

    let built = Included::new(RelPath::new("b.py").expect("path"), None, b"y".to_vec());
    assert_eq!(built.digest(), Digest::of_bytes(b"y"));
}

fn a_manifest() -> RunManifest {
    RunManifest {
        run: RecordId::new("run-0001").expect("run"),
        revision: revision(),
        package: Text::new("waiting_queue").expect("package"),
        build: Digest::of_bytes(b"build"),
        snapshot: Digest::of_bytes(b"snapshot"),
        network: Digest::of_bytes(b"network"),
        harness_sha256: Digest::of_bytes(b"harness"),
        image_id: "sha256:0000".to_owned(),
        models: vec![Text::new("claude-haiku-5-5").expect("model")],
        spent: Cost::parse("0.012345").expect("spent"),
        calls: RunCalls {
            attempted: 3,
            billed: 2,
            failed: 0,
        },
        search: "on:10".to_owned(),
        status: serde_json::json!({"search": {"status": "ran", "runs": 2}}),
    }
}

#[test]
fn a_run_manifest_round_trips_and_refuses_what_it_cannot_hold() {
    let manifest = a_manifest();
    let bytes = manifest.canonical_bytes().expect("canonical");
    assert_eq!(RunManifest::from_bytes(&bytes).expect("parse"), manifest);

    let empty_image = RunManifest {
        image_id: String::new(),
        ..a_manifest()
    };
    assert!(matches!(
        empty_image.canonical_bytes(),
        Err(Error::Encode { .. })
    ));
    let bad_search = RunManifest {
        search: "maybe".to_owned(),
        ..a_manifest()
    };
    assert!(matches!(
        bad_search.canonical_bytes(),
        Err(Error::Encode { .. })
    ));
    let unsorted = RunManifest {
        models: vec![
            Text::new("b-model").expect("model"),
            Text::new("a-model").expect("model"),
        ],
        ..a_manifest()
    };
    assert!(matches!(
        unsorted.canonical_bytes(),
        Err(Error::Encode { .. })
    ));
}

#[test]
fn a_run_manifest_with_spaces_in_its_json_is_refused() {
    let bytes = a_manifest().canonical_bytes().expect("canonical");
    let spaced = String::from_utf8(bytes).expect("utf8").replace(':', ": ");
    assert!(RunManifest::from_bytes(spaced.as_bytes()).is_err());
}

#[test]
fn the_store_is_an_id_source() {
    let (_dir, _state, store) = fresh();
    let source: &dyn IdSource = &store;
    assert_eq!(
        source.allocate(IdKind::Check).expect("id").as_str(),
        "chk-0001"
    );
}

#[test]
fn a_passing_outcome_that_reached_none_of_the_subjects_is_refused() {
    let log = b"canonical log bytes";
    let mut missed = outcome("chk-0001", log, Digest::of_bytes(log));
    missed.result.coverage =
        Coverage::new(CoverageDegree::Sampled, Vec::new(), Vec::new()).expect("coverage");
    let refused = missed.validate_against(&inputs_for("res-chk-0001"));
    assert!(
        refused.is_err_and(|mismatch| mismatch.reason.contains("none of the check's subjects")),
        "a verdict must reach one of the subjects it is about"
    );

    let mut errored = missed;
    errored.result.outcome = RunOutcome::Error;
    assert!(
        errored
            .validate_against(&inputs_for("res-chk-0001"))
            .is_ok(),
        "an errored run is refused by its outcome, not by its coverage"
    );
}

#[test]
fn at_changed_a_verdict_need_not_reach_a_subject_but_at_base_it_must_and_a_member_counts() {
    let log = b"canonical log bytes";
    let inputs = inputs_for("res-chk-0001");
    let mut missed = outcome("chk-0001", log, Digest::of_bytes(log));
    missed.result.coverage =
        Coverage::new(CoverageDegree::Sampled, Vec::new(), Vec::new()).expect("coverage");
    assert!(
        missed
            .validate_against_for(&inputs, Purpose::Changed)
            .is_ok(),
        "at changed a run need not enter a subject (O92)"
    );
    assert!(
        missed
            .validate_against_for(&inputs, Purpose::Base)
            .is_err_and(|mismatch| mismatch.reason.contains("none of the check's subjects")),
        "at base the verdict must reach a subject"
    );

    let member = Symbol::new(&format!("{}.member", inputs.subjects[0].as_str())).expect("symbol");
    let mut inside = outcome("chk-0001", log, Digest::of_bytes(log));
    inside.result.coverage =
        Coverage::new(CoverageDegree::Sampled, vec![member], Vec::new()).expect("coverage");
    assert!(
        inside.validate_against(&inputs).is_ok(),
        "a member of a subject enters it"
    );
}
