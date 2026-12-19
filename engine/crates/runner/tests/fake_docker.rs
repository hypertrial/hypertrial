//! Supervision tests against a stand-in `docker` program: a shell script that logs its arguments and behaves as each
//! test scripts it to. They exercise the real process handling (timeouts, output limits, stdin, cleanup, error
//! mapping) without a Docker daemon. They do not test what Docker does; the Docker-dependent tests do that.

#![cfg(unix)]

use hypertrial_runner::{
    DockerRunner, Limits, Outcome, RunError, RunRequest, RunResult, Runner, Unavailable, log_digest,
};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const IMAGE: &str =
    "python@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// A directory unique to one test, under the system temp directory.
fn scratch_dir(label: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "hypertrial-runner-supervision-{}-{label}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("create test directory");
    dir
}

/// A fake `docker` program. Each subcommand's behaviour is a shell snippet; every invocation is logged first, with
/// its arguments as given (including any `--context`).
struct Fake {
    program: PathBuf,
    log: PathBuf,
}

impl Fake {
    fn new(label: &str, info: &str, image: &str, run: &str, ps: &str) -> Self {
        let dir = scratch_dir(label);
        let log = dir.join("calls.log");
        let program = dir.join("docker");
        let script = format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> '{log}'\n\
             if [ \"$1\" = \"--context\" ]; then shift 2; fi\n\
             case \"$1\" in\n\
             info) {info} ;;\n\
             image) {image} ;;\n\
             run) {run} ;;\n\
             ps) {ps} ;;\n\
             kill|rm) exit 0 ;;\n\
             *) exit 0 ;;\n\
             esac\n\
             exit 0\n",
            log = log.display(),
        );
        fs::write(&program, script).expect("write fake docker");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755))
            .expect("make fake docker executable");
        Self { program, log }
    }

    /// A fake whose daemon answers, the image is present, the run does `run`, and the container is gone afterwards.
    fn running(label: &str, run: &str) -> Self {
        Self::new(label, "exit 0", "exit 0", run, "exit 0")
    }

    fn runner(&self) -> DockerRunner {
        DockerRunner::new().with_program(&self.program)
    }

    fn calls(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// The container name the run was started with, read from the logged `run` invocation.
    fn container_name(&self) -> String {
        let calls = self.calls();
        let line = calls
            .lines()
            .find(|line| line.starts_with("run "))
            .expect("the run was logged");
        let mut words = line.split(' ');
        while let Some(word) = words.next() {
            if word == "--name" {
                return words.next().unwrap_or_default().to_owned();
            }
        }
        panic!("no --name in the logged run: {line}");
    }
}

fn request(argv: &[&str], snapshot: &Path) -> RunRequest {
    RunRequest::new(
        IMAGE,
        argv.iter().map(|arg| (*arg).to_owned()).collect(),
        snapshot,
    )
    .expect("valid request")
}

fn limits(timeout: Duration, output_bytes: u64) -> Limits {
    Limits::new(timeout, 512, 1, 64, 64, output_bytes).expect("valid limits")
}

#[test]
fn a_finished_run_reports_its_exit_status_output_and_log_digest() {
    let fake = Fake::running("exit", "printf 'hello\\n'; printf 'warn\\n' >&2; exit 0");
    let snapshot = scratch_dir("snap-exit");
    let result = fake
        .runner()
        .run(&request(&["python3", "-c", "print(1)"], &snapshot))
        .expect("run finishes");
    assert_eq!(result.outcome, Outcome::Exited { code: 0 });
    assert_eq!(result.stdout, b"hello\n");
    assert_eq!(result.stderr, b"warn\n");
    assert!(!result.stdout_truncated && !result.stderr_truncated);
    assert_eq!(result.log_digest, log_digest(b"hello\n", b"warn\n"));
    let calls = fake.calls();
    assert!(calls.contains("run --rm --interactive"), "{calls}");
    assert!(calls.contains("--network none"), "{calls}");
    assert!(
        !calls.contains("kill --signal"),
        "a finished run is not killed: {calls}"
    );
}

#[test]
fn a_nonzero_exit_keeps_its_code() {
    let fake = Fake::running("nonzero", "exit 3");
    let snapshot = scratch_dir("snap-nonzero");
    let result = fake
        .runner()
        .run(&request(&["false"], &snapshot))
        .expect("run finishes");
    assert_eq!(result.outcome, Outcome::Exited { code: 3 });
}

#[test]
fn status_137_is_reported_as_out_of_memory() {
    let fake = Fake::running("oom", "exit 137");
    let snapshot = scratch_dir("snap-oom");
    let result = fake
        .runner()
        .run(&request(&["alloc"], &snapshot))
        .expect("run finishes");
    assert_eq!(result.outcome, Outcome::OutOfMemory);
}

