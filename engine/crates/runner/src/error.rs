//! Typed errors: refusals of a request before anything runs, why the runner is unavailable, and failures of a run
//! that do not say what the target did.

use std::fmt;

/// Why a request is refused. A refused request never reaches Docker.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequestError {
    /// The image is a name with no digest, or a tag. Only digests run.
    ImageNotPinned {
        /// The reference as given.
        image: String,
    },
    /// The image reference is malformed, or it carries a tag as well as a digest.
    ImageInvalid {
        /// The reference as given.
        image: String,
        /// The rule it breaks.
        reason: &'static str,
    },
    /// A host directory, the snapshot or the inputs, is not an absolute path.
    PathNotAbsolute {
        /// `snapshot` or `inputs`.
        role: &'static str,
    },
    /// A host directory does not exist.
    PathMissing {
        /// `snapshot` or `inputs`.
        role: &'static str,
    },
    /// A host path is not a directory.
    PathNotDirectory {
        /// `snapshot` or `inputs`.
        role: &'static str,
    },
    /// A host path could not be inspected.
    PathUnusable {
        /// `snapshot` or `inputs`.
        role: &'static str,
        /// The operating system's description.
        reason: String,
    },
    /// A host directory holds something that cannot be delivered: a symbolic link, a special file, a name that is not
    /// UTF-8 or too long for the archive format, or a total size over the staging cap.
    UnstageableEntry {
        /// The entry's path inside the archive, such as `snapshot/sub/file`.
        path: String,
        /// What is wrong with it.
        reason: String,
    },
    /// The snapshot and inputs together exceed a staging cap: their archive is longer than the byte cap, or they hold
    /// more entries than the entry cap. Nothing is created for a refused request.
    StagingLimit {
        /// `bytes` or `entries`.
        what: &'static str,
        /// The cap that was exceeded.
        limit: u64,
    },
    /// The argument list is empty.
    EmptyArgv,
    /// The program, the first argument, is an empty string.
    EmptyProgram,
    /// An argument contains a NUL byte.
    ArgumentContainsNul {
        /// The position in argv.
        index: usize,
    },
    /// An environment key is not on the allowlist. Nothing is inherited, so any other key is refused.
    EnvKeyNotAllowed {
        /// The key as given.
        key: String,
    },
    /// An environment key is given more than once.
    EnvKeyRepeated {
        /// The key.
        key: &'static str,
    },
    /// An environment value contains a NUL byte.
    EnvValueContainsNul {
        /// The key.
        key: &'static str,
    },
    /// A `PATH` value has an empty entry or a relative one. A relative entry would resolve programs from the
    /// working directory.
    EnvPathNotAbsolute {
        /// The value as given.
        value: String,
    },
    /// The working directory is not an absolute path, or it has characters a flag cannot carry.
    WorkdirInvalid {
        /// The path as given.
        path: String,
    },
    /// A limit is outside its allowed range.
    LimitOutOfRange {
        /// The limit's name.
        limit: &'static str,
        /// The smallest allowed value.
        min: u64,
        /// The largest allowed value.
        max: u64,
    },
}

impl fmt::Display for RequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ImageNotPinned { image } => write!(
                f,
                "image {image:?} is not pinned by digest; a tag can move, so use repository@sha256:<digest>"
            ),
            Self::ImageInvalid { image, reason } => {
                write!(f, "image {image:?} is invalid: {reason}")
            }
            Self::PathNotAbsolute { role } => write!(f, "the {role} path must be absolute"),
            Self::PathMissing { role } => write!(f, "the {role} path does not exist"),
            Self::PathNotDirectory { role } => write!(f, "the {role} path is not a directory"),
            Self::PathUnusable { role, reason } => {
                write!(f, "the {role} path cannot be read: {reason}")
            }
            Self::UnstageableEntry { path, reason } => {
                write!(f, "entry {path:?} cannot be delivered: {reason}")
            }
            Self::StagingLimit { what, limit } => write!(
                f,
                "the snapshot and inputs exceed the staging limit of {limit} {what}"
            ),
            Self::EmptyArgv => f.write_str("the argument list is empty"),
            Self::EmptyProgram => f.write_str("the program (argv[0]) is empty"),
            Self::ArgumentContainsNul { index } => {
                write!(f, "argument {index} contains a NUL byte")
            }
            Self::EnvKeyNotAllowed { key } => {
                write!(f, "environment key {key:?} is not on the allowlist")
            }
            Self::EnvKeyRepeated { key } => {
                write!(f, "environment key {key} is set more than once")
            }
            Self::EnvValueContainsNul { key } => {
                write!(f, "environment value for {key} contains a NUL byte")
            }
            Self::EnvPathNotAbsolute { value } => {
                write!(
                    f,
                    "PATH {value:?} must hold only non-empty absolute entries"
                )
            }
            Self::WorkdirInvalid { path } => write!(
                f,
                "working directory {path:?} must be an absolute path without commas, quotes or control characters"
            ),
            Self::LimitOutOfRange { limit, min, max } => {
                write!(f, "limit {limit} must be between {min} and {max}")
            }
        }
    }
}

impl std::error::Error for RequestError {}

