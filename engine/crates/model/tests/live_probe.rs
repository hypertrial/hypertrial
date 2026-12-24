//! The supervised live probe: one structured-output call to a real model, through `Gateway` and the production
//! `ClaudeProvider`, to confirm the items under "Before the first live call" in this crate's README. It spends real
//! money and reads the credential from the macOS Keychain or from the `ant` sign-in. It is `#[ignore]`d, so the normal
//! test run never makes a call, and it must be run once by an operator who accepts the charge.
//!
//! Every variable below must be set and valid, or the probe panics with its reason before it reads any credential:
//!
//! - `HYPERTRIAL_LIVE_PROBE=1`
//! - `HYPERTRIAL_LIVE_PROBE_PROVIDER`: `anthropic` or `openai`. Unset, it is `anthropic`. `openai` takes the OpenAI
//!   Keychain item only, and it prints the provider's diagnostics beside its report.
//! - `HYPERTRIAL_LIVE_PROBE_MODEL`: one of the price table's ids for that provider, such as `claude-haiku-5-5` or
//!   `gpt-6.1-terra`.
//! - `HYPERTRIAL_LIVE_PROBE_MAX_DOLLARS`: a decimal dollar amount above 0 and at most 1.00 for `anthropic` or at most 0.25
//!   for `openai`, with at most six digits after the point. It is the gateway's cap. Each attempt's worst case is reserved from it before anything is sent,
//!   and a call whose worst case is above what remains is refused before anything is sent. The cap bounds reservations,
//!   not bills: a reply that reports more tokens than were reserved can spend past it (see the README's budget rule).
//! - `HYPERTRIAL_LIVE_PROBE_LOG`: an absolute path to a transfer log that does not exist yet, in a directory that does.
//!   The gateway creates it, and it is the only record of what was sent and charged, so keep it.
//! - `HYPERTRIAL_LIVE_PROBE_CREDENTIALS`: `keychain` or `ant`, required, with no default. `keychain` reads the API key
//!   from the Keychain item `org.hypertrial.anthropic` / `api-key` (Anthropic) or `hypertrial-openai` / `openai`
//!   (OpenAI), never from an environment variable. `ant` runs `ant auth print-credentials --access-token` for the
//!   owner's sign-in, and sends its token as a bearer token. `ant` is refused with `openai`.
//! - `HYPERTRIAL_LIVE_PROBE_ANT_PROFILE`: optional, and only with `ant`. The `ant` profile to ask for.
//!
//! The probe makes one attempt, so it sends one HTTP request.
//!
//! Run it once, from the repository's `engine/` directory:
//!
//! ```text
//! HYPERTRIAL_LIVE_PROBE=1 \
//! HYPERTRIAL_LIVE_PROBE_MODEL=claude-haiku-5-5 \
//! HYPERTRIAL_LIVE_PROBE_MAX_DOLLARS=0.05 \
//! HYPERTRIAL_LIVE_PROBE_LOG=/absolute/path/to/new-probe-log.jsonl \
//! cargo test --locked -p hypertrial-model --test live_probe -- --ignored --nocapture
//! ```
//!
//! Before anything is sent, a failure of the guard, of the credential, of opening the log, or of the worst-case check
//! panics with its reason. Only a call error prints a report: the error variant and what it was charged, and then the probe
//! fails. A completed call prints one JSON object with the fields listed in `success_report`. Neither prints the key,
//! the request body, the headers or the answer.

mod support;

use hypertrial_contracts::{Cost, RecordId, Text};
use hypertrial_model::{
    AllowRule, AntProfile, CallError, ClaudeProvider, Completion, Credential, Diagnostics,
    DiagnosticsHandle, Gateway, MemorySink, Message, OpenAiKey, OpenAiProvider, Part, PriceTable,
    Provider, ProviderError, Request, RetryPolicy, Role, SecretSource, SystemStore, load_api_key,
    load_openai_key,
};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use support::{Reply, Stub};

