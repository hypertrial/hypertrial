//! The commands end to end, through the library's `execute_with`, with fake ports: a scripted model, and a check runner that
//! runs the fixture's guard instead of a container. The fixture is a target committed to a temporary Git repository.
//! Nothing here reaches the Keychain, Docker or the network. The live `ant` tests send their calls through the `test-seam`
//! feature to a loopback stub on 127.0.0.1 only, or to a port with no listener. No test here reaches api.anthropic.com or
//! runs the real `ant`.
//!
//! The usage and exit-code cases at the end run the real binary, which takes the production ports. They never reach the
//! runner or the model, because they are refused while the arguments are checked.

mod review_cases;

use hypertrial_cli::args::{Credentials, ModelMode};
use hypertrial_cli::{
    Environment, Failure, Finish, LiveCredential, ModelSetup, Production, execute_with,
    live_port_for_tests, live_preflight_for_tests,
};
use hypertrial_contracts::{
    Artifact, Check, CheckResult, Common, Correspondence, Cost, Coverage, CoverageDegree, Digest,
    Method, Provenance, RecordId, RunOutcome, Text,
};
use hypertrial_model::fake::FakeStore;
use hypertrial_model::{
    AntProfile, ClaudeProvider, Credential, OpenAiProvider, SecretSource, take_synced_directories,
};
use hypertrial_orchestration::fake::FakeModel;
use hypertrial_orchestration::ports::{
    CheckInputs, CheckOutcome, CheckRunError, CheckRunner, ModelCallError, ModelCalls,
    ModelIdentity, ModelProvider, ModelReply, RunEnvironment, Stub, StubOutcome,
};
use hypertrial_orchestration::store::Store;
use hypertrial_repository::Snapshot;
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tempfile::TempDir;

/// The tests of this file run one at a time. A store's lock is an open file, and a child process (such as the `git` a
/// sandbox runs) that another test starts can hold that file from its fork until its exec. A store opened just after that
/// reads as `Locked`. Serial tests never hold a store while another test starts a child.
static SERIAL: Mutex<()> = Mutex::new(());

const TARGET: &str = "waiting-queue";
const PACKAGE: &str = "waiting_queue";
const IMAGE: &str =
    "hypertrial-test-image@sha256:0000000000000000000000000000000000000000000000000000000000000000";
const MODEL: &str = "claude-haiku-5-5";
const COMMIT_DATE: &str = "2026-12-19T00:00:00Z";
const GUARD: &str = "if len(self._items) >= self.capacity:";
const DEFECT: &str = "if len(self._items) > self.capacity:";
const GUARDED_FILE: &str = "waiting_queue/__init__.py";
/// The guard that a constructor which refuses a capacity of two adds to the fixture's source, and the arguments of the
/// check whose constructor call it breaks.
const CONSTRUCTOR_RAISE: &str = "if capacity == 2:";
const CONSTRUCTOR_ARGS: &str = "\"args\":[2]";
/// The oldest item leaves first. `DEQUEUE_DEFECT` removes the newest instead: a defect no built check of the fixture reads.
const DEQUEUE_ORDER: &str = "return self._items.pop(0)";
const DEQUEUE_DEFECT: &str = "return self._items.pop()";

/// The fixture target, as the build loop's fixture has it.
const FIXTURE: [(&str, &[u8]); 3] = [
    ("README.md", include_bytes!("fixtures/target/README.md")),
    (
        "waiting_queue/__init__.py",
        include_bytes!("fixtures/target/waiting_queue/__init__.py"),
    ),
    (
        "tests/test_queue.py",
        include_bytes!("fixtures/target/tests/test_queue.py"),
    ),
];

// ---------------------------------------------------------------------------------------------------------------------
// The fake ports.
// ---------------------------------------------------------------------------------------------------------------------

/// One scripted model step, in the order its stage makes calls.
#[derive(Clone)]
enum Scripted {
    /// A reply that costs `cost_micro`.
    Reply {
        stage: &'static str,
        reply: Value,
        cost_micro: u64,
    },
    /// A call the budget stops before it is sent.
    BudgetStop { stage: &'static str },
    /// A call whose answer reaches the output limit.
    Truncated { stage: &'static str },
}

/// The mode and the `ant` profile of one model port a command asked for.
type PortSetup = (ModelMode, Option<String>);

/// The fake environment of a test.
#[derive(Clone, Default)]
struct Fakes {
    /// The reason the runner is unavailable at the gate, when it is.
    gate: Option<String>,
    enforce_test_policy: bool,
    /// The model steps.
    script: Vec<Scripted>,
    /// Whether every check fails to run.
    fail_checks: bool,
    /// Whether every check reports a result that does not count: its failing control passes.
    non_counting: bool,
    /// The check call (counted from 1) at which the runner becomes unavailable, and stays so.
    outage_at: Option<usize>,
    /// Whether the check is weak: the empty implementation of enqueue survives it. Otherwise every stub is killed.
    weak_check: bool,
    /// The stub call (counted from 1) at which the runner becomes unavailable during the search, and stays so.
    stub_outage_at: Option<usize>,
    /// Where the `ant` sign-in is found at preflight. Only a live build with `--credentials ant` looks.
    ant: Ant,
    /// The loopback stub a live `ant` call is sent to. `None` is a port nothing listens on, which no test reaches, since
    /// the calls that use it are refused before a request is made.
    stub_url: Option<String>,
    /// The secret store a live keychain build reads its key from at preflight. `None` is a store that holds a fake key,
    /// which no test inspects. A test that needs the reads or a missing key names its own store.
    secrets: Option<Arc<FakeStore>>,
    /// Whether the target's store existed when the keychain key was read, so a test can see that the read came first.
    store_existed_at_read: Arc<Mutex<Option<bool>>>,
    /// The scratch directory each command handed to `checks`, so a test can see the paths the check runner is given.
    scratches: Arc<Mutex<Vec<PathBuf>>>,
    /// Whether a replay command gets the production replay port, which refuses every call, rather than the scripted model.
    replay_refuses: bool,
    /// The mode and the `ant` profile of each model port the commands asked for, in order, so a test sees what reached it.
    setups: Arc<Mutex<Vec<PortSetup>>>,
    /// Whether the check runner writes the harness's log of each body (O92), not a placeholder. A constructor that raises
    /// `ValueError` in the source fails the check, and its log shows the break (O108).
    harness_logs: bool,
}

/// A fake API key of the shape the model crate accepts. No test reads a real key.
const FAKE_KEY: &str = "sk-ant-api03-0123456789abcdefghij";
/// The OpenAI model the OpenAI tests name. It is the only OpenAI model in the built-in price table.
const OPENAI_MODEL: &str = "gpt-6.1-terra";
/// A fake OpenAI key. It has the shape the model crate accepts, and it is never a real key.
const OPENAI_FAKE_KEY: &str = "sk-fake-0123456789abcdefghij";

/// The address of nothing: a loopback port with no listener. A live `ant` call in a test is sent here unless a test names a
/// stub, so the production endpoint is never reached.
const NOTHING_LISTENS: &str = "http://127.0.0.1:9";

/// Where the test's `ant` is. `At` is a stand-in at an absolute path. `Missing` is a `PATH` with no `ant` on it, which the
/// production lookup refuses the same way. No test puts the real `ant` on the path.
#[derive(Clone, Default)]
enum Ant {
    #[default]
    Missing,
    At(PathBuf),
}

impl Fakes {
    /// The first half of the happy path: the stated claim, then a budget stop before the inferred claim.
    fn first_run() -> Self {
        Self {
            script: vec![
                Scripted::Reply {
                    stage: "claims-stated",
                    reply: stated_reply(),
                    cost_micro: 10_000,
                },
                Scripted::BudgetStop {
                    stage: "claims-inferred",
                },
            ],
            ..Self::default()
        }
    }

    /// The rest of the happy path, for the resumed run. The stated stage is not here: a resumed run restores it.
    fn resumed_run() -> Self {
        Self {
            script: vec![
                Scripted::Reply {
                    stage: "claims-inferred",
                    reply: inferred_reply(),
                    cost_micro: 8_000,
                },
                Scripted::Reply {
                    stage: "edges",
                    reply: edges_reply(),
                    cost_micro: 2_000,
                },
                Scripted::Reply {
                    stage: "obligations",
                    reply: obligations_reply(),
                    cost_micro: 6_000,
                },
                Scripted::Reply {
                    stage: "fidelity",
                    reply: fidelity_reply(&["part_of_claim", "stronger"]),
                    cost_micro: 3_000,
                },
                Scripted::Reply {
                    stage: "fidelity",
                    reply: fidelity_reply(&["part_of_claim"]),
                    cost_micro: 3_000,
                },
                Scripted::Reply {
                    stage: "checks",
                    reply: checks_replies()[0].clone(),
                    cost_micro: 5_000,
                },
                Scripted::Reply {
                    stage: "checks",
                    reply: checks_replies()[1].clone(),
                    cost_micro: 5_000,
                },
            ],
            ..Self::default()
        }
    }

    /// The happy path with a weak check. The empty implementation of enqueue survives it, so the search raises a survivor
    /// for the stated claim, and the model proposes the missing claim for that survivor.
    fn weak(mut self) -> Self {
        self.weak_check = true;
        let mut reply = stated_reply();
        reply["claims"][0]["guarantee"] =
            json!("enqueue leaves the queue as it was when it rejects an item");
        self.script.push(Scripted::Reply {
            stage: "missing-claim",
            reply,
            cost_micro: 4_000,
        });
        self
    }

    /// Every step of the happy path, with no budget stop: a build that completes in one invocation.
    fn complete_run() -> Self {
        let mut steps = Self::first_run().script;
        steps.pop();
        steps.extend(Self::resumed_run().script);
        Self {
            script: steps,
            ..Self::default()
        }
    }

    fn with_gate(reason: &str) -> Self {
        Self {
            gate: Some(reason.to_owned()),
            ..Self::default()
        }
    }

    /// The scratch directories that commands handed to `checks`, in order.
    fn scratches(&self) -> Vec<PathBuf> {
        self.scratches
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn model(&self) -> FakeModel {
        let model = FakeModel::new();
        for step in &self.script {
            match step {
                Scripted::Reply {
                    stage,
                    reply,
                    cost_micro,
                } => model.script(
                    stage,
                    Ok(ModelReply {
                        value: reply.clone(),
                        call: RecordId::new("call-scripted").expect("id"),
                        model: Text::new("scripted-model").expect("text"),
                        cost: Cost::from_micro_dollars(*cost_micro),
                    }),
                ),
                Scripted::BudgetStop { stage } => model.script(
                    stage,
                    Err(ModelCallError::BudgetStop {
                        spent: Cost::from_micro_dollars(0),
                    }),
                ),
                Scripted::Truncated { stage } => model.script(
                    stage,
                    Err(ModelCallError::Truncated {
                        call: RecordId::new("call-scripted").expect("id"),
                        charged: Cost::from_micro_dollars(0),
                    }),
                ),
            }
        }
        model
    }
}

impl Environment for Fakes {
    fn runner_gate(&self) -> Result<(), String> {
        match &self.gate {
            Some(reason) => Err(reason.clone()),
            None => Ok(()),
        }
    }

    fn model_preflight(&self, setup: &ModelSetup<'_>) -> Result<Option<LiveCredential>, String> {
        if setup.mode != ModelMode::Live {
            return Ok(None);
        }
        match setup.credentials {
            // The key is read from the fake store, through the production preflight. The target's store is not yet
            // created, which is recorded at the read.
            Some(Credentials::Keychain) => {
                let fallback = FakeStore::holding(match setup.provider {
                    ModelProvider::Anthropic => FAKE_KEY,
                    ModelProvider::OpenAi => OPENAI_FAKE_KEY,
                });
                let store: &FakeStore = self.secrets.as_deref().unwrap_or(&fallback);
                let existed = setup.state.join("targets").join(setup.target).exists();
                *self
                    .store_existed_at_read
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(existed);
                live_preflight_for_tests(store, setup)
            }
            Some(Credentials::Ant) => match &self.ant {
                Ant::Missing => Err(
                    "the ant sign-in cannot be used: the ant program was not found on PATH"
                        .to_owned(),
                ),
                Ant::At(program) => AntProfile::at(program.clone(), setup.ant_profile)
                    .map(|profile| Some(LiveCredential::Claude(Credential::Ant(profile))))
                    .map_err(|error| error.to_string()),
            },
            None => Ok(None),
        }
    }

    fn models(
        &self,
        setup: &ModelSetup<'_>,
        credential: Option<LiveCredential>,
    ) -> Result<Box<dyn ModelCalls>, String> {
        self.setups
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((setup.mode, setup.ant_profile.map(str::to_owned)));
        let identity = ModelIdentity::new(
            setup.provider,
            Text::new(setup.model).map_err(|error| format!("--model: {error}"))?,
        );
        if setup.mode == ModelMode::Prepare {
            return hypertrial_cli::prepare_port_for_tests(setup);
        }
        match credential {
            // An `ant` sign-in is the live port over a loopback provider, so its calls go to the stub and never to the
            // Anthropic endpoint. The production provider is built only by a unit test in commands.rs, which sends nothing.
            Some(LiveCredential::Claude(Credential::Ant(profile))) => {
                let url = self.stub_url.as_deref().unwrap_or(NOTHING_LISTENS);
                let provider = ClaudeProvider::with_loopback_credential_for_tests(
                    Credential::Ant(profile),
                    url,
                )
                .map_err(|error| format!("the loopback stub: {error}"))?;
                if self.enforce_test_policy {
                    hypertrial_cli::policy_port_for_tests(setup, Box::new(provider))
                } else {
                    live_port_for_tests(setup, Box::new(provider))
                }
            }
            // A keychain key is sent to the loopback stub only when a test names one, so the scripted model answers otherwise.
            Some(LiveCredential::Claude(key @ Credential::ApiKey(_)))
                if self.stub_url.is_some() =>
            {
                let url = self.stub_url.as_deref().unwrap_or(NOTHING_LISTENS);
                let provider = ClaudeProvider::with_loopback_credential_for_tests(key, url)
                    .map_err(|error| format!("the loopback stub: {error}"))?;
                live_port_for_tests(setup, Box::new(provider))
            }
            // The OpenAI key is sent to the loopback stub only when a test names one, as the Claude key is above.
            Some(LiveCredential::OpenAi(key)) if self.stub_url.is_some() => {
                let url = self.stub_url.as_deref().unwrap_or(NOTHING_LISTENS);
                let provider = OpenAiProvider::with_loopback_base_url_for_tests(key, url)
                    .map_err(|error| format!("the loopback stub: {error}"))?;
                live_port_for_tests(setup, Box::new(provider))
            }
            None if self.replay_refuses && setup.mode == ModelMode::Replay => {
                Ok(hypertrial_cli::replay_port_for_tests(identity))
            }
            // The scripted model states the identity of the call it stands for, so the run records it.
            Some(LiveCredential::Claude(Credential::ApiKey(_)))
            | Some(LiveCredential::OpenAi(_))
            | None => {
                let model = self.model();
                model.set_identity(identity);
                Ok(Box::new(model))
            }
        }
    }

    fn checks(
        &self,
        _image: &str,
        _package: &str,
        scratch: &Path,
    ) -> Result<Box<dyn CheckRunner>, String> {
        self.scratches
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(scratch.to_path_buf());
        // The check runner refuses a relative inputs path, and its work directory is built from the scratch, so the seam
        // refuses a relative work directory the same way. This refusal is the detector for a relative `--state`: parsing
        // makes the state absolute, and `a_relative_state_gives_the_checks_absolute_paths_and_the_store_an_absolute_state_gives`
        // fails here if that is reverted.
        let work = scratch.join("work");
        if !work.is_absolute() {
            return Err(format!(
                "the checks work directory {} must be absolute",
                work.display()
            ));
        }
        Ok(Box::new(FixtureChecks {
            fail: self.fail_checks,
            non_counting: self.non_counting,
            outage_at: self.outage_at,
            weak: self.weak_check,
            stub_outage_at: self.stub_outage_at,
            calls: Cell::new(0),
            stub_calls: Cell::new(0),
            harness: self.harness_logs,
        }))
    }
}

/// The fake check runner. A check passes while the guard holds in the snapshot. Its failing control fails, so its result
/// counts, unless `non_counting` makes the control pass.
struct FixtureChecks {
    fail: bool,
    non_counting: bool,
    outage_at: Option<usize>,
    weak: bool,
    stub_outage_at: Option<usize>,
    calls: Cell<usize>,
    stub_calls: Cell<usize>,
    harness: bool,
}

impl CheckRunner for FixtureChecks {
    fn environment(&self) -> RunEnvironment {
        RunEnvironment {
            harness_sha256: Digest::of_bytes(b"fixture harness"),
            image_id: "fixture-image".to_owned(),
        }
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        let call = self.calls.get() + 1;
        self.calls.set(call);
        if self.outage_at.is_some_and(|at| call >= at) {
            return Err(CheckRunError::unavailable("the fixture runner is down"));
        }
        if self.fail {
            return Err(CheckRunError::new(
                "the fixture runner cannot run this check",
            ));
        }
        let source = fs::read(snapshot.root().join(GUARDED_FILE)).unwrap_or_default();
        // A trace that calls `dequeue` judges the order it removes items in, as running it would. The others judge the
        // guard of enqueue, and no built check calls `dequeue`.
        let calls_dequeue = serde_json::to_string(&check.body)
            .unwrap_or_default()
            .contains("WaitingQueue.dequeue");
        let marker = if calls_dequeue { DEQUEUE_ORDER } else { GUARD };
        let guard_holds = source
            .windows(marker.len())
            .any(|window| window == marker.as_bytes());
        // A constructor that raises for the body's first call fails the check, and its log shows the break (O108).
        let raised_at = (self.harness
            && contains(&source, CONSTRUCTOR_RAISE)
            && serde_json::to_string(&check.body)
                .unwrap_or_default()
                .contains(CONSTRUCTOR_ARGS))
        .then_some(0);
        let outcome = if guard_holds && raised_at.is_none() {
            RunOutcome::Passed
        } else {
            RunOutcome::Failed
        };
        let control_outcome = if self.non_counting {
            RunOutcome::Passed
        } else {
            RunOutcome::Failed
        };
        let log = if self.harness {
            harness_log(
                &serde_json::to_value(&check.body).unwrap_or_default(),
                inputs,
                snapshot,
                raised_at,
            )
        } else {
            format!("log of {}\n", check.common.id).into_bytes()
        };
        let result = CheckResult {
            common: Common {
                id: inputs.result_id.clone(),
                revision: inputs.revision.clone(),
                provenance: Provenance::Engine,
            },
            outcome,
            control_outcome,
            witness_reached: true,
            artifact: Artifact::Source,
            method: Method::Trace,
            // The run reached the subjects it was given, as a real run does: a counting result that reaches none is refused.
            coverage: Coverage::new(CoverageDegree::Sampled, inputs.subjects.clone(), Vec::new())
                .map_err(|error| CheckRunError::new(error.to_string()))?,
            correspondence: Correspondence::Tested,
            log_digest: Digest::of_bytes(&log),
        };
        Ok(CheckOutcome { result, log })
    }

    fn run_stub(
        &self,
        _snapshot: &Snapshot,
        _check: &Check,
        stub: &Stub,
    ) -> Result<StubOutcome, CheckRunError> {
        let call = self.stub_calls.get() + 1;
        self.stub_calls.set(call);
        if self.stub_outage_at.is_some_and(|at| call >= at) {
            return Err(CheckRunError::unavailable("the fixture runner is down"));
        }
        // A weak check passes the empty implementation of enqueue. Every other stub is killed, as by a strong check.
        let survives =
            self.weak && stub.kind.name() == "empty" && stub.subject.as_str().ends_with("enqueue");
        Ok(if survives {
            StubOutcome::Survives
        } else {
            StubOutcome::Killed
        })
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The model replies of the fixture.
// ---------------------------------------------------------------------------------------------------------------------

/// The reply that states the claim: enqueue, on the README's one sentence.
fn stated_reply() -> Value {
    json!({"claims": [{
        "subject": "waiting_queue.WaitingQueue.enqueue",
        "condition": "the queue is full",
        "guarantee": "enqueue rejects the new item and leaves the size unchanged",
        "citations": [{
            "path": "README.md",
            "start": 3,
            "end": 3,
            "quote": "When the queue is full, `enqueue` rejects the new item and leaves the size unchanged.",
        }],
        "assumptions": [{
            "condition": "items are added one at a time",
            "invalidated_when": "enqueue is called from several threads at once",
        }],
    }]})
}

/// The reply that infers the claim: the class keeps its size within capacity, on the guard in the code.
fn inferred_reply() -> Value {
    json!({"claims": [{
        "subject": "waiting_queue.WaitingQueue",
        "condition": "an item is enqueued",
        "guarantee": "the size is at most the capacity",
        "citations": [{
            "path": GUARDED_FILE,
            "start": 18,
            "end": 19,
            "quote": GUARD,
        }],
        "assumptions": [],
    }]})
}

fn edges_reply() -> Value {
    json!({"edges": [{"from": 1, "to": 2}]})
}

fn obligations_reply() -> Value {
    json!({"obligations": [
        {"claim": 1, "subject": "waiting_queue.WaitingQueue.enqueue", "condition": "the queue is full", "guarantee": "enqueue raises QueueFull"},
        {"claim": 1, "subject": "waiting_queue.WaitingQueue.enqueue", "condition": "the queue is full", "guarantee": "the size is unchanged"},
        {"claim": 2, "subject": "waiting_queue.WaitingQueue", "condition": "an item is enqueued", "guarantee": "the size is at most the capacity"},
    ]})
}

fn fidelity_reply(verdicts: &[&str]) -> Value {
    let judgements: Vec<Value> = verdicts
        .iter()
        .enumerate()
        .map(|(index, verdict)| json!({"obligation": index + 1, "verdict": verdict}))
        .collect();
    json!({"judgements": judgements, "claim_covered": true, "missing": ""})
}

/// The checks replies of the happy path, one per `checks` call in the order the calls are asked. A file's obligations are
/// asked by subject, and `WaitingQueue` sorts before `WaitingQueue.enqueue`, so the capacity obligation is asked first.
fn checks_replies() -> [Value; 2] {
    let step = |operation: &str, args: Value, expect: Value, observations: Value| json!({"call": {"operation": operation, "args": args}, "expect": expect, "observations": observations});
    let size = |value: i64| json!([{"name": "WaitingQueue.size", "value": value}]);
    let returns_null = json!({"returns": null});
    let raises = |name: &str| json!({"raises": name});
    let enqueue_body = json!({"steps": [
        step("WaitingQueue.__init__", json!([1]), returns_null.clone(), json!([])),
        step("WaitingQueue.enqueue", json!(["a"]), returns_null.clone(), size(1)),
        step("WaitingQueue.enqueue", json!(["b"]), raises("waiting_queue.QueueFull"), size(1)),
    ]});
    let enqueue_control = json!({"steps": [
        step("WaitingQueue.__init__", json!([1]), returns_null.clone(), json!([])),
        step("WaitingQueue.enqueue", json!(["a"]), returns_null.clone(), json!([])),
        step("WaitingQueue.enqueue", json!(["b"]), returns_null.clone(), json!([])),
    ]});
    let enqueue_witness = json!({"steps": [
        step("WaitingQueue.__init__", json!([1]), returns_null.clone(), json!([])),
        step("WaitingQueue.enqueue", json!(["a"]), returns_null.clone(), size(1)),
    ]});
    let capacity_body = json!({"steps": [
        step("WaitingQueue.__init__", json!([2]), returns_null.clone(), json!([])),
        step("WaitingQueue.enqueue", json!(["a"]), returns_null.clone(), size(1)),
    ]});
    let capacity_control = json!({"steps": [
        step("WaitingQueue.__init__", json!([2]), returns_null.clone(), json!([])),
        step("WaitingQueue.enqueue", json!(["a"]), raises("waiting_queue.QueueFull"), json!([])),
    ]});
    let capacity_witness = json!({"steps": [
        step("WaitingQueue.__init__", json!([2]), returns_null.clone(), json!([])),
        step("WaitingQueue.enqueue", json!(["a"]), returns_null.clone(), json!([])),
    ]});
    // Each trace is written as the text of its JSON (O94).
    let check = |body: &Value, control: &Value, witness: &Value| {
        json!({
            "obligation": 1,
            "body": body.to_string(),
            "failing_control": control.to_string(),
            "witness": witness.to_string(),
        })
    };
    [
        json!({"inexpressible": [], "checks": [check(&capacity_body, &capacity_control, &capacity_witness)]}),
        json!({"inexpressible": [], "checks": [check(&enqueue_body, &enqueue_control, &enqueue_witness)]}),
    ]
}

// ---------------------------------------------------------------------------------------------------------------------
// The fixture repository, the state and the helpers.
// ---------------------------------------------------------------------------------------------------------------------

/// A temporary repository with the fixture committed, and a state directory that does not exist yet.
struct Sandbox {
    _serial: MutexGuard<'static, ()>,
    _dir: TempDir,
    root: PathBuf,
    repo: PathBuf,
    state: PathBuf,
    revision: String,
}

impl Sandbox {
    fn new() -> Self {
        Self::with_extra(Vec::new())
    }

    /// A sandbox whose repository holds the fixture and the `extra` files, which are committed with it.
    fn with_extra(extra: Vec<(&'static str, Vec<u8>)>) -> Self {
        let serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = TempDir::new().expect("temp dir");
        let root = dir.path().to_path_buf();
        let repo = root.join("repo");
        fs::create_dir_all(&repo).expect("repo");
        write_tree(&repo, &fixture_files());
        write_tree(&repo, &extra);
        git(&repo, &["init", "-q"]);
        git(&repo, &["add", "-A"]);
        git(
            &repo,
            &[
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "fixture",
            ],
        );
        let revision = git(&repo, &["rev-parse", "HEAD"]);
        Self {
            _serial: serial,
            state: root.join("state"),
            root,
            repo,
            revision,
            _dir: dir,
        }
    }

    fn scratch(&self) -> PathBuf {
        self.state.join("scratch").join(TARGET)
    }

    fn target_dir(&self) -> PathBuf {
        self.state.join("targets").join(TARGET)
    }

    /// The arguments of `command`, with the flags that name the store, the repository and the package.
    fn args(&self, command: &str, extra: &[&str]) -> Vec<String> {
        let mut words: Vec<String> = [
            command,
            "--repo",
            path(&self.repo),
            "--package",
            PACKAGE,
            "--image",
            IMAGE,
            "--state",
            path(&self.state),
            "--target",
            TARGET,
        ]
        .iter()
        .map(|word| (*word).to_owned())
        .collect();
        words.extend(extra.iter().map(|word| (*word).to_owned()));
        words
    }

    fn build_args(&self, extra: &[&str]) -> Vec<String> {
        self.build_args_in_mode("replay", extra)
    }

    fn build_args_in_mode(&self, mode: &str, extra: &[&str]) -> Vec<String> {
        let mut words = self.args(
            "build",
            &[
                "--revision",
                &self.revision,
                "--model",
                MODEL,
                "--max-dollars",
                "1",
                "--model-mode",
                mode,
            ],
        );
        words.extend(extra.iter().map(|word| (*word).to_owned()));
        words
    }

    fn verify(&self) -> Run {
        call(
            &[
                "verify".to_owned(),
                "--state".to_owned(),
                path(&self.state).to_owned(),
                "--target".to_owned(),
                TARGET.to_owned(),
            ],
            &Fakes::default(),
        )
    }
}

fn path(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

/// Makes `dir` the working directory until it is dropped, so a test can pass a relative path. A test holds a `Sandbox`
/// while it does this, so no other test of this file that uses the working directory runs meanwhile.
struct WorkingDir(PathBuf);

impl WorkingDir {
    fn enter(dir: &Path) -> Self {
        let before = std::env::current_dir().expect("the working directory");
        std::env::set_current_dir(dir).expect("the directory to enter");
        Self(before)
    }
}

impl Drop for WorkingDir {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.0);
    }
}

/// Replaces the value that follows `flag` in `words`.
fn replace_value(words: &mut [String], flag: &str, value: &str) {
    let at = words
        .iter()
        .position(|word| word == flag)
        .expect("the flag is given")
        + 1;
    words[at] = value.to_owned();
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .env("GIT_AUTHOR_DATE", COMMIT_DATE)
        .env("GIT_COMMITTER_DATE", COMMIT_DATE)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("utf-8")
        .trim()
        .to_owned()
}

fn write_tree(root: &Path, files: &[(&str, Vec<u8>)]) {
    for (name, bytes) in files {
        let target = root.join(name);
        fs::create_dir_all(target.parent().expect("parent")).expect("directory");
        fs::write(&target, bytes).expect("write");
    }
}

fn fixture_files() -> Vec<(&'static str, Vec<u8>)> {
    FIXTURE
        .iter()
        .map(|(name, bytes)| (*name, bytes.to_vec()))
        .collect()
}

/// The fixture with `dequeue` changed, and nothing else: a silent defect. The built claims and checks are about enqueue, so
/// only a check the new-checks step asks for `dequeue` can find it.
fn dequeue_defective_files() -> Vec<(&'static str, Vec<u8>)> {
    fixture_files()
        .into_iter()
        .map(|(name, bytes)| {
            if name == GUARDED_FILE {
                let text = String::from_utf8(bytes).expect("utf-8");
                assert!(text.contains(DEQUEUE_ORDER), "the fixture holds the order");
                (
                    name,
                    text.replace(DEQUEUE_ORDER, DEQUEUE_DEFECT).into_bytes(),
                )
            } else {
                (name, bytes)
            }
        })
        .collect()
}

/// The fixture with the guard changed, so every enqueue check's body fails: a defect the revision finds.
fn defective_files() -> Vec<(&'static str, Vec<u8>)> {
    fixture_files()
        .into_iter()
        .map(|(name, bytes)| {
            if name == GUARDED_FILE {
                let text = String::from_utf8(bytes).expect("utf-8");
                assert!(text.contains(GUARD), "the fixture holds the guard");
                (name, text.replace(GUARD, DEFECT).into_bytes())
            } else {
                (name, bytes)
            }
        })
        .collect()
}

/// Every file and directory under `root`, with its bytes, so a test can show that a command changed nothing.
fn tree(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut found = BTreeMap::new();
    if !root.exists() {
        return found;
    }
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).expect("listing") {
            let entry = entry.expect("entry");
            let path = entry.path();
            let kind = entry.file_type().expect("type");
            if kind.is_dir() {
                found.insert(path.clone(), None);
                pending.push(path);
            } else {
                found.insert(path.clone(), Some(fs::read(&path).expect("bytes")));
            }
        }
    }
    found
}

/// What a command printed, as the binary prints it: stdout is the object, and stderr holds the lines or the error.
struct Run {
    code: u8,
    stdout: Option<Value>,
    stderr: Vec<String>,
}

fn call(args: &[String], env: &dyn Environment) -> Run {
    let args: Vec<OsString> = args.iter().map(OsString::from).collect();
    match execute_with(&args, env) {
        Ok(Finish {
            code,
            stdout,
            stderr,
        }) => Run {
            code,
            stdout,
            stderr,
        },
        Err(Failure {
            code,
            message,
            notices,
        }) => Run {
            code,
            stdout: None,
            stderr: std::iter::once(format!("error: {message}"))
                .chain(notices)
                .collect(),
        },
    }
}

fn is_digest(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn stdout_of(run: &Run) -> &Value {
    run.stdout.as_ref().expect("a JSON object on stdout")
}

/// Builds the fixture to a network: the first run stops at the budget, and the resumed run finishes.
/// Returns the network digest.
fn built(sandbox: &Sandbox) -> String {
    let stopped = call(&sandbox.build_args(&[]), &Fakes::first_run());
    assert_eq!(stopped.code, 3, "stderr: {:?}", stopped.stderr);
    let finished = call(
        &sandbox.build_args(&["--resume", "run-0001"]),
        &Fakes::resumed_run(),
    );
    assert_eq!(finished.code, 0, "stderr: {:?}", finished.stderr);
    stdout_of(&finished)["report"]["network"]
        .as_str()
        .expect("network")
        .to_owned()
}

// ---------------------------------------------------------------------------------------------------------------------
// The tests.
// ---------------------------------------------------------------------------------------------------------------------

#[test]
fn a_build_stops_at_the_budget_and_resumes_then_check_and_verify_pass() {
    let sandbox = Sandbox::new();

    let stopped = call(&sandbox.build_args(&[]), &Fakes::first_run());
    assert_eq!(stopped.code, 3, "stderr: {:?}", stopped.stderr);
    let envelope = stdout_of(&stopped).clone();
    assert_eq!(envelope["format"], "hypertrial-cli/1");
    assert_eq!(envelope["command"], "build");
    let report = &envelope["report"];
    assert_eq!(report["format"], "hypertrial-engine-report/1");
    assert_eq!(report["run"], "run-0001");
    assert!(report["network"].is_null());
    assert_eq!(report["error"]["stage"], "claims-inferred");
    assert_eq!(report["error"]["spent"], "0.010000", "{report}");
    assert!(
        report["error"]["reason"]
            .as_str()
            .expect("reason")
            .contains("budget")
    );
    assert_eq!(report["spent_usd"], "0.010000");
    assert_eq!(stopped.stderr.len(), 1, "{:?}", stopped.stderr);
    assert!(
        stopped.stderr[0].starts_with("stopped claims-inferred: the budget stopped a call"),
        "{:?}",
        stopped.stderr
    );
    assert!(
        stopped.stderr[0].ends_with("; resume with --resume run-0001"),
        "{:?}",
        stopped.stderr
    );
    let verified = sandbox.verify();
    assert_eq!(verified.code, 0, "{:?}", verified.stderr);

    let finished = call(
        &sandbox.build_args(&["--resume", "run-0001"]),
        &Fakes::resumed_run(),
    );
    assert_eq!(finished.code, 0, "stderr: {:?}", finished.stderr);
    let report = &stdout_of(&finished)["report"];
    assert!(report["error"].is_null());
    assert!(is_digest(&report["network"]), "{report}");
    // The stated stage was completed and is restored from the index, so no call is made for it: the script has no
    // stated reply, and a call for it would stop the build.
    // One check and no class check (O75, shape 4): the happy path costs 0.037.
    assert_eq!(report["spent_usd"], "0.037000");
    assert!(finished.stderr.is_empty());
    assert_eq!(sandbox.verify().code, 0);

    let checked = call(
        &sandbox.args("check", &["--revision", &sandbox.revision]),
        &Fakes::resumed_run(),
    );
    assert_eq!(checked.code, 0, "stderr: {:?}", checked.stderr);
    let envelope = stdout_of(&checked);
    assert_eq!(envelope["command"], "check");
    assert_eq!(envelope["report"]["format"], "hypertrial-engine-report/1");
    assert_eq!(envelope["report"]["revision"], sandbox.revision.as_str());
    assert!(envelope.get("revision").is_none(), "the report holds it");
    assert_eq!(envelope["check_runs"], 1);
    assert!(checked.stderr.is_empty());
    assert_eq!(sandbox.verify().code, 0);
}

#[test]
fn a_no_op_revision_writes_nothing_and_reports_the_base_network() {
    let sandbox = Sandbox::new();
    let network = built(&sandbox);
    let before = tree(&sandbox.state);

    let run = call(
        &sandbox.args(
            "revise",
            &[
                "--base",
                &sandbox.revision,
                "--change-commit",
                &sandbox.revision,
            ],
        ),
        &Fakes::resumed_run(),
    );

    assert_eq!(run.code, 0, "stderr: {:?}", run.stderr);
    let envelope = stdout_of(&run);
    assert_eq!(envelope["command"], "revise");
    let report = &envelope["report"];
    assert_eq!(report["revision"], sandbox.revision.as_str());
    assert_eq!(
        report["network"],
        network.as_str(),
        "the network is the base network"
    );
    assert_eq!(
        envelope["already_applied"], true,
        "the base revision already has its head, so the report is rebuilt and nothing runs"
    );
    assert_eq!(envelope["check_runs"], 0);
    assert_eq!(report["spent_usd"], "0.000000");
    assert!(run.stderr.is_empty());
    assert_eq!(
        tree(&sandbox.state),
        before,
        "the store and the scratch are unchanged"
    );
    assert!(!sandbox.scratch().exists(), "the exports were removed");
    // A no-op stores no report, so `report` prints the build's report, which the head the no-op did not move holds. It is
    // not the no-op's own report, which carries the identity of the revise.
    let stored = reported(&sandbox, &sandbox.revision);
    assert_eq!(stored.code, 0, "stderr: {:?}", stored.stderr);
    assert!(stdout_of(&stored)["report"]["identity"].is_null());
    assert!(report["identity"].is_object());
}

#[test]
fn an_identical_directory_has_its_own_revision_and_can_be_replayed() {
    let sandbox = Sandbox::new();
    let base_network = built(&sandbox);
    let unchanged = sandbox.root.join("unchanged");
    write_tree(&unchanged, &fixture_files());
    let run = || {
        call(
            &sandbox.args(
                "revise",
                &[
                    "--base",
                    &sandbox.revision,
                    "--change-dir",
                    path(&unchanged),
                ],
            ),
            &Fakes::resumed_run(),
        )
    };
    let first = run();
    assert_eq!(first.code, 0, "{:?}", first.stderr);
    let first = stdout_of(&first);
    let revision = first["report"]["revision"].as_str().unwrap();
    let network = first["report"]["network"].as_str().unwrap();
    assert_ne!(revision, sandbox.revision);
    assert_ne!(network, base_network);
    assert_eq!(first["already_applied"], false);
    assert_eq!(first["check_runs"], 1);
    assert_eq!(first["report"]["spent_usd"], "0.000000");
    let before = tree(&sandbox.state);
    let second = run();
    assert_eq!(second.code, 0, "{:?}", second.stderr);
    let second = stdout_of(&second);
    assert_eq!(second["report"]["revision"], revision);
    assert_eq!(second["report"]["network"], network);
    assert_eq!(second["already_applied"], true);
    assert_eq!(second["check_runs"], 0);
    assert_eq!(tree(&sandbox.state), before);
    assert_eq!(sandbox.verify().code, 0);
}

#[test]
fn a_defect_revision_reports_the_behavior_change_and_the_downgrades() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());

    let run = call(
        &sandbox.args(
            "revise",
            &["--base", &sandbox.revision, "--change-dir", path(&defect)],
        ),
        &Fakes::resumed_run(),
    );

    assert_eq!(run.code, 0, "stderr: {:?}", run.stderr);
    let envelope = stdout_of(&run);
    let report = &envelope["report"];
    assert_eq!(envelope["check_runs"], 1);
    assert_eq!(envelope["already_applied"], false);
    assert!(
        is_digest(&report["revision"]),
        "a directory change is revised at its snapshot digest"
    );
    assert!(
        report["findings"]
            .to_string()
            .contains("\"kind\":\"behavior_changed\""),
        "a changed check result is a Behavior Changed finding: {}",
        report["findings"]
    );
    let downgraded = envelope["downgraded"].as_array().expect("downgraded");
    assert!(
        !downgraded.is_empty(),
        "the claims that depended on the guard lapse: {report}"
    );
    assert!(run.stderr.is_empty());
    assert_eq!(sandbox.verify().code, 0);
}

#[test]
fn a_defect_committed_then_revised_by_commit_is_applied_at_the_commit() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    write_tree(&sandbox.repo, &defective_files());
    git(&sandbox.repo, &["add", "-A"]);
    git(
        &sandbox.repo,
        &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "defect"],
    );
    let defect_commit = git(&sandbox.repo, &["rev-parse", "HEAD"]);

