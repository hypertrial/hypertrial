//! The supervised live probe: one structured-output call to a real model, through `Gateway` and the production
//! `ClaudeProvider`, to confirm the items under "Before the first live call" in this crate's README. It spends real
//! money and reads the API key from the macOS Keychain. It is `#[ignore]`d, so the normal test run never makes a call,
//! and it must be run once by an operator who accepts the charge.
//!
//! Every variable below must be set, or the probe panics before it reads any key:
//!
//! - `HYPERTRIAL_LIVE_PROBE=1`
//! - `HYPERTRIAL_LIVE_PROBE_MODEL`: one of the price table's ids, such as `claude-haiku-5-5`.
//! - `HYPERTRIAL_LIVE_PROBE_MAX_DOLLARS`: a decimal dollar amount above 0 and at most 1.00, with at most six digits
//!   after the point. It is the budget for the whole run, retries included, so a call whose worst case is above it is
//!   refused before anything is sent.
//! - `HYPERTRIAL_LIVE_PROBE_LOG`: an absolute path to a transfer log that does not exist yet. The gateway creates it,
//!   and it is the only record of what was sent and charged, so keep it.
//!
//! The key comes only from the Keychain item `org.hypertrial.anthropic` / `api-key`, never from an environment variable.
//!
//! Run it once, from the repository's `engine/` directory:
//!
//! ```text
//! HYPERTRIAL_LIVE_PROBE=1 \
//! HYPERTRIAL_LIVE_PROBE_MODEL=claude-haiku-5-5 \
//! HYPERTRIAL_LIVE_PROBE_MAX_DOLLARS=0.05 \
//! HYPERTRIAL_LIVE_PROBE_LOG=/absolute/path/to/new-probe-log.jsonl \
//! cargo test -p hypertrial-model --test live_probe -- --ignored --nocapture
//! ```
//!
//! On success it prints one JSON object on stdout: the models requested and echoed, the stop reason, the request id as
//! recorded, the usage, the cost, the reserved worst case per attempt, whether the structured answer validated, the
//! attempts, and the log path. On an error it prints the error variant and what it was charged, then fails. It never
//! prints the key, the request body, the headers or the answer.

use hypertrial_contracts::{Cost, RecordId, Text};
use hypertrial_model::{
    AllowRule, CallError, ClaudeProvider, Gateway, Message, Part, PriceTable, ProviderError,
    Request, Role, SecretSource, SystemStore, load_api_key,
};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const ENABLE: &str = "HYPERTRIAL_LIVE_PROBE";
const MODEL: &str = "HYPERTRIAL_LIVE_PROBE_MODEL";
const MAX_DOLLARS: &str = "HYPERTRIAL_LIVE_PROBE_MAX_DOLLARS";
const LOG: &str = "HYPERTRIAL_LIVE_PROBE_LOG";
/// The output limit for the probe's one call. The answer is two fields, and a smaller limit keeps the reserved worst case
/// small. Thinking tokens count toward this limit, and whether it leaves room for them is one of the things the probe
/// is meant to show. The orchestration prompt uses 8,192 for its own calls, which the probe does not test.
const PROBE_MAX_OUTPUT_TOKENS: u32 = 4096;
/// The most the probe may be allowed to spend, in micro-dollars: one dollar.
const MAX_CAP_MICRO_DOLLARS: u64 = 1_000_000;
const PROMPT: &str =
    "Reply with the JSON object only. Is the Earth round? Set answer to yes or no, and set n to 7.";

/// The settings the probe runs under, read before any key.
#[derive(Debug, PartialEq, Eq)]
struct Settings {
    model: String,
    cap: Cost,
    log: PathBuf,
}

