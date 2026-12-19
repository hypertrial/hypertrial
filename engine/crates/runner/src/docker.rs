//! The Docker implementation of [`Runner`]. It shells out to the `docker` CLI and supervises the client process.
//!
//! The client is `docker run` attached to pipes. Stopping the client does not stop its container, so every path that
//! ends a run removes the container by name and then checks that it is gone.

use crate::error::{RequestError, RunError, Unavailable};
use crate::image::ImageRef;
use crate::request::{INPUTS_PATH, RunRequest, SCRATCH_PATH, SNAPSHOT_PATH};
use crate::result::{Capture, RunResult, classify, drain};
use crate::runner::Runner;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// The user the container runs as: the conventional `nobody`, never root.
const CONTAINER_USER: &str = "65534:65534";
/// How often the supervisor checks the client, its timeout and the output limit.
const POLL: Duration = Duration::from_millis(10);
/// How long a control command (info, kill, rm, ps, image inspect) may take before it is abandoned.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
/// The most output kept from a control command. Their output is small; this only bounds a misbehaving daemon.
const CONTROL_OUTPUT_LIMIT: usize = 64 * 1024;
/// How many times removal is attempted and confirmed before the container is reported as possibly present.
const CLEANUP_ATTEMPTS: usize = 5;
/// The pause between removal attempts.
const CLEANUP_PAUSE: Duration = Duration::from_millis(200);

/// Runs containers through the `docker` CLI.
///
/// Without [`with_context`](Self::with_context) the CLI uses its current context, so the runner talks to whichever
/// daemon the user selected, such as the one Colima provides. The runner never starts a daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockerRunner {
    program: PathBuf,
    context: Option<String>,
}

impl Default for DockerRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl DockerRunner {
    /// A runner that uses `docker` from `PATH` and the CLI's current context.
    pub fn new() -> Self {
        Self {
            program: PathBuf::from("docker"),
            context: None,
        }
    }

