//! Running one check: the body, the failing control and the witness, each in its own container, mapped to one
//! [`CheckResult`] and the log that backs it.

use crate::error::{AdapterError, Role};
use crate::harness::Harness;
use crate::report::{self, RunVerdict};
use crate::trace_file;
use crate::tree::snapshot_digest;
use hypertrial_contracts::{
    Artifact, Check, CheckResult, Common, Correspondence, Coverage, CoverageDegree, Digest, Method,
    Provenance, RecordId, Revision, RunOutcome, Symbol,
};
use hypertrial_runner::{INPUTS_PATH, Limits, Outcome, RunRequest, RunResult, Runner};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The name the trace document is staged under. The harness reads it from the inputs directory.
const TRACE_FILE: &str = "trace.json";
/// The wall-clock limit of one run in the container. It is longer than the harness's own total limit, so the harness
/// reports a slow target before the runner kills it.
const RUN_TIMEOUT: Duration = Duration::from_secs(120);
/// Memory, CPUs, processes, scratch and output per stream for one run. The Python harness is small, and the target runs
/// inside the same limits as every other runner container.
const MEMORY_MIB: u64 = 1024;
const CPUS: u64 = 1;
const PROCESSES: u64 = 256;
const SCRATCH_MIB: u64 = 256;
const OUTPUT_BYTES: u64 = 1024 * 1024;
/// The format of the log's document.
pub const LOG_FORMAT: &str = "hypertrial-adapter-log/1";

/// What the caller supplies besides the check: the identity of the result record, the target package, the nonce and the
/// subject symbols the claim is about.
#[derive(Debug, Clone, Copy)]
pub struct RunInputs<'a> {
    /// The identifier of the result record to make.
    pub result_id: &'a RecordId,
    /// The target commit the snapshot was taken from. The result is made at this revision.
    pub revision: &'a Revision,
    /// The package the trace imports from the snapshot, such as `waiting_queue`.
    pub package: &'a str,
    /// A fresh nonce, 32 to 128 lowercase hexadecimal digits, that the report must carry. The caller generates it; this
    /// crate does not. It reaches the container on standard input, never in argv or the environment.
    pub nonce: &'a str,
    /// The symbols the claim is about. Each that the body run did not enter is a gap. The witness must enter one of them
    /// to count as reaching the case. When empty, correspondence is `unknown`, no gap is listed, and `witness_reached`
    /// is false.
    pub subjects: &'a [Symbol],
}

/// One check run to completion: its result record and the log whose digest the record carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRun {
    /// The result record.
    pub result: CheckResult,
    /// The log, as canonical JSON bytes. Its digest is `result.log_digest`. The caller stores it with the record.
    pub log: Vec<u8>,
    /// The digest of the snapshot tree the runs read, as [`snapshot_digest`](crate::snapshot_digest) defines it. The log
    /// records it too.
    pub snapshot_digest: Digest,
}

/// One finished run, with what the harness said about it.
struct RunRecord {
    role: Role,
    trace_digest: Digest,
    result: RunResult,
    captured: Captured,
    verdict: RunVerdict,
}

/// The digests the log keeps of a run's captured bytes. They are taken over the bytes with the nonce replaced by
/// `<nonce>`: the nonce is the only thing the harness writes that differs between runs of the same check.
struct Captured {
    stdout_sha256: Digest,
    stderr_sha256: Digest,
    log_digest: Digest,
}

/// The placeholder the nonce is replaced with in the captured bytes the log digests.
const NONCE_PLACEHOLDER: &[u8] = b"<nonce>";

fn captured(result: &RunResult, nonce: &str) -> Captured {
    let stdout = redact(&result.stdout, nonce);
    let stderr = redact(&result.stderr, nonce);
    Captured {
        stdout_sha256: Digest::of_bytes(&stdout),
        stderr_sha256: Digest::of_bytes(&stderr),
        log_digest: hypertrial_runner::log_digest(
            &stdout,
            result.stdout_truncated,
            &stderr,
            result.stderr_truncated,
        ),
    }
}

/// `bytes` with every occurrence of `nonce` replaced by the placeholder.
fn redact(bytes: &[u8], nonce: &str) -> Vec<u8> {
    let needle = nonce.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index..].starts_with(needle) {
            out.extend_from_slice(NONCE_PLACEHOLDER);
            index += needle.len();
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    out
}