/// Checks every probe variable, reading each through `lookup`. Returns the reason the probe must not run, which names
/// the variable. It reads only `HYPERTRIAL_LIVE_PROBE*` names and never the key.
fn read_settings(
    lookup: impl Fn(&str) -> Option<String>,
    prices: &PriceTable,
) -> Result<Settings, String> {
    if lookup(ENABLE).as_deref() != Some("1") {
        return Err(format!("{ENABLE} must be set to 1; nothing was sent"));
    }
    let model = lookup(MODEL).ok_or_else(|| format!("{MODEL} is not set; nothing was sent"))?;
    if prices.price(&model).is_err() {
        return Err(format!(
            "{MODEL} is {model}, which is not in the price table; nothing was sent"
        ));
    }
    let dollars =
        lookup(MAX_DOLLARS).ok_or_else(|| format!("{MAX_DOLLARS} is not set; nothing was sent"))?;
    let cap = micro_dollars(&dollars)
        .filter(|micro| (1..=MAX_CAP_MICRO_DOLLARS).contains(micro))
        .ok_or_else(|| {
            format!("{MAX_DOLLARS} must be a decimal above 0 and at most 1.00, with at most six digits after the point; nothing was sent")
        })?;
    let log =
        PathBuf::from(lookup(LOG).ok_or_else(|| format!("{LOG} is not set; nothing was sent"))?);
    if !log.is_absolute() {
        return Err(format!("{LOG} must be an absolute path; nothing was sent"));
    }
    if std::fs::symlink_metadata(&log).is_ok() {
        return Err(format!(
            "{LOG} already exists; the probe needs a new log path; nothing was sent"
        ));
    }
    Ok(Settings {
        model,
        cap: Cost::from_micro_dollars(cap),
        log,
    })
}

/// A decimal dollar amount as micro-dollars, exactly. More than six digits after the point is refused rather than
/// rounded, so the cap is the amount the operator typed.
fn micro_dollars(text: &str) -> Option<u64> {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) if digits(fraction) && fraction.len() <= 6 => {
            (whole, format!("{fraction:0<6}"))
        }
        Some(_) => return None,
        None => (text, "0".repeat(6)),
    };
    if !digits(whole) {
        return None;
    }
    let fraction: u64 = fraction.parse().ok()?;
    whole
        .parse::<u64>()
        .ok()?
        .checked_mul(1_000_000)?
        .checked_add(fraction)
}

/// The probe's request: one free-text part that names no source, and a schema in the supported subset.
fn probe_request(model: &str, recorded_at: String) -> Request {
    Request {
        call_id: RecordId::new("live-probe-1").expect("a valid record id"),
        model: Text::new(model).expect("a valid model id"),
        prompt_version: Text::new("live-probe/1").expect("a valid prompt version"),
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text(PROMPT.to_owned())],
        }],
        schema: Some(json!({
            "type": "object",
            "properties": {
                "answer": { "type": "string", "enum": ["yes", "no"] },
                "n": { "type": "integer", "minimum": 0, "maximum": 10 }
            },
            "required": ["answer", "n"],
            "additionalProperties": false
        })),
        max_output_tokens: PROBE_MAX_OUTPUT_TOKENS,
        recorded_at,
    }
}

/// The current time as RFC 3339 UTC text. The crate reads no clock, so the probe supplies the time for its log.
fn now_rfc3339() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock is after 1970")
        .as_secs();
    rfc3339(seconds)
}

/// Seconds since 1970-01-01T00:00:00Z as RFC 3339 UTC text.
fn rfc3339(seconds: u64) -> String {
    let days = i64::try_from(seconds / 86_400).expect("a date within range");
    let of_day = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60
    )
}

/// The proleptic Gregorian date of a day count since 1970-01-01 (H. Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// The name of a provider error's variant, and the fixed phrase of a refused or malformed reply. Never the provider's
/// own text, which is scrubbed but is not needed to diagnose the probe.
fn provider_error_name(error: &ProviderError) -> String {
    match error {
        ProviderError::InvalidRequest { .. } => "InvalidRequest".to_owned(),
        ProviderError::Auth { .. } => "Auth".to_owned(),
        ProviderError::RateLimited { .. } => "RateLimited".to_owned(),
        ProviderError::Overloaded { .. } => "Overloaded".to_owned(),
        ProviderError::Api { .. } => "Api".to_owned(),
        ProviderError::Refused { .. } => "Refused".to_owned(),
        ProviderError::Truncated { .. } => "Truncated".to_owned(),
        ProviderError::Malformed { reason, .. } => format!("Malformed: {reason}"),
        ProviderError::Timeout => "Timeout".to_owned(),
        ProviderError::Transport { .. } => "Transport".to_owned(),
    }
}

