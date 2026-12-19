//! The Docker implementation of [`Runner`]. It drives the Docker CLI of the runner VM's context.
//!
//! A run creates two volumes per tree, copies the archived snapshot and inputs into them through a never-started helper
//! container, creates the target with those volumes mounted read-only, starts it with `start --attach`, reads its state,
//! and removes everything by name. The target is never created with `--rm`, so its state is still there to read.
//! Stopping the client does not stop the container, so every path removes the objects by name and confirms they are gone.

use crate::args::{self, Names};
use crate::cancel::CancelHandle;
use crate::colima;
use crate::error::{RunError, Unavailable};
use crate::gate;
use crate::image::ImageRef;
use crate::process::{self, ControlOutput, Io, Stop, first_line, stop_child, wait_for_exit};
use crate::request::RunRequest;
use crate::result::{ContainerState, Facts, RunResult, decide};
use crate::runner::Runner;
use crate::staging;
use hypertrial_contracts::Digest;
use serde_json::Value;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long a control command (info, image inspect, state, kill, rm, ps) may take.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the archive copy into a created container may take.
const STAGE_TIMEOUT: Duration = Duration::from_secs(120);
/// How many times removal is attempted and confirmed before the container is reported as possibly present.
const CLEANUP_ATTEMPTS: usize = 5;
/// The pause between removal attempts.
const CLEANUP_PAUSE: Duration = Duration::from_millis(200);
/// The `docker info` fields the engine check reads: platform, server version, then the three limit capabilities.
const ENGINE_FORMAT: &str = "{{.OSType}}/{{.Architecture}} {{.ServerVersion}} {{.MemoryLimit}} {{.CPUCfsQuota}} {{.PidsLimit}}";
/// Set once the orphan sweep has run in this process.
static SWEPT: AtomicBool = AtomicBool::new(false);

/// Runs containers in the runner VM through the Docker CLI.
///
/// The CLI always talks to the VM's context, `colima-hypertrial-runner`. `DOCKER_HOST`, `DOCKER_CONTEXT`,
/// `DOCKER_TLS_VERIFY`, `DOCKER_CERT_PATH` and `DOCKER_API_VERSION` are removed from the CLI's environment, and
/// `DOCKER_CONFIG` points at a runner-owned directory that holds no credentials and no plugins: only the context
/// metadata, linked from the user's Docker configuration.
///
/// Every run first checks the VM against its pin (see the crate README). The runner never starts the VM.
#[derive(Debug, Clone)]
pub struct DockerRunner {
    program: PathBuf,
    vm_check: bool,
    cancel: CancelHandle,
}

impl Default for DockerRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl DockerRunner {
    /// A runner for the Hypertrial VM, using `docker` from `PATH`.
    pub fn new() -> Self {
        Self {
            program: PathBuf::from("docker"),
            vm_check: true,
            cancel: CancelHandle::new(),
        }
    }

