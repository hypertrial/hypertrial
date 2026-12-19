//! The `ant` sign-in through the Claude provider, against a local stub server. `ant` is a stand-in shell script at an
//! absolute path, never the real program, and no test reaches the Keychain or the network. These tests cover the
//! Bearer header, the absence of `x-api-key` for the sign-in, a fresh token for each attempt, a failed sign-in that sends
//! nothing, and the scrubbing of the token from replies and errors.

mod support;

use hypertrial_contracts::Cost;
use hypertrial_model::{
    AllowRule, AntProfile, CallError, ClaudeProvider, Credential, Gateway, MemorySink, PriceTable,
    Provider, ProviderError,
};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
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

/// A gateway over `provider`, with a generous budget, the allow rule the test request needs, and a recording sleeper.
fn gateway(provider: ClaudeProvider) -> (Gateway, Arc<Recorder>) {
    let sleeper = Arc::new(Recorder::default());
    let gateway = Gateway::new(
        Box::new(provider),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(1_000_000),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        Arc::new(MemorySink::new()),
        &[],
    )
    .expect("a new log")
    .with_sleeper(sleeper.clone());
    (gateway, sleeper)
}

/// A provider that signs with the `ant` stand-in at `program`, against the stub at `stub`.
fn ant_provider(stub: &Stub, program: &Path) -> ClaudeProvider {
    let profile = AntProfile::at(program.to_path_buf(), None).expect("an absolute program path");
    ClaudeProvider::with_loopback_credential_for_tests(Credential::Ant(profile), &stub.base_url)
        .expect("a loopback base URL")
}

#[test]
fn the_token_is_sent_as_a_bearer_header_and_x_api_key_is_absent() {
    let stub = Stub::start(vec![haiku_answer("{\"answer\": true}", 100, 20)]);
    let program = printing_token("bearer");
    let (gateway, _) = gateway(ant_provider(&stub, &program));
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
    let (gateway, _) = gateway(provider);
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
            "n=$(cat '{0}' 2>/dev/null || echo 0)\nn=$((n + 1))\necho $n > '{0}'\nprintf 'FAKE-TOKEN-%s\\n' \"$n\"",
            counter.display()
        ),
    );
    let stub = Stub::start(vec![
        Reply::json(529, r#"{"error":{"message":"busy"}}"#),
        haiku_answer("{\"answer\": true}", 100, 20),
    ]);
    let (gateway, sleeper) = gateway(ant_provider(&stub, &program));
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
        Some("Bearer FAKE-TOKEN-1")
    );
    assert_eq!(
        received[1].header("authorization"),
        Some("Bearer FAKE-TOKEN-2")
    );
}

#[test]
fn a_sign_in_that_fails_sends_nothing_and_is_not_retried() {
    let stub = Stub::start(vec![haiku_answer("{\"answer\": true}", 1, 1)]);
    let program = stand_in(
        "refused",
        &format!("printf '{TOKEN}\\n'\necho 'FAKE-STDERR' >&2\nexit 4"),
    );
    let (gateway, _) = gateway(ant_provider(&stub, &program));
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
    assert!(matches!(
        error,
        ProviderError::InvalidRequest { status: None, .. }
    ));
    let text = format!("{error:?} {error}");
    assert!(text.contains("ant auth login"), "{text}");
    assert!(!text.contains(TOKEN), "{text}");
    assert!(!text.contains("FAKE-STDERR"), "{text}");
    assert_eq!(stub.received().len(), 0, "no request reached the stub");
}

#[test]
fn a_reply_that_echoes_the_token_is_refused_and_the_token_is_not_shown() {
    let body = format!(
        r#"{{"id":"msg_1","type":"message","model":"claude-haiku-5-5","content":[{{"type":"text","text":"{TOKEN}"}}],"stop_reason":"end_turn","usage":{{"input_tokens":3,"output_tokens":1}}}}"#
    );
    let stub = Stub::start(vec![Reply::status_with(200, &body, &[])]);
    let (gateway, _) = gateway(ant_provider(&stub, &printing_token("echo-reply")));
    let error = match gateway.call(&request()) {
        Err(CallError::Provider { error, .. }) => error,
        other => panic!("expected a provider error, got {other:?}"),
    };
    assert!(
        matches!(&error, ProviderError::Malformed { reason, .. } if *reason == "the reply contains the configured key"),
        "{error:?}"
    );
    assert!(!format!("{error:?} {error}").contains(TOKEN));
}

#[test]
fn an_error_that_echoes_the_token_is_scrubbed() {
    let stub = Stub::start(vec![Reply::json(
        401,
        &format!(r#"{{"error":{{"message":"bad token {TOKEN}"}}}}"#),
    )]);
    let (gateway, _) = gateway(ant_provider(&stub, &printing_token("echo-error")));
    let error = match gateway.call(&request()) {
        Err(CallError::Provider { error, .. }) => error,
        other => panic!("expected a provider error, got {other:?}"),
    };
    assert!(matches!(error, ProviderError::Auth { status: 401, .. }));
    assert!(!format!("{error:?} {error}").contains(TOKEN));
}

#[test]
fn the_token_never_appears_in_the_provider_debug_output_and_the_endpoint_is_production() {
    let program = printing_token("debug");
    let profile = AntProfile::at(program, Some("work")).expect("a valid profile");
    let provider = ClaudeProvider::with_credential(Credential::Ant(profile));
    let debug = format!("{provider:?}");
    assert!(!debug.contains(TOKEN));
    assert!(provider.destination().contains("api.anthropic.com"));
}
