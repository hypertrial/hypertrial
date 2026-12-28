//! Inspect an interrupted run without modifying it, opening credentials or making requests.
use hypertrial_contracts::{Digest, RecordId, Revision, Text};
use hypertrial_orchestration::store::{JournalEntry, Store, TransferOutcome};
use serde_json::{Value, json};
use std::{collections::BTreeMap, ffi::OsString, path::Path, process::ExitCode};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn report(state: &Path, target: &str, run: &str) -> Result<Value> {
    super::commands::valid_target(target).map_err(|e| e.message)?;
    let run = RecordId::new(run)?;
    let store = Store::open_read_only(state, target)?;
    let verified = store.verify();
    if !verified.ok()
        || verified.notices.iter().any(|n| {
            n.path == ".lock"
                || (n.path.starts_with("runs/")
                    && (n.path.ends_with("journal.jsonl") || n.path.ends_with("index.jsonl")))
        })
    {
        return Err("store integrity or shared lock unavailable".into());
    }
    // Strict readers reject torn tails. A recovery status must not infer that a
    // missing final entry means a call was never dispatched.
    let dir = store.run_dir(&run)?;
    let index: Vec<Value> = dir
        .index_lines()?
        .iter()
        .map(|s| serde_json::from_str(s))
        .collect::<std::result::Result<_, _>>()?;
    let entries = dir.journal_entries()?;
    let target_hold = store.unsettled_call()?;
    summarize(
        target,
        run.as_str(),
        &index,
        &entries,
        target_hold.as_ref().map(ToString::to_string),
    )
}