/// The variant of a call error, and what it was charged in micro-dollars.
fn call_error_report(error: &CallError) -> (String, u64) {
    match error {
        CallError::InvalidRequest(_) => ("InvalidRequest".to_owned(), 0),
        CallError::DuplicateCallId(_) => ("DuplicateCallId".to_owned(), 0),
        CallError::NotAllowed(_) => ("NotAllowed".to_owned(), 0),
        CallError::UnknownModel(_) => ("UnknownModel".to_owned(), 0),
        CallError::OverBudget(_) => ("OverBudget".to_owned(), 0),
        CallError::Pricing(_) => ("Pricing".to_owned(), 0),
        CallError::Provider { error, cost, .. } => (
            format!("Provider ({})", provider_error_name(error)),
            cost.micro_dollars(),
        ),
        CallError::Log { cost, .. } => ("Log".to_owned(), cost.micro_dollars()),
        CallError::BoundExceeded { actual, .. } => {
            ("BoundExceeded".to_owned(), actual.micro_dollars())
        }
    }
}

#[test]
fn the_guard_refuses_each_missing_or_bad_setting_and_reads_only_probe_variables() {
    let prices = PriceTable::builtin().expect("the builtin price table");
    let absent = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/data/no-such-probe-log.jsonl"
    ));
    let present = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
    let good = || {
        [
            (ENABLE, "1".to_owned()),
            (MODEL, "claude-haiku-5-5".to_owned()),
            (MAX_DOLLARS, "0.05".to_owned()),
            (LOG, absent.display().to_string()),
        ]
    };
    let run = |pairs: &[(&str, String)]| {
        let asked = RefCell::new(Vec::new());
        let result = read_settings(
            |name| {
                asked.borrow_mut().push(name.to_owned());
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.clone())
            },
            &prices,
        );
        for name in asked.borrow().iter() {
            assert!(
                name.starts_with("HYPERTRIAL_LIVE_PROBE"),
                "the guard read {name}"
            );
        }
        result
    };

    let settled = run(&good()).expect("every setting is present and valid");
    assert_eq!(
        settled,
        Settings {
            model: "claude-haiku-5-5".to_owned(),
            cap: Cost::from_micro_dollars(50_000),
            log: absent.clone(),
        }
    );

    for missing in [ENABLE, MODEL, MAX_DOLLARS, LOG] {
        let pairs: Vec<_> = good()
            .into_iter()
            .filter(|(key, _)| *key != missing)
            .collect();
        let reason = run(&pairs).expect_err("a missing variable stops the probe");
        assert!(reason.contains(missing), "{reason}");
    }

    let mut enable_other = good().to_vec();
    enable_other[0].1 = "yes".to_owned();
    assert!(run(&enable_other).is_err());

    let mut unpriced = good().to_vec();
    unpriced[1].1 = "claude-unknown-9".to_owned();
    assert!(
        run(&unpriced)
            .expect_err("not in the table")
            .contains(MODEL)
    );

    let mut existing = good().to_vec();
    existing[3].1 = present.to_owned();
    assert!(run(&existing).expect_err("the log exists").contains(LOG));

    let mut relative = good().to_vec();
    relative[3].1 = "probe-log.jsonl".to_owned();
    assert!(run(&relative).expect_err("relative").contains(LOG));

    for dollars in [
        "0",
        "0.0",
        "0.000000",
        "1.000001",
        "2",
        "abc",
        "1.",
        ".5",
        "-1",
        "0.0000001",
        "1e2",
    ] {
        let mut bad = good().to_vec();
        bad[2].1 = dollars.to_owned();
        assert!(run(&bad).is_err(), "{dollars} must be refused");
    }
    for (dollars, micro) in [
        ("1", 1_000_000),
        ("1.00", 1_000_000),
        ("0.000001", 1),
        ("0.05", 50_000),
    ] {
        let mut ok = good().to_vec();
        ok[2].1 = dollars.to_owned();
        assert_eq!(
            run(&ok).expect("accepted").cap.micro_dollars(),
            micro,
            "{dollars}"
        );
    }
}