const ENABLE: &str = "HYPERTRIAL_LIVE_PROBE";
const PROVIDER: &str = "HYPERTRIAL_LIVE_PROBE_PROVIDER";
const MODEL: &str = "HYPERTRIAL_LIVE_PROBE_MODEL";
const MAX_DOLLARS: &str = "HYPERTRIAL_LIVE_PROBE_MAX_DOLLARS";
const LOG: &str = "HYPERTRIAL_LIVE_PROBE_LOG";
const CREDENTIALS: &str = "HYPERTRIAL_LIVE_PROBE_CREDENTIALS";
const ANT_PROFILE: &str = "HYPERTRIAL_LIVE_PROBE_ANT_PROFILE";
/// The output limit for the probe's one call: the orchestration prompt's `MAX_OUTPUT_TOKENS`, so the live call answers
/// whether that limit leaves room for an answer at the default effort. Thinking tokens count toward it.
const PROBE_MAX_OUTPUT_TOKENS: u32 = 8192;
/// The most the probe may be allowed to spend, in micro-dollars, for each provider: one dollar for Anthropic, and a quarter
/// of a dollar for OpenAI. The OpenAI probe's one call reserves less than that (see the test of its reservation).
const MAX_CAP_MICRO_DOLLARS_ANTHROPIC: u64 = 1_000_000;
const MAX_CAP_MICRO_DOLLARS_OPENAI: u64 = 250_000;
const PROMPT: &str =
    "Reply with the JSON object only. Is the Earth round? Set answer to yes or no, and set n to 7.";

/// Where the probe's credential comes from, as chosen by `HYPERTRIAL_LIVE_PROBE_CREDENTIALS`.
#[derive(Debug, PartialEq, Eq)]
enum ProbeCredentials {
    Keychain,
    Ant { profile: Option<String> },
}

/// The provider the probe calls, as chosen by `HYPERTRIAL_LIVE_PROBE_PROVIDER`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeProvider {
    Anthropic,
    OpenAi,
}

impl ProbeProvider {
    /// The provider's name, as the price table names it.
    fn name(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
        }
    }

    /// The most this provider's probe may be capped at, in micro-dollars.
    fn max_cap_micro_dollars(self) -> u64 {
        match self {
            Self::Anthropic => MAX_CAP_MICRO_DOLLARS_ANTHROPIC,
            Self::OpenAi => MAX_CAP_MICRO_DOLLARS_OPENAI,
        }
    }

    /// The same limit as the operator reads it, in dollars.
    fn max_cap_dollars(self) -> &'static str {
        match self {
            Self::Anthropic => "1.00",
            Self::OpenAi => "0.25",
        }
    }
}

/// The settings the probe runs under, read before any credential.
#[derive(Debug, PartialEq, Eq)]
struct Settings {
    provider: ProbeProvider,
    model: String,
    cap: Cost,
    log: PathBuf,
    credentials: ProbeCredentials,
}

