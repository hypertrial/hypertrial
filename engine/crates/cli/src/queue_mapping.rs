//! A controlled, bounded cross-language trial of the fixed Lean transition.
//! This is an explicit execution command. It creates disposable synthetic
//! fixtures and runs target code only through the configured isolated runner.
use hypertrial_adapters::{
    checker::{Checker, QueueProof},
    existing_tests::{ExistingTestsRequest, TestOutcome, run_existing_tests},
    go_execution::GoCheckRequest,
    go_trace::{GoAllowlist, GoCall, GoExpectation, GoReturn, GoStep, GoTrace, GoType, GoValue},
    lean, snapshot_digest,
};
use hypertrial_contracts::{Digest, RunOutcome};
use hypertrial_runner::{DockerRunner, ImageRef, Runner};
use serde_json::{Value, json};
use std::{collections::BTreeMap, ffi::OsString, fs, process::ExitCode};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const FORMAT: &str = "hypertrial-queue-mapping/1";
const GO: &[u8] = include_bytes!("../../adapters/go/fixture/queue.go");
const GO_MOD: &[u8] = include_bytes!("../../adapters/go/fixture/go.mod");
const MODEL: &[u8] = include_bytes!("../../adapters/src/lean/Queue.lean");
const PYTHON: &str = r#"class Full(Exception):
    pass

class Queue:
    def __init__(self, capacity):
        self.capacity = capacity
        self.items = []
    def put(self, item):
        if len(self.items) >= self.capacity:
            raise Full()
        self.items.append(item)
"#;
const PYTEST: &str = r#"import unittest
from queue_fixture import Queue, Full

class QueueTrace(unittest.TestCase):
    def test_body(self):
        q = Queue(2)
        q.put(7)
        self.assertEqual(q.items, [7])
        q.put(9)
        self.assertEqual(q.items, [7, 9])
        with self.assertRaises(Full):
            q.put(11)
        self.assertEqual(q.items, [7, 9])
    def test_control(self):
        q = Queue(2)
        q.put(7)
        q.put(9)
        with self.assertRaises(Full):
            q.put(11)
        self.assertEqual(q.items, [7, 9, 11])
    def test_witness(self):
        q = Queue(2)
        q.put(7)
        self.assertEqual(q.items, [7])
"#;
const IDS: [&str; 3] = [
    "test_queue.QueueTrace.test_body",
    "test_queue.QueueTrace.test_control",
    "test_queue.QueueTrace.test_witness",
];
const CAPACITY: u32 = 2;
const SIZES: [u32; 3] = [1, 2, 2];

fn number(n: i32) -> GoValue {
    GoValue::Int {
        ty: "int".into(),
        value: n.to_string(),
    }
}
fn items(values: &[i32]) -> GoValue {
    GoValue::Slice {
        element: GoType::Scalar("int".into()),
        items: values.iter().copied().map(number).collect(),
    }
}
fn state(values: &[i32]) -> GoStep {
    GoStep::Assert {
        actual: GoValue::Field {
            name: "q".into(),
            field: "items".into(),
        },
        expected: items(values),
    }
}
fn call(n: i32, expect: GoExpectation) -> GoStep {
    GoStep::Call {
        call: GoCall::Method {
            receiver: "q".into(),
            receiver_type: "queue".into(),
            pointer: false,
            method: "put".into(),
        },
        args: vec![number(n)],
        returns: vec![GoReturn { save: None, expect }],
    }
}
fn traces() -> (GoTrace, GoTrace, GoTrace) {
    let initial = GoStep::Bind {
        name: "q".into(),
        value: GoValue::Struct {
            ty: "queue".into(),
            fields: BTreeMap::from([("limit".into(), number(2))]),
        },
    };
    let base = vec![
        initial,
        call(7, GoExpectation::ErrorNil),
        state(&[7]),
        call(9, GoExpectation::ErrorNil),
        state(&[7, 9]),
    ];
    let mut body = base.clone();
    body.extend([
        call(
            11,
            GoExpectation::ErrorIs {
                sentinel: "errFull".into(),
            },
        ),
        state(&[7, 9]),
    ]);
    let mut control = base;
    control.push(call(11, GoExpectation::ErrorNil));
    let witness = body[..3].to_vec();
    let trace = |steps| GoTrace {
        package: "queue".into(),
        steps,
    };
    (trace(body), trace(witness), trace(control))
}

