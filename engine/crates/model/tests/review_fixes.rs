//! Behaviour added after review: the charge for a reply from another model, a prompt above its bound, cache usage with
//! unconfirmed prices, a 429 with a cut body, a failed TLS handshake, a reused call id, a schema mismatch, a truncated
//! answer, the deadline, budget resume, and the dot-file rule. Everything runs against a loopback stub or in memory.

mod support;

use hypertrial_contracts::Cost;
use hypertrial_model::{
    AllowRule, Budget, CallError, ClaudeProvider, Gateway, InvalidRequest, MemorySink, PriceTable,
    Provider, ProviderError, RetryPolicy, Sleeper, TransferSink,
};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use support::{Recorder, Reply, Stub, haiku_answer, key, request, secs};

const ONE_DOLLAR: u64 = 1_000_000;
/// The bytes the crate adds to a request's own length when it bounds the prompt.
const TOKEN_MARGIN: u64 = 8192;

fn gateway_for(
    base_url: &str,
    retry: RetryPolicy,
    sleeper: Arc<Recorder>,
    sink: Arc<MemorySink>,
) -> (Gateway, Arc<Budget>) {
    let budget = Arc::new(Budget::new(Cost::from_micro_dollars(ONE_DOLLAR)));
    let provider =
        ClaudeProvider::with_loopback_base_url_for_tests(key(), base_url).expect("loopback");
    let gateway = Gateway::new(
        Box::new(provider),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        budget.clone(),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        sink as Arc<dyn TransferSink>,
    )
    .with_retry(retry)
    .with_sleeper(sleeper as Arc<dyn Sleeper>);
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
    let stub = Stub::start(vec![Reply::json(200, body)]);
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
fn a_prompt_above_its_bound_is_charged_what_the_provider_reported() {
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
    let (error, _, cost) = expect_provider(gateway.call(&req));
    assert!(
        matches!(error, ProviderError::Malformed { usage: Some(_), .. }),
        "{error:?}"
    );
    assert!(cost.micro_dollars() > 0);
}

#[test]
fn cache_usage_with_unconfirmed_prices_is_charged_the_worst_case() {
    let body = r#"{"id":"m","type":"message","model":"claude-haiku-5-5","content":[{"type":"text","text":"{\"answer\": true}"}],"stop_reason":"end_turn","usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":7}}"#;
    let stub = Stub::start(vec![Reply::json(200, body)]);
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
fn a_429_with_a_cut_body_keeps_its_status_and_is_not_billed() {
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
    assert_eq!(cost.micro_dollars(), 0);
    assert_eq!(budget.spent().micro_dollars(), 0);
}

#[test]
fn a_failed_tls_handshake_is_charged_the_worst_case() {
    // A plain HTTP stub answers a TLS client with bytes that are not a TLS handshake.
    let stub = Stub::start(vec![Reply::json(200, "{}")]);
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
    let stub = Stub::start(vec![Reply::json(200, body)]);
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