/// Runs `check` against the snapshot at `snapshot` in `image`, staging its inputs in `work`, and returns its result.
///
/// `work` must be an existing directory the caller owns; the crate writes three subdirectories into it and nowhere
/// else. The three runs use the same harness: the body first, then the failing control and the witness.
///
/// A check makes a record only when all three runs finish with a verdict, and the control's failure enters a subject.
/// A run the runner cannot finish fails the check with [`AdapterError::Runner`]; a run whose harness reports `error`, or
/// a control that fails outside every subject, fails it with [`AdapterError::Incomplete`]; a snapshot that changes during
/// the check fails it with [`AdapterError::Snapshot`]. No record is made in any case, since a check that ends in an error
/// has not run.
pub fn run_check(
    runner: &dyn Runner,
    harness: &dyn Harness,
    image: &str,
    snapshot: &Path,
    work: &Path,
    check: &Check,
    inputs: &RunInputs<'_>,
) -> Result<CheckRun, AdapterError> {
    if check.method != Method::Trace {
        return Err(AdapterError::NotATraceCheck {
            method: check.method.as_str(),
        });
    }
    validate_nonce(inputs.nonce)?;
    let actual = Digest::of_bytes(harness.source()).to_string();
    if actual != harness.pinned_sha256() {
        return Err(AdapterError::HarnessNotPinned {
            pinned: harness.pinned_sha256(),
            actual,
        });
    }
    let snapshot_tree = snapshot_digest(snapshot)?;

    let mut runs = Vec::with_capacity(3);
    for (role, trace) in [
        (Role::Body, &check.body),
        (Role::Control, &check.failing_control),
        (Role::Witness, &check.witness),
    ] {
        let document = trace_file::encode(inputs.package, trace)?;
        let directory = stage(work, role, harness, &document)?;
        let request = request(image, harness, snapshot, &directory, inputs.nonce)?;
        let result = runner
            .run(&request)
            .map_err(|error| AdapterError::Runner { role, error })?;
        let verdict = report::judge(&result, inputs.nonce, harness.pinned_sha256());
        if verdict.outcome == RunOutcome::Error {
            return Err(AdapterError::Incomplete {
                role,
                reason: verdict
                    .reason
                    .unwrap_or_else(|| "the harness gave no reason".to_owned()),
            });
        }
        runs.push(RunRecord {
            role,
            trace_digest: Digest::of_bytes(&document),
            captured: captured(&result, inputs.nonce),
            result,
            verdict,
        });
    }

    // The runs read the snapshot through a read-only mount, so it cannot change under them. A host-side change during the
    // check is caught by digesting again: a changed snapshot makes no record.
    if snapshot_digest(snapshot)? != snapshot_tree {
        return Err(AdapterError::Snapshot {
            detail: "the snapshot changed while the check ran".to_owned(),
        });
    }

    let body = &runs[0];
    let control = &runs[1];
    let witness = &runs[2];
    if control.verdict.outcome == RunOutcome::Failed
        && !mismatch_entered_subject(&control.verdict, inputs.subjects)
    {
        return Err(AdapterError::Incomplete {
            role: Role::Control,
            reason: "its mismatch is at a step that entered no subject of the check".to_owned(),
        });
    }
    let reached = body.verdict.reached.clone();
    let mut gaps: Vec<Symbol> = inputs
        .subjects
        .iter()
        .filter(|subject| reached.binary_search(subject).is_err())
        .cloned()
        .collect();
    gaps.sort();
    gaps.dedup();
    let correspondence = if inputs.subjects.is_empty() {
        Correspondence::Unknown
    } else if gaps.is_empty() {
        Correspondence::Tested
    } else {
        Correspondence::Assumed
    };
    let degree = if reached.is_empty() {
        CoverageDegree::None
    } else {
        CoverageDegree::Sampled
    };
    let witness_reached = witness.verdict.outcome == RunOutcome::Passed
        && inputs
            .subjects
            .iter()
            .any(|subject| witness.verdict.reached.binary_search(subject).is_ok());
    let coverage = Coverage::new(degree, reached, gaps).map_err(|error| AdapterError::Record {
        detail: error.to_string(),
    })?;

    let log = log_bytes(harness, inputs, &snapshot_tree, &runs)?;
    let result = CheckResult {
        common: Common {
            id: inputs.result_id.clone(),
            revision: inputs.revision.clone(),
            provenance: Provenance::Engine,
        },
        outcome: body.verdict.outcome,
        control_outcome: control.verdict.outcome,
        witness_reached,
        artifact: Artifact::Source,
        method: Method::Trace,
        coverage,
        correspondence,
        log_digest: Digest::of_bytes(&log),
    };
    Ok(CheckRun {
        result,
        log,
        snapshot_digest: snapshot_tree,
    })
}

