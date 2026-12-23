//! The stdout objects and the stderr lines of each command. This is the one module that maps the loops' reports to what the
//! CLI prints, so the object can be replaced by the engine report later without touching the commands.
//!
//! A build, a revision and a check print the engine report (`hypertrial-engine-report/1`) as their `report` object, in the
//! envelope of `format` and `command`. A revision and a check also name what the report does not carry: whether its head
//! already existed, how many checks ran, and the claims it lapsed or corroborated. `report` prints the stored engine report
//! of a revision. See `README.md`.

use hypertrial_contracts::RecordId;
use hypertrial_orchestration::build::{BuildReport, Stopped};
use hypertrial_orchestration::report::EngineReport;
use hypertrial_orchestration::revise::{CheckReport, FaultEntry, ReviseReport, StoredRevise};
use hypertrial_orchestration::store::{Notice, StoreReport};
use serde::Serialize;
use serde_json::{Value, json};

/// The format of every stdout object.
pub const FORMAT: &str = "hypertrial-cli/1";

/// The stdout object of a finished build, or of a build that stopped before it finished.
pub fn build(report: &BuildReport) -> Result<Value, serde_json::Error> {
    let notices: Vec<Value> = report
        .notices
        .iter()
        .map(|notice| json!({"path": notice.path, "reason": notice.reason}))
        .collect();
    Ok(json!({
        "format": FORMAT,
        "command": "build",
        "report": engine_report(&EngineReport::from_build(report)?)?,
        "notices": notices,
    }))
}

/// The stderr line that names a stopped build and the run to resume it with. `resume_flags` are the flags a resume must
/// give again, because the run does not store them. `commands.rs` builds them.
pub fn build_stop_line(stopped: &Stopped, run: &RecordId, resume_flags: &str) -> String {
    format!(
        "stopped {}: {}; resume with --resume {run}{resume_flags}",
        stopped.stage, stopped.reason
    )
}

/// The stderr line that gives the cause of a live build's stop when a call's credential failed on its last attempt. The
/// message is the credential error's own text, or the provider's status for a rejected sign-in or key. It holds no secret.
pub fn sign_in_cause(message: &str) -> String {
    format!("cause: {message}")
}

/// The stderr line after a live build stopped on a call whose `ant` sign-in failed on its last attempt. `rejected` is true
/// when the provider refused the sign-in, so the attempt was sent, and false when the sign-in could not be read, so the
/// attempt was not sent. The line is fixed apart from the run and the profile, so the operator always sees what to check and run.
pub fn sign_in_hint(run: &RecordId, profile: Option<&str>, rejected: bool) -> String {
    let profile = profile.map_or_else(String::new, |name| format!(" --ant-profile {name}"));
    if rejected {
        return format!(
            "hint: the API rejected the ant sign-in: run `ant auth login`, then resume with --resume {run} --model-mode live --credentials ant{profile}"
        );
    }
    format!(
        "hint: could not read the ant sign-in: run `ant auth login`, and check that `ant auth print-credentials --access-token` prints a token (an `ant` earlier on PATH that is not the Anthropic CLI also fails here); then resume with --resume {run} --model-mode live --credentials ant{profile}"
    )
}

/// The stdout object of a revision, and its stderr lines. `faults` holds the places the repository could not read and the
/// checks that did not run, so a fault is never silent.
pub fn revise(report: &ReviseReport) -> Result<(Value, Vec<String>), serde_json::Error> {
    let faults = revise_faults(report);
    let lines = fault_lines(&faults, "revise");
    let object = json!({
        "format": FORMAT,
        "command": "revise",
        "report": engine_report(&EngineReport::from_revise(report)?)?,
        "already_applied": report.already_applied,
        "check_runs": report.check_runs,
        "downgraded": value(&report.downgraded),
        "faults": faults,
    });
    Ok((object, lines))
}