fn check(args: &[OsString], runner: &dyn Runner) -> Result<Value> {
    let [_, py_flag, py, go_flag, go, lean_flag, lean_image] = args else {
        return Err(
            "expected queue-mapping --python IMAGE_ID --go IMAGE_ID --lean IMAGE_ID".into(),
        );
    };
    if py_flag != "--python" || go_flag != "--go" || lean_flag != "--lean" {
        return Err("invalid mapping arguments".into());
    }
    let image = |s: &OsString| -> Result<String> {
        let name = s.to_str().ok_or("invalid image")?;
        if !matches!(ImageRef::parse(name)?, ImageRef::Id(_)) {
            return Err("local image ID required".into());
        }
        Ok(name.into())
    };
    let py = image(py)?;
    let go = image(go)?;
    let lean_image = image(lean_image)?;
    let runner_digest = runner.configuration_digest().ok_or("unidentified runner")?;
    let tmp = tempfile::tempdir()?;
    let python = tmp.path().join("python");
    let golang = tmp.path().join("go");
    fs::create_dir(&python)?;
    fs::create_dir(&golang)?;
    fs::write(python.join("queue_fixture.py"), PYTHON)?;
    fs::write(python.join("test_queue.py"), PYTEST)?;
    fs::write(golang.join("queue.go"), GO)?;
    fs::write(golang.join("go.mod"), GO_MOD)?;
    let python_snapshot = snapshot_digest(&python)?;
    let ids: Vec<_> = IDS.iter().map(|s| (*s).to_owned()).collect();
    let py_result = run_existing_tests(
        &ExistingTestsRequest {
            snapshot: &python,
            snapshot_digest: python_snapshot,
            image_id: &py,
            runner_digest,
            test_ids: &ids,
        },
        runner,
    )?;
    if py_result
        .tests
        .iter()
        .map(|t| t.outcome)
        .collect::<Vec<_>>()
        != [
            TestOutcome::Passed,
            TestOutcome::Failed,
            TestOutcome::Passed,
        ]
    {
        return Err("Python trace or its control was not observed as expected".into());
    }
    if snapshot_digest(&python)? != python_snapshot {
        return Err("Python source changed".into());
    }
    let go_snapshot = snapshot_digest(&golang)?;
    let (body, witness, control) = traces();
    let allowed = GoAllowlist {
        operations: ["queue.put".into()].into_iter().collect(),
        sentinels: ["errFull".into()].into_iter().collect(),
    };
    let go_request = GoCheckRequest {
        snapshot: &golang,
        snapshot_digest: go_snapshot,
        directory: "",
        allowlist: &allowed,
        subject: "queue.put",
        body: &body,
        witness: &witness,
        control: &control,
        control_step: 5,
        control_mismatch: "expected nil error",
        image_id: &go,
        toolchain: "go1.27.4",
        runner_digest,
    };
    let go_observation = (&go_request).execute(runner)?;
    if go_observation.evidence().body_outcome != RunOutcome::Passed
        || snapshot_digest(&golang)? != go_snapshot
    {
        return Err("Go trace or its source is incomplete".into());
    }
    let challenge = Digest::of_bytes(lean::challenge().as_bytes());
    let model = QueueProof {
        image: &lean_image,
        challenge,
        script: lean::CAPACITY_PROOF,
        capacity: CAPACITY,
        sizes: &SIZES,
    }
    .execute(runner)?;
    Ok(
        json!({"format":FORMAT,"status":"observed","scope":"fixed synthetic cooperative fixtures", "capacity":CAPACITY,"sizes":SIZES,
        "python":{"snapshot":python_snapshot,"fixture_sha256":Digest::of_bytes(PYTHON.as_bytes()),"test_sha256":Digest::of_bytes(PYTEST.as_bytes()),"evidence":py_result},
        "go":{"snapshot":go_snapshot,"fixture_sha256":Digest::of_bytes(GO),"module_sha256":Digest::of_bytes(GO_MOD),"body":body,"witness":witness,"control":control,"receipt":go_observation.receipt(),"evidence":go_observation.evidence()},
        "lean":{"model_sha256":Digest::of_bytes(MODEL),"challenge_sha256":challenge,"receipt":model.receipt(),"evidence":model.evidence()},
        "limits":"The fixed assertions map queue contents to sizes for these traces. The targets share their harness processes. Model, mappings and harness require owner acceptance. No arbitrary project or universal correspondence is established.",
        "owner_accepted":false,"implementation_verified":false,"permitted_to_block":false,"permitted_to_publish":false,"model_calls":0}),
    )
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    match check(args, &DockerRunner::new()) {
        Ok(value) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!(
                "{}",
                json!({"format":FORMAT,"status":"incomplete","error":error.to_string(),"owner_accepted":false,"implementation_verified":false,"permitted_to_block":false,"permitted_to_publish":false,"model_calls":0})
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_go_traces_exercise_the_same_three_sizes_with_a_failing_control() {
        let (body, witness, control) = traces();
        assert_eq!(body.steps.len(), 7);
        assert_eq!(body.steps[2], state(&[7]));
        assert_eq!(body.steps[4], state(&[7, 9]));
        assert_eq!(body.steps[6], state(&[7, 9]));
        assert_eq!(witness.steps, body.steps[..3]);
        assert_eq!(control.steps[..5], body.steps[..5]);
        assert_eq!(control.steps[5], call(11, GoExpectation::ErrorNil));
        assert_eq!(SIZES, [1, 2, 2]);
    }
    struct TrapRunner;
    impl Runner for TrapRunner {
        fn configuration_digest(&self) -> Option<Digest> {
            panic!("unexpected runner access")
        }
        fn availability(&self) -> std::result::Result<(), hypertrial_runner::Unavailable> {
            panic!("unexpected runner access")
        }
        fn image_present(
            &self,
            _: &ImageRef,
        ) -> std::result::Result<bool, hypertrial_runner::RunError> {
            panic!("unexpected runner access")
        }
        fn run(
            &self,
            _: &hypertrial_runner::RunRequest,
        ) -> std::result::Result<hypertrial_runner::RunResult, hypertrial_runner::RunError>
        {
            panic!("unexpected runner access")
        }
    }
    #[test]
    fn invalid_images_and_flags_cannot_reach_the_runner() {
        let runner = TrapRunner;
        let args: Vec<OsString> = [
            "queue-mapping",
            "--python",
            "latest",
            "--go",
            "x",
            "--lean",
            "x",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        assert!(check(&args, &runner).is_err());
        assert!(check(&args[..6], &runner).is_err());
    }
}
