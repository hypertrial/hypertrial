//! Explicit, read-only advisory reruns of a pinned network.
use crate::{checks::DockerChecks, ports::OsNonce};
use hypertrial_contracts::{
    Digest, Network, Purpose, Record, RecordId, Revision, RunOutcome, Symbol,
};
use hypertrial_orchestration::{
    ports::{CheckInputs, CheckRunner, NonceSource},
    report::stored_report,
    store::Store,
};
use hypertrial_repository::{Repository, Snapshot};
use hypertrial_runner::ImageRef;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::PathBuf,
    process::ExitCode,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const FORMAT: &str = "hypertrial-sweep/1";

struct Args {
    state: PathBuf,
    target: String,
    revision: Revision,
    network: Digest,
    source: PathBuf,
    repo: bool,
    image: String,
    deep: bool,
    max_runs: usize,
}
impl Args {
    fn parse(args: &[OsString]) -> Result<Self> {
        let [
            _,
            state,
            target,
            revision,
            network,
            kind,
            source,
            image_flag,
            image,
            tier_flag,
            tier,
            cap_flag,
            cap,
        ] = args
        else {
            return Err("usage: hypertrial sweep STATE TARGET REVISION NETWORK --repo|--snapshot PATH --image ID --tier fast|deep --max-runs COUNT".into());
        };
        let target = target.to_str().ok_or("invalid target")?;
        crate::commands::valid_target(target).map_err(|e| e.message)?;
        let repo = match kind.to_str() {
            Some("--repo") => true,
            Some("--snapshot") => false,
            _ => return Err("expected --repo or --snapshot".into()),
        };
        let deep = match tier.to_str() {
            Some("fast") => false,
            Some("deep") => true,
            _ => return Err("expected fast or deep".into()),
        };
        if image_flag != "--image" || tier_flag != "--tier" || cap_flag != "--max-runs" {
            return Err("invalid sweep flags".into());
        }
        let image = image.to_str().ok_or("invalid image")?;
        if !matches!(ImageRef::parse(image)?, ImageRef::Id(_)) {
            return Err("expected local image ID".into());
        }
        let max_runs = cap.to_str().ok_or("invalid run cap")?.parse()?;
        if !(3..=192).contains(&max_runs) {
            return Err("run cap must be between 3 and 192".into());
        }
        Ok(Self {
            state: state.into(),
            target: target.into(),
            revision: Revision::new(revision.to_str().ok_or("invalid revision")?)?,
            network: Digest::from_hex(network.to_str().ok_or("invalid network")?)?,
            source: source.into(),
            repo,
            image: image.into(),
            deep,
            max_runs,
        })
    }
}

