//! Supervision tests against a stand-in `docker` program: a shell script that logs its invocations and behaves as each
//! test scripts it to. They exercise the real process handling (create, copy, start, timeouts, output limits, stdin,
//! state reading, removal, error mapping) without a daemon. They do not test what Docker does; `tests/docker.rs` does.

#![cfg(all(unix, feature = "fake"))]

use hypertrial_runner::{
    CancelHandle, DockerRunner, Limits, Outcome, RunError, RunRequest, RunResult, Runner,
    Unavailable, log_digest,
};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const IMAGE_ID: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const IMAGE_REF: &str =
    "python@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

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

/// The shell snippets and output of a fake CLI. Each field is the body of one `case` branch.
#[derive(Clone)]
struct Behaviour {
    info: String,
    image: String,
    create: String,
    cp: String,
    start: String,
    state: String,
    ps: String,
}

impl Behaviour {
    /// A healthy VM, an image that is present, a create and copy that succeed, and a container that is gone after
    /// removal. Tests change the fields they exercise.
    fn healthy() -> Self {
        Self {
            info: "echo 'linux/aarch64 29.0.0 true true true'; exit 0".to_owned(),
            image: format!(
                "echo '{{\"Id\":\"{IMAGE_ID}\",\"Os\":\"linux\",\"Architecture\":\"arm64\",\"Config\":{{\"Volumes\":null}}}}'; exit 0"
            ),
            create: "echo created; exit 0".to_owned(),
            cp: "cat > \"$ARCHIVE\"; exit 0".to_owned(),
            start: "exit 0".to_owned(),
            state: "{\"Status\":\"exited\",\"ExitCode\":0,\"OOMKilled\":false,\"Error\":\"\"}"
                .to_owned(),
            ps: "exit 0".to_owned(),
        }
    }
}

/// A fake `docker` program that logs each invocation (with its environment) and runs the scripted behaviour.
struct Fake {
    program: PathBuf,
    log: PathBuf,
    archive: PathBuf,
}

impl Fake {
    fn new(label: &str, behaviour: Behaviour) -> Self {
        let dir = scratch_dir(label);
        let log = dir.join("calls.log");
        let archive = dir.join("archive.tar");
        let program = dir.join("docker");
        let script = format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> '{log}'\n\
             printf 'ENV DOCKER_HOST=%s DOCKER_CONTEXT=%s DOCKER_CONFIG=%s\\n' \"${{DOCKER_HOST-unset}}\" \"${{DOCKER_CONTEXT-unset}}\" \"${{DOCKER_CONFIG-unset}}\" >> '{log}'\n\
             ARCHIVE='{archive}'\n\
             export ARCHIVE\n\
             if [ \"$1\" = \"--context\" ]; then shift 2; fi\n\
             case \"$1\" in\n\
             info) {info} ;;\n\
             image) {image} ;;\n\
             create) case \"$*\" in *-stage*) echo stage; exit 0 ;; esac; {create} ;;\n\
             cp) {cp} ;;\n\
             start) {start} ;;\n\
             container) printf '%s' '{state}'; exit 0 ;;\n\
             ps) {ps} ;;\n\
             volume) exit 0 ;;\n\
             kill|rm) exit 0 ;;\n\
             *) exit 0 ;;\n\
             esac\n\
             exit 0\n",
            log = log.display(),
            archive = archive.display(),
            info = behaviour.info,
            image = behaviour.image,
            create = behaviour.create,
            cp = behaviour.cp,
            start = behaviour.start,
            state = behaviour.state,
            ps = behaviour.ps,
        );
        fs::write(&program, script).expect("write fake docker");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755))
            .expect("make fake docker executable");
        Self {
            program,
            log,
            archive,
        }
    }

    fn runner(&self) -> DockerRunner {
        DockerRunner::with_program(&self.program)
    }

    fn calls(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn archive_names(&self) -> String {
        fs::read(&self.archive)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default()
    }

    /// The target's name, read from its logged `create` invocation. The helper's create comes first and is skipped.
    fn container_name(&self) -> String {
        let calls = self.calls();
        let line = calls
            .lines()
            .rfind(|line| line.contains(" create "))
            .expect("create was logged");
        let mut words = line.split(' ');
        while let Some(word) = words.next() {
            if word == "--name" {
                return words.next().unwrap_or_default().to_owned();
            }
        }
        panic!("no --name in the logged create: {line}");
    }
}

fn request(argv: &[&str], snapshot: &Path) -> RunRequest {
    RunRequest::new(
        IMAGE_REF,
        argv.iter().map(|arg| (*arg).to_owned()).collect(),
        snapshot,
    )
    .expect("valid request")
}

fn limits(timeout: Duration, output_bytes: u64) -> Limits {
    Limits::new(timeout, 512, 1, 64, 64, output_bytes).expect("valid limits")
}

