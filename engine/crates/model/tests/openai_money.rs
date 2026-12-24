//! The money of the OpenAI provider: the long-prompt rates, the reservation at the 272,000-token bound, the usage and cost of
//! cache writes, what each kind of reply is charged, the spend limit, the retry wait, and the host a call is recorded
//! against. Each expected figure is worked out in its test, in micro-dollars. No test sends to a real host.

mod openai_support;
mod support;

use hypertrial_contracts::Cost;
use hypertrial_model::{
    AllowRule, CallError, FailureClass, Gateway, Included, MemorySink, OPENAI_BASE_URL,
    OpenAiProvider, Outcome, Part, PriceTable, Provider, ProviderError, RetryPolicy, Usage,
};
use openai_support::*;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use support::{Reply, Stub, secs};

/// The builtin price of `usage` for the model, in micro-dollars.
fn price_of(usage: Usage) -> u64 {
    PriceTable::builtin()
        .expect("builtin prices")
        .price(MODEL)
        .expect("the model is priced")
        .cost(&usage)
        .expect("the cost is known")
        .micro_dollars()
}

/// Five replies that differ in their result: a completed answer, a completed refusal, a reply cut at the output limit, a
/// reply the content filter stopped, and a failed one. Each is its event name, its status, the fields that set it, and
/// the kind of outcome the default tier gives it.
fn results() -> Vec<(&'static str, &'static str, Value, &'static str)> {
    let refusal = json!([message(&[json!({"type": "refusal", "refusal": "No."})])]);
    vec![
        ("response.completed", "completed", json!({}), "answer"),
        (
            "response.completed",
            "completed",
            json!({"output": refusal}),
            "refused",
        ),
        (
            "response.incomplete",
            "incomplete",
            json!({"incomplete_details": {"reason": "max_output_tokens"}}),
            "truncated",
        ),
        (
            "response.incomplete",
            "incomplete",
            json!({"incomplete_details": {"reason": "content_filter"}}),
            "refused",
        ),
        ("response.failed", "failed", json!({}), "malformed"),
    ]
}

#[test]
fn the_long_prompt_rates_apply_to_output_and_to_cache_writes_and_reads_above_272000_tokens() {
    // Per million tokens: input $1.00 standard and $2.00 long; cache write $1.25 and $2.50; cache read $0.05 and $0.10;
    // output $5.00 and $7.50. A count of t tokens at r micro-dollars per million is t * r / 1,000,000, rounded up.

    // Output on the long tier: the prompt of 272,001 at $2.00 is 544,002, and 1,000,000 output tokens at $7.50 are 7,500,000.
    let long_output = Usage {
        input_tokens: 272_001,
        output_tokens: 1_000_000,
        ..Usage::default()
    };
    assert_eq!(price_of(long_output), 8_044_002);

    // Cache writes on the long tier: 272,001 at $2.50 is 680,002.5, rounded up to 680,003. At $1.25 it would be 340,002.
    let long_write = Usage {
        cache_write_tokens: 272_001,
        ..Usage::default()
    };
    assert_eq!(price_of(long_write), 680_003);

    // Cache reads on the long tier: 272,001 at $0.10 is 27,200.1, rounded up to 27,201.
    let long_read = Usage {
        cache_read_tokens: 272_001,
        ..Usage::default()
    };
    assert_eq!(price_of(long_read), 27_201);

    // At exactly 272,000 the standard rates hold: 272,000 at $1.00 is 272,000, and 1,000,000 output at $5.00 is 5,000,000.
    let at_bound = Usage {
        input_tokens: 272_000,
        output_tokens: 1_000_000,
        ..Usage::default()
    };
    assert_eq!(price_of(at_bound), 5_272_000);

    // A cache write of 272,000 is standard: 272,000 at $1.25 is 340,000 exactly.
    let standard_write = Usage {
        cache_write_tokens: 272_000,
        ..Usage::default()
    };
    assert_eq!(price_of(standard_write), 340_000);
}