fn summarize(
    target: &str,
    run: &str,
    index: &[Value],
    journal: &[JournalEntry],
    target_hold: Option<String>,
) -> Result<Value> {
    let start = index
        .iter()
        .find(|e| e["kind"] == "run")
        .ok_or("run is missing its start record")?;
    if start["run"] != run {
        return Err("run identity mismatch".into());
    }
    fn optional_text<'a>(start: &'a Value, field: &str) -> Result<Option<&'a str>> {
        match start.get(field) {
            None => Ok(None),
            Some(Value::String(value)) => {
                Text::new(value)?;
                Ok(Some(value))
            }
            _ => Err("invalid recorded text pin".into()),
        }
    }
    fn optional_number(start: &Value, field: &str) -> Result<Option<u64>> {
        match start.get(field) {
            None => Ok(None),
            Some(v) => Ok(Some(v.as_u64().ok_or("invalid recorded numeric pin")?)),
        }
    }
    let operation = optional_text(start, "operation")?;
    if operation.is_some_and(|s| !matches!(s, "build" | "revise")) {
        return Err("invalid operation".into());
    }
    let build = optional_text(start, "build")?.ok_or("missing build key")?;
    Digest::from_hex(build)?;
    let base = optional_text(start, "revision_base")?;
    let changed = optional_text(start, "revision_changed")?;
    if let Some(value) = base {
        Revision::new(value)?;
    }
    if let Some(value) = changed {
        Revision::new(value)?;
    }
    let search = optional_text(start, "search")?;
    if search.is_some_and(|s| {
        s != "off"
            && !s
                .strip_prefix("on:")
                .is_some_and(|v| v.parse::<u64>().is_ok())
    }) {
        return Err("invalid search pin".into());
    }
    let cap = optional_number(start, "max_cost_microdollars")?;
    let obligations = optional_number(start, "max_new_obligations")?;
    let model = match start.get("model") {
        None => None,
        Some(v) => {
            let obj = v.as_object().ok_or("invalid model pin")?;
            if obj.len() != 3 {
                return Err("invalid model pin".into());
            }
            let provider = optional_text(v, "provider")?.ok_or("missing provider")?;
            if !matches!(provider, "anthropic" | "openai") {
                return Err("invalid provider".into());
            }
            let name = optional_text(v, "model")?.ok_or("missing model")?;
            let effort = match v.get("effort") {
                Some(Value::Null) => None,
                Some(Value::String(s)) => {
                    Text::new(s)?;
                    Some(s.as_str())
                }
                _ => return Err("invalid model effort".into()),
            };
            Some(json!({"provider":provider,"model":name,"effort":effort}))
        }
    };
    let environment = match start.get("environment") {
        None => None,
        Some(v) => {
            let obj = v.as_object().ok_or("invalid environment")?;
            if obj.len() != 2 {
                return Err("invalid environment".into());
            }
            let harness = optional_text(v, "harness")?.ok_or("missing harness")?;
            Digest::from_hex(harness)?;
            let image = optional_text(v, "image")?.ok_or("missing image")?;
            Some(json!({"harness":harness,"image":image}))
        }
    };
    let mut pending = BTreeMap::new();
    let mut settled = 0u64;
    let mut last = None;
    for item in journal {
        match item {
            JournalEntry::Intent {
                call,
                stage,
                worst_case,
            } => {
                pending.insert(call.to_string(),json!({"call":call,"stage":stage,"reserved_microdollars":worst_case.micro_dollars()}));
            }
            JournalEntry::Transfer {
                call,
                stage,
                outcome,
                charged,
                ..
            } => {
                pending.remove(&call.to_string());
                settled = settled
                    .checked_add(charged.micro_dollars())
                    .ok_or("cost overflow")?;
                let outcome = match outcome {
                    TransferOutcome::Replied => "replied",
                    TransferOutcome::Refused => "refused",
                    TransferOutcome::Failed => "failed",
                    TransferOutcome::NotSent => "not_sent",
                    _ => "unknown",
                };
                last = Some(
                    json!({"call":call,"stage":stage,"outcome":outcome,"recorded_charge_microdollars":charged.micro_dollars()}),
                );
            }
            _ => return Err("unsupported journal entry".into()),
        }
    }
    let stages: Vec<_> = index
        .iter()
        .filter(|e| e["kind"] == "stage")
        .filter_map(|e| e["stage"].as_str())
        .collect();
    let completed = index.iter().any(|e| e["kind"] == "complete");
    let pin_missing = operation.is_none()
        || model.is_none()
        || cap.is_none()
        || environment.is_none()
        || (operation == Some("revise")
            && (obligations.is_none() || base.is_none() || changed.is_none()));
    let classification = if completed {
        "complete"
    } else if target_hold.is_some() || !pending.is_empty() {
        "charge_unresolved"
    } else if pin_missing {
        "legacy_or_incomplete_pins"
    } else {
        "interrupted_or_stopped"
    };
    let next = match classification {
        "complete" => "The run is complete. Inspect its stored report.",
        "charge_unresolved" => {
            "Keep the target held. Preserve the logs and reconcile the charge before another request. No automated reconciliation command is available."
        }
        "legacy_or_incomplete_pins" => {
            "Keep the run held. Its recorded pins are insufficient for a safe resume."
        }
        _ => {
            "Inspect the last command output and the target transfer log. If the cause is resolved and no charges are uncertain, explicitly resume the same run with its original inputs, model, environment and caps."
        }
    };
    Ok(
        json!({"format":"hypertrial-recovery-status/1","target":target,"run":run,
        "operation":operation,"base_revision":base,"changed_revision":changed,
        "build_key":build,"model":model,"environment":environment,"search":search,
        "max_cost_microdollars":cap,"max_new_obligations":obligations,
        "completed_stages":stages,"pending_work":"not recorded in the run index","complete":completed,
        "last_transfer":last,"recorded_charge_microdollars":settled,"unsettled_reservations":pending.values().collect::<Vec<_>>(),
        "target_unsettled_call":target_hold,"status":classification,"next_action":next,
        "limitations":["A build revision and package are not recorded in the run start record.","The journal alone does not establish total target spend or all transfer-log outcomes.","The exact stop reason may exist only in the original command output."]}),
    )
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    let result = (|| -> Result<Value> {
        let [_, state, target, run] = args else {
            return Err("usage: hypertrial recovery-status STATE TARGET RUN".into());
        };
        report(
            Path::new(state),
            target.to_str().ok_or("invalid target")?,
            run.to_str().ok_or("invalid run")?,
        )
    })();
    match result {
        Ok(value) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!(
                "{}",
                json!({"format":"hypertrial-recovery-status/1","error":e.to_string()})
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hypertrial_contracts::{Cost, Text};
    use hypertrial_orchestration::ports::IdKind;
    use std::fs;

    fn start(run: &str) -> Value {
        json!({"kind":"run","run":run,"operation":"revise","build":"a".repeat(64),"revision_base":"a".repeat(40),"revision_changed":"b".repeat(40),"max_cost_microdollars":100,"max_new_obligations":3,"search":"off","model":{"provider":"anthropic","model":"model","effort":"medium"},"environment":{"harness":"a".repeat(64),"image":"image"},"body":"must never appear"})
    }
    fn intent() -> JournalEntry {
        JournalEntry::Intent {
            call: RecordId::new("call-0001").unwrap(),
            stage: Text::new("checks").unwrap(),
            worst_case: Cost::from_micro_dollars(10),
        }
    }
    #[test]
    fn interrupted_charge_and_foreign_hold_require_reconciliation() {
        let index = vec![start("run-0001"), json!({"kind":"stage","stage":"claims"})];
        let v = summarize(
            "queue",
            "run-0001",
            &index,
            &[intent()],
            Some("call-0002".into()),
        )
        .unwrap();
        assert_eq!(v["status"], "charge_unresolved");
        assert_eq!(v["unsettled_reservations"][0]["reserved_microdollars"], 10);
        assert_eq!(v["target_unsettled_call"], "call-0002");
        assert_eq!(v["completed_stages"], json!(["claims"]));
        assert!(!v.to_string().contains("must never appear"));
        assert!(
            v["next_action"]
                .as_str()
                .unwrap()
                .contains("Keep the target held")
        );
    }
    #[test]
    fn malformed_pins_never_escape_in_the_output() {
        for path in [
            "environment",
            "max_cost_microdollars",
            "max_new_obligations",
            "revision_base",
            "build",
            "search",
            "model",
        ] {
            let mut row = start("run-0001");
            row[path] = json!({"secret":"must not escape"});
            assert!(
                summarize("queue", "run-0001", &[row], &[], None).is_err(),
                "{path}"
            );
        }
        let mut row = start("run-0001");
        row["environment"]["image"] = json!({"secret":"must not escape"});
        assert!(summarize("queue", "run-0001", &[row], &[], None).is_err());
    }
    #[test]
    fn search_cap_accepts_the_full_u64_range() {
        let mut row = start("run-0001");
        row["search"] = json!("on:4294967296");
        let result = summarize("queue", "run-0001", &[row.clone()], &[], None).unwrap();
        assert_eq!(result["search"], "on:4294967296");
        row["search"] = json!("on:18446744073709551616");
        assert!(summarize("queue", "run-0001", &[row], &[], None).is_err());
    }
    #[test]
    fn safe_stops_are_distinct_from_unknown_pins_and_completed_runs() {
        let mut index = vec![start("run-0001")];
        let transfer = JournalEntry::Transfer {
            call: RecordId::new("call-0001").unwrap(),
            stage: Text::new("checks").unwrap(),
            model: Text::new("model").unwrap(),
            outcome: TransferOutcome::NotSent,
            charged: Cost::from_micro_dollars(0),
        };
        let journal = vec![intent(), transfer];
        let v = summarize("queue", "run-0001", &index, &journal, None).unwrap();
        assert_eq!(v["status"], "interrupted_or_stopped");
        assert_eq!(v["last_transfer"]["outcome"], "not_sent");
        index[0]
            .as_object_mut()
            .unwrap()
            .remove("max_cost_microdollars");
        assert_eq!(
            summarize("queue", "run-0001", &index, &journal, None).unwrap()["status"],
            "legacy_or_incomplete_pins"
        );
        index.push(json!({"kind":"complete"}));
        assert_eq!(
            summarize("queue", "run-0001", &index, &journal, None).unwrap()["status"],
            "complete"
        );
        assert!(summarize("queue", "run-0002", &index, &journal, None).is_err());
    }
    #[test]
    fn actual_store_is_read_without_writes_and_torn_journal_is_refused() {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path();
        let store = Store::create(state, "queue").unwrap();
        let run = store.allocate_id(IdKind::Run).unwrap();
        let other = store.allocate_id(IdKind::Run).unwrap();
        let other_dir = store.run_dir(&other).unwrap();
        other_dir
            .append_index(&start(other.as_str()).to_string())
            .unwrap();
        let dir = store.run_dir(&run).unwrap();
        dir.append_index(&start(run.as_str()).to_string()).unwrap();
        dir.append_journal(&intent()).unwrap();
        drop(store);
        let before = fs::read(state.join("targets/queue/runs/run-0001/journal.jsonl")).unwrap();
        let result = report(state, "queue", run.as_str()).unwrap();
        assert_eq!(result["status"], "charge_unresolved");
        let foreign = report(state, "queue", other.as_str()).unwrap();
        assert_eq!(foreign["status"], "charge_unresolved");
        assert_eq!(foreign["target_unsettled_call"], "call-0001");
        assert_eq!(foreign["unsettled_reservations"], json!([]));
        assert_eq!(
            fs::read(state.join("targets/queue/runs/run-0001/journal.jsonl")).unwrap(),
            before
        );
        fs::write(
            state.join("targets/queue/runs/run-0001/journal.jsonl"),
            b"{\"kind\":",
        )
        .unwrap();
        assert!(report(state, "queue", run.as_str()).is_err());
    }
}
