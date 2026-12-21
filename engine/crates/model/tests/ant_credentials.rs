//! The `ant` sign-in through the Claude provider, against a local stub server. `ant` is a stand-in shell script at an
//! absolute path, never the real program, and no test reaches the Keychain or the network. These tests cover the
//! Bearer header, the absence of `x-api-key` for the sign-in, a fresh token for each attempt, a failed sign-in that sends
//! nothing and is logged without the token, and the scrubbing of the token from replies, errors and request ids.

mod support;

use hypertrial_contracts::Cost;
use hypertrial_model::{
    AllowRule, AntProfile, CallError, ClaudeProvider, Credential, FailureClass, Gateway, LogEvent,
    MemorySink, Outcome, PriceTable, Provider, ProviderError,
};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use support::{Recorder, Reply, Stub, haiku_answer, key, request};

const TOKEN: &str = "FAKE-ANT-ACCESS-TOKEN-0123456789";

/// Writes an executable `#!/bin/sh` stand-in for `ant` at an absolute path, and returns the path. Each test uses its own
/// name, so the files do not clash.
fn stand_in(name: &str, body: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hypertrial-model-ant-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("create the test directory");
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write the stand-in");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("make it executable");
    path
}

/// A stand-in that prints `TOKEN` and exits 0.
fn printing_token(name: &str) -> PathBuf {
    stand_in(name, &format!("printf '{TOKEN}\\n'"))
}

/// A gateway over `provider`, with a generous budget, the allow rule the test request needs, a recording sleeper, and
/// the sink the transfer log is written to.
fn gateway(provider: ClaudeProvider) -> (Gateway, Arc<Recorder>, Arc<MemorySink>) {
    let sleeper = Arc::new(Recorder::default());
    let sink = Arc::new(MemorySink::new());
    let gateway = Gateway::new(
        Box::new(provider),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(1_000_000),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        sink.clone(),
        &[],
    )
    .expect("a new log")
    .with_sleeper(sleeper.clone());
    (gateway, sleeper, sink)
}

/// Every logged event, formatted, so a test can search each logged line for the token.
fn logged_text(sink: &MemorySink) -> String {
    sink.events()
        .iter()
        .map(|event| format!("{event:?}\n"))
        .collect()
}

/// A provider that signs with the `ant` stand-in at `program`, against the stub at `stub`.
fn ant_provider(stub: &Stub, program: &Path) -> ClaudeProvider {
    let profile = AntProfile::at(program.to_path_buf(), None).expect("an absolute program path");
    ClaudeProvider::with_loopback_credential_for_tests(Credential::Ant(profile), &stub.base_url)
        .expect("a loopback base URL")
}

/// A 200 reply whose answer is `{"answer": true}`, with `request_id` as its `request-id` header.
fn answer_with_request_id(request_id: &str) -> Reply {
    let body = r#"{"id":"msg_1","type":"message","model":"claude-haiku-5-5","content":[{"type":"text","text":"{\"answer\": true}"}],"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":1}}"#;
    Reply::status_with(200, body, &[("request-id", request_id)])
}

#[test]
fn the_token_is_sent_as_a_bearer_header_and_x_api_key_is_absent() {
    let stub = Stub::start(vec![haiku_answer("{\"answer\": true}", 100, 20)]);
    let program = printing_token("bearer");
    let (gateway, _, _) = gateway(ant_provider(&stub, &program));
    gateway.call(&request()).expect("the answer completes");

    let received = stub.received();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].path, "/v1/messages");
    assert_eq!(
        received[0].header("authorization"),
        Some(format!("Bearer {TOKEN}").as_str())
    );
    assert_eq!(received[0].header("x-api-key"), None);
    assert_eq!(received[0].header("anthropic-version"), Some("2023-06-01"));
}

#[test]
fn an_api_key_is_sent_as_x_api_key_and_no_bearer_header() {
    let stub = Stub::start(vec![haiku_answer("{\"answer\": true}", 100, 20)]);
    let provider = ClaudeProvider::with_loopback_base_url_for_tests(key(), &stub.base_url)
        .expect("a loopback base URL");
    let (gateway, _, _) = gateway(provider);
    gateway.call(&request()).expect("the answer completes");

    let received = stub.received();
    assert_eq!(received[0].header("x-api-key"), Some(support::FAKE_KEY));
    assert_eq!(received[0].header("authorization"), None);
}