    let run = call(
        &sandbox.args(
            "revise",
            &[
                "--base",
                &sandbox.revision,
                "--change-commit",
                &defect_commit,
            ],
        ),
        &Fakes::resumed_run(),
    );

    assert_eq!(run.code, 0, "stderr: {:?}", run.stderr);
    assert_eq!(
        stdout_of(&run)["report"]["revision"],
        defect_commit.as_str()
    );
    assert_eq!(stdout_of(&run)["check_runs"], 1);
    assert_eq!(sandbox.verify().code, 0);
}

#[test]
fn checks_that_do_not_run_are_fault_lines_and_results_that_do_not_count_corroborate_nothing() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());

    // The checks at the base revision come first: a check refuses the revision after a stored network's previous one.
    let failing = Fakes {
        fail_checks: true,
        ..Fakes::default()
    };
    let checked = call(
        &sandbox.args("check", &["--revision", &sandbox.revision]),
        &failing,
    );
    assert_eq!(checked.code, 0, "stderr: {:?}", checked.stderr);
    assert!(
        !stdout_of(&checked)["check_errors"]
            .as_array()
            .expect("array")
            .is_empty()
    );
    assert!(
        checked
            .stderr
            .iter()
            .any(|line| line.starts_with("fault check ")
                && line.contains("the fixture runner cannot run this check")),
        "{:?}",
        checked.stderr
    );

    // A result that counts corroborates a claim; a result whose control passes does not.
    let counting = call(
        &sandbox.args("check", &["--revision", &sandbox.revision]),
        &Fakes::default(),
    );
    assert_eq!(counting.code, 0, "stderr: {:?}", counting.stderr);
    assert!(
        !stdout_of(&counting)["corroborated"]
            .as_array()
            .expect("array")
            .is_empty(),
        "a counting result corroborates a claim: {}",
        stdout_of(&counting)
    );
    let non_counting = Fakes {
        non_counting: true,
        ..Fakes::default()
    };
    let not_counted = call(
        &sandbox.args("check", &["--revision", &sandbox.revision]),
        &non_counting,
    );
    assert_eq!(not_counted.code, 0, "stderr: {:?}", not_counted.stderr);
    assert!(
        stdout_of(&not_counted)["corroborated"]
            .as_array()
            .expect("array")
            .is_empty(),
        "a result whose control passes corroborates nothing: {}",
        stdout_of(&not_counted)
    );

    // A revision whose checks cannot run reports a fault line for each one.
    let revised = call(
        &sandbox.args(
            "revise",
            &["--base", &sandbox.revision, "--change-dir", path(&defect)],
        ),
        &failing,
    );
    assert_eq!(revised.code, 0, "stderr: {:?}", revised.stderr);
    assert!(
        revised
            .stderr
            .iter()
            .any(|line| line.starts_with("fault revise ")
                && line.contains("the fixture runner cannot run this check")),
        "{:?}",
        revised.stderr
    );
}

#[test]
fn an_unavailable_runner_at_the_gate_exits_4_and_writes_nothing() {
    let sandbox = Sandbox::new();
    let gate = Fakes::with_gate("the Docker CLI is not installed");

    let fresh = call(&sandbox.build_args(&[]), &gate);
    assert_eq!(fresh.code, 4);
    assert!(fresh.stdout.is_none());
    assert_eq!(
        fresh.stderr,
        vec!["error: runner unavailable: the Docker CLI is not installed".to_owned()]
    );
    assert!(!sandbox.state.exists(), "a refused build creates no state");

    built(&sandbox);
    let before = tree(&sandbox.state);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    for run in [
        call(
            &sandbox.args("check", &["--revision", &sandbox.revision]),
            &gate,
        ),
        call(
            &sandbox.args(
                "revise",
                &["--base", &sandbox.revision, "--change-dir", path(&defect)],
            ),
            &gate,
        ),
    ] {
        assert_eq!(run.code, 4, "stderr: {:?}", run.stderr);
        assert!(run.stdout.is_none());
        assert_eq!(run.stderr.len(), 1);
    }
    assert_eq!(
        tree(&sandbox.state),
        before,
        "the store and the scratch are unchanged"
    );
}

#[test]
fn an_invalid_argument_is_refused_before_the_runner_is_asked_and_writes_nothing() {
    let sandbox = Sandbox::new();
    let gate = Fakes::with_gate("the Docker CLI is not installed");
    let cases = [
        // A target name the store refuses, with the runner unavailable: usage, not exit 4.
        sandbox
            .args("check", &["--revision", &sandbox.revision])
            .into_iter()
            .map(|word| {
                if word == TARGET {
                    "../escape".to_owned()
                } else {
                    word
                }
            })
            .collect::<Vec<_>>(),
        // An absolute target name would create a file elsewhere.
        sandbox
            .build_args(&[])
            .into_iter()
            .map(|word| {
                if word == TARGET {
                    "/tmp/escape".to_owned()
                } else {
                    word
                }
            })
            .collect::<Vec<_>>(),
    ];
    for args in cases {
        let run = call(&args, &gate);
        assert_eq!(run.code, 2, "{:?}", run.stderr);
        assert!(run.stdout.is_none());
        assert_eq!(run.stderr.len(), 1);
        assert!(run.stderr[0].starts_with("error: "), "{:?}", run.stderr);
    }
    assert!(
        !sandbox.state.exists(),
        "nothing is created for a refused target"
    );
}

#[test]
fn a_resume_of_an_unknown_run_writes_nothing() {
    let sandbox = Sandbox::new();

    let fresh = call(
        &sandbox.build_args(&["--resume", "run-0001"]),
        &Fakes::resumed_run(),
    );
    assert_eq!(fresh.code, 1, "{:?}", fresh.stderr);
    assert!(fresh.stdout.is_none());
    assert!(
        !sandbox.state.exists(),
        "no store skeleton is created for a resume"
    );

    built(&sandbox);
    let before = tree(&sandbox.state);
    let unknown = call(
        &sandbox.build_args(&["--resume", "run-0009"]),
        &Fakes::resumed_run(),
    );
    assert_eq!(unknown.code, 1, "{:?}", unknown.stderr);
    assert!(unknown.stdout.is_none());
    assert_eq!(tree(&sandbox.state), before, "the store is unchanged");
}

#[test]
fn a_change_dir_that_overlaps_the_state_is_refused_and_nothing_is_cleared() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let kept = sandbox.scratch().join("changed").join("keep.txt");
    fs::create_dir_all(kept.parent().expect("parent")).expect("dir");
    fs::write(&kept, b"the user's file").expect("write");
    let before = tree(&sandbox.state);

    for dir in [
        sandbox.state.clone(),
        sandbox.scratch().join("changed"),
        sandbox.root.clone(),
    ] {
        let run = call(
            &sandbox.args(
                "revise",
                &["--base", &sandbox.revision, "--change-dir", path(&dir)],
            ),
            &Fakes::resumed_run(),
        );
        assert_eq!(run.code, 2, "{}: {:?}", dir.display(), run.stderr);
        assert!(run.stdout.is_none());
    }
    assert_eq!(fs::read(&kept).expect("kept"), b"the user's file");
    assert_eq!(
        tree(&sandbox.state),
        before,
        "nothing is written or cleared"
    );
}

#[test]
fn a_live_build_refuses_to_start_a_store_over_an_earlier_transfer_log_and_writes_nothing() {
    let sandbox = Sandbox::new();
    let log = sandbox
        .state
        .join("transfer-logs")
        .join(format!("{TARGET}.jsonl"));
    fs::create_dir_all(log.parent().expect("parent")).expect("dir");
    fs::write(&log, b"").expect("log");
    let before = tree(&sandbox.state);
    let ant = stand_in_ant(&sandbox.root, 0);
    let env = Fakes {
        ant: Ant::At(ant),
        ..Fakes::first_run()
    };

    // Both credentials pass the preflight, and the log refuses the build after it.
    for credentials in [["--credentials", "keychain"], ["--credentials", "ant"]] {
        let run = call(&sandbox.build_args_in_mode("live", &credentials), &env);

        assert_eq!(run.code, 1, "{credentials:?}: {:?}", run.stderr);
        assert!(run.stdout.is_none());
        assert_eq!(
            tree(&sandbox.state),
            before,
            "no store is created over the log"
        );
    }
}

#[test]
fn a_store_verifies_with_its_transfer_log_beside_it() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let log = sandbox
        .state
        .join("transfer-logs")
        .join(format!("{TARGET}.jsonl"));
    fs::create_dir_all(log.parent().expect("parent")).expect("dir");
    fs::write(&log, b"").expect("log");

    let verified = sandbox.verify();
    assert_eq!(verified.code, 0, "{:?}", verified.stderr);
}

#[test]
fn a_tampered_store_exits_5_with_fault_lines() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let objects = sandbox.target_dir().join("objects");
    let victim = fs::read_dir(&objects)
        .expect("objects")
        .next()
        .expect("a shard")
        .expect("entry")
        .path();
    let file = fs::read_dir(&victim)
        .expect("shard")
        .next()
        .expect("an object")
        .expect("entry")
        .path();
    fs::write(&file, b"tampered").expect("tamper");

    let invalid = sandbox.verify();
    assert_eq!(invalid.code, 5);
    assert_eq!(stdout_of(&invalid)["ok"], false);
    let first_notice = invalid
        .stderr
        .iter()
        .position(|line| line.starts_with("notice verify "));
    let last_fault = invalid
        .stderr
        .iter()
        .rposition(|line| line.starts_with("fault verify "));
    assert!(last_fault.is_some(), "{:?}", invalid.stderr);
    assert!(
        first_notice.is_none_or(|notice| notice > last_fault.expect("a fault")),
        "{:?}",
        invalid.stderr
    );
}

#[test]
fn check_on_a_missing_store_cannot_run_and_writes_nothing() {
    let sandbox = Sandbox::new();
    let run = call(
        &sandbox.args("check", &["--revision", &sandbox.revision]),
        &Fakes::resumed_run(),
    );
    assert_eq!(run.code, 1, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1);
    assert!(!sandbox.state.exists(), "a check on no store creates none");
}

// ---------------------------------------------------------------------------------------------------------------------
// The report command: the stored engine report of a revision, as the command that made it printed it.
// ---------------------------------------------------------------------------------------------------------------------

/// The arguments of `report`, which takes no repository, package or image.
fn report_args(sandbox: &Sandbox, revision: &str) -> Vec<String> {
    [
        "report",
        "--state",
        path(&sandbox.state),
        "--target",
        TARGET,
        "--revision",
        revision,
    ]
    .iter()
    .map(|word| (*word).to_owned())
    .collect()
}

/// `report` of `revision`, with the fake ports, which it never uses.
fn reported(sandbox: &Sandbox, revision: &str) -> Run {
    call(&report_args(sandbox, revision), &Fakes::default())
}

/// The bytes of a JSON value in canonical form: keys sorted and no whitespace, as the engine report is stored.
fn canonical(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).expect("canonical bytes")
}

#[test]
fn report_prints_the_engine_report_that_a_build_a_check_and_a_revise_each_printed() {
    let sandbox = Sandbox::new();

    let built_run = call(&sandbox.build_args(&[]), &Fakes::complete_run());
    assert_eq!(built_run.code, 0, "stderr: {:?}", built_run.stderr);
    let built_report = stdout_of(&built_run)["report"].clone();
    let stored = reported(&sandbox, &sandbox.revision);
    assert_eq!(stored.code, 0, "stderr: {:?}", stored.stderr);
    assert_eq!(stdout_of(&stored)["format"], "hypertrial-cli/1");
    assert_eq!(stdout_of(&stored)["command"], "report");
    assert!(stored.stderr.is_empty());
    assert_eq!(
        canonical(&stdout_of(&stored)["report"]),
        canonical(&built_report),
        "the build's report, read back"
    );

    let checked = call(
        &sandbox.args("check", &["--revision", &sandbox.revision]),
        &Fakes::resumed_run(),
    );
    assert_eq!(checked.code, 0, "stderr: {:?}", checked.stderr);
    let checked_report = stdout_of(&checked)["report"].clone();
    let stored = reported(&sandbox, &sandbox.revision);
    assert_eq!(stored.code, 0, "stderr: {:?}", stored.stderr);
    assert_eq!(
        canonical(&stdout_of(&stored)["report"]),
        canonical(&checked_report),
        "the check's report, which the head names"
    );
    assert_ne!(canonical(&checked_report), canonical(&built_report));

    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let revised = call(
        &sandbox.args(
            "revise",
            &["--base", &sandbox.revision, "--change-dir", path(&defect)],
        ),
        &Fakes::resumed_run(),
    );
    assert_eq!(revised.code, 0, "stderr: {:?}", revised.stderr);
    let revised_report = stdout_of(&revised)["report"].clone();
    let revised_revision = revised_report["revision"].as_str().expect("revision");
    let stored = reported(&sandbox, revised_revision);
    assert_eq!(stored.code, 0, "stderr: {:?}", stored.stderr);
    assert_eq!(
        canonical(&stdout_of(&stored)["report"]),
        canonical(&revised_report),
        "the revise's report"
    );
    let base = reported(&sandbox, &sandbox.revision);
    assert_eq!(
        canonical(&stdout_of(&base)["report"]),
        canonical(&checked_report),
        "a revise moves no head of the base"
    );
    assert_eq!(sandbox.verify().code, 0);
}

