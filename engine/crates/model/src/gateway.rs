//! The gateway: the only way to call a provider. It checks the allow rule, prices the call, reserves the worst case
//! from the budget, writes and syncs an intent before each send, makes attempts under the retry policy and the overall
//! deadline, settles the budget, and writes the outcome of each attempt to the transfer log.
//!
//! A gateway is built over the transfer log of earlier runs. Its budget starts from the spend that log records, and its
//! call ids are those the log already holds, so a restart cannot ignore prior spend or reuse a call id.

use crate::allow::AllowRule;
use crate::budget::{Budget, BudgetError, Reservation};
use crate::pricing::{Price, PriceError, PriceTable};
use crate::provider::{Attempt, Billing, Failure, Provider, ProviderError, ReplyFacts, Retry};
use crate::request::{Included, InvalidRequest, Request};
use crate::response::{Response, Usage};
use crate::schema;
use crate::transfer::SyncWrite;
use crate::transfer::{
    CapOverride, Declared, FailureClass, LedgerError, LogEvent, MAX_ATTEMPTS, Outcome,
    RefusalReason, SinkError, TransferEntry, TransferIntent, TransferSink, spend_so_far,
};
use hypertrial_contracts::{Cost, Digest, RecordId, Text};
use std::collections::HashSet;
use std::fmt;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Input tokens budgeted beyond the request's bytes, for the template tokens the API adds around a request. The
/// reply's reported prompt tokens are checked against this bound. A reply above it is a bound violation.
const TOKEN_MARGIN: u64 = 8192;

/// Waits between attempts. Tests inject a sleeper that records the waits instead of sleeping.
pub trait Sleeper: Send + Sync {
    /// Waits for `duration`.
    fn sleep(&self, duration: Duration);
}

/// Sleeps the current thread.
#[derive(Debug, Clone, Copy, Default)]
pub struct ThreadSleeper;

impl Sleeper for ThreadSleeper {
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// The clock that times each attempt, for the `elapsed_ms` of the transfer log. It is read only for that. It must be
/// monotonic, so it never decreases; it is not a wall clock. Tests inject one that steps through a script.
pub trait MonotonicClock: Send + Sync {
    /// The time since an arbitrary origin, which is fixed for the clock's life.
    fn now(&self) -> Duration;
}

/// The operating system's monotonic clock, measured from the moment it is made.
#[derive(Debug)]
struct SystemMonotonic {
    origin: Instant,
}

impl MonotonicClock for SystemMonotonic {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// How failed attempts are retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Attempts per call, including the first. At least 1.
    pub max_attempts: u32,
    /// The first backoff. Each later backoff doubles, up to `max_backoff`. The wait is jittered between half and all
    /// of the backoff, from the call id and attempt, so it is the same on every run.
    pub base_backoff: Duration,
    /// The longest backoff.
    pub max_backoff: Duration,
    /// The longest provider `retry-after` the gateway will wait. A longer one ends the call with the error.
    pub max_retry_after: Duration,
    /// The most time the call may account for across all attempts and waits. The gateway does not read a clock. It
    /// counts each attempt at the provider's time limit, so this is a bound on accounted time, not a measurement.
    pub deadline: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 4,
            base_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(30),
            max_retry_after: Duration::from_secs(60),
            deadline: Duration::from_secs(1200),
        }
    }
}

impl RetryPolicy {
    fn backoff(&self, failed_attempts: u32, seed: u64) -> Duration {
        let exponent = failed_attempts.saturating_sub(1).min(16);
        let base = self
            .base_backoff
            .saturating_mul(1 << exponent)
            .min(self.max_backoff);
        let nanos = u64::try_from(base.as_nanos()).unwrap_or(u64::MAX);
        let floor = nanos / 2;
        let spread = nanos - floor;
        Duration::from_nanos(floor + seed % spread.saturating_add(1))
    }
}

/// The result of a call that got a complete answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    /// The caller's identifier for the call.
    pub call_id: RecordId,
    /// The provider's name.
    pub provider: String,
    /// The model that answered, as requested.
    pub model: Text,
    /// The prompt version the call ran under.
    pub prompt_version: Text,
    /// The answer.
    pub response: Response,
    /// What the call cost in all: every attempt that was billed.
    pub cost: Cost,
    /// Attempts made, including the first.
    pub attempts: u32,
    /// The wait before each retry, in order. Its length is `attempts - 1`.
    pub waits: Vec<Duration>,
}