// A whole-tree and support-graph comparison is intentionally conservative.
// Ignore only execution-specific records and the revision stamp. A changed or
// unavailable graph selects all checks. No skipped check is a fresh pass.
fn graph(network: &Network) -> Result<Vec<Vec<u8>>> {
    let mut rows = Vec::new();
    for r in network.records() {
        if matches!(
            r,
            Record::Result(_) | Record::Evidences(_) | Record::Succeeds(_)
        ) {
            continue;
        }
        let mut v = serde_json::to_value(r)?;
        v.as_object_mut()
            .ok_or("invalid record")?
            .remove("revision");
        rows.push(serde_json_canonicalizer::to_vec(&v)?);
    }
    rows.sort();
    Ok(rows)
}
fn clear(report: &Value) -> bool {
    ["findings", "gaps", "suspected"].iter().all(|key| {
        report
            .get(*key)
            .is_some_and(|v| v.as_array().is_some_and(Vec::is_empty))
    }) && ["unchecked", "missing_sources", "sources_cut_off"]
        .iter()
        .all(|key| {
            report
                .get(*key)
                .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
        })
        && report.get("error").is_some_and(Value::is_null)
        && report.get("new_checks").is_none_or(Value::is_null)
}
// Every linked result must be a qualifying pass. Missing evidence and mixed
// old outcomes both keep the check selected.
fn all_pass(network: &Network, get_log: impl Fn(&Digest) -> Option<Vec<u8>>) -> bool {
    checks(network).iter().all(|(check, subjects)| {
        let results: Vec<_> = network
            .records()
            .filter_map(|r| match r {
                Record::Evidences(e) if e.to.id() == &check.common.id => network.get(e.from.id()),
                _ => None,
            })
            .collect();
        !results.is_empty()
            && results.iter().all(|r| {
                let Record::Result(result) = r else {
                    return false;
                };
                if result.outcome != RunOutcome::Passed
                    || !result.counts_as_evidence()
                    || result.artifact != hypertrial_contracts::Artifact::Source
                    || !matches!(
                        result.correspondence,
                        hypertrial_contracts::Correspondence::Tested
                            | hypertrial_contracts::Correspondence::Proved
                    )
                    || result.coverage.degree() == hypertrial_contracts::CoverageDegree::None
                    || !result.coverage.gaps().is_empty()
                {
                    return false;
                }
                let Some(bytes) = get_log(&result.log_digest) else {
                    return false;
                };
                if Digest::of_bytes(&bytes) != result.log_digest {
                    return false;
                }
                let Ok(log): std::result::Result<Value, _> = serde_json::from_slice(&bytes) else {
                    return false;
                };
                log["result"] == result.common.id.as_str()
                    && log["revision"] == result.common.revision.as_str()
                    && qualifies(&log, subjects)
            })
    })
}
fn fast_unchanged(
    store: &Store,
    network: &Network,
    manifest: &hypertrial_orchestration::store::NetworkManifest,
    report: &Value,
) -> bool {
    let Some(prev) = &manifest.previous else {
        return false;
    };
    let Ok(Some(head)) = store.head(&prev.revision) else {
        return false;
    };
    if head != prev.network {
        return false;
    }
    let Ok((parent, prior_manifest)) = store.load_network(&prev.revision) else {
        return false;
    };
    if prior_manifest.snapshot_digest != manifest.snapshot_digest || !clear(report) {
        return false;
    }
    let Ok(prior) = stored_report(store, &prev.revision) else {
        return false;
    };
    let Ok(prior): std::result::Result<Value, _> = serde_json::from_slice(&prior) else {
        return false;
    };
    if prior["format"] != hypertrial_orchestration::report::FORMAT
        || prior["network"] != prev.network.to_string()
        || prior["revision"] != prev.revision.as_str()
        || !clear(&prior)
        || report["environment"] != prior["environment"]
    {
        return false;
    }
    all_pass(network, |d| store.get_log(d).ok())
        && all_pass(&parent, |d| store.get_log(d).ok())
        && matches!((graph(network),graph(&parent)),(Ok(a),Ok(b)) if a==b)
}
fn within_cap(checks: usize, cap: usize) -> bool {
    checks.checked_mul(3).is_some_and(|needed| needed <= cap)
}

