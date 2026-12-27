//! A separate, explicit local runner operation. The loopback service and JSON
//! read API cannot execute it, supply a path, install an image or select a runner.
use super::{Digest, Result, Scope, Value, json};
use crate::{checks::DockerChecks, ports::OsNonce};
use hypertrial_contracts::{Record, RecordId};
use hypertrial_orchestration::{
    confirmation::{self, Category, Triage},
    ports::{CheckOutcome, CheckRunner, IdKind, IdSource, NonceSource},
};
use hypertrial_runner::ImageRef;
use serde::Deserialize;
use std::{
    ffi::OsString,
    io::{self, Read},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assessment {
    format: String,
    target: String,
    revision: String,
    network: String,
    claim: String,
    check: String,
    category: String,
    reason: String,
}

fn validate(scope: &Scope, report: &Value, bytes: &[u8]) -> Result<(RecordId, RecordId, Digest)> {
    if bytes.len() > super::MAX_REQUEST as usize {
        return Err("assessment too large".into());
    }
    let a: Assessment = serde_json::from_slice(bytes)?;
    if a.format != "hypertrial-triage/1"
        || a.category != "code"
        || a.target != scope.target
        || a.revision != scope.revision.as_str()
        || a.network != scope.network.to_string()
        || a.reason.trim().is_empty()
        || a.reason.len() > 4096
        || a.reason.chars().any(char::is_control)
    {
        return Err("a matching code triage assessment is required".into());
    }
    let matches = report["findings"].as_array().is_some_and(|entries| {
        entries.iter().any(|e| {
            e["kind"] == "behavior_changed"
                && e["claim"] == a.claim
                && e["checks"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|id| id == &a.check))
        })
    });
    if !matches {
        return Err("no matching behavior change".into());
    }
    Ok((
        RecordId::new(&a.claim)?,
        RecordId::new(&a.check)?,
        Digest::of_bytes(bytes),
    ))
}

// Reproducers are not additional rows in the immutable store. Keep their
// result IDs outside the regular res-NNNN allocation space.
struct PrivateIds(OsNonce);
impl IdSource for PrivateIds {
    fn allocate(
        &self,
        _: IdKind,
    ) -> std::result::Result<RecordId, hypertrial_orchestration::Error> {
        RecordId::new(&format!("review-{}", &self.0.next_nonce()[..48])).map_err(|e| {
            hypertrial_orchestration::Error::Encode {
                reason: e.to_string(),
            }
        })
    }
}