/// Checks every probe variable, reading each through `lookup`. Returns the reason the probe must not run, which names
/// the variable. It reads only `HYPERTRIAL_LIVE_PROBE*` names, and never a credential or `PATH`.
fn read_settings(
    lookup: impl Fn(&str) -> Option<String>,
    prices: &PriceTable,
) -> Result<Settings, String> {
    if lookup(ENABLE).as_deref() != Some("1") {
        return Err(format!("{ENABLE} must be set to 1; nothing was sent"));
    }
    let provider = match lookup(PROVIDER).as_deref() {
        None | Some("anthropic") => ProbeProvider::Anthropic,
        Some("openai") => ProbeProvider::OpenAi,
        Some(_) => {
            return Err(format!(
                "{PROVIDER} must be anthropic or openai; nothing was sent"
            ));
        }
    };
    let model = lookup(MODEL).ok_or_else(|| format!("{MODEL} is not set; nothing was sent"))?;
    if prices.provider(&model) != Some(provider.name()) {
        // The value is not echoed: it is whatever the operator typed, and it may be a key. The valid ids of the provider
        // are listed instead.
        let ids: Vec<&str> = prices
            .model_ids()
            .filter(|id| prices.provider(id) == Some(provider.name()))
            .collect();
        return Err(format!(
            "{MODEL} must be one of {}, the models of {}; nothing was sent",
            ids.join(", "),
            provider.name()
        ));
    }
    let dollars =
        lookup(MAX_DOLLARS).ok_or_else(|| format!("{MAX_DOLLARS} is not set; nothing was sent"))?;
    let cap = micro_dollars(&dollars)
        .filter(|micro| (1..=provider.max_cap_micro_dollars()).contains(micro))
        .ok_or_else(|| {
            format!(
                "{MAX_DOLLARS} must be a decimal above 0 and at most {}, with at most six digits after the point; nothing was sent",
                provider.max_cap_dollars()
            )
        })?;
    let log =
        PathBuf::from(lookup(LOG).ok_or_else(|| format!("{LOG} is not set; nothing was sent"))?);
    if !log.is_absolute() {
        return Err(format!("{LOG} must be an absolute path; nothing was sent"));
    }
    if !log.parent().is_some_and(|dir| dir.is_dir()) {
        return Err(format!(
            "the directory of {LOG} does not exist; nothing was sent"
        ));
    }
    if std::fs::symlink_metadata(&log).is_ok() {
        return Err(format!(
            "{LOG} already exists; the probe needs a new log path; nothing was sent"
        ));
    }
    // The profile's name is checked when the sign-in is made, which is before any call. Its value is not echoed here.
    let credentials = match lookup(CREDENTIALS).as_deref() {
        Some("keychain") if lookup(ANT_PROFILE).is_some() => {
            return Err(format!(
                "{ANT_PROFILE} is set, but {CREDENTIALS} is keychain; nothing was sent"
            ));
        }
        Some("keychain") => ProbeCredentials::Keychain,
        Some("ant") if provider == ProbeProvider::OpenAi => {
            return Err(format!(
                "{CREDENTIALS} must be keychain with {PROVIDER}=openai; nothing was sent"
            ));
        }
        Some("ant") => ProbeCredentials::Ant {
            profile: lookup(ANT_PROFILE),
        },
        _ => {
            return Err(format!(
                "{CREDENTIALS} must be keychain or ant; nothing was sent"
            ));
        }
    };
    Ok(Settings {
        provider,
        model,
        cap: Cost::from_micro_dollars(cap),
        log,
        credentials,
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
        ProviderError::CredentialUnreadable { .. } => "CredentialUnreadable".to_owned(),
        ProviderError::Auth { .. } => "Auth".to_owned(),
        ProviderError::RateLimited { .. } => "RateLimited".to_owned(),
        ProviderError::Overloaded { .. } => "Overloaded".to_owned(),
        ProviderError::SpendLimit { .. } => "SpendLimit".to_owned(),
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
        CallError::RetryOverBudget { error, cost, .. } => (
            format!("RetryOverBudget ({})", provider_error_name(error)),
            cost.micro_dollars(),
        ),
        CallError::Log { cost, .. } => ("Log".to_owned(), cost.micro_dollars()),
        CallError::BoundExceeded { actual, .. } => {
            ("BoundExceeded".to_owned(), actual.micro_dollars())
        }
    }
}

/// The one-object report of a completed call. It holds the listed fields only: no answer text, key, request body or
/// header.
fn success_report(
    completion: &Completion,
    model_requested: &str,
    reserved: Cost,
    log: &str,
) -> Value {
    json!({
        "outcome": "completed",
        "model_requested": model_requested,
        "model_echoed": completion.response.model,
        "stop_reason": completion.response.stop_reason,
        "request_id": completion.response.provider_request_id.as_ref().map(hypertrial_model::RequestId::as_str),
        "usage": completion.response.usage,
        "cost_micro_dollars": completion.cost.micro_dollars(),
        "reserved_worst_case_micro_dollars": reserved.micro_dollars(),
        "structured_answer_validated": completion.response.json.is_some(),
        "attempts": completion.attempts,
        "transfer_log": log,
    })
}

/// The diagnostics of the OpenAI provider's last reply, as the probe prints them. A text that the reply did not send is
/// `null`. Each text is under the identifier rule, or `invalid`.
fn diagnostics_report(diagnostics: &Diagnostics) -> Value {
    json!({
        "model": diagnostics.model(),
        "service_tier": diagnostics.service_tier(),
        "status": diagnostics.status(),
        "reasoning_tokens": diagnostics.reasoning_tokens(),
        "content_type": diagnostics.content_type(),
        "http_status": diagnostics.http_status(),
        "error_type": diagnostics.error_type(),
        "error_code": diagnostics.error_code(),
    })
}

/// Adds the provider and its diagnostics to a report, for the OpenAI provider only. The Claude report keeps its fields.
fn with_openai_diagnostics(
    report: &mut Value,
    provider: ProbeProvider,
    handle: Option<&DiagnosticsHandle>,
) {
    if let (ProbeProvider::OpenAi, Some(handle)) = (provider, handle) {
        report["provider"] = json!(provider.name());
        report["diagnostics"] = diagnostics_report(&handle.last());
    }
}

/// The one-object report of a call that failed: the error variant and what it was charged, and nothing else.
fn error_report(error: &CallError, log: &str) -> Value {
    let (variant, charged) = call_error_report(error);
    json!({
        "outcome": "error",
        "error": variant,
        "charged_micro_dollars": charged,
        "transfer_log": log,
    })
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
            (CREDENTIALS, "keychain".to_owned()),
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
            provider: ProbeProvider::Anthropic,
            model: "claude-haiku-5-5".to_owned(),
            cap: Cost::from_micro_dollars(50_000),
            log: absent.clone(),
            credentials: ProbeCredentials::Keychain,
        }
    );

    let mut chosen_ant = good().to_vec();
    chosen_ant[4].1 = "ant".to_owned();
    assert_eq!(
        run(&chosen_ant).expect("ant is a valid source").credentials,
        ProbeCredentials::Ant { profile: None }
    );
    chosen_ant.push((ANT_PROFILE, "work".to_owned()));
    assert_eq!(
        run(&chosen_ant)
            .expect("a profile with ant is valid")
            .credentials,
        ProbeCredentials::Ant {
            profile: Some("work".to_owned())
        }
    );

    let mut keychain_profile = good().to_vec();
    keychain_profile.push((ANT_PROFILE, "sk-ant-fake-profile".to_owned()));
    let reason = run(&keychain_profile).expect_err("a profile is refused with keychain");
    assert!(reason.contains(ANT_PROFILE), "{reason}");
    assert!(reason.contains(CREDENTIALS), "{reason}");
    assert!(!reason.contains("sk-ant"), "{reason}");

    // A value that looks like a key must not reach the message: the source is refused and its value is not echoed.
    let mut unknown_source = good().to_vec();
    unknown_source[4].1 = "sk-ant-fake".to_owned();
    let reason = run(&unknown_source).expect_err("not a credential source");
    assert!(reason.contains(CREDENTIALS), "{reason}");
    assert!(!reason.contains("sk-ant"), "{reason}");

    for missing in [ENABLE, MODEL, MAX_DOLLARS, LOG, CREDENTIALS] {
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
    let reason = run(&unpriced).expect_err("not in the table");
    assert!(reason.contains(MODEL), "{reason}");
    assert!(reason.contains("claude-haiku-5-5"), "{reason}");
    assert!(!reason.contains("claude-unknown-9"), "{reason}");

    // A value that looks like a key must not reach the message: the model is refused and its value is not echoed.
    let mut key_like = good().to_vec();
    key_like[1].1 = "sk-ant-fake".to_owned();
    let reason = run(&key_like).expect_err("a key-like model is not in the table");
    assert!(!reason.contains("sk-ant-fake"), "{reason}");
    assert!(!reason.contains("sk-ant"), "{reason}");

    let mut existing = good().to_vec();
    existing[3].1 = present.to_owned();
    assert!(run(&existing).expect_err("the log exists").contains(LOG));

    let mut relative = good().to_vec();
    relative[3].1 = "probe-log.jsonl".to_owned();
    assert!(run(&relative).expect_err("relative").contains(LOG));

    let mut no_directory = good().to_vec();
    no_directory[3].1 =
        concat!(env!("CARGO_MANIFEST_DIR"), "/no-such-directory/probe.jsonl").to_owned();
    assert!(
        run(&no_directory)
            .expect_err("the log's directory does not exist")
            .contains(LOG)
    );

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
fn the_guard_takes_openai_only_with_its_own_model_and_keychain() {
    let prices = PriceTable::builtin().expect("the builtin price table");
    let absent = concat!(env!("CARGO_MANIFEST_DIR"), "/data/no-such-probe-log.jsonl");
    let base = || {
        vec![
            (ENABLE, "1".to_owned()),
            (PROVIDER, "openai".to_owned()),
            (MODEL, "gpt-6.1-terra".to_owned()),
            (MAX_DOLLARS, "0.25".to_owned()),
            (LOG, absent.to_owned()),
            (CREDENTIALS, "keychain".to_owned()),
        ]
    };
    let run = |pairs: &[(&str, String)]| {
        read_settings(
            |name| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.clone())
            },
            &prices,
        )
    };
    let settled = run(&base()).expect("openai with its model and keychain is valid");
    assert_eq!(settled.provider, ProbeProvider::OpenAi);
    assert_eq!(settled.credentials, ProbeCredentials::Keychain);
    // The OpenAI cap is a quarter of a dollar: 0.25 is the most, and a sixth of a micro-dollar more is refused.
    assert_eq!(settled.cap.micro_dollars(), 250_000);
    let mut above = base();
    above[3].1 = "0.250001".to_owned();
    let reason = run(&above).expect_err("above the OpenAI cap");
    assert!(
        reason.contains("at most 0.25") && !reason.contains("1.00"),
        "{reason}"
    );
    let mut one_dollar = base();
    one_dollar[3].1 = "1".to_owned();
    assert!(
        run(&one_dollar).is_err(),
        "one dollar is above the OpenAI cap"
    );

    let mut with_ant = base();
    with_ant[5].1 = "ant".to_owned();
    let reason = run(&with_ant).expect_err("openai takes the keychain only");
    assert!(
        reason.contains(CREDENTIALS) && reason.contains("openai"),
        "{reason}"
    );

    let mut claude_model = base();
    claude_model[2].1 = "claude-haiku-5-5".to_owned();
    let reason = run(&claude_model).expect_err("a Claude model is not an OpenAI model");
    assert!(reason.contains("gpt-6.1-terra"), "{reason}");
    assert!(!reason.contains("claude-haiku-5-5"), "{reason}");

    let mut unknown = base();
    unknown[1].1 = "gemini".to_owned();
    assert!(
        run(&unknown)
            .expect_err("unknown provider")
            .contains(PROVIDER)
    );

    let mut unset: Vec<_> = base().into_iter().filter(|(k, _)| *k != PROVIDER).collect();
    unset[1].1 = "claude-haiku-5-5".to_owned();
    assert_eq!(
        run(&unset).expect("unset is anthropic").provider,
        ProbeProvider::Anthropic
    );
}

