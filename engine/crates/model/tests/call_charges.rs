//! The charge a call reports is the total across all its attempts. For each way a call can end, after 0, 1 and 2 billed
//! retries, the charge in the error or the completion equals the amount the budget spent for the call, and equals the
//! ledger the transfer log records. Every test is offline: the provider is a scripted fake.

use hypertrial_contracts::{Cost, RecordId, Text};
use hypertrial_model::fake::{FakeProvider, Step};
use hypertrial_model::{
    AllowRule, Attempt, CallError, Completion, Failure, Gateway, LogEvent, MemorySink, Message,
    Outcome, Part, PriceTable, Provider, ProviderError, Request, Response, Role, Sleeper,
    TransferSink, Usage, spend_so_far,
};
use std::sync::Arc;
use std::time::Duration;

const CAP_MICRO_DOLLARS: u64 = 1_000_000_000;
/// An input count far above any reservation the test requests make.
const HUGE_INPUT: u64 = 1_000_000;

/// Lets a test keep a handle on the fake that the gateway owns.
struct Shared(Arc<FakeProvider>);

impl Provider for Shared {
    fn name(&self) -> &str {
        self.0.name()
    }

    fn encode(&self, request: &Request) -> Result<Vec<u8>, ProviderError> {
        self.0.encode(request)
    }

    fn exchange(&self, attempt: Attempt<'_>) -> Result<Response, Box<Failure>> {
        self.0.exchange(attempt)
    }
}

/// Skips the wait between attempts.
struct NoWait;

impl Sleeper for NoWait {
    fn sleep(&self, _duration: Duration) {}
}

/// Passes events to the memory sink, except the ones `fail` names: those fail the write, as a full disk would.
struct Faulty {
    inner: Arc<MemorySink>,
    fail: Box<dyn Fn(&LogEvent) -> bool + Send + Sync>,
}

impl TransferSink for Faulty {
    fn record(&self, event: &LogEvent) -> Result<(), hypertrial_model::SinkError> {
        if (self.fail)(event) {
            return Err(hypertrial_model::SinkError::new("the write was refused"));
        }
        self.inner.record(event)
    }
}

/// How a call ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Terminal {
    /// A valid answer.
    Success,
    /// An answer whose usage exceeds the reservation bound, so the call stops with its answer.
    BoundWithAnswer,
    /// A failed reply whose usage exceeds the reservation bound, so the call stops without an answer.
    BoundWithoutAnswer,
    /// A failure that is not retried.
    Exhausted,
    /// The outcome of the successful attempt cannot be written.
    LogOnOutcome,
    /// The intent of the attempt after the billed retries cannot be written, so nothing more is sent.
    LogOnIntent,
}

fn request() -> Request {
    Request {
        call_id: RecordId::new("call-1").expect("id"),
        model: Text::new("claude-haiku-5-5").expect("model"),
        prompt_version: Text::new("charges-v1").expect("prompt version"),
        system: "system".to_owned(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("hello".to_owned())],
        }],
        schema: None,
        max_output_tokens: 16,
        recorded_at: "2026-12-19T00:00:00Z".to_owned(),
    }
}

fn small() -> Usage {
    Usage {
        input_tokens: 1,
        output_tokens: 1,
        ..Usage::default()
    }
}

fn huge() -> Usage {
    Usage {
        input_tokens: HUGE_INPUT,
        output_tokens: 1,
        ..Usage::default()
    }
}

struct Run {
    result: Result<Completion, CallError>,
    spent: Cost,
    events: Vec<LogEvent>,
}

/// Runs one call that is retried `billed` times after a billed failure, and then ends as `terminal`.
fn run(terminal: Terminal, billed: u32) -> Run {
    let fake = Arc::new(FakeProvider::new("fake"));
    for _ in 0..billed {
        // An overload is charged its worst case, because the price table does not confirm that it costs nothing.
        fake.push(Step::Fail(ProviderError::Overloaded {
            message: "busy".to_owned(),
        }));
    }
    let last = billed + 1;
    let fault: Box<dyn Fn(&LogEvent) -> bool + Send + Sync> = match terminal {
        Terminal::LogOnOutcome => Box::new(move |event| {
            matches!(event, LogEvent::Outcome(entry)
                if entry.attempt == last && entry.outcome == Outcome::Succeeded)
        }),
        Terminal::LogOnIntent => Box::new(
            move |event| matches!(event, LogEvent::Intent(intent) if intent.attempt == last),
        ),
        _ => Box::new(|_| false),
    };
    match terminal {
        Terminal::Success | Terminal::LogOnOutcome => fake.push(Step::Answer {
            text: "ok".to_owned(),
            usage: small(),
        }),
        Terminal::BoundWithAnswer => fake.push(Step::Answer {
            text: "ok".to_owned(),
            usage: huge(),
        }),
        Terminal::BoundWithoutAnswer => fake.push(Step::Fail(ProviderError::Malformed {
            reason: "the reply cannot be used",
            usage: Some(huge()),
            model: None,
        })),
        Terminal::Exhausted => fake.push(Step::Fail(ProviderError::Api {
            status: 500,
            message: "the provider failed".to_owned(),
        })),
        Terminal::LogOnIntent => {}
    }
    let memory = Arc::new(MemorySink::new());
    let sink: Arc<dyn TransferSink> = Arc::new(Faulty {
        inner: Arc::clone(&memory),
        fail: fault,
    });
    let gateway = Gateway::new(
        Box::new(Shared(Arc::clone(&fake))),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(CAP_MICRO_DOLLARS),
        AllowRule::default(),
        sink,
        &[],
    )
    .expect("a new log")
    .with_sleeper(Arc::new(NoWait));
    let result = gateway.call(&request());
    Run {
        result,
        spent: gateway.budget().spent(),
        events: memory.events(),
    }
}