    /// Uses `program` as the Docker CLI and skips the VM check. For tests against a stand-in CLI only: it is compiled
    /// only with the `fake` feature, so production code cannot skip the VM check.
    #[cfg(feature = "fake")]
    #[must_use]
    pub fn with_program(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            vm_check: false,
            cancel: CancelHandle::new(),
        }
    }

    /// Ties this runner's runs to `cancel`. A cancelled handle refuses new runs and stops the running one.
    #[must_use]
    pub fn with_cancel(mut self, cancel: CancelHandle) -> Self {
        self.cancel = cancel;
        self
    }

    /// The Docker CLI command for the runner's context, with the environment set as the type documents.
    pub(crate) fn docker_command(&self) -> io::Result<Command> {
        let mut command = Command::new(&self.program);
        command
            .env_remove("DOCKER_HOST")
            .env_remove("DOCKER_CONTEXT")
            .env_remove("DOCKER_TLS_VERIFY")
            .env_remove("DOCKER_CERT_PATH")
            .env_remove("DOCKER_API_VERSION")
            .env("DOCKER_CONFIG", config_dir()?)
            .arg("--context")
            .arg(colima::CONTEXT);
        Ok(command)
    }

    /// Runs a Docker command to completion, with a timeout and bounded output.
    pub(crate) fn docker_control<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        timeout: Duration,
        stdin: Option<&[u8]>,
    ) -> io::Result<ControlOutput> {
        let mut command = self.docker_command()?;
        command.args(args);
        process::control(command, timeout, stdin)
    }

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

    fn check_cancelled(&self) -> Result<(), RunError> {
        if self.cancel.is_cancelled() {
            Err(RunError::Cancelled)
        } else {
            Ok(())
        }
    }

    /// The engine must be Linux on arm64 and must enforce memory, CPU and process limits. A daemon that cannot is
    /// refused, not warned about.
    fn check_engine(&self) -> Result<(), Unavailable> {
        let output = self
            .docker_control(&["info", "--format", ENGINE_FORMAT], CONTROL_TIMEOUT, None)
            .map_err(|error| self.unavailable_from(&error))?;
        if output.code != Some(0) {
            return Err(Unavailable::DaemonUnreachable {
                detail: first_line(&output.stderr)
                    .unwrap_or_else(|| format!("docker info exited with {:?}", output.code)),
            });
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [platform, _version, ..] = fields.as_slice() else {
            return Err(Unavailable::EngineUnsuitable {
                detail: "docker info printed an unexpected answer".to_owned(),
            });
        };
        if !matches!(*platform, "linux/aarch64" | "linux/arm64") {
            return Err(Unavailable::EngineUnsuitable {
                detail: format!("the engine is {platform}, not linux/arm64"),
            });
        }
        if fields.len() != 5 || fields[2..].iter().any(|value| *value != "true") {
            return Err(Unavailable::EngineUnsuitable {
                detail: "the engine cannot enforce memory, CPU and process limits".to_owned(),
            });
        }
        Ok(())
    }

    /// The image's ID, platform and declared volumes, or `None` when it is not present locally. Never pulls.
    fn image_info(&self, image: &ImageRef) -> Result<Option<ImageInfo>, RunError> {
        let reference = image.to_string();
        let output = self
            .docker_control(
                &["image", "inspect", "--format", "{{json .}}", &reference],
                CONTROL_TIMEOUT,
                None,
            )
            .map_err(|error| RunError::RunnerUnavailable(self.unavailable_from(&error)))?;
        if output.code != Some(0) {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.contains("No such image") || stderr.contains("No such object") {
                return Ok(None);
            }
            return Err(RunError::RunnerUnavailable(Unavailable::CliFailed {
                detail: first_line(&output.stderr).unwrap_or_else(|| {
                    format!("docker image inspect exited with {:?}", output.code)
                }),
            }));
        }
        let unexpected = || {
            RunError::RunnerUnavailable(Unavailable::CliFailed {
                detail: "docker image inspect printed an unexpected answer".to_owned(),
            })
        };
        let value: Value = serde_json::from_slice(&output.stdout).map_err(|_| unexpected())?;
        let id = value
            .get("Id")
            .and_then(Value::as_str)
            .and_then(|text| text.strip_prefix("sha256:"))
            .and_then(|hex| Digest::from_hex(hex).ok())
            .ok_or_else(unexpected)?;
        let os = value.get("Os").and_then(Value::as_str).unwrap_or("");
        let architecture = value
            .get("Architecture")
            .and_then(Value::as_str)
            .unwrap_or("");
        // Docker omits an empty Volumes key; an empty object declares nothing, as in v1.
        let volumes_declared = match value.get("Config").and_then(|config| config.get("Volumes")) {
            None | Some(Value::Null) => false,
            Some(Value::Object(map)) => !map.is_empty(),
            Some(_) => true,
        };
        Ok(Some(ImageInfo {
            id: format!("sha256:{id}"),
            platform: format!("{os}/{architecture}"),
            volumes_declared,
        }))
    }

    /// Removes the containers and volumes that earlier processes of this engine left behind: each carries the runner
    /// label and the id of the process that created it, and an object whose process is gone is removed. Runs once per
    /// process. Failures are ignored, because the daemon may be down; the run that follows reports that.
    fn sweep_orphans(&self) {
        if SWEPT.swap(true, Ordering::Relaxed) {
            return;
        }
        if let Ok(output) =
            self.docker_control(&args::container_labelled_args(), CONTROL_TIMEOUT, None)
            && output.code == Some(0)
        {
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                let mut fields = line.split_whitespace();
                let (Some(id), Some(owner)) = (fields.next(), fields.next()) else {
                    continue;
                };
                if owner.parse::<u32>().is_ok_and(|pid| !process_alive(pid)) {
                    let _ = self.docker_control(
                        &args::container_remove_args(id),
                        CONTROL_TIMEOUT,
                        None,
                    );
                }
            }
        }
        let Ok(output) = self.docker_control(&args::volume_labelled_args(), CONTROL_TIMEOUT, None)
        else {
            return;
        };
        if output.code != Some(0) {
            return;
        }
        for name in String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            let owner = self.docker_control(&args::volume_owner_args(name), CONTROL_TIMEOUT, None);
            let owner = owner.ok().filter(|out| out.code == Some(0));
            let owner = owner.and_then(|out| {
                String::from_utf8_lossy(&out.stdout)
                    .trim()
                    .parse::<u32>()
                    .ok()
            });
            if owner.is_some_and(|pid| !process_alive(pid)) {
                let _ = self.docker_control(&args::volume_remove_args(name), CONTROL_TIMEOUT, None);
            }
        }
    }

    /// The container's state, or `None` when it cannot be read.
    fn read_state(&self, name: &str) -> Option<ContainerState> {
        let output = self
            .docker_control(&args::state_args(name), CONTROL_TIMEOUT, None)
            .ok()?;
        if output.code != Some(0) {
            return None;
        }
        ContainerState::parse(&output.stdout)
    }

    /// Kills a container by name. Best effort: it may have stopped already.
    fn kill_container(&self, name: &str) {
        let _ = self.docker_control(&["kill", "--signal", "KILL", name], CONTROL_TIMEOUT, None);
    }

    /// Whether the listing command prints anything, which means the object it names still exists.
    fn listed(&self, arguments: &[String]) -> Result<bool, String> {
        match self.docker_control(arguments, CONTROL_TIMEOUT, None) {
            Ok(output) if output.code == Some(0) => Ok(!output.stdout.trim_ascii().is_empty()),
            Ok(output) => Err(first_line(&output.stderr)
                .unwrap_or_else(|| format!("docker exited with {:?}", output.code))),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Removes an object by force and confirms it is gone, with bounded attempts.
    fn remove_until_gone(
        &self,
        name: &str,
        remove: &[String],
        listed: &[String],
    ) -> Result<(), RunError> {
        let mut last = String::from("no removal attempt was made");
        for attempt in 0..CLEANUP_ATTEMPTS {
            if attempt > 0 {
                std::thread::sleep(CLEANUP_PAUSE);
            }
            let _ = self.docker_control(remove, CONTROL_TIMEOUT, None);
            match self.listed(listed) {
                Ok(false) => return Ok(()),
                Ok(true) => last = "it is still listed after removal".to_owned(),
                Err(detail) => last = detail,
            }
        }
        Err(RunError::CleanupFailed {
            container: name.to_owned(),
            detail: last,
        })
    }

    /// Removes every container and volume of a run, containers first, and confirms each is gone. The first object that
    /// cannot be confirmed gone is the error.
    fn remove_run(&self, names: &Names) -> Result<(), RunError> {
        for name in [names.container.as_str(), names.stage.as_str()] {
            self.remove_until_gone(
                name,
                &args::container_remove_args(name),
                &args::container_listed_args(name),
            )?;
        }
        for name in names.volumes() {
            self.remove_until_gone(
                name,
                &args::volume_remove_args(name),
                &args::volume_listed_args(name),
            )?;
        }
        Ok(())
    }

    /// Creates the volumes and the helper, copies the archive into the volumes, creates the target, starts it and reads
    /// its state. Errors before the start are [`RunError::NeverStarted`]; the caller removes everything on every path.
    fn execute(
        &self,
        request: &RunRequest,
        image: &ImageInfo,
        names: &Names,
        archive: &[u8],
    ) -> Result<Facts, RunError> {
        let owner = std::process::id();
        for volume in names.volumes() {
            expect_success(
                "volume",
                self.docker_control(
                    &args::volume_create_args(volume, owner),
                    CONTROL_TIMEOUT,
                    None,
                ),
            )?;
        }
        expect_success(
            "stage",
            self.docker_control(
                &args::stage_create_args(request, names, owner),
                CONTROL_TIMEOUT,
                None,
            ),
        )?;
        expect_success(
            "stage",
            self.docker_control(
                &["cp", "-", &format!("{}:/", names.stage)],
                STAGE_TIMEOUT,
                Some(archive),
            ),
        )?;
        expect_success(
            "create",
            self.docker_control(
                &args::create_args(request, names, owner),
                CONTROL_TIMEOUT,
                None,
            ),
        )?;
        self.check_cancelled()?;

        let name = names.container.as_str();
        let mut command = self
            .docker_command()
            .map_err(|error| RunError::NeverStarted {
                step: "start",
                detail: error.to_string(),
            })?;
        command
            .args(args::start_args(name))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|error| RunError::NeverStarted {
            step: "start",
            detail: error.to_string(),
        })?;
        let limit = usize::try_from(request.limits().output_bytes()).unwrap_or(usize::MAX);
        let overflow = Arc::new(AtomicBool::new(false));
        let io = match Io::start(&mut child, request.stdin(), limit, &overflow) {
            Ok(io) => io,
            Err(error) => {
                stop_child(&mut child);
                self.kill_container(name);
                return Err(RunError::Undetermined {
                    detail: format!("the start command could not be supervised: {error}"),
                });
            }
        };
        let started = Instant::now();
        let ended = match wait_for_exit(
            &mut child,
            request.limits().timeout(),
            &overflow,
            self.cancel.flag(),
        ) {
            Ok(ended) => ended,
            Err(error) => {
                stop_child(&mut child);
                self.kill_container(name);
                let _ = io.finish();
                return Err(RunError::Undetermined {
                    detail: format!("the start command could not be supervised: {error}"),
                });
            }
        };
        let duration = started.elapsed();
        stop_child(&mut child);
        if ended.stop.is_some() {
            self.kill_container(name);
        }
        let state = self.read_state(name);
        if ended.stop.is_none() {
            // The client ended by itself. The state must show the command finished or never began; anything else
            // means the client was detached from a container that still runs, and nothing it printed is trustworthy.
            let settled = matches!(
                state.as_ref().map(|state| state.status.as_str()),
                Some("exited" | "created")
            );
            if !settled {
                self.kill_container(name);
                let status = state.map_or_else(|| "unreadable".to_owned(), |state| state.status);
                let _ = io.finish();
                return Err(RunError::Undetermined {
                    detail: format!("the container is {status} after the start command ended"),
                });
            }
        }
        let (stdout, stderr) = io.finish();
        Ok(Facts {
            image_id: image.id.clone(),
            timed_out: ended.stop == Some(Stop::Timeout),
            cancelled: ended.stop == Some(Stop::Cancelled),
            stdout,
            stderr,
            state,
            duration,
        })
    }
}

