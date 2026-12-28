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
fn removes_unrelated_setup_but_retains_subject_preconditions() {
    let mut fixture = Fixture::new();
    let mut rows: Vec<_> = fixture
        .network
        .records()
        .map(|r| serde_json::to_value(r).unwrap())
        .collect();
    let check = rows
        .iter_mut()
        .find(|r| r["id"] == "check-full-enqueue")
        .unwrap();
    let steps = check["body"]["steps"].as_array_mut().unwrap();
    let unrelated = json!({"call":{"operation":"WaitingQueue.size","args":[]},"expect":{"returns":null},"observations":[]});
    steps.insert(1, unrelated.clone());
    fixture.network = Network::new(
        rows.iter()
            .map(|r| Record::from_value(r).unwrap())
            .collect(),
    )
    .unwrap();
    let runner = Runner::new(None);
    let packet = confirm(&fixture.request(&runner)).unwrap();
    let data: Value = serde_json::from_slice(packet.bytes()).unwrap();
    let reduced = data["minimized_check"]["body"]["steps"].as_array().unwrap();
    assert_eq!(reduced.len(), 3);
    assert!(!reduced.contains(&unrelated));
    assert_eq!(reduced[0]["call"]["operation"], "WaitingQueue.__init__");
    assert_eq!(reduced[1]["call"]["args"], json!(["a"]));
    assert_eq!(reduced[2]["call"]["args"], json!(["b"]));
    assert_ne!(data["original_result"]["id"], data["fresh_result"]["id"]);
    assert_eq!(
        data["runs"].as_u64().unwrap(),
        runner.calls.load(Ordering::SeqCst) as u64
    );
    let mut limited = fixture.request(&runner);
    limited.max_runs = 2;
    assert!(confirm(&limited).is_err());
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

#[test]
fn stored_mismatch_must_match_the_fresh_run() {
    use hypertrial_orchestration::confirmation::confirm_matching;
    let mut f = Fixture::new();
    let runner = Runner::new(None);
    let Record::Check(check) = f.network.get(&f.check).unwrap() else {
        panic!()
    };
    let Record::Claim(claim) = f.network.get(&f.claim).unwrap() else {
        panic!()
    };
    let input = CheckInputs {
        result_id: RecordId::new("stored-result").unwrap(),
        revision: check.common.revision.clone(),
        nonce: "stored".into(),
        subjects: vec![claim.subject().clone()],
        purpose: hypertrial_contracts::Purpose::Changed,
    };
    let mut stored = runner.run_check(&f.snapshot, check, &input).unwrap();
    let mut log: Value = serde_json::from_slice(&stored.log).unwrap();
    log["purpose"] = json!("changed");
    for (i, trace) in [&check.body, &check.failing_control, &check.witness]
        .into_iter()
        .enumerate()
    {
        let document = json!({"format":"hypertrial-trace/2","package":"waiting_queue","purpose":"changed","steps":trace.steps()});
        log["runs"][i]["trace_sha256"] =
            json!(Digest::of_bytes(&serde_json::to_vec(&document).unwrap()));
    }
    let install = |f: &mut Fixture, stored: &mut CheckOutcome, log: &Value| {
        stored.log = serde_json_canonicalizer::to_vec(log).unwrap();
        stored.result.log_digest = Digest::of_bytes(&stored.log);
        let mut records: Vec<_> = f
            .network
            .records()
            .filter(|r| r.id() != &stored.result.common.id && r.id().as_str() != "stored-evidence")
            .cloned()
            .collect();
        records.push(Record::Result(stored.result.clone()));
        records.push(Record::from_value(&json!({"type":"evidences","id":"stored-evidence","revision":stored.result.common.revision,"provenance":"engine","from":stored.result.common.id,"to":f.check})).unwrap());
        f.network = Network::new(records).unwrap();
    };
    install(&mut f, &mut stored, &log);
    let packet = confirm_matching(&f.request(&Runner::new(None)), &stored).unwrap();
    let mut data: Value = serde_json::from_slice(packet.bytes()).unwrap();
    let member = |value: &Value, kind: &str| {
        let mut tagged = value.clone();
        tagged["type"] = json!(kind);
        Record::from_value(&tagged).unwrap()
    };
    let Record::Check(original_check) = member(&data["original_check"], "check") else {
        panic!()
    };
    let Record::Check(reduced_check) = member(&data["minimized_check"], "check") else {
        panic!()
    };
    let Record::Result(original_result) = member(&data["original_result"], "result") else {
        panic!()
    };
    let Record::Result(fresh_result) = member(&data["fresh_result"], "result") else {
        panic!()
    };
    let Record::Claim(claim) = f.network.get(&f.claim).unwrap() else {
        panic!()
    };
    let verify = |packet: &Value| {
        hypertrial_orchestration::confirmation::verify_archived_mismatch(
            packet,
            claim.subject(),
            &original_check,
            &reduced_check,
            &original_result,
            &fresh_result,
        )
    };
    assert!(verify(&data).is_ok());
    data["fingerprint"]["call"]["value"] = json!("changed");
    assert!(verify(&data).is_err());

    log["runs"][0]["report"]["steps"][2]["call"]["value"] = json!("different");
    install(&mut f, &mut stored, &log);
    assert!(confirm_matching(&f.request(&Runner::new(None)), &stored).is_err());

    log["runs"][0]["report"]["steps"][2]["call"]["value"] = json!("wrong");
    log["runs"][0]["report"]["steps"][2]["status"] = json!("matched");
    log["runs"][0]["report"]["steps"][2]["last_mismatch"] = Value::Null;
    log["runs"][0]["report"]["steps"][1]["status"] = json!("mismatched");
    log["runs"][0]["report"]["steps"][1]["last_mismatch"] = json!(1);
    install(&mut f, &mut stored, &log);
    assert!(confirm_matching(&f.request(&Runner::new(None)), &stored).is_err());

    stored.log.push(b' ');
    assert!(confirm_matching(&f.request(&Runner::new(None)), &stored).is_err());

    install(&mut f, &mut stored, &log);
    let records: Vec<_> = f
        .network
        .records()
        .filter(|r| r.id().as_str() != "stored-evidence")
        .cloned()
        .collect();
    f.network = Network::new(records).unwrap();
    let runner = Runner::new(None);
    assert!(confirm_matching(&f.request(&runner), &stored).is_err());
    assert_eq!(runner.calls.load(Ordering::SeqCst), 0);
}

fn reviewed(
    reviewer: &str,
    evidence: Digest,
    view: Digest,
    verdict: hypertrial_orchestration::confirmation::reviews::Verdict,
    impact: hypertrial_orchestration::confirmation::reviews::Impact,
) -> hypertrial_orchestration::confirmation::reviews::Review {
    hypertrial_orchestration::confirmation::reviews::Review::new(
        reviewer,
        evidence,
        view,
        verdict,
        impact,
        "Checked the execution",
        "Reject the new item",
    )
    .unwrap()
}

#[test]
fn two_bound_reviews_in_sequence_prepare_an_owner_review() {
    use hypertrial_orchestration::confirmation::reviews::{BlindStage, Impact, Verdict};
    let fixture = Fixture::new();
    let packet = confirm(&fixture.request(&Runner::new(None))).unwrap();
    let first = BlindStage::new(&packet).unwrap();
    let blind: Value = serde_json::from_slice(first.view()).unwrap();
    assert_eq!(first.view_digest(), Digest::of_bytes(first.view()));
    assert_eq!(blind["evidence"], packet.digest().to_string());
    for excluded in [
        "triage",
        "original_check",
        "original_log",
        "stored_result",
        "reviews",
    ] {
        assert!(blind.get(excluded).is_none(), "{excluded}");
    }
    assert_eq!(blind["fresh_result"]["outcome"], "failed");
    for secret in [
        "claude-haiku-5-5",
        "claim-v1",
        "check-v1",
        "call-claim-full",
        "call-check-full",
        "0.012345",
        "0.004000",
        "provenance",
        "observed",
    ] {
        assert!(!blind.to_string().contains(secret), "leaked {secret}");
    }
    assert!(blind["claim"].get("status").is_none());
    assert!(blind["minimized_check"].get("provenance").is_none());
    let review = reviewed(
        "Alice",
        first.evidence_digest(),
        first.view_digest(),
        Verdict::CodeViolation,
        Impact::High,
    );
    assert!(first.record(review.clone(), false).is_err());
    let second = first.record(review, true).unwrap();
    let second_view: Value = serde_json::from_slice(second.view()).unwrap();
    assert_eq!(second_view["first_review"]["reviewer"], "alice");
    let same = reviewed(
        "ALICE",
        second.evidence_digest(),
        second.view_digest(),
        Verdict::CodeViolation,
        Impact::High,
    );
    assert!(second.record(same).is_err());
    let wrong_pin = reviewed(
        "bob",
        Digest::of_bytes(b"different"),
        second.view_digest(),
        Verdict::CodeViolation,
        Impact::High,
    );
    assert!(second.record(wrong_pin).is_err());
    let stale_view = reviewed(
        "bob",
        second.evidence_digest(),
        first.view_digest(),
        Verdict::CodeViolation,
        Impact::High,
    );
    assert!(second.record(stale_view).is_err());
    let review = reviewed(
        "bob",
        second.evidence_digest(),
        second.view_digest(),
        Verdict::CodeViolation,
        Impact::High,
    );
    let outcome = second.record(review).unwrap();
    assert!(outcome.eligible_for_owner_review());
    assert_eq!(outcome.priority(), Some(2));
    let bytes = outcome.bytes().unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(serde_json_canonicalizer::to_vec(&value).unwrap(), bytes);
    assert_eq!(value["first_blind_attested_by_caller"], true);
    assert_eq!(value["permitted_to_publish"], false);
    assert_eq!(value["permitted_to_block"], false);
}

#[test]
fn disagreement_unresolved_and_incorrect_pins_never_become_ready() {
    use hypertrial_orchestration::confirmation::reviews::{BlindStage, Impact, Review, Verdict};
    let fixture = Fixture::new();
    let packet = confirm(&fixture.request(&Runner::new(None))).unwrap();
    let stage = BlindStage::new(&packet).unwrap();
    let wrong = reviewed(
        "alice",
        Digest::of_bytes(b"other"),
        stage.view_digest(),
        Verdict::CodeViolation,
        Impact::Low,
    );
    assert!(stage.record(wrong, true).is_err());
    let incomplete = Review::new(
        "alice",
        stage.evidence_digest(),
        stage.view_digest(),
        Verdict::CodeViolation,
        Impact::Low,
        "reason",
        " ",
    )
    .unwrap();
    let second = stage.record(incomplete, true).unwrap();
    let decision = second
        .record(reviewed(
            "bob",
            second.evidence_digest(),
            second.view_digest(),
            Verdict::CodeViolation,
            Impact::Low,
        ))
        .unwrap();
    assert!(!decision.eligible_for_owner_review());
    assert_eq!(decision.hold(), Some("both reviews must suggest a fix"));
    assert!(
        Review::new(
            "alice\n",
            stage.evidence_digest(),
            stage.view_digest(),
            Verdict::CodeViolation,
            Impact::Low,
            "reason",
            "fix"
        )
        .is_err()
    );
    for (first_verdict, second_verdict, first_impact, second_impact) in [
        (
            Verdict::Unresolved,
            Verdict::CodeViolation,
            Impact::Low,
            Impact::Low,
        ),
        (
            Verdict::CodeViolation,
            Verdict::ModelOrRequirement,
            Impact::Low,
            Impact::Low,
        ),
        (
            Verdict::CodeViolation,
            Verdict::HarnessOrMapping,
            Impact::Low,
            Impact::Low,
        ),
        (
            Verdict::CodeViolation,
            Verdict::CodeViolation,
            Impact::Low,
            Impact::High,
        ),
    ] {
        let first = reviewed(
            "alice",
            stage.evidence_digest(),
            stage.view_digest(),
            first_verdict,
            first_impact,
        );
        let second = stage.record(first, true).unwrap();
        let verdict = reviewed(
            "bob",
            second.evidence_digest(),
            second.view_digest(),
            second_verdict,
            second_impact,
        );
        let outcome = second.record(verdict).unwrap();
        assert!(!outcome.eligible_for_owner_review());
        assert!(outcome.hold().is_some());
        assert_eq!(outcome.priority(), None);
    }
}