#[test]
fn report_on_a_revision_with_no_report_exits_1_and_names_the_reason_until_the_build_is_resumed() {
    let sandbox = Sandbox::new();
    let stopped = call(&sandbox.build_args(&[]), &Fakes::first_run());
    assert_eq!(stopped.code, 3, "stderr: {:?}", stopped.stderr);

    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 1, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(
        run.stderr[0].starts_with("error: revision "),
        "{:?}",
        run.stderr
    );
    assert!(
        run.stderr[0].contains(&sandbox.revision),
        "{:?}",
        run.stderr
    );
    assert!(
        run.stderr[0].contains("has no report in the store: the revision has no head"),
        "{:?}",
        run.stderr
    );

    let unknown = "0".repeat(40);
    let run = reported(&sandbox, &unknown);
    assert_eq!(run.code, 1, "{:?}", run.stderr);
    assert!(run.stdout.is_none());

    let finished = call(
        &sandbox.build_args(&["--resume", "run-0001"]),
        &Fakes::resumed_run(),
    );
    assert_eq!(finished.code, 0, "stderr: {:?}", finished.stderr);
    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 0, "stderr: {:?}", run.stderr);
    assert_eq!(
        canonical(&stdout_of(&run)["report"]),
        canonical(&stdout_of(&finished)["report"])
    );
}

#[test]
fn report_writes_nothing_and_creates_no_scratch_directory() {
    let sandbox = Sandbox::new();
    let finished = call(&sandbox.build_args(&[]), &Fakes::complete_run());
    assert_eq!(finished.code, 0, "stderr: {:?}", finished.stderr);
    assert!(!sandbox.state.join("scratch").exists());
    let before = tree(&sandbox.state);

    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 0, "stderr: {:?}", run.stderr);
    assert_eq!(
        tree(&sandbox.state),
        before,
        "the state directory is unchanged, file bytes included"
    );
    assert!(!sandbox.state.join("scratch").exists());
}

#[test]
fn a_tampered_stored_report_exits_5_and_prints_nothing() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let checked = call(
        &sandbox.args("check", &["--revision", &sandbox.revision]),
        &Fakes::resumed_run(),
    );
    assert_eq!(checked.code, 0, "stderr: {:?}", checked.stderr);
    let file = tree(&sandbox.target_dir().join("reports"))
        .into_iter()
        .find_map(|(path, bytes)| bytes.map(|_| path))
        .expect("a stored report");
    fs::write(&file, b"tampered").expect("tamper");

    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 5, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(run.stderr[0].starts_with("error: "), "{:?}", run.stderr);
}

#[test]
fn a_head_that_names_a_report_which_is_not_stored_exits_5() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let checked = call(
        &sandbox.args("check", &["--revision", &sandbox.revision]),
        &Fakes::resumed_run(),
    );
    assert_eq!(checked.code, 0, "stderr: {:?}", checked.stderr);
    let file = tree(&sandbox.target_dir().join("reports"))
        .into_iter()
        .find_map(|(path, bytes)| bytes.map(|_| path))
        .expect("a stored report");
    fs::remove_file(&file).expect("remove");

    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 5, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(run.stderr[0].contains("missing"), "{:?}", run.stderr);
}

/// The network digest a revision's head names: the first word of its HEAD file.
fn head_network(sandbox: &Sandbox, revision: &str) -> String {
    let head = fs::read_to_string(
        sandbox
            .target_dir()
            .join("revisions")
            .join(revision)
            .join("HEAD"),
    )
    .expect("the head");
    head.trim().split(' ').next().expect("a network").to_owned()
}

/// Appends one line to the index of the target's first run, which the built fixture has.
fn append_index(sandbox: &Sandbox, line: &str) {
    let index = sandbox
        .target_dir()
        .join("runs")
        .join("run-0001")
        .join("index.jsonl");
    let mut text = fs::read_to_string(&index).expect("the index");
    text.push_str(line);
    text.push('\n');
    fs::write(&index, text).expect("append");
}

#[test]
fn a_head_whose_network_is_missing_exits_5() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let network = head_network(&sandbox, &sandbox.revision);
    fs::remove_file(
        sandbox
            .target_dir()
            .join("networks")
            .join(format!("{network}.json")),
    )
    .expect("remove the network");

    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 5, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
}

#[test]
fn a_head_that_names_the_network_of_another_revision_exits_5() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    write_tree(
        &sandbox.repo,
        &[("notes.txt", b"a second revision\n".to_vec())],
    );
    git(&sandbox.repo, &["add", "-A"]);
    git(
        &sandbox.repo,
        &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "second"],
    );
    let second = git(&sandbox.repo, &["rev-parse", "HEAD"]);
    let made = call(
        &sandbox.args(
            "build",
            &[
                "--revision",
                &second,
                "--model",
                MODEL,
                "--max-dollars",
                "1",
                "--model-mode",
                "replay",
            ],
        ),
        &Fakes::complete_run(),
    );
    assert_eq!(made.code, 0, "stderr: {:?}", made.stderr);
    // The first revision's head now names the second revision's network, which is stored and valid.
    let revisions = sandbox.target_dir().join("revisions");
    let head = fs::read(revisions.join(&second).join("HEAD")).expect("the second head");
    fs::write(revisions.join(&sandbox.revision).join("HEAD"), head).expect("point the head");

    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 5, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(
        run.stderr[0].contains("HEAD names a network of another revision"),
        "{:?}",
        run.stderr
    );
}

#[test]
fn a_stage_log_that_does_not_parse_exits_5_and_names_its_file() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let bytes = b"not a stage log";
    let hex = Digest::of_bytes(bytes).to_string();
    let log = sandbox
        .target_dir()
        .join("logs")
        .join(&hex[..2])
        .join(format!("{hex}.log"));
    fs::create_dir_all(log.parent().expect("a shard")).expect("the shard");
    fs::write(&log, bytes).expect("the log, under its own digest");
    append_index(
        &sandbox,
        &format!("{{\"kind\":\"stage\",\"stage\":\"bogus\",\"log\":\"{hex}\"}}"),
    );

    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 5, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(
        run.stderr[0].contains(&format!("{hex}.log")),
        "{:?}",
        run.stderr
    );
    assert!(
        run.stderr[0].contains("a stage log does not parse"),
        "{:?}",
        run.stderr
    );
}

#[test]
fn a_stage_line_that_names_no_log_exits_5_and_names_the_index() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    append_index(&sandbox, "{\"kind\":\"stage\",\"stage\":\"bogus\"}");

    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 5, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(run.stderr[0].contains("index.jsonl"), "{:?}", run.stderr);
}

/// The index file of run `run` of the target.
fn index_of(sandbox: &Sandbox, run: &str) -> PathBuf {
    sandbox
        .target_dir()
        .join("runs")
        .join(run)
        .join("index.jsonl")
}

/// Commits a second file to the repository and returns the commit.
fn second_revision(sandbox: &Sandbox) -> String {
    write_tree(
        &sandbox.repo,
        &[("notes.txt", b"a second revision\n".to_vec())],
    );
    git(&sandbox.repo, &["add", "-A"]);
    git(
        &sandbox.repo,
        &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "second"],
    );
    git(&sandbox.repo, &["rev-parse", "HEAD"])
}

/// The index lines of run `run`, with each line that `edit` changes replaced by its result. `edit` returns `None` for a
/// line that stays as it is.
fn edit_index(sandbox: &Sandbox, run: &str, mut edit: impl FnMut(&str) -> Option<String>) -> usize {
    let index = index_of(sandbox, run);
    let text = fs::read_to_string(&index).expect("the index");
    let mut edited = 0;
    let lines: Vec<String> = text
        .lines()
        .map(|line| match edit(line) {
            Some(replacement) => {
                edited += 1;
                replacement
            }
            None => line.to_owned(),
        })
        .collect();
    fs::write(&index, lines.join("\n") + "\n").expect("write the index");
    edited
}

#[test]
fn a_build_head_whose_run_has_no_complete_entry_exits_1() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let removed = edit_index(&sandbox, "run-0001", |line| {
        line.contains("\"kind\":\"complete\"").then(String::new)
    });
    assert_eq!(removed, 1, "the complete entry was removed");
    // The lines are left empty rather than dropped, so remove the empty line the edit leaves.
    let index = index_of(&sandbox, "run-0001");
    let text = fs::read_to_string(&index).expect("the index");
    fs::write(
        &index,
        text.lines()
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .expect("write the index");

    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 1, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(
        run.stderr[0].contains("has not completed"),
        "{:?}",
        run.stderr
    );
}

#[test]
fn a_complete_entry_with_no_manifest_digest_exits_5() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let edited = edit_index(&sandbox, "run-0001", |line| {
        if !line.contains("\"kind\":\"complete\"") {
            return None;
        }
        let mut entry: Value = serde_json::from_str(line).expect("a complete entry");
        entry.as_object_mut().expect("an object").remove("manifest");
        Some(entry.to_string())
    });
    assert_eq!(edited, 1);

    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 5, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(
        run.stderr[0].contains("names no manifest digest"),
        "{:?}",
        run.stderr
    );
}

#[test]
fn a_torn_complete_entry_after_the_head_moved_exits_1_and_changes_nothing() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    // The crash tore the complete entry after the head moved: its last line is partial and unterminated.
    let index = index_of(&sandbox, "run-0001");
    let text = fs::read_to_string(&index).expect("the index");
    let body = text.strip_suffix('\n').expect("a terminated index");
    let (rest, last) = body.rsplit_once('\n').expect("more than one line");
    assert!(last.contains("\"kind\":\"complete\""), "{last}");
    fs::write(&index, format!("{rest}\n{}", &last[..last.len() / 2])).expect("the torn index");
    let before = tree(&sandbox.state);

    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 1, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(
        run.stderr[0].contains("has not completed"),
        "{:?}",
        run.stderr
    );
    assert_eq!(tree(&sandbox.state), before, "report writes nothing");
}

/// Forges the manifest that run-0001's complete entry names: `edit` changes it, the edited manifest is stored under its own
/// digest, and the complete entry is rewritten to name that digest. The run's other entries are left as they are.
fn forge_manifest(sandbox: &Sandbox, edit: impl Fn(&mut Value)) {
    edit_index(sandbox, "run-0001", |line| {
        if !line.contains("\"kind\":\"complete\"") {
            return None;
        }
        let mut entry: Value = serde_json::from_str(line).expect("a complete entry");
        let manifest = entry["manifest"]
            .as_str()
            .expect("a manifest digest")
            .to_owned();
        let stored = sandbox
            .target_dir()
            .join("logs")
            .join(&manifest[..2])
            .join(format!("{manifest}.log"));
        let mut value: Value =
            serde_json::from_slice(&fs::read(&stored).expect("the manifest")).expect("a manifest");
        edit(&mut value);
        let forged = serde_json::to_vec(&value).expect("canonical bytes");
        let digest = Digest::of_bytes(&forged).to_string();
        let file = sandbox
            .target_dir()
            .join("logs")
            .join(&digest[..2])
            .join(format!("{digest}.log"));
        fs::create_dir_all(file.parent().expect("a shard")).expect("the shard");
        fs::write(&file, &forged).expect("the forged manifest");
        entry["manifest"] = json!(digest);
        Some(entry.to_string())
    });
}

/// `report` on the built revision exits 5 with one error line that names `reason`, and prints nothing.
fn assert_manifest_fault(sandbox: &Sandbox, reason: &str) {
    let run = reported(sandbox, &sandbox.revision);
    assert_eq!(run.code, 5, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(run.stderr[0].contains(reason), "{:?}", run.stderr);
}

#[test]
fn a_run_manifest_that_names_another_revision_exits_5() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    forge_manifest(&sandbox, |value| value["revision"] = json!("1".repeat(40)));
    assert_manifest_fault(&sandbox, "names another revision than the head's");
}

#[test]
fn a_run_manifest_that_names_another_network_exits_5() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    forge_manifest(&sandbox, |value| value["network"] = json!("2".repeat(64)));
    assert_manifest_fault(&sandbox, "names another network than the head's");
}

#[test]
fn a_run_manifest_that_names_another_run_exits_5() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    forge_manifest(&sandbox, |value| value["run"] = json!("run-0002"));
    assert_manifest_fault(&sandbox, "names another run");
}

#[test]
fn a_stage_line_that_names_no_stage_exits_5_and_names_the_index() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    append_index(
        &sandbox,
        "{\"kind\":\"stage\",\"log\":\"not checked first\"}",
    );

    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 5, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(run.stderr[0].contains("index.jsonl"), "{:?}", run.stderr);
    assert!(run.stderr[0].contains("names no stage"), "{:?}", run.stderr);
}

#[test]
fn a_run_index_line_that_is_not_an_object_exits_5_and_names_the_index() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    append_index(&sandbox, "not json at all");

    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 5, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(run.stderr[0].contains("index.jsonl"), "{:?}", run.stderr);
    assert!(
        run.stderr[0].contains("not a JSON object"),
        "{:?}",
        run.stderr
    );
}

#[test]
fn a_stage_named_twice_in_the_run_index_exits_5() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let stage_line = fs::read_to_string(index_of(&sandbox, "run-0001"))
        .expect("the index")
        .lines()
        .find(|line| line.contains("\"kind\":\"stage\""))
        .expect("a stage line")
        .to_owned();
    append_index(&sandbox, &stage_line);

    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 5, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(run.stderr[0].contains("complete twice"), "{:?}", run.stderr);
}

/// Makes run-0001 a stopped build of a second revision, which has no head, and run-0002 a completed build of the base,
/// which is the head. Returns the completed build.
fn stopped_second_then_base(sandbox: &Sandbox) -> Run {
    let second = second_revision(sandbox);
    let stopped = call(
        &sandbox.args(
            "build",
            &[
                "--revision",
                &second,
                "--model",
                MODEL,
                "--max-dollars",
                "1",
                "--model-mode",
                "replay",
            ],
        ),
        &Fakes::first_run(),
    );
    assert_eq!(stopped.code, 3, "stderr: {:?}", stopped.stderr);
    let finished = call(&sandbox.build_args(&[]), &Fakes::complete_run());
    assert_eq!(finished.code, 0, "stderr: {:?}", finished.stderr);
    finished
}

#[test]
fn a_non_object_line_in_an_earlier_runs_index_exits_5_and_names_it() {
    let sandbox = Sandbox::new();
    stopped_second_then_base(&sandbox);
    // append_index writes to run-0001, which the lookup reads before run-0002's complete entry decides.
    append_index(&sandbox, "not json at all");
    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 5, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(run.stderr[0].contains("run-0001"), "{:?}", run.stderr);
    assert!(run.stderr[0].contains("index.jsonl"), "{:?}", run.stderr);
    assert!(
        run.stderr[0].contains("not a JSON object"),
        "{:?}",
        run.stderr
    );
}

#[test]
fn a_torn_index_in_an_earlier_run_does_not_hide_the_report() {
    let sandbox = Sandbox::new();
    let finished = stopped_second_then_base(&sandbox);
    // run-0001 is a stopped build of the second revision: it has no head, and its index is left with a torn last line.
    let index = index_of(&sandbox, "run-0001");
    let text = fs::read_to_string(&index).expect("the index");
    fs::write(&index, text.trim_end_matches('\n')).expect("the torn index");
    assert_eq!(sandbox.verify().code, 0, "a torn tail is a notice");

    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 0, "stderr: {:?}", run.stderr);
    assert_eq!(
        canonical(&stdout_of(&run)["report"]),
        canonical(&stdout_of(&finished)["report"]),
        "the base's report, found past the torn run"
    );
}