#[test]
fn the_tier_is_chosen_by_every_prompt_token_including_the_cached_ones() {
    // 200,000 uncached and 72,000 read from the cache are 272,000 tokens, so the standard tier applies:
    // 200,000 at $1.00 is 200,000 and 72,000 at $0.05 is 3,600.
    let standard = Usage {
        input_tokens: 200_000,
        cache_read_tokens: 72_000,
        ..Usage::default()
    };
    assert_eq!(price_of(standard), 203_600);

    // One more read token makes 272,001, which is the long tier for the whole request: 200,000 at $2.00 is 400,000,
    // and 72,001 at $0.10 is 7,200.1. The sum is 407,200.1, rounded up to 407,201.
    let long = Usage {
        input_tokens: 200_000,
        cache_read_tokens: 72_001,
        ..Usage::default()
    };
    assert_eq!(price_of(long), 407_201);

    // A written prompt counts too: 272,000 written and 1 read is 272,001 tokens, long. 272,000 at $2.50 is 680,000, and
    // 1 at $0.10 is 0.1. The sum is 680,000.1, rounded up to 680,001.
    let written = Usage {
        cache_write_tokens: 272_000,
        cache_read_tokens: 1,
        ..Usage::default()
    };
    assert_eq!(price_of(written), 680_001);
}

#[test]
fn the_reservation_at_272000_tokens_is_standard_and_one_token_more_is_long() {
    // The bound is the encoded body plus 8,192. At 272,000 the dearest input rate is the cache write, $1.25: 272,000 is
    // 340,000. The output limit of 32,768 at $5.00 is 163,840. The total is 503,840.
    let at = request_of_body_bytes(272_000 - 8_192);
    // At 272,001 the long rates apply: $2.50 for the input is 680,002.5, and $7.50 for the output is 245,760. The total
    // is 925,762.5, rounded up to 925,763.
    let above = request_of_body_bytes(272_001 - 8_192);
    let h = default_gateway("http://127.0.0.1:9");
    assert_eq!(
        h.gateway.worst_case(&at).expect("priced").micro_dollars(),
        503_840
    );
    assert_eq!(
        h.gateway
            .worst_case(&above)
            .expect("priced")
            .micro_dollars(),
        925_763
    );
}

#[test]
fn a_call_is_sent_with_a_budget_of_its_reservation_at_each_side_of_the_bound() {
    let stub = Stub::start(vec![completed(json!({})), completed(json!({}))]);
    for (body, reserved) in [(272_000 - 8_192, 503_840), (272_001 - 8_192, 925_763)] {
        let request = request_of_body_bytes(body);
        let short = gateway(
            &stub.base_url,
            Duration::from_secs(30),
            reserved - 1,
            one_attempt(),
        );
        assert!(
            matches!(short.gateway.call(&request), Err(CallError::OverBudget(_))),
            "a budget one micro-dollar short refuses the call"
        );
    }
    assert!(stub.received().is_empty(), "nothing is sent when refused");
    for (body, reserved) in [(272_000 - 8_192, 503_840), (272_001 - 8_192, 925_763)] {
        let request = request_of_body_bytes(body);
        let exact = gateway(
            &stub.base_url,
            Duration::from_secs(30),
            reserved,
            one_attempt(),
        );
        exact
            .gateway
            .call(&request)
            .expect("a budget of the reservation covers the call");
    }
    assert_eq!(stub.received().len(), 2);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// For any body that fits, on either side of the 272,000-token bound, the reservation is the spec's figure at the
    /// tier of that bound.
    #[test]
    fn the_reservation_follows_the_tier_of_its_bound(bytes in 250_000usize..=280_000) {
        let h = default_gateway("http://127.0.0.1:9");
        let request = request_of_body_bytes(bytes);
        let worst = h.gateway.worst_case(&request).expect("priced").micro_dollars();
        prop_assert_eq!(worst, reservation_for_body(bytes));
    }
}