pub(super) fn run(args: &[OsString]) -> Result<()> {
    let (args, dossier) = match args {
        [rest @ .., flag, path] if flag == "--review-dir" => {
            (rest, Some(std::path::Path::new(path)))
        }
        _ => (args, None),
    };
    let [prefix @ .., image_flag, image, cap_flag, cap] = args else {
        return Err("missing image and run budget".into());
    };
    if image_flag != "--image" || cap_flag != "--max-runs" {
        return Err("expected --image ID --max-runs COUNT".into());
    }
    let scope = Scope::parse(prefix)?;
    if let Some(dir) = dossier {
        super::dossier::check_location(dir, &scope.source, &scope.state)?;
    }
    let image = image.to_str().ok_or("invalid image")?;
    let max_runs: usize = cap.to_str().ok_or("invalid budget")?.parse()?;
    if !(2..=256).contains(&max_runs) || !matches!(ImageRef::parse(image)?, ImageRef::Id(_)) {
        return Err("expected a pinned local image ID and 2 to 256 runs".into());
    }
    let mut input = Vec::new();
    io::stdin()
        .take(super::MAX_REQUEST + 1)
        .read_to_end(&mut input)?;
    let store = scope.pinned()?;
    let view = scope.load(&store)?;
    let (claim, check, evidence) = validate(&scope, &view.report, &input)?;
    let (network, manifest) = store.load_network(&scope.revision)?;
    let Some(Record::Claim(c)) = network.get(&claim) else {
        return Err("unavailable claim".into());
    };
    let package = c
        .subject()
        .as_str()
        .split('.')
        .next()
        .ok_or("missing package")?;
    if !hypertrial_adapters::is_package_name(package) {
        return Err("unsupported package".into());
    }
    let dir = tempfile::tempdir()?;
    let snapshot = scope.snapshot(&dir.path().join("tree"))?;
    if snapshot.digest() != manifest.snapshot_digest {
        return Err("changed snapshot".into());
    }
    let adapter_tree = hypertrial_adapters::snapshot_digest(snapshot.root())?;
    let runner = DockerChecks::new(
        image.to_string(),
        package.to_string(),
        dir.path().join("work"),
    )?;
    let environment = runner.environment();
    if view.report["environment"]["harness_sha256"] != environment.harness_sha256.to_string()
        || view.report["environment"]["image_id"] != image
    {
        return Err("stored checker pins do not match".into());
    }
    let result_ids: Vec<_> = network.records().filter_map(|record| match record {
        Record::Evidences(edge) if edge.to.id() == &check => Some(edge.from.id()),
        _ => None,
    }).filter(|id| matches!(network.get(id), Some(Record::Result(result)) if result.outcome == hypertrial_contracts::RunOutcome::Failed)).collect();
    let [result_id] = result_ids.as_slice() else {
        return Err("expected one failed result for the selected check".into());
    };
    let Some(Record::Result(result)) = network.get(result_id) else {
        return Err("stored result missing".into());
    };
    let stored = CheckOutcome {
        result: result.clone(),
        log: store.get_log(&result.log_digest)?,
    };
    let packet = confirmation::confirm_matching(
        &confirmation::Request {
            network: &network,
            claim: &claim,
            check: &check,
            snapshot: &snapshot,
            adapter_tree,
            environment,
            triage: Triage {
                category: Category::Code,
                evidence,
            },
            max_runs,
            runner: &runner,
            ids: &PrivateIds(OsNonce::new()?),
            nonces: &OsNonce::new()?,
        },
        &stored,
    )?;
    if hypertrial_adapters::snapshot_digest(snapshot.root())? != adapter_tree {
        return Err("snapshot changed".into());
    }
    if let Some(dir) = dossier {
        super::dossier::check_location(dir, &scope.source, &scope.state)?;
        let case = super::dossier::start(dir, &packet, &scope.target, scope.network, &view.holds)?;
        println!(
            "{}",
            json!({"format":"hypertrial-review-receipt/1","case_sha256":case,"packet_sha256":packet.digest(),"permitted_to_block":false,"status":"awaiting_blind_review"})
        );
        return Ok(());
    }
    println!(
        "{}",
        json!({"format":"hypertrial-reproduction/1","target":scope.target,
        "network":scope.network,"packet":serde_json::from_slice::<Value>(packet.bytes())?,
        "packet_sha256":packet.digest(),"holds":view.holds,"status":"unreviewed","permitted_to_block":false})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hypertrial_contracts::{Network, Revision};
    use hypertrial_repository::Snapshot;

    #[test]
    fn accepts_only_a_matching_behavior_change() {
        let scope = Scope {
            state: "unused".into(),
            source: "unused".into(),
            target: "example".into(),
            revision: Revision::new(&"a".repeat(40)).unwrap(),
            network: Digest::of_bytes(b"network"),
            repo: false,
            claim_count: 1,
        };
        let mut input = json!({"format":"hypertrial-triage/1","target":"example","revision":scope.revision,"network":scope.network,"claim":"claim","check":"check","category":"code","reason":"Observed violation"});
        let mut report =
            json!({"findings":[{"kind":"behavior_changed","claim":"claim","checks":["check"]}]});
        let valid = |input: &Value, report: &Value| {
            validate(&scope, report, &serde_json::to_vec(input).unwrap()).is_ok()
        };
        assert!(valid(&input, &report));
        for name in [
            "claim", "check", "target", "revision", "network", "category", "format", "reason",
        ] {
            let mut bad = input.clone();
            bad[name] = json!("");
            assert!(!valid(&bad, &report));
        }
        for category in ["step_changed", "sources_disagree", "gap"] {
            report["findings"][0]["kind"] = json!(category);
            assert!(!valid(&input, &report));
        }
        report["findings"][0]["kind"] = json!("behavior_changed");
        input["extra"] = json!(true);
        assert!(!valid(&input, &report));
    }

    #[test]
    #[ignore = "requires the Hypertrial VM and the pinned local Python runner image"]
    fn synthetic_queue_failure_reproduces_with_the_actual_python_harness() {
        let image = std::env::var("HYPERTRIAL_ADAPTERS_TEST_IMAGE")
            .expect("supply pinned Python runner image");
        assert!(matches!(ImageRef::parse(&image).unwrap(), ImageRef::Id(_)));
        let dir = tempfile::tempdir().unwrap();
        let code = dir.path().join("fixture");
        std::fs::create_dir_all(code.join("waiting_queue")).unwrap();
        std::fs::write(
            code.join("waiting_queue/__init__.py"),
            r#"class QueueFull(Exception):
    pass

class WaitingQueue:
    def __init__(self, capacity):
        self.capacity = capacity
        self.size = 0

    def enqueue(self, item):
        if self.size < self.capacity:
            self.size += 1
        # Deliberate fixture bug: silently ignore a full queue.
"#,
        )
        .unwrap();
        let snapshot = Snapshot::copy_directory(&code, &dir.path().join("snapshot")).unwrap();
        let records: Vec<Value> = serde_json::from_str(include_str!(
            "../../../contracts/tests/fixtures/waiting_queue.json"
        ))
        .unwrap();
        let network = Network::new(
            records
                .iter()
                .map(|row| Record::from_value(row).unwrap())
                .collect(),
        )
        .unwrap();
        let runner =
            DockerChecks::new(image, "waiting_queue".into(), dir.path().join("work")).unwrap();
        let claim_id = RecordId::new("claim-full-rejects").unwrap();
        let check_id = RecordId::new("check-full-enqueue").unwrap();
        let Some(Record::Claim(claim)) = network.get(&claim_id) else {
            panic!("claim missing")
        };
        let Some(Record::Check(check)) = network.get(&check_id) else {
            panic!("check missing")
        };
        let inputs = hypertrial_orchestration::ports::CheckInputs {
            result_id: RecordId::new("stored-test-result").unwrap(),
            revision: check.common.revision.clone(),
            nonce: OsNonce::new().unwrap().next_nonce(),
            subjects: vec![claim.subject().clone()],
            purpose: hypertrial_contracts::Purpose::Changed,
        };
        let stored = runner.run_check(&snapshot, check, &inputs).unwrap();
        assert_eq!(
            stored.result.outcome,
            hypertrial_contracts::RunOutcome::Failed
        );
        assert!(stored.log_matches_result());
        let stored_log: Value = serde_json::from_slice(&stored.log).unwrap();
        assert_eq!(stored_log["purpose"], "changed");
        assert_eq!(stored_log["result"], inputs.result_id.as_str());
        assert_eq!(stored_log["revision"], inputs.revision.as_str());
        assert_eq!(
            stored_log["snapshot"]["tree_sha256"],
            hypertrial_adapters::snapshot_digest(snapshot.root())
                .unwrap()
                .to_string()
        );
        assert_eq!(
            stored_log["harness"]["sha256"],
            runner.environment().harness_sha256.to_string()
        );
        assert!(
            stored_log["runs"]
                .as_array()
                .unwrap()
                .iter()
                .all(|run| run["image_id"] == runner.environment().image_id)
        );
        let mut linked: Vec<_> = network.records().cloned().collect();
        linked.push(Record::Result(stored.result.clone()));
        linked.push(Record::from_value(&json!({"type":"evidences","id":"stored-test-edge","revision":inputs.revision,"provenance":"engine","from":inputs.result_id,"to":check_id})).unwrap());
        let network = Network::new(linked).unwrap();
        let packet = confirmation::confirm_matching(
            &confirmation::Request {
                network: &network,
                claim: &claim_id,
                check: &check_id,
                snapshot: &snapshot,
                adapter_tree: hypertrial_adapters::snapshot_digest(snapshot.root()).unwrap(),
                environment: runner.environment(),
                triage: Triage {
                    category: Category::Code,
                    evidence: Digest::of_bytes(b"synthetic violation"),
                },
                max_runs: 12,
                runner: &runner,
                ids: &PrivateIds(OsNonce::new().unwrap()),
                nonces: &OsNonce::new().unwrap(),
            },
            &stored,
        )
        .unwrap();
        assert_eq!(packet.digest(), Digest::of_bytes(packet.bytes()));
        let data: Value = serde_json::from_slice(packet.bytes()).unwrap();
        assert_eq!(data["reviews"], json!([]));
        assert_eq!(
            data["stored_result"],
            serde_json::to_value(&stored.result).unwrap()
        );
        assert_eq!(data["stored_log"], stored_log);
        // The second call must still see a queue filled by the first.
        assert_eq!(
            data["minimized_check"]["body"]["steps"],
            data["original_check"]["body"]["steps"]
        );
        assert_eq!(
            data["minimized_check"]["body"]["steps"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert_ne!(data["original_result"]["id"], data["fresh_result"]["id"]);
        assert_eq!(data["fresh_result"]["outcome"], "failed");
        super::super::dossier::exercise(&dir.path().join("reviews"), &packet);
    }
}