#[test]
fn report_on_no_store_or_on_a_store_held_by_a_writer_exits_1_and_writes_nothing() {
    let sandbox = Sandbox::new();
    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 1, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert!(!sandbox.state.exists(), "a report on no store creates none");
    let malformed = reported(&sandbox, "abc");
    assert_eq!(malformed.code, 1, "{:?}", malformed.stderr);
    assert!(
        malformed.stderr[0].starts_with("error: --revision \"abc\": "),
        "{:?}",
        malformed.stderr
    );

    built(&sandbox);
    let writer = Store::open(&sandbox.state, TARGET).expect("a writer");
    let before = tree(&sandbox.state);
    let run = reported(&sandbox, &sandbox.revision);
    assert_eq!(run.code, 1, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(run.stderr[0].contains("open elsewhere"), "{:?}", run.stderr);
    drop(writer);
    assert_eq!(tree(&sandbox.state), before);
}

// ---------------------------------------------------------------------------------------------------------------------
// The credentials of a live build: the flags, the preflight of `ant`, and the sign-in at the first call.
// ---------------------------------------------------------------------------------------------------------------------

/// A stand-in `ant` at an absolute path in `dir`, whose body is `lines` after the shebang. Each run appends its arguments as
/// one line to `runs.txt` in `dir`. It is a shell script, never the real `ant`.
fn write_stand_in(dir: &Path, lines: &str) -> PathBuf {
    let program = dir.join("ant-stand-in");
    let runs = dir.join("runs.txt");
    let script = format!(
        "#!/bin/sh\necho \"run $*\" >> '{}'\n{lines}",
        runs.display()
    );
    fs::write(&program, script).expect("stand-in");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("executable");
    program
}

/// A stand-in `ant` that prints nothing and exits with `status`, so the sign-in cannot be read.
fn stand_in_ant(dir: &Path, status: u8) -> PathBuf {
    write_stand_in(dir, &format!("exit {status}\n"))
}

/// A stand-in `ant` that prints `token` and exits 0, as a signed-in `ant` does.
fn stand_in_token(dir: &Path, token: &str) -> PathBuf {
    write_stand_in(dir, &format!("echo {token}\nexit 0\n"))
}

/// A loopback stand-in for the Messages API. The first requests get the statuses in `first`, in order: a 429 gets a rate-limit
/// body and a zero `retry-after`. Every later request gets `reply` in the Messages shape, streamed as an event stream, with
/// 200. The stub records the
/// `authorization` header of each request it answers. It binds 127.0.0.1 only.
struct StubAnthropic {
    url: String,
    authorizations: Arc<Mutex<Vec<String>>>,
    halt: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl StubAnthropic {
    fn start(reply: &Value, first: &[u16]) -> Self {
        let body = event_stream(&json!({
            "id": "msg_stub",
            "type": "message",
            "model": MODEL,
            "content": [{"type": "text", "text": reply.to_string()}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 3, "output_tokens": 1},
        }));
        Self::serve_body(body, first)
    }

    /// A stub for an OpenAI call: every answer is a Responses event stream that completes with `reply` as its text. The
    /// requests are recorded by their `authorization` header, as the Claude stub records them.
    fn start_openai(reply: &Value, first: &[u16]) -> Self {
        let response = json!({
            "id": "resp_stub",
            "object": "response",
            "model": OPENAI_MODEL,
            "status": "completed",
            "service_tier": "default",
            "output": [{
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": reply.to_string()}],
            }],
            "usage": {"input_tokens": 3, "output_tokens": 1},
        });
        let body = format!(
            "event: response.completed\ndata: {}\n\n",
            json!({"type": "response.completed", "response": response})
        );
        Self::serve_body(body, first)
    }

    fn start_checks_and_reviews() -> Self {
        Self::serve_body("fixture-checks-and-reviews".to_owned(), &[])
    }

    fn serve_body(body: String, first: &[u16]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        listener.set_nonblocking(true).expect("non-blocking");
        let url = format!("http://{}", listener.local_addr().expect("address"));
        let mut plan: Vec<(u16, String)> = first
            .iter()
            .map(|&status| (status, RATE_LIMITED.to_owned()))
            .collect();
        let authorizations = Arc::new(Mutex::new(Vec::new()));
        let halt = Arc::new(AtomicBool::new(false));
        let (seen, stop) = (Arc::clone(&authorizations), Arc::clone(&halt));
        let thread = thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let (status, answer) = if plan.is_empty() {
                            (200, body.clone())
                        } else {
                            plan.remove(0)
                        };
                        serve(stream, status, &answer, &seen);
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            url,
            authorizations,
            halt,
            thread: Some(thread),
        }
    }

    /// The `authorization` header of each request the stub answered, in order.
    fn authorizations(&self) -> Vec<String> {
        self.authorizations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for StubAnthropic {
    fn drop(&mut self) {
        self.halt.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The event stream a streamed Messages reply to `message` has, for a message with one text block: the text comes in one
/// delta, and `message_delta` carries the usage. Only the events the model crate reads are written.
fn event_stream(message: &Value) -> String {
    let mut start = message.clone();
    start["content"] = json!([]);
    start["stop_reason"] = Value::Null;
    let events = [
        (
            "message_start",
            json!({"type": "message_start", "message": start}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": message["content"][0]["text"]}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        (
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": message["stop_reason"]}, "usage": message["usage"]}),
        ),
        ("message_stop", json!({"type": "message_stop"})),
    ];
    events
        .iter()
        .map(|(name, data)| format!("event: {name}\ndata: {data}\n\n"))
        .collect()
}

/// The body of a rate-limit reply: the provider's error shape.
const RATE_LIMITED: &str =
    r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#;

/// Answers one request on `stream` with `status` and `body`, after recording its `authorization` header. A 200 is an
/// event stream, as a streamed reply is, and every other status is JSON.
fn serve(mut stream: TcpStream, status: u16, body: &str, seen: &Mutex<Vec<String>>) {
    stream.set_nonblocking(false).expect("blocking");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 1024];
    let head_end = loop {
        if let Some(at) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break at + 4;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(read) => bytes.extend_from_slice(&chunk[..read]),
        }
    };
    let head = String::from_utf8_lossy(&bytes[..head_end]).into_owned();
    let length = header(&head, "content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    while bytes.len() < head_end + length {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(read) => bytes.extend_from_slice(&chunk[..read]),
        }
    }
    seen.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(header(&head, "authorization").unwrap_or_default());
    // Status zero simulates the server closing after it received the full request.
    if status == 0 {
        return;
    }
    let dynamic;
    let body = if body == "fixture-checks-and-reviews" {
        let request: Value = serde_json::from_slice(&bytes[head_end..head_end + length]).unwrap();
        let required = &request["output_config"]["format"]["schema"]["required"];
        let reply = if required
            .as_array()
            .is_some_and(|values| values.contains(&json!("reviews")))
        {
            step_approve_reply(&[1])
        } else {
            step_checks_reply(&[1])
        };
        dynamic = event_stream(&json!({"id":"msg_stub","type":"message","model":MODEL,
            "content":[{"type":"text","text":reply.to_string()}],"stop_reason":"end_turn",
            "usage":{"input_tokens":3,"output_tokens":1}}));
        dynamic.as_str()
    } else {
        body
    };
    let (reason, retry_after) = match status {
        429 => ("Too Many Requests", "retry-after: 0\r\n"),
        _ => ("OK", ""),
    };
    let content_type = if status == 200 {
        "text/event-stream"
    } else {
        "application/json"
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: {content_type}\r\n{retry_after}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

/// The value of header `name` in `head`, matched without case.
fn header(head: &str, name: &str) -> Option<String> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_owned())
    })
}

/// The argument lines the stand-in has recorded, one per run.
fn stand_in_runs(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("runs.txt"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_credential_flags_are_usage_errors_outside_their_combinations() {
    let sandbox = Sandbox::new();
    let cases: [(&str, &[&str]); 9] = [
        // A live build names its credential.
        ("live", &[]),
        ("live", &["--ant-profile", "console"]),
        ("live", &["--credentials"]),
        ("live", &["--credentials", "password"]),
        // A profile is for `ant` only, and a name must not be empty.
        (
            "live",
            &["--credentials", "keychain", "--ant-profile", "console"],
        ),
        ("live", &["--credentials", "ant", "--ant-profile", ""]),
        // A credential is for live mode only, by default or in replay.
        ("replay", &["--credentials", "ant"]),
        ("replay", &["--credentials", "keychain"]),
        ("replay", &["--ant-profile", "console"]),
    ];
    for (mode, extra) in cases {
        let run = call(&sandbox.build_args_in_mode(mode, extra), &Fakes::default());
        assert_eq!(run.code, 2, "{mode} {extra:?}: {:?}", run.stderr);
        assert!(run.stdout.is_none(), "{mode} {extra:?}");
        assert_eq!(run.stderr.len(), 1, "{mode} {extra:?}");
        assert!(run.stderr[0].starts_with("error: "), "{mode} {extra:?}");
    }
    let default_mode = call(
        &sandbox.build_args(&["--credentials", "ant"]),
        &Fakes::default(),
    );
    assert_eq!(default_mode.code, 2, "{:?}", default_mode.stderr);
    assert!(!sandbox.state.exists(), "a usage error creates nothing");
}

#[test]
fn a_missing_ant_or_an_invalid_profile_is_exit_1_and_writes_nothing() {
    let sandbox = Sandbox::new();
    let ant = stand_in_ant(&sandbox.root, 0);
    let cases = [
        (Fakes::default(), vec!["--credentials", "ant"]),
        (
            Fakes {
                ant: Ant::At(ant.clone()),
                ..Fakes::default()
            },
            vec!["--credentials", "ant", "--ant-profile", "-console"],
        ),
        (
            Fakes {
                ant: Ant::At(ant),
                ..Fakes::default()
            },
            vec!["--credentials", "ant", "--ant-profile", "my console"],
        ),
    ];
    for (env, extra) in cases {
        let run = call(&sandbox.build_args_in_mode("live", &extra), &env);
        assert_eq!(run.code, 1, "{extra:?}: {:?}", run.stderr);
        assert!(run.stdout.is_none(), "{extra:?}");
        assert_eq!(run.stderr.len(), 1, "{extra:?}");
        assert!(
            run.stderr[0].starts_with("error: the ant sign-in cannot be used: "),
            "{extra:?}: {:?}",
            run.stderr
        );
    }
    assert!(
        !sandbox.state.exists(),
        "nothing is created before the sign-in is found"
    );
    assert!(stand_in_runs(&sandbox.root).is_empty(), "ant never ran");
}

#[test]
fn a_live_build_whose_ant_cannot_sign_in_stops_at_its_first_call_with_the_hint_and_sends_nothing() {
    let sandbox = Sandbox::new();
    let stub = StubAnthropic::start(&stated_reply(), &[]);
    let ant = stand_in_ant(&sandbox.root, 1);
    let env = Fakes {
        ant: Ant::At(ant),
        stub_url: Some(stub.url.clone()),
        ..Fakes::default()
    };

    let run = call(
        &sandbox.build_args_in_mode(
            "live",
            &["--credentials", "ant", "--ant-profile", "console"],
        ),
        &env,
    );

    assert_eq!(run.code, 3, "{:?}", run.stderr);
    assert_eq!(run.stderr.len(), 3, "{:?}", run.stderr);
    assert_eq!(
        run.stderr[0],
        "stopped claims-stated: call call-run-0001-1 was not sent: its sign-in could not be read; resume with --resume run-0001 --model-mode live --credentials ant --ant-profile console",
        "the stop names the call as not sent, and says why"
    );
    assert!(
        run.stderr[1]
            .starts_with("cause: `ant auth print-credentials --access-token` exited with status 1"),
        "the cause is the credential error's own message: {:?}",
        run.stderr
    );
    assert!(
        run.stderr[2].starts_with("hint: could not read the ant sign-in: run `ant auth login`")
            && run.stderr[2].ends_with(
                "then resume with --resume run-0001 --model-mode live --credentials ant --ant-profile console"
            ),
        "{:?}",
        run.stderr
    );
    let report = &stdout_of(&run)["report"];
    assert_eq!(report["error"]["stage"], "claims-stated");
    assert_eq!(report["error"]["spent"], "0.000000", "nothing was charged");
    assert_eq!(
        stand_in_runs(&sandbox.root),
        ["run auth print-credentials --access-token --profile console"],
        "the sign-in ran once, at the call, for the named profile"
    );
    assert!(
        stub.authorizations().is_empty(),
        "no request reached the stub"
    );
}

/// The token the stand-in prints in the success test. It is fake, and it has the shape the model crate accepts.
const TOKEN: &str = "stub-ant-token-0123456789abcdef";

#[test]
fn a_connection_closed_after_dispatch_holds_a_reopened_build_without_another_send() {
    let sandbox = Sandbox::new();
    let stub = StubAnthropic::start(&stated_reply(), &[0]);
    let env = Fakes {
        ant: Ant::At(stand_in_token(&sandbox.root, TOKEN)),
        stub_url: Some(stub.url.clone()),
        ..Fakes::default()
    };
    let first = call(
        &sandbox.build_args_in_mode("live", &["--credentials", "ant"]),
        &env,
    );
    assert_ne!(
        first.code, 0,
        "a dropped response cannot complete the build"
    );
    assert_eq!(
        stub.authorizations().len(),
        1,
        "the server received the request"
    );
    let resumed = call(
        &sandbox.build_args_in_mode("live", &["--credentials", "ant", "--resume", "run-0001"]),
        &env,
    );
    assert_ne!(
        resumed.code, 0,
        "an uncertain charge requires reconciliation"
    );
    assert_eq!(
        stub.authorizations().len(),
        1,
        "resume cannot send the same paid request again"
    );
}

#[test]
fn a_live_ant_build_sends_the_token_as_a_bearer_header_and_its_first_reply_is_accepted() {
    let sandbox = Sandbox::new();
    let stub = StubAnthropic::start(&stated_reply(), &[]);
    let ant = stand_in_token(&sandbox.root, TOKEN);
    let env = Fakes {
        ant: Ant::At(ant),
        stub_url: Some(stub.url.clone()),
        ..Fakes::default()
    };

    let run = call(
        &sandbox.build_args_in_mode(
            "live",
            &["--credentials", "ant", "--ant-profile", "console"],
        ),
        &env,
    );

    // The stub answers every call with the stated claim. The first three calls ask for a `claims` reply, which that reply
    // satisfies. The fourth call, obligations, asks for an `obligations` reply. The stub's reply lacks that key, so the
    // gateway's reply-schema check rejects it and the call fails. So the build stops at obligations, and the sign-in
    // worked for every call before it.
    assert_eq!(run.code, 3, "{:?}", run.stderr);
    assert_eq!(
        run.stderr.len(),
        1,
        "no cause or sign-in hint, since the sign-in worked: {:?}",
        run.stderr
    );
    let report = &stdout_of(&run)["report"];
    assert_eq!(report["error"]["stage"], "obligations", "{report}");
    assert!(
        report["error"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.starts_with("call ")),
        "{report}"
    );
    assert_ne!(
        report["error"]["spent"], "0.000000",
        "the stub's calls were charged"
    );
    let authorizations = stub.authorizations();
    assert!(!authorizations.is_empty(), "the stub saw the calls");
    assert!(
        authorizations
            .iter()
            .all(|value| value == &format!("Bearer {TOKEN}")),
        "{authorizations:?}"
    );
    assert!(
        stand_in_runs(&sandbox.root)
            .iter()
            .all(|line| line == "run auth print-credentials --access-token --profile console"),
        "{:?}",
        stand_in_runs(&sandbox.root)
    );
}

#[test]
fn client_errors_with_unknown_charge_hold_after_reopen() {
    for status in [400, 401] {
        let sandbox = Sandbox::new();
        let stub = StubAnthropic::start(&stated_reply(), &[status]);
        let env = Fakes {
            ant: Ant::At(stand_in_token(&sandbox.root, TOKEN)),
            stub_url: Some(stub.url.clone()),
            ..Fakes::default()
        };
        let first = call(
            &sandbox.build_args_in_mode("live", &["--credentials", "ant"]),
            &env,
        );
        assert_ne!(first.code, 0, "{status}: {:?}", first.stderr);
        assert_eq!(stub.authorizations().len(), 1);
        let resumed = call(
            &sandbox.build_args_in_mode("live", &["--credentials", "ant", "--resume", "run-0001"]),
            &env,
        );
        assert_ne!(resumed.code, 0, "{status}: {:?}", resumed.stderr);
        assert_eq!(
            stub.authorizations().len(),
            1,
            "status {status} has uncertain billing"
        );
    }
}

#[test]
fn repeated_connections_refused_before_sending_allow_explicit_resume() {
    let sandbox = Sandbox::new();
    let ant = stand_in_token(&sandbox.root, TOKEN);
    let down = Fakes {
        ant: Ant::At(ant.clone()),
        ..Fakes::default()
    };
    let first = call(
        &sandbox.build_args_in_mode("live", &["--credentials", "ant"]),
        &down,
    );
    assert_ne!(first.code, 0, "{:?}", first.stderr);
    for _ in 0..2 {
        let stopped = call(
            &sandbox.build_args_in_mode("live", &["--credentials", "ant", "--resume", "run-0001"]),
            &down,
        );
        assert_ne!(stopped.code, 0, "{:?}", stopped.stderr);
    }
    let stub = StubAnthropic::start(&stated_reply(), &[]);
    let up = Fakes {
        ant: Ant::At(ant),
        stub_url: Some(stub.url.clone()),
        ..Fakes::default()
    };
    let resumed = call(
        &sandbox.build_args_in_mode("live", &["--credentials", "ant", "--resume", "run-0001"]),
        &up,
    );
    assert!(
        !stub.authorizations().is_empty(),
        "a known pre-send failure must permit retry: {:?}",
        resumed.stderr
    );
    assert_ne!(
        stdout_of(&resumed)["report"]["error"]["stage"],
        "claims-stated"
    );
}

#[test]
fn rate_limit_and_overload_hold_claude_without_an_automatic_or_resumed_send() {
    for status in [429, 503] {
        let sandbox = Sandbox::new();
        let stub = StubAnthropic::start(&stated_reply(), &[status]);
        let env = Fakes {
            ant: Ant::At(stand_in_token(&sandbox.root, TOKEN)),
            stub_url: Some(stub.url.clone()),
            ..Fakes::default()
        };
        let first = call(
            &sandbox.build_args_in_mode("live", &["--credentials", "ant"]),
            &env,
        );
        assert_ne!(first.code, 0, "{status}: {:?}", first.stderr);
        assert_eq!(
            stub.authorizations().len(),
            1,
            "status {status} must not trigger a retry"
        );
        let resumed = call(
            &sandbox.build_args_in_mode("live", &["--credentials", "ant", "--resume", "run-0001"]),
            &env,
        );
        assert_ne!(resumed.code, 0, "{status}: {:?}", resumed.stderr);
        assert_eq!(
            stub.authorizations().len(),
            1,
            "status {status} must hold a resumed call"
        );
    }
}

#[test]
fn a_sign_in_stop_resumed_with_a_working_sign_in_sends_the_call_and_goes_past_the_stop() {
    let sandbox = Sandbox::new();
    let stub = StubAnthropic::start(&stated_reply(), &[]);
    let ant = stand_in_ant(&sandbox.root, 1);
    let env = Fakes {
        ant: Ant::At(ant),
        stub_url: Some(stub.url.clone()),
        ..Fakes::default()
    };
    let first = call(
        &sandbox.build_args_in_mode(
            "live",
            &["--credentials", "ant", "--ant-profile", "console"],
        ),
        &env,
    );
    assert_eq!(first.code, 3, "{:?}", first.stderr);
    assert!(stub.authorizations().is_empty(), "no request was sent");

    // The sign-in works now. The resume asks the stage again, under a new call identifier.
    let ant = stand_in_token(&sandbox.root, TOKEN);
    let env = Fakes {
        ant: Ant::At(ant),
        stub_url: Some(stub.url.clone()),
        ..Fakes::default()
    };
    let resumed = call(
        &sandbox.build_args_in_mode(
            "live",
            &[
                "--resume",
                "run-0001",
                "--credentials",
                "ant",
                "--ant-profile",
                "console",
            ],
        ),
        &env,
    );

    assert!(
        !resumed
            .stderr
            .iter()
            .any(|line| line.starts_with("cause:") || line.starts_with("hint:")),
        "a resume with a working sign-in prints no sign-in cause or hint: {:?}",
        resumed.stderr
    );
    let authorizations = stub.authorizations();
    assert!(
        !authorizations.is_empty(),
        "the resumed build sent a request"
    );
    assert!(
        authorizations
            .iter()
            .all(|header| header == &format!("Bearer {TOKEN}")),
        "every request the resumed build sent carried the token: {authorizations:?}"
    );
    let report = &stdout_of(&resumed)["report"];
    assert_ne!(
        report["error"]["stage"], "claims-stated",
        "the resumed build went past the sign-in stop: {report}"
    );
}

#[test]
fn a_live_ant_build_whose_sign_in_is_rejected_prints_the_cause_and_the_hint_and_the_call_was_sent()
{
    let sandbox = Sandbox::new();
    // The stub refuses the first request with 401 after dispatch. Its cost remains reserved until reconciled.
    let stub = StubAnthropic::start(&stated_reply(), &[401]);
    let ant = stand_in_token(&sandbox.root, TOKEN);
    let env = Fakes {
        ant: Ant::At(ant),
        stub_url: Some(stub.url.clone()),
        ..Fakes::default()
    };

    let run = call(
        &sandbox.build_args_in_mode(
            "live",
            &["--credentials", "ant", "--ant-profile", "console"],
        ),
        &env,
    );

    assert_eq!(run.code, 3, "{:?}", run.stderr);
    assert_eq!(run.stderr.len(), 3, "{:?}", run.stderr);
    assert!(
        run.stderr[0]
            .starts_with("stopped claims-stated: call call-run-0001-1 has an unresolved charge; reconcile the transfer log before resuming; resume with"),
        "{:?}",
        run.stderr
    );
    assert_eq!(
        run.stderr[1],
        "cause: the API rejected the sign-in (status 401)"
    );
    assert!(
        run.stderr[2].starts_with("hint: the API rejected the ant sign-in: run `ant auth login`, then resume with")
            && run.stderr[2].ends_with(
                "then resume with --resume run-0001 --model-mode live --credentials ant --ant-profile console"
            ),
        "{:?}",
        run.stderr
    );
    let report = &stdout_of(&run)["report"];
    assert_eq!(report["error"]["stage"], "claims-stated");
    assert_ne!(
        report["error"]["spent"], "0.000000",
        "the sent request has an unresolved cost reservation"
    );
    assert_eq!(
        stub.authorizations(),
        [format!("Bearer {TOKEN}")],
        "the rejected request was sent once"
    );
}

#[test]
fn a_live_keychain_build_whose_key_is_rejected_prints_the_cause_without_the_ant_hint() {
    let sandbox = Sandbox::new();
    let stub = StubAnthropic::start(&stated_reply(), &[401]);
    let env = Fakes {
        stub_url: Some(stub.url.clone()),
        ..Fakes::default()
    };

    let run = call(
        &sandbox.build_args_in_mode("live", &["--credentials", "keychain"]),
        &env,
    );

    assert_eq!(run.code, 3, "{:?}", run.stderr);
    assert_eq!(run.stderr.len(), 2, "{:?}", run.stderr);
    assert!(
        run.stderr[0]
            .starts_with("stopped claims-stated: call call-run-0001-1 has an unresolved charge; reconcile the transfer log before resuming; resume with")
            && run.stderr[0].ends_with("--model-mode live --credentials keychain"),
        "{:?}",
        run.stderr
    );
    assert_eq!(
        run.stderr[1],
        "cause: the API rejected the key (status 401)"
    );
}

#[test]
fn a_live_keychain_build_reads_its_key_once_before_the_store_is_created() {
    let sandbox = Sandbox::new();
    let secrets = Arc::new(FakeStore::holding(FAKE_KEY));
    let env = Fakes {
        secrets: Some(Arc::clone(&secrets)),
        ..Fakes::first_run()
    };

    let run = call(
        &sandbox.build_args_in_mode("live", &["--credentials", "keychain"]),
        &env,
    );

    assert_eq!(run.code, 3, "{:?}", run.stderr);
    assert_eq!(secrets.reads(), 1, "the key is read once, at preflight");
    assert_eq!(
        *env.store_existed_at_read
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
        Some(false),
        "the key is read before the target's store is created"
    );
}

#[test]
fn a_missing_keychain_key_is_refused_at_preflight_and_leaves_nothing_behind() {
    let sandbox = Sandbox::new();
    let secrets = Arc::new(FakeStore::empty());
    let env = Fakes {
        secrets: Some(Arc::clone(&secrets)),
        ..Fakes::first_run()
    };

    let run = call(
        &sandbox.build_args_in_mode("live", &["--credentials", "keychain"]),
        &env,
    );

    assert_eq!(run.code, 1, "{:?}", run.stderr);
    assert_eq!(
        run.stderr,
        vec![
            "error: the API key: no API key is set in the macOS Keychain item org.hypertrial.anthropic / api-key"
        ]
    );
    assert_eq!(secrets.reads(), 1, "the key is read once, at preflight");
    assert!(
        !sandbox.state.exists(),
        "a missing key leaves nothing behind"
    );
}

#[test]
fn a_live_build_that_loses_the_runner_names_the_flags_its_resume_must_give() {
    let sandbox = Sandbox::new();
    let down = Fakes {
        outage_at: Some(1),
        ..Fakes::complete_run()
    };

    let stopped = call(
        &sandbox.build_args_in_mode("live", &["--credentials", "keychain"]),
        &down,
    );

    assert_eq!(stopped.code, 4, "{:?}", stopped.stderr);
    assert!(stopped.stdout.is_none(), "no report on stdout");
    assert_eq!(stopped.stderr.len(), 1, "{:?}", stopped.stderr);
    assert!(
        stopped.stderr[0].starts_with("error: runner unavailable: the fixture runner is down")
            && stopped.stderr[0].ends_with(
                "; resume with --resume run-0001 --model-mode live --credentials keychain"
            ),
        "{:?}",
        stopped.stderr
    );
}

#[test]
fn a_runner_that_is_down_is_exit_4_before_the_ant_sign_in_is_looked_up() {
    let sandbox = Sandbox::new();
    let env = Fakes {
        gate: Some("the Docker CLI is not installed".to_owned()),
        ant: Ant::Missing,
        ..Fakes::default()
    };

    let run = call(
        &sandbox.build_args_in_mode("live", &["--credentials", "ant"]),
        &env,
    );

    assert_eq!(run.code, 4, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(
        run.stderr,
        vec!["error: runner unavailable: the Docker CLI is not installed".to_owned()]
    );
    assert!(!sandbox.state.exists(), "nothing is created at the gate");
}

#[test]
fn a_live_keychain_build_stop_names_the_flags_a_resume_must_give_again() {
    let sandbox = Sandbox::new();

    let run = call(
        &sandbox.build_args_in_mode("live", &["--credentials", "keychain"]),
        &Fakes::first_run(),
    );

    assert_eq!(run.code, 3, "{:?}", run.stderr);
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(
        run.stderr[0]
            .ends_with("; resume with --resume run-0001 --model-mode live --credentials keychain"),
        "{:?}",
        run.stderr
    );
}

// ---------------------------------------------------------------------------------------------------------------------
// The binary: usage, the version and the refusals that happen before any port is touched.
// ---------------------------------------------------------------------------------------------------------------------

fn binary(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hypertrial"))
        .args(args)
        .output()
        .expect("run hypertrial")
}

fn stderr_lines(output: &Output) -> Vec<String> {
    String::from_utf8(output.stderr.clone())
        .expect("utf-8")
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn version_is_a_bare_command() {
    for args in [vec!["version"], vec!["--version", "--json"]] {
        let output = binary(&args);
        assert_eq!(output.status.code(), Some(0), "{args:?}");
        let value: Value = serde_json::from_slice(&output.stdout).expect("json");
        assert_eq!(value["name"], "hypertrial");
    }
    let extra = binary(&["version", "--json"]);
    assert_eq!(extra.status.code(), Some(2));
    assert!(extra.stdout.is_empty());
}

#[test]
fn usage_errors_exit_two_with_nothing_on_stdout() {
    let sandbox = Sandbox::new();
    let revise_both = sandbox.args(
        "revise",
        &[
            "--base",
            &sandbox.revision,
            "--change-dir",
            "/nowhere",
            "--change-commit",
            &sandbox.revision,
        ],
    );
    let cases: Vec<Vec<String>> = vec![
        vec!["build".to_owned()],
        sandbox.build_args(&["--grow"]),
        revise_both,
        sandbox.args(
            "revise",
            &[
                "--base",
                &sandbox.revision,
                "--change-dir",
                "/nowhere",
                "--max-dollars",
                "1",
            ],
        ),
        vec!["report".to_owned()],
        vec![
            "report".to_owned(),
            "--state".to_owned(),
            path(&sandbox.state).to_owned(),
            "--target".to_owned(),
            TARGET.to_owned(),
        ],
        vec![
            "report".to_owned(),
            "--state".to_owned(),
            path(&sandbox.state).to_owned(),
            "--target".to_owned(),
            "../escape".to_owned(),
            "--revision".to_owned(),
            sandbox.revision.clone(),
        ],
        vec![
            "report".to_owned(),
            "--state".to_owned(),
            path(&sandbox.state).to_owned(),
            "--target".to_owned(),
            TARGET.to_owned(),
            "--revision".to_owned(),
            sandbox.revision.clone(),
            "--revision".to_owned(),
            sandbox.revision.clone(),
        ],
        vec![
            "report".to_owned(),
            "--state".to_owned(),
            path(&sandbox.state).to_owned(),
            "--target".to_owned(),
            TARGET.to_owned(),
            "--revision".to_owned(),
            String::new(),
        ],
        vec!["bogus".to_owned()],
    ];
    for args in cases {
        let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = binary(&borrowed);
        assert_eq!(output.status.code(), Some(2), "args {args:?}");
        assert!(output.stdout.is_empty(), "args {args:?}");
        let lines = stderr_lines(&output);
        assert_eq!(lines.len(), 1, "args {args:?}: {lines:?}");
        assert!(lines[0].starts_with("error: "), "args {args:?}: {lines:?}");
    }
    assert!(
        String::from_utf8_lossy(&binary(&["report"]).stderr).contains("usage: hypertrial report")
    );
    assert!(!sandbox.state.exists());
}

#[test]
fn a_live_build_refuses_a_missing_or_zero_budget_model_or_credential_before_anything_is_read_or_written()
 {
    let sandbox = Sandbox::new();
    // A live build with every required piece, so that removing exactly one piece is the only fault in each case.
    let base = sandbox.build_args_in_mode("live", &["--credentials", "keychain"]);
    let without = |flag: &str| {
        let mut words = base.clone();
        let at = words.iter().position(|word| word == flag).expect("flag");
        words.drain(at..at + 2);
        words
    };
    let mut zero = base.clone();
    let at = zero
        .iter()
        .position(|word| word == "--max-dollars")
        .expect("flag");
    zero[at + 1] = "0".to_owned();
    let cases = [
        (
            without("--max-dollars"),
            "error: --max-dollars is required;",
        ),
        (zero, "error: --max-dollars must be above zero;"),
        (without("--model"), "error: --model is required;"),
        (
            without("--credentials"),
            "error: --model-mode live needs --credentials keychain or ant;",
        ),
    ];
    for (args, expected) in cases {
        let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = binary(&borrowed);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        let stderr = stderr_lines(&output);
        assert_eq!(stderr.len(), 1, "{args:?}: {stderr:?}");
        assert!(stderr[0].starts_with(expected), "{args:?}: {stderr:?}");
    }
    assert!(
        !sandbox.state.exists(),
        "nothing is created before the arguments are checked"
    );
}

// ---------------------------------------------------------------------------------------------------------------------
// The runner outage, the search setting and the head of a revision.

#[test]
fn an_outage_mid_build_exits_4_and_a_resume_completes_with_the_uninterrupted_network() {
    // A sandbox holds the serial lock, so the uninterrupted build is made, and its sandbox dropped, before the outage.
    let network = {
        let uninterrupted = Sandbox::new();
        let finished = call(&uninterrupted.build_args(&[]), &Fakes::complete_run());
        assert_eq!(finished.code, 0, "stderr: {:?}", finished.stderr);
        let network = stdout_of(&finished)["report"]["network"].clone();
        assert!(is_digest(&network), "{network}");
        network
    };

    // The build's one check finds the runner down, so no check result is stored, and the build stops.
    let sandbox = Sandbox::new();
    let down = Fakes {
        outage_at: Some(1),
        ..Fakes::complete_run()
    };
    let stopped = call(&sandbox.build_args(&[]), &down);
    assert_eq!(stopped.code, 4, "stderr: {:?}", stopped.stderr);
    assert!(stopped.stdout.is_none(), "no report on stdout");
    assert_eq!(stopped.stderr.len(), 1, "{:?}", stopped.stderr);
    assert!(
        stopped.stderr[0].starts_with("error: runner unavailable: the fixture runner is down"),
        "{:?}",
        stopped.stderr
    );
    assert!(
        stopped.stderr[0].ends_with("; resume with --resume run-0001"),
        "{:?}",
        stopped.stderr
    );
    assert_eq!(sandbox.verify().code, 0);

    // The resumed build runs the check that did not run, under the same identifiers, and needs no model call.
    let resumed = call(
        &sandbox.build_args(&["--resume", "run-0001"]),
        &Fakes::default(),
    );
    assert_eq!(resumed.code, 0, "stderr: {:?}", resumed.stderr);
    assert_eq!(
        stdout_of(&resumed)["report"]["network"],
        network,
        "the network is the uninterrupted build's network"
    );
    assert!(stdout_of(&resumed)["report"]["error"].is_null());
    assert_eq!(sandbox.verify().code, 0);
}

#[test]
fn a_resume_with_another_search_setting_exits_2_and_writes_nothing() {
    let sandbox = Sandbox::new();
    let stopped = call(&sandbox.build_args(&[]), &Fakes::first_run());
    assert_eq!(stopped.code, 3, "stderr: {:?}", stopped.stderr);
    let before = tree(&sandbox.state);

    let other_settings: [&[&str]; 2] = [
        &["--resume", "run-0001", "--no-search"],
        &["--resume", "run-0001", "--max-stub-runs", "5"],
    ];
    for extra in other_settings {
        let refused = call(&sandbox.build_args(extra), &Fakes::resumed_run());
        assert_eq!(refused.code, 2, "{extra:?}: stderr {:?}", refused.stderr);
        assert!(refused.stdout.is_none(), "{extra:?}");
        assert_eq!(refused.stderr.len(), 1, "{:?}", refused.stderr);
        assert!(
            refused.stderr[0].contains("was started with search on:1000"),
            "{:?}",
            refused.stderr
        );
        assert_eq!(
            tree(&sandbox.state),
            before,
            "{extra:?}: the refused resume wrote nothing"
        );
    }

    // The same setting resumes the run as before.
    let finished = call(
        &sandbox.build_args(&["--resume", "run-0001", "--max-stub-runs", "1000"]),
        &Fakes::resumed_run(),
    );
    assert_eq!(finished.code, 0, "stderr: {:?}", finished.stderr);
}

#[test]
fn a_fresh_build_over_an_existing_head_exits_1_and_writes_nothing() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let before = tree(&sandbox.state);

    let refused = call(&sandbox.build_args(&[]), &Fakes::complete_run());
    assert_eq!(refused.code, 1, "stderr: {:?}", refused.stderr);
    assert!(refused.stdout.is_none());
    assert_eq!(refused.stderr.len(), 1, "{:?}", refused.stderr);
    assert!(
        refused.stderr[0].starts_with("error: build: revision ")
            && refused.stderr[0].contains(" has head "),
        "{:?}",
        refused.stderr
    );
    assert_eq!(tree(&sandbox.state), before, "nothing was written");
    assert!(!sandbox.scratch().exists(), "the scratch was removed");
}

#[test]
fn a_check_with_the_runner_down_exits_4_and_commits_nothing() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let before = tree(&sandbox.state);

    let down = Fakes {
        outage_at: Some(1),
        ..Fakes::default()
    };
    let checked = call(
        &sandbox.args("check", &["--revision", &sandbox.revision]),
        &down,
    );
    assert_eq!(checked.code, 4, "stderr: {:?}", checked.stderr);
    assert!(checked.stdout.is_none());
    assert_eq!(checked.stderr.len(), 1, "{:?}", checked.stderr);
    assert!(
        checked.stderr[0].starts_with("error: runner unavailable: the fixture runner is down"),
        "{:?}",
        checked.stderr
    );
    // The identifier counters move, because the check's result is allocated before the runner is asked. No object,
    // network or head is written.
    let without_counters = |found: &BTreeMap<PathBuf, Option<Vec<u8>>>| {
        found
            .iter()
            .filter(|(path, _)| !path.ends_with("ids.json"))
            .map(|(path, content)| (path.clone(), content.clone()))
            .collect::<BTreeMap<_, _>>()
    };
    assert_eq!(
        without_counters(&tree(&sandbox.state)),
        without_counters(&before),
        "nothing was committed"
    );
    assert_eq!(sandbox.verify().code, 0);
}

#[test]
fn a_build_with_no_search_skips_the_search_and_the_missing_claims_and_runs_sources_disagree() {
    let sandbox = Sandbox::new();
    let finished = call(
        &sandbox.build_args(&["--no-search"]),
        &Fakes::complete_run(),
    );
    assert_eq!(finished.code, 0, "stderr: {:?}", finished.stderr);
    let report = &stdout_of(&finished)["report"];
    assert_eq!(report["search"]["status"]["status"], "off", "{report}");
    assert_eq!(report["missing_claims"], "off", "{report}");
    assert_eq!(report["sources_disagree"], "ran", "{report}");
    assert!(is_digest(&report["network"]), "{report}");
}

#[test]
fn a_store_whose_counter_is_behind_its_records_exits_5_for_every_store_command() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let ids = sandbox.target_dir().join("ids.json");
    let mut document: Value =
        serde_json::from_slice(&fs::read(&ids).expect("ids.json")).expect("json");
    for value in document["counters"]
        .as_object_mut()
        .expect("counters")
        .values_mut()
    {
        *value = json!(0);
    }
    fs::write(&ids, serde_json::to_vec(&document).expect("encode")).expect("tamper");
    let before = tree(&sandbox.state);

    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let runs = [
        call(
            &sandbox.build_args(&["--resume", "run-0001"]),
            &Fakes::resumed_run(),
        ),
        call(
            &sandbox.args("check", &["--revision", &sandbox.revision]),
            &Fakes::resumed_run(),
        ),
        call(
            &sandbox.args(
                "revise",
                &["--base", &sandbox.revision, "--change-dir", path(&defect)],
            ),
            &Fakes::resumed_run(),
        ),
    ];
    for run in runs {
        assert_eq!(run.code, 5, "stderr: {:?}", run.stderr);
        assert!(run.stdout.is_none());
        assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
        assert!(
            run.stderr[0].starts_with("error: ") && run.stderr[0].contains("counter"),
            "{:?}",
            run.stderr
        );
    }
    assert_eq!(
        tree(&sandbox.state),
        before,
        "a refused store is not changed"
    );
}

#[test]
fn a_weak_check_raises_a_survivor_and_its_gap_and_a_strong_check_raises_none() {
    // A sandbox holds the serial lock, so each build is made in its own scope.
    {
        let weak = Sandbox::new();
        let finished = call(&weak.build_args(&[]), &Fakes::complete_run().weak());
        assert_eq!(finished.code, 0, "stderr: {:?}", finished.stderr);
        let report = &stdout_of(&finished)["report"];
        let survivors = report["search"]["survivors"].as_array().expect("survivors");
        assert_eq!(survivors.len(), 1, "{report}");
        let gaps = report["gaps"].as_array().expect("gaps");
        assert_eq!(gaps.len(), 1, "{report}");
        assert_eq!(gaps[0]["claim"], "clm-0001", "{report}");
        assert_eq!(
            gaps[0]["implementation"], "empty@waiting_queue.WaitingQueue.enqueue",
            "{report}"
        );
        assert_eq!(gaps[0]["proposed"].as_array().expect("proposed").len(), 1);
    }
    let strong = Sandbox::new();
    let finished = call(&strong.build_args(&[]), &Fakes::complete_run());
    assert_eq!(finished.code, 0, "stderr: {:?}", finished.stderr);
    let report = &stdout_of(&finished)["report"];
    assert_eq!(report["search"]["survivors"], json!([]), "{report}");
    assert_eq!(report["gaps"], json!([]), "{report}");
    assert_eq!(report["search"]["status"]["status"], "ran", "{report}");
}

#[test]
fn a_runner_outage_during_the_search_exits_4_and_a_resume_completes_with_the_uninterrupted_network()
{
    let network = {
        let uninterrupted = Sandbox::new();
        let finished = call(
            &uninterrupted.build_args(&[]),
            &Fakes::complete_run().weak(),
        );
        assert_eq!(finished.code, 0, "stderr: {:?}", finished.stderr);
        stdout_of(&finished)["report"]["network"].clone()
    };

    let sandbox = Sandbox::new();
    let down = Fakes {
        stub_outage_at: Some(3),
        ..Fakes::complete_run().weak()
    };
    let stopped = call(&sandbox.build_args(&[]), &down);
    assert_eq!(stopped.code, 4, "stderr: {:?}", stopped.stderr);
    assert!(stopped.stdout.is_none(), "no report on stdout");
    assert_eq!(stopped.stderr.len(), 1, "{:?}", stopped.stderr);
    assert!(
        stopped.stderr[0].starts_with("error: runner unavailable: the fixture runner is down"),
        "{:?}",
        stopped.stderr
    );
    assert!(
        stopped.stderr[0].ends_with("; resume with --resume run-0001"),
        "{:?}",
        stopped.stderr
    );
    assert_eq!(sandbox.verify().code, 0);

    let resumed = call(
        &sandbox.build_args(&["--resume", "run-0001"]),
        &Fakes::default().weak(),
    );
    assert_eq!(resumed.code, 0, "stderr: {:?}", resumed.stderr);
    assert_eq!(
        stdout_of(&resumed)["report"]["network"],
        network,
        "the resumed network is the uninterrupted build's network"
    );
    assert_eq!(
        stdout_of(&resumed)["report"]["gaps"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(sandbox.verify().code, 0);
}

#[test]
fn a_new_store_under_a_fresh_nested_state_syncs_each_parent_it_creates() {
    let sandbox = Sandbox::new();
    let nested = sandbox.root.join("nested").join("a").join("b");
    let mut words = sandbox.build_args(&[]);
    let at = words
        .iter()
        .position(|word| word == "--state")
        .expect("--state")
        + 1;
    words[at] = path(&nested).to_owned();
    take_synced_directories();
    let stopped = call(&words, &Fakes::first_run());
    assert_eq!(stopped.code, 3, "stderr: {:?}", stopped.stderr);
    assert!(nested.join("targets").is_dir(), "the store was created");
    assert_eq!(
        take_synced_directories(),
        vec![
            sandbox.root.clone(),
            sandbox.root.join("nested"),
            sandbox.root.join("nested").join("a"),
        ],
        "each directory the build created had its parent synced, outermost first"
    );
}

#[test]
fn a_live_build_over_an_existing_state_syncs_its_path_as_the_log_opens() {
    let sandbox = Sandbox::new();
    // A state directory an earlier run created, with no store under it: this build creates the target's store and log.
    fs::create_dir(&sandbox.state).expect("state");
    let stub = StubAnthropic::start(&stated_reply(), &[]);
    let ant = stand_in_token(&sandbox.root, TOKEN);
    let env = Fakes {
        ant: Ant::At(ant),
        stub_url: Some(stub.url.clone()),
        ..Fakes::default()
    };

    take_synced_directories();
    let run = call(
        &sandbox.build_args_in_mode(
            "live",
            &["--credentials", "ant", "--ant-profile", "console"],
        ),
        &env,
    );

    // The stub's calls reach the gateway, so the build got past the sync block and opened the log. The stub's stop is
    // the same one the live ant test above checks.
    assert_eq!(run.code, 3, "{:?}", run.stderr);
    let state = &sandbox.state;
    assert_eq!(
        take_synced_directories(),
        vec![
            sandbox.root.clone(),
            state.clone(),
            state.join("targets"),
            state.join("targets").join(TARGET),
            state.clone(),
            state.join("transfer-logs"),
        ],
        "the state's parent, the state, the store's directories, the state again when the log directory is created, \
         and the log directory when the log is opened"
    );
}

/// `verify` on the built store exits 5 with a fault on the run's index that names `reason`.
fn assert_index_fault_in_verify(sandbox: &Sandbox, reason: &str) {
    let run = sandbox.verify();
    assert_eq!(run.code, 5, "{:?}", run.stderr);
    assert_eq!(stdout_of(&run)["ok"], false);
    assert!(
        run.stderr.iter().any(
            |line| line.starts_with("fault verify runs/run-0001/index.jsonl: ")
                && line.contains(reason)
        ),
        "{:?}",
        run.stderr
    );
}

#[test]
fn a_resume_whose_index_has_a_complete_line_that_is_not_json_exits_5_and_writes_nothing() {
    let sandbox = Sandbox::new();
    let stopped = call(&sandbox.build_args(&[]), &Fakes::first_run());
    assert_eq!(stopped.code, 3, "stderr: {:?}", stopped.stderr);
    append_index(&sandbox, "not json at all");
    let before = tree(&sandbox.state);

    let run = call(
        &sandbox.build_args(&["--resume", "run-0001"]),
        &Fakes::resumed_run(),
    );
    assert_eq!(run.code, 5, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 1, "{:?}", run.stderr);
    assert!(run.stderr[0].starts_with("error: "), "{:?}", run.stderr);
    assert!(run.stderr[0].contains("index.jsonl"), "{:?}", run.stderr);
    assert!(
        run.stderr[0].contains("not a JSON object"),
        "{:?}",
        run.stderr
    );
    assert_eq!(
        tree(&sandbox.state),
        before,
        "a refused resume is not changed"
    );
}

#[test]
fn a_resume_removes_a_torn_last_line_of_the_index_and_says_so() {
    let sandbox = Sandbox::new();
    let stopped = call(&sandbox.build_args(&[]), &Fakes::first_run());
    assert_eq!(stopped.code, 3, "stderr: {:?}", stopped.stderr);
    let index = index_of(&sandbox, "run-0001");
    let mut text = fs::read_to_string(&index).expect("the index");
    text.push_str("{\"kind\":\"reply\",\"ke");
    fs::write(&index, text).expect("the torn line");
    let before = sandbox.verify();
    assert_eq!(
        before.code, 0,
        "a torn tail is a notice: {:?}",
        before.stderr
    );
    assert!(
        before.stderr.iter().any(|line| line
            .starts_with("notice verify runs/run-0001/index.jsonl: ")
            && line.contains("the next append removes it")),
        "{:?}",
        before.stderr
    );

    let finished = call(
        &sandbox.build_args(&["--resume", "run-0001"]),
        &Fakes::resumed_run(),
    );
    assert_eq!(finished.code, 0, "stderr: {:?}", finished.stderr);
    assert_eq!(finished.stderr.len(), 1, "{:?}", finished.stderr);
    assert!(
        finished.stderr[0].starts_with("notice build runs/run-0001/index.jsonl: ")
            && finished.stderr[0].contains("removed"),
        "{:?}",
        finished.stderr
    );
    let notices = &stdout_of(&finished)["notices"];
    assert_eq!(notices.as_array().map(Vec::len), Some(1), "{notices}");
    assert_eq!(notices[0]["path"], "runs/run-0001/index.jsonl");
    assert!(
        notices[0]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("removed"))
    );
    let after = sandbox.verify();
    assert_eq!(after.code, 0, "stderr: {:?}", after.stderr);
    assert!(
        !after.stderr.iter().any(|line| line.contains("torn")),
        "{:?}",
        after.stderr
    );
}

#[test]
fn verify_faults_a_run_manifest_that_names_another_revision_than_its_network() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    forge_manifest(&sandbox, |value| value["revision"] = json!("1".repeat(40)));
    let run = sandbox.verify();
    assert_eq!(run.code, 5, "{:?}", run.stderr);
    assert!(
        run.stderr
            .iter()
            .any(|line| line.starts_with("fault verify logs/")
                && line.contains("names another revision than its network")),
        "{:?}",
        run.stderr
    );
}

#[test]
fn verify_faults_an_index_line_that_is_not_a_json_object() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    append_index(&sandbox, "[1,2]");
    assert_index_fault_in_verify(&sandbox, "is not a JSON object");
}

#[test]
fn verify_faults_a_stage_named_twice_and_a_stage_line_with_no_log() {
    {
        // A sandbox holds the serial lock, so each build is made in its own scope.
        let sandbox = Sandbox::new();
        built(&sandbox);
        let text = fs::read_to_string(index_of(&sandbox, "run-0001")).expect("the index");
        let stage = text
            .lines()
            .find(|line| line.contains("\"kind\":\"stage\""))
            .expect("a stage line")
            .to_owned();
        append_index(&sandbox, &stage);
        assert_index_fault_in_verify(&sandbox, "is complete twice");
    }
    {
        let sandbox = Sandbox::new();
        built(&sandbox);
        append_index(&sandbox, "{\"kind\":\"stage\",\"stage\":\"edges\"}");
        assert_index_fault_in_verify(&sandbox, "an entry lacks the text field `log`");
    }
}

#[test]
fn verify_faults_a_second_complete_entry_which_report_does_not_read() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let text = fs::read_to_string(index_of(&sandbox, "run-0001")).expect("the index");
    let complete = text
        .lines()
        .find(|line| line.contains("\"kind\":\"complete\""))
        .expect("a complete line")
        .to_owned();
    append_index(&sandbox, &complete);
    assert_index_fault_in_verify(&sandbox, "the run is complete twice");
    let report_run = reported(&sandbox, &sandbox.revision);
    assert_eq!(
        report_run.code, 0,
        "report reads the first complete entry: {:?}",
        report_run.stderr
    );
}

