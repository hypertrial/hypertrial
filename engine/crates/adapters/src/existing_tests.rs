//! An explicit, isolated observation of existing Python unittest cases.
//!
//! The target shares the interpreter with the harness, so its output requires
//! a cooperative target. No control or witness is inferred from existing tests.
use hypertrial_contracts::Digest;
use hypertrial_runner::{ImageRef, Limits, Outcome, RunRequest, Runner, log_digest};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt, fs, path::Path, time::Duration};

/// Fixed interpreter harness staged as data in the isolated runner.
pub const HARNESS: &[u8] = include_bytes!("unittest_harness.py");
/// Pytest harness, staged as data in the isolated runner.
pub const PYTEST_HARNESS: &[u8] = include_bytes!("pytest_harness.py");
const LIMIT: u64 = 1024 * 1024;
const MAX_TESTS: usize = 128;
const MAX_ID: usize = 256;

/// Inputs to an existing-test observation.
pub struct ExistingTestsRequest<'a> {
    /// The exported snapshot to check.
    pub snapshot: &'a Path,
    /// Digest obtained independently from the intended snapshot.
    pub snapshot_digest: Digest,
    /// Immutable local image identifier.
    pub image_id: &'a str,
    /// Independently supplied runner configuration digest.
    pub runner_digest: Digest,
    /// Unique unittest IDs, in execution order.
    pub test_ids: &'a [String],
}

/// One completed unittest case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestObservation {
    /// Exact unittest ID that was requested and executed.
    pub id: String,
    /// `passed` or `failed`.
    pub outcome: TestOutcome,
}

/// A complete unittest case outcome. Errors and skips are incomplete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestOutcome {
    /// The case completed without a failure.
    Passed,
    /// An assertion failed in the case.
    Failed,
}

/// Advisory evidence from exactly the requested unittest cases.
#[derive(Debug, Clone, Serialize)]
pub struct ExistingTestsEvidence {
    /// Versioned evidence format.
    pub format: &'static str,
    /// Hash of the checked snapshot.
    pub snapshot_digest: Digest,
    /// Image used to execute the harness.
    pub image_id: String,
    /// Identity of the selected runner configuration.
    pub runner_digest: Digest,
    /// Digest of the fixed harness source.
    pub harness_digest: Digest,
    /// Digest of the exact ordered JSON request.
    pub input_digest: Digest,
    /// Bounded runner log digest.
    pub log_digest: Digest,
    /// Completed cases in request order.
    pub tests: Vec<TestObservation>,
}

