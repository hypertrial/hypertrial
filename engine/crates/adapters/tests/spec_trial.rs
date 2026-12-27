use hypertrial_adapters::spec_trial::{Alternative, Request, Verdict, run_trial};
use hypertrial_contracts::{
    Basis, Call, CallStep, Check, Claim, ClaimStatus, Common, Derives, Digest, Discharges,
    Expectation, Integer, Method, Network, Obligation, Provenance, Record, RecordId, Revision,
    Scalar, Statement, Step, Symbol, Text, Trace, Value,
};
use hypertrial_runner::{
    DockerRunner, FakeRunner, ImageRef, RunError, RunRequest, RunResult, Runner, Unavailable,
};
use std::fs::File;
use std::io::Read;

const REV: &str = "0123456789012345678901234567890123456789";
const SUBJECT: &str = "spec_trial.Queue.enqueue";
fn common(id: &str) -> Common {
    Common {
        id: RecordId::new(id).unwrap(),
        revision: Revision::new(REV).unwrap(),
        provenance: Provenance::Engine,
    }
}
fn statement() -> Statement {
    Statement {
        subject: Symbol::new(SUBJECT).unwrap(),
        condition: Text::new("the queue is empty").unwrap(),
        guarantee: Text::new("enqueue returns true").unwrap(),
    }
}
fn call(name: &str, args: Vec<Value>, expect: Expectation) -> Step {
    Step::Call(CallStep {
        call: Call {
            operation: Symbol::new(name).unwrap(),
            args,
        },
        save: None,
        expect,
        observations: vec![],
    })
}
fn int(n: i64) -> Value {
    Value::Scalar(Scalar::Int(Integer::new(n).unwrap()))
}
fn trace(second: bool, expected: bool) -> Trace {
    let mut steps = vec![
        call(
            "Queue.__init__",
            vec![int(1)],
            Expectation::Returns(Value::Scalar(Scalar::Null)),
        ),
        call(
            "Queue.enqueue",
            vec![int(0)],
            Expectation::Returns(Value::Scalar(Scalar::Bool(expected))),
        ),
    ];
    if second {
        steps.push(call(
            "Queue.enqueue",
            vec![int(1)],
            Expectation::Returns(Value::Scalar(Scalar::Bool(false))),
        ));
    }
    Trace::new(steps).unwrap()
}
fn network(second: bool, with_check: bool) -> Network {
    let claim = Claim::new(
        common("claim-a"),
        Symbol::new(SUBJECT).unwrap(),
        Basis::Stated,
        ClaimStatus::Corroborated,
        statement(),
    )
    .unwrap();
    let obligation = Obligation::new(common("obligation-a"), statement());
    let control = Trace::new(vec![
        call(
            "Queue.__init__",
            vec![int(1)],
            Expectation::Returns(Value::Scalar(Scalar::Null)),
        ),
        call(
            "Queue.enqueue",
            vec![int(0)],
            Expectation::Returns(Value::Scalar(Scalar::Null)),
        ),
    ])
    .unwrap();
    let check = Check {
        common: common("check-a"),
        method: Method::Trace,
        body: trace(second, true),
        failing_control: control,
        witness: trace(false, true),
    };
    let mut records = vec![
        Record::Claim(claim.clone()),
        Record::Obligation(obligation.clone()),
        Record::Derives(Derives {
            common: common("derives-a"),
            from: (&claim).into(),
            to: (&obligation).into(),
        }),
    ];
    if with_check {
        records.push(Record::Discharges(Discharges {
            common: common("discharges-a"),
            from: (&check).into(),
            to: (&obligation).into(),
        }));
        records.push(Record::Check(check));
    }
    Network::new(records).unwrap()
}
fn nonce() -> String {
    let mut b = [0; 16];
    File::open("/dev/urandom")
        .unwrap()
        .read_exact(&mut b)
        .unwrap();
    b.iter().map(|v| format!("{v:02x}")).collect()
}
struct PinnedFake(FakeRunner);
impl Runner for PinnedFake {
    fn configuration_digest(&self) -> Option<Digest> {
        Some(Digest::of_bytes(b"runner"))
    }
    fn availability(&self) -> Result<(), Unavailable> {
        self.0.availability()
    }
    fn image_present(&self, image: &ImageRef) -> Result<bool, RunError> {
        self.0.image_present(image)
    }
    fn run(&self, request: &RunRequest) -> Result<RunResult, RunError> {
        self.0.run(request)
    }
}
#[test]
fn refuses_missing_obligations_wrong_subject_and_inadequate_budget_before_running() {
    let runner = PinnedFake(FakeRunner::new());
    let dir = tempfile::tempdir().unwrap();
    let claim = RecordId::new("claim-a").unwrap();
    let image = format!("sha256:{}", "a".repeat(64));
    let missing = network(false, false);
    let mut req = Request {
        network: &missing,
        claim: &claim,
        image: &image,
        work: dir.path(),
        alternative: Alternative::ExtraItem,
        max_runs: 6,
    };
    assert!(
        run_trial(&runner, &req, &mut nonce)
            .unwrap_err()
            .contains("obligation has no checks")
    );
    let net = network(false, true);
    req.network = &net;
    req.max_runs = 5;
    assert!(
        run_trial(&runner, &req, &mut nonce)
            .unwrap_err()
            .contains("budget")
    );
    req.max_runs = 49;
    assert!(
        run_trial(&runner, &req, &mut nonce)
            .unwrap_err()
            .contains("budget")
    );
    req.image = "python:latest";
    assert!(
        run_trial(&runner, &req, &mut nonce)
            .unwrap_err()
            .contains("image")
    );
    req.image = &image;
    let missing_claim = RecordId::new("claim-missing").unwrap();
    req.claim = &missing_claim;
    assert!(
        run_trial(&runner, &req, &mut nonce)
            .unwrap_err()
            .contains("claim")
    );
    let mut records: Vec<_> = net.records().cloned().collect();
    for record in &mut records {
        if let Record::Check(check) = record {
            check.body = Trace::new(vec![
                call(
                    "Queue.__init__",
                    vec![int(1)],
                    Expectation::Returns(Value::Scalar(Scalar::Null)),
                ),
                call(
                    "Queue.enqueue",
                    vec![int(2)],
                    Expectation::Returns(Value::Scalar(Scalar::Bool(true))),
                ),
            ])
            .unwrap();
        }
    }
    let outside_domain = Network::new(records).unwrap();
    req.claim = &claim;
    req.max_runs = 6;
    req.network = &outside_domain;
    assert!(
        run_trial(&runner, &req, &mut nonce)
            .unwrap_err()
            .contains("domain")
    );
    assert!(runner.0.requests().is_empty());
    let proposed = Claim::new(
        common("claim-a"),
        Symbol::new(SUBJECT).unwrap(),
        Basis::Inferred,
        ClaimStatus::Corroborated,
        statement(),
    )
    .unwrap();
    let mut records: Vec<_> = net.records().cloned().collect();
    for record in &mut records {
        if matches!(record, Record::Claim(_)) {
            *record = Record::Claim(proposed.clone());
        }
    }
    let inferred = Network::new(records).unwrap();
    req.network = &inferred;
    assert!(
        run_trial(&runner, &req, &mut nonce)
            .unwrap_err()
            .contains("stated")
    );
    let mut records: Vec<_> = net.records().cloned().collect();
    let mut collision = records
        .iter()
        .find_map(|r| match r {
            Record::Check(c) => Some(c.clone()),
            _ => None,
        })
        .unwrap();
    collision.common.id = RecordId::new("result-spec-base-0").unwrap();
    records.push(Record::Check(collision));
    let colliding_network = Network::new(records).unwrap();
    req.network = &colliding_network;
    assert!(
        run_trial(&runner, &req, &mut nonce)
            .unwrap_err()
            .contains("collision")
    );
    assert!(runner.0.requests().is_empty());
    req.network = &net;
    assert!(
        run_trial(&runner, &req, &mut nonce).is_err(),
        "runner failure cannot produce a survivor"
    );
}
#[test]
#[ignore = "requires the pinned local Python image and isolated Hypertrial runner"]
fn capacity_one_models_are_tested_against_unchanged_obligations() {
    let image = std::env::var("HYPERTRIAL_ADAPTERS_TEST_IMAGE").unwrap();
    let runner = DockerRunner::new();
    let dir = tempfile::tempdir().unwrap();
    let claim = RecordId::new("claim-a").unwrap();
    for (second, alternative, expected) in [
        (false, Alternative::ExtraItem, Verdict::Survives),
        (true, Alternative::ExtraItem, Verdict::Rejected),
    ] {
        let net = network(second, true);
        let before = net.clone();
        let req = Request {
            network: &net,
            claim: &claim,
            image: &image,
            work: dir.path(),
            alternative,
            max_runs: 6,
        };
        let trial = run_trial(&runner, &req, &mut nonce).unwrap();
        assert_eq!(trial.verdict, expected);
        assert_eq!(trial.check_ids, vec![RecordId::new("check-a").unwrap()]);
        assert_ne!(
            trial.baseline[0].result.common.id,
            trial.altered[0].result.common.id
        );
        assert_ne!(trial.baseline[0].result.common.id, trial.check_ids[0]);
        assert_ne!(trial.baseline_model, trial.alternative_model);
        assert_eq!(net, before);
    }
    // The original witness no longer passes on this alternative. It must be incomplete.
    let net = network(false, true);
    let req = Request {
        network: &net,
        claim: &claim,
        image: &image,
        work: dir.path(),
        alternative: Alternative::FalseSuccess,
        max_runs: 6,
    };
    assert!(run_trial(&runner, &req, &mut nonce).is_err());
}
