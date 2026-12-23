//! Running one check: the body, the failing control and the witness, each in its own container, mapped to one
//! [`CheckResult`] and the log that backs it.

use crate::error::{AdapterError, Role};
use crate::harness::Harness;
use crate::report::{self, RunVerdict};
use crate::stub::{STUB_LOG_FORMAT, Stub, StubInputs, StubRun, StubVerdict};
use crate::trace_file;
use crate::tree::snapshot_digest;
use hypertrial_contracts::{
    Artifact, Check, CheckResult, Common, Correspondence, Coverage, CoverageDegree, Digest, Method,
    Provenance, RecordId, Revision, RunOutcome, Symbol, Trace,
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
pub const LOG_FORMAT: &str = "hypertrial-adapter-log/2";

/// Why a normal run is made. A build, and a check of a revision with no base, are `Base`. A revise at the changed
/// revision, and a check of a revision that has a base, are `Changed`, where the rules of O92 apply: the control and the
/// witness never withhold the result, a failing body counts wherever its mismatch is, and a value with no form, or an
/// attribute or field missing from an object that exists, is a mismatch rather than a gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// A run at a revision the claim is judged against as it stands: a build, or a check with no base.
    Base,
    /// A run at a revision with a base, judged as a change (O92).
    Changed,
}

impl Purpose {
    /// The name the trace document, the log and the report carry: `base` or `changed`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Changed => "changed",
        }
    }
}

/// What the caller supplies besides the check: the identity of the result record, the target package, the nonce, the
/// purpose of the runs and the subject symbols the claim is about.
#[derive(Debug, Clone, Copy)]
pub struct RunInputs<'a> {
    /// Why the runs are made. Recorded in the trace document and in the log.
    pub purpose: Purpose,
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

/// What the runs of one check share: where they run, the package and nonce, and the stub a stubbed check puts in place.
struct Session<'a> {
    runner: &'a dyn Runner,
    harness: &'a dyn Harness,
    image: &'a str,
    snapshot: &'a Path,
    work: &'a Path,
    package: &'a str,
    nonce: &'a str,
    purpose: Purpose,
    stub: Option<&'a Stub>,
}

impl Session<'_> {
    /// One run of `trace`: its document staged, the container run, and the verdict on what the harness reported.
    fn run(&self, role: Role, trace: &Trace) -> Result<RunRecord, AdapterError> {
        let document = match self.stub {
            None => trace_file::encode(self.package, trace, self.purpose)?,
            Some(stub) => trace_file::encode_stubbed(self.package, trace, self.purpose, stub)?,
        };
        let directory = stage(self.work, role, self.harness, &document)?;
        let request = request(
            self.image,
            self.harness,
            self.snapshot,
            &directory,
            self.nonce,
        )?;
        let result = self
            .runner
            .run(&request)
            .map_err(|error| AdapterError::Runner { role, error })?;
        let verdict = report::judge(&result, self.nonce, self.harness.pinned_sha256(), self.stub);
        Ok(RunRecord {
            role,
            trace_digest: Digest::of_bytes(&document),
            captured: captured(&result, self.nonce),
            result,
            verdict,
        })
    }
}

/// The error for a run whose verdict is `error`, with the harness's reason.
fn incomplete(role: Role, verdict: &RunVerdict) -> AdapterError {
    AdapterError::Incomplete {
        role,
        reason: verdict
            .reason
            .clone()
            .unwrap_or_else(|| "the harness gave no reason".to_owned()),
    }
}

/// Refuses a harness whose bytes are not the pinned bytes.
fn check_pin(harness: &dyn Harness) -> Result<(), AdapterError> {
    let actual = Digest::of_bytes(harness.source()).to_string();
    if actual != harness.pinned_sha256() {
        return Err(AdapterError::HarnessNotPinned {
            pinned: harness.pinned_sha256(),
            actual,
        });
    }
    Ok(())
}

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