fn run_with(
    behaviour: Behaviour,
    label: &str,
    argv: &[&str],
) -> (Fake, Result<RunResult, RunError>) {
    let fake = Fake::new(label, behaviour);
    let snapshot = scratch_dir(&format!("{label}-snapshot"));
    fs::write(snapshot.join("target.txt"), b"target\n").expect("write snapshot file");
    let result = fake.runner().run(&request(argv, &snapshot));
    (fake, result)
}

#[test]
fn a_finished_command_reports_its_status_output_image_and_log_digest() {
    let behaviour = Behaviour {
        start: "printf 'hello\\n'; printf 'warn\\n' >&2; exit 0".to_owned(),
        ..Behaviour::healthy()
    };
    let (fake, result) = run_with(behaviour, "finished", &["python3", "-c", "print(1)"]);
    let result = result.expect("run finishes");
    assert_eq!(result.outcome, Outcome::Exited { code: 0 });
    assert_eq!(result.image_id, IMAGE_ID);
    assert_eq!(result.stdout, b"hello\n");
    assert_eq!(result.stderr, b"warn\n");
    assert_eq!(
        result.log_digest,
        log_digest(b"hello\n", false, b"warn\n", false)
    );
    let calls = fake.calls();
    assert!(
        calls.contains(" create --interactive --pull never --network none --read-only"),
        "{calls}"
    );
    assert!(
        !calls.contains("--rm"),
        "the container must not be removed by the run itself: {calls}"
    );
    assert!(
        calls.contains("--mount type=volume,source=hypertrial-run-")
            && !calls.contains("type=bind"),
        "the snapshot must come from a runner volume, never a host directory: {calls}"
    );
    assert!(
        calls.contains(",target=/snapshot,readonly"),
        "the snapshot volume must be mounted read-only: {calls}"
    );
    assert!(calls.contains("--label org.hypertrial.runner=1"), "{calls}");
    assert!(calls.contains("--ulimit core=0"), "{calls}");
    assert!(calls.contains(" start --attach --interactive "), "{calls}");
    let archive = fake.archive_names();
    assert!(
        archive.contains("snapshot/target.txt"),
        "the snapshot is copied in, not mounted"
    );
}

#[test]
fn the_cli_gets_the_runner_context_and_no_ambient_docker_environment() {
    let (fake, result) = run_with(Behaviour::healthy(), "env", &["true"]);
    result.expect("run finishes");
    let calls = fake.calls();
    assert!(
        calls.contains("--context colima-hypertrial-runner"),
        "{calls}"
    );
    assert!(
        calls.contains("ENV DOCKER_HOST=unset DOCKER_CONTEXT=unset"),
        "{calls}"
    );
    assert!(
        !calls.contains("DOCKER_CONFIG=unset"),
        "DOCKER_CONFIG must be set: {calls}"
    );
}

#[test]
fn a_nonzero_status_is_the_targets_own_exit() {
    let behaviour = Behaviour {
        start: "exit 3".to_owned(),
        state: "{\"Status\":\"exited\",\"ExitCode\":3,\"OOMKilled\":false,\"Error\":\"\"}"
            .to_owned(),
        ..Behaviour::healthy()
    };
    let (_, result) = run_with(behaviour, "nonzero", &["false"]);
    assert_eq!(
        result.expect("run finishes").outcome,
        Outcome::Exited { code: 3 }
    );
}

#[test]
fn a_plain_137_is_reported_as_an_exit_not_as_out_of_memory() {
    let behaviour = Behaviour {
        start: "exit 137".to_owned(),
        state: "{\"Status\":\"exited\",\"ExitCode\":137,\"OOMKilled\":false,\"Error\":\"\"}"
            .to_owned(),
        ..Behaviour::healthy()
    };
    let (_, result) = run_with(behaviour, "plain137", &["x"]);
    assert_eq!(
        result.expect("run finishes").outcome,
        Outcome::Exited { code: 137 }
    );
}

#[test]
fn an_oom_killed_container_is_out_of_memory() {
    let behaviour = Behaviour {
        start: "exit 137".to_owned(),
        state: "{\"Status\":\"exited\",\"ExitCode\":137,\"OOMKilled\":true,\"Error\":\"\"}"
            .to_owned(),
        ..Behaviour::healthy()
    };
    let (_, result) = run_with(behaviour, "oom", &["alloc"]);
    assert_eq!(result.expect("run finishes").outcome, Outcome::OutOfMemory);
}