    /// Uses the Docker CLI at `program` instead of `docker` from `PATH`.
    #[must_use]
    pub fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = program.into();
        self
    }

    /// Selects a Docker context by name, such as the context Colima creates.
    pub fn with_context(mut self, name: &str) -> Result<Self, RequestError> {
        let plain = !name.is_empty()
            && !name.starts_with('-')
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if !plain {
            return Err(RequestError::ContextInvalid {
                name: name.to_owned(),
            });
        }
        self.context = Some(name.to_owned());
        Ok(self)
    }

    /// The `docker` command with the context flag, if any. The caller adds the subcommand and its arguments.
    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        if let Some(context) = &self.context {
            command.arg("--context").arg(context);
        }
        command
    }

    /// Runs a control command (`info`, `image inspect`, `kill`, `rm`, `ps`) with a timeout and bounded output.
    fn control(&self, args: &[&str]) -> io::Result<ControlOutput> {
        let mut child = self
            .command()
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let overflow = Arc::new(AtomicBool::new(false));
        let io = match Io::start(&mut child, &[], CONTROL_OUTPUT_LIMIT, &overflow) {
            Ok(io) => io,
            Err(error) => {
                stop_child(&mut child);
                return Err(error);
            }
        };
        let ended = match wait_for_exit(&mut child, CONTROL_TIMEOUT, &overflow) {
            Ok(ended) => ended,
            Err(error) => {
                stop_child(&mut child);
                return Err(error);
            }
        };
        if ended.timed_out {
            stop_child(&mut child);
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the docker command did not finish in time",
            ));
        }
        if ended.code.is_none() {
            stop_child(&mut child);
            return Err(io::Error::other(
                "the docker command produced too much output or ended by a signal",
            ));
        }
        let (stdout, stderr) = io.finish();
        Ok(ControlOutput {
            code: ended.code,
            stdout: stdout.bytes,
            stderr: stderr.bytes,
        })
    }

    /// Maps a control command's I/O failure to why the runner is unavailable.
    fn unavailable_from(&self, error: &io::Error) -> Unavailable {
        match error.kind() {
            io::ErrorKind::NotFound => Unavailable::CliNotFound {
                program: self.program.display().to_string(),
            },
            io::ErrorKind::TimedOut => Unavailable::DaemonUnreachable {
                detail: error.to_string(),
            },
            _ => Unavailable::CliFailed {
                detail: error.to_string(),
            },
        }
    }

    /// Whether `container` is still listed by name, including stopped containers.
    fn listed(&self, container: &str) -> Result<bool, String> {
        let filter = format!("name=^{container}$");
        match self.control(&["ps", "-aq", "--filter", &filter]) {
            Ok(output) if output.code == Some(0) => Ok(!output.stdout.trim_ascii().is_empty()),
            Ok(output) => Err(first_line(&output.stderr)
                .unwrap_or_else(|| format!("docker ps exited with {:?}", output.code))),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Removes `container` by name and confirms it is gone. `stopped` is true when the runner stopped the run, so the
    /// container may still be running and is killed first.
    fn remove_container(
        &self,
        container: &str,
        child: &mut Child,
        stopped: bool,
    ) -> Result<(), RunError> {
        // The client is stopped first. Its container is then removed by name, because stopping the client does not.
        stop_child(child);
        if stopped {
            let _ = self.control(&["kill", "--signal", "KILL", container]);
        }
        let mut last = String::from("no removal attempt was made");
        for attempt in 0..CLEANUP_ATTEMPTS {
            if attempt > 0 {
                thread::sleep(CLEANUP_PAUSE);
            }
            let _ = self.control(&["rm", "-f", container]);
            match self.listed(container) {
                Ok(false) => return Ok(()),
                Ok(true) => last = "the container is still listed after removal".to_owned(),
                Err(detail) => last = detail,
            }
        }
        Err(RunError::CleanupFailed {
            container: container.to_owned(),
            detail: last,
        })
    }
}

impl Runner for DockerRunner {
    fn availability(&self) -> Result<(), Unavailable> {
        match self.control(&["info", "--format", "{{.ServerVersion}}"]) {
            Ok(output) if output.code == Some(0) => Ok(()),
            Ok(output) => Err(Unavailable::DaemonUnreachable {
                detail: first_line(&output.stderr)
                    .unwrap_or_else(|| format!("docker info exited with {:?}", output.code)),
            }),
            Err(error) => Err(self.unavailable_from(&error)),
        }
    }

    fn image_present(&self, image: &ImageRef) -> Result<bool, RunError> {
        let reference = image.to_string();
        let output = self
            .control(&["image", "inspect", "--format", "{{.Id}}", &reference])
            .map_err(|error| RunError::RunnerUnavailable(self.unavailable_from(&error)))?;
        if output.code == Some(0) {
            return Ok(true);
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("No such image") || stderr.contains("No such object") {
            return Ok(false);
        }
        Err(RunError::RunnerUnavailable(Unavailable::CliFailed {
            detail: first_line(&output.stderr)
                .unwrap_or_else(|| format!("docker image inspect exited with {:?}", output.code)),
        }))
    }

    fn run(&self, request: &RunRequest) -> Result<RunResult, RunError> {
        self.availability().map_err(RunError::RunnerUnavailable)?;
        if !self.image_present(request.image())? {
            return Err(RunError::ImageMissing {
                image: request.image().to_string(),
            });
        }
        let container = unique_container_name();
        let mut child = self
            .command()
            .args(docker_run_args(request, &container))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| RunError::RunnerUnavailable(self.unavailable_from(&error)))?;

        let started = Instant::now();
        let overflow = Arc::new(AtomicBool::new(false));
        let observed = observe(&mut child, request, &overflow);
        let elapsed = started.elapsed();
        let stopped = match &observed {
            Ok(observed) => observed.ended.timed_out || overflow.load(Ordering::Relaxed),
            Err(_) => true,
        };
        // Removal runs on every path, and its failure takes precedence: a container that may still exist is the
        // most important thing to report.
        self.remove_container(&container, &mut child, stopped)?;
        let Observed { ended, io } = observed?;
        let (stdout, stderr) = io.finish();
        classify(ended.code, ended.timed_out, stdout, stderr, elapsed)
    }
}

/// The output of a control command.
struct ControlOutput {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// How the client ended. `code` is `None` if it was signalled or stopped by the runner; `timed_out` is true if the
/// runner stopped it for the timeout.
struct Ended {
    code: Option<i32>,
    timed_out: bool,
}

/// A supervised run: how the client ended, and the reader threads for its output.
struct Observed {
    ended: Ended,
    io: Io,
}

/// Starts the writer for standard input and the readers for the two output streams, then waits for the client to end
/// or be stopped.
fn observe(
    child: &mut Child,
    request: &RunRequest,
    overflow: &Arc<AtomicBool>,
) -> Result<Observed, RunError> {
    let limit = usize::try_from(request.limits().output_bytes()).unwrap_or(usize::MAX);
    let io = Io::start(child, request.stdin(), limit, overflow).map_err(client_failed)?;
    let ended =
        wait_for_exit(child, request.limits().timeout(), overflow).map_err(client_failed)?;
    Ok(Observed { ended, io })
}

fn client_failed(error: io::Error) -> RunError {
    RunError::ClientFailed {
        detail: error.to_string(),
    }
}

/// The threads that feed stdin and drain the two output streams of a client.
struct Io {
    stdout: Option<JoinHandle<Capture>>,
    stderr: Option<JoinHandle<Capture>>,
}

impl Io {
    fn start(
        child: &mut Child,
        stdin: &[u8],
        limit: usize,
        overflow: &Arc<AtomicBool>,
    ) -> io::Result<Self> {
        if let Some(mut pipe) = child.stdin.take() {
            let bytes = stdin.to_vec();
            // Detached on purpose: it ends when the bytes are written, or when the client closes the pipe.
            thread::Builder::new()
                .name("runner-stdin".to_owned())
                .spawn(move || {
                    let _ = pipe.write_all(&bytes);
                })?;
        }
        let stdout = child
            .stdout
            .take()
            .map(|pipe| spawn_drain(pipe, limit, overflow))
            .transpose()?;
        let stderr = child
            .stderr
            .take()
            .map(|pipe| spawn_drain(pipe, limit, overflow))
            .transpose()?;
        Ok(Self { stdout, stderr })
    }

    /// Waits for both readers and returns what they captured. A reader that panicked yields nothing.
    fn finish(self) -> (Capture, Capture) {
        (join(self.stdout), join(self.stderr))
    }
}

fn spawn_drain<R: Read + Send + 'static>(
    pipe: R,
    limit: usize,
    overflow: &Arc<AtomicBool>,
) -> io::Result<JoinHandle<Capture>> {
    let overflow = Arc::clone(overflow);
    thread::Builder::new()
        .name("runner-output".to_owned())
        .spawn(move || drain(pipe, limit, &overflow))
}

fn join(handle: Option<JoinHandle<Capture>>) -> Capture {
    handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default()
}

/// Polls the client until it exits, the timeout passes, or the output overflows. On overflow or timeout the client is
/// left running, and the caller removes the container.
fn wait_for_exit(child: &mut Child, timeout: Duration, overflow: &AtomicBool) -> io::Result<Ended> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Ended {
                code: status.code(),
                timed_out: false,
            });
        }
        if overflow.load(Ordering::Relaxed) {
            return Ok(Ended {
                code: None,
                timed_out: false,
            });
        }
        if started.elapsed() >= timeout {
            return Ok(Ended {
                code: None,
                timed_out: true,
            });
        }
        thread::sleep(POLL);
    }
}

