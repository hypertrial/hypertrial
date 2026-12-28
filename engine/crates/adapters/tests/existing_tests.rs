use hypertrial_adapters::existing_tests::{ExistingTestsRequest, TestOutcome, run_existing_tests};
use hypertrial_contracts::Digest;
use hypertrial_runner::{
    FakeRunner, ImageRef, Outcome, RunError, RunRequest, RunResult, Runner, Unavailable, log_digest,
};
use std::{fs, time::Duration};

const IMAGE: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct PinnedFake {
    inner: FakeRunner,
    digest: Digest,
}
impl Runner for PinnedFake {
    fn configuration_digest(&self) -> Option<Digest> {
        Some(self.digest)
    }
    fn availability(&self) -> Result<(), Unavailable> {
        self.inner.availability()
    }
    fn image_present(&self, image: &ImageRef) -> Result<bool, RunError> {
        self.inner.image_present(image)
    }
    fn run(&self, request: &RunRequest) -> Result<RunResult, RunError> {
        self.inner.run(request)
    }
}
fn runner() -> PinnedFake {
    PinnedFake {
        inner: FakeRunner::new().with_image(ImageRef::parse(IMAGE).unwrap()),
        digest: Digest::of_bytes(b"fake runner"),
    }
}
fn output(report: &str) -> RunResult {
    let stdout = report.as_bytes().to_vec();
    RunResult {
        image_id: IMAGE.into(),
        outcome: Outcome::Exited { code: 0 },
        log_digest: log_digest(&stdout, false, &[], false),
        stdout,
        stderr: vec![],
        stdout_truncated: false,
        stderr_truncated: false,
        duration: Duration::ZERO,
    }
}
fn run(
    fake: &PinnedFake,
    ids: &[String],
    result: RunResult,
) -> Result<
    hypertrial_adapters::existing_tests::ExistingTestsEvidence,
    hypertrial_adapters::existing_tests::ExistingTestsError,
