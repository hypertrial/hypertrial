//! Isolated, bounded execution of generated Go traces for one selected package.
//!
//! Evidence is advisory and assumes a cooperative target. Go target code shares
//! the test process and can forge its output. Coverage is function-level, not a
//! proof that a particular source statement or implementation satisfies a claim.
use crate::go_trace::{
    GoAllowlist, GoCall, GoExpectation, GoStep, GoTrace, generate_go_trace, validate_go_package,
};
use hypertrial_contracts::{Digest, RunOutcome};
use hypertrial_runner::{ImageRef, Limits, Outcome, RunRequest, Runner, log_digest};
use serde::Serialize;
use std::{fmt, fs, path::Path, time::Duration};

const SCRIPT: &str = r#"set -eu
cd "/snapshot/$1"
test "$(go env GOOS GOARCH CGO_ENABLED GOPROXY GOWORK GOTOOLCHAIN | tr '\n' ' ')" = 'linux arm64 0 off off local '
test "$(id -u)" = 65534
go list -deps -mod=readonly -f '{{if not .Standard}}{{if .Module}}{{if .Module.Main}}{{.Dir}}{{else}}EXTERNAL{{end}}{{else}}EXTERNAL{{end}}{{end}}' . > /scratch/dependencies || exit 71
while IFS= read -r dependency; do
  case "$dependency" in ''|/snapshot|/snapshot/*) ;; *) exit 72 ;; esac
done < /scratch/dependencies
start=$(cut -d' ' -f1 /proc/uptime 2>/dev/null || true)
go test -vet=off -p 2 -mod=readonly -overlay=/inputs/overlay.json -covermode=atomic -coverpkg=. -c -o /scratch/check.test . || exit 73
end=$(cut -d' ' -f1 /proc/uptime 2>/dev/null || true)
cd /scratch
status=0
./check.test -test.run '^TestHypertrialGenerated$' -test.v -test.coverprofile=/scratch/trace.out > /scratch/trace.log 2>&1 || status=$?
cd "/snapshot/$1"
go tool cover -func=/scratch/trace.out > /scratch/functions
printf 'tool=%s\n' "$(go env GOVERSION)"
printf 'binary=%s\n' "$(sha256sum /scratch/check.test | cut -d' ' -f1)"
printf 'status=%s\n' "$status"
printf 'trace_begin\n'
cat /scratch/trace.log
printf 'trace_end\ncoverage_begin\n'
cat /scratch/functions
printf 'coverage_end\n'
# These advisory samples are outside the test report. They never qualify a role.
peak=$(cat /sys/fs/cgroup/memory.peak 2>/dev/null || true)
scratch=$(du -sk /scratch 2>/dev/null | cut -f1 || true)
printf 'hypertrial_resources %s %s %s %s\n' "$start" "$end" "$peak" "$scratch" >&2
"#;
const OUTPUT_LIMIT: usize = 1024 * 1024;

/// Inputs to a three-role check. The caller establishes the allowlist and runner pin.
pub struct GoCheckRequest<'a> {
    /// Pinned root module snapshot.
    pub snapshot: &'a Path,
    /// Content digest of the entire snapshot.
    pub snapshot_digest: Digest,
    /// Package directory relative to the snapshot root. Empty selects the root package.
    pub directory: &'a str,
    /// The reviewed allowed operations and sentinels for this snapshot.
    pub allowlist: &'a GoAllowlist,
    /// Allowed subject operation, either `function` or `Receiver.method`.
    pub subject: &'a str,
    /// Passing behavior trace.
    pub body: &'a GoTrace,
    /// Reachability witness expected to pass.
    pub witness: &'a GoTrace,
    /// Control trace expected to fail at its subject call.
    pub control: &'a GoTrace,
    /// Zero-based control step that must produce the mismatch.
    pub control_step: usize,
    /// Exact generated mismatch text, without the `step N: ` prefix.
    pub control_mismatch: &'a str,
    /// Trusted local runner image ID, not a tag or repository digest.
    pub image_id: &'a str,
    /// Expected `go env GOVERSION` value.
    pub toolchain: &'a str,
    /// Caller-established identity digest for the runner configuration.
    pub runner_digest: Digest,
}

/// The bounded evidence of one role.
#[derive(Debug, Clone, Serialize)]
pub struct GoRoleEvidence {
    /// `body`, `witness`, or `control`.
    pub role: &'static str,
    /// Generated in-package test source digest.
    pub source_digest: Digest,
    /// Compiled Go test executable digest.
    pub binary_digest: Digest,
    /// Runner log digest, covering stdout, stderr and truncation flags.
    pub log_digest: Digest,
    /// Bounded captured standard output, including test and coverage output.
    pub stdout: String,
    /// Bounded captured standard error.
    pub stderr: String,
    /// Runner-observed duration in milliseconds.
    pub duration_ms: u128,
}

/// A generated check failure at a directly called subject.
#[derive(Debug, Clone, Serialize)]
pub struct GoMismatch {
    /// Zero-based generated trace step.
    pub step: usize,
    /// The generated expectation which failed.
    pub detail: String,
}

/// Versioned observation returned only if all three roles qualify.
#[derive(Debug, Clone, Serialize)]
pub struct GoCheckEvidence {
    /// Evidence format, `hypertrial-go-check/1`.
    pub format: &'static str,
    /// Pinned source snapshot.
    pub snapshot_digest: Digest,
    /// Package directory relative to the module root.
    pub directory: String,
    /// Digest of the root module file.
    pub module_digest: Digest,
    /// Pinned local image ID.
    pub image_id: String,
    /// Go version independently reported by every role.
    pub toolchain: String,
    /// Caller-supplied runner configuration identity.
    pub runner_digest: Digest,
    /// Digest of the fixed shell harness and overlay.
    pub harness_digest: Digest,
    /// Digest of the reviewed allowlist.
    pub allowlist_digest: Digest,
    /// Exact subject used for coverage and trace validation.
    pub subject: String,
    /// Expected control mismatch step.
    pub control_step: usize,
    /// Expected control mismatch text.
    pub control_mismatch: String,
    /// The qualifying body result.
    pub body_outcome: RunOutcome,
    /// The sole subject-call mismatch when the body failed.
    pub body_mismatch: Option<GoMismatch>,
    /// Evidence for body, witness and control, in that order.
    pub roles: Vec<GoRoleEvidence>,
}

/// A check which could not produce complete qualifying evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoCheckError {
    /// Stage or role at which the check stopped.
    pub stage: &'static str,
    /// Short explanation without target output.
    pub reason: String,
}
impl fmt::Display for GoCheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.stage, self.reason)
    }
}
impl std::error::Error for GoCheckError {}
fn error(stage: &'static str, reason: impl fmt::Display) -> GoCheckError {
    GoCheckError {
        stage,
        reason: reason.to_string(),
    }
}

fn operation(step: &GoStep) -> Option<String> {
    match step {
        GoStep::Call {
            call: GoCall::Function { name },
            ..
        } => Some(name.clone()),
        GoStep::Call {
            call:
                GoCall::Method {
                    receiver_type,
                    method,
                    ..
                },
            ..
        } => Some(format!("{receiver_type}.{method}")),
        _ => None,
    }
}

fn mismatch_on_subject(trace: &GoTrace, subject: &str, mismatch: &GoMismatch) -> bool {
    let Some(step @ GoStep::Call { returns, .. }) = trace.steps.get(mismatch.step) else {
        return false;
    };
    operation(step).as_deref() == Some(subject)
        && returns.iter().any(|r| {
            matches!(
                (&r.expect, mismatch.detail.as_str()),
                (GoExpectation::Equal { .. }, "value mismatch")
                    | (GoExpectation::ErrorNil, "expected nil error")
                    | (GoExpectation::ErrorAny, "expected error")
                    | (GoExpectation::ErrorIs { .. }, "unexpected error")
            )
        })
}

fn subject_call(trace: &GoTrace, subject: &str) -> bool {
    trace
        .steps
        .iter()
        .any(|step| operation(step).as_deref() == Some(subject))
}

/// Execute a check through the provided isolated runner. No model is called.
/// All execution failures, malformed outputs and incomplete controls are errors.
pub fn run_go_check(
    request: &GoCheckRequest<'_>,
    runner: &dyn Runner,
) -> Result<GoCheckEvidence, GoCheckError> {
    let fail = |reason| error("input", reason);
    if !matches!(ImageRef::parse(request.image_id), Ok(ImageRef::Id(_))) {
        return Err(fail("local image ID required"));
    }
    if request.toolchain.len() > 40
        || !request.toolchain.starts_with("go1.")
        || !request
            .toolchain
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.')
    {
        return Err(fail("invalid Go toolchain version"));
    }
    if !request.allowlist.operations.contains(request.subject)
        || !subject_call(request.body, request.subject)
        || !subject_call(request.witness, request.subject)
        || request
            .control
            .steps
            .get(request.control_step)
            .and_then(operation)
            .as_deref()
            != Some(request.subject)
    {
        return Err(fail(
            "each role must exercise the allowed subject; the control mismatch must be on that call",
        ));
    }
    if !mismatch_on_subject(
        request.control,
        request.subject,
        &GoMismatch {
            step: request.control_step,
            detail: request.control_mismatch.into(),
        },
    ) {
        return Err(fail(
            "control mismatch is not generated by the subject call",
        ));
    }
    let directory = request.directory;
    if !directory.is_empty()
        && directory.split('/').any(|part| {
            part.is_empty()
                || part.starts_with('_')
                || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
    {
        return Err(fail("invalid package directory"));
    }
    let module =
        fs::read(request.snapshot.join("go.mod")).map_err(|_| fail("root Go module required"))?;
    if request.snapshot.join("go.work").exists() {
        return Err(fail("Go workspaces are unsupported"));
    }
    let mut ancestor = request.snapshot.to_path_buf();
    for part in directory.split('/').filter(|part| !part.is_empty()) {
        ancestor.push(part);
        if ancestor.join("go.mod").exists() {
            return Err(fail("nested Go module is unsupported"));
        }
    }
    let package = validate_go_package(
        request.snapshot,
        Path::new(directory),
        request.snapshot_digest,
    )
    .map_err(|e| error("input", e))?;
    // The overlay adds this path to the package. Replacing an existing entry
    // could silently change the target's tests or its TestMain.
    match fs::symlink_metadata(request.snapshot.join(directory).join("trace_test.go")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Ok(_) => {
            return Err(fail(
                "generated test overlay conflicts with an existing target entry",
            ));
        }
        Err(e) => return Err(error("input", e)),
    }

    let allowlist_bytes =
        serde_json::to_vec(&(&request.allowlist.operations, &request.allowlist.sentinels))
            .map_err(|e| error("input", e))?;
    let prefix = if directory.is_empty() {
        "/snapshot".to_owned()
    } else {
        format!("/snapshot/{directory}")
    };
    let mut replacements = std::collections::BTreeMap::new();
    replacements.insert(format!("{prefix}/trace_test.go"), "/inputs/trace_test.go");
    for entry in fs::read_dir(request.snapshot.join(directory)).map_err(|e| error("input", e))? {
        let entry = entry.map_err(|e| error("input", e))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| fail("invalid package filename"))?;
        if name.ends_with("_test.go") {
            if !entry.file_type().map_err(|e| error("input", e))?.is_file() {
                return Err(fail("unsafe target test"));
            }
            replacements.insert(format!("{prefix}/{name}"), "/inputs/suppressed_test.go");
        }
    }
    let overlay = serde_json::to_vec(&serde_json::json!({"Replace": replacements}))
        .map_err(|e| error("input", e))?;
    let suppressed = format!("package {}\n", package.name());
    let harness_digest = Digest::of_bytes(
        &[
            SCRIPT.as_bytes(),
            b"\n",
            &overlay,
            b"\n",
            suppressed.as_bytes(),
        ]
        .concat(),
    );
    let mut roles = Vec::new();
    let mut body_mismatch = None;
    for (role, trace) in [
        ("body", request.body),
        ("witness", request.witness),
        ("control", request.control),
    ] {
        let source =
            generate_go_trace(trace, request.allowlist, &package).map_err(|e| error(role, e))?;
        let temp = tempfile::tempdir().map_err(|e| error(role, e))?;
        for (name, bytes) in [
            ("run.sh", SCRIPT.as_bytes()),
            ("overlay.json", overlay.as_slice()),
            ("suppressed_test.go", suppressed.as_bytes()),
            ("trace_test.go", source.as_bytes()),
        ] {
            fs::write(temp.path().join(name), bytes).map_err(|e| error(role, e))?;
        }
        let run = RunRequest::new(
            request.image_id,
            vec!["/bin/sh".into(), "/inputs/run.sh".into(), directory.into()],
            request.snapshot,
        )
        .and_then(|r| r.with_inputs(temp.path()))
        .map_err(|e| error(role, e))?
        .with_limits(
            Limits::new(Duration::from_secs(300), 3072, 2, 128, 1536, 1024 * 1024)
                .map_err(|e| error(role, e))?,
        );
        if crate::snapshot_digest(request.snapshot).map_err(|e| error(role, e))?
            != request.snapshot_digest
        {
            return Err(error(role, "snapshot changed before run"));
        }
        let output = runner.run(&run).map_err(|e| error(role, e))?;
        if crate::snapshot_digest(request.snapshot).map_err(|e| error(role, e))?
            != request.snapshot_digest
        {
            return Err(error(role, "snapshot changed during run"));
        }
        if output.image_id != request.image_id
            || output.stdout_truncated
            || output.stderr_truncated
            || output.stdout.len() > OUTPUT_LIMIT
            || output.stderr.len() > OUTPUT_LIMIT
            || output.log_digest != log_digest(&output.stdout, false, &output.stderr, false)
        {
            return Err(error(role, "runner output, image, log or limits invalid"));
        }
        match output.outcome {
            Outcome::Exited { code: 0 } => {}
            Outcome::Exited { code: 71 } => {
                return Err(error(role, "offline dependency listing failed"));
            }
            Outcome::Exited { code: 72 } => {
                return Err(error(role, "dependency outside the main module"));
            }
            Outcome::Exited { code: 73 } => return Err(error(role, "offline test build failed")),
            _ => return Err(error(role, "runner did not complete successfully")),
        }
        let stdout =
            std::str::from_utf8(&output.stdout).map_err(|_| error(role, "non-UTF-8 output"))?;
        let stderr =
            std::str::from_utf8(&output.stderr).map_err(|_| error(role, "non-UTF-8 output"))?;
        let (binary_digest, mismatch) = validate_report(stdout, request, role)?;
        if role == "body" {
            body_mismatch = mismatch;
        }
        roles.push(GoRoleEvidence {
            role,
            source_digest: Digest::of_bytes(source.as_bytes()),
            binary_digest,
            log_digest: output.log_digest,
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
            duration_ms: output.duration.as_millis(),
        });
    }
    Ok(GoCheckEvidence {
        format: "hypertrial-go-check/1",
        snapshot_digest: request.snapshot_digest,
        directory: directory.into(),
        module_digest: Digest::of_bytes(&module),
        image_id: request.image_id.into(),
        toolchain: request.toolchain.into(),
        runner_digest: request.runner_digest,
        harness_digest,
        allowlist_digest: Digest::of_bytes(&allowlist_bytes),
        subject: request.subject.into(),
        control_step: request.control_step,
        control_mismatch: request.control_mismatch.into(),
        body_outcome: if body_mismatch.is_some() {
            RunOutcome::Failed
        } else {
            RunOutcome::Passed
        },
        body_mismatch,
        roles,
    })
}

fn validate_report(
    stdout: &str,
    request: &GoCheckRequest<'_>,
    role: &'static str,
) -> Result<(Digest, Option<GoMismatch>), GoCheckError> {
    let invalid = || error(role, "malformed or unqualified test report");
    let mut lines = stdout.lines();
    if lines.next().and_then(|s| s.strip_prefix("tool=")) != Some(request.toolchain) {
        return Err(invalid());
    }
    let binary = lines
        .next()
        .and_then(|s| s.strip_prefix("binary="))
        .and_then(|s| Digest::from_hex(s).ok())
        .ok_or_else(invalid)?;
    let status = lines.next().ok_or_else(invalid)?;
    if !matches!(status, "status=0" | "status=1")
        || (role == "control" && status != "status=1")
        || (role == "witness" && status != "status=0")
        || lines.next() != Some("trace_begin")
    {
        return Err(invalid());
    }
    let all: Vec<_> = lines.collect();
    let trace_end: Vec<_> = all
        .iter()
        .enumerate()
        .filter(|(_, l)| **l == "trace_end")
        .map(|(i, _)| i)
        .collect();
    let coverage_end: Vec<_> = all
        .iter()
        .enumerate()
        .filter(|(_, l)| **l == "coverage_end")
        .map(|(i, _)| i)
        .collect();
    if trace_end.len() != 1
        || coverage_end.len() != 1
        || coverage_end[0] + 1 != all.len()
        || all.get(trace_end[0] + 1) != Some(&"coverage_begin")
        || trace_end[0] + 1 >= coverage_end[0]
    {
        return Err(invalid());
    }
    let trace = &all[..trace_end[0]];
    let outcome = if status == "status=1" {
        "--- FAIL: TestHypertrialGenerated "
    } else {
        "--- PASS: TestHypertrialGenerated "
    };
    if trace.iter().filter(|l| l.starts_with(outcome)).count() != 1 {
        return Err(invalid());
    }
    let mismatches: Vec<_> = trace
        .iter()
        .filter_map(|line| {
            let (_, rest) = line.trim().split_once("trace_test.go:")?;
            let (line_no, message) = rest.split_once(": ")?;
            if line_no.is_empty() || !line_no.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            message.starts_with("step ").then_some(message)
        })
        .collect();
    let mismatch = if status == "status=1" {
        if mismatches.len() != 1 {
            return Err(invalid());
        }
        let (step, detail) = mismatches[0]
            .strip_prefix("step ")
            .and_then(|s| s.split_once(": "))
            .ok_or_else(invalid)?;
        let item = GoMismatch {
            step: step.parse().map_err(|_| invalid())?,
            detail: detail.to_owned(),
        };
        let appropriate = if role == "control" {
            item.step == request.control_step
                && item.detail == request.control_mismatch
                && mismatch_on_subject(request.control, request.subject, &item)
        } else {
            mismatch_on_subject(request.body, request.subject, &item)
        };
        if !appropriate {
            return Err(invalid());
        }
        Some(item)
    } else {
        if !mismatches.is_empty() {
            return Err(invalid());
        }
        None
    };
    let function = request.subject.rsplit('.').next().ok_or_else(invalid)?;
    let matching: Vec<_> = all[trace_end[0] + 2..coverage_end[0]]
        .iter()
        .filter_map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            if fields.len() != 3 || fields[1] != function || !fields[0].contains(".go:") {
                return None;
            }
            let (path, line) = fields[0].strip_suffix(':')?.rsplit_once(':')?;
            if line.is_empty() || !line.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            if !request.directory.is_empty() {
                let (parent, _) = path.rsplit_once('/')?;
                if parent != request.directory
                    && !parent.ends_with(&format!("/{}", request.directory))
                {
                    return None;
                }
            }
            fields[2]
                .strip_suffix('%')
                .and_then(|n| n.parse::<f64>().ok())
        })
        .collect();
    if matching.len() != 1
        || !matching[0].is_finite()
        || !(0.0 < matching[0] && matching[0] <= 100.0)
    {
        return Err(invalid());
    }
    Ok((binary, mismatch))
}
