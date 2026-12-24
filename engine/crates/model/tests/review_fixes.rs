//! Behaviour added after review: the charge for a reply from another model, a prompt above its bound, cache usage with
//! unconfirmed prices, a 429 with a cut body, a failed TLS handshake, a reused call id, a schema mismatch, a truncated
//! answer, the deadline, budget resume, and the dot-file rule. Everything runs against a loopback stub or in memory.

mod support;

use hypertrial_contracts::{Cost, RecordId};
use hypertrial_model::{
    AllowRule, Budget, CallError, ClaudeProvider, Gateway, InvalidRequest, LogEvent, MemorySink,
    PriceTable, Provider, ProviderError, RetryPolicy, SinkError, Sleeper, TransferSink,
    spend_so_far,
};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use support::{FAKE_KEY, Recorder, Reply, Stub, haiku_answer, key, request, secs};

const ONE_DOLLAR: u64 = 1_000_000;
/// The bytes the crate adds to a request's own length when it bounds the prompt.
const TOKEN_MARGIN: u64 = 8192;

/// What the gateway's budget has spent, in micro-dollars.
fn budget_spent(gateway: &Gateway) -> u64 {
    gateway.budget().spent().micro_dollars()
}

fn gateway_for(
    base_url: &str,
    retry: RetryPolicy,
    sleeper: Arc<Recorder>,
    sink: Arc<MemorySink>,
) -> (Gateway, Arc<Budget>) {
    let cap = Cost::from_micro_dollars(ONE_DOLLAR);
    let provider =
        ClaudeProvider::with_loopback_base_url_for_tests(key(), base_url).expect("loopback");
    let gateway = Gateway::new(
        Box::new(provider),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        cap,
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        sink as Arc<dyn TransferSink>,
        &[],
    )
    .expect("a new log")
    .with_retry(retry)
    .with_sleeper(sleeper as Arc<dyn Sleeper>);
    let budget = gateway.budget_handle();
    (gateway, budget)
}

/// The worst case the crate reserves for `request` on the builtin table.
fn worst_case(request: &hypertrial_model::Request, max_output: u32) -> u64 {
    let body = ClaudeProvider::new(key()).encode(request).expect("encodes");
    let table = PriceTable::builtin().expect("builtin prices");
    let price = table.price(request.model.as_str()).expect("priced");
    price
        .worst_case(body.len() as u64 + TOKEN_MARGIN, u64::from(max_output))
        .expect("in range")
        .micro_dollars()
}

fn expect_provider(
    result: Result<hypertrial_model::Completion, CallError>,
) -> (ProviderError, u32, Cost) {
    match result {
        Err(CallError::Provider {
            error,
            attempts,
            cost,
            ..
        }) => (error, attempts, cost),
        other => panic!("expected a provider error, got {other:?}"),
    }
}

fn one_attempt() -> RetryPolicy {
    RetryPolicy {
        max_attempts: 1,
        ..RetryPolicy::default()
    }
}

#[test]
fn a_reply_from_another_model_is_charged_the_worst_case_not_its_usage() {
    let body = r#"{"id":"m","type":"message","model":"claude-opus-5-5","content":[{"type":"text","text":"{\"answer\": true}"}],"stop_reason":"end_turn","usage":{"input_tokens":10,"output_tokens":5}}"#;
    let stub = Stub::start(vec![Reply::message_with(body, &[])]);
    let sink = Arc::new(MemorySink::new());
    let (gateway, budget) = gateway_for(
        &stub.base_url,
        one_attempt(),
        Arc::new(Recorder::default()),
        sink.clone(),
    );
    let req = request();
    let (error, _, cost) = expect_provider(gateway.call(&req));
    assert!(
        matches!(error, ProviderError::Malformed { usage: None, .. }),
        "{error:?}"
    );
    assert_eq!(
        cost.micro_dollars(),
        worst_case(&req, req.max_output_tokens)
    );
    assert_eq!(budget.spent(), cost);
}

