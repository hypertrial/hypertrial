//! Supervision tests against a stand-in `docker` program: a shell script that logs its invocations and behaves as each
//! test scripts it to. They exercise the real process handling (volumes, copy, create, start, events, timeouts, output
//! limits, stdin, state reading, removal, the startup sweep, error mapping) without a daemon. They do not test what
//! Docker does; `tests/docker.rs` does.

#![cfg(all(unix, feature = "fake"))]

use hypertrial_runner::{
    CancelHandle, DockerRunner, Limits, Outcome, RunError, RunRequest, RunResult, Runner,
    Unavailable, log_digest,
};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const IMAGE_ID: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const IMAGE_REF: &str =
    "python@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const DIE: &str = r#"{"Action":"die","Actor":{"Attributes":{"exitCode":"0"}}}"#;
const KILL: &str = r#"{"Action":"kill","Actor":{"Attributes":{"signal":"9"}}}"#;
const STOP: &str = r#"{"Action":"stop"}"#;

/// Tests that call `run` take this guard first. The run gate is per process and shared by every test of this binary, so
/// without it a run's elapsed time includes the runs queued ahead of it. Holding the guard makes each run the only one.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sets its flag when dropped, so a thread that polls the flag stops even if the code holding the guard panics.
struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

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

/// The body of each `case` branch of the fake CLI, and the data the sweep and the events watch read.
#[derive(Clone)]
struct Behaviour {
    info: String,
    image: String,
    create: String,
    cp: String,
    start: String,
    state: String,
    ps: String,
    /// The JSON lines `docker events` prints, then ends.
    events: String,
    /// The `name owner-pid` lines the container sweep lists.
    sweep_containers: String,
    /// The volume names the volume sweep lists.
    sweep_volumes: String,
    /// The owner pid the sweep reads for a volume whose name contains `dead`, and for any other.
    dead_owner: String,
    live_owner: String,
    /// Whether `volume rm` fails, leaving the volume listed.
    volume_rm_fails: bool,
    /// Whether every volume name appears to exist, as if a volume of the same name were already there.
    volume_always_exists: bool,
}

impl Behaviour {
    /// A healthy VM, an image that is present, a create and copy that succeed, a clean exit, and no outside stop. Tests
    /// change the fields they exercise.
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
            events: DIE.to_owned(),
            sweep_containers: String::new(),
            sweep_volumes: String::new(),
            dead_owner: String::new(),
            live_owner: String::new(),
            volume_rm_fails: false,
            volume_always_exists: false,
        }
    }
}

/// A fake `docker` program that logs each invocation and runs the scripted behaviour. Volumes are marker files in its
/// directory, so the existence checks are real.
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
        let volume_rm = if behaviour.volume_rm_fails {
            "echo 'volume is in use' >&2; exit 1".to_owned()
        } else {
            "for a in \"$@\"; do last=$a; done; rm -f \"$DIR/$last\"; exit 0".to_owned()
        };
        let always = if behaviour.volume_always_exists {
            "true"
        } else {
            "false"
        };
        let script = format!(
            "#!/bin/sh\n\
             DIR='{dir}'\n\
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
             events) cat <<'EOS'\n{events}\nEOS\nexit 0 ;;\n\
             ps) case \"$*\" in *label=*) if [ -e \"$DIR/list-error\" ]; then exit 1; fi; if [ -e \"$DIR/list-container\" ]; then cat \"$DIR/list-container\"; exit 0; fi; cat <<'EOS'\n{sweep_containers}\nEOS\nexit 0 ;; esac; {ps} ;;\n\
             volume) case \"$2\" in\n\
             create) for a in \"$@\"; do last=$a; done; touch \"$DIR/$last\"; exit 0 ;;\n\
             rm) {volume_rm} ;;\n\
             inspect) case \"$*\" in *dead*) echo '{dead}' ;; *) echo '{live}' ;; esac; exit 0 ;;\n\
             ls) case \"$*\" in *label=*) if [ -e \"$DIR/list-volume-error\" ]; then exit 1; fi; if [ -e \"$DIR/list-volume\" ]; then cat \"$DIR/list-volume\"; exit 0; fi; cat <<'EOS'\n{sweep_volumes}\nEOS\nexit 0 ;; esac\n\
             for a in \"$@\"; do case \"$a\" in name=^*) n=${{a#name=^}}; n=${{n%\\$}}; if [ -e \"$DIR/$n\" ] || {always}; then echo \"$n\"; fi ;; esac; done\n\
             exit 0 ;;\n\
             *) exit 0 ;;\n\
             esac ;;\n\
             kill|rm) exit 0 ;;\n\
             *) exit 0 ;;\n\
             esac\n\
             exit 0\n",
            dir = dir.display(),
            log = log.display(),
            archive = archive.display(),
            info = behaviour.info,
            image = behaviour.image,
            create = behaviour.create,
            cp = behaviour.cp,
            start = behaviour.start,
            state = behaviour.state,
            events = behaviour.events,
            ps = behaviour.ps,
            sweep_containers = behaviour.sweep_containers,
            sweep_volumes = behaviour.sweep_volumes,
            dead = behaviour.dead_owner,
            live = behaviour.live_owner,
            volume_rm = volume_rm,
            always = always,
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

    /// The number of logged calls whose line starts with `prefix` (after `--context X` is dropped).
    fn count(&self, prefix: &str) -> usize {
        self.calls()
            .lines()
            .filter(|line| {
                line.trim_start_matches("--context colima-hypertrial-runner ")
                    .starts_with(prefix)
            })
            .count()
    }
}