#[test]
fn a_cache_write_is_usage_and_is_priced_at_the_write_rate_with_the_cached_tokens_set_apart() {
    // 100 input tokens: 30 read from the cache and 40 written to it, so 30 are uncached. Output is 20.
    // Per million: 30 at $1.00 is 30, 30 at $0.05 is 1.5, 40 at $1.25 is 50, and 20 at $5.00 is 100. The sum is 181.5,
    // rounded up to 182.
    let stub = Stub::start(vec![completed(json!({
        "usage": {
            "input_tokens": 100,
            "input_tokens_details": { "cached_tokens": 30, "cache_write_tokens": 40 },
            "output_tokens": 20
        }
    }))]);
    let h = default_gateway(&stub.base_url);
    let completion = h.gateway.call(&request()).expect("completes");
    assert_eq!(
        completion.response.usage,
        Usage {
            input_tokens: 30,
            output_tokens: 20,
            cache_write_tokens: 40,
            cache_read_tokens: 30,
        }
    );
    assert_eq!(completion.cost.micro_dollars(), 182);
    let entries = h.sink.entries();
    let entry = entries.last().expect("an outcome");
    assert_eq!(entry.usage, Some(completion.response.usage));
    assert_eq!(entry.cost.micro_dollars(), 182);
}

#[test]
fn usage_whose_details_exceed_the_total_or_whose_counts_are_not_whole_numbers_is_malformed() {
    let cases = [
        json!({"input_tokens": 100, "input_tokens_details": {"cached_tokens": 80, "cache_write_tokens": 30}, "output_tokens": 20}),
        json!({"input_tokens": 100, "input_tokens_details": {"cached_tokens": 101}, "output_tokens": 20}),
        json!({"input_tokens": 100, "input_tokens_details": {"cache_write_tokens": 101}, "output_tokens": 20}),
        json!({"output_tokens": 20}),
        json!({"input_tokens": "100", "output_tokens": 20}),
        json!({"input_tokens": 100, "input_tokens_details": {"cached_tokens": "30"}, "output_tokens": 20}),
    ];
    // Raw counts that a JSON number of this crate cannot hold: a count past the largest integer, a negative one and a
    // fraction.
    let raw = [
        r#"{"input_tokens": 18446744073709551616, "output_tokens": 20}"#,
        r#"{"input_tokens": -1, "output_tokens": 20}"#,
        r#"{"input_tokens": 1.5, "output_tokens": 20}"#,
    ];
    let worst = request_reservation();
    for usage in cases
        .iter()
        .map(Value::to_string)
        .chain(raw.iter().map(|text| (*text).to_owned()))
    {
        let stub = Stub::start(vec![raw_completed(&usage)]);
        let h = default_gateway(&stub.base_url);
        let (error, _) = provider_error(h.gateway.call(&request()));
        assert!(
            matches!(error, ProviderError::Malformed { usage: None, .. }),
            "{usage} gave {error:?}"
        );
        assert_eq!(
            last_cost(&h.sink),
            worst,
            "{usage} is charged the worst case"
        );
    }
}

#[test]
fn cached_and_written_tokens_that_add_past_the_largest_count_are_malformed() {
    // The cached and the written tokens together are 2^64, which is more than the largest input count. They cannot be
    // within the input, so the usage is refused. A sum that saturates would read them as exactly the input.
    let usage = json!({
        "input_tokens": u64::MAX,
        "input_tokens_details": { "cached_tokens": u64::MAX, "cache_write_tokens": 1 },
        "output_tokens": 20
    });
    let stub = Stub::start(vec![raw_completed(&usage.to_string())]);
    let h = default_gateway(&stub.base_url);
    let (error, _) = provider_error(h.gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { usage: None, .. }),
        "{error:?}"
    );
    assert_eq!(last_cost(&h.sink), request_reservation());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Cached and written tokens come out of the input when they fit within it, and are read as given. Any reply whose
    /// details are more than its input is malformed, with no usage.
    #[test]
    fn the_uncached_input_is_what_the_cached_and_written_tokens_leave(
        input in 0u64..=8_000,
        cached in 0u64..=8_000,
        written in 0u64..=8_000,
    ) {
        let stub = Stub::start(vec![completed(json!({
            "usage": {
                "input_tokens": input,
                "input_tokens_details": { "cached_tokens": cached, "cache_write_tokens": written },
                "output_tokens": 20
            }
        }))]);
        let h = default_gateway(&stub.base_url);
        let result = h.gateway.call(&request());
        if cached + written <= input {
            match result {
                Ok(completion) => prop_assert_eq!(
                    completion.response.usage,
                    Usage {
                        input_tokens: input - cached - written,
                        output_tokens: 20,
                        cache_write_tokens: written,
                        cache_read_tokens: cached,
                    }
                ),
                Err(error) => prop_assert!(false, "a reply within its input was refused: {error:?}"),
            }
        } else {
            match result {
                Err(CallError::Provider { error: ProviderError::Malformed { usage: None, .. }, .. }) => {
                    prop_assert_eq!(last_cost(&h.sink), request_reservation());
                }
                other => prop_assert!(false, "details above the input gave {other:?}"),
            }
        }
    }
}

