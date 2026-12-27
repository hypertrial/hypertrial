//! Build, check and revision loops that drive the other crates, and the on-disk store they write to.
//!
//! This crate holds the ports the loops depend on ([`ports`]), the store that keeps records, logs, networks and engine
//! reports under a state directory ([`store`]), the build, check and revision loops ([`build`], [`revise`]), the engine
//! report of each ([`report`]), the pass-bar quantities ([`bars`]), and in-process fakes of every port behind the `fake`
//! feature. This crate has no command line: the `hypertrial` binary in the CLI crate drives the loops and reads the store
//! through it. The crate never reads a clock, a random source, the network or a model directly: it reaches those only
//! through the ports, and it never mints a verdict, which the decision crate owns.
//!
//! See the crate's `README.md` for what exists and what does not, and `docs/v2-orchestration.md` for the design.

#![warn(missing_docs)]

pub mod bars;
pub mod build;
pub mod confirmation;
pub mod delivery;
pub mod feedback;
pub mod identity;
pub mod ports;
pub mod prompt;
pub mod report;
pub mod revise;
pub mod store;
pub mod validate;

#[cfg(any(test, feature = "fake"))]
pub mod fake;

use hypertrial_contracts::{RecordId, Revision};
use ports::IdKind;
use std::fmt;
use std::io;
use std::path::PathBuf;

/// An error from the orchestration crate. Paths are absolute, as the store builds them.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// A target name is not one path component of letters, digits, `_`, `.` or `-`, starting with a letter or digit.
    InvalidTarget {
        /// The name that was refused.
        name: String,
    },
    /// The target has no store under the state directory.
    NoStore {
        /// The target directory that does not exist.
        path: PathBuf,
    },
    /// Another open store holds the target's lock.
    Locked {
        /// The lock file.
        path: PathBuf,
    },
    /// A path on the way to the store is a symbolic link, which the store refuses.
    Symlink {
        /// The link.
        path: PathBuf,
    },
    /// A file the store needs is absent.
    Missing {
        /// The file that is absent.
        path: PathBuf,
    },
    /// A file already holds this name with different bytes. The store never overwrites it.
    Conflict {
        /// The file.
        path: PathBuf,
    },
    /// A write was asked of a store that does not hold the exclusive lock. Read-only opens never write.
    ReadOnly {
        /// The target directory.
        path: PathBuf,
    },
    /// A file exists but does not hold what its name or location says it holds.
    Corrupt {
        /// The file.
        path: PathBuf,
        /// What is wrong, in words.
        reason: String,
    },
    /// A value could not be encoded as canonical JSON.
    Encode {
        /// What failed.
        reason: String,
    },
    /// A filesystem operation failed.
    Io {
        /// The path the operation used.
        path: PathBuf,
        /// The underlying error.
        source: io::Error,
    },
    /// A counter is below an identifier already issued in a network manifest or a run directory. Opening for writing
    /// would hand that identifier out again, so the store refuses it. Nothing repairs the counter; see the README.
    CounterBehind {
        /// The kind whose counter is behind.
        kind: IdKind,
        /// The counter's value.
        counter: u64,
        /// The highest identifier of the kind the store has issued.
        issued: RecordId,
    },
    /// The revision has no report yet: it has no head, or its head is a build's whose run has not completed.
    NoReport {
        /// The revision.
        revision: Revision,
        /// Why no report was found.
        reason: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTarget { name } => write!(
                f,
                "invalid target name {name:?}: use one component of letters, digits, '_', '.' or '-', starting with a letter or digit"
            ),
            Self::NoStore { path } => write!(f, "no store at {}", path.display()),
            Self::Locked { path } => write!(f, "the store is open elsewhere: {}", path.display()),
            Self::Symlink { path } => write!(f, "symbolic link refused: {}", path.display()),
            Self::Missing { path } => write!(f, "missing: {}", path.display()),
            Self::Conflict { path } => write!(
                f,
                "a different file already holds this name: {}",
                path.display()
            ),
            Self::ReadOnly { path } => {
                write!(f, "the store is not open for writing: {}", path.display())
            }
            Self::Corrupt { path, reason } => write!(f, "{}: {reason}", path.display()),
            Self::Encode { reason } => write!(f, "cannot encode: {reason}"),
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::CounterBehind {
                kind,
                counter,
                issued,
            } => write!(
                f,
                "the {} counter is {counter}, below the issued id {issued}: opening for writing could hand it out again",
                kind.prefix()
            ),
            Self::NoReport { revision, reason } => {
                write!(
                    f,
                    "revision {revision} has no report in the store: {reason}"
                )
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
