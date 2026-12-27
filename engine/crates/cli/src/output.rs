//! The stdout objects and the stderr lines of each command. This is the one module that maps the loops' reports to what the
//! CLI prints, so the object can be replaced by the engine report later without touching the commands.
//!
//! A build, a revision and a check print the engine report (`hypertrial-engine-report/1`) as their `report` object, in the
//! envelope of `format` and `command`. A revision and a check also name what the report does not carry: whether its head
//! already existed, how many checks ran, and the claims it lapsed or corroborated. `report` prints the stored engine report
//! of a revision. See `README.md`.

use hypertrial_contracts::RecordId;
use hypertrial_orchestration::build::{BuildReport, CutOffPair, Stopped, Suspected};
use hypertrial_orchestration::prompt::sources_disagree;
use hypertrial_orchestration::report::EngineReport;
use hypertrial_orchestration::revise::{
    CheckReport, FaultEntry, FindingEntry, ReviseReport, StoppedEntry, StoredRevise,
    step_resume_flags,
};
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
        stopped.stage,
        safe_text(&stopped.reason)
    )
}

/// Makes model text, or a reason that may carry it, safe for one stderr line. A control character is written as an
/// escape, and so is a backslash, so an escape in the text is never read as one. The Unicode line and paragraph separators
/// and the bidirectional controls (the marks U+061C, U+200E and U+200F, the embeddings and overrides U+202A to U+202E, and the
/// isolates U+2066 to U+2069) are escaped too, so the text cannot start another line or hide what follows it.
pub fn safe_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{2028}'
            | '\u{2029}'
            | '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => {
                out.push_str(&format!("\\u{{{:x}}}", u32::from(ch)));
            }
            ch if ch.is_control() => out.push_str(&format!("\\u{{{:x}}}", u32::from(ch))),
            ch => out.push(ch),
        }
    }
    out
}

/// The stderr line of a revision whose new-checks step stopped (O96). The step is not resumed: the revision is committed with
/// what it kept, and a repeat returns the stored report.
pub fn revise_stop_line(stopped: &StoppedEntry) -> String {
    revise_stop_line_of(&stopped.stage, &stopped.reason)
}

/// The stop line of a stored or a new revision, from the stage and the reason of its stop.
fn revise_stop_line_of(stage: &str, reason: &str) -> String {
    format!(
        "stopped {stage}: {}; the new checks of this revision are not resumed",
        safe_text(reason)
    )
}

/// The stderr lines of a revision that ran the new-checks step (O96): the checks it kept, the obligations it dropped or could
/// not express, the obligations the cap did not ask, its cost, and its findings, with a finding on a claim the step added
/// marked. A revision without the step has none, so its stderr is what it was.
pub fn new_checks_lines(report: &ReviseReport) -> Vec<String> {
    let Some(checks) = &report.new_checks else {
        return Vec::new();
    };
    let selected = checks.selected.len();
    let mut lines = vec![format!(
        "new checks {}: {selected} {} selected, {} checks kept, {} obligations dropped, {} not expressible",
        checks.run,
        if selected == 1 { "claim" } else { "claims" },
        checks.checks.len(),
        checks.dropped.len(),
        checks.inexpressible.len(),
    )];
    for kept in &checks.checks {
        let added = if kept.added_claim {
            " (a claim added by the new checks)"
        } else {
            ""
        };
        lines.push(format!(
            "kept check {} for obligation {} of claim {}{added}",
            kept.check, kept.obligation, kept.claim
        ));
    }
    for dropped in &checks.dropped {
        lines.push(format!(
            "dropped obligation {}: {}: {}",
            dropped.obligation,
            dropped.why,
            safe_text(&dropped.reason)
        ));
    }
    for inexpressible in &checks.inexpressible {
        lines.push(format!(
            "not expressed obligation {}: {}",
            inexpressible.obligation,
            safe_text(&inexpressible.reason)
        ));
    }
    if checks.not_asked > 0 {
        lines.push(format!(
            "not asked {} obligations: the cap of --max-new-obligations left them out",
            checks.not_asked
        ));
    }
    if checks.not_filled > 0 {
        lines.push(format!(
            "not filled {} symbols with no claim",
            checks.not_filled
        ));
    }
    for stage in &checks.malformed {
        lines.push(format!("malformed reply after repair: {stage}"));
    }
    lines.extend(sources_lines(
        &checks.sources_cut_off,
        checks.sources_not_judged,
    ));
    lines.push(format!(
        "cost of the new checks: {} dollars",
        checks.cost_usd
    ));
    for finding in &report.findings {
        match finding {
            FindingEntry::BehaviorChanged {
                claim,
                sentence,
                added_claim,
                ..
            } => {
                let added = if *added_claim {
                    " (on a claim added by the new checks)"
                } else {
                    ""
                };
                lines.push(format!(
                    "finding behavior changed {claim}{added}: {}",
                    safe_text(sentence)
                ));
            }
            // A step_changed is printed by `unchecked_lines`, for every revision.
            FindingEntry::StepChanged { .. } => {}
        }
    }
    lines
}

