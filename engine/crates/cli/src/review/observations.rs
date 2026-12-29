//! Read-only projections of held onboarding observations.
use super::{Digest, Result, Scope, Store, Value, json};
use hypertrial_contracts::Network;
use hypertrial_contracts::{Check, CheckResult, Record, RunOutcome};
use std::collections::{BTreeMap, BTreeSet};

// A comparison key contains the exact draft, check and execution environment.
// Revision and source necessarily change between adjacent commits.
pub(super) struct Observation {
    pub(super) value: Value,
    key: Value,
    outcome: String,
}

fn bounded(value: &Value) -> Option<String> {
    let value = serde_json::to_string(value).ok()?;
    (value.len() <= 256).then_some(value)
}

fn difference(
    check: &Check,
    body: &Value,
    subject: &hypertrial_contracts::Symbol,
) -> Option<Value> {
    let steps = body["report"]["steps"].as_array()?;
    if steps.len() != check.body.steps().len() {
        return None;
    }
    let entered = body["report"]["entered"].as_object()?;
    let first_subject = entered
        .iter()
        .filter_map(|(name, position)| {
            hypertrial_contracts::Symbol::new(name)
                .ok()
                .filter(|name| name.is_within(subject))
                .and_then(|_| position.as_u64())
        })
        .min()?;
    let mut found = None;
    for (index, step) in steps.iter().enumerate() {
        if step["index"] != index || !step["round"].is_null() {
            return None;
        }
        if step["last_mismatch"].is_null() {
            continue;
        }
        let mismatch_reached_subject = step["mismatch_reached"].as_array().is_some_and(|values| {
            values.iter().any(|value| {
                value
                    .as_str()
                    .and_then(|value| hypertrial_contracts::Symbol::new(value).ok())
                    .is_some_and(|value| value.is_within(subject))
            })
        });
        if found.is_some()
            || step["status"] != "mismatched"
            || step["last_mismatch"] != index
            || (index as u64) < first_subject
            || !mismatch_reached_subject
        {
            return None;
        }
        let written = serde_json::to_value(&check.body.steps()[index]).ok()?;
        let mut pair = None;
        let actual = step["observations"].as_array()?;
        let declared = written["observations"].as_array()?;
        if actual.len() != declared.len() {
            return None;
        }
        for (observation, expected_observation) in actual.iter().zip(declared) {
            let outcome = &observation["outcome"];
            if observation["status"] == "mismatched" {
                if outcome["status"] != "returned"
                    || outcome["form"] != true
                    || outcome["expected"]["form"] != true
                    || expected_observation.get("value").is_none()
                    || outcome["expected"].get("value") != expected_observation.get("value")
                    || pair.is_some()
                {
                    return None;
                }
                pair = Some((
                    bounded(outcome.get("expected")?.get("value")?)?,
                    bounded(outcome.get("value")?)?,
                ));
            }
        }
        if pair.is_none() {
            let expected = bounded(written.get("expect")?)?;
            let observed = match step["call"]["status"].as_str()? {
                "returned" => json!({"returns":step["call"].get("value")?}),
                "raised" => json!({"raises":step["call"].get("name")?}),
                _ => return None,
            };
            pair = Some((expected, bounded(&observed)?));
        }
        let (expected, observed) = pair?;
        if expected == observed {
            return None;
        }
        found = Some(json!({"expected":expected,"observed":observed}));
    }
    found
}