#[test]
fn a_resume_whose_first_line_is_torn_exits_1_and_says_to_start_a_new_build() {
    let sandbox = Sandbox::new();
    let stopped = call(&sandbox.build_args(&[]), &Fakes::first_run());
    assert_eq!(stopped.code, 3, "stderr: {:?}", stopped.stderr);
    let index = index_of(&sandbox, "run-0001");
    let text = fs::read_to_string(&index).expect("the index");
    let first = text.lines().next().expect("the run line");
    let torn = first[..first.len() / 2].to_owned();
    fs::write(&index, &torn).expect("the torn first line");
    // The crash tore the first line before any call was made, so the journal holds no entry.
    let journal = index.with_file_name("journal.jsonl");
    fs::write(&journal, b"").expect("the journal is empty");

    let refused = call(
        &sandbox.build_args(&["--resume", "run-0001"]),
        &Fakes::resumed_run(),
    );
    assert_eq!(refused.code, 1, "{:?}", refused.stderr);
    assert!(refused.stdout.is_none());
    assert_eq!(refused.stderr.len(), 1, "{:?}", refused.stderr);
    assert!(
        refused.stderr[0].starts_with("error: build: run run-0001 never recorded its first line")
            && refused.stderr[0].ends_with("start a new build"),
        "{:?}",
        refused.stderr
    );
    assert_eq!(
        fs::read_to_string(&index).expect("the index"),
        torn,
        "nothing was removed"
    );
}

#[test]
fn a_resume_that_loses_the_runner_after_a_repair_exits_4_and_prints_the_notice() {
    let sandbox = Sandbox::new();
    let stopped = call(&sandbox.build_args(&[]), &Fakes::first_run());
    assert_eq!(stopped.code, 3, "stderr: {:?}", stopped.stderr);
    let index = index_of(&sandbox, "run-0001");
    let mut text = fs::read_to_string(&index).expect("the index");
    text.push_str("{\"kind\":\"reply\",\"ke");
    fs::write(&index, text).expect("the torn line");

    // The runner is down at its first check, after the resume has appended the torn line's repair.
    let down = Fakes {
        outage_at: Some(1),
        ..Fakes::resumed_run()
    };
    let run = call(&sandbox.build_args(&["--resume", "run-0001"]), &down);
    assert_eq!(run.code, 4, "stderr: {:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert_eq!(run.stderr.len(), 2, "{:?}", run.stderr);
    assert!(
        run.stderr[0].starts_with("error: runner unavailable: the fixture runner is down"),
        "{:?}",
        run.stderr
    );
    assert!(
        run.stderr[1].starts_with("notice build runs/run-0001/index.jsonl: ")
            && run.stderr[1].contains("removed"),
        "{:?}",
        run.stderr
    );
}

/// Stops a build at its budget, optionally tears its journal's last line, and resumes it to the end.
fn resumed_over_a_journal(tear_journal: bool) -> Run {
    let sandbox = Sandbox::new();
    let stopped = call(&sandbox.build_args(&[]), &Fakes::first_run());
    assert_eq!(stopped.code, 3, "stderr: {:?}", stopped.stderr);
    if tear_journal {
        let journal = sandbox
            .target_dir()
            .join("runs")
            .join("run-0001")
            .join("journal.jsonl");
        let mut text = fs::read_to_string(&journal).expect("the journal");
        // A torn intent of a call that was never sent: nothing was charged for it.
        text.push_str(
            r#"{"kind":"intent","call":"call-run-0001-9","stage":"claims-inferred","worst_case":"#,
        );
        fs::write(&journal, text).expect("the torn intent");
    }
    call(
        &sandbox.build_args(&["--resume", "run-0001"]),
        &Fakes::resumed_run(),
    )
}

/// A spend of the stdout object's `spent_usd`, in micro-dollars.
fn micro_dollars(spent: &Value) -> u64 {
    spent
        .as_str()
        .expect("a spend string")
        .replace('.', "")
        .parse()
        .expect("a six-decimal spend")
}

#[test]
fn a_resume_over_a_torn_journal_tail_exits_0_notices_it_and_keeps_the_ledger_within_the_cap() {
    let torn = resumed_over_a_journal(true);
    let untorn = resumed_over_a_journal(false);
    assert_eq!(torn.code, 0, "stderr: {:?}", torn.stderr);
    assert_eq!(untorn.code, 0, "stderr: {:?}", untorn.stderr);

    assert_eq!(torn.stderr.len(), 1, "{:?}", torn.stderr);
    assert!(
        torn.stderr[0].starts_with("notice build runs/run-0001/journal.jsonl: ")
            && torn.stderr[0].contains("removed"),
        "{:?}",
        torn.stderr
    );
    let stdout = stdout_of(&torn);
    let notices = &stdout["notices"];
    assert_eq!(notices.as_array().map(Vec::len), Some(1), "{notices}");
    assert_eq!(notices[0]["path"], "runs/run-0001/journal.jsonl");
    assert!(
        notices[0]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("removed"))
    );

    // The torn intent costs nothing: the spend is the untorn resume's, and within the one-dollar cap. Replay mode writes
    // no gateway transfer log, so the cap is checked on the ledger here; the gateway log is authoritative (O72).
    let report = &stdout["report"];
    assert_eq!(
        report["spent_usd"],
        stdout_of(&untorn)["report"]["spent_usd"]
    );
    assert!(micro_dollars(&report["spent_usd"]) <= 1_000_000, "{report}");
}

#[test]
fn a_relative_state_gives_the_checks_absolute_paths_and_the_store_an_absolute_state_gives() {
    let sandbox = Sandbox::new();
    // The relative state `state` is the sandbox's own state directory, once the working directory is the sandbox.
    let _working_dir = WorkingDir::enter(&sandbox.root);
    let here = std::env::current_dir().expect("the working directory");

    let mut build = sandbox.build_args(&[]);
    replace_value(&mut build, "--state", "state");
    let building = Fakes::complete_run();
    let finished = call(&build, &building);
    assert_eq!(finished.code, 0, "stderr: {:?}", finished.stderr);
    assert_eq!(
        building.scratches(),
        vec![here.join("state").join("scratch").join(TARGET)],
        "the build hands the checks an absolute scratch"
    );
    assert!(
        sandbox.target_dir().is_dir(),
        "the store is where an absolute state puts it"
    );

    let mut check = sandbox.args("check", &["--revision", &sandbox.revision]);
    replace_value(&mut check, "--state", "state");
    let checking = Fakes::default();
    let checked = call(&check, &checking);
    assert_eq!(checked.code, 0, "stderr: {:?}", checked.stderr);
    assert_eq!(
        checking.scratches(),
        vec![here.join("state").join("scratch").join(TARGET)],
        "the check hands the checks an absolute scratch"
    );

    // The revise leg: a defect is committed, then revised by commit with the same relative state.
    write_tree(&sandbox.repo, &defective_files());
    git(&sandbox.repo, &["add", "-A"]);
    git(
        &sandbox.repo,
        &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "defect"],
    );
    let defect_commit = git(&sandbox.repo, &["rev-parse", "HEAD"]);
    let mut revise = sandbox.args(
        "revise",
        &[
            "--base",
            &sandbox.revision,
            "--change-commit",
            &defect_commit,
        ],
    );
    replace_value(&mut revise, "--state", "state");
    let revising = Fakes::default();
    let revised = call(&revise, &revising);
    assert_eq!(revised.code, 0, "stderr: {:?}", revised.stderr);
    assert_eq!(stdout_of(&revised)["check_runs"], 1);
    assert_eq!(
        revising.scratches(),
        vec![here.join("state").join("scratch").join(TARGET)],
        "the revise hands the checks an absolute scratch"
    );

    assert_eq!(
        sandbox.verify().code,
        0,
        "the store verifies at its absolute path"
    );
}

/// The step's `checks-change` reply: one check for each obligation number, with the trace of the first check of the build.
fn step_checks_reply(numbers: &[u64]) -> Value {
    let mut checks = checks_replies()[0].clone();
    let first = checks["checks"][0].clone();
    let items: Vec<Value> = numbers
        .iter()
        .map(|number| {
            let mut check = first.clone();
            check["obligation"] = json!(number);
            check
        })
        .collect();
    checks["checks"] = json!(items);
    checks
}

/// The step's `check-review` reply that approves each numbered check.
fn step_approve_reply(numbers: &[u64]) -> Value {
    let reviews: Vec<Value> = numbers
        .iter()
        .map(|number| json!({"check": number, "tests_obligation": true, "only_required": true, "reason": ""}))
        .collect();
    json!({"reviews": reviews})
}

fn dequeue_checks_reply() -> Value {
    let mut reply = checks_replies()[0].clone();
    reply["checks"][0]["obligation"] = json!(1);
    reply["checks"][0]["body"] = json!(dequeue_order_body().to_string());
    reply
}

/// The trace that dequeues after two enqueues: the oldest item comes out first.
fn dequeue_order_body() -> Value {
    let step = |operation: &str, args: Value, expect: Value| json!({"call": {"operation": operation, "args": args}, "expect": expect, "observations": []});
    json!({"steps": [
        step("WaitingQueue.__init__", json!([2]), json!({"returns": null})),
        step("WaitingQueue.enqueue", json!(["a"]), json!({"returns": null})),
        step("WaitingQueue.enqueue", json!(["b"]), json!({"returns": null})),
        step("WaitingQueue.dequeue", json!([]), json!({"returns": "a"})),
    ]})
}

/// The model flags of a step in the fake environment: a live keychain step, whose calls the scripted model answers.
const STEP_FLAGS: [&str; 8] = [
    "--model",
    MODEL,
    "--max-dollars",
    "1",
    "--model-mode",
    "live",
    "--credentials",
    "keychain",
];

/// The arguments of a revision of the change in `change`, with the flags given.
fn revise_with(sandbox: &Sandbox, change: &Path, flags: &[&str]) -> Vec<String> {
    let mut words = vec![
        "--base",
        sandbox.revision.as_str(),
        "--change-dir",
        path(change),
    ];
    words.extend_from_slice(flags);
    sandbox.args("revise", &words)
}

/// The scripted model of a step whose one group asks for obligation 1 of each call, and approves it. The guard defect is
/// found by the built checks as well, so this step only has to keep and report its checks.
fn guard_step() -> Fakes {
    let mut script = Vec::new();
    for _ in 0..3 {
        script.push(Scripted::Reply {
            stage: "checks-change",
            reply: step_checks_reply(&[1]),
            cost_micro: 1_000,
        });
    }
    for _ in 0..2 {
        script.push(Scripted::Reply {
            stage: "check-review",
            reply: step_approve_reply(&[1]),
            cost_micro: 1_000,
        });
    }
    Fakes {
        script,
        ..Fakes::default()
    }
}

/// The scripted model of a step on the silent defect: its one check dequeues, and the reviewer approves it.
fn dequeue_step() -> Fakes {
    Fakes {
        script: vec![
            Scripted::Reply {
                stage: "checks-change",
                reply: dequeue_checks_reply(),
                cost_micro: 1_000,
            },
            Scripted::Reply {
                stage: "check-review",
                reply: step_approve_reply(&[1]),
                cost_micro: 1_000,
            },
        ],
        ..Fakes::default()
    }
}

/// A revision of the silent defect, in a store of its own, with the flags and the scripted model given.
fn silent_defect_revision(flags: &[&str], env: &Fakes) -> Run {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let change = sandbox.root.join("dequeue");
    write_tree(&change, &dequeue_defective_files());
    call(&revise_with(&sandbox, &change, flags), env)
}

#[test]
fn a_revise_with_the_model_flags_runs_the_step_and_reports_what_it_kept_and_what_it_cost() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());

    let run = call(&revise_with(&sandbox, &defect, &STEP_FLAGS), &guard_step());

    assert_eq!(run.code, 0, "{:?}", run.stderr);
    let envelope = stdout_of(&run);
    let checks = &envelope["report"]["new_checks"];
    assert_eq!(checks["run"], "run-0002", "{checks}");
    assert_eq!(
        checks["cost_usd"], "0.004000",
        "two groups, each a request and its review, of 0.001 each"
    );
    assert_eq!(checks["stopped"], Value::Null);
    assert!(
        checks["checks"]
            .as_array()
            .is_some_and(|kept| kept.len() == 2),
        "{checks}"
    );
    assert!(
        run.stderr
            .iter()
            .any(|line| line.starts_with("new checks run-0002: 2 claims selected, 2 checks kept")),
        "{:?}",
        run.stderr
    );
    assert_eq!(
        run.stderr
            .iter()
            .filter(|line| line.starts_with("kept check "))
            .count(),
        2,
        "{:?}",
        run.stderr
    );
    assert!(
        run.stderr
            .contains(&"cost of the new checks: 0.004000 dollars".to_owned()),
        "{:?}",
        run.stderr
    );
    assert_eq!(
        sandbox.verify().code,
        0,
        "a head made with the step verifies"
    );
    let shown = reported(&sandbox, &sandbox.revision);
    assert_eq!(shown.code, 0, "{:?}", shown.stderr);
}