#[test]
fn every_terminal_event_needs_the_default_tier_and_a_reply_without_it_is_charged_the_worst_case() {
    let tiers: [Option<Value>; 4] = [
        None,
        Some(Value::Null),
        Some(json!("flex")),
        Some(json!("priority")),
    ];
    for (name, status, extra, _) in results() {
        for tier in &tiers {
            let base = with(response(status), extra.clone());
            let fields = match tier {
                None => without(base, &["service_tier"]),
                Some(tier) => with(base, json!({ "service_tier": tier })),
            };
            let stub = Stub::start(vec![reply(&stream(name, &fields))]);
            let h = default_gateway(&stub.base_url);
            let (error, _) = provider_error(h.gateway.call(&request()));
            assert!(
                matches!(error, ProviderError::Malformed { usage: None, .. }),
                "{name} with tier {tier:?} gave {error:?}"
            );
            assert_eq!(
                last_cost(&h.sink),
                request_reservation(),
                "{name} with tier {tier:?} is charged the worst case"
            );
        }
    }
}

#[test]
fn with_the_default_tier_each_result_keeps_its_own_outcome_and_is_charged_its_usage() {
    // The usage is 100 input and 20 output: 100 at $1.00 and 20 at $5.00 is 200 micro-dollars.
    for (name, status, extra, expected) in results() {
        let stub = Stub::start(vec![reply(&stream(
            name,
            &with(response(status), extra.clone()),
        ))]);
        let h = default_gateway(&stub.base_url);
        let kind = match h.gateway.call(&request()) {
            Ok(_) => "answer",
            Err(CallError::Provider {
                error: ProviderError::Truncated { usage: Some(_), .. },
                ..
            }) => "truncated",
            Err(CallError::Provider {
                error: ProviderError::Refused { usage: Some(_), .. },
                ..
            }) => "refused",
            Err(CallError::Provider {
                error: ProviderError::Malformed { usage: Some(_), .. },
                ..
            }) => "malformed",
            other => panic!("{name} with {status} gave {other:?}"),
        };
        assert_eq!(kind, expected, "{name} with {status}");
        assert_eq!(
            last_cost(&h.sink),
            200,
            "{name} with {status} is charged its usage"
        );
    }
}

#[test]
fn a_reply_that_names_no_model_is_charged_the_worst_case_whatever_its_result() {
    for (name, status, extra, _) in results() {
        let fields = without(with(response(status), extra), &["model"]);
        let stub = Stub::start(vec![reply(&stream(name, &fields))]);
        let h = default_gateway(&stub.base_url);
        let (error, _) = provider_error(h.gateway.call(&request()));
        assert!(
            matches!(
                error,
                ProviderError::Malformed {
                    usage: None,
                    model: None,
                    ..
                }
            ),
            "{name} with {status} and no model gave {error:?}"
        );
        assert_eq!(
            last_cost(&h.sink),
            request_reservation(),
            "{name} with {status} and no model is charged the worst case"
        );
    }
}

#[test]
fn a_reply_from_another_model_is_charged_the_worst_case_whatever_its_result_or_dated_id() {
    // The table lists no dated id for the model, so a dated echo of it is another model too.
    for other in ["gpt-other-1", "gpt-6.1-terra-2026-12-01"] {
        for (name, status, extra, _) in results() {
            let fields = with(with(response(status), extra), json!({ "model": other }));
            let stub = Stub::start(vec![reply(&stream(name, &fields))]);
            let h = default_gateway(&stub.base_url);
            let (error, _) = provider_error(h.gateway.call(&request()));
            assert!(
                matches!(
                    error,
                    ProviderError::Malformed {
                        usage: None,
                        model: None,
                        ..
                    }
                ),
                "{other} with {name} and {status} gave {error:?}"
            );
            assert_eq!(
                last_cost(&h.sink),
                request_reservation(),
                "{other} with {name} and {status} is charged the worst case"
            );
        }
    }
}