/// A call did not complete. Every attempt that was sent is in the log, and the cost of each is in the error.
#[derive(Debug, Clone, PartialEq)]
pub enum CallError {
    /// The request cannot be sent as written. Nothing was sent. The refusal is logged.
    InvalidRequest(InvalidRequest),
    /// The call id was already used, in this gateway or in its log. Nothing was sent. The refusal is logged.
    DuplicateCallId(RecordId),
    /// A declared source is not allowed by the caller's rule. Nothing was sent. The refusal is logged.
    NotAllowed(Included),
    /// The model has no price. Nothing was sent. The refusal is logged.
    UnknownModel(String),
    /// The worst-case cost exceeds what remains. Nothing was sent. The refusal is logged.
    OverBudget(BudgetError),
    /// A price could not be computed. Nothing was sent.
    Pricing(PriceError),
    /// The provider failed after `attempts` attempts, with the `waits` before its retries. `cost` is what the billed
    /// attempts were charged.
    Provider {
        /// The error of the last attempt. A [`ProviderError::CredentialUnreadable`] means that attempt was not sent, and
        /// it is charged nothing. Earlier attempts of the call may have been sent.
        error: ProviderError,
        /// Attempts made, including the first. `0` when the request could not be encoded.
        attempts: u32,
        /// The wait before each retry, in order.
        waits: Vec<Duration>,
        /// The cost charged for the attempts made.
        cost: Cost,
    },
    /// The provider failed on an attempt that the retry policy would retry, but the budget could not reserve the worst
    /// case of the next attempt, so no retry was made. `attempts` attempts were made, with the `waits` before the retries
    /// that were made, and `cost` is what they were charged. The next reservation is taken while this attempt's is still
    /// held, so a cap that holds exactly one worst case refuses the retry even when the failed attempt cost nothing.
    RetryOverBudget {
        /// The error of the last attempt.
        error: ProviderError,
        /// Attempts made, including the first.
        attempts: u32,
        /// The wait before each retry that was made, in order.
        waits: Vec<Duration>,
        /// The cost charged for the attempts made.
        cost: Cost,
    },
    /// The transfer log could not record an event, or an earlier write failed and the gateway refuses further calls.
    /// When the intent could not be written, nothing was sent. When an outcome could not be written after a billed
    /// reply, the reply is discarded and `cost` is what it was charged.
    Log {
        /// The sink's error.
        error: SinkError,
        /// The cost charged for the attempts made.
        cost: Cost,
    },
    /// The provider reported more tokens than the reservation bound allowed. The actual cost is charged and recorded,
    /// and the budget is exhausted, so no further call is reserved. The answer is in `completion` for a successful reply,
    /// and `completion` is `None` for a failed reply, which has no answer. The caller must treat this as a stop.
    BoundExceeded {
        /// The worst case the call reserved.
        reserved: Cost,
        /// The total the call was charged across all its attempts, the same amount the budget spent for it and the sum of
        /// its outcome entries in the log. Earlier billed attempts are included, not only the one that exceeded the bound.
        actual: Cost,
        /// The answer the provider returned, with the usual fields. `None` when a failed reply exceeded the bound.
        completion: Option<Box<Completion>>,
    },
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest(error) => write!(f, "{error}"),
            Self::DuplicateCallId(id) => {
                write!(f, "call id {id} was already used; nothing was sent")
            }
            Self::NotAllowed(inclusion) => match inclusion {
                Included::Path(path) => write!(f, "the allow rule does not permit sending {path}"),
                Included::Record(id) => {
                    write!(f, "the allow rule does not permit sending record {id}")
                }
            },
            Self::UnknownModel(model) => {
                write!(f, "no price is known for model {model}; nothing was sent")
            }
            Self::OverBudget(error) => write!(f, "{error}; nothing was sent"),
            Self::Pricing(error) => write!(f, "{error}"),
            Self::Provider {
                error, attempts, ..
            } => write!(f, "{error} (after {attempts} attempt(s))"),
            Self::RetryOverBudget {
                error, attempts, ..
            } => write!(
                f,
                "{error}; the budget could not cover a retry (after {attempts} attempt(s))"
            ),
            Self::Log { error, .. } => write!(f, "{error}"),
            Self::BoundExceeded {
                reserved, actual, ..
            } => write!(
                f,
                "the provider reported {actual} against a reservation of {reserved}; the budget is exhausted"
            ),
        }
    }
}

impl std::error::Error for CallError {}

/// State the gateway keeps between calls: the call ids it has seen, and whether a log write has failed.
#[derive(Debug, Default)]
struct State {
    call_ids: HashSet<String>,
    poisoned: bool,
}

/// Whether the path names a regular file with this device and inode. A symbolic link does not.
fn still_named(path: &Path, identity: (u64, u64)) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => meta.file_type().is_file() && (meta.dev(), meta.ino()) == identity,
        Err(_) => false,
    }
}

#[cfg(feature = "fake")]
thread_local! {
    static SYNCED_DIRECTORIES: std::cell::RefCell<Vec<PathBuf>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The directories this thread has synced since the last call, in order. Only with the `fake` feature, for tests: it
/// lets a test see that a sync was made, without a crash.
#[cfg(feature = "fake")]
pub fn take_synced_directories() -> Vec<PathBuf> {
    SYNCED_DIRECTORIES.with(|synced| std::mem::take(&mut *synced.borrow_mut()))
}

/// Asks the operating system to store the entries of the directory `path`, so an entry created in it survives a crash.
/// The empty path is the current directory. A failure is returned, and the caller must not treat the entry as durable.
pub fn sync_dir(path: &Path) -> std::io::Result<()> {
    let dir = if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    };
    std::fs::File::open(dir)?.sync_all()?;
    #[cfg(feature = "fake")]
    SYNCED_DIRECTORIES.with(|synced| synced.borrow_mut().push(dir.to_path_buf()));
    Ok(())
}

