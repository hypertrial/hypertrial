//! The price table: builtin data, exact and rounded costs, the long-prompt tier, cache tokens, unknown models, and
//! the worst case bounding every usage within the budgeted bounds.

use hypertrial_model::{PriceError, PriceTable, Usage};
use proptest::prelude::*;

/// The builtin table with every model's cache prices marked confirmed. The builtin table does not confirm them yet, so
/// tests of the arithmetic use this one; a test below pins the builtin refusal.
fn haiku() -> PriceTable {
    let text = include_str!("../data/prices.json")
        .replace(
            "\"claude-haiku-5-5\": {",
            "\"claude-haiku-5-5\": { \"cache_confirmed\": true,",
        )
        .replace(
            "\"claude-sonnet-5-5\": {",
            "\"claude-sonnet-5-5\": { \"cache_confirmed\": true,",
        )
        .replace(
            "\"claude-opus-5-5\": {",
            "\"claude-opus-5-5\": { \"cache_confirmed\": true,",
        );
    PriceTable::from_json(&text).expect("the confirmed test table parses")
}

#[test]
fn the_builtin_table_refuses_cache_usage_until_its_cache_prices_are_confirmed() {
    let table = PriceTable::builtin().expect("builtin prices parse");
    let price = table.price("claude-haiku-5-5").expect("priced");
    let cached = Usage {
        cache_read_tokens: 1,
        ..Usage::default()
    };
    assert_eq!(price.cost(&cached), Err(PriceError::CacheUnconfirmed));
    assert_eq!(price.cost(&input(1_000)).unwrap().micro_dollars(), 100);
}

fn input(tokens: u64) -> Usage {
    Usage {
        input_tokens: tokens,
        ..Usage::default()
    }
}

#[test]
fn the_builtin_table_names_its_date_and_source_and_models() {
    let table = haiku();
    assert_eq!(table.effective_date(), "2026-12-11");
    assert!(table.source().contains("pricing.py"));
    assert_eq!(
        table.model_ids().collect::<Vec<_>>(),
        [
            "claude-haiku-5-5",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "gpt-6.1-terra"
        ]
    );
}

#[test]
fn each_model_names_its_provider_and_the_claude_entries_keep_the_table_source() {
    let table = haiku();
    assert_eq!(table.provider("claude-haiku-5-5"), Some("anthropic"));
    assert_eq!(table.provider("gpt-6.1-terra"), Some("openai"));
    assert_eq!(table.provider("claude-unknown-9"), None);
    let claude = table.price("claude-haiku-5-5").expect("priced");
    assert_eq!(claude.source(), table.source());
    assert_eq!(claude.effective_date(), table.effective_date());
    let openai = table.price("gpt-6.1-terra").expect("priced");
    assert_eq!(openai.effective_date(), "2026-12-24");
    assert!(openai.source().contains("OpenAI"));
}

#[test]
fn exact_prices_are_exact_micro_dollars() {
    let table = haiku();
    let haiku = table.price("claude-haiku-5-5").expect("priced");
    // At the long-prompt threshold the standard tier applies: 100,000 tokens at $0.10 and $0.50 per million.
    assert_eq!(haiku.cost(&input(100_000)).unwrap().micro_dollars(), 10_000);
    assert_eq!(
        haiku
            .cost(&Usage {
                output_tokens: 100_000,
                ..Usage::default()
            })
            .unwrap()
            .micro_dollars(),
        50_000
    );
    // Above the threshold the long tier applies: one million input tokens at $0.50 per million.
    assert_eq!(
        haiku.cost(&input(1_000_000)).unwrap().micro_dollars(),
        500_000
    );
    let sonnet = table.price("claude-sonnet-5-5").expect("priced");
    assert_eq!(
        sonnet.cost(&input(1_000_000)).unwrap().micro_dollars(),
        2_000_000
    );
    let opus = table.price("claude-opus-5-5").expect("priced");
    assert_eq!(
        opus.cost(&Usage {
            output_tokens: 1_000_000,
            ..Usage::default()
        })
        .unwrap()
        .micro_dollars(),
        20_000_000
    );
}