#[test]
fn a_prompt_above_its_bound_exhausts_the_budget_and_is_charged_its_actual_cost() {
    let req = request();
    let body = ClaudeProvider::new(key()).encode(&req).expect("encodes");
    let too_long = body.len() as u64 + TOKEN_MARGIN + 1;
    let stub = Stub::start(vec![haiku_answer("{\"answer\": true}", too_long, 5)]);
    let (gateway, _) = gateway_for(
        &stub.base_url,
        one_attempt(),
        Arc::new(Recorder::default()),
        Arc::new(MemorySink::new()),
    );
    match gateway.call(&req) {
        Err(CallError::BoundExceeded {
            reserved, actual, ..
        }) => {
            assert!(
                reserved.micro_dollars() > 0,
                "the call reserved a worst case"
            );
            assert!(actual.micro_dollars() > 0, "the actual cost is recorded");
            assert_eq!(budget_spent(&gateway), actual.micro_dollars());
        }
        other => panic!("expected a bound violation, got {other:?}"),
    }
    assert!(budget_spent(&gateway) > 0);
}

#[test]
fn cache_usage_with_unconfirmed_prices_is_charged_the_worst_case() {
    let body = r#"{"id":"m","type":"message","model":"claude-haiku-5-5","content":[{"type":"text","text":"{\"answer\": true}"}],"stop_reason":"end_turn","usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":7}}"#;
    let stub = Stub::start(vec![Reply::message_with(body, &[])]);
    let (gateway, _) = gateway_for(
        &stub.base_url,
        one_attempt(),
        Arc::new(Recorder::default()),
        Arc::new(MemorySink::new()),
    );
    let req = request();
    let completion = gateway.call(&req).expect("the reply is within its bounds");
    assert_eq!(
        completion.cost.micro_dollars(),
        worst_case(&req, req.max_output_tokens)
    );
}

#[test]
fn a_429_with_a_cut_body_keeps_its_status_and_is_charged_the_worst_case() {
    // The server promises 500 bytes, sends a few, and closes. The status is 429, so the call is still rate-limited.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base_url = format!("http://{}", listener.local_addr().expect("address"));
    std::thread::spawn(move || {
        if let Ok((mut socket, _)) = listener.accept() {
            let mut buffer = [0u8; 8192];
            let _ = socket.read(&mut buffer);
            let _ = socket.write_all(
                b"HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: 500\r\nConnection: close\r\n\r\n{\"err",
            );
        }
    });
    let (gateway, budget) = gateway_for(
        &base_url,
        one_attempt(),
        Arc::new(Recorder::default()),
        Arc::new(MemorySink::new()),
    );
    let (error, attempts, cost) = expect_provider(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::RateLimited { .. }),
        "{error:?}"
    );
    assert_eq!(attempts, 1);
    assert_eq!(cost.micro_dollars(), budget.spent().micro_dollars());
    assert!(cost.micro_dollars() > 0);
}

#[test]
fn a_failed_tls_handshake_is_charged_the_worst_case() {
    // A plain HTTP stub answers a TLS client with bytes that are not a TLS handshake.
    let stub = Stub::start(vec![Reply::stream("")]);
    let https = stub.base_url.replace("http://", "https://");
    let (gateway, _) = gateway_for(
        &https,
        one_attempt(),
        Arc::new(Recorder::default()),
        Arc::new(MemorySink::new()),
    );
    let req = request();
    let (error, attempts, cost) = expect_provider(gateway.call(&req));
    assert!(
        matches!(error, ProviderError::Transport { .. }),
        "{error:?}"
    );
    assert_eq!(attempts, 1);
    assert_eq!(
        cost.micro_dollars(),
        worst_case(&req, req.max_output_tokens)
    );
}

#[test]
fn a_reused_call_id_is_refused_without_sending() {
    let stub = Stub::start(vec![haiku_answer("{\"answer\": true}", 10, 5)]);
    let (gateway, _) = gateway_for(
        &stub.base_url,
        one_attempt(),
        Arc::new(Recorder::default()),
        Arc::new(MemorySink::new()),
    );
    gateway.call(&request()).expect("the first call succeeds");
    let second = gateway.call(&request());
    assert!(
        matches!(second, Err(CallError::DuplicateCallId(_))),
        "{second:?}"
    );
    assert_eq!(stub.received().len(), 1, "the duplicate was not sent");
}