> {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("fixture.py"), "fixture\n").unwrap();
    fake.inner.push_result(Ok(result));
    run_existing_tests(
        &ExistingTestsRequest {
            snapshot: dir.path(),
            snapshot_digest: hypertrial_adapters::snapshot_digest(dir.path()).unwrap(),
            image_id: IMAGE,
            runner_digest: fake.digest,
            test_ids: ids,
        },
        fake,
    )
}
#[test]
fn complete_cases_preserve_order_and_failure_without_authority() {
    let fake = runner();
    let ids = vec![
        "test_queue.Queue.test_one".into(),
        "test_queue.Queue.test_two".into(),
    ];
    let observed = run(&fake, &ids, output(r#"{"format":"hypertrial-unittest/1","tests":[{"id":"test_queue.Queue.test_one","outcome":"passed"},{"id":"test_queue.Queue.test_two","outcome":"failed"}]}"#)).unwrap();
    assert_eq!(observed.tests[0].outcome, TestOutcome::Passed);
    assert_eq!(observed.tests[1].outcome, TestOutcome::Failed);
    let request = fake.inner.requests();
    assert_eq!(request.len(), 1);
    assert_eq!(
        request[0].argv(),
        &["python3", "-I", "-B", "/inputs/unittest_harness.py"]
    );
    assert_eq!(
        serde_json::from_slice::<Vec<String>>(request[0].stdin()).unwrap(),
        ids
    );
    assert_eq!(
        serde_json::to_value(observed).unwrap()["format"],
        "hypertrial-existing-tests/1"
    );
}
#[test]
fn rejects_bad_ids_and_runner_pins_before_execution() {
    let fake = runner();
    for ids in [
        vec![],
        vec!["a.B.test_one".into(), "a.B.test_one".into()],
        vec!["a.B.test;run".into()],
        vec![".B.test".into()],
    ] {
        assert!(run(&fake, &ids, output("{} ")).is_err());
    }
    assert!(fake.inner.requests().is_empty());
    let dir = tempfile::tempdir().unwrap();
    let ids = vec!["a.B.test_one".into()];
    let req = ExistingTestsRequest {
        snapshot: dir.path(),
        snapshot_digest: hypertrial_adapters::snapshot_digest(dir.path()).unwrap(),
        image_id: IMAGE,
        runner_digest: Digest::of_bytes(b"wrong"),
        test_ids: &ids,
    };
    assert!(run_existing_tests(&req, &fake).is_err());
    assert!(fake.inner.requests().is_empty());
}
#[test]
fn rejects_missing_extra_skipped_and_mismatched_case_reports() {
    let ids = vec!["a.B.test_one".into()];
    for report in [
        r#"{"format":"hypertrial-unittest/1","tests":[]}"#,
        r#"{"format":"hypertrial-unittest/1","tests":[{"id":"a.B.test_other","outcome":"passed"}]}"#,
        r#"{"format":"hypertrial-unittest/1","tests":[{"id":"a.B.test_one","outcome":"skipped"}]}"#,
        r#"{"format":"hypertrial-unittest/1","tests":[{"id":"a.B.test_one","outcome":"passed"},{"id":"a.B.test_one","outcome":"passed"}]}"#,
        r#"{"format":"hypertrial-unittest/1","tests":[{"id":"a.B.test_one","outcome":"passed"}],"extra":true}"#,
    ] {
        assert!(run(&runner(), &ids, output(report)).is_err(), "{report}");
    }
}
#[test]
fn rejects_truncation_process_failure_and_corrupted_log() {
    let ids = vec!["a.B.test_one".into()];
    let good =
        r#"{"format":"hypertrial-unittest/1","tests":[{"id":"a.B.test_one","outcome":"passed"}]}"#;
    let mut cases = vec![output(good), output(good), output(good), output(good)];
    cases[0].stdout_truncated = true;
    cases[1].outcome = Outcome::Exited { code: 1 };
    cases[2].log_digest = Digest::of_bytes(b"wrong");
    cases[3].stderr = b"warning".to_vec();
    for result in cases {
        assert!(run(&runner(), &ids, result).is_err());
    }
}

#[test]
#[ignore = "requires the pinned local Python image and isolated Hypertrial runner"]
fn synthetic_unittest_cases_run_only_in_the_vm() {
    let image = std::env::var("HYPERTRIAL_ADAPTERS_TEST_IMAGE").unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("test_queue.py"),
        r#"import unittest
class Queue(unittest.TestCase):
    def test_good(self): self.assertEqual(2 + 2, 4)
    def test_failure(self): self.assertEqual(2 + 2, 5)
    @unittest.skip('disabled')
    def test_skip(self): pass
    def test_error(self): import missing_nonexistent_module
    def test_generator(self): yield 3
    async def test_async(self): pass
    def test_return(self): return 3
    def setUp(self): pass
    test_external = unittest.TestCase.setUp
class AsyncQueue(unittest.IsolatedAsyncioTestCase):
    async def test_good(self): self.assertEqual(1, 1)
"#,
    )
    .unwrap();
    let runner = hypertrial_runner::DockerRunner::new();
    let digest = runner.configuration_digest().unwrap();
    let snapshot_digest = hypertrial_adapters::snapshot_digest(dir.path()).unwrap();
    let exercise = |ids: &[String]| {
        run_existing_tests(
            &ExistingTestsRequest {
                snapshot: dir.path(),
                snapshot_digest,
                image_id: &image,
                runner_digest: digest,
                test_ids: ids,
            },
            &runner,
        )
    };
    let ids = vec![
        "test_queue.Queue.test_good".into(),
        "test_queue.Queue.test_failure".into(),
    ];
    let evidence = exercise(&ids).unwrap();
    assert_eq!(evidence.tests[0].outcome, TestOutcome::Passed);
    assert_eq!(evidence.tests[1].outcome, TestOutcome::Failed);
    assert_eq!(
        exercise(&["test_queue.AsyncQueue.test_good".into()])
            .unwrap()
            .tests[0]
            .outcome,
        TestOutcome::Passed
    );
    for name in [
        "test_queue.Queue.test_skip",
        "test_queue.Queue.test_error",
        "missing_module.Queue.test_missing",
        "test_queue.Queue.test_generator",
        "test_queue.Queue.test_async",
        "test_queue.Queue.test_return",
        "test_queue.Queue.setUp",
        "unittest.TestCase.setUp",
        "test_queue.Queue.test_external",
    ] {
        assert!(exercise(&[name.to_string()]).is_err(), "{name}");
    }
}

#[test]
fn pytest_selection_is_bounded_and_rejects_paths_or_options() {
    use hypertrial_adapters::existing_tests::run_existing_pytests;
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("fixture.py"), "fixture\n").unwrap();
    let fake = runner();
    for id in [
        "/tmp/test_a.py::test_x",
        "../test_a.py::test_x",
        "tests/test_a.py::test_x[1]",
        "tests/test_a.py::--help",
        "tests/test_a.py",
        "tests/test_a.py::test_x::",
    ] {
        let ids = vec![id.to_string()];
        let req = ExistingTestsRequest {
            snapshot: dir.path(),
            snapshot_digest: hypertrial_adapters::snapshot_digest(dir.path()).unwrap(),
            image_id: IMAGE,
            runner_digest: fake.digest,
            test_ids: &ids,
        };
        assert!(run_existing_pytests(&req, &fake).is_err(), "{id}");
    }
    assert!(fake.inner.requests().is_empty());
    let ids = vec!["tests/unit/test_queue.py::test_capacity".to_string()];
    let req = ExistingTestsRequest {
        snapshot: dir.path(),
        snapshot_digest: hypertrial_adapters::snapshot_digest(dir.path()).unwrap(),
        image_id: IMAGE,
        runner_digest: fake.digest,
        test_ids: &ids,
    };
    fake.inner.push_result(Ok(output(r#"{"format":"hypertrial-pytest/1","tests":[{"id":"tests/unit/test_queue.py::test_capacity","outcome":"passed"}]}"#)));
    let evidence = run_existing_pytests(&req, &fake).unwrap();
    assert_eq!(evidence.tests[0].outcome, TestOutcome::Passed);
    assert_eq!(
        fake.inner.requests()[0].argv(),
        &["python3", "-I", "-B", "/inputs/pytest_harness.py"]
    );
}

#[test]
#[ignore = "requires the pinned local Python image and isolated Hypertrial runner"]
fn synthetic_pytest_assertions_and_incomplete_cases_run_only_in_the_vm() {
    use hypertrial_adapters::existing_tests::run_existing_pytests;
    let image = std::env::var("HYPERTRIAL_ADAPTERS_TEST_IMAGE").unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("test_queue.py"),
        r#"import pytest

def test_good(): assert 1 == 1
def test_failure(): assert 1 == 2
def test_error(): raise RuntimeError('not an assertion')
@pytest.mark.xfail(strict=True)
def test_strict_xpass(): pass
@pytest.mark.xfail
def test_xpass(): pass
@pytest.mark.xfail
def test_xfail(): assert False
@pytest.mark.skip(reason='disabled')
def test_skip(): pass
"#,
    )
    .unwrap();
    let runner = hypertrial_runner::DockerRunner::new();
    let digest = runner.configuration_digest().unwrap();
    let snapshot_digest = hypertrial_adapters::snapshot_digest(dir.path()).unwrap();
    let exercise = |ids: &[String]| {
        run_existing_pytests(
            &ExistingTestsRequest {
                snapshot: dir.path(),
                snapshot_digest,
                image_id: &image,
                runner_digest: digest,
                test_ids: ids,
            },
            &runner,
        )
    };
    let ids = vec![
        "test_queue.py::test_good".into(),
        "test_queue.py::test_failure".into(),
    ];
    let evidence = exercise(&ids).unwrap();
    assert_eq!(evidence.tests[0].outcome, TestOutcome::Passed);
    assert_eq!(evidence.tests[1].outcome, TestOutcome::Failed);
    for name in [
        "test_error",
        "test_strict_xpass",
        "test_xpass",
        "test_xfail",
        "test_skip",
    ] {
        assert!(
            exercise(&[format!("test_queue.py::{name}")]).is_err(),
            "{name}"
        );
    }
    fs::write(
        dir.path().join("conftest.py"),
        "def pytest_sessionfinish(session, exitstatus):\n    session.exitstatus = 0 if session.testsfailed else 1\n",
    ).unwrap();
    let changed_digest = hypertrial_adapters::snapshot_digest(dir.path()).unwrap();
    for name in ["test_good", "test_failure"] {
        let ids = vec![format!("test_queue.py::{name}")];
        assert!(
            run_existing_pytests(
                &ExistingTestsRequest {
                    snapshot: dir.path(),
                    snapshot_digest: changed_digest,
                    image_id: &image,
                    runner_digest: digest,
                    test_ids: &ids,
                },
                &runner,
            )
            .is_err(),
            "inconsistent session status for {name}"
        );
    }
}