/// A pid of a process that has exited and been reaped, so it is certainly gone.
fn dead_pid() -> u32 {
    let mut child = Command::new("/usr/bin/true").spawn().expect("true runs");
    let pid = child.id();
    child.wait().expect("true exits");
    pid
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
    let _serial = serial();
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
    assert!(calls.contains("--label org.hypertrial.runner=1"), "{calls}");
    assert!(calls.contains("--ulimit core=0"), "{calls}");
    assert!(calls.contains(" start --attach --interactive "), "{calls}");
    assert!(
        calls.contains("--mount type=volume,source=hypertrial-run-")
            && !calls.contains("type=bind"),
        "the snapshot must come from a runner volume, never a host directory: {calls}"
    );
    assert!(
        calls.contains(",target=/snapshot,volume-nocopy,readonly"),
        "the snapshot volume must be mounted read-only: {calls}"
    );
    assert!(
        fake.archive_names().contains("snapshot/target.txt"),
        "the snapshot is copied in, not mounted"
    );
}

#[test]
fn volumes_are_filled_before_the_target_is_created_and_the_target_starts_last() {
    let _serial = serial();
    let (fake, result) = run_with(Behaviour::healthy(), "order", &["true"]);
    result.expect("run finishes");
    let calls = fake.calls();
    let position = |needle: &str| {
        calls
            .find(needle)
            .unwrap_or_else(|| panic!("{needle} missing: {calls}"))
    };
    let volume = position("volume create");
    let stage = position(" create --pull never --network none --entrypoint");
    let copy = position(" cp - ");
    let target = position(" create --interactive");
    let start = position(" start --attach");
    assert!(
        volume < stage && stage < copy && copy < target && target < start,
        "{calls}"
    );
}

