use hypertrial_adapters::existing_tests::{
    ExistingTestsRequest, PYTEST_HARNESS, PYTEST_SUITE_HARNESS, run_existing_pytests,
    valid_selection,
};
use hypertrial_contracts::Digest;
use hypertrial_runner::{
    FakeRunner, ImageRef, Outcome, RunError, RunRequest, RunResult, Runner, Unavailable, log_digest,
};
use std::time::Duration;

const IMAGE: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct TestRunner(FakeRunner, Digest);
impl Runner for TestRunner {
    fn configuration_digest(&self) -> Option<Digest> {
        Some(self.1)
    }
    fn availability(&self) -> Result<(), Unavailable> {
        self.0.availability()
    }
    fn image_present(&self, image: &ImageRef) -> Result<bool, RunError> {
        self.0.image_present(image)
    }
    fn run(&self, request: &RunRequest) -> Result<RunResult, RunError> {
        self.0.run(request)
    }
}

fn observe(
    report: &str,
) -> Result<
    hypertrial_adapters::existing_tests::ExistingTestsEvidence,
    hypertrial_adapters::existing_tests::ExistingTestsError,
> {
    let digest = Digest::of_bytes(b"test runner");
    let runner = TestRunner(
        FakeRunner::new().with_image(ImageRef::parse(IMAGE).unwrap()),
        digest,
    );
    let snapshot = tempfile::tempdir().unwrap();
    let stdout = report.as_bytes().to_vec();
    runner.0.push_result(Ok(RunResult {
        image_id: IMAGE.into(),
        outcome: Outcome::Exited { code: 0 },
        log_digest: log_digest(&stdout, false, &[], false),
        stdout,
        stderr: vec![],
        stdout_truncated: false,
        stderr_truncated: false,
        duration: Duration::ZERO,
    }));
    let ids = ["@all".to_owned()];
    let result = run_existing_pytests(
        &ExistingTestsRequest {
            snapshot: snapshot.path(),
            snapshot_digest: hypertrial_adapters::snapshot_digest(snapshot.path()).unwrap(),
            image_id: IMAGE,
            runner_digest: digest,
            test_ids: &ids,
        },
        &runner,
    );
    assert_eq!(
        runner.0.requests()[0].argv(),
        &["python3", "-I", "-B", "/inputs/pytest_suite_harness.py"]
    );
    result
}

#[test]
fn entire_suite_is_an_explicit_selection_and_keeps_its_harness_separate() {
    assert!(valid_selection(&["@all".into()], true));
    assert!(!valid_selection(&["@all".into()], false));
    assert!(!valid_selection(
        &["@all".into(), "test_x.py::test_y".into()],
        true
    ));
    assert_ne!(
        Digest::of_bytes(PYTEST_HARNESS),
        Digest::of_bytes(PYTEST_SUITE_HARNESS)
    );
    let evidence = observe(r#"{"format":"hypertrial-pytest/1","tests":[{"id":"tests/test_a.py::test_x[1-2]","outcome":"passed"},{"id":"tests/test_a.py::test_x[1-3]","outcome":"passed"}]}"#).unwrap();
    assert_eq!(evidence.tests.len(), 2);
    assert_eq!(
        evidence.harness_digest,
        Digest::of_bytes(PYTEST_SUITE_HARNESS)
    );
    assert_eq!(evidence.input_digest, Digest::of_bytes(br#"["@all"]"#));
}

#[test]
fn suite_report_refuses_missing_duplicate_and_invalid_results() {
    for report in [
        r#"{"format":"hypertrial-pytest/1","tests":[]}"#,
        r#"{"format":"hypertrial-pytest/1","tests":[{"id":"test_a.py::test_x[1]","outcome":"passed"},{"id":"test_a.py::test_x[1]","outcome":"passed"}]}"#,
        r#"{"format":"hypertrial-pytest/1","tests":[{"id":"../test_a.py::test_x","outcome":"passed"}]}"#,
        r#"{"format":"hypertrial-pytest/1","tests":[{"id":"test_a.py::test_x","outcome":"skipped"}]}"#,
        r#"{"format":"wrong","tests":[{"id":"test_a.py::test_x","outcome":"passed"}]}"#,
    ] {
        assert!(observe(report).is_err(), "{report}");
    }
}

#[test]
fn suite_receipts_accept_more_than_named_selection_limit_but_remain_bounded() {
    let report = |count| {
        let tests: Vec<_> = (0..count)
            .map(|index| serde_json::json!({"id":format!("test_a.py::test_x[{index}]"), "outcome":"passed"}))
            .collect();
        serde_json::json!({"format":"hypertrial-pytest/1", "tests":tests}).to_string()
    };
    assert_eq!(observe(&report(160)).unwrap().tests.len(), 160);
    assert!(observe(&report(4097)).is_err());
}
