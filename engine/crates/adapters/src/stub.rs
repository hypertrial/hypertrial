//! Stubbed checks: the body of one check run with a fixed, engine-written stub in place of one subject. The pinned harness
//! applies the stub inside the target's process, before the first step; the stub's five bodies are part of the harness
//! source, so no model-written or caller-supplied code runs as a stub. A stubbed run has its own types and its own log,
//! and it is never a [`CheckResult`](hypertrial_contracts::CheckResult): a normal check outcome cannot be read from one.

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
    /// Returns its first positional argument after the receiver, or `None` when it has none. Keyword arguments are
    /// ignored, so a call with only keyword arguments returns `None`.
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
/// replaces the owner's attribute of that name when its current value is a plain synchronous function whose `__module__`
/// and `__qualname__` place it in that owner, as a module-level function or a public method in its class body. A value
/// that carries `__wrapped__`, as `functools.wraps` sets, is refused. A decorator that leaves no such marker and copies
/// the name and module is indistinguishable from an undecorated function, so the decorated callable is what is replaced.
/// Any other subject, such as a class, a static or class method, an inherited method, a coroutine function, a generator,
/// an async generator, a dunder or a name that does not exist, is not applicable: its run ends in
/// [`StubVerdict::NotApplicable`].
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

/// What a stubbed run of a check's body says about the stub. It is not a check result, and it names the stub it was made
/// under. The caller pairs it with the normal result of the same check at the same revision: this crate does not run or
/// judge the control or the witness of a stubbed check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StubVerdict {
    /// The body passed, the stub received at least one call, and the real subject was never entered during the run.
    Survives {
        /// How many times the stub was called during the body run.
        stub_calls: u64,
    },
    /// The body failed (an expectation mismatched, or the body raised where a value was expected), the stub received at
    /// least one call, and the real subject was never entered during the run. A failure of the body that makes no call to
    /// the stub is not a kill: see [`StubVerdict::NotReached`].
    Killed {
        /// How many times the stub was called during the body run.
        stub_calls: u64,
    },
    /// The stub does not apply to this check. Either the harness could not replace the subject, and no step ran; or the
    /// body entered the real subject during the run, through a copy that the stub does not replace, a rebinding of the
    /// name, or a body that calls the stub and also reaches the real code. A verdict that mixes the real code with the stub
    /// is not given, whether or not the stub was called. The reason says which.
    NotApplicable {
        /// Why the stub does not apply.
        reason: String,
    },
    /// The body ended with a passed or failed outcome, the stub received no call, and the body never entered the real
    /// subject. The stub did not touch the body, so the run says nothing about the subject.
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
}

/// One stubbed check body run to completion: the stub, what it showed, the body's outcome, and the log that backs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StubRun {
    /// The stub the run was made under.
    pub stub: Stub,
    /// What the run showed about the stub.
    pub verdict: StubVerdict,
    /// The body's outcome under the stub. It is `passed` or `failed`, or `error` only for a [`StubVerdict::NotApplicable`]
    /// run from the harness's refusal to apply the stub, where no step ran. A body that ends in `error` otherwise makes
    /// no `StubRun`.
    pub body: RunOutcome,
    /// The log, as canonical JSON bytes, with the format [`STUB_LOG_FORMAT`]. It records the stub, the harness digest,
    /// the verdict with its call count and reason, the body's outcome, and the body run.
    pub log: Vec<u8>,
    /// The digest of the snapshot tree the run read, as [`snapshot_digest`](crate::snapshot_digest) defines it.
    pub snapshot_digest: hypertrial_contracts::Digest,
}
