use hypertrial_contracts::{
    Artifact, Check, CheckResult, Common, Correspondence, Coverage, CoverageDegree, Digest, Method,
    Network, Provenance, Record, RecordId, RunOutcome,
};
use hypertrial_orchestration::{
    confirmation::{Category, Request, Triage, confirm},
    fake::{CounterIds, CounterNonce},
    ports::{CheckInputs, CheckOutcome, CheckRunError, CheckRunner, RunEnvironment},
};
use hypertrial_repository::Snapshot;
use serde_json::{Value, json};
use std::{
    fs,
    sync::atomic::{AtomicUsize, Ordering},
};
use tempfile::TempDir;

struct Runner {
    calls: AtomicUsize,
    faulty: Option<&'static str>,
}
impl Runner {
    fn new(faulty: Option<&'static str>) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            faulty,
        }
    }
}
fn environment() -> RunEnvironment {
    RunEnvironment {
        harness_sha256: Digest::of_bytes(b"harness"),
        image_id: "image-pin".into(),
    }
}
fn tree() -> Digest {
    Digest::of_bytes(b"tree")
}
impl CheckRunner for Runner {
    fn environment(&self) -> RunEnvironment {
        environment()
    }
    fn run_check(
        &self,
        _snapshot: &Snapshot,
        check: &Check,
        input: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        let count = self.calls.fetch_add(1, Ordering::SeqCst);
        if self.faulty == Some("runner") {
            return Err(CheckRunError {
                reason: "offline".into(),
                unavailable: true,
            });
        }
        let rows: Vec<_> = check
            .body
            .steps()
            .iter()
            .map(|s| serde_json::to_value(s).unwrap())
            .collect();
        if !rows
            .iter()
            .any(|s| s["call"]["operation"] == "WaitingQueue.__init__")
        {
            return Err(CheckRunError {
                reason: "constructor missing".into(),
                unavailable: false,
            });
        }
        let failure = if self.faulty == Some("early") {
            Some(0)
        } else {
            rows.iter().position(|s| s["call"]["args"] == json!(["b"]))
        };
        let failing = failure.is_some() && rows.len() >= 2;
        let body = if failing { "failed" } else { "passed" };
        let entries:Vec<_>=rows.iter().enumerate().map(|(i,_)|json!({"index":i,"round":null,"status":if failing && (failure==Some(i) || (self.faulty==Some("multiple") && i==0)){"mismatched"}else{"matched"},"last_mismatch":if failing && (failure==Some(i) || (self.faulty==Some("multiple") && i==0)){json!(if self.faulty==Some("malformed") && count>0 {i+1}else{i})}else{Value::Null},"call":{"status":"returned","value":if self.faulty==Some("drift") && count>0 {"different"}else{"wrong"}},"observations":[],"reached":[input.subjects[0]],"mismatch_reached":[input.subjects[0]]})).collect();
        let roles = [
            ("body", &check.body, body),
            ("control", &check.failing_control, "failed"),
            ("witness", &check.witness, "passed"),
        ];
        let runs:Vec<_>=roles.into_iter().map(|(role,trace,outcome)|{
            let doc=json!({"format":"hypertrial-trace/2","package":"waiting_queue","purpose":"base","steps":trace.steps()});
            let digest=Digest::of_bytes(&serde_json::to_vec(&doc).unwrap());
            json!({"role":role,"trace_sha256":digest,"image_id":if self.faulty==Some("image"){"wrong"}else{"image-pin"},"outcome":outcome,"runner":{"stdout_truncated":self.faulty==Some("truncated"),"stderr_truncated":false},"report":{"outcome":outcome,"entered":{input.subjects[0].as_str():if self.faulty==Some("early"){1}else{0}},"steps":if role=="body"{json!(entries)}else{json!([])}}})
        }).collect();
        let log = json!({"format":"hypertrial-adapter-log/2","revision":input.revision,"result":input.result_id,"purpose":"base","package":"waiting_queue","snapshot":{"tree_sha256":if self.faulty==Some("tree"){Digest::of_bytes(b"bad")}else{tree()}},"harness":{"sha256":environment().harness_sha256},"runs":runs});
        let bytes = serde_json_canonicalizer::to_vec(&log).unwrap();
        let result = CheckResult {
            common: Common {
                id: input.result_id.clone(),
                revision: input.revision.clone(),
                provenance: Provenance::Engine,
            },
            outcome: if failing {
                RunOutcome::Failed
            } else {
                RunOutcome::Passed
            },
            control_outcome: if self.faulty == Some("control") {
                RunOutcome::Passed
            } else {
                RunOutcome::Failed
            },
            witness_reached: self.faulty != Some("witness"),
            artifact: Artifact::Source,
            method: Method::Trace,
            coverage: Coverage::new(
                CoverageDegree::Sampled,
                vec![input.subjects[0].clone()],
                vec![],
            )
            .unwrap(),
            correspondence: Correspondence::Tested,
            log_digest: Digest::of_bytes(&bytes),
        };
        Ok(CheckOutcome { result, log: bytes })
    }
}
struct Fixture {
    _root: TempDir,
    snapshot: Snapshot,
    network: Network,
    claim: RecordId,
    check: RecordId,
    ids: CounterIds,
    nonces: CounterNonce,
}
impl Fixture {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let source = root.path().join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("code.py"), "fixture").unwrap();
        let snapshot = Snapshot::copy_directory(&source, &root.path().join("snapshot")).unwrap();
        let mut rows: Vec<Value> = serde_json::from_str(include_str!(
            "../../contracts/tests/fixtures/waiting_queue.json"
        ))
        .unwrap();
        let check = rows
            .iter_mut()
            .find(|r| r["id"] == "check-full-enqueue")
            .unwrap();
        let steps = check["body"]["steps"].as_array_mut().unwrap();
        steps.push(steps[0].clone());
        let network = Network::new(
            rows.iter()
                .map(|r| Record::from_value(r).unwrap())
                .collect(),
        )
        .unwrap();
        Self {
            _root: root,
            snapshot,
            network,
            claim: RecordId::new("claim-full-rejects").unwrap(),
            check: RecordId::new("check-full-enqueue").unwrap(),
            ids: CounterIds::default(),
            nonces: CounterNonce::default(),
        }
    }
    fn request<'a>(&'a self, runner: &'a Runner) -> Request<'a> {
        Request {
            network: &self.network,
            claim: &self.claim,
            check: &self.check,
            snapshot: &self.snapshot,
            adapter_tree: tree(),
            environment: environment(),
            triage: Triage {
                category: Category::Code,
                evidence: Digest::of_bytes(b"assessment"),
            },
            max_runs: 20,
            runner,
            ids: &self.ids,
            nonces: &self.nonces,
        }
    }
}