fn checks(network: &Network) -> Vec<(hypertrial_contracts::Check, Vec<Symbol>)> {
    let subjects: BTreeMap<_, _> = network
        .records()
        .filter_map(|r| {
            if let Record::Claim(c) = r {
                Some((c.common.id.clone(), c.subject().clone()))
            } else {
                None
            }
        })
        .collect();
    let mut obligations: BTreeMap<RecordId, BTreeSet<Symbol>> = BTreeMap::new();
    let mut links: BTreeMap<RecordId, Vec<RecordId>> = BTreeMap::new();
    for r in network.records() {
        match r {
            Record::Derives(e) => {
                if let Some(s) = subjects.get(e.from.id()) {
                    obligations
                        .entry(e.to.id().clone())
                        .or_default()
                        .insert(s.clone());
                }
            }
            Record::Discharges(e) => links
                .entry(e.from.id().clone())
                .or_default()
                .push(e.to.id().clone()),
            _ => {}
        }
    }
    network
        .records()
        .filter_map(|r| {
            if let Record::Check(c) = r {
                Some((
                    c.clone(),
                    links
                        .get(&c.common.id)
                        .into_iter()
                        .flatten()
                        .filter_map(|id| obligations.get(id))
                        .flatten()
                        .cloned()
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect(),
                ))
            } else {
                None
            }
        })
        .collect()
}
// Each direct subject must be reached by body, witness and the first mismatch
// of the control. An otherwise passing check may not cover a shared subject.
fn qualifies(log: &Value, subjects: &[Symbol]) -> bool {
    let Some(runs) = log["runs"].as_array().filter(|r| r.len() == 3) else {
        return false;
    };
    let get = |role: &str| {
        let mut it = runs.iter().filter(|r| r["role"] == role);
        let first = it.next()?;
        it.next().is_none().then_some(first)
    };
    let (Some(body), Some(witness), Some(control)) = (get("body"), get("witness"), get("control"))
    else {
        return false;
    };
    let reached = |value: &Value, subject: &Symbol| {
        value.as_array().is_some_and(|xs| {
            xs.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| Symbol::new(s).ok())
                .any(|s| s.is_within(subject))
        })
    };
    let Some(first) = control["report"]["steps"]
        .as_array()
        .and_then(|s| s.iter().find(|step| step["status"] == "mismatched"))
    else {
        return false;
    };
    !subjects.is_empty()
        && control["outcome"] == "failed"
        && witness["outcome"] == "passed"
        && subjects.iter().all(|s| {
            reached(&body["report"]["reached"], s)
                && reached(&witness["report"]["reached"], s)
                && reached(&first["mismatch_reached"], s)
        })
}
fn execute(args: &[OsString]) -> Result<Value> {
    let a = Args::parse(args)?;
    let store = Store::open_read_only(&a.state, &a.target)?;
    let verified = store.verify();
    if !verified.ok() || !verified.notices.is_empty() {
        return Err("store integrity is incomplete".into());
    }
    if store.head(&a.revision)? != Some(a.network) {
        return Err("network does not match current revision head".into());
    }
    let (network, manifest) = store.load_network(&a.revision)?;
    let report: Value = serde_json::from_slice(&stored_report(&store, &a.revision)?)?;
    if report["format"] != hypertrial_orchestration::report::FORMAT
        || report["revision"] != a.revision.as_str()
        || report["network"] != a.network.to_string()
    {
        return Err("report pin mismatch".into());
    }
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("snapshot");
    let snapshot = if a.repo {
        Repository::open(&a.source)?.export(&a.revision, &root)?
    } else {
        Snapshot::copy_directory(&a.source, &root)?
    };
    if snapshot.digest() != manifest.snapshot_digest {
        return Err("source snapshot mismatch".into());
    }
    let baseline = DockerChecks::new(
        a.image.clone(),
        "validation".into(),
        temp.path().join("validation"),
    )?
    .environment();
    if report["environment"]["harness_sha256"] != baseline.harness_sha256.to_string()
        || report["environment"]["image_id"] != baseline.image_id
    {
        return Err("stored checker pins do not match".into());
    }
    let unchanged = !a.deep && fast_unchanged(&store, &network, &manifest, &report);
    let all = checks(&network);
    let selected = if unchanged { Vec::new() } else { all };
    if !within_cap(selected.len(), a.max_runs) {
        return Err("selected checks exceed run cap; no checks started".into());
    }
    let nonces = OsNonce::new()?;
    let initial = hypertrial_adapters::snapshot_digest(snapshot.root())?;
    let mut observations = Vec::new();
    let mut attempted = 0usize;
    for (check, subjects) in selected {
        let attempt = || -> Result<Value> {
            let packages: BTreeSet<_> = subjects
                .iter()
                .filter_map(|s| s.as_str().split('.').next())
                .collect();
            let Some(package) = packages
                .iter()
                .next()
                .filter(|_| packages.len() == 1 && !subjects.is_empty())
            else {
                return Err("check subjects have no unique package".into());
            };
            if !hypertrial_adapters::is_package_name(package) {
                return Err("unsupported package name".into());
            }
            let nonce = nonces.next_nonce();
            let inputs = CheckInputs {
                result_id: RecordId::new(&format!("sweep-{}", &nonce[..48]))?,
                revision: a.revision.clone(),
                nonce,
                subjects: subjects.clone(),
                purpose: Purpose::Base,
            };
            let runner =
                DockerChecks::new(a.image.clone(), (*package).into(), temp.path().join("work"))?;
            let result = runner
                .run_check(&snapshot, &check, &inputs)
                .map_err(|e| e.to_string())?;
            result.validate_against(&inputs)?;
            let log: Value = serde_json::from_slice(&result.log)?;
            if result.result.outcome == RunOutcome::Error
                || !result.result.counts_as_evidence()
                || !qualifies(&log, &subjects)
            {
                return Err("check hygiene or subject coverage is incomplete".into());
            }
            Ok(
                json!({"check":check.common.id,"subjects":subjects,"result":result.result,"log":log}),
            )
        };
        attempted += 1;
        match attempt() {
            Ok(observation) => observations.push(observation),
            Err(error) => return Ok(incomplete(&a, &observations, attempted, &error.to_string())),
        }
    }
    if hypertrial_adapters::snapshot_digest(snapshot.root()).ok() != Some(initial) {
        return Ok(incomplete(
            &a,
            &observations,
            attempted,
            "source snapshot changed during sweep",
        ));
    }
    Ok(
        json!({"format":FORMAT,"target":a.target,"revision":a.revision,"network":a.network,"snapshot":manifest.snapshot_digest,"tier":if a.deep {"deep"}else{"fast"},"selection":if unchanged {"unchanged_snapshot_and_support"}else{"all_checks_conservative"},"max_runs":a.max_runs,"completed_checks":observations.len(),"attempted_checks":attempted,"completed_container_runs":observations.len()*3,"observations":observations,"status":"advisory","permitted_to_block":false,"model_calls":0,"freshness":"unassessed"}),
    )
}
fn incomplete(a: &Args, observations: &[Value], attempted: usize, error: &str) -> Value {
    json!({"format":FORMAT,"target":a.target,"revision":a.revision,"network":a.network,
        "status":"incomplete","error":error,"attempted_checks":attempted,"completed_checks":observations.len(),
        "completed_container_runs":observations.len()*3,"observations":observations,"permitted_to_block":false})
}
pub(super) fn run(args: &[OsString]) -> ExitCode {
    match execute(args) {
        Ok(v) => {
            println!("{v}");
            if v["status"] == "incomplete" {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => {
            eprintln!(
                "{}",
                json!({"format":FORMAT,"status":"incomplete","error":e.to_string(),"permitted_to_block":false})
            );
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuse_unpinned_images_and_too_small_or_large_caps() {
        let revision = "a".repeat(40);
        let network = "b".repeat(64);
        let image = format!("sha256:{}", "c".repeat(64));
        let base = vec![
            "sweep",
            "/tmp/a",
            "target",
            &revision,
            &network,
            "--snapshot",
            "/tmp/b",
            "--image",
            "ubuntu:latest",
            "--tier",
            "fast",
            "--max-runs",
            "3",
        ];
        let args: Vec<OsString> = base.iter().map(OsString::from).collect();
        assert!(Args::parse(&args).is_err());
        let mut valid = args.clone();
        valid[8] = image.into();
        assert!(Args::parse(&valid).is_ok());
        valid[12] = "2".into();
        assert!(Args::parse(&valid).is_err());
        valid[12] = "193".into();
        assert!(Args::parse(&valid).is_err());
    }
    #[test]
    fn fast_graph_includes_all_relevant_support_and_ignores_revision_only() {
        let data: Vec<Value> = serde_json::from_str(include_str!(
            "../../contracts/tests/fixtures/waiting_queue.json"
        ))
        .unwrap();
        let network = |items: &[Value]| {
            Network::new(
                items
                    .iter()
                    .map(|v| Record::from_value(v).unwrap())
                    .collect(),
            )
            .unwrap()
        };
        let first = network(&data);
        let mut moved = data.clone();
        for row in &mut moved {
            row["revision"] = json!("a".repeat(40));
        }
        let second = network(&moved);
        assert_eq!(graph(&first).unwrap(), graph(&second).unwrap());
        moved[0]["provenance"]["prompt_version"] = json!("different");
        assert_ne!(graph(&first).unwrap(), graph(&network(&moved)).unwrap());
        let selected = checks(&first);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].0.common.id.as_str(), "check-full-enqueue");
        assert_eq!(
            selected[0].1.iter().map(Symbol::as_str).collect::<Vec<_>>(),
            ["waiting_queue.WaitingQueue.enqueue"]
        );
        assert!(within_cap(1, 3));
        assert!(!within_cap(2, 3));
        assert!(!within_cap(usize::MAX, 192));
    }
    #[test]
    fn fast_requires_every_linked_result_to_be_a_qualifying_pass() {
        let mut data: Vec<Value> = serde_json::from_str(include_str!(
            "../../contracts/tests/fixtures/waiting_queue.json"
        ))
        .unwrap();
        let subject = "waiting_queue.WaitingQueue.enqueue";
        let log = json!({"result":"result-full-enqueue-r1","revision":"246b8b2f94f7004707a42582b1560eba41178ea7","runs":[{"role":"body","report":{"reached":[subject]}},{"role":"witness","outcome":"passed","report":{"reached":[subject]}},{"role":"control","outcome":"failed","report":{"steps":[{"status":"mismatched","mismatch_reached":[subject]}]}}]});
        let bytes = serde_json::to_vec(&log).unwrap();
        let row = data.iter_mut().find(|r| r["type"] == "result").unwrap();
        row["coverage"]["gaps"] = json!([]);
        row["log_digest"] = json!(Digest::of_bytes(&bytes));
        let make = |rows: &[Value]| {
            Network::new(
                rows.iter()
                    .map(|r| Record::from_value(r).unwrap())
                    .collect(),
            )
            .unwrap()
        };
        assert!(all_pass(&make(&data), |_| Some(bytes.clone())));
        assert!(!all_pass(&make(&data), |_| None));
        data.iter_mut().find(|r| r["type"] == "result").unwrap()["outcome"] = json!("failed");
        assert!(!all_pass(&make(&data), |_| Some(bytes.clone())));
    }
    #[test]
    fn partial_report_keeps_completed_observations_without_counting_attempted_containers() {
        let a = Args {
            state: "state".into(),
            target: "t".into(),
            revision: Revision::new(&"a".repeat(40)).unwrap(),
            network: Digest::of_bytes(b"n"),
            source: "src".into(),
            repo: false,
            image: format!("sha256:{}", "c".repeat(64)),
            deep: true,
            max_runs: 6,
        };
        let v = incomplete(&a, &[json!({"check":"first"})], 2, "runner unavailable");
        assert_eq!(v["status"], "incomplete");
        assert_eq!(v["attempted_checks"], 2);
        assert_eq!(v["completed_checks"], 1);
        assert_eq!(v["completed_container_runs"], 3);
        assert!(v.get("actual_runs").is_none());
        assert_eq!(v["observations"][0]["check"], "first");
    }
    #[test]
    fn real_adapter_golden_log_satisfies_the_hygiene_rule() {
        let log: Value = serde_json::from_str(include_str!(
            "../../adapters/tests/fixtures/normal_run_log.json"
        ))
        .unwrap();
        assert!(qualifies(
            &log,
            &[Symbol::new("stubpkg.core.double").unwrap()]
        ));
    }
    #[test]
    fn incomplete_reports_are_not_clean() {
        let clean = json!({"findings":[],"gaps":[],"suspected":[],"error":null});
        assert!(clear(&clean));
        assert!(!clear(&json!({"findings":[],"error":null})));
        for (field, value) in [
            ("findings", json!([{}])),
            ("unchecked", json!([{}])),
            ("missing_sources", json!([{}])),
            ("error", json!({})),
            ("new_checks", json!({})),
            ("gaps", Value::Null),
        ] {
            let mut report = clean.clone();
            report[field] = value;
            assert!(!clear(&report));
        }
    }
    #[test]
    fn subject_specific_hygiene_rejects_unrelated_first_mismatch_and_missing_witness() {
        let s = Symbol::new("pkg.Queue.put").unwrap();
        let mut log = json!({"runs":[{"role":"body","report":{"reached":["pkg.Queue.put"]}}, {"role":"witness","outcome":"passed","report":{"reached":["pkg.Queue.put"]}}, {"role":"control","outcome":"failed","report":{"steps":[{"status":"mismatched","mismatch_reached":["pkg.Queue.put"]}]}}]});
        assert!(qualifies(&log, std::slice::from_ref(&s)));
        log["runs"][2]["report"]["steps"] = json!([{"status":"mismatched","mismatch_reached":[]},{"status":"mismatched","mismatch_reached":["pkg.Queue.put"]}]);
        assert!(!qualifies(&log, std::slice::from_ref(&s)));
        log["runs"][1]["report"]["reached"] = json!([]);
        assert!(!qualifies(&log, &[s]));
    }
    #[test]
    #[ignore = "requires the isolated Hypertrial VM and pinned local Python image"]
    fn synthetic_queue_uses_the_real_sweep_hygiene() {
        let image = std::env::var("HYPERTRIAL_ADAPTERS_TEST_IMAGE").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let code = dir.path().join("code");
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
        if self.size >= self.capacity:
            raise QueueFull()
        self.size += 1
"#,
        )
        .unwrap();
        let snapshot = Snapshot::copy_directory(&code, &dir.path().join("snapshot")).unwrap();
        let data: Vec<Value> = serde_json::from_str(include_str!(
            "../../contracts/tests/fixtures/waiting_queue.json"
        ))
        .unwrap();
        let network = Network::new(
            data.iter()
                .map(|v| Record::from_value(v).unwrap())
                .collect(),
        )
        .unwrap();
        let entries = checks(&network);
        assert_eq!(entries.len(), 1);
        let (check, subjects) = &entries[0];
        let inputs = CheckInputs {
            result_id: RecordId::new("sweep-example").unwrap(),
            revision: check.common.revision.clone(),
            nonce: OsNonce::new().unwrap().next_nonce(),
            subjects: subjects.clone(),
            purpose: Purpose::Base,
        };
        let runner =
            DockerChecks::new(image, "waiting_queue".into(), dir.path().join("work")).unwrap();
        let outcome = runner.run_check(&snapshot, check, &inputs).unwrap();
        outcome.validate_against(&inputs).unwrap();
        assert_eq!(outcome.result.outcome, RunOutcome::Passed);
        assert!(outcome.result.counts_as_evidence());
        assert!(qualifies(
            &serde_json::from_slice(&outcome.log).unwrap(),
            subjects
        ));
    }
}