#[test]
fn a_fresh_token_is_fetched_before_each_attempt() {
    // Each run of the stand-in prints the next number, so every attempt must carry its own token.
    let dir = std::env::temp_dir().join(format!("hypertrial-model-ant-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("create the test directory");
    let counter = dir.join("fresh.counter");
    let _ = fs::remove_file(&counter);
    let program = stand_in(
        "fresh",
        &format!(
            "n=$(cat '{0}' 2>/dev/null || echo 0)\nn=$((n + 1))\necho $n > '{0}'\nprintf 'FAKE-ANT-TOKEN-0000%s\\n' \"$n\"",
            counter.display()
        ),
    );
    let stub = Stub::start(vec![
        Reply::json(529, r#"{"error":{"message":"busy"}}"#),
        haiku_answer("{\"answer\": true}", 100, 20),
    ]);
    let (gateway, sleeper, _) = gateway(ant_provider(&stub, &program));
    let completion = gateway
        .call(&request())
        .expect("the second attempt succeeds");
    assert_eq!(completion.attempts, 2);
    assert_eq!(
        sleeper.sleeps().len(),
        1,
        "one backoff between the attempts"
    );

    let received = stub.received();
    assert_eq!(received.len(), 2);
    assert_eq!(
        received[0].header("authorization"),
        Some("Bearer FAKE-ANT-TOKEN-00001")
    );
    assert_eq!(
        received[1].header("authorization"),
        Some("Bearer FAKE-ANT-TOKEN-00002")
    );
}

#[test]
fn a_sign_in_that_fails_sends_nothing_is_not_retried_and_is_logged_without_the_token() {
    let stub = Stub::start(vec![haiku_answer("{\"answer\": true}", 1, 1)]);
    let program = stand_in(
        "refused",
        &format!("printf '{TOKEN}\\n'\necho 'FAKE-STDERR' >&2\nexit 4"),
    );
    let (gateway, _, sink) = gateway(ant_provider(&stub, &program));
    let error = match gateway.call(&request()) {
        Err(CallError::Provider {
            error,
            attempts,
            cost,
            ..
        }) => {
            assert_eq!(attempts, 1, "the sign-in is not retried");
            assert_eq!(
                cost,
                Cost::from_micro_dollars(0),
                "nothing was sent or billed"
            );
            error
        }
        other => panic!("expected a provider error, got {other:?}"),
    };
    assert!(matches!(error, ProviderError::CredentialUnreadable { .. }));
    let text = format!("{error:?} {error}");
    assert!(text.contains("nothing was sent"), "{text}");
    assert!(!text.contains(TOKEN), "{text}");
    assert_eq!(stub.received().len(), 0, "no request reached the stub");

    // The transfer log records one failed attempt, with the credential-unreadable class and no cost, and no line holds the token.
    let outcomes: Vec<_> = sink
        .events()
        .into_iter()
        .filter_map(|event| match event {
            LogEvent::Outcome(entry) => Some(entry),
            _ => None,
        })
        .collect();
    assert_eq!(outcomes.len(), 1);
    assert_eq!(
        outcomes[0].outcome,
        Outcome::Failed(FailureClass::CredentialUnreadable)
    );
    assert_eq!(outcomes[0].cost, Cost::from_micro_dollars(0));
    assert_eq!(
        serde_json::to_string(&FailureClass::CredentialUnreadable).expect("the class serializes"),
        "\"credential_unreadable\""
    );
    assert!(!logged_text(&sink).contains(TOKEN));
}

#[test]
fn a_sign_in_that_fails_after_a_rate_limit_keeps_the_charge_of_the_sent_attempt() {
    // The first attempt is rate-limited, so it was sent and is charged the worst case. The retry's sign-in fails, so the
    // retry is not sent. The first run of the stand-in prints the token, and its second run exits without one.
    let dir = std::env::temp_dir().join(format!("hypertrial-model-ant-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("create the test directory");
    let counter = dir.join("after-429.counter");
    let _ = fs::remove_file(&counter);
    let program = stand_in(
        "after-429",
        &format!(
            "n=$(cat '{0}' 2>/dev/null || echo 0)\nn=$((n + 1))\necho $n > '{0}'\nif [ $n -gt 1 ]; then exit 1; fi\nprintf '{TOKEN}\\n'",
            counter.display()
        ),
    );
    let stub = Stub::start(vec![Reply::json(
        429,
        r#"{"error":{"message":"slow down"}}"#,
    )]);
    let (gateway, _, sink) = gateway(ant_provider(&stub, &program));
    let (error, attempts, cost) = match gateway.call(&request()) {
        Err(CallError::Provider {
            error,
            attempts,
            cost,
            ..
        }) => (error, attempts, cost),
        other => panic!("expected a provider error, got {other:?}"),
    };
    assert!(matches!(error, ProviderError::CredentialUnreadable { .. }));
    assert_eq!(attempts, 2, "the retry was started and its sign-in failed");
    assert!(
        cost > Cost::from_micro_dollars(0),
        "the sent attempt is charged"
    );
    assert_eq!(stub.received().len(), 1, "only the first attempt was sent");

    let outcomes: Vec<_> = sink
        .events()
        .into_iter()
        .filter_map(|event| match event {
            LogEvent::Outcome(entry) => Some(entry),
            _ => None,
        })
        .collect();
    assert_eq!(outcomes.len(), 2);
    assert_eq!(
        outcomes[0].outcome,
        Outcome::Failed(FailureClass::RateLimited)
    );
    assert_eq!(
        outcomes[1].outcome,
        Outcome::Failed(FailureClass::CredentialUnreadable)
    );
    assert_eq!(outcomes[1].cost, Cost::from_micro_dollars(0));
    assert_eq!(
        outcomes[0].cost, cost,
        "the call's charge is the sent attempt's charge"
    );
}

#[test]
fn a_reply_that_echoes_the_token_is_refused_and_the_token_is_not_shown() {
    let body = format!(
        r#"{{"id":"msg_1","type":"message","model":"claude-haiku-5-5","content":[{{"type":"text","text":"{TOKEN}"}}],"stop_reason":"end_turn","usage":{{"input_tokens":3,"output_tokens":1}}}}"#
    );
    let stub = Stub::start(vec![Reply::status_with(200, &body, &[])]);
    let (gateway, _, sink) = gateway(ant_provider(&stub, &printing_token("echo-reply")));
    let error = match gateway.call(&request()) {
        Err(CallError::Provider { error, .. }) => error,
        other => panic!("expected a provider error, got {other:?}"),
    };
    assert!(
        matches!(&error, ProviderError::Malformed { reason, .. } if *reason == "the reply contains the configured key"),
        "{error:?}"
    );
    assert!(!format!("{error:?} {error}").contains(TOKEN));
    assert!(!logged_text(&sink).contains(TOKEN));
}

#[test]
fn a_request_id_that_echoes_the_token_is_recorded_as_invalid() {
    let stub = Stub::start(vec![answer_with_request_id(TOKEN)]);
    let (gateway, _, sink) = gateway(ant_provider(&stub, &printing_token("echo-request-id")));
    let completion = gateway
        .call(&request())
        .expect("the reply is otherwise valid");
    assert_eq!(
        completion
            .response
            .provider_request_id
            .as_ref()
            .map(hypertrial_model::RequestId::as_str),
        Some("invalid")
    );
    assert!(!format!("{completion:?}").contains(TOKEN));
    assert!(!logged_text(&sink).contains(TOKEN));
}

#[test]
fn an_error_that_echoes_the_token_is_scrubbed() {
    let stub = Stub::start(vec![Reply::json(
        401,
        &format!(r#"{{"error":{{"message":"bad token {TOKEN}"}}}}"#),
    )]);
    let (gateway, _, _) = gateway(ant_provider(&stub, &printing_token("echo-error")));
    let error = match gateway.call(&request()) {
        Err(CallError::Provider { error, .. }) => error,
        other => panic!("expected a provider error, got {other:?}"),
    };
    assert!(matches!(error, ProviderError::Auth { status: 401, .. }));
    assert!(!format!("{error:?} {error}").contains(TOKEN));
}

#[test]
fn an_error_body_that_is_not_json_and_echoes_the_token_is_not_shown() {
    // A plain-text body is not parsed, so the message is a fixed phrase. The raw body is checked for the token as well.
    let stub = Stub::start(vec![Reply::status_with(
        400,
        &format!("plain text {TOKEN} trailing"),
        &[],
    )]);
    let (gateway, _, _) = gateway(ant_provider(&stub, &printing_token("echo-plain")));
    let error = match gateway.call(&request()) {
        Err(CallError::Provider { error, .. }) => error,
        other => panic!("expected a provider error, got {other:?}"),
    };
    assert!(matches!(
        error,
        ProviderError::InvalidRequest {
            status: Some(400),
            ..
        }
    ));
    assert!(!format!("{error:?} {error}").contains(TOKEN));
}

#[test]
fn the_sign_in_provider_targets_the_production_endpoint_and_counts_the_sign_in_in_its_time_limit() {
    let program = printing_token("limits");
    let profile = AntProfile::at(program, Some("work")).expect("a valid profile");
    let provider = ClaudeProvider::with_credential(Credential::Ant(profile));
    assert!(provider.destination().contains("api.anthropic.com"));
    // The 300-second attempt limit, plus the 30-second name lookup, plus the 32-second sign-in limit.
    assert_eq!(provider.time_limit(), Duration::from_secs(362));
    assert_eq!(
        ClaudeProvider::new(key()).time_limit(),
        Duration::from_secs(330)
    );
}
