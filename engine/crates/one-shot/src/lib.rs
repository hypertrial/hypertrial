//! `hypertrial-one-shot`: one read of a code change by an OpenAI model, for the comparison of Gate 2A. It is a measuring tool:
//! `hypertrial` does not use it. The provider, key, prices, limit, retries, redaction and transfer log are the model crate's.
//! The rules are in `docs/v2-one-shot-reader.md` and the crate's README.

pub mod args;
pub mod input;

use hypertrial_contracts::Cost;
use hypertrial_model::{
    AllowRule, CallError, Completion, Gateway, Included, LogEvent, OpenAiKey, PriceTable, Provider,
    ProviderError, REASONING_EFFORT, RetryPolicy, SecretSource, SecretStore, Usage,
    load_openai_key, read_log,
};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The format of the output object.
pub const FORMAT: &str = "hypertrial-one-shot/1";
/// The attempt limit of an OpenAI attempt, as the engine's own `OPENAI_DEADLINE` gives it.
const OPENAI_DEADLINE: Duration = Duration::from_secs(3600);

/// Where a run gets its key and its provider. Production passes the macOS Keychain and the OpenAI endpoint. A test passes a
/// fake store and a loopback stub, so it reads no Keychain and reaches no network.
pub struct Ports<'a> {
    pub store: &'a dyn SecretStore,
    pub provider: &'a dyn Fn(OpenAiKey) -> Box<dyn Provider>,
    /// The caller's timestamp for the transfer log, RFC 3339 UTC.
    pub recorded_at: &'a str,
}

/// What a run prints: the exit code, the output object (empty on a usage error) and the usage error (empty otherwise).
#[derive(Debug, PartialEq, Eq)]
pub struct Run {
    pub exit: i32,
    pub stdout: String,
    pub stderr: String,
}

/// The outcome of a run, as the output names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    Refused,
    CutOff,
    Malformed,
    NotSent,
    Budget,
    Failed,
}

impl Outcome {
    /// The word the output gives the outcome.
    pub fn word(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Refused => "refused",
            Self::CutOff => "cut-off",
            Self::Malformed => "malformed",
            Self::NotSent => "not-sent",
            Self::Budget => "budget",
            Self::Failed => "failed",
        }
    }

    /// The exit code: 0 for a completed read, 3 for any other outcome.
    fn exit(self) -> i32 {
        match self {
            Self::Completed => 0,
            _ => 3,
        }
    }
}

/// What the call produced, before it is printed.
struct View {
    outcome: Outcome,
    review: Option<String>,
    reason: Option<String>,
    model_replied: Option<String>,
    usage: Option<Usage>,
}

impl View {
    /// An outcome with no answer and no reply from the model.
    fn stop(outcome: Outcome, reason: impl Into<String>) -> Self {
        Self {
            outcome,
            review: None,
            reason: Some(reason.into()),
            model_replied: None,
            usage: None,
        }
    }

    /// An outcome of a provider error, with the model and usage the error carries.
    fn of_error(outcome: Outcome, reason: impl Into<String>, error: &ProviderError) -> Self {
        Self {
            outcome,
            review: None,
            reason: Some(reason.into()),
            model_replied: error.model().map(str::to_owned),
            usage: error.usage(),
        }
    }
}

/// What the output reports about the run's inputs and its log.
struct Context<'a> {
    model: &'a str,
    summary: &'a input::Summary,
    log: &'a Path,
}