#[test]
fn a_reply_that_does_not_match_the_schema_is_malformed_and_billed() {
    let stub = Stub::start(vec![haiku_answer("{\"answer\": \"yes\"}", 10, 5)]);
    let (gateway, _) = gateway_for(
        &stub.base_url,
        one_attempt(),
        Arc::new(Recorder::default()),
        Arc::new(MemorySink::new()),
    );
    let (error, _, cost) = expect_provider(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { usage: Some(_), .. }),
        "{error:?}"
    );
    assert!(cost.micro_dollars() > 0);
}

#[test]
fn a_truncated_answer_is_a_typed_error_and_is_never_parsed() {
    let body = r#"{"id":"m","type":"message","model":"claude-haiku-5-5","content":[{"type":"text","text":"{\"answer\": tr"}],"stop_reason":"max_tokens","usage":{"input_tokens":10,"output_tokens":256}}"#;
    let stub = Stub::start(vec![Reply::message_with(body, &[])]);
    let (gateway, _) = gateway_for(
        &stub.base_url,
        one_attempt(),
        Arc::new(Recorder::default()),
        Arc::new(MemorySink::new()),
    );
    let (error, _, _) = expect_provider(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Truncated { .. }),
        "{error:?}"
    );
}

#[test]
fn an_output_limit_above_the_non_streaming_cap_is_refused_before_sending() {
    let mut req = request();
    req.max_output_tokens = hypertrial_model::MAX_OUTPUT_TOKENS + 1;
    assert!(matches!(req.validate(), Err(InvalidRequest { .. })));
    let stub = Stub::start(vec![]);
    let (gateway, _) = gateway_for(
        &stub.base_url,
        one_attempt(),
        Arc::new(Recorder::default()),
        Arc::new(MemorySink::new()),
    );
    assert!(matches!(
        gateway.call(&req),
        Err(CallError::InvalidRequest(_))
    ));
    assert!(stub.received().is_empty());
}

#[test]
fn the_deadline_stops_retries_that_would_pass_it() {
    // Each attempt counts as the provider's full time limit (300 seconds by default), so a 10-second deadline allows
    // no retry, even though the attempt limit would allow several.
    let stub = Stub::start(vec![Reply::json(529, "{}"), Reply::json(529, "{}")]);
    let sleeper = Arc::new(Recorder::default());
    let retry = RetryPolicy {
        deadline: secs(10),
        ..RetryPolicy::default()
    };
    let (gateway, _) = gateway_for(
        &stub.base_url,
        retry,
        sleeper.clone(),
        Arc::new(MemorySink::new()),
    );
    let (error, attempts, _) = expect_provider(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Overloaded { .. }),
        "{error:?}"
    );
    assert_eq!(attempts, 1);
    assert!(sleeper.sleeps().is_empty());
}

#[test]
fn a_budget_resumed_from_prior_spend_cannot_spend_past_its_cap() {
    let budget = Budget::resumed(
        Cost::from_micro_dollars(1000),
        Cost::from_micro_dollars(900),
    );
    assert_eq!(budget.spent().micro_dollars(), 900);
    assert_eq!(budget.remaining().micro_dollars(), 100);
}

#[test]
fn double_star_does_not_match_dot_files_unless_written_explicitly() {
    let all = AllowRule::with_globs(&["**"]).expect("glob");
    let path = |p: &str| hypertrial_model::Included::Path(p.to_owned());
    assert!(all.check(&[path("src/a.py")]).is_ok());
    assert!(all.check(&[path(".env")]).is_err());
    assert!(all.check(&[path("src/.secret")]).is_err());
    let explicit = AllowRule::with_globs(&[".github/**"]).expect("glob");
    assert!(explicit.check(&[path(".github/workflows/ci.yml")]).is_ok());
}

/// A sink that stores intents and refuses outcomes, to test a failed write after a billed reply.
#[derive(Default)]
struct RefusesOutcomes(std::sync::Mutex<Vec<LogEvent>>);

impl TransferSink for RefusesOutcomes {
    fn record(&self, event: &LogEvent) -> Result<(), SinkError> {
        match event {
            LogEvent::Intent(_) => {
                self.0.lock().expect("lock").push(event.clone());
                Ok(())
            }
            LogEvent::Outcome(_) => Err(SinkError::new("disk full")),
            LogEvent::CapOverride(_) => Ok(()),
        }
    }
}