#[test]
fn minimizes_the_same_violation_and_produces_a_pinned_unreviewed_packet() {
    let fixture = Fixture::new();
    let runner = Runner::new(None);
    let packet = confirm(&fixture.request(&runner)).unwrap();
    assert_eq!(packet.digest(), Digest::of_bytes(packet.bytes()));
    let data: Value = serde_json::from_slice(packet.bytes()).unwrap();
    assert_eq!(data["format"], "hypertrial-confirmation/1");
    assert_eq!(data["reviews"], json!([]));
    assert_eq!(
        data["minimized_check"]["body"]["steps"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        data["minimized_check"]["body"]["steps"],
        json!(data["original_check"]["body"]["steps"].as_array().unwrap()[..3])
    );
    assert_ne!(data["original_result"]["id"], data["fresh_result"]["id"]);
    assert_eq!(data["fresh_result"]["outcome"], "failed");
    assert_eq!(data["adapter_tree"], tree().to_string());
    assert!(runner.calls.load(Ordering::SeqCst) >= 3);
}

#[test]
fn refuses_incomplete_inputs_without_a_packet() {
    for faulty in [
        "runner",
        "control",
        "witness",
        "tree",
        "image",
        "truncated",
        "drift",
        "malformed",
        "early",
        "multiple",
    ] {
        let f = Fixture::new();
        let runner = Runner::new(Some(faulty));
        assert!(confirm(&f.request(&runner)).is_err(), "{faulty}");
    }
    let f = Fixture::new();
    let runner = Runner::new(None);
    let mut req = f.request(&runner);
    req.triage.category = Category::Model;
    assert!(confirm(&req).is_err());
    assert_eq!(runner.calls.load(Ordering::SeqCst), 0);
    req.triage.category = Category::Code;
    req.max_runs = 2;
    assert!(confirm(&req).is_err());
}

#[test]
fn refuses_an_unrelated_claim_check_pair() {
    let mut f = Fixture::new();
    f.claim = RecordId::new("claim-size-bounded").unwrap();
    let runner = Runner::new(None);
    assert!(confirm(&f.request(&runner)).is_err());
    assert_eq!(runner.calls.load(Ordering::SeqCst), 0);
}