#[test]
fn the_cap_limit_is_one_dollar_for_anthropic_and_a_quarter_for_openai() {
    let prices = PriceTable::builtin().expect("the builtin price table");
    let absent = concat!(env!("CARGO_MANIFEST_DIR"), "/data/no-such-probe-log.jsonl");
    let settings = |provider: &str, model: &str, dollars: &str| {
        vec![
            (ENABLE, "1".to_owned()),
            (PROVIDER, provider.to_owned()),
            (MODEL, model.to_owned()),
            (MAX_DOLLARS, dollars.to_owned()),
            (LOG, absent.to_owned()),
            (CREDENTIALS, "keychain".to_owned()),
        ]
    };
    let run = |pairs: &[(&str, String)]| {
        read_settings(
            |name| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.clone())
            },
            &prices,
        )
    };
    let anthropic = run(&settings("anthropic", "claude-haiku-5-5", "1.00"))
        .expect("anthropic at one dollar is accepted");
    assert_eq!(anthropic.cap.micro_dollars(), 1_000_000);
    let reason = run(&settings("anthropic", "claude-haiku-5-5", "1.000001"))
        .expect_err("above the anthropic cap");
    assert!(
        reason.contains("at most 1.00") && !reason.contains("0.25"),
        "{reason}"
    );
    let openai = run(&settings("openai", "gpt-6.1-terra", "0.25")).expect("openai at a quarter");
    assert_eq!(openai.cap.micro_dollars(), 250_000);
    let reason =
        run(&settings("openai", "gpt-6.1-terra", "0.250001")).expect_err("above the openai cap");
    assert!(
        reason.contains("at most 0.25") && !reason.contains("1.00"),
        "{reason}"
    );
}