/// Whether a step whose expectation mismatched entered one of the subjects. A control that fails anywhere else, such as
/// in setup, does not count: its failure says nothing about the claim.
fn mismatch_entered_subject(verdict: &RunVerdict, subjects: &[Symbol]) -> bool {
    verdict.steps.iter().any(|step| {
        step.mismatched
            && subjects
                .iter()
                .any(|subject| step.reached.contains(subject))
    })
}

fn validate_nonce(nonce: &str) -> Result<(), AdapterError> {
    let valid = (32..=128).contains(&nonce.len())
        && nonce
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if valid {
        Ok(())
    } else {
        Err(AdapterError::InvalidInput {
            what: "nonce",
            reason: "a nonce is 32 to 128 lowercase hexadecimal digits",
        })
    }
}

/// Writes the harness and one trace into a new directory for `role`, and returns it.
fn stage(
    work: &Path,
    role: Role,
    harness: &dyn Harness,
    document: &[u8],
) -> Result<PathBuf, AdapterError> {
    let staging = |detail: io::Error| AdapterError::Staging {
        role,
        detail: detail.to_string(),
    };
    let directory = work.join(role.name());
    fs::create_dir(&directory).map_err(staging)?;
    write_new(&directory.join(harness.file_name()), harness.source()).map_err(staging)?;
    write_new(&directory.join(TRACE_FILE), document).map_err(staging)?;
    Ok(directory)
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)
}

/// The run request for one staged run: the harness command, the staged directory as read-only inputs, the nonce on
/// standard input, and fixed limits.
fn request(
    image: &str,
    harness: &dyn Harness,
    snapshot: &Path,
    directory: &Path,
    nonce: &str,
) -> Result<RunRequest, AdapterError> {
    let argv = harness.argv(
        &format!("{INPUTS_PATH}/{}", harness.file_name()),
        &format!("{INPUTS_PATH}/{TRACE_FILE}"),
    );
    let limits = Limits::new(
        RUN_TIMEOUT,
        MEMORY_MIB,
        CPUS,
        PROCESSES,
        SCRATCH_MIB,
        OUTPUT_BYTES,
    )?;
    Ok(RunRequest::new(image, argv, snapshot)?
        .with_inputs(directory)?
        .with_stdin(nonce.as_bytes().to_vec())
        .with_limits(limits))
}

/// The log: the harness, the snapshot tree and the image that ran, and for each run the trace's digest, the runner's facts,
/// the verdict and the report as the harness wrote it, without its nonce. Durations are left out. So two runs of the same
/// check on the same snapshot, harness and image give the same bytes, whatever nonce they used.
fn log_bytes(
    harness: &dyn Harness,
    inputs: &RunInputs<'_>,
    snapshot: &Digest,
    runs: &[RunRecord],
) -> Result<Vec<u8>, AdapterError> {
    let entries: Vec<Value> = runs.iter().map(run_entry).collect();
    let document = json!({
        "format": LOG_FORMAT,
        "result": inputs.result_id.as_str(),
        "revision": inputs.revision.as_str(),
        "package": inputs.package,
        "harness": {"name": harness.name(), "sha256": harness.pinned_sha256()},
        "snapshot": {"tree_sha256": snapshot.to_string()},
        "runs": entries,
    });
    serde_json_canonicalizer::to_vec(&document).map_err(|error| AdapterError::Log {
        detail: error.to_string(),
    })
}

fn run_entry(run: &RunRecord) -> Value {
    json!({
        "role": run.role.name(),
        "trace_sha256": run.trace_digest.to_string(),
        "image_id": run.result.image_id,
        "runner": {
            "outcome": outcome_text(run.result.outcome),
            "stdout_sha256": run.captured.stdout_sha256.to_string(),
            "stdout_truncated": run.result.stdout_truncated,
            "stderr_sha256": run.captured.stderr_sha256.to_string(),
            "stderr_truncated": run.result.stderr_truncated,
            "log_digest": run.captured.log_digest.to_string(),
        },
        "outcome": run.verdict.outcome.as_str(),
        "reason": run.verdict.reason,
        "report": run.verdict.report,
    })
}

fn outcome_text(outcome: Outcome) -> String {
    match outcome {
        Outcome::Exited { code } => format!("exited:{code}"),
        Outcome::TimedOut => "timed_out".to_owned(),
        Outcome::OutOfMemory => "out_of_memory".to_owned(),
        Outcome::OutputLimitExceeded => "output_limit_exceeded".to_owned(),
        _ => "unknown".to_owned(),
    }
}
