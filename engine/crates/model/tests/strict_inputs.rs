//! The transfer log and the price table are external input, and both are read strictly: a key repeated at any depth is
//! refused rather than read as its last value, and nesting is bounded. Every test is offline.

use hypertrial_contracts::{Cost, RecordId, Text};
use hypertrial_model::fake::{FakeProvider, Step};
use hypertrial_model::{
    AllowRule, Gateway, LogEvent, MemorySink, Message, Part, PriceTable, Request, Role, Usage,
    read_log,
};
use std::sync::Arc;

const BUILTIN: &str = include_str!("../data/prices.json");

/// Makes one call and one cap override through a gateway over a fake, and returns the events it recorded: an intent, an
/// outcome and a cap override, in that order.
fn valid_events() -> Vec<LogEvent> {
    let fake = FakeProvider::new("fake");
    fake.push(Step::Answer {
        text: "ok".to_owned(),
        usage: Usage {
            input_tokens: 1,
            output_tokens: 1,
            ..Usage::default()
        },
    });
    let sink = Arc::new(MemorySink::new());
    let gateway = Gateway::new(
        Box::new(fake),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(1_000_000_000),
        AllowRule::default(),
        sink.clone(),
        &[],
    )
    .expect("a new log");
    let request = Request {
        call_id: RecordId::new("call-1").expect("id"),
        model: Text::new("claude-haiku-5-5").expect("model"),
        prompt_version: Text::new("v1").expect("prompt"),
        system: "sys".to_owned(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("hi".to_owned())],
        }],
        schema: None,
        max_output_tokens: 16,
        recorded_at: "2026-12-19T00:00:00Z".to_owned(),
    };
    gateway.call(&request).expect("the call completes");
    gateway
        .override_cap(Cost::from_micro_dollars(2_000_000_000))
        .expect("the cap is set");
    sink.events()
}

/// The tag `serde` writes for an event, which is the first key of its line.
fn tag(event: &LogEvent) -> &'static str {
    match event {
        LogEvent::Intent(_) => "intent",
        LogEvent::Outcome(_) => "outcome",
        LogEvent::CapOverride(_) => "cap_override",
    }
}

fn lines(events: &[LogEvent]) -> Vec<String> {
    events
        .iter()
        .map(|event| serde_json::to_string(event).expect("an event serializes"))
        .collect()
}

fn log_text(lines: &[String]) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

#[test]
fn a_valid_log_reads_back_in_full() {
    let events = valid_events();
    assert_eq!(events.len(), 3, "an intent, an outcome and a cap override");
    let read = read_log(&log_text(&lines(&events))).expect("the log reads");
    assert_eq!(read, events);
}

#[test]
fn a_key_repeated_at_the_top_level_of_any_event_refuses_the_log() {
    let events = valid_events();
    for (index, event) in events.iter().enumerate() {
        let mut all = lines(&events);
        // Repeat the tag key at the start of this line.
        all[index] = all[index].replacen('{', &format!("{{\"event\":\"{}\",", tag(event)), 1);
        let error = read_log(&log_text(&all)).expect_err("a repeated key is refused");
        assert_eq!(error.line(), index + 1, "{}", tag(event));
        assert!(
            error
                .to_string()
                .ends_with("the line repeats an object key"),
            "{error}"
        );
    }
}

#[test]
fn a_key_repeated_in_a_nested_object_refuses_the_log() {
    let events = valid_events();
    let intent_and_outcome = [0usize, 1];
    for index in intent_and_outcome {
        let mut all = lines(&events);
        // The `system` object holds `digest` and `bytes`. Repeat `bytes` inside it.
        assert!(all[index].contains("\"system\":{"), "{}", all[index]);
        all[index] = all[index].replacen("\"system\":{", "\"system\":{\"bytes\":0,", 1);
        let error = read_log(&log_text(&all)).expect_err("a nested repeated key is refused");
        assert_eq!(error.line(), index + 1);
        assert!(
            error
                .to_string()
                .ends_with("the line repeats an object key"),
            "{error}"
        );
    }
}