/// The worst case the probe's one OpenAI call would reserve, from the gateway the probe makes, with a fake key and no
/// network: `worst_case` sends nothing. The probe's cap is a quarter of a dollar, and this shows the call fits under it.
#[test]
fn the_probes_one_openai_call_reserves_less_than_its_cap() {
    let log = std::env::temp_dir().join(format!(
        "hypertrial-probe-reservation-{}.jsonl",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&log);
    let key = OpenAiKey::new("sk-FAKE-OPENAI-PROBE-RESERVATION-0123456789")
        .expect("the fake key has the shape");
    let gateway = Gateway::open(
        Box::new(OpenAiProvider::new(key)),
        Arc::new(PriceTable::builtin().expect("the builtin price table")),
        Cost::from_micro_dollars(250_000),
        AllowRule::default(),
        &log,
    )
    .expect("a new log");
    let reserved = gateway
        .worst_case(&probe_request(
            "gpt-6.1-terra",
            "2026-12-24T10:00:00Z".to_owned(),
        ))
        .expect("the probe's call is within the OpenAI cap");
    drop(gateway);
    let _ = std::fs::remove_file(&log);
    assert!(reserved.micro_dollars() > 0);
    assert!(
        reserved.micro_dollars() <= 250_000,
        "the reservation {} micro-dollars is above the cap",
        reserved.micro_dollars()
    );
    eprintln!(
        "probe reservation for gpt-6.1-terra: {} micro-dollars",
        reserved.micro_dollars()
    );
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
    assert_eq!(request.max_output_tokens, 8192);
}

/// A 200 reply to the probe, holding the answer `{"answer":"yes","n":7}`, with `request_id` as its `request-id` header
/// when one is given.
fn probe_reply(request_id: Option<&str>) -> Reply {
    let body = r#"{"id":"msg_probe","type":"message","model":"claude-haiku-5-5","content":[{"type":"text","text":"{\"answer\":\"yes\",\"n\":7}"}],"stop_reason":"end_turn","usage":{"input_tokens":120,"output_tokens":30,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}"#;
    match request_id {
        Some(id) => Reply::message_with(body, &[("request-id", id)]),
        None => Reply::message_with(body, &[]),
    }
}

/// A completion from the real provider path, against a loopback stub that answers with `reply`. Only tests build one.
fn completion_from(reply: Reply) -> Completion {
    let stub = Stub::start(vec![reply]);
    let provider = ClaudeProvider::with_loopback_base_url_for_tests(support::key(), &stub.base_url)
        .expect("a loopback base URL");
    let gateway = Gateway::new(
        Box::new(provider),
        Arc::new(PriceTable::builtin().expect("the builtin price table")),
        Cost::from_micro_dollars(1_000_000),
        AllowRule::default(),
        Arc::new(MemorySink::new()),
        &[],
    )
    .expect("a new log");
    gateway
        .call(&probe_request(
            "claude-haiku-5-5",
            "2026-12-19T00:00:00Z".to_owned(),
        ))
        .expect("the stub answers the probe request")
}

#[test]
fn the_success_report_holds_only_the_listed_fields_and_no_answer_text() {
    let completion = completion_from(probe_reply(Some("req_probe_1")));
    assert_eq!(completion.response.text, r#"{"answer":"yes","n":7}"#);
    let report = success_report(
        &completion,
        "claude-haiku-5-5",
        Cost::from_micro_dollars(2_900),
        "/abs/probe.jsonl",
    );

    let keys: BTreeSet<&str> = report
        .as_object()
        .expect("the report is an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "outcome",
            "model_requested",
            "model_echoed",
            "stop_reason",
            "request_id",
            "usage",
            "cost_micro_dollars",
            "reserved_worst_case_micro_dollars",
            "structured_answer_validated",
            "attempts",
            "transfer_log",
        ])
    );
    // A string in the report is serialized with its quotes escaped, so the answer would appear in that form.
    let text = report.to_string();
    assert!(!text.contains(&completion.response.text.replace('"', "\\\"")));
    assert!(!text.contains(support::FAKE_KEY));
    assert_eq!(report["request_id"], "req_probe_1");
    assert_eq!(report["model_echoed"], "claude-haiku-5-5");
    assert_eq!(report["structured_answer_validated"], true);
    assert_eq!(report["attempts"], 1);
    assert_eq!(
        report["cost_micro_dollars"],
        completion.cost.micro_dollars()
    );
}

