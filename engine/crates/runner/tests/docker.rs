//! Docker-dependent tests. They run only when the Docker daemon answers and `HYPERTRIAL_RUNNER_TEST_IMAGE` holds a
//! digest reference to a small image that is already local and has a POSIX `sh`, `cat`, `head`, `sleep` and `id`.
//!
//! When the daemon is down or the variable is unset, each test prints `SKIPPED` with the reason and returns. A skipped
//! test verifies nothing: read the printed reasons, not the `ok`. A supplied image that is not local fails the test,
//! because that is a misconfiguration rather than an absent runner.

use hypertrial_runner::{DockerRunner, ImageRef, Limits, Outcome, RunError, RunRequest, Runner};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The environment variable that names the test image: a digest reference, `repository@sha256:<hex>` or
/// `sha256:<id>`.
const IMAGE_VARIABLE: &str = "HYPERTRIAL_RUNNER_TEST_IMAGE";

/// Docker tests share the daemon and the "no container left behind" check, so they run one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The test image, or `None` after printing why the test is skipped.
fn test_image(test: &str) -> Option<ImageRef> {
    let runner = DockerRunner::new();
    if let Err(reason) = runner.availability() {
        eprintln!("SKIPPED {test}: the Docker runner is unavailable: {reason}");
        return None;
    }
    let Ok(text) = std::env::var(IMAGE_VARIABLE) else {
        eprintln!("SKIPPED {test}: {IMAGE_VARIABLE} is not set to a digest-pinned image");
        return None;
    };
    let image = ImageRef::parse(&text)
        .unwrap_or_else(|error| panic!("{IMAGE_VARIABLE} is not a pinned reference: {error}"));
    match runner.image_present(&image) {
        Ok(true) => Some(image),
        Ok(false) => panic!("{IMAGE_VARIABLE} names an image that is not present locally: {image}"),
        Err(error) => panic!("the image check failed: {error}"),
    }
}

/// A directory unique to one test, holding one file the snapshot tests read.
fn snapshot() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "hypertrial-runner-docker-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("create snapshot directory");
    fs::write(dir.join("target.txt"), b"target content\n").expect("write snapshot file");
    dir
}

fn request(image: &ImageRef, argv: &[&str], snapshot: &PathBuf) -> RunRequest {
    RunRequest::new(
        &image.to_string(),
        argv.iter().map(|arg| (*arg).to_owned()).collect(),
        snapshot,
    )
    .expect("valid request")
}

/// Containers the runner named `hypertrial-run-*` that are still listed, including stopped ones.
fn runner_containers_left() -> String {
    let output = Command::new("docker")
        .args(["ps", "-aq", "--filter", "name=hypertrial-run-"])
        .output()
        .expect("docker ps runs");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[test]
fn a_command_exits_with_its_status_and_output() {
    let _guard = serial();
    let Some(image) = test_image("a_command_exits_with_its_status_and_output") else {
        return;
    };
    let runner = DockerRunner::new();
    let result = runner
        .run(&request(
            &image,
            &["sh", "-c", "echo out; echo err >&2; exit 7"],
            &snapshot(),
        ))
        .expect("run finishes");
    assert_eq!(result.outcome, Outcome::Exited { code: 7 });
    assert_eq!(result.stdout, b"out\n");
    assert_eq!(result.stderr, b"err\n");
    assert!(runner_containers_left().is_empty());
}

#[test]
fn the_network_has_only_loopback() {
    let _guard = serial();
    let Some(image) = test_image("the_network_has_only_loopback") else {
        return;
    };
    let result = DockerRunner::new()
        .run(&request(
            &image,
            &[
                "sh",
                "-c",
                "for i in /sys/class/net/*; do echo ${i##*/}; done",
            ],
            &snapshot(),
        ))
        .expect("run finishes");
    assert_eq!(result.outcome, Outcome::Exited { code: 0 });
    assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "lo");
}

#[test]
fn the_snapshot_is_read_only_and_the_scratch_is_writable() {
    let _guard = serial();
    let Some(image) = test_image("the_snapshot_is_read_only_and_the_scratch_is_writable") else {
        return;
    };
    let script = "echo x > /snapshot/probe 2>/dev/null && echo WROTE_SNAPSHOT; \
                  echo y > /etc/probe 2>/dev/null && echo WROTE_ROOT; \
                  echo z > /scratch/probe && echo WROTE_SCRATCH; \
                  cat /snapshot/target.txt";
    let result = DockerRunner::new()
        .run(&request(&image, &["sh", "-c", script], &snapshot()))
        .expect("run finishes");
    let out = String::from_utf8_lossy(&result.stdout).to_string();
    assert!(!out.contains("WROTE_SNAPSHOT"), "{out}");
    assert!(!out.contains("WROTE_ROOT"), "{out}");
    assert!(out.contains("WROTE_SCRATCH"), "{out}");
    assert!(out.contains("target content"), "{out}");
}

