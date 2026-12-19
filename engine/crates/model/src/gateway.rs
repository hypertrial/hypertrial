//! The gateway: the only way to call a provider. It checks the allow rule, prices the call, reserves the worst case
//! from the budget, writes and syncs an intent before each send, makes attempts under the retry policy and the overall
//! deadline, settles the budget, and writes the outcome of each attempt to the transfer log.
//!
//! A gateway is built over the transfer log of earlier runs. Its budget starts from the spend that log records, and its
//! call ids are those the log already holds, so a restart cannot ignore prior spend or reuse a call id.

use crate::allow::AllowRule;
use crate::budget::{Budget, BudgetError, Reservation};
use crate::pricing::{Price, PriceError, PriceTable};
use crate::provider::{Attempt, Billing, Provider, ProviderError, Retry};
use crate::request::{Included, InvalidRequest, Request};
use crate::response::{Response, Usage};
use crate::schema;
use crate::transfer::{
    Declared, FailureClass, LedgerError, LogEvent, Outcome, RefusalReason, SinkError,
    TransferEntry, TransferIntent, TransferSink, spend_so_far,
};
use hypertrial_contracts::{Cost, Digest, RecordId, Text};
use std::collections::HashSet;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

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
        /// The error of the last attempt.
        error: ProviderError,
        /// Attempts made, including the first. `0` when the request could not be encoded.
        attempts: u32,
        /// The wait before each retry, in order.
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
    /// and the budget is exhausted, so no further call is reserved. The answer is in `completion`. The caller must
    /// treat this as a stop.
    BoundExceeded {
        /// The worst case the call reserved.
        reserved: Cost,
        /// The cost the provider's report gives.
        actual: Cost,
        /// The answer the provider returned, with the usual fields.
        completion: Box<Completion>,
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

/// Calls one provider under a budget, an allow rule, a retry policy and a transfer log.
pub struct Gateway {
    provider: Box<dyn Provider>,
    prices: Arc<PriceTable>,
    budget: Arc<Budget>,
    allow: AllowRule,
    sink: Arc<dyn TransferSink>,
    retry: RetryPolicy,
    sleeper: Arc<dyn Sleeper>,
    state: Mutex<State>,
}

impl Gateway {
    /// A gateway over the log of earlier runs. `prior` is the log's events, or an empty slice for a new log. The budget
    /// starts with the spend `prior` records, and the call ids in `prior` are refused. Every run must construct its
    /// gateway this way, so no restart can ignore prior spend.
    pub fn new(
        provider: Box<dyn Provider>,
        prices: Arc<PriceTable>,
        cap: Cost,
        allow: AllowRule,
        sink: Arc<dyn TransferSink>,
        prior: &[LogEvent],
    ) -> Result<Self, LedgerError> {
        let spent = spend_so_far(prior)?;
        let mut call_ids = HashSet::new();
        for event in prior {
            let id = match event {
                LogEvent::Intent(intent) => intent.call_id.as_str(),
                LogEvent::Outcome(entry) => entry.call_id.as_str(),
            };
            call_ids.insert(id.to_owned());
        }
        Ok(Self {
            provider,
            prices,
            budget: Arc::new(Budget::resumed(cap, spent)),
            allow,
            sink,
            retry: RetryPolicy::default(),
            sleeper: Arc::new(ThreadSleeper),
            state: Mutex::new(State {
                call_ids,
                poisoned: false,
            }),
        })
    }

    /// The same gateway with a different retry policy.
    pub fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// The same gateway with a different sleeper. Tests use one that records the waits.
    pub fn with_sleeper(mut self, sleeper: Arc<dyn Sleeper>) -> Self {
        self.sleeper = sleeper;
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

    /// Sends `request`, or refuses it. A call id may be used once per log. Every refusal writes one outcome entry with
    /// attempt 0. Each attempt writes an intent, which is synced before the send, and an outcome after it. The budget is
    /// reserved before the first attempt and settled after the last. A failed log write makes every later call refuse.
    pub fn call(&self, request: &Request) -> Result<Completion, CallError> {
        self.ensure_writable()?;
        if let Err(invalid) = request.validate() {
            let base = Base::new(
                request,
                self.provider.name(),
                &self.provider.destination(),
                &[],
            );
            self.record(
                LogEvent::Outcome(base.entry(
                    0,
                    Duration::ZERO,
                    Outcome::Refused(RefusalReason::InvalidRequest),
                    Cost::from_micro_dollars(0),
                )),
                0,
            )?;
            return Err(CallError::InvalidRequest(invalid));
        }
        let body = match self.provider.encode(request) {
            Ok(body) => body,
            Err(error) => {
                let base = Base::new(
                    request,
                    self.provider.name(),
                    &self.provider.destination(),
                    &[],
                );
                self.record(
                    LogEvent::Outcome(base.entry(
                        0,
                        Duration::ZERO,
                        Outcome::Failed(FailureClass::InvalidRequest),
                        Cost::from_micro_dollars(0),
                    )),
                    0,
                )?;
                return Err(CallError::Provider {
                    error,
                    attempts: 0,
                    waits: Vec::new(),
                    cost: Cost::from_micro_dollars(0),
                });
            }
        };
        let base = Base::new(
            request,
            self.provider.name(),
            &self.provider.destination(),
            &body,
        );
        if !self.claim(&request.call_id) {
            self.refuse(&base, RefusalReason::DuplicateCallId)?;
            return Err(CallError::DuplicateCallId(request.call_id.clone()));
        }
        if let Err(refused) = self.allow.check(&request.inclusions()) {
            self.refuse(&base, RefusalReason::NotAllowed)?;
            return Err(CallError::NotAllowed(refused));
        }
        let price = match self.prices.price(request.model.as_str()) {
            Ok(price) => price,
            Err(_) => {
                self.refuse(&base, RefusalReason::UnknownModel)?;
                return Err(CallError::UnknownModel(request.model.to_string()));
            }
        };
        let input_bound = base.request_bytes.saturating_add(TOKEN_MARGIN);
        let max_output = u64::from(request.max_output_tokens);
        let worst = match price.worst_case(input_bound, max_output) {
            Ok(worst) => worst.micro_dollars(),
            Err(error) => {
                self.refuse(&base, RefusalReason::Unpriceable)?;
                return Err(CallError::Pricing(error));
            }
        };
        let reservation = match self.budget.reserve(worst) {
            Ok(reservation) => reservation,
            Err(error) => {
                self.record(
                    LogEvent::Outcome(base.entry(
                        0,
                        Duration::ZERO,
                        Outcome::BudgetStopped,
                        Cost::from_micro_dollars(0),
                    )),
                    0,
                )?;
                return Err(CallError::OverBudget(error));
            }
        };
        let call = Call {
            request,
            body: &body,
            base,
            price,
            input_bound,
            max_output,
            worst,
            time_limit: self.provider.time_limit(),
        };
        self.attempts(&call, reservation)
    }

    /// Refuses a call before any send, with a logged outcome.
    fn refuse(&self, base: &Base, reason: RefusalReason) -> Result<(), CallError> {
        self.record(
            LogEvent::Outcome(base.entry(
                0,
                Duration::ZERO,
                Outcome::Refused(reason),
                Cost::from_micro_dollars(0),
            )),
            0,
        )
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

    fn attempts(
        &self,
        call: &Call<'_>,
        reservation: Reservation<'_>,
    ) -> Result<Completion, CallError> {
        let mut waits = Vec::new();
        let mut wait_before = Duration::ZERO;
        let mut charged: u64 = 0;
        let mut accounted = Duration::ZERO;
        let mut number: u32 = 0;
        loop {
            number = number.saturating_add(1);
            // The intent is written and synced before the send. If it cannot be written, nothing is sent.
            if let Err(error) = self.record(call.base.intent(number, call.worst), charged) {
                reservation.settle(charged);
                return Err(error);
            }
            accounted = accounted.saturating_add(call.time_limit);
            let attempt = Attempt::new(call.request, call.body, number);
            let checked = match self.provider.exchange(attempt) {
                Ok(response) => call.check(response),
                Err(error) => {
                    let cost = call.charge(&error);
                    Checked::Rejected(error, cost)
                }
            };
            match checked {
                Checked::Accepted(response, cost) => {
                    charged = charged.saturating_add(cost);
                    reservation.settle(charged);
                    let mut entry = call.base.entry(
                        number,
                        wait_before,
                        Outcome::Succeeded,
                        Cost::from_micro_dollars(cost),
                    );
                    entry.usage = Some(response.usage);
                    entry.response_digest = Some(response.response_digest);
                    entry.provider_request_id = response.provider_request_id.clone();
                    self.record(LogEvent::Outcome(entry), charged)?;
                    return Ok(call.completion(response, charged, number, waits));
                }
                Checked::BoundExceeded(response, cost) => {
                    charged = charged.saturating_add(cost);
                    self.budget.exhaust();
                    reservation.settle(charged);
                    let mut entry = call.base.entry(
                        number,
                        wait_before,
                        Outcome::BoundExceeded,
                        Cost::from_micro_dollars(cost),
                    );
                    entry.usage = Some(response.usage);
                    entry.response_digest = Some(response.response_digest);
                    entry.provider_request_id = response.provider_request_id.clone();
                    self.record(LogEvent::Outcome(entry), charged)?;
                    return Err(CallError::BoundExceeded {
                        reserved: Cost::from_micro_dollars(call.worst),
                        actual: Cost::from_micro_dollars(cost),
                        completion: Box::new(call.completion(response, charged, number, waits)),
                    });
                }
                Checked::Rejected(error, cost) => {
                    charged = charged.saturating_add(cost);
                    let mut entry = call.base.entry(
                        number,
                        wait_before,
                        Outcome::Failed(error.class()),
                        Cost::from_micro_dollars(cost),
                    );
                    entry.usage = error.usage();
                    let seed = jitter_seed(&call.base.call_id, number);
                    match self.retry_wait(error.retry(), number, seed, accounted, call.time_limit) {
                        Some(wait) => {
                            if let Err(log_error) = self.record(LogEvent::Outcome(entry), charged) {
                                reservation.settle(charged);
                                return Err(log_error);
                            }
                            self.sleeper.sleep(wait);
                            waits.push(wait);
                            accounted = accounted.saturating_add(wait);
                            wait_before = wait;
                        }
                        None => {
                            reservation.settle(charged);
                            self.record(LogEvent::Outcome(entry), charged)?;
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
        if attempts_made >= self.retry.max_attempts.max(1) {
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

    fn entry(&self, attempt: u32, wait: Duration, outcome: Outcome, cost: Cost) -> TransferEntry {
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
            provider_request_id: None,
            response_digest: None,
            usage: None,
            cost,
            outcome,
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
                },
                self.worst,
            );
        }
        let cost = self.cost_of(&response.usage);
        let within = response
            .usage
            .prompt_tokens()
            .is_some_and(|prompt| prompt <= self.input_bound)
            && response.usage.output_tokens <= self.max_output;
        if !within {
            return Checked::BoundExceeded(response, cost);
        }
        if let Some(schema) = &self.request.schema {
            let usage = Some(response.usage);
            let reject = |reason: &'static str| {
                Checked::Rejected(ProviderError::Malformed { reason, usage }, cost)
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
