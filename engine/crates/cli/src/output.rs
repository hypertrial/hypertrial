//! The stdout objects and the stderr lines of each command. This is the one module that maps the loops' reports to what the
//! CLI prints, so the object can be replaced by the engine report later without touching the commands.
//!
//! Field names are the CLI's own. The section 7 fields the loops cannot fill yet are absent: `suspected` and `search`
//! (stages S7 to S9 are not built), `error` (a stop is `stopped`), and `identity`, `findings` and `gaps` on a build, which
//! the build loop does not compute. See `README.md`.

use hypertrial_contracts::RecordId;
use hypertrial_orchestration::build::{BuildReport, Stopped};
use hypertrial_orchestration::revise::{CheckReport, FaultEntry, ReviseReport};
use hypertrial_orchestration::store::StoreReport;
use serde::Serialize;
use serde_json::{Value, json};

/// The format of every stdout object.
pub const FORMAT: &str = "hypertrial-cli/1";

/// The stdout object of a finished build, or of a build that stopped before it finished.
pub fn build(report: &BuildReport, no_search: bool) -> Value {
    json!({
        "format": FORMAT,
        "command": "build",
        "run": report.run.as_str(),
        "revision": report.revision.as_str(),
        "network": report.network.map(|digest| digest.to_string()),
        "stopped": report.stopped.as_ref().map(stopped_object),
        "spent_usd": report.model_cost.to_string(),
        "calls": value(&report.calls),
        "claims": value(&report.claims),
        "obligations": value(&report.obligations),
        "checks": value(&report.checks),
        "rejected": value(&report.rejected),
        "held": value(&report.held),
        "sources_disagree": value(&report.sources_disagree_inputs),
        "limits": report.limits,
        "no_search": no_search,
        "faults": [],
        "notices": [],
    })
}

/// The stderr line that names a stopped build and the run to resume it with.
pub fn build_stop_line(stopped: &Stopped, run: &RecordId) -> String {
    format!(
        "stopped {} {}; resume with --resume {run}",
        stopped.stage, stopped.reason
    )
}

fn stopped_object(stopped: &Stopped) -> Value {
    json!({
        "stage": stopped.stage,
        "reason": stopped.reason,
        "spent_usd": stopped.spent.to_string(),
    })
}

/// The stdout object of a revision, and its stderr lines. `faults` holds the places the repository could not read and the
/// checks that did not run, so a fault is never silent.
pub fn revise(report: &ReviseReport) -> (Value, Vec<String>) {
    let faults = revise_faults(report);
    let lines = fault_lines(&faults, "revise");
    let object = json!({
        "format": FORMAT,
        "command": "revise",
        "base": report.base.as_str(),
        "revision": report.revision.as_str(),
        "network": report.network.to_string(),
        "already_applied": report.already_applied,
        "spent_usd": report.model_cost.to_string(),
        "check_runs": report.check_runs,
        "check_errors": value(&report.check_errors),
        "identity": value(&report.identity),
        "findings": value(&report.findings),
        "gaps": value(&report.gaps),
        "downgraded": value(&report.downgraded),
        "missing_sources": value(&report.missing_sources),
        "faults": faults,
        "notices": [],
    });
    (object, lines)
}

/// The stdout object of a check, and its stderr lines.
pub fn check(report: &CheckReport) -> (Value, Vec<String>) {
    let faults = check_faults(report);
    let lines = fault_lines(&faults, "check");
    let object = json!({
        "format": FORMAT,
        "command": "check",
        "revision": report.revision.as_str(),
        "network": report.network.to_string(),
        "spent_usd": "0.000000",
        "check_runs": report.check_runs,
        "check_errors": value(&report.check_errors),
        "corroborated": value(&report.corroborated),
        "downgraded": value(&report.downgraded),
        "gaps": value(&report.gaps),
        "missing_sources": value(&report.missing_sources),
        "faults": faults,
        "notices": [],
    });
    (object, lines)
}

/// The stderr lines of a revision or a check: one per fault, in the same order as the stdout `faults` array.
fn fault_lines(faults: &[Value], stage: &str) -> Vec<String> {
    faults
        .iter()
        .map(|fault| {
            format!(
                "fault {stage} {}",
                detail(
                    fault["path"].as_str().unwrap_or_default(),
                    fault["reason"].as_str().unwrap_or_default()
                )
            )
        })
        .collect()
}

/// The stdout object of `verify`: its faults and its notices, and whether the store is valid.
pub fn verify(report: &StoreReport) -> Value {
    let faults: Vec<Value> = report
        .faults
        .iter()
        .map(|fault| json!({"path": fault.path, "reason": fault.reason}))
        .collect();
    let notices: Vec<Value> = report
        .notices
        .iter()
        .map(|notice| json!({"path": notice.path, "reason": notice.reason}))
        .collect();
    json!({
        "format": FORMAT,
        "command": "verify",
        "ok": report.ok(),
        "faults": faults,
        "notices": notices,
    })
}

/// The stderr lines of `verify`: faults first, then notices, each as `<level> verify <path>: <reason>`.
pub fn verify_lines(report: &StoreReport) -> Vec<String> {
    let faults = report
        .faults
        .iter()
        .map(|fault| format!("fault verify {}", detail(&fault.path, &fault.reason)));
    let notices = report
        .notices
        .iter()
        .map(|notice| format!("notice verify {}", detail(&notice.path, &notice.reason)));
    faults.chain(notices).collect()
}

/// `path: reason`, or the reason alone when the problem is with the target as a whole.
pub fn detail(path: &str, reason: &str) -> String {
    if path.is_empty() {
        reason.to_owned()
    } else {
        format!("{path}: {reason}")
    }
}

/// The faults of a revision as stdout objects: the base and changed trees' faults, then the checks that did not run.
fn revise_faults(report: &ReviseReport) -> Vec<Value> {
    let mut faults = repository_faults("base", &report.base_faults);
    faults.extend(repository_faults("changed", &report.changed_faults));
    faults.extend(report.check_errors.iter().map(|error| {
        json!({"path": error.check.as_str(), "reason": format!("check did not run: {}", error.reason)})
    }));
    faults
}

fn check_faults(report: &CheckReport) -> Vec<Value> {
    report
        .check_errors
        .iter()
        .map(|error| {
            json!({"path": error.check.as_str(), "reason": format!("check did not run: {}", error.reason)})
        })
        .collect()
}

fn repository_faults(side: &str, faults: &[FaultEntry]) -> Vec<Value> {
    faults
        .iter()
        .map(|fault| {
            let place = match fault.line {
                Some(line) => format!("line {line}: "),
                None => String::new(),
            };
            json!({
                "path": fault.path,
                "reason": format!("in the {side} revision, {place}{}", fault.message),
            })
        })
        .collect()
}

/// A value of a loop's report type as JSON. The types are plain data, so serialising them does not fail; `null` is the
/// value if it ever did.
fn value<T: Serialize + ?Sized>(report: &T) -> Value {
    serde_json::to_value(report).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::{detail, fault_lines};
    use serde_json::json;

    #[test]
    fn a_detail_names_its_path_unless_the_problem_is_the_whole_target() {
        assert_eq!(detail("a/b.py", "does not parse"), "a/b.py: does not parse");
        assert_eq!(detail("", "the lock is held"), "the lock is held");
    }

    #[test]
    fn each_fault_is_one_line_in_the_stage_form() {
        let faults = vec![json!({"path": "p", "reason": "r"})];
        assert_eq!(
            fault_lines(&faults, "revise"),
            vec!["fault revise p: r".to_owned()]
        );
    }
}
