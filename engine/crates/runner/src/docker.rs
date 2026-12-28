//! The Docker implementation of [`Runner`]. It drives the Docker CLI of the runner VM's context.
//!
//! A run takes the single run slot, checks the VM, creates the volumes of the snapshot and inputs, copies the archive
//! into them through a never-started helper container, creates the target with those volumes mounted read-only, and
//! starts it with `start --attach`. While it runs, the daemon's events for the target are watched, so a kill or stop
//! the runner did not issue is seen. The target's state is then read and everything is removed by name. The target is
//! never created with `--rm`, so its state is still there to read. Stopping the client does not stop the container, so
//! every path removes the objects by name and confirms they are gone.

use crate::args::{self, Names};
use crate::cancel::CancelHandle;
use crate::colima;
use crate::error::{RunError, Unavailable};
use crate::gate;
use crate::image::ImageRef;
use crate::process::{self, ControlOutput, Feed, Io, Stop, first_line, stop_child, wait_for_exit};
use crate::request::RunRequest;
use crate::result::{ContainerState, Facts, RunResult, decide};
use crate::runner::Runner;
use crate::staging::{self, Plan};
use hypertrial_contracts::Digest;
use serde_json::Value;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long a control command (info, image inspect, state, kill, rm, ps) may take.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the archive copy into the helper may take.
const STAGE_TIMEOUT: Duration = Duration::from_secs(120);
/// How many times a removal is attempted and confirmed before the object is reported as possibly present.
const CLEANUP_ATTEMPTS: usize = 5;
/// The pause between removal attempts.
const CLEANUP_PAUSE: Duration = Duration::from_millis(200);
/// How long a run waits for the daemon to report that the target's container died. The report follows the death at
/// once; a longer wait means the daemon has lost the event.
const DIE_WAIT: Duration = Duration::from_secs(10);
/// How long the events watch may outlive the run's own timeout, so that it ends by itself if the engine is killed.
const EVENTS_GRACE: Duration = Duration::from_secs(120);
/// The `docker info` fields the engine check reads: platform, server version, then the three limit capabilities.
const ENGINE_FORMAT: &str = "{{.OSType}}/{{.Architecture}} {{.ServerVersion}} {{.MemoryLimit}} {{.CPUCfsQuota}} {{.PidsLimit}}";
/// The only directories the default binaries are looked up in, in this order. The last is where Docker Desktop installs
/// its CLI. The runner never resolves a program through `PATH`.
pub(crate) const SEARCH_DIRS: [&str; 4] = [
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/usr/bin",
    "/Applications/Docker.app/Contents/Resources/bin",
];

/// Runs containers in the runner VM through the Docker CLI.
///
/// The CLI always talks to the VM's context, `colima-hypertrial-runner`. `DOCKER_HOST`, `DOCKER_CONTEXT`,
/// `DOCKER_TLS_VERIFY`, `DOCKER_CERT_PATH` and `DOCKER_API_VERSION` are removed from the CLI's environment, and
/// `DOCKER_CONFIG` points at a runner-owned directory that holds no credentials and no plugins: only the context
/// metadata, linked from the user's Docker configuration.
///
/// The `docker` and `colima` binaries are absolute paths, fixed at construction. Every run first checks the VM against
/// its pin (see the crate README). The runner never starts the VM.
#[derive(Debug, Clone)]
pub struct DockerRunner {
    docker: PathBuf,
    colima: PathBuf,
    vm_check: bool,
    cancel: CancelHandle,
    shared: Arc<Shared>,
}

/// Objects that failed removal, shared by clones of one runner.
#[derive(Debug, Default)]
struct Shared {
    pending: Mutex<Vec<Object>>,
}

/// A container or volume the runner created.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Object {
    Container(String),
    Volume(String),
}

impl Object {
    fn name(&self) -> &str {
        match self {
            Self::Container(name) | Self::Volume(name) => name,
        }
    }
}

impl Default for DockerRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl DockerRunner {
    /// A runner for the Hypertrial VM. `docker` and `colima` are found in `/opt/homebrew/bin`, `/usr/local/bin` or
    /// `/usr/bin`; a binary that is not there
    /// is reported as not installed, never looked up on `PATH`.
    pub fn new() -> Self {
        Self::with_binaries(resolve("docker"), resolve("colima"))
    }