#[test]
fn the_cli_gets_the_runner_context_and_no_ambient_docker_environment() {
    let _serial = serial();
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
    let _serial = serial();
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
    let _serial = serial();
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
    let _serial = serial();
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
fn an_external_kill_is_undetermined_not_an_exit_status() {
    let _serial = serial();
    let behaviour = Behaviour {
        start: "exit 137".to_owned(),
        state: "{\"Status\":\"exited\",\"ExitCode\":137,\"OOMKilled\":false,\"Error\":\"\"}"
            .to_owned(),
        events: format!("{KILL}\n{DIE}"),
        ..Behaviour::healthy()
    };
    let (_, result) = run_with(behaviour, "external-kill", &["sleep", "60"]);
    let error = result.expect_err("a kill the runner did not issue is not the target's exit");
    assert!(
        matches!(error, RunError::Undetermined { ref detail } if detail.contains("something other than the runner")),
        "{error:?}"
    );
}

#[test]
fn an_external_stop_of_a_target_that_exits_cleanly_is_undetermined_not_a_pass() {
    let _serial = serial();
    let behaviour = Behaviour {
        start: "exit 0".to_owned(),
        events: format!("{KILL}\n{STOP}\n{DIE}"),
        ..Behaviour::healthy()
    };
    let (_, result) = run_with(
        behaviour,
        "external-stop",
        &["sh", "-c", "trap 'exit 0' TERM; sleep 60"],
    );
    let error = result.expect_err("a stop the runner did not issue must not read as a pass");
    assert!(matches!(error, RunError::Undetermined { .. }), "{error:?}");
}

#[test]
fn a_timeout_kills_the_container_and_removes_it() {
    let _serial = serial();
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
    let elapsed = started.elapsed();
    // Without a runner-issued stop the target would run its full 30 s and exit 0, which reads as `Exited`. So `TimedOut`
    // is the proof that the timeout stopped it. The bound covers the whole call: setup, the timeout, the stop and the
    // cleanup. The serial guard leaves this run as the only one holding the run gate, so the bound measures this run
    // alone. `duration` is taken before the stop, so it cannot show a slow stop; the bound does.
    assert_eq!(result.outcome, Outcome::TimedOut);
    assert!(
        elapsed < Duration::from_secs(20),
        "the run was not stopped promptly: {elapsed:?}"
    );
    assert!(
        result.duration >= Duration::from_secs(1),
        "the run was stopped before its timeout: {:?}",
        result.duration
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
    let _serial = serial();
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
    let _serial = serial();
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
    let _serial = serial();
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
fn a_program_that_cannot_start_is_never_started_not_an_exit() {
    let _serial = serial();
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
fn an_exited_container_with_a_runtime_error_is_undetermined_not_an_exit() {
    let _serial = serial();
    let behaviour = Behaviour {
        start: "exit 0".to_owned(),
        state: "{\"Status\":\"exited\",\"ExitCode\":0,\"OOMKilled\":false,\"Error\":\"runc: cannot apply seccomp\"}".to_owned(),
        ..Behaviour::healthy()
    };
    let (_, result) = run_with(behaviour, "runtime-error", &["x"]);
    assert!(
        matches!(result, Err(RunError::Undetermined { .. })),
        "{result:?}"
    );
}

#[test]
fn a_refused_create_is_never_started_and_nothing_is_started() {
    let _serial = serial();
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
    let _serial = serial();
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
fn a_volume_whose_name_already_exists_is_refused_before_anything_is_created() {
    let _serial = serial();
    let behaviour = Behaviour {
        volume_always_exists: true,
        ..Behaviour::healthy()
    };
    let (fake, result) = run_with(behaviour, "volume-exists", &["x"]);
    assert!(
        matches!(result, Err(RunError::NeverStarted { step: "volume", .. })),
        "{result:?}"
    );
    assert_eq!(
        fake.count("volume create"),
        0,
        "an existing volume must not be reused"
    );
    assert_eq!(
        fake.count("volume rm"),
        0,
        "an existing volume was not created by this run and must not be removed"
    );
    assert_eq!(fake.count("create "), 0, "no container may be created");
}

#[test]
fn a_container_that_stays_listed_is_a_cleanup_failure_that_keeps_the_verdict() {
    let _serial = serial();
    let behaviour = Behaviour {
        ps: "echo deadbeef; exit 0".to_owned(),
        ..Behaviour::healthy()
    };
    let (fake, result) = run_with(behaviour, "stuck", &["x"]);
    match result.expect_err("a container that is still listed is reported") {
        RunError::CleanupFailed {
            container,
            detail,
            verdict,
        } => {
            assert!(container.starts_with("hypertrial-run-"));
            assert!(detail.contains("still listed"), "{detail}");
            assert_eq!(
                verdict.map(|result| result.outcome),
                Some(Outcome::Exited { code: 0 })
            );
        }
        other => panic!("expected CleanupFailed, got {other:?}"),
    }
    assert!(
        fake.calls().contains("rm --force hypertrial-run-"),
        "every removal is attempted"
    );
}

#[test]
fn a_failed_volume_removal_keeps_the_verdict_attempts_every_removal_and_refuses_the_next_run() {
    let _serial = serial();
    let behaviour = Behaviour {
        volume_rm_fails: true,
        ..Behaviour::healthy()
    };
    let fake = Fake::new("volume-stuck", behaviour);
    let snapshot = scratch_dir("volume-stuck-snapshot");
    let runner = fake.runner();
    let first = runner.run(&request(&["x"], &snapshot));
    match first {
        Err(RunError::CleanupFailed {
            container, verdict, ..
        }) => {
            assert!(container.ends_with("-snapshot"), "{container}");
            assert_eq!(
                verdict.map(|result| result.outcome),
                Some(Outcome::Exited { code: 0 })
            );
        }
        other => panic!("expected the verdict with CleanupFailed, got {other:?}"),
    }
    let calls = fake.calls();
    assert!(
        calls.contains("rm --force hypertrial-run-"),
        "the target and helper are removed: {calls}"
    );
    assert!(
        calls.contains("volume rm --force hypertrial-run-") && calls.contains("-snapshot"),
        "{calls}"
    );

    let creates_before = fake.count("create ");
    let second = runner.run(&request(&["x"], &snapshot));
    assert!(
        matches!(second, Err(RunError::CleanupFailed { .. })),
        "{second:?}"
    );
    assert_eq!(
        fake.count("create "),
        creates_before,
        "a later run must not start while a leftover remains"
    );
}

#[test]
fn the_sweep_removes_objects_of_dead_processes() {
    let _serial = serial();
    let dead = dead_pid();
    let behaviour = Behaviour {
        sweep_containers: format!("hypertrial-run-dead {dead}"),
        sweep_volumes: "hypertrial-run-dead-snapshot".to_owned(),
        dead_owner: dead.to_string(),
        ..Behaviour::healthy()
    };
    let (fake, result) = run_with(behaviour, "sweep", &["true"]);
    result.expect("the run proceeds after the sweep");
    let calls = fake.calls();
    assert!(calls.contains("rm --force hypertrial-run-dead"), "{calls}");
    assert!(
        calls.contains("volume rm --force hypertrial-run-dead-snapshot"),
        "{calls}"
    );
}

#[test]
fn every_launch_checks_the_listing_and_refuses_uncertain_or_live_owners() {
    let _serial = serial();
    let fake = Fake::new("repeated-sweep", Behaviour::healthy());
    let snapshot = scratch_dir("repeated-sweep-snapshot");
    fs::write(snapshot.join("target.txt"), b"target\n").unwrap();
    let runner = fake.runner();
    runner.run(&request(&["true"], &snapshot)).unwrap();
    let directory = fake.program.parent().unwrap();
    fs::write(
        directory.join("list-container"),
        format!("hypertrial-run-dead {}\n", dead_pid()),
    )
    .unwrap();
    runner.run(&request(&["true"], &snapshot)).unwrap();
    assert!(fake.calls().contains("rm --force hypertrial-run-dead"));
    let created = fake.count("create ");
    for listing in [
        format!("hypertrial-run-live {}\n", std::process::id()),
        "hypertrial-run-missing\n".to_owned(),
        "hypertrial-run-zero 0\n".to_owned(),
        "hypertrial-run-extra 123 456\n".to_owned(),
        "hypertrial-run-incomplete 123".to_owned(),
        "unexpected.name 123\n".to_owned(),
        format!("{}\n", "x".repeat(70_000)),
    ] {
        fs::write(directory.join("list-container"), listing).unwrap();
        assert!(runner.run(&request(&["true"], &snapshot)).is_err());
        assert_eq!(fake.count("create "), created);
    }
    fs::write(directory.join("list-container"), [0xff, b'\n']).unwrap();
    assert!(runner.run(&request(&["true"], &snapshot)).is_err());
    assert_eq!(fake.count("create "), created);
    fs::write(directory.join("list-error"), b"").unwrap();
    assert!(runner.run(&request(&["true"], &snapshot)).is_err());
    assert_eq!(fake.count("create "), created);
}

#[test]
fn volume_listing_and_unknown_ownership_are_required_before_launch() {
    let _serial = serial();
    let fake = Fake::new("volume-sweep", Behaviour::healthy());
    let snapshot = scratch_dir("volume-sweep-snapshot");
    fs::write(snapshot.join("target.txt"), b"target\n").unwrap();
    let runner = fake.runner();
    let directory = fake.program.parent().unwrap();
    for listing in [
        "hypertrial-run-vol\n",
        "hypertrial-run-truncated",
        "invalid.volume\n",
    ] {
        fs::write(directory.join("list-volume"), listing).unwrap();
        assert!(runner.run(&request(&["true"], &snapshot)).is_err());
        assert_eq!(fake.count("create "), 0);
    }
    fs::write(directory.join("list-volume-error"), b"").unwrap();
    assert!(runner.run(&request(&["true"], &snapshot)).is_err());
    assert_eq!(fake.count("create "), 0);
}

#[test]
fn dead_container_cleanup_failure_refuses_the_next_launch() {
    let _serial = serial();
    let behaviour = Behaviour {
        sweep_containers: format!("hypertrial-run-dead {}", dead_pid()),
        ps: "echo still-present; exit 0".to_owned(),
        ..Behaviour::healthy()
    };
    let (fake, result) = run_with(behaviour, "dead-cleanup", &["true"]);
    assert!(matches!(result, Err(RunError::CleanupFailed { .. })));
    assert_eq!(fake.count("create "), 0);
}

#[test]
fn a_missing_image_is_an_error_and_nothing_is_created() {
    let _serial = serial();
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
    let _serial = serial();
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
    let _serial = serial();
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
    let _serial = serial();
    let behaviour = Behaviour {
        start: "exec sleep 30".to_owned(),
        ..Behaviour::healthy()
    };
    let fake = Fake::new("cancel", behaviour);
    let cancel = CancelHandle::new();
    let runner = fake.runner().with_cancel(cancel.clone());
    let snapshot = scratch_dir("cancel-snapshot");
    // Cancel only once the command has started, so the run is known to be past create and copy. The canceller polls
    // until the command starts, then cancels. It stops when `finished` is set: by `release` below, or by its drop if
    // `run` panics, so a panic cannot leave it polling.
    let finished = Arc::new(AtomicBool::new(false));
    let canceller = {
        let cancel = cancel.clone();
        let log = fake.log.clone();
        let finished = Arc::clone(&finished);
        std::thread::spawn(move || {
            while !finished.load(Ordering::SeqCst) {
                if fs::read_to_string(&log).is_ok_and(|calls| calls.contains("start --attach")) {
                    std::thread::sleep(Duration::from_millis(300));
                    cancel.cancel();
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        })
    };
    let release = SetOnDrop(Arc::clone(&finished));
    let started = Instant::now();
    let result = runner.run(&request(&["sleep", "30"], &snapshot));
    let elapsed = started.elapsed();
    drop(release);
    canceller.join().expect("canceller finishes");
    // A cancel that did not stop the target would let `exec sleep 30` finish and read as `Exited { 0 }`, so `Cancelled`
    // is the proof that the cancel stopped it. The bound covers the whole call, as in the timeout test, and the serial
    // guard keeps the gate to this run.
    assert_eq!(result, Err(RunError::Cancelled));
    assert!(
        elapsed < Duration::from_secs(20),
        "the run was not stopped promptly: {elapsed:?}"
    );
    let name = fake.container_name();
    let calls = fake.calls();
    assert!(
        calls.contains(&format!("kill --signal KILL {name}")),
        "the cancelled container is killed: {calls}"
    );
    assert!(
        calls.contains(&format!("rm --force {name}")),
        "the cancelled container is removed: {calls}"
    );
    assert_eq!(
        runner.run(&request(&["x"], &snapshot)),
        Err(RunError::Cancelled),
        "cancel is sticky"
    );
}

#[test]
fn the_fake_runner_models_cancel_without_consuming_a_scripted_result() {
    let _serial = serial();
    use hypertrial_runner::FakeRunner;
    let cancel = CancelHandle::new();
    let fake = FakeRunner::new()
        .with_image(hypertrial_runner::ImageRef::parse(IMAGE_REF).expect("pinned"))
        .with_cancel(cancel.clone());
    let snapshot = scratch_dir("fake-cancel");
    cancel.cancel();
    assert_eq!(
        fake.run(&request(&["x"], &snapshot)),
        Err(RunError::Cancelled)
    );
}
