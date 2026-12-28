//! Live tests against the runner VM. Each property the runner promises has a test here, and each test runs a real
//! container.
//!
//! These tests are `#[ignore]`d so that `cargo test` never runs them. They do not skip: a test that cannot run its
//! preconditions fails with the reason. Run them with:
//!
//! ```text
//! HYPERTRIAL_RUNNER_TEST_IMAGE=sha256:<image id> \
//! HYPERTRIAL_RUNNER_VOLUME_TEST_IMAGE=sha256:<image id of an image that declares a VOLUME> \
//!   cargo test --locked -p hypertrial-runner --test docker -- --ignored --test-threads=1
//! ```
//!
//! The image must be local; the tests never pull. The README describes how to build it.

use hypertrial_runner::{
    DockerRunner, ImageRef, Limits, Outcome, RUNNER_CONTEXT, RunError, RunRequest, RunResult,
    Runner,
};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The digest or ID of the runner image, `repository@sha256:<hex>` or `sha256:<id>`.
const IMAGE_VARIABLE: &str = "HYPERTRIAL_RUNNER_TEST_IMAGE";
/// The ID or digest of a local image that declares a volume. The refusal test needs it.
const VOLUME_IMAGE_VARIABLE: &str = "HYPERTRIAL_RUNNER_VOLUME_TEST_IMAGE";
/// The label every runner container carries.
const LABEL_FILTER: &str = "label=org.hypertrial.runner";
/// The absolute path of the Docker CLI, for the tests that use `with_binaries`. The default lookup of
/// `DockerRunner::new` is tested separately and needs no variable.
const DOCKER_VARIABLE: &str = "HYPERTRIAL_RUNNER_DOCKER";
/// The absolute path of Colima, when it is not in /opt/homebrew/bin.
const COLIMA_VARIABLE: &str = "HYPERTRIAL_RUNNER_COLIMA";
/// Set in the child process that the engine-killed test starts.
const CHILD_VARIABLE: &str = "HYPERTRIAL_RUNNER_TEST_CHILD";

/// Docker tests share the VM, so they run one at a time even when asked to run in parallel.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn docker_path() -> PathBuf {
    PathBuf::from(
        std::env::var_os(DOCKER_VARIABLE).unwrap_or_else(|| {
            panic!("set {DOCKER_VARIABLE} to the absolute path of the Docker CLI")
        }),
    )
}

fn runner() -> DockerRunner {
    let colima = std::env::var_os(COLIMA_VARIABLE)
        .map_or_else(|| PathBuf::from("/opt/homebrew/bin/colima"), PathBuf::from);
    DockerRunner::with_binaries(docker_path(), colima)
}

/// The runner image. Panics when the VM is not ready or the variable is missing: an ignored test that was asked to run
/// must not pass without running.
fn live_image(test: &str) -> ImageRef {
    image_from_variable(test, IMAGE_VARIABLE)
}

fn image_from_variable(test: &str, variable: &str) -> ImageRef {
    let runner = runner();
    if let Err(reason) = runner.availability() {
        panic!("{test}: the runner VM is not ready: {reason}");
    }
    let text = std::env::var(variable)
        .unwrap_or_else(|_| panic!("{test}: set {variable} to the ID or digest of a local image"));
    let image = ImageRef::parse(&text)
        .unwrap_or_else(|error| panic!("{variable} is not a pinned reference: {error}"));
    match runner.image_present(&image) {
        Ok(true) => image,
        Ok(false) => {
            panic!("{variable} names an image that is not present in the runner VM: {image}")
        }
        Err(error) => panic!("{test}: the image check failed: {error}"),
    }
}

/// A snapshot directory unique to one test, holding one file the tests read.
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

fn request(image: &ImageRef, argv: &[&str], snapshot: &Path) -> RunRequest {
    RunRequest::new(
        &image.to_string(),
        argv.iter().map(|arg| (*arg).to_owned()).collect(),
        snapshot,
    )
    .expect("valid request")
}