/// Creates the directory `path`, and each missing directory above it, and syncs the parent of each one it creates, so
/// every new entry is synced before the call returns. A path that exists is left as it is, and it is not synced, but it
/// must be a directory, following links: a file, a dangling link or a link to a file fails with
/// [`std::io::ErrorKind::NotADirectory`]. A directory that another creator makes first is accepted, and its parent is
/// synced like one this call creates. An error is not durable: a directory created before it may not have its entry
/// synced, so the caller must not treat the path as durable.
pub fn create_dir_durably(path: &Path) -> std::io::Result<()> {
    // A path that exists is checked at its leaf only. Metadata follows links, so a link to a directory passes.
    if std::fs::symlink_metadata(path).is_ok() {
        return match std::fs::metadata(path) {
            Ok(meta) if meta.is_dir() => Ok(()),
            Ok(_) => Err(not_a_directory(path)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(not_a_directory(path))
            }
            Err(error) => Err(error),
        };
    }
    let mut missing = Vec::new();
    let mut current = path;
    while !current.as_os_str().is_empty() {
        match std::fs::symlink_metadata(current) {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                missing.push(current);
                let Some(parent) = current.parent() else {
                    break;
                };
                current = parent;
            }
            Err(error) => return Err(error),
        }
    }
    for dir in missing.into_iter().rev() {
        match std::fs::create_dir(dir) {
            Ok(()) => {}
            // Another creator made it since the check, or it is named through `..`, as in `x/..` after `x` was created.
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && dir.is_dir() => {}
            Err(error) => return Err(error),
        }
        sync_dir(dir.parent().unwrap_or(Path::new("")))?;
    }
    Ok(())
}

fn not_a_directory(path: &Path) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::NotADirectory,
        format!("{} is not a directory", path.display()),
    )
}

/// The log file as the gateway holds it. Every write and every sync first checks that the path still names the locked
/// file, so a log moved or replaced while the gateway runs fails the write, and the gateway refuses later calls.
struct LockedLog {
    file: std::fs::File,
    path: PathBuf,
    identity: (u64, u64),
}

impl LockedLog {
    fn check(&self) -> std::io::Result<()> {
        if still_named(&self.path, self.identity) {
            Ok(())
        } else {
            Err(std::io::Error::other(
                "the transfer log no longer names the file the gateway locked",
            ))
        }
    }
}

impl Write for LockedLog {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.check()?;
        self.file.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.check()?;
        self.file.flush()
    }
}

impl SyncWrite for LockedLog {
    fn sync_to_disk(&mut self) -> std::io::Result<()> {
        self.check()?;
        self.file.sync_all()
    }
}

/// Why a gateway could not be opened on its log.
#[derive(Debug)]
pub enum OpenError {
    /// Another gateway holds the log, in this process or another. Nothing was read or sent.
    Locked,
    /// The log path is a symbolic link, or does not name the file that was locked. Nothing was read or sent.
    Replaced,
    /// The log cannot be opened, or does not read as a ledger.
    Ledger(LedgerError),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Locked => f.write_str("the transfer log is held by another gateway"),
            Self::Replaced => f.write_str(
                "the transfer log path is a symbolic link, or no longer names the locked file",
            ),
            Self::Ledger(error) => fmt::Display::fmt(error, f),
        }
    }
}

impl std::error::Error for OpenError {}

/// Calls one provider under a budget, an allow rule, a retry policy and a transfer log.
pub struct Gateway {
    provider: Box<dyn Provider>,
    prices: Arc<PriceTable>,
    budget: Arc<Budget>,
    allow: AllowRule,
    sink: Arc<dyn TransferSink>,
    retry: RetryPolicy,
    only_presend_retries: bool,
    sleeper: Arc<dyn Sleeper>,
    clock: Arc<dyn MonotonicClock>,
    state: Mutex<State>,
}