#[test]
fn the_report_gives_null_for_a_missing_request_id_and_invalid_for_a_malformed_one() {
    let reserved = Cost::from_micro_dollars(1);
    let absent = success_report(
        &completion_from(probe_reply(None)),
        "claude-haiku-5-5",
        reserved,
        "/abs/a.jsonl",
    );
    assert_eq!(absent["request_id"], Value::Null);

    let malformed = success_report(
        &completion_from(probe_reply(Some("has spaces in it"))),
        "claude-haiku-5-5",
        reserved,
        "/abs/a.jsonl",
    );
    assert_eq!(malformed["request_id"], "invalid");
}

#[test]
fn the_error_report_names_the_variant_and_its_charge_only() {
    let provider = error_report(
        &CallError::Provider {
            error: ProviderError::Malformed {
                reason: "the reply was cut short",
                usage: None,
                model: None,
            },
            attempts: 1,
            waits: Vec::new(),
            cost: Cost::from_micro_dollars(27),
        },
        "/abs/p.jsonl",
    );
    let keys: BTreeSet<&str> = provider
        .as_object()
        .expect("the report is an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        BTreeSet::from(["outcome", "error", "charged_micro_dollars", "transfer_log"])
    );
    assert_eq!(provider["outcome"], "error");
    assert_eq!(
        provider["error"],
        "Provider (Malformed: the reply was cut short)"
    );
    assert_eq!(provider["charged_micro_dollars"], 27);

    let unknown = error_report(
        &CallError::UnknownModel("claude-unknown-9".to_owned()),
        "/abs/p.jsonl",
    );
    assert_eq!(unknown["error"], "UnknownModel");
    assert_eq!(unknown["charged_micro_dollars"], 0);
}

