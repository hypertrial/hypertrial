//! Reading one run. The runner's result is a fact about the container; this module decides what the harness said.
//! Anything that is not one well-formed report with this run's nonce and the pinned harness digest is `error`, never
//! `passed` or `failed`.

use crate::stub::Stub;
use hypertrial_contracts::{RunOutcome, Symbol};
use hypertrial_runner::{Outcome, RunResult};
use serde_json::Value;
use std::collections::BTreeMap;

/// The `report` field every report carries.
pub const REPORT_KIND: &str = "hypertrial-trace-report";
/// The `version` field every report carries.
pub const REPORT_VERSION: u64 = 2;
/// The isolation a report must claim before the crate reads it as evidence.
pub const ISOLATION: &str = "non-dumpable";

/// What one run said, read by the rules above.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunVerdict {
    /// `passed`, `failed` or `error`.
    pub outcome: RunOutcome,
    /// Why the outcome is `error`, when it is. Empty otherwise.
    pub reason: Option<String>,
    /// The symbols the run entered, sorted and without repeats. Empty unless the report was well formed.
    pub reached: Vec<Symbol>,
    /// Each step of the trace, in order: whether one of its rounds mismatched, the symbols it entered, and the position of
    /// its last mismatch. Empty unless the report was well formed.
    pub(crate) steps: Vec<StepReach>,
    /// The position, in the order the steps ran, at which each reached symbol was first entered. Empty unless the report
    /// was well formed.
    pub(crate) entered: BTreeMap<Symbol, usize>,
    /// The report as parsed, without its `nonce` field, or `null` when none could be read. It is recorded in the log.
    pub report: Value,
    /// True when the run was stubbed and the harness could not apply the stub to the subject. The outcome is `error`.
    pub(crate) not_applicable: bool,
    /// How many times the stub received a call during the run. Zero for a normal run, and for a stub that was not applied.
    pub(crate) stub_calls: u64,
}

impl RunVerdict {
    fn error(reason: impl Into<String>, report: Value) -> Self {
        Self {
            outcome: RunOutcome::Error,
            reason: Some(reason.into()),
            reached: Vec::new(),
            steps: Vec::new(),
            entered: BTreeMap::new(),
            report,
            not_applicable: false,
            stub_calls: 0,
        }
    }
}

/// One step as the harness judged it, over all its rounds: whether a round mismatched, the symbols it entered, and the
/// position of its last mismatch. The positions count the executed items in the order they ran, as `entered` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StepReach {
    /// True when a round's call or one of its observations mismatched its expectation.
    pub(crate) mismatched: bool,
    /// The symbols entered in the rounds that mismatched.
    pub(crate) mismatch_reached: Vec<Symbol>,
    /// The position of the step's last mismatch, or `None` when no round mismatched.
    pub(crate) last_mismatch: Option<usize>,
}

/// The verdict on one run. `nonce` is the nonce the run was given on standard input; `pinned_sha256` is the digest the
/// harness must report. `stub` is the stub the run was given, or `None` for a normal run: a normal run's report must carry
/// no stub, and a stubbed run's report must name its own stub. The report it returns has no `nonce` field: the nonce is
/// checked here and then dropped, so a log that holds the report does not depend on the nonce, and the same runs give the
/// same log whatever nonce they used.
pub fn judge(run: &RunResult, nonce: &str, pinned_sha256: &str, stub: Option<&Stub>) -> RunVerdict {
    let mut verdict = judge_run(run, nonce, pinned_sha256, stub);
    if let Some(fields) = verdict.report.as_object_mut() {
        fields.remove("nonce");
    }
    verdict
}

fn judge_run(run: &RunResult, nonce: &str, pinned_sha256: &str, stub: Option<&Stub>) -> RunVerdict {
    match run.outcome {
        Outcome::Exited { code: 0 } => judge_report(run, nonce, pinned_sha256, stub),
        Outcome::Exited { code } => RunVerdict::error(
            format!("the harness exited with status {code}; a report is required"),
            Value::Null,
        ),
        Outcome::TimedOut => RunVerdict::error("the run timed out", Value::Null),
        Outcome::OutOfMemory => RunVerdict::error("the run ran out of memory", Value::Null),
        Outcome::OutputLimitExceeded => {
            RunVerdict::error("the run exceeded its output limit", Value::Null)
        }
        _ => RunVerdict::error(
            "the run ended in a way this crate does not know",
            Value::Null,
        ),
    }
}

