//! One run of a check for the step, journaled as the build journals its checks (O96). A run is named by its check, the revision
//! and the attempt, so a resume restores it from its index line and does not run it again. A run that began and did not
//! complete keeps the identifiers it began with.

use super::Ended;
use crate::build::execute::{begin, mismatch};
use crate::build::{Halt, Run};
use hypertrial_contracts::{
    Check, CheckResult, Digest, Purpose, Record, Revision, RunOutcome, Symbol,
};
use hypertrial_repository::Snapshot;
use serde_json::{Value, json};

/// Where a run is made: the snapshot it reads, the revision its result is at, and the reach rule it is judged by.
pub(super) struct At<'a> {
    pub(super) snapshot: &'a Snapshot,
    pub(super) revision: &'a Revision,
    pub(super) purpose: Purpose,
}

/// The part of a check a reason names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Trace {
    Body,
    FailingControl,
    Witness,
}

/// Why a base run does not qualify: the trace the reason names, and the reason, with no value the code gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Fault {
    pub(super) trace: Trace,
    pub(super) reason: String,
}

/// What one run gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Ran {
    /// The run gave a result. `fault` says why a base run does not qualify, and is `None` when it passes and counts.
    Result {
        result: Box<CheckResult>,
        /// The digest of the harness log, which is stored with the run.
        outcome: Digest,
        fault: Option<Fault>,
    },
    /// The run gave no result. The reason is the runner's, or what the engine found wrong with its outcome.
    None { reason: String },
}

impl Ran {
    /// Whether the run is a base run that passes and counts, so that it qualifies a check (O93).
    pub(super) fn qualifies(&self) -> bool {
        matches!(self, Self::Result { fault: None, .. })
    }

    /// The result, when the run gave one.
    pub(super) fn result(&self) -> Option<&CheckResult> {
        match self {
            Self::Result { result, .. } => Some(result),
            Self::None { .. } => None,
        }
    }
}

/// Runs `check` once at `at`, or restores the run from the index when it is complete. Each run takes its own identifiers,
/// from `begin`. A run whose outcome does not match its inputs, or that errored, gives no result, and the check is not run again
/// by this step. An unavailable runner ends the step with [`Ended::Unavailable`], and leaves the run begun.
pub(super) fn run_once(
    run: &mut Run<'_>,
    at: &At<'_>,
    check: &Check,
    subject: &Symbol,
    attempt: u8,
) -> Result<Ran, Ended> {
    let key = format!("{}@{}#{attempt}", check.common.id, at.revision);
    if let Some(log) = run.index.check(&key) {
        return restore(run, &key, &log);
    }
    run.environment_ready()?;
    let inputs = begin(run, at.revision, &key, vec![subject.clone()], at.purpose)?;
    let outcome = match run.checks.run_check(at.snapshot, check, &inputs) {
        Ok(outcome) => outcome,
        Err(error) if error.unavailable => {
            return Err(Ended::Unavailable {
                check: check.common.id.clone(),
                reason: error.reason,
            });
        }
        Err(error) => {
            return finish_none(run, &key, error.reason).map_err(Ended::from);
        }
    };
    if let Some(problem) = mismatch(&outcome, check, &inputs) {
        return finish_none(run, &key, problem).map_err(Ended::from);
    }
    if outcome.result.outcome == RunOutcome::Error {
        return finish_none(
            run,
            &key,
            "the check ended in an error; its log is not stored".to_owned(),
        )
        .map_err(Ended::from);
    }
    let log = run.store.put_log(&outcome.log)?;
    let fault = match at.purpose {
        Purpose::Base => fault_of(&outcome.result, Some(&outcome.log)),
        _ => None,
    };
    let ran = Ran::Result {
        result: Box::new(outcome.result),
        outcome: log,
        fault,
    };
    finish(run, &key, &ran).map_err(Ended::from)?;
    Ok(ran)
}

/// Writes the run's payload and its index line, for a run that gave a result or a reason.
fn finish(run: &mut Run<'_>, key: &str, ran: &Ran) -> Result<(), Halt> {
    let (result, outcome, fault) = match ran {
        Ran::Result {
            result,
            outcome,
            fault,
        } => (
            Some(serde_json::from_slice::<Value>(
                &Record::Result((**result).clone()).canonical_bytes()?,
            )?),
            Some(outcome.to_string()),
            fault.clone(),
        ),
        Ran::None { .. } => (None, None, None),
    };
    let reason = match ran {
        Ran::None { reason } => Some(reason.clone()),
        Ran::Result { .. } => fault.as_ref().map(|fault| fault.reason.clone()),
    };
    let trace = fault.as_ref().map(|fault| fault.trace);
    let payload = json!({
        "check": key,
        "result": result,
        "outcome": outcome,
        "reason": reason,
        "trace": trace.map(trace_name),
    });
    let bytes = serde_json_canonicalizer::to_vec(&payload)
        .map_err(|error| Halt::Failed(crate::build::BuildError::Invariant(error.to_string())))?;
    let log = run.store.put_log(&bytes)?;
    let mut entry = json!({"kind": "check", "check": key, "log": log.to_string()});
    if let Some(outcome) = outcome {
        entry["outcome"] = json!(outcome);
    }
    run.index.append(&run.dir, &entry)?;
    Ok(())
}