#[test]
fn the_container_runs_as_non_root_without_capabilities_and_with_only_the_allowed_environment() {
    let _guard = serial();
    let Some(image) = test_image("the_container_runs_as_non_root") else {
        return;
    };
    let request = request(
        &image,
        &["sh", "-c", "id -u; grep CapEff /proc/self/status; env"],
        &snapshot(),
    )
    .with_env("TZ", "UTC")
    .expect("TZ is allowlisted");
    let result = DockerRunner::new().run(&request).expect("run finishes");
    let out = String::from_utf8_lossy(&result.stdout).to_string();
    assert!(out.lines().any(|line| line.trim() == "65534"), "{out}");
    assert!(
        out.contains("CapEff:\t0000000000000000") || out.contains("CapEff:       0000000000000000"),
        "{out}"
    );
    assert!(out.lines().any(|line| line == "HOME=/scratch"), "{out}");
    assert!(out.lines().any(|line| line == "TZ=UTC"), "{out}");
    assert!(
        !out.contains("/Users/"),
        "a host path leaked into the environment: {out}"
    );
}

#[test]
fn a_fork_bomb_is_stopped_by_the_process_limit_or_the_timeout_and_the_container_is_gone() {
    let _guard = serial();
    let Some(image) = test_image("a_fork_bomb_is_stopped") else {
        return;
    };
    let limits = Limits::new(Duration::from_secs(5), 256, 1, 16, 64, 1024).expect("valid limits");
    let request = request(
        &image,
        &["sh", "-c", "while :; do sleep 60 & done"],
        &snapshot(),
    )
    .with_limits(limits);
    let started = Instant::now();
    let result = DockerRunner::new()
        .run(&request)
        .expect("the bomb is a result");
    assert!(
        matches!(
            result.outcome,
            Outcome::TimedOut | Outcome::Exited { .. } | Outcome::OutOfMemory
        ),
        "{:?}",
        result.outcome
    );
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "the bomb was not stopped promptly"
    );
    assert!(
        runner_containers_left().is_empty(),
        "a container was left behind"
    );
}

#[test]
fn a_sleep_past_the_timeout_is_killed_and_the_container_is_gone() {
    let _guard = serial();
    let Some(image) = test_image("a_sleep_past_the_timeout") else {
        return;
    };
    let limits = Limits::new(Duration::from_secs(2), 256, 1, 64, 64, 1024).expect("valid limits");
    let started = Instant::now();
    let result = DockerRunner::new()
        .run(&request(&image, &["sleep", "60"], &snapshot()).with_limits(limits))
        .expect("timeout is a result");
    assert_eq!(result.outcome, Outcome::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(30));
    assert!(
        runner_containers_left().is_empty(),
        "a container was left behind"
    );
}

#[test]
fn output_past_the_limit_is_truncated_and_stops_the_run() {
    let _guard = serial();
    let Some(image) = test_image("output_past_the_limit") else {
        return;
    };
    let limits = Limits::new(Duration::from_secs(30), 256, 1, 64, 64, 1000).expect("valid limits");
    let result = DockerRunner::new()
        .run(
            &request(&image, &["head", "-c", "100000", "/dev/zero"], &snapshot())
                .with_limits(limits),
        )
        .expect("output limit is a result");
    assert_eq!(result.outcome, Outcome::OutputLimitExceeded);
    assert_eq!(result.stdout.len(), 1000);
    assert!(result.stdout_truncated);
    assert!(runner_containers_left().is_empty());
}

#[test]
fn standard_input_reaches_the_command() {
    let _guard = serial();
    let Some(image) = test_image("standard_input_reaches_the_command") else {
        return;
    };
    let result = DockerRunner::new()
        .run(&request(&image, &["cat"], &snapshot()).with_stdin(b"hello".to_vec()))
        .expect("run finishes");
    assert_eq!(result.stdout, b"hello");
}

#[test]
fn an_image_that_is_not_local_is_an_error_and_nothing_starts() {
    let _guard = serial();
    let runner = DockerRunner::new();
    if let Err(reason) = runner.availability() {
        eprintln!(
            "SKIPPED an_image_that_is_not_local_is_an_error: the Docker runner is unavailable: {reason}"
        );
        return;
    }
    let absent = ImageRef::parse(&format!("sha256:{}", "0".repeat(64))).expect("well-formed ID");
    assert_eq!(runner.image_present(&absent).ok(), Some(false));
    let error = runner
        .run(&request(&absent, &["true"], &snapshot()))
        .expect_err("a missing image is an error");
    assert!(matches!(error, RunError::ImageMissing { .. }), "{error:?}");
}