impl Gateway {
    /// A gateway over the transfer log at `path`, created when it does not exist. The directory that holds the log must
    /// already exist, and `open` does not create it. Before this returns, the open syncs that directory, so the entry
    /// of a log it created is synced. The open does not sync the directories above that one: the caller syncs them
    /// before it opens the log, as the CLI does with [`create_dir_durably`] and `sync_dir`. The file is locked for the
    /// life of the gateway: another open of the same log, in this process or another, is refused with
    /// [`OpenError::Locked`] and makes no call. The path must name the locked file: a symbolic link, or a path that
    /// names another file once the lock is taken, is refused with [`OpenError::Replaced`]. Every write checks the path
    /// again, and a log that has been moved or replaced stops the gateway before anything is sent. The log is read with
    /// the strict reader. The budget starts with the spend it records, its call ids are refused, and every event is
    /// appended to the same file. An exhausted log leaves the gateway exhausted until [`Gateway::override_cap`] is
    /// called. The cap given here applies until the first override in the log.
    pub fn open(
        provider: Box<dyn Provider>,
        prices: Arc<PriceTable>,
        cap: Cost,
        allow: AllowRule,
        path: &Path,
    ) -> Result<Self, OpenError> {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(OpenError::Replaced),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(OpenError::Ledger(LedgerError::unreadable())),
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(path)
            .map_err(|_| OpenError::Ledger(LedgerError::unreadable()))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err(OpenError::Locked),
            Err(std::fs::TryLockError::Error(_)) => {
                return Err(OpenError::Ledger(LedgerError::unreadable()));
            }
        }
        let metadata = file
            .metadata()
            .map_err(|_| OpenError::Ledger(LedgerError::unreadable()))?;
        let identity = (metadata.dev(), metadata.ino());
        if !still_named(path, identity) {
            return Err(OpenError::Replaced);
        }
        // Every open syncs the directory, not only one that created the log: a sync that failed after the file was
        // created is then retried by the next open, which a "created" check would not do.
        sync_dir(path.parent().unwrap_or(Path::new("")))
            .map_err(|error| OpenError::Ledger(LedgerError::directory_unsynced(error.kind())))?;
        let mut text = String::new();
        std::io::Read::read_to_string(&mut &file, &mut text)
            .map_err(|_| OpenError::Ledger(LedgerError::unreadable()))?;
        let events = crate::transfer::read_log(&text)
            .map_err(|_| OpenError::Ledger(LedgerError::invalid_line()))?;
        let log = LockedLog {
            file,
            path: path.to_path_buf(),
            identity,
        };
        let sink: Arc<dyn TransferSink> = Arc::new(crate::transfer::JsonLinesSink::new(log));
        Self::resume(provider, prices, cap, allow, sink, &events).map_err(OpenError::Ledger)
    }

    /// A gateway over an in-memory sink, for tests. `prior` holds the events of an earlier run, or is empty for a new
    /// run. Nothing is durable: real runs use [`Gateway::open`].
    #[cfg(feature = "fake")]
    pub fn new(
        provider: Box<dyn Provider>,
        prices: Arc<PriceTable>,
        cap: Cost,
        allow: AllowRule,
        sink: Arc<dyn TransferSink>,
        prior: &[LogEvent],
    ) -> Result<Self, LedgerError> {
        Self::resume(provider, prices, cap, allow, sink, prior)
    }

    /// Rebuilds the gateway from the events of an earlier run.
    fn resume(
        provider: Box<dyn Provider>,
        prices: Arc<PriceTable>,
        cap: Cost,
        allow: AllowRule,
        sink: Arc<dyn TransferSink>,
        events: &[LogEvent],
    ) -> Result<Self, LedgerError> {
        let spent = spend_so_far(events)?;
        let mut call_ids = HashSet::new();
        let mut effective = cap;
        let mut exhausted = false;
        for event in events {
            match event {
                LogEvent::Intent(intent) => {
                    call_ids.insert(intent.call_id.as_str().to_owned());
                }
                LogEvent::Outcome(entry) => {
                    call_ids.insert(entry.call_id.as_str().to_owned());
                    exhausted |= entry.outcome == Outcome::BoundExceeded;
                }
                LogEvent::CapOverride(set) => {
                    effective = set.cap;
                    exhausted = false;
                }
            }
        }
        let budget = Budget::resumed(effective, spent);
        if exhausted {
            budget.exhaust();
        }
        Ok(Self {
            provider,
            prices,
            budget: Arc::new(budget),
            allow,
            sink,
            retry: RetryPolicy::default(),
            only_presend_retries: false,
            sleeper: Arc::new(ThreadSleeper),
            clock: Arc::new(SystemMonotonic {
                origin: Instant::now(),
            }),
            state: Mutex::new(State {
                call_ids,
                poisoned: false,
            }),
        })
    }

    /// Sets a new cap and clears an exhausted budget. The change is logged first, so a restart applies it too. A write
    /// that fails changes nothing.
    pub fn override_cap(&self, cap: Cost) -> Result<(), CallError> {
        self.ensure_writable()?;
        self.record(LogEvent::CapOverride(CapOverride { cap }), 0)?;
        self.budget.override_cap(cap);
        Ok(())
    }

    /// The same gateway with a different retry policy.
    pub fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// Restrict automatic retries to failures known to occur before sending any request bytes.
    pub fn with_presend_retries_only(mut self) -> Self {
        self.only_presend_retries = true;
        self
    }

    /// The same gateway with a different sleeper. Tests use one that records the waits.
    pub fn with_sleeper(mut self, sleeper: Arc<dyn Sleeper>) -> Self {
        self.sleeper = sleeper;
        self
    }

    /// The same gateway with a different monotonic clock, which times each attempt for `elapsed_ms`. Tests use one that
    /// steps through a script.
    pub fn with_monotonic_clock(mut self, clock: Arc<dyn MonotonicClock>) -> Self {
        self.clock = clock;
        self
    }

    /// The budget this gateway reserves from.
    pub fn budget(&self) -> &Budget {
        &self.budget
    }

    /// A shared handle to the budget this gateway reserves from.
    pub fn budget_handle(&self) -> Arc<Budget> {
        Arc::clone(&self.budget)
    }

    /// The most one attempt at `request` may reserve, computed without sending, logging, claiming the call id or reserving
    /// budget. It runs the checks [`Gateway::call`] runs before its reservation, in the same order, through the same code,
    /// so it refuses what `call` refuses with the same error, and otherwise gives the amount `call` reserves for each
    /// attempt. It does not check the budget, a duplicate call id, or whether the log is writable: a caller compares the
    /// result with [`Gateway::budget`] itself, and a call id already used is refused only by `call`.
    ///
    /// The refusals it can return are [`CallError::InvalidRequest`], [`CallError::NotAllowed`],
    /// [`CallError::UnknownModel`], [`CallError::Pricing`] and a [`CallError::Provider`] with `attempts` of 0 when the
    /// request cannot be encoded.
    pub fn worst_case(&self, request: &Request) -> Result<Cost, CallError> {
        match self.plan(request) {
            Ok(plan) => Ok(Cost::from_micro_dollars(plan.worst)),
            Err(refusal) => Err(refusal.error),
        }
    }

    /// Sends `request`, or refuses it. A call id may be used once per log. Every refusal writes one outcome entry with
    /// attempt 0. Each attempt writes an intent, which is synced before the send, and an outcome after it. The budget is
    /// reserved before the first attempt and settled after the last. A failed log write makes every later call refuse.
    pub fn call(&self, request: &Request) -> Result<Completion, CallError> {
        self.ensure_writable()?;
        // The id is claimed before anything else, so a reused id is refused the same way before and after a restart.
        // A refused duplicate is not logged: the id's first use already is.
        if !self.claim(&request.call_id) {
            return Err(CallError::DuplicateCallId(request.call_id.clone()));
        }
        let plan = match self.plan(request) {
            Ok(plan) => plan,
            Err(refusal) => {
                let base = Base::new(
                    request,
                    self.provider.name(),
                    &self.provider.destination(),
                    &refusal.body,
                );
                let mut entry = base.entry(
                    0,
                    Duration::ZERO,
                    refusal.outcome,
                    Cost::from_micro_dollars(0),
                    None,
                );
                // An encode failure is a failed outcome, so it carries the phrase of its failure as its cause.
                if let CallError::Provider { error, .. } = &refusal.error {
                    entry.cause = Some(error.phrase().to_owned());
                }
                self.record(LogEvent::Outcome(entry), 0)?;
                return Err(refusal.error);
            }
        };
        let base = Base::new(
            request,
            self.provider.name(),
            &self.provider.destination(),
            &plan.body,
        );
        let reservation = match self.budget.reserve(plan.worst) {
            Ok(reservation) => reservation,
            Err(error) => {
                self.record(
                    LogEvent::Outcome(base.entry(
                        0,
                        Duration::ZERO,
                        Outcome::BudgetStopped,
                        Cost::from_micro_dollars(0),
                        None,
                    )),
                    0,
                )?;
                return Err(CallError::OverBudget(error));
            }
        };
        let call = Call {
            request,
            body: &plan.body,
            base,
            price: plan.price,
            input_bound: plan.input_bound,
            max_output: plan.max_output,
            worst: plan.worst,
            time_limit: self.provider.time_limit(),
        };
        self.attempts(&call, reservation)
    }

    /// The checks that come before any send, and the worst case they price. [`Gateway::call`] and
    /// [`Gateway::worst_case`] both use this, so the amount `worst_case` reports is the amount `call` reserves. It logs,
    /// claims and reserves nothing.
    fn plan(&self, request: &Request) -> Result<Plan<'_>, Box<Refusal>> {
        if let Err(invalid) = request.validate() {
            return Err(Box::new(Refusal {
                error: CallError::InvalidRequest(invalid),
                outcome: Outcome::Refused(RefusalReason::InvalidRequest),
                body: Vec::new(),
            }));
        }
        let body = match self.provider.encode(request) {
            Ok(body) => body,
            Err(error) => {
                return Err(Box::new(Refusal {
                    error: CallError::Provider {
                        error,
                        attempts: 0,
                        waits: Vec::new(),
                        cost: Cost::from_micro_dollars(0),
                    },
                    outcome: Outcome::Failed(FailureClass::InvalidRequest),
                    body: Vec::new(),
                }));
            }
        };
        if let Err(refused) = self.allow.check(&request.inclusions()) {
            return Err(Box::new(Refusal {
                error: CallError::NotAllowed(refused),
                outcome: Outcome::Refused(RefusalReason::NotAllowed),
                body,
            }));
        }
        if !self.allow.permits_body(&body) {
            return Err(Box::new(Refusal {
                error: CallError::InvalidRequest(InvalidRequest::UNAPPROVED_BODY),
                outcome: Outcome::Refused(RefusalReason::NotAllowed),
                body,
            }));
        }
        let price = match self.prices.price(request.model.as_str()) {
            Ok(price) => price,
            Err(_) => {
                return Err(Box::new(Refusal {
                    error: CallError::UnknownModel(request.model.to_string()),
                    outcome: Outcome::Refused(RefusalReason::UnknownModel),
                    body,
                }));
            }
        };
        let request_bytes = u64::try_from(body.len()).unwrap_or(u64::MAX);
        let input_bound = request_bytes.saturating_add(TOKEN_MARGIN);
        let max_output = self.provider.max_output_tokens(request);
        let worst = match price.worst_case(input_bound, max_output) {
            Ok(worst) => worst.micro_dollars(),
            Err(error) => {
                return Err(Box::new(Refusal {
                    error: CallError::Pricing(error),
                    outcome: Outcome::Refused(RefusalReason::Unpriceable),
                    body,
                }));
            }
        };
        Ok(Plan {
            body,
            price,
            input_bound,
            max_output,
            worst,
        })
    }

    fn ensure_writable(&self) -> Result<(), CallError> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.poisoned {
            return Err(CallError::Log {
                error: SinkError::new(
                    "an earlier log write failed, so this gateway refuses further calls",
                ),
                cost: Cost::from_micro_dollars(0),
            });
        }
        Ok(())
    }

    /// Claims a call id. Returns `false` when the id was already used.
    fn claim(&self, id: &RecordId) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.call_ids.insert(id.as_str().to_owned())
    }

    /// Runs the attempts of one call. Each attempt holds its own reservation of the worst case, and a retry is made only
    /// when the budget can cover another worst case.
    fn attempts(&self, call: &Call<'_>, first: Reservation<'_>) -> Result<Completion, CallError> {
        let mut current = first;
        let mut waits = Vec::new();
        let mut wait_before = Duration::ZERO;
        let mut charged: u64 = 0;
        let mut accounted = Duration::ZERO;
        let mut number: u32 = 0;
        loop {
            number += 1;
            // The intent is written and synced before the send. If it cannot be written, nothing is sent.
            if let Err(error) = self.record(call.base.intent(number, call.worst), charged) {
                current.settle(0);
                return Err(error);
            }
            accounted = accounted.saturating_add(call.time_limit);
            let attempt = Attempt::new(call.request, call.body, number);
            let started = self.clock.now();
            let exchanged = self.provider.exchange(attempt);
            let elapsed_ms = u64::try_from(self.clock.now().saturating_sub(started).as_millis())
                .unwrap_or(u64::MAX);
            // What the HTTP reply carried, when the provider read one. It is logged whatever the outcome is.
            let (reply, checked) = match exchanged {
                Ok(response) => (
                    Some(ReplyFacts::of_response(&response)),
                    call.check(response),
                ),
                Err(failure) => {
                    let Failure { error, reply } = *failure;
                    (reply, call.check_error(error))
                }
            };
            match checked {
                Checked::Accepted(response, cost) => {
                    charged = charged.saturating_add(cost);
                    let mut entry = call.base.entry(
                        number,
                        wait_before,
                        Outcome::Succeeded,
                        Cost::from_micro_dollars(cost),
                        reply.as_ref(),
                    );
                    entry.usage = Some(response.usage);
                    entry.elapsed_ms = Some(elapsed_ms);
                    self.finish(current, LogEvent::Outcome(entry), cost, charged, call.worst)?;
                    return Ok(call.completion(response, charged, number, waits));
                }
                Checked::BoundExceeded(response, cost) => {
                    charged = charged.saturating_add(cost);
                    self.budget.exhaust();
                    let mut entry = call.base.entry(
                        number,
                        wait_before,
                        Outcome::BoundExceeded,
                        Cost::from_micro_dollars(cost),
                        reply.as_ref(),
                    );
                    entry.usage = Some(response.usage);
                    entry.elapsed_ms = Some(elapsed_ms);
                    self.finish(current, LogEvent::Outcome(entry), cost, charged, call.worst)?;
                    return Err(CallError::BoundExceeded {
                        reserved: Cost::from_micro_dollars(call.worst),
                        actual: Cost::from_micro_dollars(charged),
                        completion: Some(Box::new(
                            call.completion(response, charged, number, waits),
                        )),
                    });
                }
                Checked::OverBound(error, cost) => {
                    charged = charged.saturating_add(cost);
                    self.budget.exhaust();
                    let mut entry = call.base.entry(
                        number,
                        wait_before,
                        Outcome::BoundExceeded,
                        Cost::from_micro_dollars(cost),
                        reply.as_ref(),
                    );
                    entry.usage = error.usage();
                    entry.elapsed_ms = Some(elapsed_ms);
                    self.finish(current, LogEvent::Outcome(entry), cost, charged, call.worst)?;
                    return Err(CallError::BoundExceeded {
                        reserved: Cost::from_micro_dollars(call.worst),
                        actual: Cost::from_micro_dollars(charged),
                        completion: None,
                    });
                }
                Checked::Rejected(error, cost) => {
                    charged = charged.saturating_add(cost);
                    let mut entry = call.base.entry(
                        number,
                        wait_before,
                        Outcome::Failed(error.class()),
                        Cost::from_micro_dollars(cost),
                        reply.as_ref(),
                    );
                    entry.usage = error.usage();
                    entry.elapsed_ms = Some(elapsed_ms);
                    entry.cause = Some(error.phrase().to_owned());
                    let seed = jitter_seed(&call.base.call_id, number);
                    let retry = if self.only_presend_retries
                        && !matches!(
                            error,
                            ProviderError::Transport {
                                before_send: true,
                                ..
                            }
                        ) {
                        Retry::Never
                    } else {
                        error.retry()
                    };
                    let wait = self.retry_wait(retry, number, seed, accounted, call.time_limit);
                    // The next attempt's reservation is taken before this outcome is written, so a retry is never
                    // started without the budget for its worst case.
                    let next = wait.and_then(|_| self.budget.reserve(call.worst).ok());
                    match (wait, next) {
                        (Some(wait), Some(next)) => {
                            if let Err(log_error) = self.finish(
                                current,
                                LogEvent::Outcome(entry),
                                cost,
                                charged,
                                call.worst,
                            ) {
                                next.settle(0);
                                return Err(log_error);
                            }
                            current = next;
                            self.sleeper.sleep(wait);
                            waits.push(wait);
                            accounted = accounted.saturating_add(wait);
                            wait_before = wait;
                        }
                        (Some(_), None) => {
                            self.finish(
                                current,
                                LogEvent::Outcome(entry),
                                cost,
                                charged,
                                call.worst,
                            )?;
                            return Err(CallError::RetryOverBudget {
                                error,
                                attempts: number,
                                waits,
                                cost: Cost::from_micro_dollars(charged),
                            });
                        }
                        _ => {
                            self.finish(
                                current,
                                LogEvent::Outcome(entry),
                                cost,
                                charged,
                                call.worst,
                            )?;
                            return Err(CallError::Provider {
                                error,
                                attempts: number,
                                waits,
                                cost: Cost::from_micro_dollars(charged),
                            });
                        }
                    }
                }
            }
        }
    }

    /// Writes an attempt's outcome, then settles its reservation at the cost it was charged. When the write fails, the
    /// reservation is settled at its worst case, because the intent is then the only record of the attempt.
    fn finish(
        &self,
        reservation: Reservation<'_>,
        event: LogEvent,
        cost: u64,
        charged: u64,
        worst: u64,
    ) -> Result<(), CallError> {
        match self.record(event, charged) {
            Ok(()) => {
                reservation.settle(cost);
                Ok(())
            }
            Err(error) => {
                reservation.settle(worst);
                let before = charged.saturating_sub(cost);
                Err(with_cost(error, before.saturating_add(worst)))
            }
        }
    }

    /// The wait before the next attempt, or `None` when the call must end: the attempts are used up, the error is not
    /// retried, the provider asked for a wait longer than the policy allows, or the next attempt would pass the
    /// deadline.
    fn retry_wait(
        &self,
        retry: Retry,
        attempts_made: u32,
        seed: u64,
        accounted: Duration,
        time_limit: Duration,
    ) -> Option<Duration> {
        if attempts_made >= self.retry.max_attempts.clamp(1, MAX_ATTEMPTS) {
            return None;
        }
        let wait = match retry {
            Retry::Never => return None,
            Retry::Backoff => self.retry.backoff(attempts_made, seed),
            Retry::After(after) => {
                if after > self.retry.max_retry_after {
                    return None;
                }
                after
            }
        };
        let next_end = accounted.saturating_add(wait).saturating_add(time_limit);
        (next_end <= self.retry.deadline).then_some(wait)
    }

    /// Writes one event. A failure is returned with the cost charged so far, and makes every later call refuse.
    fn record(&self, event: LogEvent, charged: u64) -> Result<(), CallError> {
        self.sink.record(&event).map_err(|error| {
            self.state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .poisoned = true;
            CallError::Log {
                error,
                cost: Cost::from_micro_dollars(charged),
            }
        })
    }
}