/// The runner's containers that are still listed in the VM, stopped or not.
fn labelled_containers_left() -> String {
    let output = Command::new(docker_path())
        .args([
            "--context",
            RUNNER_CONTEXT,
            "ps",
            "-aq",
            "--filter",
            LABEL_FILTER,
        ])
        .env_remove("DOCKER_HOST")
        .env_remove("DOCKER_CONTEXT")
        .output()
        .expect("docker ps runs");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// The runner's volumes that are still listed in the VM.
fn labelled_volumes_left() -> String {
    let output = Command::new(docker_path())
        .args([
            "--context",
            RUNNER_CONTEXT,
            "volume",
            "ls",
            "--quiet",
            "--filter",
            LABEL_FILTER,
        ])
        .env_remove("DOCKER_HOST")
        .env_remove("DOCKER_CONTEXT")
        .output()
        .expect("docker volume ls runs");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// Runs a request and checks that no container or volume is left behind. Returns the result.
fn run_checked(runner: &DockerRunner, request: &RunRequest) -> Result<RunResult, RunError> {
    let result = runner.run(request);
    let left = labelled_containers_left();
    assert!(left.is_empty(), "runner containers left behind: {left}");
    let volumes = labelled_volumes_left();
    assert!(volumes.is_empty(), "runner volumes left behind: {volumes}");
    result
}

fn stdout_text(result: &RunResult) -> String {
    String::from_utf8_lossy(&result.stdout).into_owned()
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn the_vm_passes_its_checks() {
    let _guard = serial();
    runner()
        .availability()
        .unwrap_or_else(|reason| panic!("the VM is not ready: {reason}"));
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn a_command_exits_with_its_status_and_output() {
    let _guard = serial();
    let image = live_image("a_command_exits_with_its_status_and_output");
    let result = run_checked(
        &runner(),
        &request(
            &image,
            &["sh", "-c", "echo out; echo err >&2; exit 7"],
            &snapshot(),
        ),
    )
    .expect("run finishes");
    assert_eq!(result.outcome, Outcome::Exited { code: 7 });
    assert_eq!(result.stdout, b"out\n");
    assert_eq!(result.stderr, b"err\n");
    assert_eq!(result.image_id, image_id(&image));
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn a_self_kill_is_the_kernel_answer_for_pid_one_and_137_for_a_child() {
    let _guard = serial();
    let image = live_image("a_self_kill_is_the_kernel_answer_for_pid_one_and_137_for_a_child");
    // The shell is PID 1 of the container. The kernel ignores a SIGKILL that PID 1 sends itself, so the command goes on.
    let init = run_checked(
        &runner(),
        &request(
            &image,
            &["sh", "-c", "kill -9 $$; echo after=$?"],
            &snapshot(),
        ),
    )
    .expect("run finishes");
    assert_eq!(init.outcome, Outcome::Exited { code: 0 });
    assert_eq!(stdout_text(&init), "after=0\n");
    // A child that is not PID 1 dies of SIGKILL, and its parent reads 137.
    let child = run_checked(
        &runner(),
        &request(
            &image,
            &["sh", "-c", "sh -c 'kill -9 $$'; echo child=$?"],
            &snapshot(),
        ),
    )
    .expect("run finishes");
    assert_eq!(child.outcome, Outcome::Exited { code: 0 });
    assert_eq!(stdout_text(&child), "child=137\n");
    // A plain exit with status 137 is that exit, never OutOfMemory.
    let plain = run_checked(
        &runner(),
        &request(&image, &["sh", "-c", "exit 137"], &snapshot()),
    )
    .expect("run finishes");
    assert_eq!(plain.outcome, Outcome::Exited { code: 137 });
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn the_default_constructor_finds_the_cli_and_runs_a_command() {
    let _guard = serial();
    let text = std::env::var(IMAGE_VARIABLE)
        .unwrap_or_else(|_| panic!("set {IMAGE_VARIABLE} to the ID or digest of a local image"));
    let image = ImageRef::parse(&text)
        .unwrap_or_else(|error| panic!("{IMAGE_VARIABLE} is not a pinned reference: {error}"));
    // No binaries are named: the lookup of `DockerRunner::new` must find the Docker CLI and Colima on its own.
    let result = run_checked(
        &DockerRunner::new(),
        &request(&image, &["true"], &snapshot()),
    )
    .expect("the default lookup runs a command");
    assert_eq!(result.outcome, Outcome::Exited { code: 0 });
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn the_network_has_only_loopback() {
    let _guard = serial();
    let image = live_image("the_network_has_only_loopback");
    let result = run_checked(
        &runner(),
        &request(
            &image,
            &[
                "sh",
                "-c",
                "for i in /sys/class/net/*; do echo ${i##*/}; done",
            ],
            &snapshot(),
        ),
    )
    .expect("run finishes");
    assert_eq!(result.outcome, Outcome::Exited { code: 0 });
    assert_eq!(stdout_text(&result).trim(), "lo");
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn the_snapshot_is_not_writable_by_the_target_and_the_scratch_is() {
    let _guard = serial();
    let image = live_image("the_snapshot_is_not_writable_by_the_target");
    let script = "echo x > /snapshot/probe 2>/dev/null && echo WROTE_SNAPSHOT; \
                  echo y > /snapshot/target.txt 2>/dev/null && echo REWROTE_TARGET; \
                  echo z > /etc/probe 2>/dev/null && echo WROTE_ROOT; \
                  echo w > /scratch/probe && echo WROTE_SCRATCH; \
                  stat -c '%u %a' /snapshot/target.txt; \
                  cat /snapshot/target.txt";
    let result = run_checked(
        &runner(),
        &request(&image, &["sh", "-c", script], &snapshot()),
    )
    .expect("run finishes");
    let out = stdout_text(&result);
    assert!(!out.contains("WROTE_SNAPSHOT"), "{out}");
    assert!(!out.contains("REWROTE_TARGET"), "{out}");
    assert!(!out.contains("WROTE_ROOT"), "{out}");
    assert!(out.contains("WROTE_SCRATCH"), "{out}");
    assert!(
        out.contains("0 444"),
        "the snapshot file must be root-owned and 0444: {out}"
    );
    assert!(out.contains("target content"), "{out}");
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn the_target_runs_as_non_root_with_no_capabilities_and_no_new_privileges() {
    let _guard = serial();
    let image = live_image("the_target_runs_as_non_root");
    let result = run_checked(
        &runner(),
        &request(
            &image,
            &[
                "sh",
                "-c",
                "id -u; grep -E 'CapEff|NoNewPrivs' /proc/self/status",
            ],
            &snapshot(),
        ),
    )
    .expect("run finishes");
    let out = stdout_text(&result);
    assert_eq!(result.outcome, Outcome::Exited { code: 0 }, "{out}");
    assert!(out.starts_with("65534\n"), "{out}");
    assert!(out.contains("CapEff:\t0000000000000000"), "{out}");
    assert!(out.contains("NoNewPrivs:\t1"), "{out}");
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn the_environment_is_the_allowlist_and_the_image_declared_variables() {
    let _guard = serial();
    let image = live_image("the_environment_is_the_allowlist");
    let request = request(&image, &["env"], &snapshot())
        .with_env("TZ", "UTC")
        .expect("TZ is allowlisted");
    let result = run_checked(&runner(), &request).expect("run finishes");
    assert_eq!(result.outcome, Outcome::Exited { code: 0 });
    let keys: BTreeSet<String> = stdout_text(&result)
        .lines()
        .filter_map(|line| line.split_once('=').map(|(key, _)| key.to_owned()))
        .collect();
    // Docker adds HOSTNAME; the runner adds HOME, TMPDIR and TZ; PATH and any other variable come from the image.
    let allowed = image_environment_keys(&image);
    for key in &keys {
        assert!(
            ["HOME", "TMPDIR", "TZ", "HOSTNAME"].contains(&key.as_str()) || allowed.contains(key),
            "{key} reached the container but is neither runner-set nor declared by the image: {keys:?}"
        );
    }
    assert!(stdout_text(&result).contains("TZ=UTC"));
    assert!(stdout_text(&result).contains("HOME=/scratch"));
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn a_fork_bomb_is_contained_by_the_process_limit() {
    let _guard = serial();
    let image = live_image("a_fork_bomb_is_contained_by_the_process_limit");
    let limits =
        Limits::new(Duration::from_secs(60), 256, 1, 32, 64, 1024 * 1024).expect("valid limits");
    // Each iteration prints the count of background sleeps started so far. The bomb must stop well short of 200.
    let script =
        "n=0; while [ $n -lt 200 ]; do sleep 30 >/dev/null 2>&1 & n=$((n+1)); echo $n; done";
    let result = run_checked(
        &runner(),
        &request(&image, &["sh", "-c", script], &snapshot()).with_limits(limits),
    )
    .expect("the bomb ends without a runner error");
    assert_ne!(
        result.outcome,
        Outcome::TimedOut,
        "the bomb must end, not hang"
    );
    let started: u64 = stdout_text(&result)
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .next_back()
        .unwrap_or(0);
    assert!(
        started < 200,
        "the process limit did not stop the bomb: {started} started"
    );
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn a_memory_hog_is_reported_as_out_of_memory() {
    let _guard = serial();
    let image = live_image("a_memory_hog_is_reported_as_out_of_memory");
    let limits =
        Limits::new(Duration::from_secs(60), 64, 1, 64, 64, 1024 * 1024).expect("valid limits");
    let script = "import sys\nx = []\nwhile True:\n    x.append(b'x' * (8 * 1024 * 1024))\n";
    let result = run_checked(
        &runner(),
        &request(&image, &["python3", "-I", "-c", script], &snapshot()).with_limits(limits),
    )
    .expect("run finishes");
    assert_eq!(result.outcome, Outcome::OutOfMemory);
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn a_sleep_is_stopped_by_the_timeout_and_its_container_is_gone() {
    let _guard = serial();
    let image = live_image("a_sleep_is_stopped_by_the_timeout");
    let limits =
        Limits::new(Duration::from_secs(2), 256, 1, 64, 64, 1024 * 1024).expect("valid limits");
    let started = Instant::now();
    let result = run_checked(
        &runner(),
        &request(&image, &["sleep", "120"], &snapshot()).with_limits(limits),
    )
    .expect("timeout is a result");
    let elapsed = started.elapsed();
    // `sleep 120` would exit 0 on its own, so `TimedOut` means the timeout stopped it. The live tests are serialized
    // (`serial()`, and `--test-threads=1` in the module documentation), so the run gate is never contended here. The
    // bound covers the whole call: the VM and image checks, staging, the timeout, the stop and the cleanup. `duration`
    // is taken before the stop, so it is only a lower bound on the timeout. `run_checked` asserts no container is left.
    assert_eq!(result.outcome, Outcome::TimedOut);
    assert!(
        elapsed < Duration::from_secs(60),
        "the sleep was not stopped promptly: {elapsed:?}"
    );
    assert!(
        result.duration >= Duration::from_secs(2),
        "the run was stopped before its timeout: {:?}",
        result.duration
    );
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn output_past_the_limit_stops_the_run_and_is_truncated() {
    let _guard = serial();
    let image = live_image("output_past_the_limit_stops_the_run");
    let limits = Limits::new(Duration::from_secs(60), 256, 1, 64, 64, 1000).expect("valid limits");
    let result = run_checked(
        &runner(),
        &request(
            &image,
            &["sh", "-c", "head -c 5000000 /dev/zero"],
            &snapshot(),
        )
        .with_limits(limits),
    )
    .expect("output limit is a result");
    assert_eq!(result.outcome, Outcome::OutputLimitExceeded);
    assert_eq!(result.stdout.len(), 1000);
    assert!(result.stdout_truncated);
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn standard_input_is_delivered_to_the_command() {
    let _guard = serial();
    let image = live_image("standard_input_is_delivered");
    let request = request(&image, &["cat"], &snapshot()).with_stdin(b"payload".to_vec());
    let result = run_checked(&runner(), &request).expect("run finishes");
    assert_eq!(result.outcome, Outcome::Exited { code: 0 });
    assert_eq!(result.stdout, b"payload");
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn inputs_are_delivered_read_only_beside_the_snapshot() {
    let _guard = serial();
    let image = live_image("inputs_are_delivered_read_only");
    let inputs = snapshot();
    fs::write(inputs.join("input.txt"), b"input content\n").expect("write inputs file");
    let script = "cat /inputs/input.txt; \
                  echo x > /inputs/probe 2>/dev/null && echo WROTE_INPUTS; \
                  stat -c '%u %a' /inputs/input.txt";
    let request = request(&image, &["sh", "-c", script], &snapshot())
        .with_inputs(&inputs)
        .expect("inputs are valid");
    let result = run_checked(&runner(), &request).expect("run finishes");
    let out = stdout_text(&result);
    assert_eq!(result.outcome, Outcome::Exited { code: 0 }, "{out}");
    assert!(out.contains("input content"), "{out}");
    assert!(!out.contains("WROTE_INPUTS"), "{out}");
    assert!(out.contains("0 444"), "{out}");
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn a_missing_program_is_a_runner_error_not_a_target_exit() {
    let _guard = serial();
    let image = live_image("a_missing_program_is_a_runner_error");
    let error = run_checked(
        &runner(),
        &request(&image, &["/no/such/program-hypertrial"], &snapshot()),
    )
    .expect_err("a program that cannot start is not an exit status");
    assert!(
        matches!(error, RunError::NeverStarted { step: "start", .. }),
        "{error:?}"
    );
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn a_refused_create_is_a_runner_error_not_a_target_exit() {
    let _guard = serial();
    let image = live_image("a_refused_create_is_a_runner_error");
    // The VM has 8 CPUs; the request is valid for the runner's own limits but the daemon refuses it at create.
    let limits =
        Limits::new(Duration::from_secs(60), 256, 64, 64, 64, 1024 * 1024).expect("valid limits");
    let error = run_checked(
        &runner(),
        &request(&image, &["true"], &snapshot()).with_limits(limits),
    )
    .expect_err("a create the daemon refuses is not an exit status");
    assert!(
        matches!(error, RunError::NeverStarted { step: "create", .. }),
        "{error:?}"
    );
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn an_image_that_declares_a_volume_is_refused() {
    let _guard = serial();
    let image = image_from_variable(
        "an_image_that_declares_a_volume_is_refused",
        VOLUME_IMAGE_VARIABLE,
    );
    let error = run_checked(&runner(), &request(&image, &["true"], &snapshot()))
        .expect_err("a volume-declaring image is refused");
    assert!(
        matches!(error, RunError::ImageRefused { reason, .. } if reason.contains("volumes")),
        "{error:?}"
    );
}

#[test]
#[ignore = "needs the runner VM; see the module documentation"]
fn a_missing_image_is_reported_and_never_pulled() {
    let _guard = serial();
    let runner = runner();
    runner
        .availability()
        .unwrap_or_else(|reason| panic!("the VM is not ready: {reason}"));
    let image = ImageRef::parse(&format!("sha256:{}", "f".repeat(64))).expect("valid id form");
    let error = run_checked(&runner, &request(&image, &["true"], &snapshot()))
        .expect_err("an image that is not present is refused");
    assert!(matches!(error, RunError::ImageMissing { .. }), "{error:?}");
}

/// The ID of a local image, as `sha256:<hex>`.
fn image_id(image: &ImageRef) -> String {
    let output = Command::new(docker_path())
        .args([
            "--context",
            RUNNER_CONTEXT,
            "image",
            "inspect",
            "--format",
            "{{.Id}}",
            &image.to_string(),
        ])
        .env_remove("DOCKER_HOST")
        .env_remove("DOCKER_CONTEXT")
        .output()
        .expect("docker image inspect runs");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// The variable names the image declares in its configuration.
fn image_environment_keys(image: &ImageRef) -> BTreeSet<String> {
    let output = Command::new(docker_path())
        .args([
            "--context",
            RUNNER_CONTEXT,
            "image",
            "inspect",
            "--format",
            "{{range .Config.Env}}{{println .}}{{end}}",
            &image.to_string(),
        ])
        .env_remove("DOCKER_HOST")
        .env_remove("DOCKER_CONTEXT")
        .output()
        .expect("docker image inspect runs");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_once('=').map(|(key, _)| key.to_owned()))
        .collect()
}

/// Runs the Docker CLI with the given arguments and returns its stdout, trimmed.
fn docker(args: &[&str]) -> String {
    let output = Command::new(docker_path())
        .args(["--context", RUNNER_CONTEXT])
        .args(args)
        .env_remove("DOCKER_HOST")
        .env_remove("DOCKER_CONTEXT")
        .output()
        .expect("docker runs");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// Waits until `condition` holds, polling, for up to `limit`.
fn wait_until(limit: Duration, condition: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    condition()
}

/// The runner containers whose owner is `pid`, stopped or not.
fn containers_owned_by(pid: u32) -> String {
    docker(&[
        "ps",
        "-aq",
        "--filter",
        &format!("label=org.hypertrial.runner.owner={pid}"),
    ])
}

/// The runner volumes whose owner is `pid`.
fn volumes_owned_by(pid: u32) -> String {
    docker(&[
        "volume",
        "ls",
        "-q",
        "--filter",
        &format!("label=org.hypertrial.runner.owner={pid}"),
    ])
}

/// Stops the running container of `owner` from outside the runner, once it runs: a kill, or a stop that lets the target
/// trap SIGTERM. Returns whether it acted.
fn act_from_outside(owner: u32, stop: bool) -> std::thread::JoinHandle<bool> {
    std::thread::spawn(move || {
        let acted = wait_until(Duration::from_secs(60), || {
            !docker(&[
                "ps",
                "-q",
                "--filter",
                &format!("label=org.hypertrial.runner.owner={owner}"),
                "--filter",
                "status=running",
            ])
            .is_empty()
        });
        if !acted {
            return false;
        }
        let id = docker(&[
            "ps",
            "-q",
            "--filter",
            &format!("label=org.hypertrial.runner.owner={owner}"),
            "--filter",
            "status=running",
        ]);
        if stop {
            docker(&["stop", "--time", "5", &id]);
        } else {
            docker(&["kill", &id]);
        }
        true
    })
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn an_external_kill_of_a_running_target_is_undetermined() {
    let _guard = serial();
    let image = live_image("an_external_kill_of_a_running_target_is_undetermined");
    let limits =
        Limits::new(Duration::from_secs(60), 256, 1, 64, 64, 1024 * 1024).expect("valid limits");
    let outside = act_from_outside(std::process::id(), false);
    let result = run_checked(
        &runner(),
        &request(&image, &["sleep", "120"], &snapshot()).with_limits(limits),
    );
    assert!(
        outside.join().expect("the outside actor finishes"),
        "the outside kill was never issued"
    );
    match result {
        Err(RunError::Undetermined { detail }) => {
            assert!(
                detail.contains("something other than the runner"),
                "{detail}"
            );
        }
        other => panic!("an outside kill must be Undetermined, not an exit status: {other:?}"),
    }
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn an_external_stop_of_a_sigterm_trapping_target_is_undetermined_not_a_pass() {
    let _guard = serial();
    let image = live_image("an_external_stop_of_a_sigterm_trapping_target");
    let limits =
        Limits::new(Duration::from_secs(60), 256, 1, 64, 64, 1024 * 1024).expect("valid limits");
    let script = "trap 'exit 0' TERM; while true; do sleep 1; done";
    let outside = act_from_outside(std::process::id(), true);
    let result = run_checked(
        &runner(),
        &request(&image, &["sh", "-c", script], &snapshot()).with_limits(limits),
    );
    assert!(
        outside.join().expect("the outside actor finishes"),
        "the outside stop was never issued"
    );
    assert!(
        matches!(result, Err(RunError::Undetermined { .. })),
        "a clean exit after an outside stop must not pass: {result:?}"
    );
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn the_startup_sweep_removes_a_dead_owners_objects_and_keeps_a_live_owners() {
    let _guard = serial();
    let image = live_image("the_startup_sweep_removes_a_dead_owners_objects");
    let dead = {
        let mut child = Command::new("/usr/bin/true").spawn().expect("true runs");
        let pid = child.id();
        child.wait().expect("true exits");
        pid
    };
    let live = std::process::id();
    // Never start the fixtures. Cleanup is restricted to the objects created
    // by this invocation, including on an assertion failure.
    struct Fixtures {
        id: String,
        volume: Option<String>,
    }
    impl Drop for Fixtures {
        fn drop(&mut self) {
            docker(&["rm", &self.id]);
            if let Some(volume) = &self.volume {
                docker(&["volume", "rm", volume]);
            }
        }
    }
    let checked = |args: &[&str]| {
        let output = Command::new(docker_path())
            .args(["--context", RUNNER_CONTEXT])
            .args(args)
            .env_remove("DOCKER_HOST")
            .env_remove("DOCKER_CONTEXT")
            .output()
            .expect("docker runs");
        assert!(
            output.status.success(),
            "Docker fixture command failed: {args:?}"
        );
        String::from_utf8(output.stdout)
            .expect("UTF-8 Docker output")
            .trim()
            .to_owned()
    };
    let owned = |pid: u32, volume: bool| {
        let label = format!("label=org.hypertrial.runner.owner={pid}");
        if volume {
            checked(&["volume", "ls", "-q", "--filter", &label])
        } else {
            checked(&["ps", "-aq", "--filter", &label])
        }
    };
    assert!(checked(&["ps", "-aq", "--filter", LABEL_FILTER]).is_empty());
    assert!(checked(&["volume", "ls", "-q", "--filter", LABEL_FILTER]).is_empty());
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let create = |owner: u32| {
        let name = format!("hypertrial-run-test-{nonce}-{owner}");
        let label = format!("org.hypertrial.runner.owner={owner}");
        let id = checked(&[
            "create",
            "--name",
            &name,
            "--label",
            "org.hypertrial.runner=1",
            "--label",
            &label,
            "--pull",
            "never",
            "--entrypoint",
            "",
            &image.to_string(),
            "true",
        ]);
        assert_eq!(id.len(), 64, "test container was not created");
        let mut fixture = Fixtures { id, volume: None };
        let volume = format!("{name}-snapshot");
        assert!(
            checked(&[
                "volume",
                "ls",
                "-q",
                "--filter",
                &format!("name=^{volume}$")
            ])
            .is_empty()
        );
        assert_eq!(
            checked(&[
                "volume",
                "create",
                "--label",
                "org.hypertrial.runner=1",
                "--label",
                &label,
                &volume
            ]),
            volume
        );
        fixture.volume = Some(volume);
        fixture
    };
    let _stale = create(dead);
    let active = create(live);
    let runner = runner();
    let result = runner.run(&request(&image, &["true"], &snapshot()));
    assert!(
        matches!(result, Err(RunError::RunnerUnavailable(
        hypertrial_runner::Unavailable::CliFailed { ref detail }
    )) if detail.contains("live or uncertain owner")),
        "expected live-owner refusal: {result:?}"
    );
    assert_eq!(
        checked(&["inspect", "--format", "{{.State.Status}}", &active.id]),
        "created"
    );
    assert_eq!(owned(live, true), active.volume.as_deref().unwrap());
    drop(active);
    assert!(owned(live, false).is_empty() && owned(live, true).is_empty());
    let retry = runner
        .run(&request(&image, &["true"], &snapshot()))
        .expect("retry proceeds after the live owner releases its objects");
    assert_eq!(retry.outcome, Outcome::Exited { code: 0 });
    assert!(
        owned(dead, false).is_empty(),
        "dead container must be swept"
    );
    assert!(owned(dead, true).is_empty(), "dead volume must be swept");
}

#[test]
#[ignore = "needs the runner VM and a local image; see the module documentation"]
fn engine_killed_mid_run_is_swept_by_the_next_runner() {
    // The same test runs twice: once as the parent, and once as the child engine, which the parent starts with
    // CHILD_VARIABLE set. The child runs a long command and is killed by the parent before it returns.
    if std::env::var_os(CHILD_VARIABLE).is_some() {
        let image = live_image("engine_killed_mid_run_is_swept_by_the_next_runner");
        let limits = Limits::new(Duration::from_secs(120), 256, 1, 64, 64, 1024 * 1024)
            .expect("valid limits");
        let _ = runner().run(&request(&image, &["sleep", "120"], &snapshot()).with_limits(limits));
        return;
    }
    let _guard = serial();
    let image = live_image("engine_killed_mid_run_is_swept_by_the_next_runner");
    let mut child = Command::new(std::env::current_exe().expect("the test binary's path"))
        .args([
            "--exact",
            "engine_killed_mid_run_is_swept_by_the_next_runner",
            "--ignored",
            "--test-threads=1",
        ])
        .env(CHILD_VARIABLE, "1")
        .spawn()
        .expect("the child engine starts");
    let owner = child.id();
    let running = wait_until(Duration::from_secs(60), || {
        !docker(&[
            "ps",
            "-q",
            "--filter",
            &format!("label=org.hypertrial.runner.owner={owner}"),
            "--filter",
            "status=running",
        ])
        .is_empty()
    });
    if !running {
        let _ = child.kill();
        let _ = child.wait();
        panic!("the child run never started its container");
    }
    child.kill().expect("the child engine is killed");
    child.wait().expect("the child engine is reaped");
    assert!(
        !containers_owned_by(owner).is_empty(),
        "the killed engine must leave its container behind"
    );
    assert!(
        !volumes_owned_by(owner).is_empty(),
        "the killed engine must leave its volumes behind"
    );

    let result = runner()
        .run(&request(&image, &["true"], &snapshot()))
        .expect("the next run proceeds");
    assert_eq!(result.outcome, Outcome::Exited { code: 0 });
    assert!(
        containers_owned_by(owner).is_empty(),
        "the next runner's sweep removes the killed engine's container"
    );
    assert!(
        volumes_owned_by(owner).is_empty(),
        "the next runner's sweep removes the killed engine's volumes"
    );
}