#[test]
fn a_fraction_of_a_micro_dollar_rounds_up() {
    let table = haiku();
    let price = table.price("claude-haiku-5-5").expect("priced");
    // $0.10 per million is 0.1 micro-dollars per token.
    assert_eq!(price.cost(&input(1)).unwrap().micro_dollars(), 1);
    assert_eq!(price.cost(&input(9)).unwrap().micro_dollars(), 1);
    assert_eq!(price.cost(&input(10)).unwrap().micro_dollars(), 1);
    assert_eq!(price.cost(&input(11)).unwrap().micro_dollars(), 2);
    assert_eq!(price.cost(&Usage::default()).unwrap().micro_dollars(), 0);
}

#[test]
fn cache_tokens_are_priced_apart_from_input() {
    let table = haiku();
    let price = table.price("claude-haiku-5-5").expect("priced");
    // At the threshold, so the standard tier: 100,000 cache-write tokens at $0.125 and cache reads at $0.01 per million.
    assert_eq!(
        price
            .cost(&Usage {
                cache_write_tokens: 100_000,
                ..Usage::default()
            })
            .unwrap()
            .micro_dollars(),
        12_500
    );
    assert_eq!(
        price
            .cost(&Usage {
                cache_read_tokens: 100_000,
                ..Usage::default()
            })
            .unwrap()
            .micro_dollars(),
        1_000
    );
}

#[test]
fn a_prompt_over_the_threshold_uses_the_long_tier() {
    let table = haiku();
    let price = table.price("claude-haiku-5-5").expect("priced");
    // At the threshold the standard tier applies: 100,000 * $0.10 per million is exactly 10,000 micro-dollars.
    assert_eq!(price.cost(&input(100_000)).unwrap().micro_dollars(), 10_000);
    // One token more is the long tier, $0.50 per million, rounded up: 50,000.5 becomes 50,001.
    assert_eq!(price.cost(&input(100_001)).unwrap().micro_dollars(), 50_001);
    // The tier counts cache tokens too: 50,000 input and 60,000 cache writes is a 110,000-token prompt.
    let mixed = Usage {
        input_tokens: 50_000,
        cache_write_tokens: 60_000,
        ..Usage::default()
    };
    assert_eq!(price.cost(&mixed).unwrap().micro_dollars(), 62_500);
}

#[test]
fn an_unknown_model_is_an_error_not_a_zero_cost() {
    let table = haiku();
    assert_eq!(
        table.price("claude-unknown-9").map(|_| ()),
        Err(PriceError::UnknownModel("claude-unknown-9".to_owned()))
    );
}

#[test]
fn a_caller_table_replaces_the_builtin_one() {
    let table = PriceTable::from_json(
        r#"{
          "unit": "micro_usd_per_million_tokens",
          "effective_date": "2027-01-01",
          "source": "a test table",
          "models": { "claude-test-1": { "provider": "anthropic", "standard": { "input": 1000000, "output": 2000000, "cache_write": 1, "cache_read": 1 } } }
        }"#,
    )
    .expect("a valid table");
    assert_eq!(table.effective_date(), "2027-01-01");
    assert!(table.price("claude-haiku-5-5").is_err());
    assert_eq!(
        table
            .price("claude-test-1")
            .unwrap()
            .cost(&input(3))
            .unwrap()
            .micro_dollars(),
        3
    );
}