/// Runs one read. The arguments are the command line without the program's name.
pub fn run(args: &[String], ports: &Ports<'_>) -> Run {
    let options = match args::parse(args) {
        Ok(options) => options,
        Err(message) => return usage(&message),
    };
    let prices = match PriceTable::builtin() {
        Ok(prices) => prices,
        Err(error) => return usage(&format!("the price table: {error}")),
    };
    if prices.provider(&options.model) != Some("openai") {
        return usage("--model is not an OpenAI model with a price");
    }
    if let Err(message) = fresh_log(&options.transfer_log) {
        return usage(&message);
    }
    let prompt = match fs::read(&options.prompt_file) {
        Ok(prompt) => prompt,
        Err(error) => return usage(&format!("--prompt-file: {error}")),
    };
    let built = match input::build(
        &options.workspace,
        &prompt,
        &options.model,
        ports.recorded_at,
    ) {
        Ok(built) => built,
        Err(message) => return usage(&message),
    };
    // The key is read before the request and the budget are looked at, so a key that cannot be read is a usage error first.
    // Nothing was sent or written. A key that cannot be read, or a Keychain that gives no answer in time, is exit 2.
    let key = match load_openai_key(ports.store, &SecretSource::openai_keychain()) {
        Ok(key) => key,
        Err(error) => return usage(&format!("the API key could not be read: {error}")),
    };
    let context = Context {
        model: &options.model,
        summary: &built.summary,
        log: &options.transfer_log,
    };
    let request = match built.request {
        Ok(request) => request,
        Err(reason) => return finish(View::stop(Outcome::NotSent, reason), &context, 0, 0),
    };
    let gateway = match Gateway::open(
        (ports.provider)(key),
        Arc::new(prices),
        options.max_cost,
        allow_rule(),
        &options.transfer_log,
    ) {
        Ok(gateway) => gateway.with_retry(RetryPolicy {
            deadline: OPENAI_DEADLINE,
            ..RetryPolicy::default()
        }),
        Err(error) => {
            return usage(&format!(
                "the transfer log {}: {error}",
                options.transfer_log.display()
            ));
        }
    };
    let spent = || gateway.budget().spent().micro_dollars();
    let worst = match gateway.worst_case(&request) {
        Ok(worst) => worst,
        Err(error) => {
            let view = refusal(error);
            return finish(view, &context, spent(), 0);
        }
    };
    let remaining = gateway.budget().remaining();
    if worst.micro_dollars() > remaining.micro_dollars() {
        let reason = format!(
            "the worst case of this call is {} and {} is left under --max-dollars; nothing was sent",
            usd(worst.micro_dollars()),
            usd(remaining.micro_dollars())
        );
        return finish(View::stop(Outcome::Budget, reason), &context, spent(), 0);
    }
    let started = Instant::now();
    let result = gateway.call(&request);
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let view = match result {
        Ok(completion) => completed(completion),
        Err(error) => error_view(error),
    };
    finish(view, &context, spent(), elapsed_ms)
}

/// The usage error: one line on standard error, and no object.
fn usage(message: &str) -> Run {
    Run {
        exit: 2,
        stdout: String::new(),
        stderr: format!("error: {message}"),
    }
}