/// Writes a run that gave no result, with its reason.
fn finish_none(run: &mut Run<'_>, key: &str, reason: String) -> Result<Ran, Halt> {
    let ran = Ran::None { reason };
    finish(run, key, &ran)?;
    Ok(ran)
}

/// Restores a complete run from its payload, which the index's `check` line names.
fn restore(run: &mut Run<'_>, key: &str, log: &Digest) -> Result<Ran, Ended> {
    let bytes = run.store.get_log(log)?;
    let payload: Value = serde_json::from_slice(&bytes).map_err(|_| journal(key))?;
    if payload.get("check").and_then(Value::as_str) != Some(key) {
        return Err(journal(key));
    }
    let reason = payload
        .get("reason")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let outcome = payload.get("outcome").and_then(Value::as_str);
    match (
        payload.get("result").filter(|value| !value.is_null()),
        outcome,
    ) {
        (Some(value), Some(outcome)) => {
            let Ok(Record::Result(result)) = Record::from_value(value) else {
                return Err(journal(key));
            };
            let outcome = Digest::from_hex(outcome).map_err(|_| journal(key))?;
            let trace = payload
                .get("trace")
                .and_then(Value::as_str)
                .and_then(trace_of);
            let fault = match (reason, trace) {
                (Some(reason), Some(trace)) => Some(Fault { trace, reason }),
                _ => None,
            };
            Ok(Ran::Result {
                result: Box::new(result),
                outcome,
                fault,
            })
        }
        _ => Ok(Ran::None {
            reason: reason.ok_or_else(|| journal(key))?,
        }),
    }
}

fn journal(key: &str) -> Ended {
    Ended::Failed(crate::build::BuildError::Journal(format!(
        "the run {key} is indexed, and its log is not one the step wrote"
    )))
}

fn trace_name(trace: Trace) -> &'static str {
    match trace {
        Trace::Body => "body",
        Trace::FailingControl => "failing_control",
        Trace::Witness => "witness",
    }
}

fn trace_of(name: &str) -> Option<Trace> {
    Some(match name {
        "body" => Trace::Body,
        "failing_control" => Trace::FailingControl,
        "witness" => Trace::Witness,
        _ => return None,
    })
}

/// Why a base run does not qualify (O93, with the second request of step 4), or `None` when it passes and counts: the body
/// must pass, the failing control must fail, and the witness must reach the case. The reason names the step or the
/// expectation that was not met, and never the value the code returned. `log` is the harness log, when there is one.
pub(super) fn fault_of(result: &CheckResult, log: Option<&[u8]>) -> Option<Fault> {
    if result.outcome != RunOutcome::Passed {
        let reason = log
            .and_then(body_reason)
            .unwrap_or_else(|| "the body did not pass".to_owned());
        return Some(Fault {
            trace: Trace::Body,
            reason,
        });
    }
    if result.control_outcome != RunOutcome::Failed {
        return Some(Fault {
            trace: Trace::FailingControl,
            reason: "the failing control passed: every expectation in it was met".to_owned(),
        });
    }
    if !result.witness_reached {
        return Some(Fault {
            trace: Trace::Witness,
            reason: "the witness did not pass, or did not enter the subject".to_owned(),
        });
    }
    None
}

/// The first step of the body that its log says was not met, and the observation or the call of it. The log is the adapter's
/// `hypertrial-adapter-log/2`; a log that does not parse gives no reason.
fn body_reason(log: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(log).ok()?;
    let runs = value.get("runs")?.as_array()?;
    let body = runs
        .iter()
        .find(|run| run.get("role").and_then(Value::as_str) == Some("body"))?;
    let steps = body.get("report")?.get("steps")?.as_array()?;
    for (position, step) in steps.iter().enumerate() {
        if step.get("status").and_then(Value::as_str) != Some("mismatched") {
            continue;
        }
        let observations = step
            .get("observations")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let found = observations.iter().position(|observation| {
            observation.get("status").and_then(Value::as_str) == Some("mismatched")
        });
        let step_number = position + 1;
        return Some(match found {
            Some(index) => format!(
                "the body's step {step_number} was not met, at its observation {}",
                index + 1
            ),
            None => format!("the body's step {step_number} was not met, at its call"),
        });
    }
    None
}