#[test]
fn a_malformed_table_is_refused() {
    let base = |extra: &str, unit: &str, models: &str| {
        format!(
            r#"{{ "unit": "{unit}", "effective_date": "d", "source": "s", "models": {models} {extra} }}"#
        )
    };
    let model = r#"{ "m": { "standard": { "input": 1, "output": 1, "cache_write": 1, "cache_read": 1 } } }"#;
    let refused = [
        base(", \"extra\": 1", "micro_usd_per_million_tokens", model),
        base("", "usd", model),
        base("", "micro_usd_per_million_tokens", "{}"),
        base(
            "",
            "micro_usd_per_million_tokens",
            r#"{ "m": { "standard": { "input": 1, "output": 1, "cache_write": 1, "cache_read": 1 }, "long_prompt": { "above_tokens": 0, "rates": { "input": 1, "output": 1, "cache_write": 1, "cache_read": 1 } } } }"#,
        ),
        base(
            "",
            "micro_usd_per_million_tokens",
            r#"{ "m": { "standard": { "input": -1, "output": 1, "cache_write": 1, "cache_read": 1 } } }"#,
        ),
        "not json".to_owned(),
    ];
    for text in refused {
        assert!(
            PriceTable::from_json(&text).is_err(),
            "should refuse: {text}"
        );
    }
}

/// A usage whose prompt is at most `max_prompt` tokens, split into uncached input and cache writes and reads, and whose
/// output is at most `max_output`.
fn arbitrary_usage(max_prompt: u64, max_output: u64) -> impl Strategy<Value = Usage> {
    (0..=max_prompt, 0..=max_output).prop_flat_map(|(prompt, output)| {
        (0..=prompt).prop_flat_map(move |cache_write| {
            (0..=prompt - cache_write).prop_map(move |cache_read| Usage {
                input_tokens: prompt - cache_write - cache_read,
                output_tokens: output,
                cache_write_tokens: cache_write,
                cache_read_tokens: cache_read,
            })
        })
    })
}

proptest! {
    /// Any usage within the budgeted bounds costs no more than the worst case, for every model.
    #[test]
    fn the_worst_case_bounds_every_usage_within_the_bounds(
        usage in arbitrary_usage(300_000, 64_000),
        model in prop::sample::select(vec!["claude-haiku-5-5", "claude-sonnet-5-5", "claude-opus-5-5"]),
    ) {
        let table = haiku();
        let price = table.price(model).expect("priced");
        let worst = price.worst_case(300_000, 64_000).expect("in range");
        let actual = price.cost(&usage).expect("in range");
        prop_assert!(actual <= worst, "{usage:?} costs {actual:?}, above the worst case {worst:?}");
    }
}

#[test]
fn zero_charge_statuses_are_unconfirmed_in_the_builtin_table() {
    let table = PriceTable::builtin().expect("builtin prices");
    let price = table.price("claude-haiku-5-5").expect("haiku");
    assert!(!price.zero_status_confirmed());
}

#[test]
fn the_openai_model_switches_to_its_long_prompt_rates_above_272000_tokens() {
    let table = haiku();
    let price = table.price("gpt-6.1-terra").expect("priced");
    // At the threshold the standard tier applies: 272,000 tokens at $1.00 per million is $0.272.
    assert_eq!(
        price.cost(&input(272_000)).unwrap().micro_dollars(),
        272_000
    );
    // One token more is the long tier for the whole request: 272,001 tokens at $2.00 per million.
    assert_eq!(
        price.cost(&input(272_001)).unwrap().micro_dollars(),
        544_002
    );
    // Cache reads are priced when the table confirms them: 1,000 at $0.05 per million is 50 micro-dollars.
    let cached = Usage {
        cache_read_tokens: 1_000,
        ..Usage::default()
    };
    assert_eq!(price.cost(&cached).unwrap().micro_dollars(), 50);
}

#[test]
fn a_model_without_a_known_provider_is_refused() {
    let table = |provider: &str| {
        format!(
            r#"{{"unit":"micro_usd_per_million_tokens","effective_date":"d","source":"s","models":{{"m":{{{provider}"standard":{{"input":1,"output":1,"cache_write":1,"cache_read":1}}}}}}}}"#
        )
    };
    assert!(PriceTable::from_json(&table("")).is_err(), "no provider");
    assert!(
        PriceTable::from_json(&table(r#""provider":"unknown","#)).is_err(),
        "an unknown provider"
    );
    assert!(PriceTable::from_json(&table(r#""provider":"openai","#)).is_ok());
}
