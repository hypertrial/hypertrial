//! Stubbed checks: one check run with a fixed, engine-written stub in place of one subject. The pinned harness applies the
//! stub inside the target's process, before the first step; the stub's five bodies are part of the harness source, so no
//! model-written or caller-supplied code runs as a stub. A stubbed run has its own types and its own log, and it is never
//! a [`CheckResult`](hypertrial_contracts::CheckResult): a normal check outcome cannot be read from one.

use crate::error::AdapterError;
use hypertrial_contracts::{RunOutcome, Symbol};

/// The format of a stubbed run's log. It differs from the normal log's format, so the two cannot be confused.
pub const STUB_LOG_FORMAT: &str = "hypertrial-adapter-stub-log/1";

/// The five fixed stub kinds. The harness holds the body of each; a trace names one by its [`name`](Self::name).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StubKind {
    /// Returns `None`, and does nothing else.
    Empty,
    /// Returns the integer `0`, whatever it is given.
    Constant,
    /// Returns its first argument after the receiver, or `None` when it has none.
    Identity,
    /// Raises `RuntimeError`.
    AlwaysReject,
    /// Raises `StubAbort`, a `BaseException` that is not an `Exception`. A trace can match it only by naming
    /// `BaseException`.
    AlwaysAbort,
}

impl StubKind {
    /// Every kind, in the order the README lists them.
    pub const ALL: [Self; 5] = [
        Self::Empty,
        Self::Constant,
        Self::Identity,
        Self::AlwaysReject,
        Self::AlwaysAbort,
    ];

    /// The kind's name in the trace document and in the log.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Constant => "constant",
            Self::Identity => "identity",
            Self::AlwaysReject => "always_reject",
            Self::AlwaysAbort => "always_abort",
        }
    }

    /// The kind with `name`. Any other name is refused, before any run is made.
    pub fn from_name(name: &str) -> Result<Self, AdapterError> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.name() == name)
            .ok_or(AdapterError::InvalidInput {
                what: "stub kind",
                reason: "a stub kind is one of empty, constant, identity, always_reject and always_abort",
            })
    }
}

/// One stub: the subject it replaces and the kind that replaces it.
///
/// The subject is a dotted name in the target package, such as `waiting_queue.queue.WaitingQueue.enqueue`. The harness
/// replaces a plain function defined in its own module, or a public plain method defined in its class body. Any other
/// subject, such as a class, a static or class method, an inherited method, a dunder or a name that does not exist, is
/// not applicable: its run ends in [`StubVerdict::NotApplicable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stub {
    /// The qualified name of the subject.
    pub subject: Symbol,
    /// The kind of stub that replaces it.
    pub kind: StubKind,
}

impl Stub {
    /// Checks what the crate can check before a container starts: the subject is a dotted name of at least two parts
    /// that begins with `package`.
    pub(crate) fn validate(&self, package: &str) -> Result<(), AdapterError> {
        let parts: Vec<&str> = self.subject.as_str().split('.').collect();
        if parts.len() < 2 || parts[0] != package {
            return Err(AdapterError::InvalidInput {
                what: "stub subject",
                reason: "a stub's subject is a dotted name in the target package, such as waiting_queue.queue.WaitingQueue.enqueue",
            });
        }
        Ok(())
    }
}

/// What a caller supplies to [`run_check_stubbed`](crate::run_check_stubbed) besides the check: the target revision, the
/// target package, the nonce, and the stub.
#[derive(Debug, Clone, Copy)]
pub struct StubInputs<'a> {
    /// The target commit the snapshot was taken from. Recorded in the log.
    pub revision: &'a hypertrial_contracts::Revision,
    /// The package the trace imports from the snapshot, such as `waiting_queue`.
    pub package: &'a str,
    /// A fresh nonce, 32 to 128 lowercase hexadecimal digits, as for a normal run.
    pub nonce: &'a str,
    /// The stub. Its subject is the only subject of the check.
    pub stub: &'a Stub,
}

/// What a stubbed check run says about the subject. It is not a check result, and it names the stub it was made under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StubVerdict {
    /// The body passed with the stub in place. The check did not notice the stub, so it is too weak for this subject if
    /// its control and witness also count (see [`StubVerdict::counts_as_evidence`]).
    Survives {
        /// The outcome of the failing control, run under the stub.
        control: RunOutcome,
        /// Whether the witness passed and entered the subject, under the stub.
        witness_reached: bool,
    },
    /// The body failed with the stub in place. The check caught the stub.
    Killed {
        /// The outcome of the failing control, run under the stub.
        control: RunOutcome,
        /// Whether the witness passed and entered the subject, under the stub.
        witness_reached: bool,
    },
    /// The harness could not replace the subject, so the stub was not applied and no step ran. The reason names why.
    NotApplicable {
        /// Why the subject cannot be stubbed.
        reason: String,
    },
    /// The body run never entered the subject, so the stub did not affect the body and the run says nothing about the
    /// subject. The control and witness are not run.
    NotReached,
}

impl StubVerdict {
    /// The verdict's name in the log: `survives`, `killed`, `not_applicable` or `not_reached`.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Survives { .. } => "survives",
            Self::Killed { .. } => "killed",
            Self::NotApplicable { .. } => "not_applicable",
            Self::NotReached => "not_reached",
        }
    }

    /// Whether the run counts: the body ran to a verdict under the stub, the control failed under it, and the witness
    /// reached the subject. This is a reading of the facts, as [`CheckResult::counts_as_evidence`] is for a normal run.
    ///
    /// [`CheckResult::counts_as_evidence`]: hypertrial_contracts::CheckResult::counts_as_evidence
    pub const fn counts_as_evidence(&self) -> bool {
        matches!(
            self,
            Self::Survives {
                control: RunOutcome::Failed,
                witness_reached: true,
            } | Self::Killed {
                control: RunOutcome::Failed,
                witness_reached: true,
            }
        )
    }
}

/// One stubbed check run to completion: the stub, what it showed, and the log that backs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StubRun {
    /// The stub the run was made under.
    pub stub: Stub,
    /// What the run showed about the subject.
    pub verdict: StubVerdict,
    /// The log, as canonical JSON bytes, with the format [`STUB_LOG_FORMAT`]. It records the stub and the harness digest.
    pub log: Vec<u8>,
    /// The digest of the snapshot tree the runs read, as [`snapshot_digest`](crate::snapshot_digest) defines it.
    pub snapshot_digest: hypertrial_contracts::Digest,
}
