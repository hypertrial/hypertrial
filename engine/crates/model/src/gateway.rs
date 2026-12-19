//! The gateway: the only way to call a provider. It checks the allow rule, prices the call, reserves the worst case
//! from the budget, makes attempts under the retry policy, settles the budget, and writes the transfer log.

use crate::allow::AllowRule;
use crate::budget::{Budget, BudgetError, Reservation};
use crate::pricing::{Price, PriceError, PriceTable};
use crate::provider::{Attempt, Billing, Provider, ProviderError, Retry};
use crate::request::{Included, InvalidRequest, Request};
use crate::response::{Response, Usage};
use crate::transfer::{Outcome, RefusalReason, SinkError, TransferEntry, TransferSink};
use hypertrial_contracts::{Cost, Digest, RecordId, Text};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

/// Input tokens budgeted beyond the request's bytes, for the template tokens the API adds around a request.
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
    /// The first backoff. Each later backoff doubles, up to `max_backoff`.
    pub base_backoff: Duration,
    /// The longest backoff.
    pub max_backoff: Duration,
    /// The longest provider `retry-after` the gateway will wait. A longer one ends the call with the error.
    pub max_retry_after: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 4,
            base_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(30),
            max_retry_after: Duration::from_secs(60),
        }
    }
}

impl RetryPolicy {
    fn backoff(&self, failed_attempts: u32) -> Duration {
        let exponent = failed_attempts.saturating_sub(1).min(16);
        self.base_backoff
            .saturating_mul(1 << exponent)
            .min(self.max_backoff)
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

/// A call did not complete. Nothing that was not sent is charged, and every attempt that was sent is in the log.
#[derive(Debug, Clone, PartialEq)]
pub enum CallError {
    /// The request cannot be sent as written. Nothing was sent.
    InvalidRequest(InvalidRequest),
    /// A declared inclusion is not allowed by the caller's rule. Nothing was sent.
    NotAllowed(Included),
    /// The model has no price. Nothing was sent.
    UnknownModel(String),
    /// The worst-case cost exceeds what remains. Nothing was sent.
    OverBudget(BudgetError),
    /// A price could not be computed.
    Pricing(PriceError),
    /// The provider failed, after `attempts` attempts with the given `waits` before its retries.
    Provider {
        /// The error of the last attempt.
        error: ProviderError,
        /// Attempts made, including the first. `0` when the request could not be encoded.
        attempts: u32,
        /// The wait before each retry, in order.
        waits: Vec<Duration>,
    },
    /// The transfer log could not record an entry. The entry was not kept, and a reply that arrived is discarded.
    Log(SinkError),
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest(error) => write!(f, "{error}"),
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
            Self::Log(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for CallError {}

/// Calls one provider under a shared budget, an allow rule, a retry policy and a transfer log.
pub struct Gateway {
    provider: Box<dyn Provider>,
    prices: Arc<PriceTable>,
    budget: Arc<Budget>,
    allow: AllowRule,
    sink: Arc<dyn TransferSink>,
    retry: RetryPolicy,
    sleeper: Arc<dyn Sleeper>,
}

impl Gateway {
    /// A gateway for `provider`, with the default retry policy and a thread sleeper.
    pub fn new(
        provider: Box<dyn Provider>,
        prices: Arc<PriceTable>,
        budget: Arc<Budget>,
        allow: AllowRule,
        sink: Arc<dyn TransferSink>,
    ) -> Self {
        Self {
            provider,
            prices,
            budget,
            allow,
            sink,
            retry: RetryPolicy::default(),
            sleeper: Arc::new(ThreadSleeper),
        }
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

    /// Sends `request`, or refuses it. Each attempt that is sent, and each call refused before sending, writes one
    /// transfer entry. The budget is reserved before the first attempt and settled after the last.
    pub fn call(&self, request: &Request) -> Result<Completion, CallError> {
        request.validate().map_err(CallError::InvalidRequest)?;
        let body = self
            .provider
            .encode(request)
            .map_err(|error| CallError::Provider {
                error,
                attempts: 0,
                waits: Vec::new(),
            })?;
        let base = Base::new(request, self.provider.name(), &body);

        if let Err(refused) = self.allow.check(&request.inclusions) {
            self.log(base.entry(
                0,
                Duration::ZERO,
                Outcome::Refused(RefusalReason::NotAllowed),
            ))?;
            return Err(CallError::NotAllowed(refused));
        }
        let price = match self.prices.price(request.model.as_str()) {
            Ok(price) => price,
            Err(_) => {
                self.log(base.entry(
                    0,
                    Duration::ZERO,
                    Outcome::Refused(RefusalReason::UnknownModel),
                ))?;
                return Err(CallError::UnknownModel(request.model.to_string()));
            }
        };
        let input_bound = base.request_bytes.saturating_add(TOKEN_MARGIN);
        let max_output = u64::from(request.max_output_tokens);
        let worst = price
            .worst_case(input_bound, max_output)
            .map_err(CallError::Pricing)?
            .micro_dollars();
        let reservation = match self.budget.reserve(worst) {
            Ok(reservation) => reservation,
            Err(error) => {
                self.log(base.entry(0, Duration::ZERO, Outcome::BudgetStopped))?;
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
        };
        self.attempts(&call, reservation)
    }

    fn attempts(
        &self,
        call: &Call<'_>,
        reservation: Reservation<'_>,
    ) -> Result<Completion, CallError> {
        let mut waits = Vec::new();
        let mut wait_before = Duration::ZERO;
        let mut charged: u64 = 0;
        let mut number: u32 = 0;
        loop {
            number = number.saturating_add(1);
            let attempt = Attempt::new(call.request, call.body, number);
            let outcome = match self.provider.exchange(attempt) {
                Ok(response) => match call.check(&response) {
                    Ok(cost) => Ok((response, cost)),
                    Err(failure) => Err(failure),
                },
                Err(error) => {
                    let cost = call.charge(&error);
                    Err((error, cost))
                }
            };
            match outcome {
                Ok((response, cost)) => {
                    charged = charged.saturating_add(cost);
                    reservation.settle(charged);
                    let mut entry = call.base.entry(number, wait_before, Outcome::Succeeded);
                    entry.cost = Cost::from_micro_dollars(cost);
                    entry.usage = Some(response.usage);
                    entry.response_digest = Some(response.response_digest);
                    entry.provider_request_id = response.provider_request_id.clone();
                    self.log(entry)?;
                    return Ok(Completion {
                        call_id: call.base.call_id.clone(),
                        provider: call.base.provider.clone(),
                        model: call.base.model.clone(),
                        prompt_version: call.base.prompt_version.clone(),
                        response,
                        cost: Cost::from_micro_dollars(charged),
                        attempts: number,
                        waits,
                    });
                }
                Err((error, cost)) => {
                    charged = charged.saturating_add(cost);
                    let mut entry =
                        call.base
                            .entry(number, wait_before, Outcome::Failed(error.class()));
                    entry.cost = Cost::from_micro_dollars(cost);
                    entry.usage = error.usage();
                    if let Some(wait) = self.retry_wait(error.retry(), number) {
                        if let Err(log_error) = self.log(entry) {
                            reservation.settle(charged);
                            return Err(log_error);
                        }
                        self.sleeper.sleep(wait);
                        waits.push(wait);
                        wait_before = wait;
                        continue;
                    }
                    reservation.settle(charged);
                    self.log(entry)?;
                    return Err(CallError::Provider {
                        error,
                        attempts: number,
                        waits,
                    });
                }
            }
        }
    }

    /// The wait before the next attempt, or `None` when the call must end: the attempts are used up, the error is not
    /// retried, or the provider asked for a wait longer than the policy allows.
    fn retry_wait(&self, retry: Retry, attempts_made: u32) -> Option<Duration> {
        if attempts_made >= self.retry.max_attempts.max(1) {
            return None;
        }
        match retry {
            Retry::Never => None,
            Retry::Backoff => Some(self.retry.backoff(attempts_made)),
            Retry::After(after) => (after <= self.retry.max_retry_after).then_some(after),
        }
    }

    fn log(&self, entry: TransferEntry) -> Result<(), CallError> {
        self.sink.record(&entry).map_err(CallError::Log)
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

/// What every entry of one call shares.
struct Base {
    call_id: RecordId,
    recorded_at: String,
    provider: String,
    model: Text,
    prompt_version: Text,
    request_digest: Digest,
    request_bytes: u64,
    inclusions: Vec<Included>,
}

impl Base {
    fn new(request: &Request, provider: &str, body: &[u8]) -> Self {
        Self {
            call_id: request.call_id.clone(),
            recorded_at: request.recorded_at.clone(),
            provider: provider.to_owned(),
            model: request.model.clone(),
            prompt_version: request.prompt_version.clone(),
            request_digest: Digest::of_bytes(body),
            request_bytes: u64::try_from(body.len()).unwrap_or(u64::MAX),
            inclusions: request.inclusions.clone(),
        }
    }

    fn entry(&self, attempt: u32, wait: Duration, outcome: Outcome) -> TransferEntry {
        TransferEntry {
            call_id: self.call_id.clone(),
            attempt,
            wait_before_ms: u64::try_from(wait.as_millis()).unwrap_or(u64::MAX),
            recorded_at: self.recorded_at.clone(),
            provider: self.provider.clone(),
            model: self.model.clone(),
            prompt_version: self.prompt_version.clone(),
            request_digest: self.request_digest,
            request_bytes: self.request_bytes,
            inclusions: self.inclusions.clone(),
            provider_request_id: None,
            response_digest: None,
            usage: None,
            cost: Cost::from_micro_dollars(0),
            outcome,
        }
    }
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
}

impl Call<'_> {
    /// The cost of one usage report. A price that cannot be computed is charged the worst case.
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

    /// Accepts a reply only from the requested model and within the tokens the request was budgeted for. A reply that
    /// fails either check is charged for the usage it reported, since the provider billed it.
    fn check(&self, response: &Response) -> Result<u64, (ProviderError, u64)> {
        let cost = self.cost_of(&response.usage);
        let reject = |reason: &'static str| {
            (
                ProviderError::Malformed {
                    reason,
                    usage: Some(response.usage),
                },
                cost,
            )
        };
        if response.model != self.request.model.as_str() {
            return Err(reject("the reply names a different model"));
        }
        let within = response
            .usage
            .prompt_tokens()
            .is_some_and(|prompt| prompt <= self.input_bound)
            && response.usage.output_tokens <= self.max_output;
        if !within {
            return Err(reject(
                "the reply reports more tokens than the request allowed",
            ));
        }
        Ok(cost)
    }
}
