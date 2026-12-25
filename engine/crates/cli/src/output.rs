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
            FindingEntry::StepChanged {
                operation,
                change,
                check,
                added_claim,
                ..
            } => {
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
    use super::{
        StoredRevise, build_stop_line, detail, fault_lines, new_checks_lines, safe_text,
        stored_revise,
    };
    use hypertrial_contracts::{Cost, Digest, RecordId, Revision};
    use hypertrial_orchestration::build::Stopped;
    use hypertrial_orchestration::ports::ModelProvider;
    use hypertrial_orchestration::revise::{
        DroppedEntry, FindingEntry, Identity, InexpressibleEntry, KeptEntry, NewChecksReport,
        ReviseReport, STEP_RESUME_FLAGS, STEP_RESUME_FLAGS_OPENAI,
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