/// Kills a child process and reaps it. Failures are ignored, because the child may have exited already.
fn stop_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// The first non-empty line of some bytes, trimmed, for a diagnostic.
fn first_line(bytes: &[u8]) -> Option<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

/// A container name no other run in this process or another one is likely to use. Two hashes are seeded from the
/// operating system, and the process id and a counter make names from one process differ.
fn unique_container_name() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u32(std::process::id());
    hasher.write_u64(sequence);
    format!("hypertrial-run-{:016x}", hasher.finish())
}

/// The `docker run` arguments for one request, with every isolation flag in one place for review.
///
/// The image's own entrypoint is cleared, so `argv` is the whole command. Nothing from the host is passed in: the only
/// environment variables are the runner's `HOME` and `TMPDIR`, and the request's allowlisted ones.
pub(crate) fn docker_run_args(request: &RunRequest, container: &str) -> Vec<String> {
    let limits = request.limits();
    let mut args: Vec<String> = [
        "run",
        "--rm",
        "--interactive",
        "--pull",
        "never",
        "--network",
        "none",
        "--read-only",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--user",
        CONTAINER_USER,
        "--log-driver",
        "none",
        "--no-healthcheck",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    push_pair(&mut args, "--name", container.to_owned());
    push_pair(&mut args, "--cpus", limits.cpus().to_string());
    push_pair(&mut args, "--memory", format!("{}m", limits.memory_mib()));
    // Equal swap and memory limits leave no swap, so the memory limit is the whole allowance.
    push_pair(
        &mut args,
        "--memory-swap",
        format!("{}m", limits.memory_mib()),
    );
    push_pair(&mut args, "--pids-limit", limits.pids().to_string());
    push_pair(
        &mut args,
        "--mount",
        read_only_bind(request.snapshot(), SNAPSHOT_PATH),
    );
    if let Some(inputs) = request.inputs() {
        push_pair(&mut args, "--mount", read_only_bind(inputs, INPUTS_PATH));
    }
    push_pair(
        &mut args,
        "--tmpfs",
        format!(
            "{SCRATCH_PATH}:rw,exec,nosuid,nodev,size={}m,mode=1777",
            limits.scratch_mib()
        ),
    );
    push_pair(&mut args, "--env", format!("HOME={SCRATCH_PATH}"));
    push_pair(&mut args, "--env", format!("TMPDIR={SCRATCH_PATH}"));
    for (key, value) in request.env() {
        push_pair(&mut args, "--env", format!("{key}={value}"));
    }
    push_pair(&mut args, "--workdir", request.workdir().to_owned());
    push_pair(&mut args, "--entrypoint", String::new());
    args.push(request.image().to_string());
    args.extend(request.argv().iter().cloned());
    args
}

fn push_pair(args: &mut Vec<String>, flag: &str, value: String) {
    args.push(flag.to_owned());
    args.push(value);
}

/// A read-only bind mount. The source is canonical and checked to be mountable, so no comma or quote can change the
/// mount's options.
fn read_only_bind(source: &Path, target: &str) -> String {
    format!(
        "type=bind,source={},target={target},readonly",
        source.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::Limits;
    use std::collections::HashSet;

    const HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn snapshot() -> PathBuf {
        std::fs::canonicalize(std::env::temp_dir()).expect("temp dir exists")
    }

    fn request() -> RunRequest {
        RunRequest::new(
            &format!("docker.io/library/python@sha256:{HEX}"),
            vec![
                "python3".to_owned(),
                "-I".to_owned(),
                "-c".to_owned(),
                "print(1)".to_owned(),
            ],
            snapshot(),
        )
        .expect("valid request")
    }

    /// The value that follows `flag`, for every occurrence.
    fn values(args: &[String], flag: &str) -> Vec<String> {
        args.windows(2)
            .filter(|pair| pair[0] == flag)
            .map(|pair| pair[1].clone())
            .collect()
    }

    fn has_flag(args: &[String], flag: &str) -> bool {
        args.iter().any(|arg| arg == flag)
    }

    #[test]
    fn the_default_run_has_every_isolation_flag() {
        let args = docker_run_args(&request(), "hypertrial-run-test");
        assert_eq!(args[0], "run");
        assert!(has_flag(&args, "--rm"));
        assert_eq!(values(&args, "--name"), ["hypertrial-run-test"]);
        assert_eq!(values(&args, "--network"), ["none"]);
        assert!(has_flag(&args, "--read-only"));
        assert_eq!(values(&args, "--cap-drop"), ["ALL"]);
        assert_eq!(values(&args, "--security-opt"), ["no-new-privileges"]);
        assert_eq!(values(&args, "--user"), [CONTAINER_USER]);
        assert_eq!(values(&args, "--pull"), ["never"]);
        assert_eq!(values(&args, "--entrypoint"), [""]);
        assert!(has_flag(&args, "--no-healthcheck"));
        assert_eq!(values(&args, "--log-driver"), ["none"]);
    }

    #[test]
    fn the_run_is_never_privileged_and_takes_no_host_namespaces_or_devices() {
        let args = docker_run_args(&request(), "n");
        for flag in [
            "--privileged",
            "--cap-add",
            "--device",
            "--pid",
            "--ipc",
            "--uts",
            "--userns",
            "--network-alias",
            "--env-file",
            "--volume",
            "-v",
            "--volumes-from",
            "--add-host",
            "--gpus",
            "--ulimit",
            "--runtime",
        ] {
            assert!(!has_flag(&args, flag), "{flag} must not appear");
        }
        assert!(!args.iter().any(|arg| arg.starts_with("--privileged")));
        assert!(!args.iter().any(|arg| arg == "host" || arg == "--net=host"));
    }

    #[test]
    fn the_only_mounts_are_the_snapshot_read_only_and_the_scratch_tmpfs() {
        let args = docker_run_args(&request(), "n");
        let mounts = values(&args, "--mount");
        assert_eq!(mounts.len(), 1);
        assert!(mounts[0].starts_with("type=bind,source="));
        assert!(mounts[0].ends_with(",target=/snapshot,readonly"));
        assert_eq!(
            values(&args, "--tmpfs"),
            ["/scratch:rw,exec,nosuid,nodev,size=256m,mode=1777"]
        );
    }

    #[test]
    fn the_inputs_mount_is_added_read_only_only_when_given() {
        let inputs = std::env::temp_dir();
        let with = request().with_inputs(&inputs).expect("inputs directory");
        let args = docker_run_args(&with, "n");
        let mounts = values(&args, "--mount");
        assert_eq!(mounts.len(), 2);
        assert!(mounts[1].ends_with(",target=/inputs,readonly"));
    }

    #[test]
    fn no_host_environment_reaches_the_container() {
        let args = docker_run_args(&request(), "n");
        let env = values(&args, "--env");
        assert_eq!(env, ["HOME=/scratch", "TMPDIR=/scratch"]);
        assert!(env.iter().all(|entry| entry.contains('=')));
        assert!(!args.iter().any(|arg| arg == "-e"));
    }

    #[test]
    fn an_allowlisted_variable_is_passed_as_key_and_value() {
        let request = request().with_env("TZ", "UTC").expect("TZ is allowlisted");
        let args = docker_run_args(&request, "n");
        assert_eq!(
            values(&args, "--env"),
            ["HOME=/scratch", "TMPDIR=/scratch", "TZ=UTC"]
        );
    }

    #[test]
    fn the_image_is_pinned_by_digest_and_argv_follows_it_unchanged() {
        let args = docker_run_args(&request(), "n");
        let image_position = args
            .iter()
            .position(|arg| arg == &format!("docker.io/library/python@sha256:{HEX}"))
            .expect("image argument present");
        assert_eq!(
            &args[image_position + 1..],
            ["python3", "-I", "-c", "print(1)"]
        );
        assert!(
            !args[..image_position]
                .iter()
                .any(|arg| arg == "sh" || arg == "-c")
        );
    }

    #[test]
    fn the_working_directory_defaults_to_scratch_and_can_change() {
        assert_eq!(
            values(&docker_run_args(&request(), "n"), "--workdir"),
            ["/scratch"]
        );
        let moved = request().with_workdir("/snapshot").expect("absolute path");
        assert_eq!(
            values(&docker_run_args(&moved, "n"), "--workdir"),
            ["/snapshot"]
        );
    }

    #[test]
    fn every_limit_reaches_its_flag() {
        let limits =
            Limits::new(Duration::from_secs(30), 512, 2, 64, 128, 4096).expect("valid limits");
        let args = docker_run_args(&request().with_limits(limits), "n");
        assert_eq!(values(&args, "--memory"), ["512m"]);
        assert_eq!(values(&args, "--memory-swap"), ["512m"]);
        assert_eq!(values(&args, "--cpus"), ["2"]);
        assert_eq!(values(&args, "--pids-limit"), ["64"]);
        assert_eq!(
            values(&args, "--tmpfs"),
            ["/scratch:rw,exec,nosuid,nodev,size=128m,mode=1777"]
        );
    }

    #[test]
    fn the_default_limits_are_the_ones_the_arguments_carry() {
        let args = docker_run_args(&request(), "n");
        assert_eq!(values(&args, "--memory"), ["1024m"]);
        assert_eq!(values(&args, "--cpus"), ["1"]);
        assert_eq!(values(&args, "--pids-limit"), ["256"]);
    }

    #[test]
    fn container_names_are_unique_and_valid() {
        let names: HashSet<String> = (0..1000).map(|_| unique_container_name()).collect();
        assert_eq!(names.len(), 1000);
        for name in &names {
            assert!(name.starts_with("hypertrial-run-"));
            assert!(name.len() <= 63);
            assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
        }
    }

    #[test]
    fn a_context_name_that_could_be_an_option_is_refused() {
        assert!(DockerRunner::new().with_context("colima").is_ok());
        for name in ["", "-x", "a b", "a,b", "a/b"] {
            assert!(
                matches!(
                    DockerRunner::new().with_context(name),
                    Err(RequestError::ContextInvalid { .. })
                ),
                "{name:?} must be refused"
            );
        }
    }

    #[test]
    fn a_read_only_bind_names_its_source_and_target() {
        let bind = read_only_bind(Path::new("/tmp/source"), "/snapshot");
        assert_eq!(
            bind,
            "type=bind,source=/tmp/source,target=/snapshot,readonly"
        );
    }
}