#[test]
fn a_revise_without_the_model_flags_or_with_no_new_checks_prints_the_same_object() {
    let plain = {
        let sandbox = Sandbox::new();
        built(&sandbox);
        let defect = sandbox.root.join("defect");
        write_tree(&defect, &defective_files());
        call(&revise_with(&sandbox, &defect, &[]), &Fakes::default())
    };
    assert_eq!(plain.code, 0, "{:?}", plain.stderr);
    assert!(plain.stderr.is_empty(), "{:?}", plain.stderr);
    assert!(
        stdout_of(&plain)["report"].get("new_checks").is_none(),
        "a revise without the step has no new_checks key"
    );
    let off = {
        let sandbox = Sandbox::new();
        built(&sandbox);
        let defect = sandbox.root.join("defect");
        write_tree(&defect, &defective_files());
        let mut flags = STEP_FLAGS.to_vec();
        flags.push("--no-new-checks");
        call(&revise_with(&sandbox, &defect, &flags), &Fakes::default())
    };
    assert_eq!(off.code, 0, "{:?}", off.stderr);
    assert_eq!(
        off.stdout, plain.stdout,
        "--no-new-checks is the revise without the flags"
    );
    assert!(off.stderr.is_empty(), "{:?}", off.stderr);
}

#[test]
fn a_silent_defect_that_only_a_new_check_finds_is_a_finding_and_the_revise_without_the_step_misses_it()
 {
    let plain = silent_defect_revision(&[], &Fakes::default());
    assert_eq!(plain.code, 0, "{:?}", plain.stderr);
    assert_eq!(
        stdout_of(&plain)["report"]["findings"],
        json!([]),
        "the built checks and claims do not see the defect"
    );

    let stepped = silent_defect_revision(&STEP_FLAGS, &dequeue_step());

    assert_eq!(
        stepped.code, 0,
        "a finding is a result, as it is for a revise without the step: {:?}",
        stepped.stderr
    );
    let findings = stdout_of(&stepped)["report"]["findings"].to_string();
    assert!(
        findings.contains("\"kind\":\"behavior_changed\"") && findings.contains("clm-0002"),
        "{findings}"
    );
    assert!(
        stepped
            .stderr
            .iter()
            .any(|line| line.starts_with("finding behavior changed clm-0002:")),
        "{:?}",
        stepped.stderr
    );
}

#[test]
fn a_stopped_step_preserves_the_old_head_and_requires_explicit_resume() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let revisions = sandbox.target_dir().join("revisions");
    let before = tree(&revisions);
    let stopped = Fakes {
        script: vec![Scripted::BudgetStop {
            stage: "checks-change",
        }],
        ..Fakes::default()
    };

    let run = call(&revise_with(&sandbox, &defect, &STEP_FLAGS), &stopped);
    assert_eq!(run.code, 3, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert!(
        run.stderr.iter().any(|line| line.contains("checks-change")
            && line.contains("nothing was committed")
            && line.contains("--resume run-0002")),
        "{:?}",
        run.stderr
    );
    assert_eq!(
        tree(&revisions),
        before,
        "an interruption cannot publish a new head"
    );
    assert_eq!(sandbox.verify().code, 0);

    let fresh = call(&revise_with(&sandbox, &defect, &STEP_FLAGS), &guard_step());
    assert_ne!(
        fresh.code, 0,
        "a fresh invocation must not restart an unfinished paid review"
    );
    assert!(fresh.stdout.is_none());
    assert_eq!(tree(&revisions), before);

    let mut resume = STEP_FLAGS.to_vec();
    resume.extend(["--resume", "run-0002"]);
    let finished = call(&revise_with(&sandbox, &defect, &resume), &guard_step());
    assert_eq!(finished.code, 0, "{:?}", finished.stderr);
    assert_eq!(
        stdout_of(&finished)["report"]["new_checks"]["run"],
        "run-0002"
    );
    assert!(stdout_of(&finished)["report"]["new_checks"]["stopped"].is_null());
    assert_ne!(
        tree(&revisions),
        before,
        "the completed revision is published"
    );
}

#[test]
fn a_revision_that_is_already_applied_is_returned_as_stored_with_its_step() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let first = call(&revise_with(&sandbox, &defect, &STEP_FLAGS), &guard_step());
    assert_eq!(first.code, 0, "{:?}", first.stderr);

    let again = call(
        &revise_with(&sandbox, &defect, &STEP_FLAGS),
        &Fakes::default(),
    );

    assert_eq!(again.code, 0, "{:?}", again.stderr);
    let envelope = stdout_of(&again);
    assert_eq!(envelope["already_applied"], true);
    assert_eq!(envelope["check_runs"], 0);
    assert_eq!(envelope["report"]["new_checks"]["run"], "run-0002");
    assert!(
        again.stderr.is_empty(),
        "a repeat of a step that finished says nothing on stderr: {:?}",
        again.stderr
    );

    // The same holds with `--no-new-checks` and with no model flag: a finished step is not a stop.
    let live: &[&str] = &STEP_FLAGS;
    let off: &[&str] = &["--no-new-checks"];
    let none: &[&str] = &[];
    for flags in [live, off, none] {
        let repeat = call(&revise_with(&sandbox, &defect, flags), &Fakes::default());
        assert_eq!(repeat.code, 0, "{flags:?}: {:?}", repeat.stderr);
        assert_eq!(stdout_of(&repeat)["already_applied"], true, "{flags:?}");
        assert!(
            repeat.stderr.is_empty(),
            "{flags:?}: a clean repeat says nothing on stderr: {:?}",
            repeat.stderr
        );
    }
}

#[test]
fn a_resume_that_names_a_run_of_another_kind_exits_2_and_changes_nothing() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let before = tree(&sandbox.state);
    let mut resume = STEP_FLAGS.to_vec();
    resume.extend(["--resume", "run-0001"]);

    let run = call(&revise_with(&sandbox, &defect, &resume), &guard_step());

    // A resume of another revision, change, cap or package is a usage error (spec section 7; design 5.2).
    assert_eq!(run.code, 2, "{:?}", run.stderr);
    assert!(
        run.stderr
            .iter()
            .any(|line| line.starts_with("error: revise: cannot resume")),
        "{:?}",
        run.stderr
    );
    assert_eq!(
        tree(&sandbox.state),
        before,
        "a refused resume writes nothing"
    );
}

#[test]
fn a_resume_of_an_unknown_run_exits_1_before_anything_is_asked() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let before = tree(&sandbox.state);
    let mut resume = STEP_FLAGS.to_vec();
    resume.extend(["--resume", "run-0099"]);

    let run = call(&revise_with(&sandbox, &defect, &resume), &guard_step());

    assert_eq!(run.code, 1, "{:?}", run.stderr);
    assert!(
        run.stderr
            .iter()
            .any(|line| line.contains("no run run-0099")),
        "{:?}",
        run.stderr
    );
    assert_eq!(tree(&sandbox.state), before);
}

#[test]
fn a_fresh_replay_step_is_a_usage_error_and_writes_nothing() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let before = tree(&sandbox.state);
    let flags = [
        "--model",
        MODEL,
        "--max-dollars",
        "1",
        "--model-mode",
        "replay",
    ];
    let setups = Fakes::default();

    let run = call(&revise_with(&sandbox, &defect, &flags), &setups);

    // A replay step has no call to make, so it is refused, fresh or resumed. The message says what to add.
    assert_eq!(run.code, 2, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert!(
        run.stderr
            .iter()
            .any(|line| line.contains("--model-mode live") && line.contains("--no-new-checks")),
        "{:?}",
        run.stderr
    );
    assert!(
        setups.setups.lock().unwrap().is_empty(),
        "no port was asked for"
    );
    assert_eq!(tree(&sandbox.state), before, "nothing was written");
}

/// A replay resume is refused as a fresh replay is: the step needs the live mode, so a resume that forgets it commits nothing and
/// asks no port.
#[test]
fn a_replay_resume_is_a_usage_error_and_writes_nothing() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let down = Fakes {
        outage_at: Some(2),
        ..guard_step()
    };
    let stopped = call(&revise_with(&sandbox, &defect, &STEP_FLAGS), &down);
    assert_eq!(stopped.code, 4, "{:?}", stopped.stderr);
    let before = tree(&sandbox.state);
    let replay = Fakes::default();
    let resume = [
        "--model",
        MODEL,
        "--max-dollars",
        "1",
        "--max-new-obligations",
        "40",
        "--model-mode",
        "replay",
        "--resume",
        "run-0002",
    ];

    let run = call(&revise_with(&sandbox, &defect, &resume), &replay);

    assert_eq!(run.code, 2, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert!(
        run.stderr
            .iter()
            .any(|line| line.contains("--model-mode live")),
        "{:?}",
        run.stderr
    );
    assert!(
        replay.setups.lock().unwrap().is_empty(),
        "no port was asked for"
    );
    assert_eq!(tree(&sandbox.state), before, "nothing was written");
}

/// A live step that loses the runner exits 4 and names the run, with the flags its resume must give; the resume
/// given those flags completes the run, and the port is asked for live.
#[test]
fn a_step_that_loses_the_runner_resumes_with_the_flags_its_message_names() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let down = Fakes {
        outage_at: Some(2),
        ..guard_step()
    };

    let stopped = call(&revise_with(&sandbox, &defect, &STEP_FLAGS), &down);

    assert_eq!(stopped.code, 4, "{:?}", stopped.stderr);
    assert!(stopped.stdout.is_none());
    assert_eq!(
        stopped.stderr[0],
        format!(
            "error: runner unavailable: the fixture runner is down; nothing was committed; resume with --resume run-0002 --model {MODEL} --max-dollars 1.000000 --max-new-obligations 40 --model-mode live --credentials keychain"
        ),
        "{:?}",
        stopped.stderr
    );
    let resume = [
        "--model",
        MODEL,
        "--max-dollars",
        "1",
        "--max-new-obligations",
        "40",
        "--model-mode",
        "live",
        "--credentials",
        "keychain",
        "--resume",
        "run-0002",
    ];
    let live = Fakes {
        script: guard_step().script,
        ..Fakes::default()
    };

    let resumed = call(&revise_with(&sandbox, &defect, &resume), &live);

    assert_eq!(resumed.code, 0, "{:?}", resumed.stderr);
    let checks = &stdout_of(&resumed)["report"]["new_checks"];
    assert_eq!(checks["run"], "run-0002", "{checks}");
    assert!(checks["stopped"].is_null(), "{checks}");
    assert_eq!(
        *live.setups.lock().unwrap(),
        vec![(ModelMode::Live, None)],
        "the resume asks for the live port"
    );
}

/// A refused sign-in leaves the prior head intact and requires explicit resume.
#[test]
fn a_live_step_whose_sign_in_is_refused_names_its_cause_and_requires_resume() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let stub = StubAnthropic::start(&stated_reply(), &[401]);
    let ant = stand_in_token(&sandbox.root, TOKEN);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let revisions = sandbox.target_dir().join("revisions");
    let before = tree(&revisions);
    let env = Fakes {
        ant: Ant::At(ant),
        stub_url: Some(stub.url.clone()),
        ..Fakes::default()
    };
    let flags = [
        "--model",
        MODEL,
        "--max-dollars",
        "1",
        "--model-mode",
        "live",
        "--credentials",
        "ant",
        "--ant-profile",
        "console",
    ];
    let run = call(&revise_with(&sandbox, &defect, &flags), &env);
    assert_eq!(run.code, 3, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert!(
        run.stderr
            .iter()
            .any(|line| line.contains("--resume run-0002")),
        "{:?}",
        run.stderr
    );
    assert!(
        run.stderr
            .iter()
            .any(|line| line == "cause: the API rejected the sign-in (status 401)"),
        "{:?}",
        run.stderr
    );
    assert_eq!(
        *env.setups.lock().unwrap(),
        vec![(ModelMode::Live, Some("console".to_owned()))]
    );
    assert_eq!(tree(&revisions), before);
    let sent = stub.authorizations().len();
    let repeat = call(&revise_with(&sandbox, &defect, &flags), &env);
    assert_ne!(
        repeat.code, 0,
        "a fresh run must not replace the stopped run"
    );
    assert_eq!(
        stub.authorizations().len(),
        sent,
        "a duplicate invocation must not send"
    );
    assert_eq!(tree(&revisions), before);
}

/// The flags of a live step with the `ant` sign-in and the profile `console`, at the cap `max` in dollars.
fn ant_step_flags(max: &str) -> Vec<&str> {
    vec![
        "--model",
        MODEL,
        "--max-dollars",
        max,
        "--model-mode",
        "live",
        "--credentials",
        "ant",
        "--ant-profile",
        "console",
    ]
}

/// A dollar amount as the flags take it, from micro-dollars.
fn dollars(micro: u64) -> String {
    format!("{}.{:06}", micro / 1_000_000, micro % 1_000_000)
}

#[test]
fn a_step_counts_the_spend_the_transfer_log_already_holds_against_its_cap() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let changes: Vec<PathBuf> = ["dequeue", "again", "last"]
        .iter()
        .map(|name| {
            let dir = sandbox.root.join(name);
            write_tree(&dir, &dequeue_defective_files());
            fs::write(dir.join("change-label.txt"), name).unwrap();
            dir
        })
        .collect();
    let stub = StubAnthropic::start_checks_and_reviews();
    let live = Fakes {
        ant: Ant::At(stand_in_token(&sandbox.root, TOKEN)),
        stub_url: Some(stub.url.clone()),
        ..Fakes::default()
    };

    // The steps spend through the gateway, which writes the target's transfer log: the cap is on the whole log. Their spend
    // is what the log holds. The boundary of a reopened budget, to the micro-dollar, is tested in the model crate.
    let first = call(&revise_with(&sandbox, &defect, &ant_step_flags("1")), &live);
    assert_eq!(first.code, 0, "{:?}", first.stderr);
    let mut held = dollars_micro(stdout_of(&first)["report"]["new_checks"]["cost_usd"].as_str());
    for change in &changes[..2] {
        let run = call(&revise_with(&sandbox, change, &ant_step_flags("1")), &live);
        assert_eq!(run.code, 0, "{:?}", run.stderr);
        held += dollars_micro(stdout_of(&run)["report"]["new_checks"]["cost_usd"].as_str());
    }
    assert!(held > 0, "the steps spent something");

    // The same cap as the log holds is spent before the first call: nothing is sent, and the step stops.
    let sent = stub.authorizations().len();
    let capped = call(
        &revise_with(&sandbox, &changes[2], &ant_step_flags(&dollars(held))),
        &live,
    );
    assert_eq!(capped.code, 3, "{:?}", capped.stderr);
    assert!(capped.stdout.is_none());
    assert!(
        capped
            .stderr
            .iter()
            .any(|line| line.contains("nothing was committed") && line.contains("--resume")),
        "{:?}",
        capped.stderr
    );
    assert_eq!(
        stub.authorizations().len(),
        sent,
        "the spend the log holds counts against the cap: no request reached the stub"
    );
}

/// The micro-dollars of a dollar amount such as `0.004000`, as a report writes it.
fn dollars_micro(text: Option<&str>) -> u64 {
    let text = text.expect("a dollar amount");
    let (whole, fraction) = text.split_once('.').expect("a decimal amount");
    whole.parse::<u64>().expect("whole") * 1_000_000 + fraction.parse::<u64>().expect("fraction")
}

#[test]
fn a_cap_of_one_obligation_asks_one_and_says_the_rest_were_not_asked() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let env = Fakes {
        script: vec![
            Scripted::Reply {
                stage: "checks-change",
                reply: step_checks_reply(&[1]),
                cost_micro: 1_000,
            },
            Scripted::Reply {
                stage: "check-review",
                reply: step_approve_reply(&[1]),
                cost_micro: 1_000,
            },
        ],
        ..Fakes::default()
    };
    let mut flags = STEP_FLAGS.to_vec();
    flags.extend(["--max-new-obligations", "1"]);

    let run = call(&revise_with(&sandbox, &defect, &flags), &env);

    assert_eq!(run.code, 0, "{:?}", run.stderr);
    let checks = &stdout_of(&run)["report"]["new_checks"];
    let not_asked = checks["not_asked"].as_u64().unwrap_or_default();
    assert!(not_asked > 0, "the cap left obligations out: {checks}");
    assert!(
        run.stderr.contains(&format!(
            "not asked {not_asked} obligations: the cap of --max-new-obligations left them out"
        )),
        "{:?}",
        run.stderr
    );
    assert_eq!(
        checks["checks"].as_array().map(Vec::len),
        Some(1),
        "one obligation was asked, and its check is kept: {checks}"
    );
}

#[test]
fn a_model_name_that_is_not_text_is_a_usage_error_and_writes_nothing() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let before = tree(&sandbox.state);
    let flags = [
        "--model",
        "haiku.",
        "--max-dollars",
        "1",
        "--model-mode",
        "replay",
    ];

    let run = call(&revise_with(&sandbox, &defect, &flags), &Fakes::default());

    assert_eq!(run.code, 2, "{:?}", run.stderr);
    assert!(run.stdout.is_none());
    assert!(
        run.stderr
            .iter()
            .any(|line| line.starts_with("error: --model: ")),
        "{:?}",
        run.stderr
    );
    assert_eq!(tree(&sandbox.state), before, "nothing was written");
}

/// The build arguments of an OpenAI live build. The model and the provider are the OpenAI ones, and the credential is the
/// keychain, the only one OpenAI takes. `extra` is added after them.
fn openai_build_args(sandbox: &Sandbox, extra: &[&str]) -> Vec<String> {
    let mut words = sandbox.args(
        "build",
        &[
            "--revision",
            &sandbox.revision,
            "--model",
            OPENAI_MODEL,
            "--max-dollars",
            "1",
            "--provider",
            "openai",
            "--model-mode",
            "live",
            "--credentials",
            "keychain",
        ],
    );
    words.extend(extra.iter().map(|word| (*word).to_owned()));
    words
}

/// The `model` field of the run line of `run`, as the index records it.
fn recorded_model(sandbox: &Sandbox, run: &str) -> Value {
    let text = fs::read_to_string(index_of(sandbox, run)).expect("the index");
    let line: Value = serde_json::from_str(text.lines().next().expect("a run line")).expect("json");
    assert_eq!(line["kind"], "run", "{line}");
    line["model"].clone()
}

/// Every byte the command could have left behind: its output lines, and every file under its state and repository.
fn assert_no_openai_key(sandbox: &Sandbox, run: &Run) {
    let text = format!("{:?}{:?}", run.stdout, run.stderr);
    assert!(!text.contains(OPENAI_FAKE_KEY), "the key is in the output");
    for (path, bytes) in tree(&sandbox.root) {
        if let Some(bytes) = bytes {
            assert!(
                !bytes
                    .windows(OPENAI_FAKE_KEY.len())
                    .any(|window| window == OPENAI_FAKE_KEY.as_bytes()),
                "the key is in {}",
                path.display()
            );
        }
    }
}

#[test]
fn an_openai_build_sends_the_key_as_a_bearer_and_its_run_records_the_provider_and_model() {
    let sandbox = Sandbox::new();
    let stub = StubAnthropic::start_openai(&stated_reply(), &[]);
    let env = Fakes {
        secrets: Some(Arc::new(FakeStore::holding(OPENAI_FAKE_KEY))),
        stub_url: Some(stub.url.clone()),
        ..Fakes::default()
    };

    let run = call(&openai_build_args(&sandbox, &[]), &env);

    // The stub answers every call with the stated claim, which the first three stages accept. The obligations reply lacks
    // its key, so the build stops there, as the Claude stub test does.
    assert_eq!(run.code, 3, "{:?}", run.stderr);
    let report = &stdout_of(&run)["report"];
    assert_eq!(report["error"]["stage"], "obligations", "{report}");
    let authorizations = stub.authorizations();
    assert!(!authorizations.is_empty(), "the stub saw the calls");
    assert!(
        authorizations
            .iter()
            .all(|value| value == &format!("Bearer {OPENAI_FAKE_KEY}")),
        "{authorizations:?}"
    );
    assert_eq!(
        recorded_model(&sandbox, "run-0001"),
        json!({"provider": "openai", "model": OPENAI_MODEL, "effort": "xhigh"})
    );
    assert_no_openai_key(&sandbox, &run);
}

#[test]
fn an_openai_build_with_a_model_of_the_other_provider_or_without_a_price_is_a_usage_error_that_writes_nothing()
 {
    let sandbox = Sandbox::new();
    let before = tree(&sandbox.state);
    let env = Fakes {
        secrets: Some(Arc::new(FakeStore::holding(OPENAI_FAKE_KEY))),
        ..Fakes::complete_run()
    };
    let with_model = |model: &str, provider: &str| {
        let mut words = openai_build_args(&sandbox, &[]);
        let at = words
            .iter()
            .position(|word| word == OPENAI_MODEL)
            .expect("the model");
        words[at] = model.to_owned();
        let at = words
            .iter()
            .position(|word| word == "openai")
            .expect("the provider");
        words[at] = provider.to_owned();
        words
    };
    // A Claude model under `openai`, an OpenAI model under `anthropic`, and an OpenAI model that has no price.
    for words in [
        with_model(MODEL, "openai"),
        with_model(OPENAI_MODEL, "anthropic"),
        with_model("gpt-unpriced", "openai"),
    ] {
        let run = call(&words, &env);
        assert_eq!(run.code, 2, "{:?}", run.stderr);
        assert!(run.stdout.is_none(), "no report on stdout");
        assert_no_openai_key(&sandbox, &run);
    }
    // The keychain is the only credential OpenAI takes.
    let ant = call(
        &sandbox.args(
            "build",
            &[
                "--revision",
                &sandbox.revision,
                "--model",
                OPENAI_MODEL,
                "--max-dollars",
                "1",
                "--provider",
                "openai",
                "--model-mode",
                "live",
                "--credentials",
                "ant",
            ],
        ),
        &env,
    );
    assert_eq!(ant.code, 2, "{:?}", ant.stderr);
    assert_eq!(tree(&sandbox.state), before, "nothing was written");
}

#[test]
fn a_resume_that_names_another_provider_or_model_is_refused_before_anything_is_written_or_sent() {
    let sandbox = Sandbox::new();
    let down = Fakes {
        secrets: Some(Arc::new(FakeStore::holding(OPENAI_FAKE_KEY))),
        outage_at: Some(1),
        ..Fakes::complete_run()
    };
    let stopped = call(&openai_build_args(&sandbox, &[]), &down);
    assert_eq!(stopped.code, 4, "{:?}", stopped.stderr);
    // The hint names the provider the run began with, and keeps the credential the run used.
    assert!(
        stopped.stderr[0].ends_with(
            "; resume with --resume run-0001 --provider openai --model-mode live --credentials keychain"
        ),
        "{:?}",
        stopped.stderr
    );
    let before = tree(&sandbox.state);

    // The run began with OpenAI. A resume that names Anthropic is refused, without a key read or a call.
    let other_provider = call(
        &sandbox.build_args_in_mode(
            "live",
            &["--credentials", "keychain", "--resume", "run-0001"],
        ),
        &Fakes::complete_run(),
    );
    assert_eq!(other_provider.code, 2, "{:?}", other_provider.stderr);
    assert!(other_provider.stdout.is_none());
    assert_eq!(
        other_provider.stderr.len(),
        1,
        "{:?}",
        other_provider.stderr
    );
    assert_eq!(
        other_provider.stderr[0],
        "error: run run-0001 began with provider openai, model gpt-6.1-terra, effort xhigh; this resume names provider anthropic, model claude-haiku-5-5, effort none, and a resume must name the same provider, model and effort; nothing was written or sent",
    );
    assert_no_openai_key(&sandbox, &other_provider);
    assert_eq!(tree(&sandbox.state), before, "nothing was written");

    // A Claude model under the OpenAI provider is a usage error before the identity is compared.
    let mismatch = call(
        &openai_build_args(&sandbox, &["--resume", "run-0001"])
            .into_iter()
            .map(|word| {
                if word == OPENAI_MODEL {
                    MODEL.to_owned()
                } else {
                    word
                }
            })
            .collect::<Vec<_>>(),
        &down,
    );
    assert_eq!(mismatch.code, 2, "{:?}", mismatch.stderr);
    assert_eq!(tree(&sandbox.state), before, "nothing was written");

    // The same provider, model and effort is admitted: the resume runs and finishes its run.
    let resumed = call(
        &openai_build_args(&sandbox, &["--resume", "run-0001"]),
        &Fakes {
            secrets: Some(Arc::new(FakeStore::holding(OPENAI_FAKE_KEY))),
            ..Fakes::complete_run()
        },
    );
    assert_eq!(resumed.code, 0, "{:?}", resumed.stderr);
}

/// The `model` field of each run line in the target, by run id.
fn run_models(sandbox: &Sandbox) -> BTreeMap<String, Value> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(sandbox.target_dir().join("runs")).expect("the runs") {
        let entry = entry.expect("entry");
        let run = entry.file_name().to_string_lossy().into_owned();
        let text = fs::read_to_string(entry.path().join("index.jsonl")).expect("the index");
        let line: Value =
            serde_json::from_str(text.lines().next().expect("a run line")).expect("json");
        found.insert(run, line["model"].clone());
    }
    found
}