/// Input, execution or validation could not produce a complete observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingTestsError {
    /// Broad stage where the run stopped.
    pub stage: &'static str,
    /// Description without copying target output.
    pub reason: String,
}
impl fmt::Display for ExistingTestsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.stage, self.reason)
    }
}
impl std::error::Error for ExistingTestsError {}
fn err(stage: &'static str, reason: impl fmt::Display) -> ExistingTestsError {
    ExistingTestsError {
        stage,
        reason: reason.to_string(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HarnessReport {
    format: String,
    tests: Vec<TestObservation>,
}

fn valid_id(value: &str) -> bool {
    value.len() <= MAX_ID
        && value.split('.').count() >= 3
        && value.split('.').all(|part| {
            let mut bytes = part.bytes();
            bytes
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

/// Run selected cases once. Missing, skipped, errored or ambiguous cases are incomplete.
/// This observation grants no corroboration, approval, publication or blocking authority.
pub fn run_existing_tests(
    request: &ExistingTestsRequest<'_>,
    runner: &dyn Runner,
) -> Result<ExistingTestsEvidence, ExistingTestsError> {
    run_selected(request, runner, false)
}

/// Run explicitly selected pytest functions with the pinned runner image.
/// Parameterized IDs, skips, collection errors and incomplete executions are refused.
pub fn run_existing_pytests(
    request: &ExistingTestsRequest<'_>,
    runner: &dyn Runner,
) -> Result<ExistingTestsEvidence, ExistingTestsError> {
    run_selected(request, runner, true)
}

fn valid_pytest_id(value: &str) -> bool {
    if value.len() > MAX_ID {
        return false;
    }
    let mut parts = value.split("::");
    let Some(path) = parts.next() else {
        return false;
    };
    if !path.ends_with(".py")
        || path.starts_with('/')
        || !path.split('/').all(|p| {
            !p.is_empty()
                && p != "."
                && p != ".."
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
        })
    {
        return false;
    }
    let names: Vec<_> = parts.collect();
    !names.is_empty()
        && names.last().is_some_and(|n| n.starts_with("test_"))
        && names.iter().all(|part| {
            let mut bytes = part.bytes();
            bytes
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

fn run_selected(
    request: &ExistingTestsRequest<'_>,
    runner: &dyn Runner,
    pytest: bool,
) -> Result<ExistingTestsEvidence, ExistingTestsError> {
    if request.test_ids.is_empty()
        || request.test_ids.len() > MAX_TESTS
        || !request.test_ids.iter().all(|id| {
            if pytest {
                valid_pytest_id(id)
            } else {
                valid_id(id)
            }
        })
        || request.test_ids.iter().collect::<BTreeSet<_>>().len() != request.test_ids.len()
    {
        return Err(err(
            "input",
            "expected 1 to 128 unique explicit unittest IDs",
        ));
    }
    let image = ImageRef::parse(request.image_id).map_err(|e| err("input", e))?;
    if !matches!(image, ImageRef::Id(_)) {
        return Err(err("input", "a local image ID is required"));
    }
    if runner.configuration_digest() != Some(request.runner_digest) {
        return Err(err("input", "runner identity is unavailable or changed"));
    }
    if !runner.image_present(&image).map_err(|e| err("runner", e))? {
        return Err(err("runner", "local image unavailable"));
    }
    let snapshot = || crate::snapshot_digest(request.snapshot).map_err(|e| err("snapshot", e));
    if snapshot()? != request.snapshot_digest {
        return Err(err("snapshot", "snapshot pin changed"));
    }
    let input = serde_json::to_vec(request.test_ids).map_err(|e| err("input", e))?;
    let staging = tempfile::tempdir().map_err(|e| err("staging", e))?;
    let (filename, harness, report_format) = if pytest {
        ("pytest_harness.py", PYTEST_HARNESS, "hypertrial-pytest/1")
    } else {
        ("unittest_harness.py", HARNESS, "hypertrial-unittest/1")
    };
    fs::write(staging.path().join(filename), harness).map_err(|e| err("staging", e))?;
    let run = RunRequest::new(
        request.image_id,
        vec![
            "python3".into(),
            "-I".into(),
            "-B".into(),
            format!("/inputs/{filename}"),
        ],
        request.snapshot,
    )
    .and_then(|r| r.with_inputs(staging.path()))
    .map_err(|e| err("input", e))?
    .with_stdin(input.clone())
    .with_limits(
        Limits::new(Duration::from_secs(120), 1024, 2, 128, 384, LIMIT)
            .map_err(|e| err("input", e))?,
    );
    let output = runner.run(&run).map_err(|e| err("runner", e))?;
    if snapshot()? != request.snapshot_digest {
        return Err(err("snapshot", "snapshot changed during execution"));
    }
    if output.image_id != request.image_id
        || output.outcome != (Outcome::Exited { code: 0 })
        || output.stdout_truncated
        || output.stderr_truncated
        || output.stdout.len() as u64 > LIMIT
        || output.stderr.len() as u64 > LIMIT
        || !output.stderr.is_empty()
        || output.log_digest != log_digest(&output.stdout, false, &output.stderr, false)
    {
        return Err(err(
            "runner",
            "unavailable, incomplete or inconsistent runner output",
        ));
    }
    let report: HarnessReport =
        serde_json::from_slice(&output.stdout).map_err(|e| err("report", e))?;
    if report.format != report_format
        || report.tests.len() != request.test_ids.len()
        || report
            .tests
            .iter()
            .zip(request.test_ids)
            .any(|(got, expected)| &got.id != expected)
    {
        return Err(err(
            "report",
            "requested cases and observed cases do not match",
        ));
    }
    Ok(ExistingTestsEvidence {
        format: "hypertrial-existing-tests/1",
        snapshot_digest: request.snapshot_digest,
        image_id: request.image_id.to_owned(),
        runner_digest: request.runner_digest,
        harness_digest: Digest::of_bytes(harness),
        input_digest: Digest::of_bytes(&input),
        log_digest: output.log_digest,
        tests: report.tests,
    })
}