#[test]
fn a_decimal_dollar_amount_becomes_micro_dollars_exactly() {
    assert_eq!(micro_dollars("0.05"), Some(50_000));
    assert_eq!(micro_dollars("1"), Some(1_000_000));
    assert_eq!(micro_dollars("0.5"), Some(500_000));
    assert_eq!(micro_dollars("0.123456"), Some(123_456));
    assert_eq!(micro_dollars("0.1234567"), None);
    assert_eq!(micro_dollars("99999999999999999999"), None);
}

#[test]
fn the_log_timestamp_is_rfc3339_utc() {
    assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
    assert_eq!(rfc3339(1_000_000_000), "2001-09-09T01:46:40Z");
    assert_eq!(rfc3339(951_825_600), "2000-02-29T12:00:00Z");
    assert!(now_rfc3339().ends_with('Z'));
}

#[test]
fn the_probe_request_names_no_source_and_its_schema_is_supported() {
    let request = probe_request("claude-haiku-5-5", "2026-12-19T00:00:00Z".to_owned());
    assert!(request.inclusions().is_empty());
    request.validate().expect("the probe request is valid");
    let schema: &Value = request.schema.as_ref().expect("a schema");
    assert_eq!(schema["required"], json!(["answer", "n"]));
    assert_eq!(request.max_output_tokens, 4096);
}

/// The one live call. Ignored: it spends real money and reads the Keychain. See the module documentation.
#[test]
#[ignore = "spends real money and reads the Keychain: run once, supervised, with the probe variables set"]
fn one_structured_call_to_the_live_provider() {
    let prices = PriceTable::builtin().expect("the builtin price table");
    let settings = read_settings(|name| std::env::var(name).ok(), &prices)
        .unwrap_or_else(|reason| panic!("the live probe did not start: {reason}"));
    let key = load_api_key(&SystemStore::new(), &SecretSource::anthropic_keychain())
        .unwrap_or_else(|error| panic!("the live probe did not start: {error}"));

    let gateway = Gateway::open(
        Box::new(ClaudeProvider::new(key)),
        Arc::new(prices),
        settings.cap,
        AllowRule::default(),
        &settings.log,
    )
    .unwrap_or_else(|error| panic!("the transfer log could not be opened: {error}"));
    let log = settings.log.display().to_string();

    let request = probe_request(&settings.model, now_rfc3339());
    let reserved = gateway
        .worst_case(&request)
        .unwrap_or_else(|error| panic!("the request was refused before sending: {error}"));

    match gateway.call(&request) {
        Ok(completion) => {
            let report = json!({
                "outcome": "completed",
                "model_requested": settings.model,
                "model_echoed": completion.response.model,
                "stop_reason": completion.response.stop_reason,
                "request_id": completion.response.provider_request_id,
                "usage": completion.response.usage,
                "cost_micro_dollars": completion.cost.micro_dollars(),
                "reserved_worst_case_micro_dollars": reserved.micro_dollars(),
                "structured_answer_validated": completion.response.json.is_some(),
                "attempts": completion.attempts,
                "transfer_log": log,
            });
            println!("{report}");
        }
        Err(error) => {
            let (variant, charged) = call_error_report(&error);
            let report = json!({
                "outcome": "error",
                "error": variant,
                "charged_micro_dollars": charged,
                "transfer_log": log,
            });
            println!("{report}");
            panic!("the live probe did not complete: {variant}");
        }
    }
}