#[test]
fn a_timeout_kills_the_container_and_removes_it() {
    let behaviour = Behaviour {
        start: "exec sleep 30".to_owned(),
        ..Behaviour::healthy()
    };
    let fake = Fake::new("timeout", behaviour);
    let snapshot = scratch_dir("timeout-snapshot");
    let request =
        request(&["sleep", "30"], &snapshot).with_limits(limits(Duration::from_secs(1), 1024));
    let started = Instant::now();
    let result = fake.runner().run(&request).expect("timeout is a result");
    assert_eq!(result.outcome, Outcome::TimedOut);
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "the run was not stopped promptly"
    );
    let name = fake.container_name();
    let calls = fake.calls();
    assert!(
        calls.contains(&format!("kill --signal KILL {name}")),
        "{calls}"
    );
    assert!(calls.contains(&format!("rm --force {name}")), "{calls}");
    assert!(
        calls.contains(&format!("ps --all --quiet --filter name=^{name}$")),
        "{calls}"
    );
}

#[test]
fn output_past_the_limit_stops_the_run_and_is_truncated() {
    let behaviour = Behaviour {
        start: "exec head -c 100000 /dev/zero".to_owned(),
        ..Behaviour::healthy()
    };
    let fake = Fake::new("flood", behaviour);
    let snapshot = scratch_dir("flood-snapshot");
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
    let behaviour = Behaviour {
        start: "exec cat".to_owned(),
        ..Behaviour::healthy()
    };
    let fake = Fake::new("stdin", behaviour);
    let snapshot = scratch_dir("stdin-snapshot");
    let request = request(&["cat"], &snapshot).with_stdin(b"payload".to_vec());
    let result = fake.runner().run(&request).expect("run finishes");
    assert_eq!(result.outcome, Outcome::Exited { code: 0 });
    assert_eq!(result.stdout, b"payload");
}

#[test]
fn a_client_killed_while_its_container_still_runs_is_undetermined() {
    let behaviour = Behaviour {
        start: "kill -9 $$".to_owned(),
        state: "{\"Status\":\"running\",\"ExitCode\":0,\"OOMKilled\":false,\"Error\":\"\"}"
            .to_owned(),
        ..Behaviour::healthy()
    };
    let (fake, result) = run_with(behaviour, "detached", &["x"]);
    let error = result.expect_err("a detached client has no trustworthy result");
    assert!(matches!(error, RunError::Undetermined { .. }), "{error:?}");
    let name = fake.container_name();
    assert!(
        fake.calls().contains(&format!("kill --signal KILL {name}")),
        "the running container is killed"
    );
}

#[test]
fn a_missing_program_is_never_started_not_an_exit() {
    let behaviour = Behaviour {
        start: "exit 127".to_owned(),
        state: "{\"Status\":\"created\",\"ExitCode\":127,\"OOMKilled\":false,\"Error\":\"exec: no such file or directory\"}"
            .to_owned(),
        ..Behaviour::healthy()
    };
    let (fake, result) = run_with(behaviour, "missing-argv", &["/no/such/program"]);
    let error = result.expect_err("a program that cannot run is not an exit status");
    assert!(
        matches!(error, RunError::NeverStarted { step: "start", ref detail } if detail.contains("no such file")),
        "{error:?}"
    );
    let name = fake.container_name();
    assert!(
        fake.calls().contains(&format!("rm --force {name}")),
        "the created container is removed"
    );
}

#[test]
fn a_refused_create_is_never_started_and_the_container_is_removed() {
    let behaviour = Behaviour {
        create: "echo 'Range of CPUs is from 0.01 to 8.00' >&2; exit 125".to_owned(),
        ..Behaviour::healthy()
    };
    let (fake, result) = run_with(behaviour, "create-refused", &["x"]);
    let error = result.expect_err("a refused create is an error");
    assert!(
        matches!(error, RunError::NeverStarted { step: "create", ref detail } if detail.contains("Range of CPUs")),
        "{error:?}"
    );
    assert!(
        !fake.calls().contains(" start "),
        "no start may follow a refused create"
    );
}

#[test]
fn a_refused_staging_is_never_started() {
    let behaviour = Behaviour {
        cp: "echo 'no space' >&2; exit 1".to_owned(),
        ..Behaviour::healthy()
    };
    let (fake, result) = run_with(behaviour, "stage-refused", &["x"]);
    let error = result.expect_err("a refused copy is an error");
    assert!(
        matches!(error, RunError::NeverStarted { step: "stage", .. }),
        "{error:?}"
    );
    assert!(
        !fake.calls().contains(" start "),
        "the command must not start without its snapshot"
    );
}

#[test]
fn a_container_that_stays_listed_is_a_cleanup_failure() {
    let behaviour = Behaviour {
        ps: "echo deadbeef; exit 0".to_owned(),
        ..Behaviour::healthy()
    };
    let (_, result) = run_with(behaviour, "stuck", &["x"]);
    match result.expect_err("a container that is still listed is reported") {
        RunError::CleanupFailed { container, detail } => {
            assert!(container.starts_with("hypertrial-run-"));
            assert!(detail.contains("still listed"), "{detail}");
        }
        other => panic!("expected CleanupFailed, got {other:?}"),
    }
}

