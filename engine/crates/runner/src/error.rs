//! Typed errors: refusals of a request before anything runs, and failures of the runner.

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
    /// A host path has a comma, a double quote, a control character or non-UTF-8 bytes, which the `--mount` syntax
    /// cannot carry.
    PathNotMountable {
        /// `snapshot` or `inputs`.
        role: &'static str,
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
    /// The Docker context name is not a plain name.
    ContextInvalid {
        /// The name as given.
        name: String,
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
            Self::PathNotMountable { role } => write!(
                f,
                "the {role} path has a comma, a double quote, a control character or non-UTF-8 bytes"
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
            Self::WorkdirInvalid { path } => write!(
                f,
                "working directory {path:?} must be an absolute path without commas, quotes or control characters"
            ),
            Self::LimitOutOfRange { limit, min, max } => {
                write!(f, "limit {limit} must be between {min} and {max}")
            }
            Self::ContextInvalid { name } => write!(
                f,
                "Docker context {name:?} must be a name of letters, digits, '.', '_' or '-', not starting with '-'"
            ),
        }
    }
}

impl std::error::Error for RequestError {}

/// Why the runner cannot run containers right now. The reason is precise so the caller can say what to fix.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unavailable {
    /// The `docker` program is not installed or not on `PATH`.
    CliNotFound {
        /// The program that was looked for.
        program: String,
    },
    /// The CLI could not be run, or it failed in a way that is not a daemon answer.
    CliFailed {
        /// What happened.
        detail: String,
    },
    /// The CLI ran but the daemon did not answer, for example because Colima is stopped.
    DaemonUnreachable {
        /// The first line of the CLI's diagnostic, or what timed out.
        detail: String,
    },
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CliNotFound { program } => write!(f, "{program} is not installed or not on PATH"),
            Self::CliFailed { detail } => {
                write!(f, "the Docker CLI could not complete a check: {detail}")
            }
            Self::DaemonUnreachable { detail } => {
                write!(f, "the Docker daemon is not reachable: {detail}")
            }
        }
    }
}

impl std::error::Error for Unavailable {}

/// Why a run did not happen, or did not finish cleanly enough to report. A run that started and ended, whatever its
/// exit status, is reported as a [`crate::RunResult`] instead.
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
    /// The Docker client could not be run, or it ended without an exit status.
    ClientFailed {
        /// What happened.
        detail: String,
    },
    /// The container could not be shown to be gone. It may still exist.
    CleanupFailed {
        /// The container's name.
        container: String,
        /// What the last removal or listing reported.
        detail: String,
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
            Self::ClientFailed { detail } => write!(f, "the Docker client failed: {detail}"),
            Self::CleanupFailed { container, detail } => write!(
                f,
                "container {container} could not be confirmed removed, so it may still exist: {detail}"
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