/// The one live call. Ignored: it spends real money and reads a credential. See the module documentation.
#[test]
#[ignore = "spends real money and reads a credential: run once, supervised, with the probe variables set"]
fn one_structured_call_to_the_live_provider() {
    let prices = PriceTable::builtin().expect("the builtin price table");
    let settings = read_settings(|name| std::env::var(name).ok(), &prices)
        .unwrap_or_else(|reason| panic!("the live probe did not start: {reason}"));
    // The credential is chosen only after the guard has passed. An `ant` profile is checked here, and `ant` itself runs
    // only when the first attempt fetches its token.
    let (provider, diagnostics): (Box<dyn Provider>, Option<DiagnosticsHandle>) =
        match (settings.provider, &settings.credentials) {
            (ProbeProvider::Anthropic, ProbeCredentials::Keychain) => {
                let key = load_api_key(&SystemStore::new(), &SecretSource::anthropic_keychain())
                    .unwrap_or_else(|error| panic!("the live probe did not start: {error}"));
                (
                    Box::new(ClaudeProvider::with_credential(Credential::ApiKey(key))),
                    None,
                )
            }
            (ProbeProvider::Anthropic, ProbeCredentials::Ant { profile }) => {
                let profile = AntProfile::on_path(profile.as_deref())
                    .unwrap_or_else(|error| panic!("the live probe did not start: {error}"));
                (
                    Box::new(ClaudeProvider::with_credential(Credential::Ant(profile))),
                    None,
                )
            }
            (ProbeProvider::OpenAi, ProbeCredentials::Keychain) => {
                let key = load_openai_key(&SystemStore::new(), &SecretSource::openai_keychain())
                    .unwrap_or_else(|error| panic!("the live probe did not start: {error}"));
                let provider = OpenAiProvider::new(key);
                let handle = provider.diagnostics();
                (Box::new(provider), Some(handle))
            }
            (ProbeProvider::OpenAi, ProbeCredentials::Ant { .. }) => {
                panic!("the live probe did not start: openai takes the keychain only")
            }
        };

    let gateway = Gateway::open(
        provider,
        Arc::new(prices),
        settings.cap,
        AllowRule::default(),
        &settings.log,
    )
    .unwrap_or_else(|error| panic!("the transfer log could not be opened: {error}"))
    .with_retry(RetryPolicy {
        max_attempts: 1,
        ..RetryPolicy::default()
    });
    let log = settings.log.display().to_string();

    let request = probe_request(&settings.model, now_rfc3339());
    let reserved = gateway
        .worst_case(&request)
        .unwrap_or_else(|error| panic!("the request was refused before sending: {error}"));

    match gateway.call(&request) {
        Ok(completion) => {
            let mut report = success_report(&completion, &settings.model, reserved, &log);
            with_openai_diagnostics(&mut report, settings.provider, diagnostics.as_ref());
            println!("{report}");
        }
        Err(error) => {
            let mut report = error_report(&error, &log);
            with_openai_diagnostics(&mut report, settings.provider, diagnostics.as_ref());
            println!("{report}");
            let (variant, _) = call_error_report(&error);
            panic!("the live probe did not complete: {variant}");
        }
    }
}