/// The stderr lines of a revision for its `step_changed` findings and for the claims it could not check (O108): one line for
/// each step_changed, and one line with the number of claims, not of entries. A repeat that returns its report prints neither,
/// as a stored revision does.
fn unchecked_lines(report: &ReviseReport) -> Vec<String> {
    if report.already_applied {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for finding in &report.findings {
        if let FindingEntry::StepChanged {
            operation,
            change,
            check,
            added_claim,
            ..
        } = finding
        {
            let added = if *added_claim {
                " (on a claim added by the new checks)"
            } else {
                ""
            };
            lines.push(format!(
                "finding step changed {}: {change} at check {check}{added}",
                safe_text(operation)
            ));
        }
    }
    let claims: std::collections::BTreeSet<&RecordId> =
        report.unchecked.iter().map(|entry| &entry.claim).collect();
    if !claims.is_empty() {
        lines.push(format!(
            "claims that could not be checked: {}",
            claims.len()
        ));
    }
    lines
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
    let mut lines = fault_lines(&faults, "revise");
    lines.extend(question_lines(&report.suspected));
    lines.extend(unchecked_lines(report));
    let object = json!({
        "format": FORMAT,
        "command": "revise",
        "report": engine_report(&EngineReport::from_revise(report)?)?,
        "already_applied": report.already_applied,
        "check_runs": report.check_runs,
        "downgraded": value(&report.downgraded),
        "missing_sources": value(&report.missing_sources),
        "faults": faults,
    });
    Ok((object, lines))
}

/// The canonical engine report as a JSON value, so its bytes and its object are the same report.
fn engine_report(report: &EngineReport) -> Result<Value, serde_json::Error> {
    serde_json::from_slice(&report.canonical_json()?)
}

/// The stderr lines of the pairs of Sources Disagree that were not judged (O106): one for each pair lost to answers cut off at
/// the output limit, and, when `not_judged` is above zero, one with that count. The caller counts every pair not judged, for
/// that reason or a refusal.
fn sources_lines(cut_off: &[CutOffPair], not_judged: usize) -> Vec<String> {
    let mut lines: Vec<String> = cut_off
        .iter()
        .map(|pair| {
            format!(
                "not judged, claims {}, in {}: the answer reached the output limit",
                joined(pair.claims.iter().map(ToString::to_string)),
                joined(pair.sources.iter().map(|path| safe_text(path))),
            )
        })
        .collect();
    if not_judged > 0 {
        lines.push(format!(
            "pairs of sources-disagree not judged: {not_judged}"
        ));
    }
    lines
}

/// The stderr lines of a completed build's pairs of Sources Disagree that were not judged (O106). A pair lost to answers cut off
/// has its line. The count is every pair not judged, lost or refused: a refused pair leaves one entry under the stage in the
/// rejected list, and a pair judged after a refusal leaves none. The count is written only when it is above zero.
pub fn build_sources_lines(report: &BuildReport) -> Vec<String> {
    let refused = report
        .rejected
        .iter()
        .filter(|entry| entry.stage == sources_disagree::STAGE)
        .count();
    sources_lines(
        &report.sources_cut_off,
        report.sources_cut_off.len() + refused,
    )
}

/// The stderr lines of the questions a revision lists (O107): one for each pair of Sources Disagree that disagrees.
fn question_lines(suspected: &[Suspected]) -> Vec<String> {
    suspected
        .iter()
        .map(|item| {
            format!(
                "question for claims {}, in {}: {}",
                joined(item.claims.iter().map(ToString::to_string)),
                joined(item.sources.iter().map(|path| safe_text(path))),
                safe_text(&item.question),
            )
        })
        .collect()
}

/// The texts of a list as one phrase, `a and b`, for a stderr line.
fn joined(texts: impl Iterator<Item = String>) -> String {
    texts.collect::<Vec<_>>().join(" and ")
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
    // A repeat of a stopped revision says so too, so the person who runs it again is not told of a clean success. The report
    // holds `stopped: null` for a step that finished, which is not a stop.
    if let Some(stopped) = report
        .get("new_checks")
        .and_then(|checks| checks.get("stopped"))
        .filter(|stopped| !stopped.is_null())
    {
        lines.push(revise_stop_line_of(
            stopped["stage"].as_str().unwrap_or_default(),
            stopped["reason"].as_str().unwrap_or_default(),
        ));
    }
    if let Some((run, provider)) = &stored.unfinished {
        lines.push(format!(
            "the new checks of this revision are not complete: run {run} has no complete entry; finish it with --resume {run} {}",
            step_resume_flags(*provider)
        ));
    }
    let downgraded = report
        .get("new_checks")
        .and_then(|checks| checks.get("downgraded"))
        .cloned()
        .unwrap_or_else(|| json!([]));
    let missing_sources = report
        .get("missing_sources")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let object = json!({
        "format": FORMAT,
        "command": "revise",
        "report": report,
        "already_applied": true,
        "check_runs": 0,
        "downgraded": downgraded,
        "missing_sources": missing_sources,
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
    use super::{
        StoredRevise, build_sources_lines, build_stop_line, detail, fault_lines, new_checks_lines,
        revise, safe_text, sources_lines, stored_revise,
    };
    use hypertrial_contracts::{Cost, Digest, RecordId, Revision};
    use hypertrial_orchestration::build::{
        BuildReport, CallCounts, CheckCounts, ClaimCounts, CutOffPair, ObligationCounts, Rejected,
        SearchReport, Stopped, Suspected,
    };
    use hypertrial_orchestration::ports::ModelProvider;
    use hypertrial_orchestration::revise::{
        DroppedEntry, FindingEntry, Identity, InexpressibleEntry, KeptEntry, NewChecksReport,
        ReviseReport, STEP_RESUME_FLAGS, STEP_RESUME_FLAGS_OPENAI, UncheckedEntry,
    };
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
            unfinished: Some((
                RecordId::new("run-0007").expect("a run"),
                ModelProvider::Anthropic,
            )),
        };
        let (_, lines) = super::stored_revise(&stored).expect("the stored report");
        assert!(
            lines
                .iter()
                .any(|line| line.contains("run-0007") && line.contains("--resume run-0007")),
            "{lines:?}"
        );
    }

    fn id(text: &str) -> RecordId {
        RecordId::new(text).expect("an id")
    }

    /// A revise report with one kept check and one finding, each on a claim the step added or on a carried one.
    fn stepped_report(added: bool, cost: Cost) -> ReviseReport {
        let revision = Revision::new(&"a".repeat(40)).expect("a revision");
        let claim = id("clm-0007");
        let carried = id("clm-0001");
        let new_checks = NewChecksReport {
            run: id("run-0002"),
            selected: Vec::new(),
            not_asked: 0,
            not_filled: 0,
            added_claims: Vec::new(),
            checks: vec![KeptEntry {
                check: id("chk-0002"),
                obligation: id("obl-0001"),
                claim: claim.clone(),
                base_result: id("res-0001"),
                result: id("res-0002"),
                added_claim: added,
            }],
            dropped: Vec::new(),
            inexpressible: Vec::new(),
            malformed: Vec::new(),
            sources_judged: 0,
            sources_not_judged: 0,
            sources_cut_off: Vec::new(),
            no_diff: Vec::new(),
            downgraded: Vec::new(),
            cost_usd: cost,
            stopped: None,
        };
        let finding = |claim: RecordId, added_claim: bool| FindingEntry::BehaviorChanged {
            claim,
            sentence: "the sentence".to_owned(),
            checks: Vec::new(),
            obligations: Vec::new(),
            added_claim,
        };
        ReviseReport {
            base: revision.clone(),
            revision,
            network: Digest::of_bytes(b"network"),
            environment: None,
            identity: Identity {
                previous: Vec::new(),
                carried: Vec::new(),
                orphans: Vec::new(),
                removed: Vec::new(),
            },
            findings: vec![finding(claim, added), finding(carried, false)],
            unchecked: Vec::new(),
            gaps: Vec::new(),
            check_runs: 0,
            check_errors: Vec::new(),
            model_cost: cost,
            already_applied: false,
            missing_sources: Vec::new(),
            downgraded: Vec::new(),
            base_faults: Vec::new(),
            changed_faults: Vec::new(),
            new_checks: Some(new_checks),
            suspected: Vec::new(),
        }
    }

    #[test]
    fn revise_output_exposes_missing_source_in_report_and_envelope() {
        let mut report = stepped_report(false, Cost::from_micro_dollars(0));
        report
            .missing_sources
            .push(hypertrial_orchestration::revise::MissingSourceEntry {
                path: "docs/spec.md".to_owned(),
                reason: hypertrial_orchestration::revise::MissingReason::FileMissing,
                claims: vec![id("clm-0001")],
            });
        let (value, _) = revise(&report).expect("output");
        assert_eq!(value["missing_sources"][0]["path"], "docs/spec.md");
        assert_eq!(value["report"]["missing_sources"], value["missing_sources"]);
        let stored = StoredRevise {
            report: serde_json::to_vec(&value["report"]).expect("report bytes"),
            base_faults: Vec::new(),
            changed_faults: Vec::new(),
            unfinished: None,
        };
        let (repeated, _) = super::stored_revise(&stored).expect("repeated output");
        assert_eq!(repeated["missing_sources"], value["missing_sources"]);
        assert_eq!(
            repeated["report"]["missing_sources"],
            value["report"]["missing_sources"]
        );
    }

    #[test]
    fn historical_stored_report_defaults_missing_sources_to_empty() {
        let stored = StoredRevise {
            report: br#"{"format":"x"}"#.to_vec(),
            base_faults: Vec::new(),
            changed_faults: Vec::new(),
            unfinished: None,
        };
        let (value, _) = super::stored_revise(&stored).expect("historical output");
        assert_eq!(value["missing_sources"], json!([]));
    }

    #[test]
    fn a_finding_and_a_kept_check_on_a_claim_the_step_added_are_marked_and_the_others_are_not() {
        let report = stepped_report(true, Cost::from_micro_dollars(4_000));
        let lines = new_checks_lines(&report);
        assert_eq!(
            lines,
            vec![
                "new checks run-0002: 0 claims selected, 1 checks kept, 0 obligations dropped, 0 not expressible".to_owned(),
                "kept check chk-0002 for obligation obl-0001 of claim clm-0007 (a claim added by the new checks)".to_owned(),
                "cost of the new checks: 0.004000 dollars".to_owned(),
                "finding behavior changed clm-0007 (on a claim added by the new checks): the sentence".to_owned(),
                "finding behavior changed clm-0001: the sentence".to_owned(),
            ]
        );
    }

    #[test]
    fn a_revise_prints_one_line_for_each_question_it_lists() {
        let mut report = stepped_report(false, Cost::from_micro_dollars(0));
        report.suspected = vec![Suspected {
            question: "should a full queue keep the new item".to_owned(),
            claims: vec![id("clm-0001"), id("clm-0002")],
            sources: vec!["docs/spec.md".to_owned(), "tests/test_queue.py".to_owned()],
            reasons: Vec::new(),
        }];
        let (_, lines) = revise(&report).expect("the revise object");
        assert!(
            lines.contains(
                &"question for claims clm-0001 and clm-0002, in docs/spec.md and tests/test_queue.py: should a full queue keep the new item"
                    .to_owned()
            ),
            "{lines:?}"
        );
    }

    /// A revise without the new-checks step, whose one step_changed blocks three entries of two claims (O108).
    fn plain_unchecked_report(already_applied: bool) -> ReviseReport {
        let mut report = stepped_report(false, Cost::from_micro_dollars(0));
        report.new_checks = None;
        report.already_applied = already_applied;
        report.findings = vec![FindingEntry::StepChanged {
            operation: "pkg.WaitingQueue.dequeue".to_owned(),
            change: "raised".to_owned(),
            exception: Some("pkg.QueueEmpty".to_owned()),
            check: id("chk-0060"),
            steps: Vec::new(),
            expected: serde_json::Value::Null,
            got: serde_json::Value::Null,
            added_claim: false,
        }];
        let entry = |claim: &str, check: &str| UncheckedEntry {
            claim: id(claim),
            sentence: "the sentence".to_owned(),
            checks: vec![id(check)],
            obligations: vec!["the obligation".to_owned()],
            operation: "pkg.WaitingQueue.dequeue".to_owned(),
            change: "raised".to_owned(),
            exception: Some("pkg.QueueEmpty".to_owned()),
            added_claim: false,
        };
        report.unchecked = vec![
            entry("clm-0011", "chk-0060"),
            entry("clm-0011", "chk-0061"),
            entry("clm-0021", "chk-0060"),
        ];
        report
    }

    #[test]
    fn a_fresh_plain_revise_prints_each_step_changed_and_the_number_of_claims_not_checked() {
        let report = plain_unchecked_report(false);
        let (_, lines) = revise(&report).expect("the revise object");
        assert!(
            lines.contains(
                &"finding step changed pkg.WaitingQueue.dequeue: raised at check chk-0060"
                    .to_owned()
            ),
            "{lines:?}"
        );
        // Three entries of two claims: the count is of claims.
        assert!(
            lines.contains(&"claims that could not be checked: 2".to_owned()),
            "{lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|line| line.starts_with("finding behavior changed")),
            "a plain revise prints no behavior_changed line: {lines:?}"
        );
    }

    #[test]
    fn the_operation_of_a_step_changed_line_is_escaped_as_model_text_is() {
        // An operation that holds a line break must stay on one line, as the other text of the output does.
        let mut report = plain_unchecked_report(false);
        if let FindingEntry::StepChanged { operation, .. } = &mut report.findings[0] {
            *operation = "pkg.Queue.put\nfinding behavior changed clm-9999".to_owned();
        }
        let (_, lines) = revise(&report).expect("the revise object");
        assert!(
            lines.contains(
                &"finding step changed pkg.Queue.put\\nfinding behavior changed clm-9999: raised at check chk-0060".to_owned()
            ),
            "{lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|line| line == "finding behavior changed clm-9999"),
            "{lines:?}"
        );
    }

    #[test]
    fn a_repeat_that_returns_its_report_prints_neither_line() {
        let report = plain_unchecked_report(true);
        let (_, lines) = revise(&report).expect("the revise object");
        assert!(
            !lines
                .iter()
                .any(|line| line.starts_with("finding step changed")
                    || line.starts_with("claims that could not be checked")),
            "{lines:?}"
        );
    }

    #[test]
    fn a_revise_with_the_new_checks_step_prints_the_count_too() {
        let mut report = stepped_report(false, Cost::from_micro_dollars(0));
        report.unchecked = plain_unchecked_report(false).unchecked;
        let (_, lines) = revise(&report).expect("the revise object");
        assert!(
            lines.contains(&"claims that could not be checked: 2".to_owned()),
            "{lines:?}"
        );
    }

    #[test]
    fn a_pair_lost_to_cut_off_answers_has_a_line_and_the_count_of_pairs_not_judged_has_one() {
        let pair = CutOffPair {
            claims: vec![id("clm-0001"), id("clm-0002")],
            sources: vec!["docs/spec.md".to_owned(), "README.md".to_owned()],
        };
        assert_eq!(
            sources_lines(std::slice::from_ref(&pair), 1),
            [
                "not judged, claims clm-0001 and clm-0002, in docs/spec.md and README.md: the answer reached the output limit".to_owned(),
                "pairs of sources-disagree not judged: 1".to_owned(),
            ]
        );
        assert!(
            sources_lines(&[], 0).is_empty(),
            "a stage that judged every pair has no line"
        );
    }

    /// A build report with the given lost pairs and refusals, and nothing else.
    fn build_report(cut_off: Vec<CutOffPair>, rejected: Vec<Rejected>) -> BuildReport {
        BuildReport {
            revision: Revision::new(&"a".repeat(40)).expect("a revision"),
            run: id("run-0001"),
            network: None,
            environment: None,
            claims: ClaimCounts {
                observed: 0,
                corroborated: 0,
                proposed: 0,
                stated: 0,
                inferred: 0,
                refused: 0,
            },
            obligations: ObligationCounts {
                written: 0,
                dropped: 0,
                uncovered: Vec::new(),
                unchecked: Vec::new(),
            },
            checks: CheckCounts {
                accepted: 0,
                refused_control: 0,
                refused_witness: 0,
                errored: 0,
                refused_inferred_failing: 0,
                refused_extra: 0,
                inexpressible: 0,
            },
            search: SearchReport {
                status: None,
                formula: String::new(),
                outcomes: Vec::new(),
                survivors: Vec::new(),
                cap: None,
                object: None,
            },
            gaps: Vec::new(),
            suspected: Vec::new(),
            sources_cut_off: cut_off,
            rejected,
            limits: Vec::new(),
            held: Vec::new(),
            sources_disagree_inputs: Vec::new(),
            model_cost: Cost::from_micro_dollars(0),
            calls: CallCounts {
                attempted: 0,
                billed: 0,
                failed: 0,
                replayed: 0,
            },
            stopped: None,
            missing_claims: None,
            sources_disagree: None,
            notices: Vec::new(),
        }
    }

    /// A pair lost to answers cut off twice, with two files.
    fn lost_pair() -> CutOffPair {
        CutOffPair {
            claims: vec![id("clm-0001"), id("clm-0002")],
            sources: vec!["docs/spec.md".to_owned(), "README.md".to_owned()],
        }
    }

    /// A refusal recorded under `stage`, for a pair of two claims.
    fn refusal(stage: &str) -> Rejected {
        Rejected {
            stage: stage.to_owned(),
            item: "pair clm-0001 clm-0002".to_owned(),
            reason: "a passage is not in the file it cites".to_owned(),
            record: None,
        }
    }

    #[test]
    fn a_build_with_a_pair_cut_off_twice_and_a_pair_refused_twice_counts_two_and_lists_the_one_lost()
     {
        let report = build_report(
            vec![lost_pair()],
            vec![refusal("sources-disagree"), refusal("claims-stated")],
        );
        assert_eq!(
            build_sources_lines(&report),
            [
                "not judged, claims clm-0001 and clm-0002, in docs/spec.md and README.md: the answer reached the output limit".to_owned(),
                "pairs of sources-disagree not judged: 2".to_owned(),
            ],
            "a refusal of another stage is not a pair of Sources Disagree"
        );
    }

    #[test]
    fn a_build_with_only_a_pair_refused_twice_counts_one_and_has_no_pair_line() {
        let report = build_report(Vec::new(), vec![refusal("sources-disagree")]);
        assert_eq!(
            build_sources_lines(&report),
            ["pairs of sources-disagree not judged: 1".to_owned()]
        );
    }

    #[test]
    fn a_build_with_no_pair_not_judged_has_no_line_whatever_else_it_refused() {
        assert!(build_sources_lines(&build_report(Vec::new(), Vec::new())).is_empty());
        let other = build_report(Vec::new(), vec![refusal("claims-stated")]);
        assert!(build_sources_lines(&other).is_empty());
    }

    #[test]
    fn a_revise_with_no_lost_pair_has_no_sources_cut_off_key_and_one_with_a_lost_pair_has_one_line_for_it()
     {
        let report = stepped_report(false, Cost::from_micro_dollars(0));
        let (object, _) = revise(&report).expect("the revise object");
        assert!(
            object["report"]["new_checks"]
                .get("sources_cut_off")
                .is_none()
        );
        let mut lost = stepped_report(false, Cost::from_micro_dollars(0));
        if let Some(checks) = lost.new_checks.as_mut() {
            checks.sources_cut_off = vec![CutOffPair {
                claims: vec![id("clm-0001"), id("clm-0002")],
                sources: vec!["docs/spec.md".to_owned(), "README.md".to_owned()],
            }];
            checks.sources_not_judged = 1;
        }
        let (object, _) = revise(&lost).expect("the revise object");
        assert_eq!(
            object["report"]["new_checks"]["sources_cut_off"][0]["claims"],
            json!(["clm-0001", "clm-0002"])
        );
        let lines = new_checks_lines(&lost);
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.starts_with("not judged, claims"))
                .count(),
            1,
            "{lines:?}"
        );
        assert!(lines.contains(&"pairs of sources-disagree not judged: 1".to_owned()));
    }

    #[test]
    fn a_revise_without_the_step_has_no_step_lines() {
        let mut report = stepped_report(false, Cost::from_micro_dollars(0));
        report.new_checks = None;
        assert!(new_checks_lines(&report).is_empty());
    }

    #[test]
    fn each_fault_is_one_line_in_the_stage_form() {
        let faults = vec![json!({"path": "p", "reason": "r"})];
        assert_eq!(
            fault_lines(&faults, "revise"),
            vec!["fault revise p: r".to_owned()]
        );
    }
    #[test]
    fn the_step_lines_name_each_drop_expression_gap_and_refusal() {
        let mut report = stepped_report(false, Cost::from_micro_dollars(4_000));
        let checks = report.new_checks.as_mut().expect("the step");
        checks.dropped.push(DroppedEntry {
            obligation: id("obl-0002"),
            check: None,
            why: "refused",
            reason: "no check or reason".to_owned(),
        });
        checks.inexpressible.push(InexpressibleEntry {
            obligation: id("obl-0003"),
            reason: "no such test".to_owned(),
        });
        checks.not_asked = 2;
        checks.not_filled = 1;
        checks.malformed = vec!["sources-disagree".to_owned()];
        let lines = new_checks_lines(&report);
        for expected in [
            "dropped obligation obl-0002: refused: no check or reason",
            "not expressed obligation obl-0003: no such test",
            "not asked 2 obligations: the cap of --max-new-obligations left them out",
            "not filled 1 symbols with no claim",
            "malformed reply after repair: sources-disagree",
            "cost of the new checks: 0.004000 dollars",
        ] {
            assert!(
                lines.iter().any(|line| line == expected),
                "{expected} is missing from {lines:?}"
            );
        }
    }

    #[test]
    fn model_text_is_one_escaped_line_and_cannot_forge_a_fact() {
        let mut report = stepped_report(false, Cost::from_micro_dollars(0));
        let checks = report.new_checks.as_mut().expect("the step");
        checks.inexpressible.push(InexpressibleEntry {
            obligation: id("obl-0003"),
            reason: "first line\nfinding behavior changed clm-9999: forged".to_owned(),
        });
        let FindingEntry::BehaviorChanged { sentence, .. } = &mut report.findings[0] else {
            panic!("a behavior_changed finding is expected");
        };
        *sentence = "ok\r\u{1b}[31m".to_owned();
        let lines = new_checks_lines(&report);
        assert!(
            !lines
                .iter()
                .any(|line| line.starts_with("finding behavior changed clm-9999")),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"not expressed obligation obl-0003: first line\\nfinding behavior changed clm-9999: forged".to_owned()),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .all(|line| !line.contains('\r') && !line.contains('\u{1b}')),
            "{lines:?}"
        );
    }

    #[test]
    fn safe_text_escapes_controls_backslashes_and_line_separators() {
        assert_eq!(safe_text("a\nb\r\u{1b}[0m\\"), "a\\nb\\r\\u{1b}[0m\\\\");
        assert_eq!(
            safe_text("plain text, with \u{fc}nicode"),
            "plain text, with \u{fc}nicode"
        );
        assert_eq!(safe_text("a\u{2028}b\u{202e}c"), "a\\u{2028}b\\u{202e}c");
    }

    #[test]
    fn a_repeat_says_its_stop_and_returns_the_downgraded_claims_it_stored() {
        let report = json!({"new_checks": {
            "downgraded": ["clm-0001"],
            "stopped": {"stage": "checks-change", "reason": "a call\nwas refused", "unfinished": 1},
        }});
        let stored = StoredRevise {
            report: serde_json::to_vec(&report).expect("the report"),
            base_faults: Vec::new(),
            changed_faults: Vec::new(),
            unfinished: None,
        };
        let (object, lines) = stored_revise(&stored).expect("the stored report");
        assert_eq!(object["already_applied"], true);
        assert_eq!(object["downgraded"], json!(["clm-0001"]));
        assert_eq!(
            lines,
            vec!["stopped checks-change: a call\\nwas refused; the new checks of this revision are not resumed".to_owned()]
        );
    }

    #[test]
    fn a_finished_step_repeats_with_no_stop_line_and_an_unfinished_head_names_its_flags() {
        let report = json!({"new_checks": {"downgraded": [], "stopped": null}});
        let mut stored = StoredRevise {
            report: serde_json::to_vec(&report).expect("the report"),
            base_faults: Vec::new(),
            changed_faults: Vec::new(),
            unfinished: None,
        };
        let (_, lines) = stored_revise(&stored).expect("the stored report");
        assert!(lines.is_empty(), "a finished step is not a stop: {lines:?}");
        stored.unfinished = Some((
            RecordId::new("run-0003").expect("an id"),
            ModelProvider::Anthropic,
        ));
        let (_, lines) = stored_revise(&stored).expect("the stored report");
        assert_eq!(
            lines,
            vec![format!(
                "the new checks of this revision are not complete: run run-0003 has no complete entry; finish it with --resume run-0003 {STEP_RESUME_FLAGS}"
            )]
        );
        assert!(lines[0].contains("--model-mode live --credentials keychain|ant"));
        // An OpenAI run names its provider, and its hint keeps the keychain as the only credential.
        stored.unfinished = Some((
            RecordId::new("run-0003").expect("an id"),
            ModelProvider::OpenAi,
        ));
        let (_, lines) = stored_revise(&stored).expect("the stored report");
        assert!(
            lines[0].ends_with(&format!("--resume run-0003 {STEP_RESUME_FLAGS_OPENAI}")),
            "{lines:?}"
        );
    }

    #[test]
    fn a_build_stop_line_escapes_the_reason_it_carries() {
        let stopped = Stopped {
            stage: "checks".to_owned(),
            spent: Cost::from_micro_dollars(0),
            reason: "a call\nwas\\refused\u{2066}".to_owned(),
        };
        let run = RecordId::new("run-0001").expect("an id");
        assert_eq!(
            build_stop_line(&stopped, &run, ""),
            "stopped checks: a call\\nwas\\\\refused\\u{2066}; resume with --resume run-0001"
        );
    }

    #[test]
    fn every_bidirectional_control_is_escaped_and_the_arabic_letter_mark_too() {
        for ch in [
            '\u{61c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202e}', '\u{2066}', '\u{2067}',
            '\u{2068}', '\u{2069}',
        ] {
            assert_eq!(
                safe_text(&format!("a{ch}b")),
                format!("a\\u{{{:x}}}b", u32::from(ch)),
                "{ch:?}"
            );
        }
    }
}