impl fmt::Debug for Gateway {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Gateway")
            .field("provider", &self.provider.name())
            .field("budget", &self.budget)
            .field("retry", &self.retry)
            .finish_non_exhaustive()
    }
}

/// A seed for backoff jitter that depends only on the call id and the attempt.
fn jitter_seed(call_id: &RecordId, attempt: u32) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in call_id.as_str().bytes().chain(attempt.to_le_bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// What every entry of one call shares.
struct Base {
    call_id: RecordId,
    recorded_at: String,
    provider: String,
    destination: String,
    model: Text,
    prompt_version: Text,
    request_digest: Digest,
    request_bytes: u64,
    system: Declared,
    schema: Option<Declared>,
    inclusions: Vec<Included>,
}

impl Base {
    fn new(request: &Request, provider: &str, destination: &str, body: &[u8]) -> Self {
        Self {
            call_id: request.call_id.clone(),
            recorded_at: request.recorded_at.clone(),
            provider: provider.to_owned(),
            destination: destination.to_owned(),
            model: request.model.clone(),
            prompt_version: request.prompt_version.clone(),
            request_digest: Digest::of_bytes(body),
            request_bytes: u64::try_from(body.len()).unwrap_or(u64::MAX),
            system: Declared::of(request.system.as_bytes()),
            schema: request
                .schema
                .as_ref()
                .map(|schema| Declared::of(&serde_json::to_vec(schema).unwrap_or_default())),
            inclusions: request.inclusions(),
        }
    }

    fn intent(&self, attempt: u32, reserved: u64) -> LogEvent {
        LogEvent::Intent(TransferIntent {
            call_id: self.call_id.clone(),
            attempt,
            recorded_at: self.recorded_at.clone(),
            provider: self.provider.clone(),
            destination: self.destination.clone(),
            model: self.model.clone(),
            prompt_version: self.prompt_version.clone(),
            request_digest: self.request_digest,
            request_bytes: self.request_bytes,
            system: self.system.clone(),
            schema: self.schema.clone(),
            reserved: Cost::from_micro_dollars(reserved),
            inclusions: self.inclusions.clone(),
        })
    }

    /// The outcome entry of one attempt, or of a refused call (attempt 0). `reply` holds what the provider read of the
    /// reply, and is `None` when no HTTP reply arrived.
    fn entry(
        &self,
        attempt: u32,
        wait: Duration,
        outcome: Outcome,
        cost: Cost,
        reply: Option<&ReplyFacts>,
    ) -> TransferEntry {
        TransferEntry {
            call_id: self.call_id.clone(),
            attempt,
            wait_before_ms: u64::try_from(wait.as_millis()).unwrap_or(u64::MAX),
            recorded_at: self.recorded_at.clone(),
            provider: self.provider.clone(),
            destination: self.destination.clone(),
            model: self.model.clone(),
            prompt_version: self.prompt_version.clone(),
            request_digest: self.request_digest,
            request_bytes: self.request_bytes,
            system: self.system.clone(),
            schema: self.schema.clone(),
            inclusions: self.inclusions.clone(),
            provider_request_id: reply
                .and_then(|facts| facts.provider_request_id())
                .map(|id| id.as_str().to_owned()),
            response_digest: reply.map(|facts| facts.response_digest()),
            response_bytes: reply.map(|facts| facts.response_bytes()),
            usage: None,
            cost,
            outcome,
            elapsed_ms: None,
            cause: None,
        }
    }
}

/// The result of checking one reply.
enum Checked {
    /// The reply passed every check, and the attempt costs this much.
    Accepted(Response, u64),
    /// The reply reported more tokens than the reservation bound allowed. It costs this much, and the budget is
    /// exhausted.
    BoundExceeded(Response, u64),
    /// The attempt failed, and costs this much.
    Rejected(ProviderError, u64),
    /// The failed reply reported more tokens than the bound allowed. It costs this much, and the budget is exhausted.
    OverBound(ProviderError, u64),
}

/// A request that may not be sent, found before any send. `call` logs it with `outcome`, and `worst_case` returns only
/// `error`.
struct Refusal {
    error: CallError,
    outcome: Outcome,
    /// The encoded body, when the request encoded. Empty otherwise.
    body: Vec<u8>,
}

/// A request that may be sent: its encoded body, its price, and the bounds it was reserved on.
struct Plan<'a> {
    body: Vec<u8>,
    price: &'a Price,
    input_bound: u64,
    max_output: u64,
    worst: u64,
}