#[cfg(test)]
fn select(network: &Network) -> Result<(&hypertrial_contracts::Claim, &Check, &CheckResult)> {
    let mut claims = network.records().filter_map(|r| match r {
        Record::Claim(v) => Some(v),
        _ => None,
    });
    let mut checks = network.records().filter_map(|r| match r {
        Record::Check(v) => Some(v),
        _ => None,
    });
    let mut results = network.records().filter_map(|r| match r {
        Record::Result(v) => Some(v),
        _ => None,
    });
    let claim = claims.next().ok_or("missing draft claim")?;
    let check = checks.next().ok_or("missing draft check")?;
    let result = results.next().ok_or("missing draft result")?;
    if claims.next().is_some() || checks.next().is_some() || results.next().is_some()
        || claim.common.id.as_str() != "draft-claim" || check.common.id.as_str() != "draft-check"
        || result.common.id.as_str() != "draft-result" || claim.common.provenance != hypertrial_contracts::Provenance::AgentDraft
        || check.common.provenance != hypertrial_contracts::Provenance::AgentDraft
        || result.common.provenance != hypertrial_contracts::Provenance::Engine
        || !network.records().any(|r| matches!(r, Record::Evidences(e) if e.from.id()==&result.common.id && e.to.id()==&check.common.id)) {
        return Err("ambiguous onboarding records".into());
    }
    Ok((claim, check, result))
}

// The complete network and historical snapshot are loaded once per revision.
// Every claim must match its own typed chain and receipt before any history is shown.
pub(super) fn read_all(
    scope: &Scope,
    store: &Store,
    revision: &hypertrial_contracts::Revision,
    report: &Value,
) -> Result<Option<BTreeMap<String, Observation>>> {
    let Some(onboarding) = report.get("onboarding") else {
        return Ok(None);
    };
    let (network, manifest) = store.load_network(revision)?;
    if scope.repo || scope.revision == *revision {
        let tmp = tempfile::tempdir()?;
        let tree = if scope.repo {
            hypertrial_repository::Repository::open(&scope.source)?
                .export(revision, &tmp.path().join("source"))?
        } else {
            scope.snapshot(&tmp.path().join("source"))?
        };
        if tree.digest() != manifest.snapshot_digest
            || hypertrial_adapters::snapshot_digest(tree.root())?.to_string()
                != onboarding["existing_tests"]["snapshot_digest"]
        {
            return Err("historical source does not match observation".into());
        }
    }
    let claims = onboarding.get("claims");
    let ids: Vec<String> = if let Some(value) = claims {
        let map = value.as_object().ok_or("invalid draft claims")?;
        if !(2..=16).contains(&map.len()) || onboarding.get("receipt").is_some() {
            return Err("invalid draft claim count".into());
        }
        let expected: Vec<_> = (1..=map.len())
            .map(|i| format!("draft-{i}-claim"))
            .collect();
        if expected.iter().any(|id| !map.contains_key(id)) {
            return Err("invalid draft claim IDs".into());
        }
        expected
    } else {
        vec!["draft-claim".into()]
    };
    for kind in [
        "claim",
        "check",
        "result",
        "obligation",
        "derives",
        "discharges",
        "evidences",
    ] {
        if network.records().filter(|r| r.wire_type() == kind).count() != ids.len() {
            return Err("ambiguous onboarding records".into());
        }
    }
    let mut output = BTreeMap::new();
    for id in &ids {
        let prefix = id.strip_suffix("-claim").ok_or("invalid claim ID")?;
        let (claim, check, result) = select_chain(&network, prefix)?;
        let metadata = claims.map_or(onboarding, |value| &value[id]);
        let item = read_item(
            store,
            revision,
            report,
            &manifest.snapshot_digest,
            claim,
            check,
            result,
            metadata,
        )?;
        output.insert(id.clone(), item);
    }
    Ok(Some(output))
}