#[test]
fn a_key_repeated_in_a_cap_override_refuses_the_log() {
    // A cap override holds only its cap, a string, so its nested object is an extra field. The extra field is refused
    // as an unknown field too, but the repeated key is found first.
    let events = valid_events();
    let mut all = lines(&events);
    let last = all.len() - 1;
    assert!(
        all[last].starts_with("{\"event\":\"cap_override\""),
        "{}",
        all[last]
    );
    all[last].pop();
    all[last].push_str(",\"extra\":{\"a\":1,\"a\":2}}");
    let error = read_log(&log_text(&all)).expect_err("refused");
    assert!(
        error
            .to_string()
            .ends_with("the line repeats an object key"),
        "{error}"
    );
}

#[test]
fn a_line_nested_past_the_bound_refuses_the_log() {
    let events = valid_events();
    let mut all = lines(&events);
    let last = all.len() - 1;
    all[last].pop();
    all[last].push_str(&format!(
        ",\"extra\":{}0{}}}",
        "[".repeat(65),
        "]".repeat(65)
    ));
    let error = read_log(&log_text(&all)).expect_err("refused");
    assert!(
        error.to_string().ends_with("the line nests too deeply"),
        "{error}"
    );
}

/// A price table with one model, valid apart from what a test changes.
fn table(model_extra: &str, top_extra: &str) -> String {
    let comma = if model_extra.is_empty() { "" } else { "," };
    format!(
        r#"{{"unit":"micro_usd_per_million_tokens","effective_date":"2026-12-11","source":"test",{top_extra}"models":{{"claude-haiku-5-5":{{"provider":"anthropic","standard":{{"input":100000,"output":500000,"cache_write":125000,"cache_read":10000}}{comma}{model_extra}}}}}}}"#
    )
}

#[test]
fn a_valid_table_and_the_builtin_table_load() {
    PriceTable::from_json(&table("", "")).expect("a valid table loads");
    PriceTable::from_json(BUILTIN).expect("the builtin table loads");
}

#[test]
fn a_repeated_price_field_is_an_error_not_the_last_value() {
    let text = r#"{"unit":"micro_usd_per_million_tokens","effective_date":"2026-12-11","source":"test","models":{"claude-haiku-5-5":{"provider":"anthropic","standard":{"input":100000,"input":1,"output":500000,"cache_write":125000,"cache_read":10000}}}}"#;
    let error = PriceTable::from_json(text).expect_err("refused");
    assert!(
        error.to_string().ends_with("it repeats an object key"),
        "{error}"
    );
}

#[test]
fn a_repeated_zero_status_flag_is_an_error_not_the_last_value() {
    let text = table(
        r#""zero_status_confirmed":true,"zero_status_confirmed":false"#,
        "",
    );
    let error = PriceTable::from_json(&text).expect_err("refused");
    assert!(
        error.to_string().ends_with("it repeats an object key"),
        "{error}"
    );
}

#[test]
fn a_repeated_model_or_top_level_key_is_an_error() {
    let repeated_model = r#"{"unit":"micro_usd_per_million_tokens","effective_date":"2026-12-11","source":"test","models":{"claude-haiku-5-5":{"provider":"anthropic","standard":{"input":1,"output":1,"cache_write":1,"cache_read":1}},"claude-haiku-5-5":{"provider":"anthropic","standard":{"input":2,"output":2,"cache_write":2,"cache_read":2}}}}"#;
    let repeated_top = table("", r#""unit":"micro_usd_per_million_tokens","#);
    for text in [repeated_model.to_owned(), repeated_top] {
        let error = PriceTable::from_json(&text).expect_err("refused");
        assert!(
            error.to_string().ends_with("it repeats an object key"),
            "{error}"
        );
    }
}

#[test]
fn a_price_table_nested_past_the_bound_is_an_error() {
    let text = table(
        "",
        &format!(r#""extra":{}0{},"#, "[".repeat(65), "]".repeat(65)),
    );
    let error = PriceTable::from_json(&text).expect_err("refused");
    assert!(
        error.to_string().ends_with("it nests too deeply"),
        "{error}"
    );
}