fn judge_report(
    run: &RunResult,
    nonce: &str,
    pinned_sha256: &str,
    stub: Option<&Stub>,
) -> RunVerdict {
    if run.stdout_truncated {
        return RunVerdict::error("the report exceeded the output limit", Value::Null);
    }
    // The report is the only thing on standard output, so one trailing newline is allowed and nothing else.
    let text = run.stdout.strip_suffix(b"\n").unwrap_or(&run.stdout);
    let report: Value = match serde_json::from_slice(text) {
        Ok(value) => value,
        Err(error) => {
            return RunVerdict::error(
                format!("standard output is not one JSON report: {error}"),
                Value::Null,
            );
        }
    };
    let Some(fields) = report.as_object() else {
        return RunVerdict::error("the report is not a JSON object", report);
    };
    let text_field = |name: &str| fields.get(name).and_then(Value::as_str);
    if text_field("report") != Some(REPORT_KIND)
        || fields.get("version").and_then(Value::as_u64) != Some(REPORT_VERSION)
    {
        return RunVerdict::error("the output is not a trace report of this version", report);
    }
    if text_field("nonce") != Some(nonce) {
        return RunVerdict::error("the report does not carry this run's nonce", report);
    }
    if text_field("harness_sha256") != Some(pinned_sha256) {
        return RunVerdict::error(
            "the report names a harness that is not the pinned one",
            report,
        );
    }
    if text_field("isolation") != Some(ISOLATION) {
        return RunVerdict::error(
            "the harness did not make itself non-dumpable, so its report is not trusted",
            report,
        );
    }
    // A refused run carries the harness's own reason, which says more than a missing echo does.
    let refused = text_field("outcome") == Some("error") && fields.get("stub").is_none();
    let (status, stub_calls) = match judge_echo(fields.get("stub"), stub) {
        Ok(echoed) => echoed,
        Err(_) if refused && text_field("reason").is_some() => {
            let reason = text_field("reason").unwrap_or_default().to_owned();
            return RunVerdict::error(reason, report);
        }
        Err(reason) => return RunVerdict::error(reason, report),
    };
    let outcome = match text_field("outcome") {
        Some("passed") => RunOutcome::Passed,
        Some("failed") => RunOutcome::Failed,
        Some("error") => RunOutcome::Error,
        _ => return RunVerdict::error("the report has no known outcome", report),
    };
    // The harness reports a stub's status with its outcome: `not_applicable` and `not_run` both end in `error`.
    let mut not_applicable = false;
    match (status, outcome) {
        (Some("not_applicable"), RunOutcome::Error) => not_applicable = true,
        (Some("not_applicable"), _) => {
            return RunVerdict::error(
                "the report says the stub is not applicable, but the run did not end in error",
                report,
            );
        }
        (Some("not_run"), RunOutcome::Error) | (Some("applied") | None, _) => {}
        (Some("not_run"), _) => {
            return RunVerdict::error(
                "the report says the stub was not applied, but the run did not end in error",
                report,
            );
        }
        _ => {}
    }
    let Some(steps) = step_reaches(fields.get("steps")) else {
        return RunVerdict::error("the report's steps are malformed", report);
    };
    let reached = match reached_symbols(fields.get("reached")) {
        Some(symbols) => symbols,
        None => return RunVerdict::error("the report's reached symbols are malformed", report),
    };
    let Some(entered) = entered_positions(fields.get("entered"), &reached) else {
        return RunVerdict::error("the report's entered positions are malformed", report);
    };
    let reason = match outcome {
        RunOutcome::Error => Some(
            text_field("reason")
                .map_or_else(|| "the harness reported an error".to_owned(), str::to_owned),
        ),
        _ => None,
    };
    RunVerdict {
        outcome,
        reason,
        reached,
        steps,
        entered,
        report,
        not_applicable,
        stub_calls,
    }
}