#[test]
fn a_claude_build_resumed_with_another_model_is_refused_and_the_run_records_its_identity() {
    let sandbox = Sandbox::new();
    let down = Fakes {
        outage_at: Some(1),
        ..Fakes::complete_run()
    };
    let stopped = call(
        &sandbox.build_args_in_mode("live", &["--credentials", "keychain"]),
        &down,
    );
    assert_eq!(stopped.code, 4, "{:?}", stopped.stderr);
    assert_eq!(
        recorded_model(&sandbox, "run-0001"),
        json!({"provider": "anthropic", "model": MODEL, "effort": null})
    );
    let before = tree(&sandbox.state);

    let other_model = call(
        &sandbox.args(
            "build",
            &[
                "--revision",
                &sandbox.revision,
                "--model",
                "claude-sonnet-5-5",
                "--max-dollars",
                "1",
                "--model-mode",
                "live",
                "--credentials",
                "keychain",
                "--resume",
                "run-0001",
            ],
        ),
        &Fakes::complete_run(),
    );
    assert_eq!(other_model.code, 2, "{:?}", other_model.stderr);
    assert_eq!(
        other_model.stderr[0],
        "error: run run-0001 began with provider anthropic, model claude-haiku-5-5, effort none; this resume names provider anthropic, model claude-sonnet-5-5, effort none, and a resume must name the same provider, model and effort; nothing was written or sent",
    );
    assert_eq!(tree(&sandbox.state), before, "nothing was written");
}

#[test]
fn an_openai_revise_step_from_a_claude_base_records_its_own_provider_and_leaves_the_base_alone() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let stub = StubAnthropic::start_openai(&stated_reply(), &[]);
    let env = Fakes {
        secrets: Some(Arc::new(FakeStore::holding(OPENAI_FAKE_KEY))),
        stub_url: Some(stub.url.clone()),
        ..Fakes::default()
    };
    let flags = [
        "--model",
        OPENAI_MODEL,
        "--max-dollars",
        "1",
        "--provider",
        "openai",
        "--model-mode",
        "live",
        "--credentials",
        "keychain",
    ];

    let run = call(&revise_with(&sandbox, &defect, &flags), &env);

    assert!(
        !stub.authorizations().is_empty(),
        "the stub saw the step's calls"
    );
    assert!(
        stub.authorizations()
            .iter()
            .all(|value| value == &format!("Bearer {OPENAI_FAKE_KEY}")),
        "{:?}",
        stub.authorizations()
    );
    let models = run_models(&sandbox);
    assert_eq!(
        models["run-0001"],
        json!({"provider": "anthropic", "model": MODEL, "effort": null})
    );
    assert_eq!(
        models["run-0002"],
        json!({"provider": "openai", "model": OPENAI_MODEL, "effort": "xhigh"}),
        "{models:?}"
    );
    assert_no_openai_key(&sandbox, &run);
}

/// A Claude build stopped at its first check, with its model calls recorded, and then rewritten as a run from before the
/// provider was recorded: its run line has no `model` field. `journal` edits the journal's text.
fn legacy_claude_run(sandbox: &Sandbox, journal: impl FnOnce(String) -> String) {
    let down = Fakes {
        outage_at: Some(1),
        ..Fakes::complete_run()
    };
    let stopped = call(
        &sandbox.build_args_in_mode("live", &["--credentials", "keychain"]),
        &down,
    );
    assert_eq!(stopped.code, 4, "{:?}", stopped.stderr);
    let edited = edit_index(sandbox, "run-0001", |line| {
        if !line.contains("\"kind\":\"run\"") {
            return None;
        }
        let mut value: Value = serde_json::from_str(line).expect("the run line");
        value.as_object_mut().expect("an object").remove("model");
        Some(value.to_string())
    });
    assert_eq!(edited, 1, "the run line");
    let path = index_of(sandbox, "run-0001").with_file_name("journal.jsonl");
    let text = fs::read_to_string(&path).expect("the journal");
    fs::write(&path, journal(text)).expect("write the journal");
}

/// The build arguments of a resume of run-0001 with the Claude model `model`.
fn resume_claude_with(sandbox: &Sandbox, model: &str) -> Vec<String> {
    let mut words = sandbox.build_args_in_mode(
        "live",
        &["--credentials", "keychain", "--resume", "run-0001"],
    );
    let at = words
        .iter()
        .position(|word| word == "--model")
        .expect("the model");
    words[at + 1] = model.to_owned();
    words
}

#[test]
fn an_old_run_line_with_one_model_or_two_or_none_counts_as_anthropic_with_the_last_reply_model() {
    {
        // One model: every reply of the journal names `scripted-model`, so only that model is admitted.
        let one = Sandbox::new();
        legacy_claude_run(&one, |text| text);
        let before = tree(&one.state);
        let other = call(
            &resume_claude_with(&one, "claude-sonnet-5-5"),
            &Fakes::complete_run(),
        );
        assert_eq!(other.code, 2, "{:?}", other.stderr);
        assert_eq!(
            other.stderr[0],
            "error: run run-0001 began with provider anthropic, model scripted-model, effort none, from before the provider was recorded; this resume names provider anthropic, model claude-sonnet-5-5, effort none, and a resume must name the same provider, model and effort; nothing was written or sent",
        );
        assert_eq!(tree(&one.state), before, "nothing was written");
        let same = call(
            &resume_claude_with(&one, "scripted-model"),
            &Fakes::complete_run(),
        );
        assert_ne!(same.code, 2, "{:?}", same.stderr);
        assert!(
            same.stderr.iter().all(|line| !line.contains("began with")),
            "{:?}",
            same.stderr
        );
    }
    {
        // Two models: the last reply names `claude-sonnet-5-5`, and that is the model the old run began with.
        let two = Sandbox::new();
        legacy_claude_run(&two, |text| {
            let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
            let last = lines
                .iter()
                .rposition(|line| line.contains("\"outcome\":\"replied\""))
                .expect("a replied transfer");
            lines[last] = lines[last].replace(
                "\"model\":\"scripted-model\"",
                "\"model\":\"claude-sonnet-5-5\"",
            );
            lines.join("\n") + "\n"
        });
        let before = tree(&two.state);
        let first = call(
            &resume_claude_with(&two, "scripted-model"),
            &Fakes::complete_run(),
        );
        assert_eq!(first.code, 2, "{:?}", first.stderr);
        assert!(
            first.stderr[0].contains(
                "began with provider anthropic, model claude-sonnet-5-5, effort none, from before"
            ),
            "{:?}",
            first.stderr
        );
        assert_eq!(tree(&two.state), before, "nothing was written");
        let last = call(
            &resume_claude_with(&two, "claude-sonnet-5-5"),
            &Fakes::complete_run(),
        );
        assert_ne!(last.code, 2, "{:?}", last.stderr);
    }
    {
        // No reply: with no replied transfer, the old run counts as Claude with any model, and not as OpenAI.
        let none = Sandbox::new();
        legacy_claude_run(&none, |_| String::new());
        let before = tree(&none.state);
        let openai = call(
            &openai_build_args(&none, &["--resume", "run-0001"]),
            &Fakes {
                secrets: Some(Arc::new(FakeStore::holding(OPENAI_FAKE_KEY))),
                ..Fakes::complete_run()
            },
        );
        assert_eq!(openai.code, 2, "{:?}", openai.stderr);
        assert_eq!(
            openai.stderr[0],
            "error: run run-0001 began with provider anthropic, from before the provider was recorded; this resume names provider openai, model gpt-6.1-terra, effort xhigh, and a resume must name the same provider, model and effort; nothing was written or sent",
        );
        assert_eq!(tree(&none.state), before, "nothing was written");
        let any = call(
            &resume_claude_with(&none, "claude-sonnet-5-5"),
            &Fakes::complete_run(),
        );
        assert_ne!(any.code, 2, "{:?}", any.stderr);
    }
}

#[test]
fn a_recorded_effort_other_than_the_providers_is_read_and_only_a_resume_that_names_another_is_refused()
 {
    // The finished run is returned as stored, with its effort changed to another text: verify reads it, and a resume with
    // the default effort does not check it, since the run is complete (O96).
    {
        let finished = Sandbox::new();
        let network = built(&finished);
        edit_index(&finished, "run-0001", |line| {
            line.contains("\"kind\":\"run\"")
                .then(|| line.replace("\"effort\":null", "\"effort\":\"medium\""))
        });
        assert_eq!(finished.verify().code, 0, "any text effort is read");
        let again = call(
            &finished.build_args(&["--resume", "run-0001"]),
            &Fakes::default(),
        );
        assert_eq!(again.code, 0, "{:?}", again.stderr);
        assert_eq!(stdout_of(&again)["report"]["network"], network);
    }

    // A run that has not finished is refused for a resume that names the default effort, before anything is written.
    let stopped = Sandbox::new();
    let down = Fakes {
        outage_at: Some(1),
        ..Fakes::complete_run()
    };
    let first = call(
        &stopped.build_args_in_mode("live", &["--credentials", "keychain"]),
        &down,
    );
    assert_eq!(first.code, 4, "{:?}", first.stderr);
    edit_index(&stopped, "run-0001", |line| {
        line.contains("\"kind\":\"run\"")
            .then(|| line.replace("\"effort\":null", "\"effort\":\"medium\""))
    });
    let before = tree(&stopped.state);
    let refused = call(
        &stopped.build_args_in_mode(
            "live",
            &["--credentials", "keychain", "--resume", "run-0001"],
        ),
        &Fakes::complete_run(),
    );
    assert_eq!(refused.code, 2, "{:?}", refused.stderr);
    assert_eq!(
        refused.stderr[0],
        "error: run run-0001 began with provider anthropic, model claude-haiku-5-5, effort medium; this resume names provider anthropic, model claude-haiku-5-5, effort none, and a resume must name the same provider, model and effort; nothing was written or sent",
    );
    assert_eq!(tree(&stopped.state), before, "nothing was written");
}

// ---------------------------------------------------------------------------------------------------------------------
// The resume guard of `revise`'s new-checks step, and the provider choice (O101, O102).
// ---------------------------------------------------------------------------------------------------------------------

/// The new-checks flags of a live step: its model, its provider when one is named, its resume when one is given, and the
/// keychain. The hint of a stopped step names the same flags.
fn step_flags(model: &str, provider: Option<&str>, resume: Option<&str>) -> Vec<String> {
    let mut words: Vec<String> = [
        "--model",
        model,
        "--max-dollars",
        "1",
        "--max-new-obligations",
        "40",
    ]
    .iter()
    .map(|word| (*word).to_owned())
    .collect();
    if let Some(provider) = provider {
        words.extend(["--provider".to_owned(), provider.to_owned()]);
    }
    words.extend(
        ["--model-mode", "live", "--credentials", "keychain"]
            .iter()
            .map(|word| (*word).to_owned()),
    );
    if let Some(run) = resume {
        words.extend(["--resume".to_owned(), run.to_owned()]);
    }
    words
}

/// The arguments of a revise of `change` with the owned flags of a step.
fn revise_owned(sandbox: &Sandbox, change: &Path, flags: &[String]) -> Vec<String> {
    let borrowed: Vec<&str> = flags.iter().map(String::as_str).collect();
    revise_with(sandbox, change, &borrowed)
}

/// The refusal of a resume that names another identity than its run began with. Nothing is written or sent.
fn began_with(run: &str, began: &str, names: &str) -> String {
    format!(
        "error: run {run} began with {began}; this resume names {names}, and a resume must name the same provider, model and effort; nothing was written or sent"
    )
}

#[test]
fn an_openai_revise_step_stopped_by_the_runner_refuses_a_resume_with_another_provider_and_is_finished_by_its_own()
 {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let down = Fakes {
        secrets: Some(Arc::new(FakeStore::holding(OPENAI_FAKE_KEY))),
        outage_at: Some(2),
        ..guard_step()
    };

    let stopped = call(
        &revise_owned(
            &sandbox,
            &defect,
            &step_flags(OPENAI_MODEL, Some("openai"), None),
        ),
        &down,
    );

    assert_eq!(stopped.code, 4, "{:?}", stopped.stderr);
    assert_eq!(
        stopped.stderr[0],
        format!(
            "error: runner unavailable: the fixture runner is down; nothing was committed; resume with --resume run-0002 --model {OPENAI_MODEL} --max-dollars 1.000000 --max-new-obligations 40 --provider openai --model-mode live --credentials keychain"
        ),
        "{:?}",
        stopped.stderr
    );
    assert_eq!(
        recorded_model(&sandbox, "run-0002"),
        json!({"provider": "openai", "model": OPENAI_MODEL, "effort": "xhigh"})
    );
    let before = tree(&sandbox.state);

    // The run began with OpenAI. A resume that names Anthropic is refused before the key is read, a port is made, or a
    // scratch directory exists.
    let claude_key = Arc::new(FakeStore::holding(FAKE_KEY));
    let other_provider = Fakes {
        secrets: Some(Arc::clone(&claude_key)),
        script: guard_step().script,
        ..Fakes::default()
    };
    let refused = call(
        &revise_owned(
            &sandbox,
            &defect,
            &step_flags(MODEL, None, Some("run-0002")),
        ),
        &other_provider,
    );

    assert_eq!(refused.code, 2, "{:?}", refused.stderr);
    assert!(refused.stdout.is_none());
    assert_eq!(
        refused.stderr,
        vec![began_with(
            "run-0002",
            &format!("provider openai, model {OPENAI_MODEL}, effort xhigh"),
            &format!("provider anthropic, model {MODEL}, effort none"),
        )]
    );
    assert_eq!(claude_key.reads(), 0, "no key is read");
    assert!(
        other_provider.setups.lock().unwrap().is_empty(),
        "no port is made"
    );
    assert!(
        other_provider.scratches().is_empty(),
        "no check runner is made"
    );
    assert_eq!(tree(&sandbox.state), before, "nothing was written");

    // The right provider and model finish the run, and its key comes from the OpenAI item.
    let openai_key = Arc::new(FakeStore::holding(OPENAI_FAKE_KEY));
    let finish = Fakes {
        secrets: Some(Arc::clone(&openai_key)),
        script: guard_step().script,
        ..Fakes::default()
    };
    let resumed = call(
        &revise_owned(
            &sandbox,
            &defect,
            &step_flags(OPENAI_MODEL, Some("openai"), Some("run-0002")),
        ),
        &finish,
    );

    assert_eq!(resumed.code, 0, "{:?}", resumed.stderr);
    let checks = &stdout_of(&resumed)["report"]["new_checks"];
    assert_eq!(checks["run"], "run-0002", "{checks}");
    assert!(checks["stopped"].is_null(), "{checks}");
    assert_eq!(openai_key.sources(), vec![SecretSource::openai_keychain()]);
    assert_eq!(
        *finish.setups.lock().unwrap(),
        vec![(ModelMode::Live, None)],
        "the resume asks for the live port"
    );
    assert_no_openai_key(&sandbox, &resumed);
}

#[test]
fn a_claude_revise_step_stopped_by_the_runner_refuses_a_resume_with_another_model_and_is_finished_by_its_own()
 {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let down = Fakes {
        secrets: Some(Arc::new(FakeStore::holding(FAKE_KEY))),
        outage_at: Some(2),
        ..guard_step()
    };

    let stopped = call(
        &revise_owned(&sandbox, &defect, &step_flags(MODEL, None, None)),
        &down,
    );

    assert_eq!(stopped.code, 4, "{:?}", stopped.stderr);
    assert_eq!(
        recorded_model(&sandbox, "run-0002"),
        json!({"provider": "anthropic", "model": MODEL, "effort": null})
    );
    let before = tree(&sandbox.state);

    let claude_key = Arc::new(FakeStore::holding(FAKE_KEY));
    let other_model = Fakes {
        secrets: Some(Arc::clone(&claude_key)),
        script: guard_step().script,
        ..Fakes::default()
    };
    let refused = call(
        &revise_owned(
            &sandbox,
            &defect,
            &step_flags("claude-sonnet-5-5", None, Some("run-0002")),
        ),
        &other_model,
    );

    assert_eq!(refused.code, 2, "{:?}", refused.stderr);
    assert_eq!(
        refused.stderr,
        vec![began_with(
            "run-0002",
            &format!("provider anthropic, model {MODEL}, effort none"),
            "provider anthropic, model claude-sonnet-5-5, effort none",
        )]
    );
    assert_eq!(claude_key.reads(), 0, "no key is read");
    assert!(
        other_model.setups.lock().unwrap().is_empty(),
        "no port is made"
    );
    assert_eq!(tree(&sandbox.state), before, "nothing was written");

    let finish = Fakes {
        secrets: Some(Arc::clone(&claude_key)),
        script: guard_step().script,
        ..Fakes::default()
    };
    let resumed = call(
        &revise_owned(
            &sandbox,
            &defect,
            &step_flags(MODEL, None, Some("run-0002")),
        ),
        &finish,
    );

    assert_eq!(resumed.code, 0, "{:?}", resumed.stderr);
    let checks = &stdout_of(&resumed)["report"]["new_checks"];
    assert_eq!(checks["run"], "run-0002", "{checks}");
    assert!(checks["stopped"].is_null(), "{checks}");
    assert_eq!(
        claude_key.sources(),
        vec![SecretSource::anthropic_keychain()]
    );
}

#[test]
fn a_finished_revise_step_is_returned_as_stored_whatever_provider_or_model_the_resume_names() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let done = Fakes {
        secrets: Some(Arc::new(FakeStore::holding(OPENAI_FAKE_KEY))),
        script: guard_step().script,
        ..Fakes::default()
    };
    let first = call(
        &revise_owned(
            &sandbox,
            &defect,
            &step_flags(OPENAI_MODEL, Some("openai"), None),
        ),
        &done,
    );
    assert_eq!(first.code, 0, "{:?}", first.stderr);
    let before = tree(&sandbox.state);

    // A finished run is returned as stored, so a resume that names another provider or model is not refused (O96).
    let claude = Fakes {
        secrets: Some(Arc::new(FakeStore::holding(FAKE_KEY))),
        ..Fakes::default()
    };
    let repeat = call(
        &revise_owned(
            &sandbox,
            &defect,
            &step_flags(MODEL, None, Some("run-0002")),
        ),
        &claude,
    );

    assert_eq!(repeat.code, 0, "{:?}", repeat.stderr);
    assert_eq!(
        stdout_of(&repeat)["report"]["new_checks"]["run"],
        "run-0002",
        "{:?}",
        repeat.stdout
    );
    assert_eq!(tree(&sandbox.state), before, "nothing was written");
}

#[test]
fn a_revise_whose_model_is_of_the_other_provider_or_has_no_price_is_a_usage_error_that_writes_nothing()
 {
    let sandbox = Sandbox::new();
    built(&sandbox);
    let defect = sandbox.root.join("defect");
    write_tree(&defect, &defective_files());
    let before = tree(&sandbox.state);

    for (model, provider, message) in [
        (
            MODEL,
            "openai",
            "error: --model is a model of anthropic, not of openai",
        ),
        (
            OPENAI_MODEL,
            "anthropic",
            "error: --model is a model of openai, not of anthropic",
        ),
        (
            "gpt-unpriced",
            "openai",
            "error: --model is not a model with a price, so it is not an OpenAI model",
        ),
    ] {
        let env = Fakes {
            secrets: Some(Arc::new(FakeStore::holding(OPENAI_FAKE_KEY))),
            script: guard_step().script,
            ..Fakes::default()
        };
        let run = call(
            &revise_owned(&sandbox, &defect, &step_flags(model, Some(provider), None)),
            &env,
        );

        assert_eq!(run.code, 2, "{model} {provider}: {:?}", run.stderr);
        assert_eq!(run.stderr, vec![message.to_owned()]);
        assert!(run.stdout.is_none());
        assert!(env.setups.lock().unwrap().is_empty(), "{model}: no port");
        assert!(env.scratches().is_empty(), "{model}: no check runner");
        assert_eq!(tree(&sandbox.state), before, "{model}: nothing was written");
    }
}

#[test]
fn each_live_model_reads_its_key_from_its_own_keychain_item() {
    let claude = Sandbox::new();
    let anthropic_key = Arc::new(FakeStore::holding(FAKE_KEY));
    let env = Fakes {
        secrets: Some(Arc::clone(&anthropic_key)),
        ..Fakes::complete_run()
    };
    let run = call(
        &claude.build_args_in_mode("live", &["--credentials", "keychain"]),
        &env,
    );
    assert_eq!(run.code, 0, "{:?}", run.stderr);
    assert_eq!(
        anthropic_key.sources(),
        vec![SecretSource::anthropic_keychain()]
    );
    drop(claude);

    let openai = Sandbox::new();
    let openai_key = Arc::new(FakeStore::holding(OPENAI_FAKE_KEY));
    let env = Fakes {
        secrets: Some(Arc::clone(&openai_key)),
        ..Fakes::complete_run()
    };
    let run = call(&openai_build_args(&openai, &[]), &env);
    assert_eq!(run.code, 0, "{:?}", run.stderr);
    assert_eq!(openai_key.sources(), vec![SecretSource::openai_keychain()]);
}

/// The preflight of a live keychain build of `provider` and `model` over `state`, with the key `key` in its store.
fn live_setup<'a>(provider: ModelProvider, model: &'a str, state: &'a Path) -> ModelSetup<'a> {
    ModelSetup {
        mode: ModelMode::Live,
        provider,
        model,
        max_cost: Cost::from_micro_dollars(1_000_000),
        state,
        target: TARGET,
        credentials: Some(Credentials::Keychain),
        ant_profile: None,
        sign_in_failed: Rc::default(),
    }
}

#[test]
fn a_live_port_refuses_a_key_of_the_other_provider_and_is_made_for_its_own() {
    let dir = TempDir::new().expect("temp dir");
    let state = dir.path().join("state");
    fs::create_dir_all(&state).expect("state");
    let policy_dir = state.join("transfer-policy");
    fs::create_dir(&policy_dir).expect("policy directory");
    fs::set_permissions(&policy_dir, fs::Permissions::from_mode(0o700)).unwrap();
    for (provider, model) in [("anthropic", MODEL), ("openai", OPENAI_MODEL)] {
        let path = policy_dir.join(format!("{TARGET}.{provider}.json"));
        fs::write(
            &path,
            json!({"format":"hypertrial-transfer/1", "target":TARGET,
            "provider":provider, "model":model, "body_sha256":["0".repeat(64)]})
            .to_string(),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let claude = live_setup(ModelProvider::Anthropic, MODEL, &state);
    let openai = live_setup(ModelProvider::OpenAi, OPENAI_MODEL, &state);
    let key_for = |setup: &ModelSetup<'_>| {
        let fake = match setup.provider {
            ModelProvider::Anthropic => FAKE_KEY,
            ModelProvider::OpenAi => OPENAI_FAKE_KEY,
        };
        live_preflight_for_tests(&FakeStore::holding(fake), setup)
            .expect("the key")
            .expect("a credential")
    };
    let not_its_provider = "the live model's credential is not the credential of its provider";

    let refused = Production.models(&claude, Some(key_for(&openai)));
    assert_eq!(refused.err().as_deref(), Some(not_its_provider));
    let refused = Production.models(&openai, Some(key_for(&claude)));
    assert_eq!(refused.err().as_deref(), Some(not_its_provider));
    assert!(Production.models(&claude, Some(key_for(&claude))).is_ok());
    assert!(Production.models(&openai, Some(key_for(&openai))).is_ok());
}

#[test]
fn an_openai_rate_limit_holds_the_run_without_an_automatic_or_resumed_send() {
    let sandbox = Sandbox::new();
    let stub = StubAnthropic::start_openai(&stated_reply(), &[429]);
    let env = Fakes {
        secrets: Some(Arc::new(FakeStore::holding(OPENAI_FAKE_KEY))),
        stub_url: Some(stub.url.clone()),
        ..Fakes::default()
    };
    let first = call(&openai_build_args(&sandbox, &[]), &env);
    assert_ne!(first.code, 0, "{:?}", first.stderr);
    assert_eq!(stub.authorizations().len(), 1);
    let resumed = call(
        &openai_build_args(&sandbox, &["--resume", "run-0001"]),
        &env,
    );
    assert_ne!(resumed.code, 0, "{:?}", resumed.stderr);
    assert_eq!(
        stub.authorizations().len(),
        1,
        "resume requires reconciliation before sending"
    );
}

#[test]
fn verify_refuses_a_run_line_whose_model_field_is_of_another_shape_and_accepts_the_recorded_one() {
    let sandbox = Sandbox::new();
    built(&sandbox);
    assert_eq!(sandbox.verify().code, 0, "the recorded shape is accepted");

    for field in [
        json!("claude-haiku-5-5"),
        json!({"provider": "anthropic", "model": MODEL}),
        json!({"provider": "gemini", "model": MODEL, "effort": null}),
        json!({"provider": "openai", "model": "", "effort": "xhigh"}),
        json!({"provider": "anthropic", "model": MODEL, "effort": 3}),
    ] {
        let edited = edit_index(&sandbox, "run-0001", |line| {
            line.contains("\"kind\":\"run\"").then(|| {
                let mut value: Value = serde_json::from_str(line).expect("the run line");
                value["model"] = field.clone();
                value.to_string()
            })
        });
        assert_eq!(edited, 1, "the run line of {field}");

        let run = sandbox.verify();

        assert_eq!(run.code, 5, "{field}: {:?}", run.stdout);
        assert!(
            format!("{:?}", run.stdout)
                .contains("the run's model is not a provider, model and effort"),
            "{field}: {:?}",
            run.stdout
        );
    }
}

#[test]
fn an_old_run_whose_later_transfers_did_not_reply_is_still_named_by_its_last_reply() {
    // Its journal ends with a call that was not sent, under the model `none`, and a call that failed, under another Claude
    // model. Only a `replied` transfer counts (O102), so the run is still the model of its last reply.
    let sandbox = Sandbox::new();
    legacy_claude_run(&sandbox, |text| {
        let mut lines: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).expect("a journal line"))
            .collect();
        let intent = lines
            .iter()
            .find(|line| line["kind"] == "intent")
            .cloned()
            .expect("an intent");
        let replied = lines
            .iter()
            .rev()
            .find(|line| line["kind"] == "transfer" && line["outcome"] == "replied")
            .cloned()
            .expect("a replied transfer");
        for (call, model, outcome) in [
            ("call-run-0001-90", "none", "not_sent"),
            ("call-run-0001-91", "claude-sonnet-5-5", "failed"),
        ] {
            let mut intent = intent.clone();
            intent["call"] = json!(call);
            let mut transfer = replied.clone();
            transfer["call"] = json!(call);
            transfer["stage"] = intent["stage"].clone();
            transfer["model"] = json!(model);
            transfer["outcome"] = json!(outcome);
            transfer["charged"] = json!("0.000000");
            lines.push(intent);
            lines.push(transfer);
        }
        lines.iter().map(|line| format!("{line}\n")).collect()
    });
    let before = tree(&sandbox.state);

    let other = call(&resume_claude_with(&sandbox, MODEL), &Fakes::complete_run());

    assert_eq!(other.code, 2, "{:?}", other.stderr);
    assert!(
        other.stderr[0].contains(
            "began with provider anthropic, model scripted-model, effort none, from before"
        ),
        "{:?}",
        other.stderr
    );
    assert_eq!(tree(&sandbox.state), before, "nothing was written");

    let same = call(
        &resume_claude_with(&sandbox, "scripted-model"),
        &Fakes::complete_run(),
    );
    assert_ne!(same.code, 2, "{:?}", same.stderr);
}