impl Runner for DockerRunner {
    fn availability(&self) -> Result<(), Unavailable> {
        if self.vm_check {
            colima::check_vm(self)?;
        }
        self.check_engine()
    }

    fn image_present(&self, image: &ImageRef) -> Result<bool, RunError> {
        self.image_info(image).map(|info| info.is_some())
    }

    fn run(&self, request: &RunRequest) -> Result<RunResult, RunError> {
        self.check_cancelled()?;
        self.availability().map_err(RunError::RunnerUnavailable)?;
        let image = self
            .image_info(request.image())?
            .ok_or_else(|| RunError::ImageMissing {
                image: request.image().to_string(),
            })?;
        if image.platform != "linux/arm64" {
            return Err(RunError::ImageRefused {
                image: request.image().to_string(),
                reason: "the image is not linux/arm64",
            });
        }
        if image.volumes_declared {
            return Err(RunError::ImageRefused {
                image: request.image().to_string(),
                reason: "the image declares volumes, which the runner refuses",
            });
        }
        self.sweep_orphans();
        let archive = staging::archive(request.snapshot(), request.inputs())?;
        let Some(_permit) = gate::acquire(self.cancel.flag()) else {
            return Err(RunError::Cancelled);
        };
        self.check_cancelled()?;

        let names = Names::new(&args::unique_name(), request.inputs().is_some());
        let result = self.execute(request, &image, &names, &archive);
        // Removal runs on every path, and its failure takes precedence: a container or volume that may still exist is the
        // most important thing to report.
        self.remove_run(&names)?;
        decide(result?)
    }
}

