//! Typed errors. An [`AdapterError`] means no check result was made: the input was refused, nothing was staged, or the
//! runner could not say what the target did. A check that ran and came back wrong is not an error; it is a result with
//! outcome `error`.

use hypertrial_runner::{RequestError, RunError};
use std::fmt;

/// Which of a check's three runs an error belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Role {
    /// The check's body, the trace that tests the obligation.
    Body,
    /// The failing control, which must fail.
    Control,
    /// The witness, which must reach the case.
    Witness,
}

impl Role {
    /// The name the run is given in the log and on disk.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Body => "body",
            Self::Control => "control",
            Self::Witness => "witness",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Why no check result was made.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AdapterError {
    /// The check's method is not `trace`, so this adapter cannot run it.
    NotATraceCheck {
        /// The method the check names.
        method: &'static str,
    },
    /// A caller's input breaks its rule: the target package name or the nonce.
    InvalidInput {
        /// Which input.
        what: &'static str,
        /// The rule it breaks.
        reason: &'static str,
    },
    /// The runner refused the request before anything ran: the image, the snapshot, or a limit.
    Request(RequestError),
    /// The harness's bytes do not match the digest the crate is pinned to.
    HarnessNotPinned {
        /// The digest the crate is pinned to.
        pinned: &'static str,
        /// The digest of the bytes the harness supplied.
        actual: String,
    },
    /// The harness or a trace could not be written into the caller's work directory.
    Staging {
        /// The run whose inputs were being written.
        role: Role,
        /// What the file system reported.
        detail: String,
    },
    /// The runner could not say what the run did. Nothing trustworthy happened, so no record is made. Includes
    /// `NeverStarted`, `Undetermined`, `Cancelled` and `CleanupFailed`, which keeps the verdict the runner had.
    Runner {
        /// The run that failed.
        role: Role,
        /// The runner's error.
        error: RunError,
    },
    /// The run finished without a verdict the check can rest on: the harness reported `error`, the target could not be
    /// run to the end, or a failing control or body does not meet its rule (O76): a control's mismatch entered no subject,
    /// or a body's mismatch is before the first step that entered a subject, or no step entered one. A check that ends in an
    /// error has not run, so no result is made.
    Incomplete {
        /// The run that did not finish.
        role: Role,
        /// Why the run did not give a verdict.
        reason: String,
    },
    /// The snapshot directory cannot be read as one tree: a symbolic link, a special file, a non-UTF-8 name or an
    /// unreadable entry.
    Snapshot {
        /// What was refused, and where.
        detail: String,
    },
    /// The log could not be encoded. This does not happen for values the crate builds; it is kept rather than unwrapped.
    Log {
        /// What the encoder reported.
        detail: String,
    },
    /// The result record cannot be built from what the runs reported. This does not happen for values the crate builds;
    /// it is kept rather than unwrapped.
    Record {
        /// Which field refused.
        detail: String,
    },
}

impl fmt::Display for AdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotATraceCheck { method } => {
                write!(
                    f,
                    "the check's method is {method:?}, but only a trace check can run here"
                )
            }
            Self::InvalidInput { what, reason } => write!(f, "the {what} is refused: {reason}"),
            Self::Request(error) => write!(f, "the run request is refused: {error}"),
            Self::HarnessNotPinned { pinned, actual } => write!(
                f,
                "the harness bytes have digest {actual}, but the crate is pinned to {pinned}"
            ),
            Self::Staging { role, detail } => {
                write!(f, "the {role} run's inputs cannot be written: {detail}")
            }
            Self::Runner { role, error } => write!(f, "the {role} run produced no result: {error}"),
            Self::Incomplete { role, reason } => {
                write!(f, "the {role} run did not finish with a verdict: {reason}")
            }
            Self::Snapshot { detail } => write!(f, "the snapshot cannot be digested: {detail}"),
            Self::Log { detail } => write!(f, "the log cannot be encoded: {detail}"),
            Self::Record { detail } => write!(f, "the result record cannot be built: {detail}"),
        }
    }
}

impl std::error::Error for AdapterError {}

impl From<RequestError> for AdapterError {
    fn from(error: RequestError) -> Self {
        Self::Request(error)
    }
}
