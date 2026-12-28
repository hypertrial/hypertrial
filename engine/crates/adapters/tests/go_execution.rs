use hypertrial_adapters::go_execution::{GoCheckRequest, run_go_check};
use hypertrial_adapters::go_trace::{
    GoAllowlist, GoCall, GoExpectation, GoReturn, GoStep, GoTrace, GoType, GoValue,
};
use hypertrial_contracts::Digest;
use hypertrial_runner::{FakeRunner, ImageRef, Outcome, RunResult, log_digest};
use std::{collections::BTreeMap, time::Duration};

const IMAGE: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const BINARY: &str = "1111111111111111111111111111111111111111111111111111111111111111";

struct InspectNestedRunner {
    calls: std::sync::Mutex<usize>,
}
impl hypertrial_runner::Runner for InspectNestedRunner {
    fn availability(&self) -> Result<(), hypertrial_runner::Unavailable> {
        Ok(())
    }
    fn image_present(&self, _: &ImageRef) -> Result<bool, hypertrial_runner::RunError> {
        Ok(true)
    }
    fn run(
        &self,
        request: &hypertrial_runner::RunRequest,
    ) -> Result<RunResult, hypertrial_runner::RunError> {
        assert_eq!(request.argv(), ["/bin/sh", "/inputs/run.sh", "pkg/queue"]);
        let inputs = request.inputs().unwrap();
        let overlay: serde_json::Value =
            serde_json::from_slice(&std::fs::read(inputs.join("overlay.json")).unwrap()).unwrap();
        assert_eq!(
            overlay["Replace"]["/snapshot/pkg/queue/trace_test.go"],
            "/inputs/trace_test.go"
        );
        assert_eq!(
            overlay["Replace"]["/snapshot/pkg/queue/existing_test.go"],
            "/inputs/suppressed_test.go"
        );
        assert_eq!(
            std::fs::read_to_string(inputs.join("suppressed_test.go")).unwrap(),
            "package queue\n"
        );
        let script = std::fs::read_to_string(inputs.join("run.sh")).unwrap();
        assert!(script.contains("go list -deps -mod=readonly"));
        assert!(script.contains("EXTERNAL"));
        let mut calls = self.calls.lock().unwrap();
        let role = ["body", "witness", "control"][*calls];
        *calls += 1;
        Ok(output(
            report(role).replace("queue/queue.go:9", "queue/pkg/queue/queue.go:9"),
        ))
    }
}