/// One call in progress: its request, its priced bounds, and what it is allowed to cost.
struct Call<'a> {
    request: &'a Request,
    body: &'a [u8],
    base: Base,
    price: &'a Price,
    input_bound: u64,
    max_output: u64,
    worst: u64,
    time_limit: Duration,
}

impl Call<'_> {
    /// The cost of one usage report. A price that cannot be computed, such as cache usage without a confirmed cache
    /// price, is charged the worst case.
    fn cost_of(&self, usage: &Usage) -> u64 {
        self.price
            .cost(usage)
            .map_or(self.worst, Cost::micro_dollars)
    }

    /// What a failed attempt is charged, in micro-dollars.
    fn charge(&self, error: &ProviderError) -> u64 {
        match error.billing() {
            // Until the price table confirms that a status answered without usage costs nothing, such a status is charged
            // the worst case. A failure before any request was sent costs nothing.
            Billing::Nothing if error.answered() && !self.price.zero_status_confirmed() => {
                self.worst
            }
            Billing::Nothing => 0,
            Billing::WorstCase => self.worst,
            Billing::Reported(usage) => self.cost_of(&usage),
        }
    }

    /// The completion for an answer that was returned.
    fn completion(
        &self,
        response: Response,
        charged: u64,
        attempts: u32,
        waits: Vec<Duration>,
    ) -> Completion {
        Completion {
            call_id: self.base.call_id.clone(),
            provider: self.base.provider.clone(),
            model: self.base.model.clone(),
            prompt_version: self.base.prompt_version.clone(),
            response,
            cost: Cost::from_micro_dollars(charged),
            attempts,
            waits,
        }
    }

    /// Whether a usage report is within the bound the reservation was made on.
    fn within(&self, usage: &Usage) -> bool {
        usage
            .prompt_tokens()
            .is_some_and(|prompt| prompt <= self.input_bound)
            && usage.output_tokens <= self.max_output
    }

    /// Checks a failed reply. A failure that reports usage is checked as a successful reply is: the model it names must
    /// be the requested one, and the usage must be within the bound.
    fn check_error(&self, error: ProviderError) -> Checked {
        if let Some(echo) = error.model()
            && !self.price.accepts_echo(self.request.model.as_str(), echo)
        {
            return Checked::Rejected(
                ProviderError::Malformed {
                    reason: "the reply names a different model",
                    usage: None,
                    model: None,
                },
                self.worst,
            );
        }
        let Some(usage) = error.usage() else {
            let cost = self.charge(&error);
            return Checked::Rejected(error, cost);
        };
        let cost = self.cost_of(&usage);
        if self.within(&usage) {
            Checked::Rejected(error, cost)
        } else {
            Checked::OverBound(error, cost)
        }
    }

    /// Checks a reply. The model it names must be the requested model or one the price table accepts for it. A reply
    /// from another model names a different price, so its usage is not trusted and the attempt is charged the worst case.
    /// A reply above the reservation bound is a bound violation. Any other failed check is a malformed reply, charged the
    /// usage it reported.
    fn check(&self, response: Response) -> Checked {
        if !self
            .price
            .accepts_echo(self.request.model.as_str(), &response.model)
        {
            return Checked::Rejected(
                ProviderError::Malformed {
                    reason: "the reply names a different model",
                    usage: None,
                    model: None,
                },
                self.worst,
            );
        }
        let cost = self.cost_of(&response.usage);
        if !self.within(&response.usage) {
            return Checked::BoundExceeded(response, cost);
        }
        if let Some(schema) = &self.request.schema {
            let usage = Some(response.usage);
            let reject = |reason: &'static str| {
                Checked::Rejected(
                    ProviderError::Malformed {
                        reason,
                        usage,
                        model: None,
                    },
                    cost,
                )
            };
            let Some(json) = &response.json else {
                return reject("the reply has no JSON for a structured request");
            };
            if let Err(reason) = schema::check_instance(schema, json) {
                return reject(reason);
            }
        }
        Checked::Accepted(response, cost)
    }
}

/// The same error with its cost set. Only a log failure carries a cost.
fn with_cost(error: CallError, cost: u64) -> CallError {
    match error {
        CallError::Log { error, .. } => CallError::Log {
            error,
            cost: Cost::from_micro_dollars(cost),
        },
        other => other,
    }
}