/// The transfer log must not exist, or must be empty. One log belongs to one run.
fn fresh_log(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.len() == 0 && !meta.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(format!(
            "{} exists and is not empty, or is a link; a run needs a new transfer log",
            path.display()
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// The source allowed by the gateway: a sent file of the workspace, by its name. Every other source is refused.
fn allow_rule() -> AllowRule {
    AllowRule::default().with_predicate(
        |inclusion| matches!(inclusion, Included::Path(path) if input::is_allowed_source(path)),
    )
}

/// The view of a completed call. A review must be non-empty text.
fn completed(completion: Completion) -> View {
    let response = completion.response;
    let model_replied = Some(response.model.clone());
    let usage = Some(response.usage);
    let review = response
        .json
        .as_ref()
        .and_then(|value| value.get("review"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let malformed = |reason: &str| View {
        outcome: Outcome::Malformed,
        review: None,
        reason: Some(reason.to_owned()),
        model_replied: model_replied.clone(),
        usage,
    };
    match review {
        Some(text) if text.trim().is_empty() => {
            malformed("the review is empty or only white space")
        }
        Some(text) => View {
            outcome: Outcome::Completed,
            review: Some(text),
            reason: None,
            model_replied: model_replied.clone(),
            usage,
        },
        None => malformed("the reply has no review"),
    }
}

/// The view of a call that did not complete.
fn error_view(error: CallError) -> View {
    match error {
        CallError::Provider {
            error,
            cost,
            attempts,
            ..
        } if attempts > 0 => provider_view(&error, cost),
        CallError::RetryOverBudget { error, .. } => {
            let reason = format!(
                "the budget could not cover a retry after: {}",
                error.phrase()
            );
            View::of_error(Outcome::Budget, reason, &error)
        }
        // The reply is kept when the provider sent one; its model and usage are then reported. A failed reply that exceeded
        // the bound carries none.
        CallError::BoundExceeded { completion, .. } => {
            let reason = "the provider reported more tokens than the reservation allowed";
            match completion {
                Some(completion) => View {
                    outcome: Outcome::Failed,
                    review: None,
                    reason: Some(reason.to_owned()),
                    model_replied: Some(completion.response.model.clone()),
                    usage: Some(completion.response.usage),
                },
                None => View::stop(Outcome::Failed, reason),
            }
        }
        // The error does not say whether the intent or the outcome could not be written. The outcome write can follow a
        // billed reply, so the call is `failed` rather than `not-sent`.
        CallError::Log { .. } => View::stop(
            Outcome::Failed,
            "the transfer log could not record the call",
        ),
        other => refusal(other),
    }
}

/// The view of a provider error that ended the call. An error that came before any byte was sent, and was not charged,
/// is `not-sent`; every other provider error is `failed`, unless the reply itself was refused, cut off or malformed.
fn provider_view(error: &ProviderError, cost: Cost) -> View {
    let nothing_sent = matches!(
        error,
        ProviderError::CredentialUnreadable { .. }
            | ProviderError::InvalidRequest { status: None, .. }
            | ProviderError::Transport {
                before_send: true,
                ..
            }
    );
    match error {
        ProviderError::Refused { .. } => {
            View::of_error(Outcome::Refused, "the model declined to answer", error)
        }
        ProviderError::Truncated { .. } => View::of_error(
            Outcome::CutOff,
            "the answer reached the output limit before it ended",
            error,
        ),
        ProviderError::Malformed { reason, .. } => {
            View::of_error(Outcome::Malformed, *reason, error)
        }
        _ if nothing_sent && cost.micro_dollars() == 0 => {
            View::stop(Outcome::NotSent, error.phrase())
        }
        _ => View::of_error(Outcome::Failed, error.phrase(), error),
    }
}

/// The view of a refusal before the send, and of the gateway's own stops. Nothing was sent for these.
fn refusal(error: CallError) -> View {
    match error {
        CallError::InvalidRequest(invalid) => View::stop(
            Outcome::NotSent,
            format!("the request is invalid: {}", invalid.reason()),
        ),
        CallError::DuplicateCallId(_) => {
            View::stop(Outcome::NotSent, "the call id is already in the log")
        }
        CallError::NotAllowed(_) => View::stop(
            Outcome::NotSent,
            "the allow rule does not permit a source of this call",
        ),
        CallError::UnknownModel(_) => View::stop(Outcome::NotSent, "the model has no price"),
        CallError::Pricing(_) => View::stop(Outcome::NotSent, "the call cannot be priced"),
        // The request could not be encoded, so nothing was sent.
        CallError::Provider {
            error, attempts: 0, ..
        } => View::stop(Outcome::NotSent, error.phrase()),
        CallError::OverBudget(_) => View::stop(
            Outcome::Budget,
            "the reservation does not fit under --max-dollars",
        ),
        other => View::stop(Outcome::Failed, format!("the call failed: {other}")),
    }
}

/// Builds the output object and the exit code. The attempts and the request id of the last attempt come from the transfer log,
/// which the call wrote, so they are the log's facts.
fn finish(view: View, context: &Context<'_>, spent_micro: u64, elapsed_ms: u64) -> Run {
    let (attempts, request_id) = log_facts(context.log);
    let object = json!({
        "format": FORMAT,
        "outcome": view.outcome.word(),
        "review": view.review,
        "reason": view.reason,
        "provider": "openai",
        "model_requested": context.model,
        "model_replied": view.model_replied,
        "effort": REASONING_EFFORT,
        "request_id": request_id,
        "usage": usage_json(view.usage),
        "spent_usd": usd(spent_micro),
        "attempts": attempts,
        "elapsed_ms": elapsed_ms,
        "input": {
            "files_sent": context.summary.files_sent,
            "bytes_sent": context.summary.bytes_sent,
            "not_shown": listed_json(&context.summary.not_shown),
            "removed": listed_json(&context.summary.removed),
            "links": listed_json(&context.summary.links),
            "ignored": context.summary.ignored,
        },
    });
    Run {
        exit: view.outcome.exit(),
        stdout: object.to_string(),
        stderr: String::new(),
    }
}

/// The listed entries as the output gives them. A mark that the entry does not have is `null`.
fn listed_json(items: &[input::Listed]) -> Vec<Value> {
    items
        .iter()
        .map(|item| {
            json!({
                "path": item.path,
                "bytes": item.bytes,
                "change": item.change.map(input::Change::name),
            })
        })
        .collect()
}

/// The attempts made and the request id of the last of them, as the transfer log records them. An attempt counts when the log
/// holds its intent, written before it was sent, or its outcome. The id is the last attempt's, or none when that attempt has no
/// outcome in the log. Zero attempts and no id when the log holds none, or cannot be read.
fn log_facts(path: &Path) -> (u32, Option<String>) {
    let Ok(text) = fs::read_to_string(path) else {
        return (0, None);
    };
    let Ok(events) = read_log(&text) else {
        return (0, None);
    };
    let mut attempts = 0;
    let mut request_id = None;
    for event in events {
        match event {
            // An intent starts an attempt, so an id from an earlier attempt is no longer the last attempt's.
            LogEvent::Intent(entry) => {
                attempts = attempts.max(entry.attempt);
                request_id = None;
            }
            LogEvent::Outcome(entry) if entry.attempt > 0 => {
                attempts = attempts.max(entry.attempt);
                request_id = entry.provider_request_id;
            }
            _ => {}
        }
    }
    (attempts, request_id)
}

fn usage_json(usage: Option<Usage>) -> Value {
    match usage {
        Some(usage) => json!({
            "input_tokens": usage.input_tokens,
            "output_tokens": usage.output_tokens,
            "cache_read_tokens": usage.cache_read_tokens,
            "cache_write_tokens": usage.cache_write_tokens,
        }),
        None => Value::Null,
    }
}

/// Micro-dollars as a decimal string with six digits.
fn usd(micro: u64) -> String {
    format!("{}.{:06}", micro / 1_000_000, micro % 1_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gateway_takes_only_a_sent_file_or_the_diff_as_a_source() {
        let rule = allow_rule();
        let allowed = [
            Included::Path("revision1/a.py".to_owned()),
            Included::Path("change/docs/guide.md".to_owned()),
            Included::Path(input::DIFF_PATH.to_owned()),
        ];
        assert!(rule.check(&allowed).is_ok());
        for path in [
            "notes.txt",
            "change/settings.toml",
            "change.diff.bak",
            "change/uv.lock",
        ] {
            let refused = [Included::Path(path.to_owned())];
            assert!(rule.check(&refused).is_err(), "{path} must be refused");
        }
    }

    #[test]
    fn a_failure_before_the_send_is_not_sent_only_when_nothing_was_charged() {
        let refused = ProviderError::Transport {
            before_send: true,
            message: "the connection was refused",
        };
        assert_eq!(
            provider_view(&refused, Cost::from_micro_dollars(0)).outcome,
            Outcome::NotSent
        );
        assert_eq!(
            provider_view(&refused, Cost::from_micro_dollars(1)).outcome,
            Outcome::Failed
        );
    }
}