/// A provider that panics inside the exchange, after the gateway has written the intent.
struct Panics;

impl Provider for Panics {
    fn name(&self) -> &str {
        "panics"
    }
    fn encode(&self, request: &hypertrial_model::Request) -> Result<Vec<u8>, ProviderError> {
        ClaudeProvider::new(key()).encode(request)
    }
    fn exchange(
        &self,
        _attempt: hypertrial_model::Attempt<'_>,
    ) -> Result<hypertrial_model::Response, Box<hypertrial_model::Failure>> {
        panic!("the provider panicked");
    }
}

/// A provider whose reply is a 200 with no parsed JSON, for a structured request.
struct NoJson;

impl Provider for NoJson {
    fn name(&self) -> &str {
        "no-json"
    }
    fn encode(&self, request: &hypertrial_model::Request) -> Result<Vec<u8>, ProviderError> {
        ClaudeProvider::new(key()).encode(request)
    }
    fn exchange(
        &self,
        _attempt: hypertrial_model::Attempt<'_>,
    ) -> Result<hypertrial_model::Response, Box<hypertrial_model::Failure>> {
        Ok(hypertrial_model::Response {
            text: "not json".to_owned(),
            json: None,
            stop_reason: hypertrial_model::StopReason::EndTurn,
            usage: hypertrial_model::Usage {
                input_tokens: 10,
                output_tokens: 5,
                ..Default::default()
            },
            provider_request_id: None,
            message_id: "m".to_owned(),
            model: "claude-haiku-5-5".to_owned(),
            response_digest: hypertrial_contracts::Digest::of_bytes(b"not json"),
            response_bytes: 8,
        })
    }
}

/// A 200 reply body for the haiku model, answering `{"answer": true}`.
fn haiku_answer_body() -> String {
    r#"{"id":"msg_01","type":"message","role":"assistant","model":"claude-haiku-5-5","content":[{"type":"text","text":"{\"answer\": true}"}],"stop_reason":"end_turn","stop_sequence":null,"usage":{"input_tokens":10,"output_tokens":5,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}"#.to_owned()
}

fn gateway_with(
    provider: Box<dyn Provider>,
    sink: Arc<dyn TransferSink>,
    prior: &[LogEvent],
) -> Gateway {
    Gateway::new(
        provider,
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(ONE_DOLLAR),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        sink,
        prior,
    )
    .expect("a new log")
    .with_retry(one_attempt())
    .with_sleeper(Arc::new(Recorder::default()))
}