#[test]
fn nested_package_is_the_overlay_target_and_existing_tests_are_suppressed() {
    let dir = fixture();
    std::fs::create_dir_all(dir.path().join("pkg/queue")).unwrap();
    std::fs::copy(
        dir.path().join("queue.go"),
        dir.path().join("pkg/queue/queue.go"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("pkg/queue/existing_test.go"),
        "package queue\nfunc TestMain() {}\n",
    )
    .unwrap();
    let body = trace("body");
    let witness = trace("witness");
    let control = trace("control");
    let allowed = allowlist();
    let request = GoCheckRequest {
        snapshot: dir.path(),
        snapshot_digest: hypertrial_adapters::snapshot_digest(dir.path()).unwrap(),
        directory: "pkg/queue",
        allowlist: &allowed,
        subject: "queue.put",
        body: &body,
        witness: &witness,
        control: &control,
        control_step: 2,
        control_mismatch: "expected nil error",
        image_id: IMAGE,
        toolchain: "go1.27.4",
        runner_digest: Digest::of_bytes(b"runner"),
    };
    let runner = InspectNestedRunner {
        calls: std::sync::Mutex::new(0),
    };
    let result = run_go_check(&request, &runner).unwrap();
    assert_eq!(result.directory, "pkg/queue");
    assert_eq!(
        result.module_digest,
        Digest::of_bytes(include_bytes!("../go/fixture/go.mod"))
    );
    assert_eq!(*runner.calls.lock().unwrap(), 3);
}

#[test]
fn nested_package_refuses_wrong_scope_conflicts_and_foreign_coverage() {
    let dir = fixture();
    std::fs::create_dir_all(dir.path().join("pkg/queue")).unwrap();
    std::fs::copy(
        dir.path().join("queue.go"),
        dir.path().join("pkg/queue/queue.go"),
    )
    .unwrap();
    let body = trace("body");
    let witness = trace("witness");
    let control = trace("control");
    let allowed = allowlist();
    let mut request = GoCheckRequest {
        snapshot: dir.path(),
        snapshot_digest: hypertrial_adapters::snapshot_digest(dir.path()).unwrap(),
        directory: "../queue",
        allowlist: &allowed,
        subject: "queue.put",
        body: &body,
        witness: &witness,
        control: &control,
        control_step: 2,
        control_mismatch: "expected nil error",
        image_id: IMAGE,
        toolchain: "go1.27.4",
        runner_digest: Digest::of_bytes(b"runner"),
    };
    let runner = FakeRunner::new().with_image(ImageRef::parse(IMAGE).unwrap());
    assert!(run_go_check(&request, &runner).is_err());
    request.directory = "pkg/queue";
    std::fs::write(dir.path().join("pkg/queue/go.mod"), "module other\n").unwrap();
    request.snapshot_digest = hypertrial_adapters::snapshot_digest(dir.path()).unwrap();
    assert!(run_go_check(&request, &runner).is_err());
    std::fs::remove_file(dir.path().join("pkg/queue/go.mod")).unwrap();
    std::fs::write(dir.path().join("go.work"), "go 1.27\n").unwrap();
    request.snapshot_digest = hypertrial_adapters::snapshot_digest(dir.path()).unwrap();
    assert!(run_go_check(&request, &runner).is_err());
    std::fs::remove_file(dir.path().join("go.work")).unwrap();
    std::fs::write(
        dir.path().join("pkg/queue/trace_test.go"),
        "package queue\n",
    )
    .unwrap();
    request.snapshot_digest = hypertrial_adapters::snapshot_digest(dir.path()).unwrap();
    assert!(run_go_check(&request, &runner).is_err());
    assert!(runner.requests().is_empty());
    std::fs::remove_file(dir.path().join("pkg/queue/trace_test.go")).unwrap();
    request.snapshot_digest = hypertrial_adapters::snapshot_digest(dir.path()).unwrap();
    runner.push_result(Ok(output(report("body"))));
    let error = run_go_check(&request, &runner).unwrap_err();
    assert_eq!(error.stage, "body");
    assert_eq!(runner.requests().len(), 1);
}

fn trace(role: &str) -> GoTrace {
    let int = |n: i64| GoValue::Int {
        ty: "int".into(),
        value: n.to_string(),
    };
    let put = |n, expect| GoStep::Call {
        call: GoCall::Method {
            receiver: "q".into(),
            receiver_type: "queue".into(),
            pointer: false,
            method: "put".into(),
        },
        args: vec![int(n)],
        returns: vec![GoReturn { save: None, expect }],
    };
    let mut steps = vec![
        GoStep::Bind {
            name: "q".into(),
            value: GoValue::Struct {
                ty: "queue".into(),
                fields: BTreeMap::from([("limit".into(), int(1))]),
            },
        },
        put(7, GoExpectation::ErrorNil),
    ];
    if role != "witness" {
        steps.push(put(
            9,
            if role == "control" {
                GoExpectation::ErrorNil
            } else {
                GoExpectation::ErrorIs {
                    sentinel: "errFull".into(),
                }
            },
        ));
    }
    steps.push(GoStep::Assert {
        actual: GoValue::Field {
            name: "q".into(),
            field: "items".into(),
        },
        expected: GoValue::Slice {
            element: GoType::Scalar("int".into()),
            items: vec![int(7)],
        },
    });
    GoTrace {
        package: "queue".into(),
        steps,
    }
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("go.mod"),
        include_bytes!("../go/fixture/go.mod"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("queue.go"),
        include_bytes!("../go/fixture/queue.go"),
    )
    .unwrap();
    dir
}
fn allowlist() -> GoAllowlist {
    GoAllowlist {
        operations: ["queue.put".into()].into_iter().collect(),
        sentinels: ["errFull".into()].into_iter().collect(),
    }
}
fn report(role: &str) -> String {
    let (status, outcome, mismatch) = if role == "control" {
        (
            1,
            "FAIL",
            "    trace_test.go:20: step 2: expected nil error\n",
        )
    } else {
        (0, "PASS", "")
    };
    format!(
        "tool=go1.27.4\nbinary={BINARY}\nstatus={status}\ntrace_begin\n=== RUN   TestHypertrialGenerated\n{mismatch}--- {outcome}: TestHypertrialGenerated (0.00s)\n{outcome}\ntrace_end\ncoverage_begin\nqueue/queue.go:9: put 100.0%\ntotal: (statements) 100.0%\ncoverage_end\n"
    )
}
fn output(report: String) -> RunResult {
    let stdout = report.into_bytes();
    RunResult {
        outcome: Outcome::Exited { code: 0 },
        image_id: IMAGE.into(),
        log_digest: log_digest(&stdout, false, &[], false),
        stdout,
        stdout_truncated: false,
        stderr: vec![],
        stderr_truncated: false,
        duration: Duration::from_millis(3),
    }
}
fn run_with(
    reports: Vec<RunResult>,
) -> (
    Result<
        hypertrial_adapters::go_execution::GoCheckEvidence,
        hypertrial_adapters::go_execution::GoCheckError,
    >,
    usize,
) {
    let dir = fixture();
    let body = trace("body");
    let witness = trace("witness");
    let control = trace("control");
    let allowed = allowlist();
    let req = GoCheckRequest {
        snapshot: dir.path(),
        snapshot_digest: hypertrial_adapters::snapshot_digest(dir.path()).unwrap(),
        directory: "",
        allowlist: &allowed,
        subject: "queue.put",
        body: &body,
        witness: &witness,
        control: &control,
        control_step: 2,
        control_mismatch: "expected nil error",
        image_id: IMAGE,
        toolchain: "go1.27.4",
        runner_digest: Digest::of_bytes(b"runner"),
    };
    let runner = FakeRunner::new().with_image(ImageRef::parse(IMAGE).unwrap());
    for result in reports {
        runner.push_result(Ok(result));
    }
    use hypertrial_adapters::checker::Checker;
    let result = req.execute(&runner).map(|observation| {
        let receipt = serde_json::to_value(observation.receipt()).unwrap();
        let evidence = observation.evidence();
        let assessment = observation
            .assess_inputs(observation.receipt().pins())
            .unwrap();
        assert!(assessment.inputs_match && assessment.evidence_matches);
        assert!(!assessment.runner_configuration_digest_present && !assessment.reusable);
        let mut output_as_input = observation.receipt().pins().clone();
        output_as_input.insert("body_binary".into(), "untrusted".into());
        let assessment = observation.assess_inputs(&output_as_input).unwrap();
        assert_eq!(assessment.added, ["body_binary"]);
        assert!(!assessment.inputs_match && !assessment.reusable);
        assert_eq!(receipt["backend"], "go/1");
        assert_eq!(receipt["artifact"], "source");
        assert_eq!(receipt["coverage"], "sampled");
        assert_eq!(receipt["outcome"], evidence.body_outcome.as_str());
        assert_eq!(
            receipt["evidence_sha256"],
            Digest::of_bytes(&serde_json_canonicalizer::to_vec(evidence).unwrap()).to_string()
        );
        for role in &evidence.roles {
            assert_eq!(
                receipt["outputs"][format!("{}_binary", role.role)],
                role.binary_digest.to_string()
            );
        }
        observation.into_evidence()
    });
    (result, runner.requests().len())
}
fn standard() -> Vec<RunResult> {
    ["body", "witness", "control"]
        .into_iter()
        .map(|r| output(report(r)))
        .collect()
}

#[test]
fn successful_results_preserve_role_and_input_pins() {
    let (result, count) = run_with(standard());
    let evidence = result.unwrap();
    assert_eq!(count, 3);
    assert_eq!(
        evidence.roles.iter().map(|r| r.role).collect::<Vec<_>>(),
        ["body", "witness", "control"]
    );
    assert_eq!(evidence.control_step, 2);
    assert_ne!(
        evidence.roles[0].source_digest,
        evidence.roles[2].source_digest
    );
    assert_eq!(
        serde_json::to_value(evidence).unwrap()["format"],
        "hypertrial-go-check/1"
    );
}
#[test]
fn a_single_subject_call_mismatch_is_a_failed_body() {
    let mut runs = standard();
    let failed = report("control").replace("expected nil error", "unexpected error");
    runs[0] = output(failed.clone());
    let result = run_with(runs).0.unwrap();
    assert_eq!(
        result.body_outcome,
        hypertrial_contracts::RunOutcome::Failed
    );
    let mismatch = result.body_mismatch.unwrap();
    assert_eq!(
        (mismatch.step, mismatch.detail.as_str()),
        (2, "unexpected error")
    );
    for bad in [
        failed.replace("step 2", "step 0"),
        failed.replace("unexpected error", "expected nil error"),
        failed.replace("step 2", "step 22"),
    ] {
        let mut runs = standard();
        runs[0] = output(bad);
        assert!(run_with(runs).0.is_err());
    }
}
#[test]
fn refuses_bad_controls_missing_coverage_and_invalid_runner_logs() {
    let mutations: Vec<(&str, String)> = vec![
        (
            "control",
            report("control").replace("step 2: expected nil error", "step 1: expected nil error"),
        ),
        (
            "control",
            report("control").replace("expected nil error", "expected error"),
        ),
        ("control", report("control").replace("status=1", "status=0")),
        (
            "witness",
            report("witness").replace("put 100.0%", "put 0.0%"),
        ),
        ("body", report("body").replace("go1.27.4", "go1.27.3")),
        (
            "body",
            report("body").replace("coverage_end\n", "coverage_end\ncoverage_end\n"),
        ),
    ];
    for (role, replacement) in mutations {
        let mut runs = standard();
        let index = match role {
            "body" => 0,
            "witness" => 1,
            _ => 2,
        };
        runs[index] = output(replacement);
        let (result, _) = run_with(runs);
        assert!(result.is_err(), "{role}");
    }
    let mut runs = standard();
    runs[0].stdout_truncated = true;
    assert!(run_with(runs).0.is_err());
    let mut runs = standard();
    runs[0].image_id = format!("sha256:{}", "f".repeat(64));
    assert!(run_with(runs).0.is_err());
    let mut runs = standard();
    runs[0].log_digest = Digest::of_bytes(b"bad");
    assert!(run_with(runs).0.is_err());
    let mut runs = standard();
    runs[0].outcome = Outcome::TimedOut;
    assert!(run_with(runs).0.is_err());
}
#[test]
fn refuses_an_existing_overlay_path_before_dispatch() {
    for directory in [false, true] {
        let dir = fixture();
        let conflict = dir.path().join("trace_test.go");
        if directory {
            std::fs::create_dir(&conflict).unwrap();
        } else {
            std::fs::write(&conflict, "package queue\nfunc TestMain() {}\n").unwrap();
        }
        let body = trace("body");
        let witness = trace("witness");
        let control = trace("control");
        let allowed = allowlist();
        let req = GoCheckRequest {
            snapshot: dir.path(),
            snapshot_digest: hypertrial_adapters::snapshot_digest(dir.path()).unwrap(),
            directory: "",
            allowlist: &allowed,
            subject: "queue.put",
            body: &body,
            witness: &witness,
            control: &control,
            control_step: 2,
            control_mismatch: "expected nil error",
            image_id: IMAGE,
            toolchain: "go1.27.4",
            runner_digest: Digest::of_bytes(b"runner"),
        };
        let runner = FakeRunner::new().with_image(ImageRef::parse(IMAGE).unwrap());
        let error = run_go_check(&req, &runner).unwrap_err();
        assert_eq!(error.stage, "input");
        assert!(error.reason.contains("overlay conflicts"));
        assert!(runner.requests().is_empty());
    }
}
#[test]
fn refuses_stale_source_and_non_subject_control_before_execution() {
    let dir = fixture();
    let body = trace("body");
    let witness = trace("witness");
    let control = trace("control");
    let allowed = allowlist();
    let mut req = GoCheckRequest {
        snapshot: dir.path(),
        snapshot_digest: Digest::of_bytes(b"bad"),
        directory: "",
        allowlist: &allowed,
        subject: "queue.put",
        body: &body,
        witness: &witness,
        control: &control,
        control_step: 2,
        control_mismatch: "expected nil error",
        image_id: IMAGE,
        toolchain: "go1.27.4",
        runner_digest: Digest::of_bytes(b"runner"),
    };
    let runner = FakeRunner::new().with_image(ImageRef::parse(IMAGE).unwrap());
    assert!(run_go_check(&req, &runner).is_err());
    req.snapshot_digest = hypertrial_adapters::snapshot_digest(dir.path()).unwrap();
    req.control_step = 0;
    assert!(run_go_check(&req, &runner).is_err());
    assert!(runner.requests().is_empty());
}
#[test]
#[ignore = "requires pinned Go image and isolated Hypertrial runner"]
fn isolated_go_queue_body_witness_and_control() {
    let image = std::env::var("HYPERTRIAL_GO_IMAGE").unwrap();
    let dir = fixture();
    let body = trace("body");
    let witness = trace("witness");
    let control = trace("control");
    let allowed = allowlist();
    let req = GoCheckRequest {
        snapshot: dir.path(),
        snapshot_digest: hypertrial_adapters::snapshot_digest(dir.path()).unwrap(),
        directory: "",
        allowlist: &allowed,
        subject: "queue.put",
        body: &body,
        witness: &witness,
        control: &control,
        control_step: 2,
        control_mismatch: "expected nil error",
        image_id: &image,
        toolchain: "go1.27.4",
        runner_digest: Digest::of_bytes(b"isolated-test-runner"),
    };
    use hypertrial_adapters::checker::{Checker, Job, NativeEvidence};
    let good = Job::Go(&req)
        .execute(&hypertrial_runner::DockerRunner::new())
        .unwrap();
    let NativeEvidence::Go(evidence) = good.evidence() else {
        panic!("expected Go evidence")
    };
    assert_eq!(
        serde_json::to_value(good.receipt()).unwrap()["outcome"],
        "passed"
    );
    assert_eq!(evidence.roles.len(), 3);
    assert_ne!(evidence.roles[0].log_digest, evidence.roles[2].log_digest);
    let source = std::fs::read_to_string(dir.path().join("queue.go")).unwrap();
    std::fs::write(
        dir.path().join("queue.go"),
        source.replace("return errFull", "return errors.New(\"wrong\")"),
    )
    .unwrap();
    let changed = GoCheckRequest {
        snapshot_digest: hypertrial_adapters::snapshot_digest(dir.path()).unwrap(),
        directory: "",
        ..req
    };
    let bad = Job::Go(&changed)
        .execute(&hypertrial_runner::DockerRunner::new())
        .unwrap();
    assert_eq!(
        serde_json::to_value(bad.receipt()).unwrap()["outcome"],
        "failed"
    );
    let NativeEvidence::Go(failed) = bad.into_evidence() else {
        panic!("expected Go failure")
    };
    assert_eq!(
        failed.body_outcome,
        hypertrial_contracts::RunOutcome::Failed
    );
    assert_eq!(failed.body_mismatch.unwrap().step, 2);
}

#[test]
fn offline_failures_identify_the_stage_only_after_checking_the_log() {
    for (code, stage) in [
        (71, "offline dependency listing failed"),
        (72, "dependency outside the main module"),
        (73, "offline test build failed"),
    ] {
        let mut runs = standard();
        runs[0].outcome = Outcome::Exited { code };
        runs[0].stderr = b"private diagnostic".to_vec();
        let (held, calls) = run_with(runs.clone());
        assert_eq!(calls, 1);
        assert!(held.unwrap_err().reason.contains("log or limits invalid"));
        runs[0].log_digest = log_digest(&runs[0].stdout, false, &runs[0].stderr, false);
        let (held, calls) = run_with(runs);
        assert_eq!(calls, 1);
        assert_eq!(held.unwrap_err().reason, stage);
    }
}