    /// A runner that uses these binaries. Each must be an absolute path: a relative one is refused at its first use, so
    /// nothing is ever resolved through `PATH`.
    pub fn with_binaries(docker: impl Into<PathBuf>, colima: impl Into<PathBuf>) -> Self {
        Self {
            docker: docker.into(),
            colima: colima.into(),
            vm_check: true,
            cancel: CancelHandle::new(),
            shared: Arc::new(Shared::default()),
        }
    }

    /// Uses `program` as the Docker CLI and skips the VM check. For tests against a stand-in CLI only: it is compiled
    /// only with the `fake` feature, so production code cannot skip the VM check.
    #[cfg(feature = "fake")]
    #[must_use]
    pub fn with_program(program: impl Into<PathBuf>) -> Self {
        Self {
            vm_check: false,
            ..Self::with_binaries(program, resolve("colima"))
        }
    }

    /// Ties this runner's runs to `cancel`. A cancelled handle refuses new runs and stops the running one.
    #[must_use]
    pub fn with_cancel(mut self, cancel: CancelHandle) -> Self {
        self.cancel = cancel;
        self
    }

    pub(crate) fn colima_path(&self) -> &Path {
        &self.colima
    }

    /// The Docker CLI command for the runner's context, with the environment set as the type documents.
    pub(crate) fn docker_command(&self) -> io::Result<Command> {
        if !self.docker.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("docker was not found in {}", SEARCH_DIRS.join(", ")),
            ));
        }
        let mut command = Command::new(&self.docker);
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
        feed: Feed,
    ) -> io::Result<ControlOutput> {
        let mut command = self.docker_command()?;
        command.args(args);
        process::control(command, timeout, feed)
    }

    pub(crate) fn unavailable_from(&self, error: &io::Error) -> Unavailable {
        match error.kind() {
            io::ErrorKind::NotFound => Unavailable::CliNotFound {
                program: self.docker.display().to_string(),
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
            .docker_control(
                &["info", "--format", ENGINE_FORMAT],
                CONTROL_TIMEOUT,
                Feed::Closed,
            )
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
                Feed::Closed,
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

    /// With the runner lock held, refuse uncertain ownership and remove dead owners' objects before every run.
    fn sweep_orphans(&self) -> Result<(), RunError> {
        let containers = self.sweep_output(&args::container_labelled_args())?;
        for line in containers.lines().filter(|line| !line.is_empty()) {
            let mut fields = line.split_whitespace();
            let name = fields.next().filter(|name| valid_sweep_name(name));
            let owner = fields.next().and_then(sweep_owner);
            let (Some(name), Some(owner), None) = (name, owner, fields.next()) else {
                return Err(sweep_error("invalid container listing"));
            };
            self.remove_dead_object(Object::Container(name.to_owned()), owner)?;
        }
        let volumes = self.sweep_output(&args::volume_labelled_args())?;
        for name in volumes.lines().filter(|line| !line.is_empty()) {
            if !valid_sweep_name(name) {
                return Err(sweep_error("invalid volume listing"));
            }
            let output = self.sweep_output(&args::volume_owner_args(name))?;
            let owner =
                sweep_owner(output.trim()).ok_or_else(|| sweep_error("invalid volume owner"))?;
            self.remove_dead_object(Object::Volume(name.to_owned()), owner)?;
        }
        Ok(())
    }

    fn sweep_output(&self, arguments: &[String]) -> Result<String, RunError> {
        let output = self
            .docker_control(arguments, CONTROL_TIMEOUT, Feed::Closed)
            .map_err(|error| sweep_error(&format!("listing failed: {error}")))?;
        if output.code != Some(0) {
            return Err(sweep_error("listing exited unsuccessfully"));
        }
        if !output.stdout.is_empty() && !output.stdout.ends_with(b"\n") {
            return Err(sweep_error("listing was incomplete"));
        }
        String::from_utf8(output.stdout).map_err(|_| sweep_error("listing was not UTF-8"))
    }

    fn remove_dead_object(&self, object: Object, owner: u32) -> Result<(), RunError> {
        if process_alive(owner) {
            return Err(sweep_error("runner object has a live or uncertain owner"));
        }
        match self.remove_or_keep(object) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// The container's state, or `None` when it cannot be read.
    fn read_state(&self, name: &str) -> Option<ContainerState> {
        let output = self
            .docker_control(&args::state_args(name), CONTROL_TIMEOUT, Feed::Closed)
            .ok()?;
        if output.code != Some(0) {
            return None;
        }
        ContainerState::parse(&output.stdout)
    }

    /// Stops the target as the runner, not an outside party, does. The watch is told first, so the kill's own event is
    /// not taken for an outside stop. Best effort: the container may have stopped already.
    fn stop_container(&self, name: &str, watch: &Watch) {
        watch.issue_stop();
        let _ = self.docker_control(
            &["kill", "--signal", "KILL", name],
            CONTROL_TIMEOUT,
            Feed::Closed,
        );
    }

    /// Whether the listing command prints anything, which means the object it names still exists.
    fn listed(&self, arguments: &[String]) -> Result<bool, String> {
        match self.docker_control(arguments, CONTROL_TIMEOUT, Feed::Closed) {
            Ok(output) if output.code == Some(0) => Ok(!output.stdout.trim_ascii().is_empty()),
            Ok(output) => Err(first_line(&output.stderr)
                .unwrap_or_else(|| format!("docker exited with {:?}", output.code))),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Removes one object by force and confirms it is gone, with bounded attempts.
    fn remove(&self, object: &Object) -> Result<(), RunError> {
        let name = object.name();
        let (remove, listed) = match object {
            Object::Container(name) => (
                args::container_remove_args(name),
                args::container_listed_args(name),
            ),
            Object::Volume(name) => (
                args::volume_remove_args(name),
                args::volume_listed_args(name),
            ),
        };
        let mut last = String::from("no removal attempt was made");
        for attempt in 0..CLEANUP_ATTEMPTS {
            if attempt > 0 {
                thread::sleep(CLEANUP_PAUSE);
            }
            let _ = self.docker_control(&remove, CONTROL_TIMEOUT, Feed::Closed);
            match self.listed(&listed) {
                Ok(false) => return Ok(()),
                Ok(true) => last = "it is still listed after removal".to_owned(),
                Err(detail) => last = detail,
            }
        }
        Err(RunError::CleanupFailed {
            container: name.to_owned(),
            detail: last,
            verdict: None,
        })
    }

    /// Removes an object, and records it as pending if it cannot be confirmed gone.
    fn remove_or_keep(&self, object: Object) -> Option<RunError> {
        match self.remove(&object) {
            Ok(()) => None,
            Err(error) => {
                let mut pending = self.pending();
                if !pending.contains(&object) {
                    pending.push(object);
                }
                Some(error)
            }
        }
    }

    /// Removes the objects of a run: its target and helper, then the volumes this run created. A volume that already
    /// existed was never created here and is not touched. Every removal is attempted before the first failure is
    /// reported, and each failure is recorded as pending.
    fn remove_run(&self, containers: &[String], volumes: &[String]) -> Result<(), RunError> {
        let mut objects: Vec<Object> = containers.iter().cloned().map(Object::Container).collect();
        objects.extend(volumes.iter().cloned().map(Object::Volume));
        let mut first = None;
        for object in objects {
            if let Some(error) = self.remove_or_keep(object) {
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }

    /// Retries the objects that earlier runs could not remove. A run is refused while any remains, so a leftover is never
    /// joined by a second one.
    fn retry_pending(&self) -> Result<(), RunError> {
        let pending: Vec<Object> = self.pending().clone();
        for object in pending {
            match self.remove(&object) {
                Ok(()) => self.pending().retain(|kept| kept != &object),
                Err(error) => {
                    return Err(RunError::CleanupFailed {
                        container: object.name().to_owned(),
                        detail: format!("a previous run's leftover is still present: {error}"),
                        verdict: None,
                    });
                }
            }
        }
        Ok(())
    }

    fn pending(&self) -> MutexGuard<'_, Vec<Object>> {
        self.shared
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Creates the volumes and the helper, copies the plan into the volumes, creates the target, starts it under the
    /// events watch, and reads its state. Errors before the start are [`RunError::NeverStarted`]; the caller removes
    /// everything on every path.
    fn execute(
        &self,
        request: &RunRequest,
        image: &ImageInfo,
        names: &Names,
        plan: Plan,
        created_volumes: &mut Vec<String>,
    ) -> Result<Facts, RunError> {
        let owner = std::process::id();
        for volume in names.volumes() {
            let exists = self
                .listed(&args::volume_listed_args(volume))
                .map_err(|detail| never("volume", detail))?;
            if exists {
                return Err(never("volume", format!("volume {volume} already exists")));
            }
            expect_success(
                "volume",
                self.docker_control(
                    &args::volume_create_args(volume, owner),
                    CONTROL_TIMEOUT,
                    Feed::Closed,
                ),
            )?;
            created_volumes.push(volume.to_owned());
        }
        expect_success(
            "stage",
            self.docker_control(
                &args::stage_create_args(request, names, owner),
                CONTROL_TIMEOUT,
                Feed::Closed,
            ),
        )?;
        expect_success(
            "stage",
            self.docker_control(
                &["cp", "-", &format!("{}:/", names.stage)],
                STAGE_TIMEOUT,
                Feed::Plan(plan),
            ),
        )?;
        expect_success(
            "create",
            self.docker_control(
                &args::create_args(request, names, owner),
                CONTROL_TIMEOUT,
                Feed::Closed,
            ),
        )?;
        self.check_cancelled()?;

        let name = names.container.as_str();
        let timeout = request.limits().timeout();
        let watch =
            Watch::start(self, name, timeout).map_err(|error| never("start", error.to_string()))?;
        let mut command = self
            .docker_command()
            .map_err(|error| never("start", error.to_string()))?;
        command
            .args(args::start_args(name))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| never("start", error.to_string()))?;
        let limit = usize::try_from(request.limits().output_bytes()).unwrap_or(usize::MAX);
        let overflow = Arc::new(AtomicBool::new(false));
        let io = match Io::start(
            &mut child,
            Feed::Bytes(request.stdin().to_vec()),
            limit,
            &overflow,
        ) {
            Ok(io) => io,
            Err(error) => {
                stop_child(&mut child);
                self.stop_container(name, &watch);
                return Err(RunError::Undetermined {
                    detail: format!("the start command could not be supervised: {error}"),
                });
            }
        };
        let started = Instant::now();
        let ended = match wait_for_exit(&mut child, timeout, &overflow, self.cancel.flag()) {
            Ok(ended) => ended,
            Err(error) => {
                stop_child(&mut child);
                self.stop_container(name, &watch);
                let _ = io.finish();
                return Err(RunError::Undetermined {
                    detail: format!("the start command could not be supervised: {error}"),
                });
            }
        };
        let duration = started.elapsed();
        stop_child(&mut child);
        let stopped_by_runner = ended.stop.is_some();
        if stopped_by_runner {
            self.stop_container(name, &watch);
            if !watch.await_exit() {
                let _ = io.finish();
                return Err(RunError::Undetermined {
                    detail: "the container did not report its exit after the runner stopped it"
                        .to_owned(),
                });
            }
        }
        let state = self.read_state(name);
        let status = state
            .as_ref()
            .map(|state| state.status.clone())
            .unwrap_or_default();
        if !stopped_by_runner {
            // The client ended by itself. The state must show the command finished or never began; anything else means
            // the client was detached from a container that still runs, and nothing it printed is trustworthy.
            if !matches!(status.as_str(), "exited" | "created") {
                self.stop_container(name, &watch);
                let _ = io.finish();
                let status = if status.is_empty() {
                    "unreadable".to_owned()
                } else {
                    status
                };
                return Err(RunError::Undetermined {
                    detail: format!(
                        "the container is {status} after the start command ended, so the client was detached"
                    ),
                });
            }
            if status == "exited" && !watch.await_exit() {
                let _ = io.finish();
                return Err(RunError::Undetermined {
                    detail: "the daemon did not report the container's exit".to_owned(),
                });
            }
        }
        let (stdout, stderr, _) = io.finish();
        Ok(Facts {
            image_id: image.id.clone(),
            timed_out: ended.stop == Some(Stop::Timeout),
            cancelled: ended.stop == Some(Stop::Cancelled),
            external_stop: watch.external_stop(),
            stdout,
            stderr,
            state,
            duration,
        })
    }
}

impl Runner for DockerRunner {
    fn configuration_digest(&self) -> Option<hypertrial_contracts::Digest> {
        use hypertrial_contracts::Digest;
        // Executable paths are operator configuration. Only the digest leaves
        // this layer. This does not attest the VM or the executable bytes.
        let parts: &[&[u8]] = &[
            b"hypertrial-docker-runner/1",
            self.docker.as_os_str().as_encoded_bytes(),
            self.colima.as_os_str().as_encoded_bytes(),
            &[self.vm_check as u8],
            include_bytes!("args.rs"),
            include_bytes!("cancel.rs"),
            include_bytes!("colima.rs"),
            include_bytes!("docker.rs"),
            include_bytes!("error.rs"),
            include_bytes!("gate.rs"),
            include_bytes!("image.rs"),
            include_bytes!("lib.rs"),
            include_bytes!("process.rs"),
            include_bytes!("request.rs"),
            include_bytes!("result.rs"),
            include_bytes!("runner.rs"),
            include_bytes!("staging.rs"),
        ];
        let mut bytes = Vec::new();
        for part in parts {
            bytes.extend_from_slice(&(part.len() as u64).to_be_bytes());
            bytes.extend_from_slice(part);
        }
        Some(Digest::of_bytes(&bytes))
    }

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
        // The run slot is taken before anything touches the VM, so a queued run does no work while it waits.
        let Some(_permit) = gate::acquire(self.cancel.flag()) else {
            return Err(RunError::Cancelled);
        };
        let directory = config_dir().map_err(|e| {
            RunError::RunnerUnavailable(Unavailable::CliFailed {
                detail: format!("runner lock directory: {e}"),
            })
        })?;
        let _runner_lock = lock_runner(&directory).map_err(|e| {
            RunError::RunnerUnavailable(Unavailable::CliFailed {
                detail: format!("runner already in use or lock unavailable: {e}"),
            })
        })?;
        self.check_cancelled()?;
        self.retry_pending()?;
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
        self.sweep_orphans()?;
        let plan = staging::plan(request.snapshot(), request.inputs()).map_err(RunError::from)?;
        let names = Names::new(&args::unique_name(), request.inputs().is_some());
        // Removal runs on every path, including a panic, and its failure is never lost behind the verdict. The guard
        // records each volume as it is created, so a volume that already existed is never removed by this run.
        let mut cleanup = Cleanup {
            runner: self,
            containers: vec![names.container.clone(), names.stage.clone()],
            volumes: Vec::new(),
            finished: false,
        };
        let verdict = self
            .execute(request, &image, &names, plan, &mut cleanup.volumes)
            .and_then(decide);
        let removal = cleanup.finish();
        combine(verdict, removal)
    }
}

fn sweep_error(detail: &str) -> RunError {
    RunError::RunnerUnavailable(Unavailable::CliFailed {
        detail: format!("runner orphan check: {detail}"),
    })
}

fn valid_sweep_name(name: &str) -> bool {
    name.starts_with("hypertrial-run-")
        && name.len() <= 128
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn sweep_owner(owner: &str) -> Option<u32> {
    owner.parse::<u32>().ok().filter(|pid| *pid != 0)
}

// Lock the shared runner-owned Docker configuration directory for the entire
// VM job. OS locks are released on process exit and coordinate separate
// Hypertrial processes using the same configured account.
fn lock_runner(directory: &Path) -> io::Result<fs::File> {
    let meta = fs::symlink_metadata(directory)?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(io::Error::other("invalid runner lock directory"));
    }
    let lock = fs::File::open(directory)?;
    lock.try_lock()?;
    Ok(lock)
}

/// Removes a run's objects when it is finished, or when it is dropped on the way out of a panic or an early return.
struct Cleanup<'a> {
    runner: &'a DockerRunner,
    containers: Vec<String>,
    volumes: Vec<String>,
    finished: bool,
}

impl Cleanup<'_> {
    fn finish(&mut self) -> Result<(), RunError> {
        self.finished = true;
        self.runner.remove_run(&self.containers, &self.volumes)
    }
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.runner.remove_run(&self.containers, &self.volumes);
        }
    }
}

/// Keeps a verdict when cleanup fails: the cleanup error carries the verdict, so neither is lost.
fn combine(
    verdict: Result<RunResult, RunError>,
    removal: Result<(), RunError>,
) -> Result<RunResult, RunError> {
    match (verdict, removal) {
        (verdict, Ok(())) => verdict,
        (
            Ok(result),
            Err(RunError::CleanupFailed {
                container, detail, ..
            }),
        ) => Err(RunError::CleanupFailed {
            container,
            detail,
            verdict: Some(Box::new(result)),
        }),
        (
            Err(error),
            Err(RunError::CleanupFailed {
                container, detail, ..
            }),
        ) => Err(RunError::CleanupFailed {
            container,
            detail: format!("{detail}; the run itself failed: {error}"),
            verdict: None,
        }),
        (_, Err(other)) => Err(other),
    }
}

/// Watches the daemon's events for one container during its run. Kills and stops the runner did not issue are recorded
/// as external. The watch's process ends when the watch is dropped.
struct Watch {
    child: Child,
    state: Arc<WatchState>,
}

#[derive(Debug, Default)]
struct WatchState {
    stop_issued: AtomicBool,
    external_stop: AtomicBool,
    died: AtomicBool,
}

impl Watch {
    /// Starts `docker events` for `name`. It replays from the moment before it starts, so no event is missed in the gap
    /// before the daemon subscribes.
    fn start(runner: &DockerRunner, name: &str, timeout: Duration) -> io::Result<Self> {
        let now = unix_seconds(SystemTime::now());
        let until = now + timeout.as_secs() + EVENTS_GRACE.as_secs() + 1;
        let mut command = runner.docker_command()?;
        command
            .args([
                "events",
                "--since",
                &now.to_string(),
                "--until",
                &until.to_string(),
                "--filter",
                &format!("container={name}"),
                "--filter",
                "event=kill",
                "--filter",
                "event=stop",
                "--filter",
                "event=die",
                "--format",
                "{{json .}}",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("the events stream is not piped"))?;
        let state = Arc::new(WatchState::default());
        let reader = Arc::clone(&state);
        thread::Builder::new()
            .name("runner-events".to_owned())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    let Ok(value) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    match value.get("Action").and_then(Value::as_str) {
                        // The runner sets its flag before it kills, so an event it caused is always read after the flag.
                        Some("kill" | "stop") => {
                            if !reader.stop_issued.load(Ordering::SeqCst) {
                                reader.external_stop.store(true, Ordering::SeqCst);
                            }
                        }
                        Some("die") => reader.died.store(true, Ordering::SeqCst),
                        _ => {}
                    }
                }
            })?;
        Ok(Self { child, state })
    }

    fn issue_stop(&self) {
        self.state.stop_issued.store(true, Ordering::SeqCst);
    }

    /// Waits for the daemon to report the container's death. Events are read in order, so every kill or stop before the
    /// death has been seen by the time it returns true.
    fn await_exit(&self) -> bool {
        let deadline = Instant::now() + DIE_WAIT;
        while Instant::now() < deadline {
            if self.state.died.load(Ordering::SeqCst) {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        self.state.died.load(Ordering::SeqCst)
    }

    fn external_stop(&self) -> bool {
        self.state.external_stop.load(Ordering::SeqCst)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        stop_child(&mut self.child);
    }
}

/// The image facts a run depends on, read before the container is created.
struct ImageInfo {
    id: String,
    platform: String,
    volumes_declared: bool,
}

/// A refusal of a step before the target ran.
fn never(step: &'static str, detail: impl Into<String>) -> RunError {
    RunError::NeverStarted {
        step,
        detail: detail.into(),
    }
}

/// Maps a control command's outcome to a step result: success, or the step that failed and why.
fn expect_success(
    step: &'static str,
    result: io::Result<ControlOutput>,
) -> Result<ControlOutput, RunError> {
    match result {
        Ok(output) if output.code == Some(0) => Ok(output),
        Ok(output) => Err(never(
            step,
            first_line(&output.stderr)
                .unwrap_or_else(|| format!("docker exited with {:?}", output.code)),
        )),
        Err(error) => Err(never(step, error.to_string())),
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

/// The first executable named `program` in [`SEARCH_DIRS`], or the bare name when there is none. A bare name is not
/// absolute, so the runner refuses to run it.
fn resolve(program: &str) -> PathBuf {
    for dir in SEARCH_DIRS {
        let candidate = Path::new(dir).join(program);
        if let Ok(metadata) = fs::metadata(&candidate)
            && metadata.is_file()
            && metadata.permissions().mode() & 0o111 != 0
        {
            return candidate;
        }
    }
    PathBuf::from(program)
}

fn unix_seconds(now: SystemTime) -> u64 {
    now.duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Whether a process with this id exists. Only the kernel's "no such process" answer counts as gone; a process owned by
/// someone else (EPERM) is alive, and so is any answer the check cannot read, so nothing is removed on doubt. The check
/// runs the absolute `/bin/kill` with the C locale, so the answer is the same on every host.
fn process_alive(pid: u32) -> bool {
    let Ok(output) = Command::new("/bin/kill")
        .env("LC_ALL", "C")
        .args(["-0", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
    else {
        return true;
    };
    output.status.success() || !String::from_utf8_lossy(&output.stderr).contains("No such process")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn runner_lock_excludes_other_processes_and_releases_on_drop() {
        let dir = std::env::temp_dir().join(args::unique_name());
        fs::create_dir(&dir).unwrap();
        let first = lock_runner(&dir).unwrap();
        assert!(lock_runner(&dir).is_err());
        drop(first);
        assert!(lock_runner(&dir).is_ok());
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn a_relative_binary_is_refused_at_first_use_and_never_resolved_through_path() {
        let runner = DockerRunner::with_binaries("docker", "colima");
        let error = runner
            .docker_command()
            .expect_err("relative paths are refused");
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(runner.colima_path(), Path::new("colima"));
    }

    #[test]
    fn the_search_list_is_fixed_and_absolute() {
        assert_eq!(
            SEARCH_DIRS,
            [
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/usr/bin",
                "/Applications/Docker.app/Contents/Resources/bin",
            ]
        );
        for dir in SEARCH_DIRS {
            assert!(Path::new(dir).is_absolute());
        }
    }

    #[test]
    fn a_pid_that_does_not_exist_is_dead_and_this_process_is_alive() {
        let child = Command::new("/usr/bin/true").spawn().expect("true runs");
        let dead = child.id();
        let mut child = child;
        child.wait().expect("true exits");
        assert!(!process_alive(dead), "a reaped pid must read as gone");
        assert!(process_alive(std::process::id()));
    }

    #[test]
    fn a_failed_removal_keeps_the_verdict_and_names_the_object() {
        let verdict = Ok(RunResult {
            outcome: crate::Outcome::Exited { code: 0 },
            image_id: String::new(),
            stdout: Vec::new(),
            stdout_truncated: false,
            stderr: Vec::new(),
            stderr_truncated: false,
            duration: Duration::ZERO,
            log_digest: crate::log_digest(&[], false, &[], false),
        });
        let removal = Err(RunError::CleanupFailed {
            container: "volume-x".to_owned(),
            detail: "in use".to_owned(),
            verdict: None,
        });
        match combine(verdict.clone(), removal) {
            Err(RunError::CleanupFailed {
                container,
                verdict: Some(kept),
                ..
            }) => {
                assert_eq!(container, "volume-x");
                assert_eq!(Ok(*kept), verdict);
            }
            other => panic!("the verdict must be kept with the cleanup error, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    #[test]
    fn runner_configuration_is_separate_from_ambient_vm_trust() {
        let a = DockerRunner::with_binaries("/one", "/two");
        let b = DockerRunner::with_binaries("/one", "/other");
        let c = DockerRunner::with_binaries("/other", "/two");
        assert!(a.configuration_digest().is_some());
        assert_ne!(a.configuration_digest(), b.configuration_digest());
        assert_ne!(a.configuration_digest(), c.configuration_digest());
        assert_ne!(
            a.configuration_digest(),
            DockerRunner::with_program("/one").configuration_digest()
        );
    }
}