#[test]
fn an_old_run_with_a_mismatched_settlement_stage_refuses_resume_without_writes() {
    let sandbox = Sandbox::new();
    legacy_claude_run(&sandbox, |text| {
        let mut lines: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).expect("a journal line"))
            .collect();
        let transfer = lines
            .iter_mut()
            .find(|line| line["kind"] == "transfer")
            .expect("a transfer");
        transfer["stage"] = json!("forged-unrelated-stage");
        lines.iter().map(|line| format!("{line}\n")).collect()
    });
    let before = tree(&sandbox.state);

    let resumed = call(
        &resume_claude_with(&sandbox, "scripted-model"),
        &Fakes::complete_run(),
    );

    assert_eq!(resumed.code, 5, "{:?}", resumed.stderr);
    assert!(
        resumed
            .stderr
            .iter()
            .any(|line| line.contains("a different stage from its intent")),
        "{:?}",
        resumed.stderr
    );
    assert_eq!(tree(&sandbox.state), before, "nothing was written");
}

// ---------------------------------------------------------------------------------------------------------------------
// Sources Disagree end to end (O106, O107), and the blocked checks of a revise (O108).
// ---------------------------------------------------------------------------------------------------------------------

const SOURCES: &str = "sources-disagree";

/// The sentence of the README that a stated claim cites: the line of the claim the sources tests give the README.
const README_LINE: (&str, u32, &str) = (
    "README.md",
    3,
    "When the queue is full, `enqueue` rejects the new item and leaves the size unchanged.",
);
/// The assertion of the fixture's test that a stated claim cites.
const TEST_LINE: (&str, u32, &str) = ("tests/test_queue.py", 11, "assert queue.size == 1");
/// The sentence of the spec file that the sources tests add to the fixture, which a stated claim cites.
const SPEC_LINE: (&str, u32, &str) = (
    "docs/spec.md",
    1,
    "A full queue rejects the new item and leaves the size unchanged.",
);

/// The spec file the sources tests add to the fixture, one sentence long.
fn spec_file() -> (&'static str, Vec<u8>) {
    ("docs/spec.md", format!("{}\n", SPEC_LINE.2).into_bytes())
}

/// A passage of a reply, as the citation check reads it: a line of one file.
fn passage(line: (&str, u32, &str)) -> Value {
    json!({"path": line.0, "start": line.1, "end": line.1, "quote": line.2})
}

/// A stated claim on enqueue that cites one line.
fn cites_claim(line: (&str, u32, &str), guarantee: &str) -> Value {
    json!({
        "subject": "waiting_queue.WaitingQueue.enqueue",
        "condition": "the queue is full",
        "guarantee": guarantee,
        "citations": [passage(line)],
        "assumptions": [],
    })
}

/// The reply that states three claims on enqueue, each citing a different file, so three pairs of Sources Disagree. The build
/// numbers them by their text: the spec's claim is `clm-0001`, the README's `clm-0002` and the test's `clm-0003`. The pairs are
/// in that order: the spec and the README, the spec and the test, the README and the test.
fn three_files_reply() -> Value {
    json!({"claims": [
        cites_claim(README_LINE, "enqueue rejects the new item and leaves the size unchanged"),
        cites_claim(TEST_LINE, "the size is one after an item is rejected"),
        cites_claim(SPEC_LINE, "a full queue rejects the new item"),
    ]})
}

/// The obligations of the three claims of `three_files_reply`, one each.
fn one_obligation_each() -> Value {
    json!({"obligations": [
        {"claim": 1, "subject": "waiting_queue.WaitingQueue.enqueue", "condition": "the queue is full", "guarantee": "enqueue rejects the item"},
        {"claim": 2, "subject": "waiting_queue.WaitingQueue.enqueue", "condition": "the queue is full", "guarantee": "the size is one"},
        {"claim": 3, "subject": "waiting_queue.WaitingQueue.enqueue", "condition": "the queue is full", "guarantee": "a full queue rejects"},
    ]})
}

/// The answer that judges a pair: its first passage and its second, in the order of the pair's claims' files.
fn judged_pair(
    disagree: bool,
    first: (&str, u32, &str),
    second: (&str, u32, &str),
    statement: &str,
) -> Value {
    json!({"disagree": disagree, "statement": statement, "first": passage(first), "second": passage(second)})
}

fn reply(stage: &'static str, value: Value) -> Scripted {
    Scripted::Reply {
        stage,
        reply: value,
        cost_micro: 1_000,
    }
}

/// The script of a build of `three_files_reply`, before its Sources Disagree stage, followed by `sources`: the answers of
/// that stage in the order its pairs are asked.
fn three_files_script(sources: Vec<Scripted>) -> Vec<Scripted> {
    let mut script = vec![
        Scripted::Reply {
            stage: "claims-stated",
            reply: three_files_reply(),
            cost_micro: 10_000,
        },
        reply("claims-inferred", json!({"claims": []})),
        reply("edges", json!({"edges": []})),
        reply("obligations", one_obligation_each()),
    ];
    script.extend((0..3).map(|_| reply("fidelity", fidelity_reply(&["part_of_claim"]))));
    script.extend((0..2).map(|_| reply("checks", checks_replies()[1].clone())));
    script.extend(sources);
    script
}

fn cut_off(times: usize) -> Vec<Scripted> {
    (0..times)
        .map(|_| Scripted::Truncated { stage: SOURCES })
        .collect()
}

/// The line of the pair of the spec and the README, which the first pair of `three_files_reply` is, once it is lost.
const LOST_SPEC_README: &str = "not judged, claims clm-0001 and clm-0002, in docs/spec.md and README.md: the answer reached the output limit";

#[test]
fn a_build_with_a_pair_lost_to_two_cut_off_answers_lists_it_and_counts_it() {
    let sandbox = Sandbox::with_extra(vec![spec_file()]);
    let mut sources = cut_off(2);
    sources.push(reply(SOURCES, judged_pair(false, SPEC_LINE, TEST_LINE, "")));
    sources.push(reply(
        SOURCES,
        judged_pair(false, README_LINE, TEST_LINE, ""),
    ));

    let built = call(
        &sandbox.build_args(&["--no-search"]),
        &Fakes {
            script: three_files_script(sources),
            ..Fakes::default()
        },
    );

    assert_eq!(built.code, 0, "stderr: {:?}", built.stderr);
    assert_eq!(
        built.stderr,
        [LOST_SPEC_README, "pairs of sources-disagree not judged: 1",]
    );
    let report = &stdout_of(&built)["report"];
    assert!(is_digest(&report["network"]), "{report}");
    assert_eq!(
        report["sources_cut_off"],
        json!([{"claims": ["clm-0001", "clm-0002"], "sources": ["docs/spec.md", "README.md"]}]),
    );

    let stored = reported(&sandbox, &sandbox.revision);
    assert_eq!(stored.code, 0, "stderr: {:?}", stored.stderr);
    assert!(stored.stderr.is_empty(), "{:?}", stored.stderr);
    assert_eq!(
        canonical(&stdout_of(&stored)["report"]),
        canonical(report),
        "the build's report, read back"
    );
    assert_eq!(sandbox.verify().code, 0);
}

#[test]
fn a_build_with_a_pair_lost_and_a_pair_refused_twice_counts_both() {
    let sandbox = Sandbox::with_extra(vec![spec_file()]);
    // The spec and the test: the first passage must be the spec's, so each reply is refused, and so is its repair.
    let refused = judged_pair(false, TEST_LINE, SPEC_LINE, "");
    let mut sources = cut_off(2);
    sources.push(reply(SOURCES, refused.clone()));
    sources.push(reply(SOURCES, refused));
    sources.push(reply(
        SOURCES,
        judged_pair(false, README_LINE, TEST_LINE, ""),
    ));

    let built = call(
        &sandbox.build_args(&["--no-search"]),
        &Fakes {
            script: three_files_script(sources),
            ..Fakes::default()
        },
    );

    assert_eq!(built.code, 0, "stderr: {:?}", built.stderr);
    assert_eq!(
        built.stderr,
        [LOST_SPEC_README, "pairs of sources-disagree not judged: 2",]
    );
    let report = &stdout_of(&built)["report"];
    assert_eq!(
        report["sources_cut_off"],
        json!([{"claims": ["clm-0001", "clm-0002"], "sources": ["docs/spec.md", "README.md"]}]),
    );
    let stored = reported(&sandbox, &sandbox.revision);
    assert_eq!(stored.code, 0, "stderr: {:?}", stored.stderr);
    assert_eq!(canonical(&stdout_of(&stored)["report"]), canonical(report));
}

#[test]
fn a_build_that_reaches_the_cut_off_limit_stops_with_one_line_and_its_resume_completes() {
    let sandbox = Sandbox::with_extra(vec![spec_file()]);

    // Three pairs, and the limit is three: the third lost pair stops the build.
    let stopped = call(
        &sandbox.build_args(&["--no-search"]),
        &Fakes {
            script: three_files_script(cut_off(6)),
            ..Fakes::default()
        },
    );

    assert_eq!(stopped.code, 3, "stderr: {:?}", stopped.stderr);
    assert_eq!(
        stopped.stderr,
        [
            "stopped sources-disagree: pairs lost to answers cut off at the output limit: 3; resume with --resume run-0001",
        ],
        "a stopped build prints its stop line only"
    );
    let report = &stdout_of(&stopped)["report"];
    assert!(report["network"].is_null(), "{report}");
    assert_eq!(report["error"]["stage"], SOURCES);
    assert_eq!(sandbox.verify().code, 0);

    // The resume asks the three pairs again, and every answer is a judgement.
    let resumed = call(
        &sandbox.build_args(&["--no-search", "--resume", "run-0001"]),
        &Fakes {
            script: vec![
                reply(SOURCES, judged_pair(false, SPEC_LINE, README_LINE, "")),
                reply(SOURCES, judged_pair(false, SPEC_LINE, TEST_LINE, "")),
                reply(SOURCES, judged_pair(false, README_LINE, TEST_LINE, "")),
            ],
            ..Fakes::default()
        },
    );

    assert_eq!(resumed.code, 0, "stderr: {:?}", resumed.stderr);
    assert!(resumed.stderr.is_empty(), "{:?}", resumed.stderr);
    let report = &stdout_of(&resumed)["report"];
    assert!(is_digest(&report["network"]), "{report}");
    assert!(report["error"].is_null(), "{report}");
    assert!(report.get("sources_cut_off").is_none(), "{report}");
    assert_eq!(sandbox.verify().code, 0);
}

/// Whether `needle` is in `haystack`.
fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

/// The digest of the harness the fake check runner names in its logs.
fn harness_digest() -> String {
    Digest::of_bytes(b"fixture harness").to_string()
}

/// The digest of empty output, as the harness records an empty stream.
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// The log a harness run of `body` writes, in the form of `hypertrial-adapter-log/2` (O92): the body's run, with each step
/// matched. When `raised_at` is a step, that step's call raises `ValueError` and the steps after it are skipped, as the
/// harness writes a break. The control and the witness runs are left out, since the reader takes the body's run only.
fn harness_log(
    body: &Value,
    inputs: &CheckInputs,
    snapshot: &Snapshot,
    raised_at: Option<usize>,
) -> Vec<u8> {
    let steps_of: Vec<Value> = body["steps"].as_array().cloned().unwrap_or_default();
    let mut steps = Vec::new();
    let mut entered: BTreeMap<String, usize> = BTreeMap::new();
    for (index, step) in steps_of.iter().enumerate() {
        let operation = step["call"]["operation"].as_str().unwrap_or_default();
        let observations = step["observations"].as_array().cloned().unwrap_or_default();
        // The shapes of the adapter's log (normal_run_log.json): a raised call has no `form`, a skipped call has a reason,
        // and a reading has an `outcome` with its `expected` value, whatever its status.
        let skipped_reading = |reason: &str, observation: &Value| {
            json!({
                "outcome": {"expected": {"form": true, "value": observation["value"]}, "reason": reason, "status": "skipped"},
                "status": "skipped",
            })
        };
        let (status, call, observed, last_mismatch) = match raised_at {
            Some(at) if index == at => (
                "mismatched",
                json!({"status": "raised", "name": "ValueError", "matches": [], "message": "capacity must not be one"}),
                observations
                    .iter()
                    .map(|observation| {
                        skipped_reading(
                            "the WaitingQueue instance was left absent by a mismatch",
                            observation,
                        )
                    })
                    .collect(),
                json!(index),
            ),
            Some(at) if index > at => (
                "skipped",
                json!({"status": "skipped", "reason": "the WaitingQueue instance was left absent by a mismatch"}),
                observations
                    .iter()
                    .map(|observation| skipped_reading("the step did not run", observation))
                    .collect(),
                Value::Null,
            ),
            _ => {
                let call = match step["expect"]["raises"].as_str() {
                    Some(name) => {
                        json!({"status": "raised", "name": name, "matches": [name], "message": ""})
                    }
                    None => json!({"form": true, "status": "returned", "value": null}),
                };
                let observed: Vec<Value> = observations
                    .iter()
                    .map(|observation| json!({
                        "outcome": {"expected": {"form": true, "value": observation["value"]}, "form": true, "status": "returned", "value": observation["value"]},
                        "status": "matched",
                    }))
                    .collect();
                ("matched", call, observed, Value::Null)
            }
        };
        let symbol = format!("{PACKAGE}.{operation}");
        let mut reached_here = Vec::new();
        if status != "skipped" {
            entered.entry(symbol.clone()).or_insert(index);
            reached_here.push(symbol.clone());
        }
        let mismatch_reached: Vec<String> = if status == "mismatched" {
            reached_here.clone()
        } else {
            Vec::new()
        };
        steps.push(json!({
            "index": index, "rounds": 1, "round": null, "status": status, "call": call,
            "observations": observed, "reached": reached_here, "mismatch_reached": mismatch_reached, "last_mismatch": last_mismatch,
        }));
    }
    let reached_all: Vec<&String> = entered.keys().collect();
    let outcome = if raised_at.is_some() {
        "failed"
    } else {
        "passed"
    };
    let log = json!({
        "format": "hypertrial-adapter-log/2",
        "harness": {"name": "python", "sha256": harness_digest()},
        "package": PACKAGE,
        "purpose": if raised_at.is_some() { "changed" } else { "base" },
        "result": inputs.result_id.as_str(),
        "revision": inputs.revision.as_str(),
        "runs": [{
            "image_id": "fixture-image",
            "outcome": outcome,
            "reason": null,
            "report": {
                "entered": entered,
                "harness_sha256": harness_digest(),
                "interpreter": "3.14.5",
                "isolation": "non-dumpable",
                "outcome": outcome,
                "reached": reached_all,
                "reason": null,
                "report": "hypertrial-trace-report",
                "steps": steps,
                "target": {"exit_code": 0, "stderr_bytes": 0, "stderr_sha256": EMPTY_SHA256, "stdout_bytes": 0, "stdout_sha256": EMPTY_SHA256},
                "version": 2,
            },
            "role": "body",
            "runner": {"log_digest": Digest::of_bytes(b"fixture runner").to_string(), "outcome": "exited:0", "stderr_sha256": EMPTY_SHA256, "stderr_truncated": false, "stdout_sha256": EMPTY_SHA256, "stdout_truncated": false},
            "trace_sha256": Digest::of_bytes(body.to_string().as_bytes()).to_string(),
        }],
        "snapshot": {"tree_sha256": snapshot.digest().to_string()},
    });
    serde_json::to_vec(&log).expect("a log")
}

/// The fixture with one sentence added to its README after the cited line, so the changed document has the same citations.
fn readme_changed_files() -> Vec<(&'static str, Vec<u8>)> {
    fixture_files()
        .into_iter()
        .map(|(name, bytes)| {
            if name == "README.md" {
                let mut text = bytes;
                text.extend_from_slice(b"\nA full queue is a queue at its capacity.\n");
                (name, text)
            } else {
                (name, bytes)
            }
        })
        .chain(std::iter::once(spec_file()))
        .collect()
}

/// The fixture with a constructor that raises `ValueError` for a capacity of two, and nothing else changed. The enqueue
/// check's first call is that constructor with a capacity of two, so the check breaks before its subject is entered (O108).
fn constructor_raises_files() -> Vec<(&'static str, Vec<u8>)> {
    fixture_files()
        .into_iter()
        .map(|(name, bytes)| {
            if name == GUARDED_FILE {
                let text = String::from_utf8(bytes).expect("utf-8");
                assert_eq!(text.matches("    def __init__(self, capacity):\n").count(), 1);
                let changed = text.replace(
                    "    def __init__(self, capacity):\n",
                    "    def __init__(self, capacity):\n        if capacity == 2:\n            raise ValueError(\"capacity must not be two\")\n",
                );
                (name, changed.into_bytes())
            } else {
                (name, bytes)
            }
        })
        .collect()
}

/// The answers that judge the three pairs of `three_files_reply` in agreement, in the order they are asked.
fn all_agree() -> Vec<Scripted> {
    vec![
        reply(SOURCES, judged_pair(false, SPEC_LINE, README_LINE, "")),
        reply(SOURCES, judged_pair(false, SPEC_LINE, TEST_LINE, "")),
        reply(SOURCES, judged_pair(false, README_LINE, TEST_LINE, "")),
    ]
}

const QUESTION: &str = "should a full queue reject the new item, as the spec says";

#[test]
fn a_revise_with_new_checks_asks_the_pairs_of_a_changed_document_and_lists_the_one_judged_to_disagree()
 {
    let sandbox = Sandbox::with_extra(vec![spec_file()]);
    let built = call(
        &sandbox.build_args(&["--no-search"]),
        &Fakes {
            script: three_files_script(all_agree()),
            ..Fakes::default()
        },
    );
    assert_eq!(built.code, 0, "stderr: {:?}", built.stderr);

    // The README changed, so the pairs with the README are asked again: the spec and the README, then the README and the test.
    let change = sandbox.root.join("readme");
    write_tree(&change, &readme_changed_files());
    let revision_script = vec![
        reply(SOURCES, judged_pair(true, SPEC_LINE, README_LINE, QUESTION)),
        reply(SOURCES, judged_pair(false, README_LINE, TEST_LINE, "")),
    ];
    let revised = call(
        &revise_with(&sandbox, &change, &STEP_FLAGS),
        &Fakes {
            script: revision_script,
            ..Fakes::default()
        },
    );

    assert_eq!(revised.code, 0, "stderr: {:?}", revised.stderr);
    let report = &stdout_of(&revised)["report"];
    let expected_suspected = json!([{
        "question": QUESTION,
        "claims": ["clm-0001", "clm-0002"],
        "sources": ["docs/spec.md", "README.md"],
        "reasons": ["the model judged the quoted passages of docs/spec.md and README.md to disagree"],
    }]);
    assert_eq!(report["suspected"], expected_suspected, "{report}");
    assert_eq!(
        revised.stderr,
        [
            format!("question for claims clm-0001 and clm-0002, in docs/spec.md and README.md: {QUESTION}"),
            "new checks run-0002: 0 claims selected, 0 checks kept, 0 obligations dropped, 0 not expressible".to_owned(),
            "cost of the new checks: 0.002000 dollars".to_owned(),
        ],
    );

    let revised_revision = report["revision"].as_str().expect("revision").to_owned();
    let stored = reported(&sandbox, &revised_revision);
    assert_eq!(stored.code, 0, "stderr: {:?}", stored.stderr);
    assert_eq!(
        canonical(&stdout_of(&stored)["report"]),
        canonical(report),
        "the revise's report, read back"
    );

    // A repeat returns the stored report, and asks nothing: it prints no question.
    let repeat = call(
        &revise_with(&sandbox, &change, &STEP_FLAGS),
        &Fakes::default(),
    );
    assert_eq!(repeat.code, 0, "stderr: {:?}", repeat.stderr);
    assert!(repeat.stderr.is_empty(), "{:?}", repeat.stderr);
    assert_eq!(stdout_of(&repeat)["already_applied"], true);
    assert_eq!(canonical(&stdout_of(&repeat)["report"]), canonical(report));
}

#[test]
fn a_plain_revise_with_a_blocked_check_names_its_step_and_its_unchecked_claim_and_repeats_quietly()
{
    let sandbox = Sandbox::new();
    let built = call(
        &sandbox.build_args(&[]),
        &Fakes {
            harness_logs: true,
            ..Fakes::complete_run()
        },
    );
    assert_eq!(built.code, 0, "stderr: {:?}", built.stderr);

    let change = sandbox.root.join("constructor");
    write_tree(&change, &constructor_raises_files());
    let revise_args = sandbox.args(
        "revise",
        &["--base", &sandbox.revision, "--change-dir", path(&change)],
    );
    let revised = call(
        &revise_args,
        &Fakes {
            harness_logs: true,
            ..Fakes::default()
        },
    );

    assert_eq!(revised.code, 0, "stderr: {:?}", revised.stderr);
    let report = &stdout_of(&revised)["report"];
    let [finding] = report["findings"].as_array().expect("findings").as_slice() else {
        panic!("one finding, got {report}");
    };
    assert_eq!(finding["kind"], "step_changed", "{finding}");
    assert_eq!(finding["operation"], "waiting_queue.WaitingQueue.__init__");
    assert_eq!(finding["change"], "raised");
    assert_eq!(finding["exception"], "ValueError");
    let check = finding["check"].as_str().expect("the check").to_owned();
    assert_eq!(
        revised.stderr,
        [
            format!(
                "finding step changed waiting_queue.WaitingQueue.__init__: raised at check {check}"
            ),
            "claims that could not be checked: 1".to_owned(),
        ],
    );
    let [entry] = report["unchecked"]
        .as_array()
        .expect("unchecked")
        .as_slice()
    else {
        panic!("one unchecked entry, got {report}");
    };
    assert_eq!(entry["checks"], json!([check]));
    assert_eq!(entry["operation"], "waiting_queue.WaitingQueue.__init__");
    assert_eq!(entry["change"], "raised");
    assert_eq!(entry["exception"], "ValueError");

    let revised_revision = report["revision"].as_str().expect("revision").to_owned();
    let stored = reported(&sandbox, &revised_revision);
    assert_eq!(stored.code, 0, "stderr: {:?}", stored.stderr);
    assert!(stored.stderr.is_empty(), "{:?}", stored.stderr);
    assert_eq!(
        canonical(&stdout_of(&stored)["report"]),
        canonical(report),
        "the revise's report, read back"
    );

    // A repeat of the plain revise returns the stored report and prints neither line.
    let repeat = call(&revise_args, &Fakes::default());
    assert_eq!(repeat.code, 0, "stderr: {:?}", repeat.stderr);
    assert!(repeat.stderr.is_empty(), "{:?}", repeat.stderr);
    assert_eq!(stdout_of(&repeat)["already_applied"], true);
    assert_eq!(canonical(&stdout_of(&repeat)["report"]), canonical(report));
}

#[test]
fn prepared_body_is_inspected_authorized_and_resumed_without_sending_earlier() {
    let sandbox = Sandbox::new();
    let prepare = Fakes::default();
    let stopped = call(&sandbox.build_args_in_mode("prepare", &[]), &prepare);
    assert_eq!(stopped.code, 3, "{:?}", stopped.stderr);
    assert_eq!(stdout_of(&stopped)["report"]["run"], "run-0001");
    assert_eq!(stdout_of(&stopped)["report"]["spent_usd"], "0.000000");
    let model = Digest::of_bytes(MODEL.as_bytes()).to_string();
    let folder = sandbox
        .state
        .join("transfer-prepared")
        .join(TARGET)
        .join("anthropic")
        .join(model);
    let paths: Vec<_> = fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(paths.len(), 1);
    let body = fs::read(&paths[0]).unwrap();
    let digest = Digest::of_bytes(&body).to_string();
    assert_eq!(paths[0].file_stem().unwrap().to_str().unwrap(), digest);
    let policy_dir = sandbox.state.join("transfer-policy");
    fs::create_dir(&policy_dir).unwrap();
    fs::set_permissions(&policy_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let policy = policy_dir.join(format!("{TARGET}.anthropic.json"));
    fs::write(&policy,json!({"format":"hypertrial-transfer/1","target":TARGET,"provider":"anthropic","model":MODEL,"body_sha256":["0".repeat(64)]}).to_string()).unwrap();
    let stub = StubAnthropic::start(&stated_reply(), &[]);
    let live = Fakes {
        ant: Ant::At(stand_in_token(&sandbox.root, TOKEN)),
        stub_url: Some(stub.url.clone()),
        enforce_test_policy: true,
        ..Fakes::default()
    };
    let resumed =
        || sandbox.build_args_in_mode("live", &["--credentials", "ant", "--resume", "run-0001"]);
    let denied = call(&resumed(), &live);
    assert_eq!(denied.code, 3, "{:?}", denied.stderr);
    assert!(stub.authorizations().is_empty());
    fs::write(&policy,json!({"format":"hypertrial-transfer/1","target":TARGET,"provider":"anthropic","model":MODEL,"body_sha256":[digest]}).to_string()).unwrap();
    let allowed = call(&resumed(), &live);
    assert_eq!(allowed.code, 3, "{:?}", allowed.stderr);
    assert_eq!(stub.authorizations().len(), 1);
    assert_eq!(stdout_of(&allowed)["report"]["run"], "run-0001");
    let next = call(
        &sandbox.build_args_in_mode("prepare", &["--resume", "run-0001"]),
        &prepare,
    );
    assert_eq!(next.code, 3, "{:?}", next.stderr);
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
    assert_eq!(stub.authorizations().len(), 1);
}