/// The reason a control is refused when its failing step entered no subject (O76). The text is the reason of
/// [`AdapterError::Incomplete`] with role `control`, and it is public so that the orchestration tests name the same text.
pub const CONTROL_OUTSIDE_SUBJECTS: &str =
    "its mismatch is at a step that entered no subject of the check";

/// The reason a body is refused when no mismatch is at or after the first step that entered a subject (O76). The text is
/// the reason of [`AdapterError::Incomplete`] with role `body`, and it is public so that the orchestration tests name the
/// same text.
pub const BODY_BEFORE_SUBJECT: &str = "its mismatch is before the first step that entered a subject of the check, or no step entered one";

/// Runs `check` against the snapshot at `snapshot` in `image`, staging its inputs in `work`, and returns its result.
///
/// `work` must be an existing directory the caller owns; the crate writes three subdirectories into it and nowhere
/// else. The three runs use the same harness: the body first, then the failing control and the witness.
///
/// A check makes a record only when all three runs finish with a verdict, and its failing runs are about the subject: a
/// failing control has a mismatch at a step that entered a subject (the control rule, per step), and a failing body has a
/// mismatch at or after the first step that entered a subject (the body rule, causal). The two rules differ on purpose:
/// the control must fail at the claim's own step, while the body may fail at a later step that a subject's bad state
/// reached. A run the runner cannot finish fails the check with [`AdapterError::Runner`]; a run whose harness reports
/// `error`, or a control or body that fails under its rule, fails it with [`AdapterError::Incomplete`]; a snapshot that
/// changes during the check fails it with [`AdapterError::Snapshot`]. No record is made in any case, since a check that
/// ends in an error has not run.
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
    check_pin(harness)?;
    let snapshot_tree = snapshot_digest(snapshot)?;

    let session = Session {
        runner,
        harness,
        image,
        snapshot,
        work,
        package: inputs.package,
        nonce: inputs.nonce,
        purpose: inputs.purpose,
        stub: None,
    };
    // At `changed` (O92) an error of the control or the witness is recorded, not an incomplete check: the control and the
    // witness never withhold the result. A runner that cannot run stops the check at every purpose.
    let changed = inputs.purpose == Purpose::Changed;
    let mut runs = Vec::with_capacity(3);
    for (role, trace) in [
        (Role::Body, &check.body),
        (Role::Control, &check.failing_control),
        (Role::Witness, &check.witness),
    ] {
        let run = session.run(role, trace)?;
        if run.verdict.outcome == RunOutcome::Error && (role == Role::Body || !changed) {
            return Err(incomplete(role, &run.verdict));
        }
        runs.push(run);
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
    // The control rule (O76): a failing control counts only when a step that mismatched entered a subject. Its failure must
    // be at the claim's own step, so the rule is per step. At `changed` it never withholds the result (O92).
    if !changed
        && control.verdict.outcome == RunOutcome::Failed
        && !mismatch_entered_subject(&control.verdict, inputs.subjects)
    {
        return Err(AdapterError::Incomplete {
            role: Role::Control,
            reason: CONTROL_OUTSIDE_SUBJECTS.to_owned(),
        });
    }
    // The body rule (O76): a failing body counts only when a mismatch is at or after the first step that entered a
    // subject. Steps run in order in one process, so a mismatch can surface after the subject ran. At `changed` a failing
    // body counts wherever its mismatch is, and need not enter a subject (O92).
    if !changed
        && body.verdict.outcome == RunOutcome::Failed
        && !body_mismatch_counts(&body.verdict, inputs.subjects)
    {
        return Err(AdapterError::Incomplete {
            role: Role::Body,
            reason: BODY_BEFORE_SUBJECT.to_owned(),
        });
    }
    let reached = body.verdict.reached.clone();
    let mut gaps: Vec<Symbol> = inputs
        .subjects
        .iter()
        .filter(|subject| !reached.iter().any(|symbol| symbol.is_within(subject)))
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
        && inputs.subjects.iter().any(|subject| {
            witness
                .verdict
                .reached
                .iter()
                .any(|symbol| symbol.is_within(subject))
        });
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

/// Runs the body of `check` with `inputs.stub` in place of its subject, and returns what the stub showed. The control and
/// the witness are not run: the caller pairs this result with the normal result of the same check at the same revision.
/// The `Killed` verdict has no entered-subject test on its failing body. The search pairs it with a normal result that is a
/// counting pass (O39), and it needs the stub to have been called at least once (`stub_calls > 0`). Other code that fails
/// after the stub ran is not separated from the stub's effect; this limit is stated in the crate's README under "Limits of
/// stubbed runs".
///
/// The verdict follows from the number of calls the stub received and the body's outcome; see [`StubVerdict`]. When the
/// harness cannot apply the stub, the verdict is [`StubVerdict::NotApplicable`]. A run that cannot give a verdict is an
/// error, and no [`StubRun`] is made. `work` is as for `run_check`: a directory the caller owns, in which the crate creates
/// `body/`, so a second stubbed run needs a fresh one.
pub fn run_check_stubbed(
    runner: &dyn Runner,
    harness: &dyn Harness,
    image: &str,
    snapshot: &Path,
    work: &Path,
    check: &Check,
    inputs: &StubInputs<'_>,
) -> Result<StubRun, AdapterError> {
    if check.method != Method::Trace {
        return Err(AdapterError::NotATraceCheck {
            method: check.method.as_str(),
        });
    }
    validate_nonce(inputs.nonce)?;
    inputs.stub.validate(inputs.package)?;
    check_pin(harness)?;
    let snapshot_tree = snapshot_digest(snapshot)?;

    let session = Session {
        runner,
        harness,
        image,
        snapshot,
        work,
        package: inputs.package,
        nonce: inputs.nonce,
        // A stubbed run is made only at the base: the search that asks for it judges the base's body (O39).
        purpose: Purpose::Base,
        stub: Some(inputs.stub),
    };
    let mut runs = Vec::with_capacity(1);
    let (verdict, body) = stub_verdict(&session, check, inputs.stub, &mut runs)?;

    // The same digest rule as `run_check`: a snapshot that changed during the run makes no run.
    if snapshot_digest(snapshot)? != snapshot_tree {
        return Err(AdapterError::Snapshot {
            detail: "the snapshot changed while the check ran".to_owned(),
        });
    }
    let log = stub_log_bytes(harness, inputs, &verdict, body, &snapshot_tree, &runs)?;
    Ok(StubRun {
        stub: inputs.stub.clone(),
        verdict,
        body,
        log,
        snapshot_digest: snapshot_tree,
    })
}

/// Runs the body of a stubbed check and reads its verdict. An error of the body is an error of the check, unless the
/// harness reports that it could not apply the stub. Returns the verdict and the body's outcome.
fn stub_verdict(
    session: &Session<'_>,
    check: &Check,
    stub: &Stub,
    runs: &mut Vec<RunRecord>,
) -> Result<(StubVerdict, RunOutcome), AdapterError> {
    let body = session.run(Role::Body, &check.body)?;
    if body.verdict.outcome == RunOutcome::Error && !body.verdict.not_applicable {
        return Err(incomplete(Role::Body, &body.verdict));
    }
    let outcome = body.verdict.outcome;
    let calls = body.verdict.stub_calls;
    let entered = body.verdict.reached.binary_search(&stub.subject).is_ok();
    let verdict = if body.verdict.not_applicable {
        StubVerdict::NotApplicable {
            reason: body.verdict.reason.clone().unwrap_or_default(),
        }
    } else if entered && calls == 0 {
        StubVerdict::NotApplicable {
            reason: format!(
                "{} was entered without a call to the stub, so the body reached the real code through a copy the stub does not replace, such as a re-export or a rebinding",
                stub.subject
            ),
        }
    } else if entered {
        StubVerdict::NotApplicable {
            reason: format!(
                "the body called the stub and also entered the real {} through a copy the stub does not replace, so the body's outcome mixes the two",
                stub.subject
            ),
        }
    } else if calls == 0 {
        StubVerdict::NotReached
    } else if outcome == RunOutcome::Passed {
        StubVerdict::Survives { stub_calls: calls }
    } else {
        StubVerdict::Killed { stub_calls: calls }
    };
    runs.push(body);
    Ok((verdict, outcome))
}

/// The log of a stubbed run: its own format, the stub, the harness digest, the verdict with its call count and reason,
/// the body's outcome, then the body run as a normal log records it. The body's report carries the stub's echo. Like the
/// normal log, it has no nonce and no durations.
fn stub_log_bytes(
    harness: &dyn Harness,
    inputs: &StubInputs<'_>,
    verdict: &StubVerdict,
    body: RunOutcome,
    snapshot: &Digest,
    runs: &[RunRecord],
) -> Result<Vec<u8>, AdapterError> {
    let verdict_record = match verdict {
        StubVerdict::Survives { stub_calls } | StubVerdict::Killed { stub_calls } => {
            json!({"name": verdict.name(), "stub_calls": stub_calls, "reason": null})
        }
        StubVerdict::NotApplicable { reason } => {
            json!({"name": verdict.name(), "stub_calls": 0, "reason": reason})
        }
        StubVerdict::NotReached => json!({"name": verdict.name(), "stub_calls": 0, "reason": null}),
    };
    let entries: Vec<Value> = runs.iter().map(run_entry).collect();
    let document = json!({
        "format": STUB_LOG_FORMAT,
        "revision": inputs.revision.as_str(),
        "package": inputs.package,
        "stub": {"kind": inputs.stub.kind.name(), "subject": inputs.stub.subject.as_str()},
        "harness": {"name": harness.name(), "sha256": harness.pinned_sha256()},
        "snapshot": {"tree_sha256": snapshot.to_string()},
        "verdict": verdict_record,
        "body": body.as_str(),
        "runs": entries,
    });
    serde_json_canonicalizer::to_vec(&document).map_err(|error| AdapterError::Log {
        detail: error.to_string(),
    })
}

/// The control's rule (O76): whether a step whose call or observation mismatched entered one of the subjects, in one of
/// the rounds that mismatched. A control that fails anywhere else, such as in setup, does not count: its failure must be
/// at the claim's own step.
fn mismatch_entered_subject(verdict: &RunVerdict, subjects: &[Symbol]) -> bool {
    verdict.steps.iter().any(|step| {
        step.mismatched
            && step
                .mismatch_reached
                .iter()
                .any(|symbol| subjects.iter().any(|subject| symbol.is_within(subject)))
    })
}

/// The body's rule (O76): whether a mismatch is at or after the first position at which a subject was entered. The items
/// run in order in one process, so a subject whose state a step left bad can show as a mismatch at a later step that
/// enters no subject. That mismatch is kept. A mismatch before any subject was entered (setup, or an expectation wrong
/// before the subject runs) says nothing about the subject, and a body that enters no subject has no such mismatch to
/// keep. The harness report cannot tell a later mismatch caused by other code after the subject ran from one caused by
/// the subject, so the rule attributes it to the subject.
fn body_mismatch_counts(verdict: &RunVerdict, subjects: &[Symbol]) -> bool {
    let first_entered = verdict
        .entered
        .iter()
        .filter(|(symbol, _)| subjects.iter().any(|subject| symbol.is_within(subject)))
        .map(|(_, position)| *position)
        .min();
    let last_mismatch = verdict
        .steps
        .iter()
        .filter_map(|step| step.last_mismatch)
        .max();
    matches!((first_entered, last_mismatch), (Some(first), Some(last)) if last >= first)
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
        "purpose": inputs.purpose.name(),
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