#[test]
fn a_timeout_kills_the_container_and_confirms_its_removal() {
    let fake = Fake::running("timeout", "exec sleep 30");
    let snapshot = scratch_dir("snap-timeout");
    let request =
        request(&["sleep", "30"], &snapshot).with_limits(limits(Duration::from_secs(1), 1024));
    let started = Instant::now();
    let result: RunResult = fake.runner().run(&request).expect("timeout is a result");
    assert_eq!(result.outcome, Outcome::TimedOut);
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "the run was not stopped promptly"
    );
    let name = fake.container_name();
    assert!(name.starts_with("hypertrial-run-"), "{name}");
    let calls = fake.calls();
    assert!(
        calls.contains(&format!("kill --signal KILL {name}")),
        "{calls}"
    );
    assert!(calls.contains(&format!("rm -f {name}")), "{calls}");
    assert!(
        calls.contains(&format!("ps -aq --filter name=^{name}$")),
        "{calls}"
    );
}

#[test]
fn output_past_the_limit_stops_the_run_and_is_truncated() {
    let fake = Fake::running("flood", "exec head -c 100000 /dev/zero");
    let snapshot = scratch_dir("snap-flood");
    let request = request(&["flood"], &snapshot).with_limits(limits(Duration::from_secs(30), 1000));
    let result = fake
        .runner()
        .run(&request)
        .expect("output limit is a result");
    assert_eq!(result.outcome, Outcome::OutputLimitExceeded);
    assert_eq!(result.stdout, vec![0_u8; 1000]);
    assert!(result.stdout_truncated);
    assert!(!result.stderr_truncated);
}

#[test]
fn standard_input_is_passed_to_the_command() {
    let fake = Fake::running("stdin", "exec cat");
    let snapshot = scratch_dir("snap-stdin");
    let request = request(&["cat"], &snapshot).with_stdin(b"payload".to_vec());
    let result = fake.runner().run(&request).expect("run finishes");
    assert_eq!(result.outcome, Outcome::Exited { code: 0 });
    assert_eq!(result.stdout, b"payload");
}

#[test]
fn a_client_ended_by_a_signal_the_runner_did_not_send_is_an_error() {
    let fake = Fake::running("signalled", "kill -9 $$");
    let snapshot = scratch_dir("snap-signalled");
    let error = fake
        .runner()
        .run(&request(&["x"], &snapshot))
        .expect_err("a signalled client is an error");
    assert!(matches!(error, RunError::ClientFailed { .. }), "{error:?}");
    let name = fake.container_name();
    assert!(fake.calls().contains(&format!("rm -f {name}")));
}

#[test]
fn a_container_that_stays_listed_is_a_cleanup_failure() {
    let fake = Fake::new(
        "stuck",
        "exit 0",
        "exit 0",
        "exit 0",
        "echo deadbeef; exit 0",
    );
    let snapshot = scratch_dir("snap-stuck");
    let error = fake
        .runner()
        .run(&request(&["x"], &snapshot))
        .expect_err("a container that is still listed is reported");
    match error {
        RunError::CleanupFailed { container, detail } => {
            assert!(container.starts_with("hypertrial-run-"));
            assert!(detail.contains("still listed"), "{detail}");
        }
        other => panic!("expected CleanupFailed, got {other:?}"),
    }
}

#[test]
fn a_missing_image_is_an_error_and_no_container_starts() {
    let fake = Fake::new(
        "missing",
        "exit 0",
        "echo 'Error: No such image: x' >&2; exit 1",
        "exit 0",
        "exit 0",
    );
    let snapshot = scratch_dir("snap-missing");
    let error = fake
        .runner()
        .run(&request(&["x"], &snapshot))
        .expect_err("a missing image is an error");
    assert!(matches!(error, RunError::ImageMissing { .. }), "{error:?}");
    assert!(
        !fake.calls().contains("run --rm"),
        "no run may start: {}",
        fake.calls()
    );
}

#[test]
fn an_unreachable_daemon_is_reported_with_its_reason() {
    let fake = Fake::new(
        "daemon-down",
        "echo 'Cannot connect to the Docker daemon at unix:///x' >&2; exit 1",
        "exit 0",
        "exit 0",
        "exit 0",
    );
    let runner = fake.runner();
    match runner.availability() {
        Err(Unavailable::DaemonUnreachable { detail }) => {
            assert!(detail.contains("Cannot connect"), "{detail}");
        }
        other => panic!("expected DaemonUnreachable, got {other:?}"),
    }
    let snapshot = scratch_dir("snap-down");
    assert!(matches!(
        runner.run(&request(&["x"], &snapshot)),
        Err(RunError::RunnerUnavailable(
            Unavailable::DaemonUnreachable { .. }
        ))
    ));
    assert!(!fake.calls().contains("run --rm"), "no run may start");
}

#[test]
fn a_missing_cli_is_reported_as_not_installed() {
    let runner = DockerRunner::new().with_program("/nonexistent/hypertrial-docker-absent");
    match runner.availability() {
        Err(Unavailable::CliNotFound { program }) => {
            assert!(program.contains("hypertrial-docker-absent"));
        }
        other => panic!("expected CliNotFound, got {other:?}"),
    }
}

#[test]
fn the_context_is_passed_before_the_subcommand() {
    let fake = Fake::running("context", "exit 0");
    let runner = fake
        .runner()
        .with_context("colima")
        .expect("valid context name");
    assert!(runner.availability().is_ok());
    let calls = fake.calls();
    let first = calls.lines().next().expect("a call was logged");
    assert!(first.starts_with("--context colima info"), "{first}");
}