/// The stub a report echoes, checked against the stub the run was given. A normal run's report echoes none, and returns
/// no status and no calls. A stubbed run's report echoes exactly its own `kind`, `subject`, `status` and `calls`, where
/// `calls` is a count of the stub's calls: zero unless the status is `applied`, since a stub that was not applied was
/// never called. Returns the status and the calls, or the reason the echo is refused.
fn judge_echo(
    echo: Option<&Value>,
    stub: Option<&Stub>,
) -> Result<(Option<&'static str>, u64), String> {
    let Some(stub) = stub else {
        return match echo {
            None => Ok((None, 0)),
            Some(_) => Err("the report carries a stub, but this run was not given one".to_owned()),
        };
    };
    let Some(echo) = echo else {
        return Err("the report does not carry the stub this run was given".to_owned());
    };
    let Some(fields) = echo.as_object() else {
        return Err("the report's stub is not an object".to_owned());
    };
    if fields.len() != 4 {
        return Err(
            "the report's stub has fields other than kind, subject, status and calls".to_owned(),
        );
    }
    if fields.get("kind").and_then(Value::as_str) != Some(stub.kind.name()) {
        return Err("the report's stub is not the kind this run was given".to_owned());
    }
    if fields.get("subject").and_then(Value::as_str) != Some(stub.subject.as_str()) {
        return Err("the report's stub is not the subject this run was given".to_owned());
    }
    let status = match fields.get("status").and_then(Value::as_str) {
        Some("applied") => "applied",
        Some("not_applicable") => "not_applicable",
        Some("not_run") => "not_run",
        _ => return Err("the report's stub has no known status".to_owned()),
    };
    let Some(calls) = fields.get("calls").and_then(Value::as_u64) else {
        return Err("the report's stub calls are not a count".to_owned());
    };
    if status != "applied" && calls != 0 {
        return Err("the report's stub was not applied, so it cannot have calls".to_owned());
    }
    Ok((Some(status), calls))
}

/// The reached symbols of a report: each a symbol, sorted and without repeats. `None` when the field is not a list of
/// symbols.
fn reached_symbols(field: Option<&Value>) -> Option<Vec<Symbol>> {
    let items = field?.as_array()?;
    let mut symbols = items
        .iter()
        .map(|item| item.as_str().and_then(|name| Symbol::new(name).ok()))
        .collect::<Option<Vec<Symbol>>>()?;
    symbols.sort();
    symbols.dedup();
    Some(symbols)
}

/// The entered positions of a report: an object from each reached symbol to the position it was first entered. `None`
/// when the field is not such an object, or its symbols are not exactly the reached symbols.
fn entered_positions(field: Option<&Value>, reached: &[Symbol]) -> Option<BTreeMap<Symbol, usize>> {
    let fields = field?.as_object()?;
    let entered = fields
        .iter()
        .map(|(name, position)| {
            let symbol = Symbol::new(name).ok()?;
            let position = usize::try_from(position.as_u64()?).ok()?;
            Some((symbol, position))
        })
        .collect::<Option<BTreeMap<Symbol, usize>>>()?;
    let keys: Vec<&Symbol> = entered.keys().collect();
    let expected: Vec<&Symbol> = reached.iter().collect();
    (keys == expected).then_some(entered)
}

/// The steps of a report: each a status, the symbols its mismatched rounds entered, and the position of its last
/// mismatch. `None` when the field is not a list of such steps.
fn step_reaches(field: Option<&Value>) -> Option<Vec<StepReach>> {
    field?
        .as_array()?
        .iter()
        .map(|step| {
            let mismatched = match step.get("status")?.as_str()? {
                "mismatched" => true,
                "matched" | "unattempted" | "skipped" => false,
                _ => return None,
            };
            let last_mismatch = match step.get("last_mismatch")? {
                Value::Null => None,
                position => Some(usize::try_from(position.as_u64()?).ok()?),
            };
            Some(StepReach {
                mismatched,
                mismatch_reached: reached_symbols(step.get("mismatch_reached"))?,
                last_mismatch,
            })
        })
        .collect()
}