/// The canonical engine report as a JSON value, so its bytes and its object are the same report.
fn engine_report(report: &EngineReport) -> Result<Value, serde_json::Error> {
    serde_json::from_slice(&report.canonical_json()?)
}

/// The stdout object of a check, and its stderr lines.
pub fn check(report: &CheckReport) -> Result<(Value, Vec<String>), serde_json::Error> {
    let faults = check_faults(report);
    let lines = fault_lines(&faults, "check");
    let object = json!({
        "format": FORMAT,
        "command": "check",
        "report": engine_report(&EngineReport::from_check(report)?)?,
        "check_runs": report.check_runs,
        "check_errors": value(&report.check_errors),
        "corroborated": value(&report.corroborated),
        "downgraded": value(&report.downgraded),
        "missing_sources": value(&report.missing_sources),
        "faults": faults,
    });
    Ok((object, lines))
}

/// The stdout object of `report`: the stored engine report, from its canonical bytes as the store returned them.
pub fn report(bytes: &[u8]) -> Result<Value, serde_json::Error> {
    Ok(json!({
        "format": FORMAT,
        "command": "report",
        "report": serde_json::from_slice::<Value>(bytes)?,
    }))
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

/// The stderr lines of a build's notices: what the store did while the build appended, such as removing a torn last line
/// of its run's index or journal. Each reads `notice build <path>: <reason>`.
pub fn build_notice_lines(notices: &[Notice]) -> Vec<String> {
    notices
        .iter()
        .map(|notice| format!("notice build {}", detail(&notice.path, &notice.reason)))
        .collect()
}

/// `path: reason`, or the reason alone when the problem is with the target as a whole.
pub fn detail(path: &str, reason: &str) -> String {
    if path.is_empty() {
        reason.to_owned()
    } else {
        format!("{path}: {reason}")
    }
}

/// The stdout object of a revision whose stored report was returned as it was made (O96). Nothing was run or written, so the
/// report is the stored one, and `check_runs` is zero.
pub fn stored_revise(stored: &StoredRevise) -> Result<(Value, Vec<String>), serde_json::Error> {
    let report: Value = serde_json::from_slice(&stored.report)?;
    let mut faults = repository_faults("base", &stored.base_faults);
    faults.extend(repository_faults("changed", &stored.changed_faults));
    let mut lines = fault_lines(&faults, "revise");
    if let Some(run) = &stored.unfinished {
        lines.push(format!(
            "the new checks of this revision are not complete: run {run} has no complete entry; finish it with --resume {run}"
        ));
    }
    let downgraded = report
        .get("new_checks")
        .and_then(|checks| checks.get("downgraded"))
        .cloned()
        .unwrap_or_else(|| json!([]));
    let object = json!({
        "format": FORMAT,
        "command": "revise",
        "report": report,
        "already_applied": true,
        "check_runs": 0,
        "downgraded": downgraded,
        "faults": faults,
    });
    Ok((object, lines))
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
    use super::{StoredRevise, detail, fault_lines};
    use hypertrial_contracts::RecordId;
    use serde_json::json;

    #[test]
    fn a_detail_names_its_path_unless_the_problem_is_the_whole_target() {
        assert_eq!(detail("a/b.py", "does not parse"), "a/b.py: does not parse");
        assert_eq!(detail("", "the lock is held"), "the lock is held");
    }

    #[test]
    fn a_repeat_of_an_unfinished_run_names_the_run_to_resume() {
        let stored = StoredRevise {
            report: br#"{"format":"x"}"#.to_vec(),
            base_faults: Vec::new(),
            changed_faults: Vec::new(),
            unfinished: Some(RecordId::new("run-0007").expect("a run")),
        };
        let (_, lines) = super::stored_revise(&stored).expect("the stored report");
        assert!(
            lines
                .iter()
                .any(|line| line.contains("run-0007") && line.contains("--resume run-0007")),
            "{lines:?}"
        );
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