#[test]
fn a_missing_image_is_an_error_and_nothing_is_created() {
    let behaviour = Behaviour {
        image: "echo 'Error: No such image: x' >&2; exit 1".to_owned(),
        ..Behaviour::healthy()
    };
    let (fake, result) = run_with(behaviour, "image-missing", &["x"]);
    assert!(matches!(result, Err(RunError::ImageMissing { .. })));
    assert!(
        !fake.calls().contains(" create "),
        "no container may be created for a missing image"
    );
}

#[test]
fn an_image_that_declares_volumes_is_refused() {
    let behaviour = Behaviour {
        image: format!(
            "echo '{{\"Id\":\"{IMAGE_ID}\",\"Os\":\"linux\",\"Architecture\":\"arm64\",\"Config\":{{\"Volumes\":{{\"/data\":{{}}}}}}}}'; exit 0"
        ),
        ..Behaviour::healthy()
    };
    let (fake, result) = run_with(behaviour, "volumes", &["x"]);
    assert!(
        matches!(result, Err(RunError::ImageRefused { reason, .. }) if reason.contains("volumes"))
    );
    assert!(!fake.calls().contains(" create "));
}

#[test]
fn an_image_that_is_not_arm64_is_refused() {
    let behaviour = Behaviour {
        image: format!(
            "echo '{{\"Id\":\"{IMAGE_ID}\",\"Os\":\"linux\",\"Architecture\":\"amd64\",\"Config\":{{}}}}'; exit 0"
        ),
        ..Behaviour::healthy()
    };
    let (_, result) = run_with(behaviour, "amd64", &["x"]);
    assert!(matches!(result, Err(RunError::ImageRefused { .. })));
}

#[test]
fn an_unreachable_daemon_is_reported_with_its_reason() {
    let behaviour = Behaviour {
        info: "echo 'Cannot connect to the Docker daemon at unix:///x' >&2; exit 1".to_owned(),
        ..Behaviour::healthy()
    };
    let fake = Fake::new("daemon-down", behaviour);
    match fake.runner().availability() {
        Err(Unavailable::DaemonUnreachable { detail }) => {
            assert!(detail.contains("Cannot connect"), "{detail}")
        }
        other => panic!("expected DaemonUnreachable, got {other:?}"),
    }
}

#[test]
fn an_engine_that_is_not_arm64_or_cannot_enforce_limits_is_refused() {
    for info in [
        "echo 'linux/x86_64 29.0.0 true true true'; exit 0",
        "echo 'linux/aarch64 29.0.0 false true true'; exit 0",
        "echo 'linux/aarch64 29.0.0 true true false'; exit 0",
    ] {
        let fake = Fake::new(
            "engine",
            Behaviour {
                info: info.to_owned(),
                ..Behaviour::healthy()
            },
        );
        assert!(
            matches!(
                fake.runner().availability(),
                Err(Unavailable::EngineUnsuitable { .. })
            ),
            "{info} must be refused"
        );
    }
}

#[test]
fn a_missing_cli_is_reported_as_not_installed() {
    let runner = DockerRunner::with_program("/nonexistent/hypertrial-docker-absent");
    match runner.availability() {
        Err(Unavailable::CliNotFound { program }) => {
            assert!(program.contains("hypertrial-docker-absent"))
        }
        other => panic!("expected CliNotFound, got {other:?}"),
    }
}

#[test]
fn a_cancelled_handle_refuses_runs_and_stops_the_running_one() {
    let behaviour = Behaviour {
        start: "exec sleep 30".to_owned(),
        ..Behaviour::healthy()
    };
    let fake = Fake::new("cancel", behaviour);
    let cancel = CancelHandle::new();
    let runner = fake.runner().with_cancel(cancel.clone());
    let snapshot = scratch_dir("cancel-snapshot");
    // Cancel only once the command has started, so the run is known to be past create and copy.
    let canceller = {
        let cancel = cancel.clone();
        let log = fake.log.clone();
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(20);
            while Instant::now() < deadline {
                if fs::read_to_string(&log).is_ok_and(|calls| calls.contains("start --attach")) {
                    std::thread::sleep(Duration::from_millis(300));
                    cancel.cancel();
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        })
    };
    let started = Instant::now();
    let result = runner.run(&request(&["sleep", "30"], &snapshot));
    canceller.join().expect("canceller finishes");
    assert_eq!(result, Err(RunError::Cancelled));
    assert!(started.elapsed() < Duration::from_secs(20));
    let name = fake.container_name();
    assert!(
        fake.calls().contains(&format!("rm --force {name}")),
        "the cancelled container is removed"
    );
    assert_eq!(
        runner.run(&request(&["x"], &snapshot)),
        Err(RunError::Cancelled),
        "cancel is sticky"
    );
}