#[test]
fn a_spend_limit_is_logged_as_an_api_failure_charged_the_worst_case_and_not_tried_again() {
    let cases: [(&str, &[(&str, &str)]); 4] = [
        (
            r#"{"error":{"type":"insufficient_quota","message":"out"}}"#,
            &[],
        ),
        (
            r#"{"error":{"type":"requests","code":"credit_balance_exhausted","message":"no credit"}}"#,
            &[],
        ),
        (
            r#"{"error":{"type":"requests","code":"monthly_limit_exceeded","message":"cap"}}"#,
            &[],
        ),
        // A wait the provider asks for does not make a spend limit retryable.
        (
            r#"{"error":{"type":"insufficient_quota","message":"out"}}"#,
            &[("retry-after", "1")],
        ),
    ];
    for (body, headers) in cases {
        let stub = Stub::start(vec![
            Reply::status_with(429, body, headers),
            completed(json!({})),
        ]);
        let h = default_gateway(&stub.base_url);
        let (error, attempts) = provider_error(h.gateway.call(&request()));
        assert!(
            matches!(error, ProviderError::SpendLimit { .. }),
            "{body} gave {error:?}"
        );
        assert_eq!(attempts, 1, "{body} is not tried again");
        assert_eq!(stub.received().len(), 1, "{body} sends one request");
        assert!(h.sleeps.sleeps().is_empty(), "{body} waits for nothing");
        let entries = h.sink.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].outcome, Outcome::Failed(FailureClass::Api));
        assert_eq!(entries[0].cost.micro_dollars(), request_reservation());
    }
}

fn retry_policy() -> RetryPolicy {
    RetryPolicy {
        deadline: secs(4000),
        ..RetryPolicy::default()
    }
}

#[test]
fn a_rate_limit_waits_for_retry_after_alone_and_for_retry_after_ms_when_both_are_sent() {
    // Whole seconds alone: 2 seconds.
    let stub = Stub::start(vec![
        Reply::status_with(429, "{}", &[("retry-after", "2")]),
        completed(json!({})),
    ]);
    let h = gateway(
        &stub.base_url,
        Duration::from_secs(30),
        10_000_000,
        retry_policy(),
    );
    let completion = h.gateway.call(&request()).expect("the retry answers");
    assert_eq!(completion.attempts, 2);
    assert_eq!(completion.waits, vec![Duration::from_secs(2)]);
    assert_eq!(h.sleeps.sleeps(), vec![Duration::from_secs(2)]);

    // Both headers: the milliseconds win, 1,500 milliseconds rather than 9 seconds.
    let stub = Stub::start(vec![
        Reply::status_with(
            429,
            "{}",
            &[("retry-after-ms", "1500"), ("retry-after", "9")],
        ),
        completed(json!({})),
    ]);
    let h = gateway(
        &stub.base_url,
        Duration::from_secs(30),
        10_000_000,
        retry_policy(),
    );
    let completion = h.gateway.call(&request()).expect("the retry answers");
    assert_eq!(completion.waits, vec![Duration::from_millis(1500)]);
}

#[test]
fn the_production_provider_is_bound_to_api_openai_com_and_its_log_names_that_host() {
    assert_eq!(OPENAI_BASE_URL, "https://api.openai.com");
    let provider = OpenAiProvider::new(key());
    assert_eq!(provider.destination(), "api.openai.com");

    // A call the allow rule refuses is logged with its destination, and nothing is sent.
    let sink = Arc::new(MemorySink::new());
    let production = Gateway::new(
        Box::new(provider),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(10_000_000),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        sink.clone(),
        &[],
    )
    .expect("a new log");
    let mut refused = request();
    refused.messages[0].parts[1] = Part::Source {
        source: Included::Path("private/key.py".to_owned()),
        bytes: "print(1)".to_owned(),
    };
    assert!(matches!(
        production.call(&refused),
        Err(CallError::NotAllowed(_))
    ));
    let entries = sink.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].destination, "api.openai.com");
}