/// The charge the error or the completion reports.
fn reported(result: &Result<Completion, CallError>) -> Cost {
    match result {
        Ok(completion) => completion.cost,
        Err(CallError::Provider { cost, .. } | CallError::Log { cost, .. }) => *cost,
        Err(CallError::BoundExceeded { actual, .. }) => *actual,
        // A refusal before any send carries no charge.
        Err(_) => Cost::from_micro_dollars(0),
    }
}

/// The sum of the outcome entries in the log.
fn outcome_sum(events: &[LogEvent]) -> Cost {
    let total: u64 = events
        .iter()
        .filter_map(|event| match event {
            LogEvent::Outcome(entry) => Some(entry.cost.micro_dollars()),
            LogEvent::Intent(_) | LogEvent::CapOverride(_) => None,
        })
        .sum();
    Cost::from_micro_dollars(total)
}

fn expected_variant(terminal: Terminal, result: &Result<Completion, CallError>) -> bool {
    matches!(
        (terminal, result),
        (Terminal::Success, Ok(_))
            | (
                Terminal::BoundWithAnswer,
                Err(CallError::BoundExceeded {
                    completion: Some(_),
                    ..
                })
            )
            | (
                Terminal::BoundWithoutAnswer,
                Err(CallError::BoundExceeded {
                    completion: None,
                    ..
                })
            )
            | (Terminal::Exhausted, Err(CallError::Provider { .. }))
            | (
                Terminal::LogOnOutcome | Terminal::LogOnIntent,
                Err(CallError::Log { .. })
            )
    )
}

#[test]
fn every_terminal_reports_the_total_charged_after_zero_one_and_two_billed_retries() {
    let terminals = [
        Terminal::Success,
        Terminal::BoundWithAnswer,
        Terminal::BoundWithoutAnswer,
        Terminal::Exhausted,
        Terminal::LogOnOutcome,
        Terminal::LogOnIntent,
    ];
    for terminal in terminals {
        for billed in 0..=2 {
            let run = run(terminal, billed);
            let label = format!("{terminal:?} after {billed} billed retries");
            assert!(
                expected_variant(terminal, &run.result),
                "{label}: {:?}",
                run.result
            );
            let charge = reported(&run.result);
            assert_eq!(charge, run.spent, "{label}: the budget spent for the call");
            let ledger = spend_so_far(&run.events).expect("the log reads as a ledger");
            assert_eq!(charge, ledger, "{label}: the ledger of the log");
            if terminal != Terminal::LogOnOutcome {
                // The one write that failed is the outcome, so the outcome entries are the complete record of the
                // attempts that were billed. Otherwise the final attempt's outcome is the one missing.
                assert_eq!(
                    charge,
                    outcome_sum(&run.events),
                    "{label}: the outcome entries"
                );
            }
            if billed > 0 {
                assert!(
                    charge.micro_dollars() > 0,
                    "{label}: billed attempts are charged"
                );
            }
        }
    }
}

#[test]
fn a_call_refused_before_any_send_reports_nothing_charged() {
    // Over the budget: nothing is reserved, so nothing is sent or charged.
    let fake = Arc::new(FakeProvider::new("fake"));
    let memory = Arc::new(MemorySink::new());
    let gateway = Gateway::new(
        Box::new(Shared(Arc::clone(&fake))),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(1),
        AllowRule::default(),
        memory.clone(),
        &[],
    )
    .expect("a new log");
    let result = gateway.call(&request());
    assert!(
        matches!(result, Err(CallError::OverBudget(_))),
        "{result:?}"
    );
    assert_eq!(reported(&result), gateway.budget().spent());
    assert_eq!(gateway.budget().spent(), Cost::from_micro_dollars(0));
    assert_eq!(fake.attempts(), 0);

    // An invalid request, refused before encoding.
    let mut invalid = request();
    invalid.max_output_tokens = 0;
    let gateway = Gateway::new(
        Box::new(Shared(Arc::clone(&fake))),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(CAP_MICRO_DOLLARS),
        AllowRule::default(),
        Arc::new(MemorySink::new()),
        &[],
    )
    .expect("a new log");
    let result = gateway.call(&invalid);
    assert!(
        matches!(result, Err(CallError::InvalidRequest(_))),
        "{result:?}"
    );
    assert_eq!(reported(&result), gateway.budget().spent());
    assert_eq!(fake.attempts(), 0);
}