fn select_chain<'a>(
    network: &'a Network,
    prefix: &str,
) -> Result<(&'a hypertrial_contracts::Claim, &'a Check, &'a CheckResult)> {
    let find = |suffix: &str| {
        network
            .records()
            .find(|r| r.id().as_str() == format!("{prefix}-{suffix}"))
    };
    let Some(Record::Claim(claim)) = find("claim") else {
        return Err("missing claim".into());
    };
    let Some(Record::Check(check)) = find("check") else {
        return Err("missing check".into());
    };
    let Some(Record::Result(result)) = find("result") else {
        return Err("missing result".into());
    };
    let Some(Record::Obligation(obligation)) = find("obligation") else {
        return Err("missing obligation".into());
    };
    let Some(Record::Derives(derives)) = find("derives") else {
        return Err("missing derives".into());
    };
    let Some(Record::Discharges(discharges)) = find("discharges") else {
        return Err("missing discharges".into());
    };
    let Some(Record::Evidences(evidences)) = find("evidences") else {
        return Err("missing evidences".into());
    };
    if claim.common.provenance != hypertrial_contracts::Provenance::AgentDraft
        || check.common.provenance != hypertrial_contracts::Provenance::AgentDraft
        || obligation.common.provenance != hypertrial_contracts::Provenance::AgentDraft
        || result.common.provenance != hypertrial_contracts::Provenance::Engine
        || obligation.statement() != claim.statement()
        || derives.from.id() != &claim.common.id
        || derives.to.id() != &obligation.common.id
        || discharges.from.id() != &check.common.id
        || discharges.to.id() != &obligation.common.id
        || evidences.from.id() != &result.common.id
        || evidences.to.id() != &check.common.id
    {
        return Err("onboarding records are not uniquely linked".into());
    }
    Ok((claim, check, result))
}

#[cfg(test)]
pub(super) fn read(
    scope: &Scope,
    store: &Store,
    revision: &hypertrial_contracts::Revision,
    report: &Value,
) -> Result<Option<Observation>> {
    Ok(read_all(scope, store, revision, report)?.and_then(|mut v| v.remove("draft-claim")))
}

fn validate_test_rows(tests: &Value) -> Result<&Vec<Value>> {
    let full = tests["input_digest"] == Digest::of_bytes(b"[\"@all\"]").to_string();
    if full
        && tests["harness_digest"]
            != Digest::of_bytes(hypertrial_adapters::existing_tests::PYTEST_SUITE_HARNESS)
                .to_string()
    {
        return Err("full suite harness mismatch".into());
    }
    let tests_rows = tests["tests"]
        .as_array()
        .filter(|v| !v.is_empty() && v.len() <= if full { 4096 } else { 128 })
        .ok_or("invalid existing test list")?;
    let mut ids = BTreeSet::new();
    if tests_rows.iter().any(|v| {
        v["id"].as_str().is_none_or(|s| {
            s.is_empty()
                || s.len() > if full { 1024 } else { 256 }
                || s.chars().any(char::is_control)
                || !ids.insert(s)
        }) || !matches!(v["outcome"].as_str(), Some("passed" | "failed"))
    }) {
        return Err("invalid test receipt".into());
    }
    if !full
        && tests["input_digest"]
            != Digest::of_bytes(&serde_json::to_vec(
                &tests_rows.iter().map(|row| &row["id"]).collect::<Vec<_>>(),
            )?)
            .to_string()
    {
        return Err("test selection mismatch".into());
    }
    Ok(tests_rows)
}