/// Why the runner cannot run containers right now. Each reason names what the operator must fix.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unavailable {
    /// A program the runner needs (`docker` or `colima`) is not in a standard location: `/opt/homebrew/bin`,
    /// `/usr/local/bin`, `/usr/bin` or Docker Desktop's `Contents/Resources/bin`. The runner never looks programs up on
    /// `PATH`.
    CliNotFound {
        /// The program that was looked for.
        program: String,
    },
    /// A command could not be run, or it failed in a way that is not a daemon answer.
    CliFailed {
        /// What happened.
        detail: String,
    },
    /// The CLI ran but the daemon did not answer.
    DaemonUnreachable {
        /// The first line of the CLI's diagnostic, or what timed out.
        detail: String,
    },
    /// The runner VM is missing, stopped, or its status cannot be read. Start it with the Colima profile
    /// `hypertrial-runner`, as v1 does.
    VmNotRunning {
        /// What to do.
        detail: String,
    },
    /// The VM or its Docker context does not match the pinned profile: the endpoint, or a resource that is known and
    /// differs from the pin.
    VmMismatch {
        /// What differs.
        detail: String,
    },
    /// The VM shares a host directory, or its mounts could not be verified.
    HostMounts {
        /// What was found.
        detail: String,
    },
    /// The engine is not Linux on arm64, or it cannot enforce memory, CPU and process limits.
    EngineUnsuitable {
        /// What is missing.
        detail: String,
    },
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CliNotFound { program } => write!(
                f,
                "{program} is not installed in {}",
                crate::docker::SEARCH_DIRS.join(", ")
            ),
            Self::CliFailed { detail } => {
                write!(f, "the Docker CLI could not complete a check: {detail}")
            }
            Self::DaemonUnreachable { detail } => {
                write!(f, "the Docker daemon is not reachable: {detail}")
            }
            Self::VmNotRunning { detail } => write!(f, "the runner VM is not running: {detail}"),
            Self::VmMismatch { detail } => {
                write!(f, "the runner VM does not match its pin: {detail}")
            }
            Self::HostMounts { detail } => {
                write!(f, "the runner VM may share host directories: {detail}")
            }
            Self::EngineUnsuitable { detail } => write!(f, "the engine is unsuitable: {detail}"),
        }
    }
}

impl std::error::Error for Unavailable {}

/// Why a run did not produce a result about the target. A run whose command ran and exited, whatever its status, is
/// an [`crate::RunResult`]. Everything here means the runner cannot say what the target did, or the target never ran.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RunError {
    /// The request was refused before anything ran.
    Request(RequestError),
    /// The runner cannot run containers.
    RunnerUnavailable(Unavailable),
    /// The image is not present locally. The runner never pulls, so the caller must provide it.
    ImageMissing {
        /// The image reference.
        image: String,
    },
    /// The image is present but the runner refuses it: it is not linux/arm64, or it declares volumes.
    ImageRefused {
        /// The image reference.
        image: String,
        /// The rule it breaks.
        reason: &'static str,
    },
    /// The container was created or staged, but the target's command never began. This is a runner or image problem,
    /// not an exit status: for example the program is missing or cannot be executed, or the create was refused.
    NeverStarted {
        /// The step that failed: `create`, `stage` or `start`.
        step: &'static str,
        /// The daemon's or the runtime's diagnostic.
        detail: String,
    },
    /// The run ended without a trustworthy result: the client ended while the container was still running, the
    /// container state could not be read, or the output could not be read. Nothing the target did can be relied on.
    Undetermined {
        /// What was seen.
        detail: String,
    },
    /// The run was cancelled through its runner's cancel handle. The container was killed and removed.
    Cancelled,
    /// Something the run created could not be shown to be gone. It may still exist, and later runs are refused until it
    /// is confirmed gone. The run's verdict is kept when there was one, so a valid result is never lost to a cleanup
    /// failure. When the verdict was itself an error, that error's text is part of `detail`.
    CleanupFailed {
        /// The name of the object that may remain: a container or a volume.
        container: String,
        /// What the last removal or listing reported.
        detail: String,
        /// The run's result, when the run produced one.
        verdict: Option<Box<crate::RunResult>>,
    },
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request(error) => write!(f, "run refused: {error}"),
            Self::RunnerUnavailable(error) => write!(f, "runner unavailable: {error}"),
            Self::ImageMissing { image } => write!(
                f,
                "image {image} is not present locally; the runner does not pull, so load it first"
            ),
            Self::ImageRefused { image, reason } => write!(f, "image {image} is refused: {reason}"),
            Self::NeverStarted { step, detail } => {
                write!(f, "the command never started (failed at {step}): {detail}")
            }
            Self::Undetermined { detail } => {
                write!(f, "the run has no trustworthy result: {detail}")
            }
            Self::Cancelled => f.write_str("the run was cancelled"),
            Self::CleanupFailed {
                container, detail, ..
            } => write!(
                f,
                "{container} could not be confirmed removed, so it may still exist: {detail}"
            ),
        }
    }
}

impl std::error::Error for RunError {}

impl From<RequestError> for RunError {
    fn from(error: RequestError) -> Self {
        Self::Request(error)
    }
}
