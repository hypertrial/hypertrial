//! Reading one run. The runner's result is a fact about the container; this module decides what the harness said.
//! Anything that is not one well-formed report with this run's nonce and the pinned harness digest is `error`, never
//! `passed` or `failed`.

use hypertrial_contracts::{RunOutcome, Symbol};
use hypertrial_runner::{Outcome, RunResult};
use serde_json::Value;

/// The `report` field every report carries.
pub const REPORT_KIND: &str = "hypertrial-trace-report";
/// The `version` field every report carries.
pub const REPORT_VERSION: u64 = 1;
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
    /// Each step of the trace, in order: whether its expectation mismatched, and the symbols it entered while it ran.
    /// Empty unless the report was well formed.
    pub(crate) steps: Vec<StepReach>,
    /// The report as parsed, without its `nonce` field, or `null` when none could be read. It is recorded in the log.
    pub report: Value,
}

impl RunVerdict {
    fn error(reason: impl Into<String>, report: Value) -> Self {
        Self {
            outcome: RunOutcome::Error,
            reason: Some(reason.into()),
            reached: Vec::new(),
            steps: Vec::new(),
            report,
        }
    }
}

/// One step as the harness judged it: whether an expectation or observation of the step mismatched, and the symbols
/// the step entered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StepReach {
    /// True when the step's call or one of its observations mismatched its expectation.
    pub(crate) mismatched: bool,
    /// The symbols entered while the step ran, not counting import time.
    pub(crate) reached: Vec<Symbol>,
}

/// The verdict on one run. `nonce` is the nonce the run was given on standard input; `pinned_sha256` is the digest the
/// harness must report. The report it returns has no `nonce` field: the nonce is checked here and then dropped, so a log
/// that holds the report does not depend on the nonce, and the same runs give the same log whatever nonce they used.
pub fn judge(run: &RunResult, nonce: &str, pinned_sha256: &str) -> RunVerdict {
    let mut verdict = judge_run(run, nonce, pinned_sha256);
    if let Some(fields) = verdict.report.as_object_mut() {
        fields.remove("nonce");
    }
    verdict
}

fn judge_run(run: &RunResult, nonce: &str, pinned_sha256: &str) -> RunVerdict {
    match run.outcome {
        Outcome::Exited { code: 0 } => judge_report(run, nonce, pinned_sha256),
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

fn judge_report(run: &RunResult, nonce: &str, pinned_sha256: &str) -> RunVerdict {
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
    let outcome = match text_field("outcome") {
        Some("passed") => RunOutcome::Passed,
        Some("failed") => RunOutcome::Failed,
        Some("error") => RunOutcome::Error,
        _ => return RunVerdict::error("the report has no known outcome", report),
    };
    let Some(steps) = step_reaches(fields.get("steps")) else {
        return RunVerdict::error("the report's steps are malformed", report);
    };
    let reached = match reached_symbols(fields.get("reached")) {
        Some(symbols) => symbols,
        None => return RunVerdict::error("the report's reached symbols are malformed", report),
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
        report,
    }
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

/// The steps of a report: each a status and a list of symbols. `None` when the field is not a list of such steps.
fn step_reaches(field: Option<&Value>) -> Option<Vec<StepReach>> {
    field?
        .as_array()?
        .iter()
        .map(|step| {
            let mismatched = match step.get("status")?.as_str()? {
                "mismatched" => true,
                "matched" | "unattempted" => false,
                _ => return None,
            };
            Some(StepReach {
                mismatched,
                reached: reached_symbols(step.get("reached"))?,
            })
        })
        .collect()
}