#[allow(clippy::too_many_arguments)]
fn read_item(
    store: &Store,
    revision: &hypertrial_contracts::Revision,
    report: &Value,
    snapshot: &Digest,
    claim: &hypertrial_contracts::Claim,
    check: &Check,
    result: &CheckResult,
    metadata: &Value,
) -> Result<Observation> {
    let onboarding = &report["onboarding"];
    let claim_json = serde_json::to_value(claim)?;
    let statement = &claim_json["statement"];
    let receipt = &metadata["receipt"];
    let pins = &receipt["pins"];
    let tests = &onboarding["existing_tests"];
    let digest = |v: &Value| -> Result<Digest> {
        Ok(Digest::from_hex(v.as_str().ok_or("missing digest")?)?)
    };
    let draft = digest(&metadata["draft_sha256"])?;
    let evidence = store.get_log(&result.log_digest)?;
    let log: Value = serde_json::from_slice(&evidence)?;
    let image = pins["image"].as_str().ok_or("missing image")?;
    let package = pins["package"].as_str().ok_or("missing package")?;
    let check_digest = Digest::of_bytes(&serde_json_canonicalizer::to_vec(&(
        check,
        [claim.subject()],
    ))?);
    if serde_json_canonicalizer::to_vec(&log)? != evidence
        || receipt["format"] != "hypertrial-observation/1"
        || receipt["backend"] != "python/1"
        || receipt["evidence_sha256"] != result.log_digest.to_string()
        || pins["check"] != check_digest.to_string()
        || pins["revision"] != revision.as_str()
        || pins["purpose"] != "base"
        || pins["checker"] != report["environment"]["harness_sha256"]
        || report["environment"]["image_id"] != image
        || log["format"] != "hypertrial-adapter-log/2"
        || log["revision"] != revision.as_str()
        || log["result"] != result.common.id.as_str()
        || log["purpose"] != "base"
        || log["package"] != package
        || log["harness"]["sha256"] != pins["checker"]
        || log["snapshot"]["tree_sha256"] != pins["source"]
        || tests["snapshot_digest"] != pins["source"]
        || tests["image_id"] != image
        || tests["runner_digest"] != pins["runner_configuration"]
        || tests["format"] != "hypertrial-existing-tests/1"
        || !claim.subject().as_str().starts_with(&format!("{package}."))
        || receipt["outcome"] != result.outcome.as_str()
        || receipt["control_outcome"] != result.control_outcome.as_str()
        || receipt["witness_reached"] != result.witness_reached
    {
        return Err("onboarding evidence pins differ".into());
    }
    for field in [
        "source",
        "checker",
        "runner_configuration",
        "adapter_interface",
        "dependency_lock",
        "run.rs",
        "report.rs",
        "trace_file.rs",
        "tree.rs",
        "harness.rs",
    ] {
        digest(&pins[field])?;
    }
    for field in ["harness_digest", "input_digest", "log_digest"] {
        digest(&tests[field])?;
    }
    let tests_rows = validate_test_rows(tests)?;
    let runs = log["runs"]
        .as_array()
        .filter(|r| r.len() == 3)
        .ok_or("invalid runs")?;
    let mut body = None;
    let mut complete = result.counts_as_evidence()
        && result.outcome != RunOutcome::Error
        && result.method == hypertrial_contracts::Method::Trace
        && result.artifact == hypertrial_contracts::Artifact::Source
        && result.correspondence == hypertrial_contracts::Correspondence::Tested
        && result.coverage.degree() != hypertrial_contracts::CoverageDegree::None;
    let reaches_subject = |value: &Value| {
        value.as_array().is_some_and(|v| {
            v.iter().any(|entry| {
                entry
                    .as_str()
                    .and_then(|entry| hypertrial_contracts::Symbol::new(entry).ok())
                    .is_some_and(|symbol| symbol.is_within(claim.subject()))
            })
        })
    };
    complete &= result
        .coverage
        .reached()
        .iter()
        .any(|symbol| symbol.is_within(claim.subject()));
    for (role, trace) in [
        ("body", &check.body),
        ("control", &check.failing_control),
        ("witness", &check.witness),
    ] {
        let mut selected = runs.iter().filter(|r| r["role"] == role);
        let run = selected.next().ok_or("missing run")?;
        if selected.next().is_some() {
            return Err("duplicate run".into());
        }
        let expected = Digest::of_bytes(&serde_json::to_vec(
            &json!({"format":"hypertrial-trace/2","package":package,"purpose":"base","steps":trace.steps()}),
        )?);
        if run["trace_sha256"] != expected.to_string()
            || run["image_id"] != image
            || run["report"]["outcome"] != run["outcome"]
            || run["runner"]["stdout_truncated"] != false
            || run["runner"]["stderr_truncated"] != false
        {
            return Err("inconsistent trace run".into());
        }
        if (role == "body" && run["outcome"] != result.outcome.as_str())
            || (role == "control" && run["outcome"] != "failed")
            || (role == "witness" && run["outcome"] != "passed")
        {
            complete = false;
        }
        if role == "witness" && !reaches_subject(&run["report"]["reached"]) {
            complete = false;
        }
        if role == "control"
            && !run["report"]["steps"].as_array().is_some_and(|steps| {
                steps.iter().any(|step| {
                    step["status"] == "mismatched" && reaches_subject(&step["mismatch_reached"])
                })
            })
        {
            complete = false;
        }
        if role == "body" {
            if !reaches_subject(&run["report"]["reached"]) {
                complete = false;
            }
            body = Some(run);
        }
    }
    let difference = if complete && result.outcome == RunOutcome::Failed {
        body.and_then(|body| difference(check, body, claim.subject()))
    } else {
        None
    };
    if result.outcome == RunOutcome::Failed && difference.is_none() {
        complete = false;
    }
    let outcome = if complete {
        result.outcome.as_str()
    } else {
        "incomplete"
    };
    let mut check_key = serde_json::to_value(check)?;
    check_key
        .as_object_mut()
        .ok_or("invalid check")?
        .remove("revision");
    let mut environment = pins.as_object().ok_or("invalid pins")?.clone();
    for name in ["revision", "source", "check"] {
        environment.remove(name);
    }
    let test_ids: Vec<_> = tests_rows.iter().map(|t| t["id"].clone()).collect();
    let key = json!([
        draft,
        statement,
        check_key,
        environment,
        test_ids,
        tests["harness_digest"]
    ]);
    let value = json!({"label":"Observation from an unapproved draft", "subject":statement["subject"], "condition":statement["condition"], "guarantee":statement["guarantee"], "tests":tests_rows, "outcome":outcome, "comparison":"baseline", "difference":difference, "control_outcome":result.control_outcome.as_str(), "witness_reached":result.witness_reached, "draft_sha256":draft, "log_sha256":result.log_digest, "snapshot_sha256":snapshot, "limits":"Existing test outcomes are stored receipts. Draft intent and source support remain unreviewed. Execution assumes a cooperative target.", "owner_approved":false, "independently_confirmed":false, "permitted_to_block":false, "permitted_to_publish":false});
    Ok(Observation {
        value,
        key,
        outcome: outcome.to_owned(),
    })
}

