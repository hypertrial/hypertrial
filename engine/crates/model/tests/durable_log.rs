//! The durable gateway: `Gateway::open` reads the log file, so a restarted run needs nothing but the file. Offline,
//! against the fake provider.

mod support;

use hypertrial_contracts::{Cost, RecordId};
use hypertrial_model::fake::{FakeProvider, Step};
use hypertrial_model::{
    AllowRule, CallError, Gateway, LedgerError, PriceTable, ProviderError, Request, Usage,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use support::request;

const ONE_DOLLAR: u64 = 1_000_000;

fn log_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hypertrial-model-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file = dir.join("transfer.jsonl");
    let _ = std::fs::remove_file(&file);
    file
}

fn open(file: &Path, cap: u64, steps: Vec<Step>) -> Result<Gateway, LedgerError> {
    let provider = FakeProvider::new("fake");
    for step in steps {
        provider.push(step);
    }
    Gateway::open(
        Box::new(provider),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(cap),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        file,
    )
}

fn answer(input_tokens: u64) -> Step {
    Step::Answer {
        text: "{\"answer\": true}".to_owned(),
        usage: Usage {
            input_tokens,
            output_tokens: 1,
            ..Usage::default()
        },
    }
}

fn request_with(id: &str) -> Request {
    let mut request = request();
    request.call_id = RecordId::new(id).expect("id");
    request
}

fn lines(file: &Path) -> usize {
    std::fs::read_to_string(file).expect("log").lines().count()
}

#[test]
fn a_reopened_log_keeps_its_spend_and_refuses_a_reused_call_id_without_writing() {
    let file = log_file("spend");
    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("open");
    let done = gateway.call(&request_with("call-1")).expect("first call");
    drop(gateway);
    let before = lines(&file);

    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("reopen");
    assert_eq!(
        gateway.budget().spent().micro_dollars(),
        done.cost.micro_dollars()
    );
    assert!(matches!(
        gateway.call(&request_with("call-1")),
        Err(CallError::DuplicateCallId(_))
    ));
    assert_eq!(lines(&file), before, "a refused duplicate writes nothing");
}

#[test]
fn a_bound_violation_stays_exhausted_after_a_restart_until_the_cap_is_overridden() {
    let file = log_file("bound");
    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(100_000)]).expect("open");
    assert!(matches!(
        gateway.call(&request_with("call-1")),
        Err(CallError::BoundExceeded { .. })
    ));
    drop(gateway);

    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("reopen");
    assert_eq!(gateway.budget().remaining().micro_dollars(), 0);
    assert!(matches!(
        gateway.call(&request_with("call-2")),
        Err(CallError::OverBudget(_))
    ));
    gateway
        .override_cap(Cost::from_micro_dollars(10 * ONE_DOLLAR))
        .expect("override");
    drop(gateway);

    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("reopen after override");
    assert!(gateway.call(&request_with("call-3")).is_ok());
}

#[test]
fn a_log_with_an_attempt_above_the_retry_limit_is_refused_on_open() {
    let file = log_file("attempts");
    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("open");
    gateway.call(&request_with("call-1")).expect("call");
    drop(gateway);
    let text = std::fs::read_to_string(&file)
        .expect("log")
        .replace("\"attempt\":1", "\"attempt\":4294967295");
    std::fs::write(&file, text).expect("rewrite");
    assert!(open(&file, 10 * ONE_DOLLAR, vec![]).is_err());
}

#[test]
fn an_unknown_field_inside_a_nested_record_refuses_the_log() {
    let file = log_file("nested");
    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("open");
    gateway.call(&request_with("call-1")).expect("call");
    drop(gateway);
    let text = std::fs::read_to_string(&file)
        .expect("log")
        .replace("\"usage\":{", "\"usage\":{\"extra\":1,");
    std::fs::write(&file, text).expect("rewrite");
    assert!(open(&file, 10 * ONE_DOLLAR, vec![]).is_err());
}

#[test]
fn a_refusal_naming_another_model_is_malformed_and_charged_the_worst_case() {
    let file = log_file("refusal");
    let provider = FakeProvider::new("fake");
    provider.push(Step::Fail(ProviderError::Refused {
        usage: Some(Usage {
            input_tokens: 5,
            output_tokens: 1,
            ..Usage::default()
        }),
        model: Some("some-other-model".to_owned()),
    }));
    let gateway = Gateway::open(
        Box::new(provider),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(10 * ONE_DOLLAR),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        &file,
    )
    .expect("open");
    match gateway.call(&request_with("call-1")) {
        Err(CallError::Provider { error, cost, .. }) => {
            assert!(
                matches!(error, ProviderError::Malformed { usage: None, .. }),
                "{error:?}"
            );
            assert!(cost.micro_dollars() > 0);
        }
        other => panic!("expected a provider error, got {other:?}"),
    }
}