/// The image facts a run depends on, read before the container is created.
struct ImageInfo {
    id: String,
    platform: String,
    volumes_declared: bool,
}

/// Maps a control command's outcome to a step result: success, or the step that failed and why.
fn expect_success(
    step: &'static str,
    result: io::Result<ControlOutput>,
) -> Result<ControlOutput, RunError> {
    match result {
        Ok(output) if output.code == Some(0) => Ok(output),
        Ok(output) => Err(RunError::NeverStarted {
            step,
            detail: first_line(&output.stderr)
                .unwrap_or_else(|| format!("docker exited with {:?}", output.code)),
        }),
        Err(error) => Err(RunError::NeverStarted {
            step,
            detail: error.to_string(),
        }),
    }
}

/// The directory `DOCKER_CONFIG` points at. It holds an empty configuration, so no credentials or plugins are read,
/// and a link to the user's context metadata, so the VM's context resolves by name.
fn config_dir() -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?;
    let home = PathBuf::from(home);
    let dir = home.join(".hypertrial").join("docker-config");
    fs::create_dir_all(&dir)?;
    let configuration = dir.join("config.json");
    if fs::symlink_metadata(&configuration).is_err() {
        fs::write(&configuration, b"{}\n")?;
    }
    let contexts = dir.join("contexts");
    if fs::symlink_metadata(&contexts).is_err() {
        std::os::unix::fs::symlink(home.join(".docker").join("contexts"), &contexts)?;
    }
    Ok(dir)
}

/// Whether a process with this id exists. An unknown answer counts as alive, so nothing is removed on doubt.
fn process_alive(pid: u32) -> bool {
    Command::new("sh")
        .args(["-c", "kill -0 \"$1\" 2>/dev/null", "sh"])
        .arg(pid.to_string())
        .status()
        .map_or(true, |status| status.success())
}