pub(super) fn compare(previous: Option<&Observation>, current: &mut Observation, adjacent: bool) {
    let comparison = match previous {
        None => "baseline",
        Some(before)
            if !adjacent
                || before.key != current.key
                || before.outcome == "incomplete"
                || current.outcome == "incomplete" =>
        {
            "incomparable"
        }
        Some(before) if before.outcome == "passed" && current.outcome == "failed" => "changed",
        Some(before) if before.outcome == "failed" && current.outcome == "passed" => "repaired",
        Some(before)
            if before.outcome == "failed"
                && current.outcome == "failed"
                && before.value["difference"] != current.value["difference"] =>
        {
            "changed"
        }
        Some(_) => "unchanged",
    };
    current.value["comparison"] = json!(comparison);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic(key: Value, outcome: &str) -> Observation {
        Observation {
            value: json!({}),
            key,
            outcome: outcome.to_owned(),
        }
    }

    #[test]
    fn suite_receipt_requires_the_full_selection_pin_and_unique_complete_cases() -> Result<()> {
        let rows: Vec<_> = (0..180)
            .map(
                |i| json!({"id":format!("tests/test_queue.py::test_case[{i}]"),"outcome":"passed"}),
            )
            .collect();
        let mut receipt = json!({"input_digest":Digest::of_bytes(b"[\"@all\"]"),"harness_digest":Digest::of_bytes(hypertrial_adapters::existing_tests::PYTEST_SUITE_HARNESS),"tests":rows});
        assert_eq!(validate_test_rows(&receipt)?.len(), 180);
        let mut altered = receipt.clone();
        altered["harness_digest"] = json!(Digest::of_bytes(b"other"));
        assert!(validate_test_rows(&altered).is_err());
        altered = receipt.clone();
        altered["tests"][0]["outcome"] = json!("skipped");
        assert!(validate_test_rows(&altered).is_err());
        altered = receipt.clone();
        altered["tests"][1]["id"] = altered["tests"][0]["id"].clone();
        assert!(validate_test_rows(&altered).is_err());
        receipt["input_digest"] = json!(Digest::of_bytes(b"other"));
        assert!(validate_test_rows(&receipt).is_err());
        Ok(())
    }

    #[test]
    fn claim_chains_reject_swapped_result_and_obligation_links() -> Result<()> {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../../examples/python-queue/review.json"
        ))?;
        let records = fixture["get_evidence"]["data"]["records"]
            .as_object()
            .ok_or("fixture")?;
        let mut rows = Vec::new();
        for index in 1..=2 {
            for source in records.values() {
                let mut row = source.clone();
                for key in ["id", "from", "to"] {
                    if let Some(id) = row[key].as_str().and_then(|s| s.strip_prefix("draft-")) {
                        row[key] = json!(format!("draft-{index}-{id}"));
                    }
                }
                rows.push(row);
            }
        }
        let parse = |rows: &[Value]| -> Result<Network> {
            Ok(Network::new(
                rows.iter()
                    .map(Record::from_value)
                    .collect::<std::result::Result<Vec<_>, _>>()?,
            )?)
        };
        let valid = parse(&rows)?;
        assert!(select_chain(&valid, "draft-1").is_ok());
        assert!(select_chain(&valid, "draft-2").is_ok());
        let mut swapped = rows.clone();
        swapped
            .iter_mut()
            .find(|r| r["id"] == "draft-1-evidences")
            .ok_or("missing")?["to"] = json!("draft-2-check");
        assert!(select_chain(&parse(&swapped)?, "draft-1").is_err());
        let mut swapped = rows;
        swapped
            .iter_mut()
            .find(|r| r["id"] == "draft-1-discharges")
            .ok_or("missing")?["to"] = json!("draft-2-obligation");
        assert!(select_chain(&parse(&swapped)?, "draft-1").is_err());
        Ok(())
    }

    #[test]
    fn comparison_never_bridges_changed_inputs_or_incomplete_runs() {
        let before = synthetic(json!(["draft", "environment"]), "passed");
        let mut failure = synthetic(json!(["draft", "environment"]), "failed");
        compare(Some(&before), &mut failure, true);
        assert_eq!(failure.value["comparison"], "changed");
        let mut repair = synthetic(json!(["draft", "environment"]), "passed");
        compare(Some(&failure), &mut repair, true);
        assert_eq!(repair.value["comparison"], "repaired");
        failure.value["difference"] = json!({"expected":"1","observed":"2"});
        let mut changed_failure = synthetic(json!(["draft", "environment"]), "failed");
        changed_failure.value["difference"] = json!({"expected":"1","observed":"3"});
        compare(Some(&failure), &mut changed_failure, true);
        assert_eq!(changed_failure.value["comparison"], "changed");
        changed_failure.value["difference"] = failure.value["difference"].clone();
        compare(Some(&failure), &mut changed_failure, true);
        assert_eq!(changed_failure.value["comparison"], "unchanged");
        for (key, outcome, adjacent) in [
            (json!(["other", "environment"]), "passed", true),
            (json!(["draft", "environment"]), "incomplete", true),
            (json!(["draft", "environment"]), "passed", false),
        ] {
            let mut item = synthetic(key, outcome);
            compare(Some(&failure), &mut item, adjacent);
            assert_eq!(item.value["comparison"], "incomparable");
        }
    }

    #[test]
    #[ignore = "requires the isolated three-commit preview trial"]
    fn retained_trial_preserves_unapproved_failure_and_repair() -> Result<()> {
        let trial = std::path::PathBuf::from(
            std::env::var_os("HYPERTRIAL_PREVIEW_TRIAL").ok_or("missing trial")?,
        );
        let repo = std::path::PathBuf::from(
            std::env::var_os("HYPERTRIAL_PREVIEW_REPO").ok_or("missing repository")?,
        );
        let raw: Value = serde_json::from_slice(&std::fs::read(trial.join("C.json"))?)?;
        let scope = Scope::parse(&[
            "api".into(),
            trial.join("state").into(),
            "example".into(),
            raw["revision"].as_str().ok_or("revision")?.into(),
            raw["stored"]["network"].as_str().ok_or("network")?.into(),
            "--repo".into(),
            repo.into(),
        ])?;
        let store = scope.pinned()?;
        let entries = super::super::observation_history(&scope, &store)?;
        let rows = entries.as_array().ok_or("rows")?;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["observation"]["outcome"], "passed");
        assert_eq!(rows[1]["observation"]["outcome"], "failed");
        assert_eq!(rows[1]["observation"]["comparison"], "changed");
        assert_eq!(
            rows[1]["observation"]["difference"],
            json!({"expected":"1","observed":"2"})
        );
        assert_eq!(rows[1]["observation"]["tests"][0]["outcome"], "passed");
        assert_eq!(rows[2]["observation"]["outcome"], "passed");
        assert_eq!(rows[2]["observation"]["comparison"], "repaired");
        assert_eq!(rows[2]["observation"]["owner_approved"], false);
        let broken: Value = serde_json::from_slice(&std::fs::read(trial.join("B.json"))?)?;
        let broken_revision =
            hypertrial_contracts::Revision::new(broken["revision"].as_str().ok_or("revision")?)?;
        let (network, _) = store.load_network(&broken_revision)?;
        let (claim, check, _) = select(&network)?;
        let mut body = broken["log"]["runs"][0].clone();
        assert_eq!(
            difference(check, &body, claim.subject()),
            Some(json!({"expected":"1","observed":"2"}))
        );
        body["report"]["steps"][2]["observations"][0]["outcome"]["expected"]["value"] = json!(17);
        assert!(difference(check, &body, claim.subject()).is_none());
        body = broken["log"]["runs"][0].clone();
        body["report"]["steps"][2]["mismatch_reached"] = json!([]);
        assert!(difference(check, &body, claim.subject()).is_none());
        let bytes = super::super::stored_report(&store, &scope.revision)?;
        let report: Value = serde_json::from_slice(&bytes)?;
        for (pointer, value) in [
            ("/onboarding/receipt/pins/check", json!("0".repeat(64))),
            ("/onboarding/receipt/pins/revision", json!("0".repeat(40))),
            ("/onboarding/receipt/control_outcome", json!("passed")),
            ("/onboarding/receipt/witness_reached", json!(false)),
            (
                "/onboarding/existing_tests/tests/0/outcome",
                json!("skipped"),
            ),
        ] {
            let mut altered = report.clone();
            *altered.pointer_mut(pointer).ok_or("missing field")? = value;
            assert!(
                read(&scope, &store, &scope.revision, &altered).is_err(),
                "{pointer}"
            );
        }
        // A held or incomplete predecessor cannot establish a repair.
        let mut previous = synthetic(json!(["draft"]), "incomplete");
        previous.value["difference"] = json!({"expected":"1","observed":"2"});
        let mut current = synthetic(json!(["draft"]), "passed");
        compare(Some(&previous), &mut current, true);
        assert_eq!(current.value["comparison"], "incomparable");
        Ok(())
    }
}