#[test]
fn every_status_is_charged_the_worst_case_until_zero_charge_statuses_are_confirmed() {
    // 400 is on the zero-charge list. 408, 418, 500, 502 and 504 are charged the worst case, as is any other status.
    let req = request();
    let worst = worst_case(&req, req.max_output_tokens);
    for (status, _) in [
        (400, true),
        (408, false),
        (418, false),
        (500, false),
        (502, false),
        (504, false),
        (503, true),
    ] {
        let stub = Stub::start(vec![Reply::json(status, r#"{"error":{"message":"x"}}"#)]);
        let (gateway, _) = gateway_for(
            &stub.base_url,
            one_attempt(),
            Arc::new(Recorder::default()),
            Arc::new(MemorySink::new()),
        );
        let (_, _, cost) = expect_provider(gateway.call(&request()));
        let expected = worst;
        assert_eq!(cost.micro_dollars(), expected, "status {status}");
    }
}

#[test]
fn a_structured_request_with_no_json_reply_is_malformed_and_charged_its_usage() {
    let sink = Arc::new(MemorySink::new());
    let gateway = gateway_with(Box::new(NoJson), sink.clone(), &[]);
    let (error, _, cost) = expect_provider(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { usage: Some(_), .. }),
        "{error:?}"
    );
    assert!(cost.micro_dollars() > 0);
}

#[test]
fn a_request_id_holding_the_key_is_recorded_as_invalid_and_the_key_stays_out_of_the_log() {
    let stub = Stub::start(vec![Reply::message_with(
        &haiku_answer_body(),
        &[("request-id", FAKE_KEY)],
    )]);
    let sink = Arc::new(MemorySink::new());
    let gateway = gateway_with(
        Box::new(
            ClaudeProvider::with_loopback_base_url_for_tests(key(), &stub.base_url)
                .expect("loopback"),
        ),
        sink.clone(),
        &[],
    );
    gateway
        .call(&request())
        .expect("the reply is a valid answer");
    let entries = sink.entries();
    assert_eq!(entries[0].provider_request_id.as_deref(), Some("invalid"));
    let logged = serde_json::to_string(&sink.events()).expect("json");
    assert!(!logged.contains(FAKE_KEY));
}

#[test]
fn an_error_body_echoing_the_key_is_scrubbed_in_the_error_and_the_log() {
    let stub = Stub::start(vec![Reply::json(
        500,
        &format!(r#"{{"error":{{"message":"bad key {FAKE_KEY}"}}}}"#),
    )]);
    let sink = Arc::new(MemorySink::new());
    let gateway = gateway_with(
        Box::new(
            ClaudeProvider::with_loopback_base_url_for_tests(key(), &stub.base_url)
                .expect("loopback"),
        ),
        sink.clone(),
        &[],
    );
    let error = gateway.call(&request()).expect_err("500 fails");
    assert!(!error.to_string().contains(FAKE_KEY));
    assert!(
        !serde_json::to_string(&sink.events())
            .expect("json")
            .contains(FAKE_KEY)
    );
}

#[test]
fn a_failed_outcome_write_after_a_billed_reply_returns_the_cost_and_stops_later_calls() {
    let stub = Stub::start(vec![haiku_answer("{\"answer\": true}", 10, 5)]);
    let sink = Arc::new(RefusesOutcomes::default());
    let gateway = gateway_with(
        Box::new(
            ClaudeProvider::with_loopback_base_url_for_tests(key(), &stub.base_url)
                .expect("loopback"),
        ),
        sink.clone(),
        &[],
    );
    let req = request();
    match gateway.call(&req) {
        Err(CallError::Log { cost, .. }) => assert!(cost.micro_dollars() > 0),
        other => panic!("expected a log failure carrying the cost, got {other:?}"),
    }
    // The intent is in the log, so the ledger charges the reserved worst case, which is at least what was billed.
    let events = sink.0.lock().expect("lock").clone();
    assert_eq!(
        spend_so_far(&events).expect("ledger").micro_dollars(),
        worst_case(&req, req.max_output_tokens)
    );
    let mut next = request();
    next.call_id = RecordId::new("call-2").expect("id");
    assert!(
        matches!(gateway.call(&next), Err(CallError::Log { .. })),
        "the gateway refuses after a failed write"
    );
}

#[test]
fn a_panic_inside_the_provider_keeps_the_worst_case_charged_and_leaves_the_intent_in_the_log() {
    let sink = Arc::new(MemorySink::new());
    let gateway = gateway_with(Box::new(Panics), sink.clone(), &[]);
    let req = request();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| gateway.call(&req)));
    assert!(result.is_err(), "the panic propagates");
    // The reservation is dropped unsettled, so it is charged in full, not released as free.
    assert_eq!(
        gateway.budget().spent().micro_dollars(),
        worst_case(&req, req.max_output_tokens)
    );
    assert!(matches!(sink.events()[0], LogEvent::Intent(_)));
    assert_eq!(
        sink.events().len(),
        1,
        "no outcome was written for the panicked attempt"
    );
}

#[test]
fn a_restarted_gateway_starts_from_the_logged_spend_and_refuses_used_call_ids() {
    let stub = Stub::start(vec![
        haiku_answer("{\"answer\": true}", 10, 5),
        haiku_answer("{\"answer\": true}", 10, 5),
    ]);
    let sink = Arc::new(MemorySink::new());
    let first = gateway_with(
        Box::new(
            ClaudeProvider::with_loopback_base_url_for_tests(key(), &stub.base_url)
                .expect("loopback"),
        ),
        sink.clone(),
        &[],
    );
    first.call(&request()).expect("first call");
    let logged = sink.events();
    let spent = first.budget().spent();

    let restarted = gateway_with(
        Box::new(
            ClaudeProvider::with_loopback_base_url_for_tests(key(), &stub.base_url)
                .expect("loopback"),
        ),
        Arc::new(MemorySink::new()),
        &logged,
    );
    assert_eq!(
        restarted.budget().spent(),
        spent,
        "the restart starts from the logged spend"
    );
    assert!(matches!(
        restarted.call(&request()),
        Err(CallError::DuplicateCallId(_))
    ));
}

#[test]
fn spend_so_far_over_a_gateway_written_log_matches_the_budget() {
    let stub = Stub::start(vec![
        haiku_answer("{\"answer\": true}", 10, 5),
        Reply::json(400, "{}"),
    ]);
    let sink = Arc::new(MemorySink::new());
    let gateway = gateway_with(
        Box::new(
            ClaudeProvider::with_loopback_base_url_for_tests(key(), &stub.base_url)
                .expect("loopback"),
        ),
        sink.clone(),
        &[],
    );
    gateway.call(&request()).expect("answer");
    let mut second = request();
    second.call_id = RecordId::new("call-2").expect("id");
    let _ = gateway.call(&second);
    let mut third = request();
    third.call_id = RecordId::new("call-3").expect("id");
    let _ = gateway.call(&third);
    assert_eq!(
        spend_so_far(&sink.events()).expect("ledger"),
        gateway.budget().spent()
    );
}

#[test]
fn a_dated_echo_is_accepted_only_when_the_price_table_lists_it() {
    let table_text =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/data/prices.json"))
            .expect("prices");
    let listed = table_text.replace(
        "\"claude-haiku-5-5\": {",
        "\"claude-haiku-5-5\": { \"accepted_model_ids\": [\"claude-haiku-5-5-20260101\"],",
    );
    let body = haiku_answer_body().replace(
        "\"model\":\"claude-haiku-5-5\"",
        "\"model\":\"claude-haiku-5-5-20260101\"",
    );
    for (text, expect_ok) in [(listed, true), (table_text, false)] {
        let stub = Stub::start(vec![Reply::message_with(&body, &[])]);
        let gateway = Gateway::new(
            Box::new(
                ClaudeProvider::with_loopback_base_url_for_tests(key(), &stub.base_url)
                    .expect("loopback"),
            ),
            Arc::new(PriceTable::from_json(&text).expect("table")),
            Cost::from_micro_dollars(ONE_DOLLAR),
            AllowRule::with_globs(&["src/**"]).expect("glob"),
            Arc::new(MemorySink::new()),
            &[],
        )
        .expect("a new log")
        .with_retry(one_attempt())
        .with_sleeper(Arc::new(Recorder::default()));
        assert_eq!(gateway.call(&request()).is_ok(), expect_ok);
    }
}

#[test]
fn debug_output_of_a_request_shows_lengths_and_digests_not_text() {
    let mut req = request();
    req.system = "SECRET-SYSTEM-TEXT".to_owned();
    let shown = format!("{req:?}");
    assert!(!shown.contains("SECRET-SYSTEM-TEXT"));
    assert!(!shown.contains("Is 2 < 3"));
    assert!(shown.contains("system_bytes"));
}

#[test]
fn a_zero_rate_or_an_overflowing_price_is_refused_or_reported() {
    let zero = PriceTable::from_json(
        r#"{"unit":"micro_usd_per_million_tokens","effective_date":"d","source":"s","models":{"m":{"provider":"anthropic","standard":{"input":0,"output":1,"cache_write":1,"cache_read":1}}}}"#,
    );
    assert!(zero.is_err());
    let huge = PriceTable::from_json(r#"{"unit":"micro_usd_per_million_tokens","effective_date":"d","source":"s","models":{"m":{"provider":"anthropic","standard":{"input":18446744073709551615,"output":18446744073709551615,"cache_write":1,"cache_read":1}}}}"#)
        .expect("parses");
    let price = huge.price("m").expect("priced");
    let usage = hypertrial_model::Usage {
        input_tokens: u64::MAX,
        output_tokens: u64::MAX,
        ..Default::default()
    };
    assert!(price.cost(&usage).is_err());
}
