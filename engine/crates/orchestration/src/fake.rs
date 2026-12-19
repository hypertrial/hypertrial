//! In-process fakes of every port, for tests of this crate and of crates that depend on it. Built with the `fake`
//! feature, or for this crate's own tests.
//!
//! Each fake records what it was asked, so a test can check that a cost was counted, a check was not run, or a model
//! was not called. The fakes never touch the network, a model or a container.

use crate::Error;
use crate::ports::{
    CheckInputs, CheckOutcome, CheckRunError, CheckRunner, Clock, IdKind, IdSource, ModelCallError,
    ModelCalls, ModelReply, ModelRequest, NonceSource, RunEnvironment, Stub, Timestamp,
};
use hypertrial_contracts::{
    Artifact, Check, CheckResult, Common, Correspondence, Cost, Coverage, CoverageDegree, Digest,
    Method, Provenance, RecordId, RunOutcome,
};
use hypertrial_repository::Snapshot;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks a fake's state. A poisoned lock is still read, because a fake's state is only ever appended to.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a scripted reply is keyed by: the stage that makes the call, or one call's identifier.
#[derive(Debug)]
enum Key {
    Stage(String),
    Call(String),
}

/// A model that replies from a script and records every request.
///
/// A reply is keyed by stage (the next call of that stage takes it) or by call identifier (that call takes it, and it
/// is preferred to a stage reply). Every outcome echoes the request's call, as the adapter does, whatever call the
/// script held. A call with no script fails with nothing charged. [`ModelCalls::worst_case`] returns the cost set by
/// [`FakeModel::set_worst_case`], or zero.
#[derive(Debug, Default)]
pub struct FakeModel {
    scripted: Mutex<Vec<(Key, Result<ModelReply, ModelCallError>)>>,
    requests: Mutex<Vec<ModelRequest>>,
    worst_case: Mutex<Option<Cost>>,
}

impl FakeModel {
    /// A model with no script.
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues `reply` as the answer to the next call of `stage`.
    pub fn script(&self, stage: &str, reply: Result<ModelReply, ModelCallError>) {
        locked(&self.scripted).push((Key::Stage(stage.to_owned()), reply));
    }

    /// Queues `reply` as the answer to the call with identifier `call`, whatever its stage.
    pub fn script_call(&self, call: &RecordId, reply: Result<ModelReply, ModelCallError>) {
        locked(&self.scripted).push((Key::Call(call.as_str().to_owned()), reply));
    }

    /// Sets the worst case that every request reports.
    pub fn set_worst_case(&self, cost: Cost) {
        *locked(&self.worst_case) = Some(cost);
    }

    /// Every request received, in order.
    pub fn requests(&self) -> Vec<ModelRequest> {
        locked(&self.requests).clone()
    }
}

impl ModelCalls for FakeModel {
    fn worst_case(&self, _request: &ModelRequest) -> Result<Cost, ModelCallError> {
        Ok(locked(&self.worst_case).unwrap_or(Cost::from_micro_dollars(0)))
    }

    fn call(&self, request: &ModelRequest) -> Result<ModelReply, ModelCallError> {
        locked(&self.requests).push(request.clone());
        let mut scripted = locked(&self.scripted);
        let by_call = scripted
            .iter()
            .position(|(key, _)| matches!(key, Key::Call(call) if call == request.call.as_str()));
        let by_stage = || {
            scripted.iter().position(
                |(key, _)| matches!(key, Key::Stage(stage) if stage == request.stage.as_str()),
            )
        };
        let outcome = match by_call.or_else(by_stage) {
            Some(index) => scripted.remove(index).1,
            None => Err(ModelCallError::Failed {
                call: request.call.clone(),
                charged: Cost::from_micro_dollars(0),
            }),
        };
        echo(request, outcome)
    }
}

/// The outcome with the request's call written into it, as the adapter echoes it. A budget stop names no call.
fn echo(
    request: &ModelRequest,
    outcome: Result<ModelReply, ModelCallError>,
) -> Result<ModelReply, ModelCallError> {
    match outcome {
        Ok(reply) => Ok(ModelReply {
            call: request.call.clone(),
            ..reply
        }),
        Err(ModelCallError::Refused { charged, .. }) => Err(ModelCallError::Refused {
            call: request.call.clone(),
            charged,
        }),
        Err(ModelCallError::Failed { charged, .. }) => Err(ModelCallError::Failed {
            call: request.call.clone(),
            charged,
        }),
        Err(stop @ ModelCallError::BudgetStop { .. }) => Err(stop),
    }
}

/// A check runner that returns scripted outcomes keyed by check identifier, and counts the runs it was asked for. A
/// check with no script does not run: its error says so.
#[derive(Debug)]
pub struct FakeChecks {
    environment: RunEnvironment,
    outcomes: Mutex<HashMap<String, Result<CheckOutcome, CheckRunError>>>,
    runs: Mutex<Vec<String>>,
}

impl FakeChecks {
    /// A runner that reports `environment`.
    pub fn new(environment: RunEnvironment) -> Self {
        Self {
            environment,
            outcomes: Mutex::new(HashMap::new()),
            runs: Mutex::new(Vec::new()),
        }
    }

    /// Sets what running the check with identifier `check_id` returns.
    pub fn script(&self, check_id: &str, outcome: Result<CheckOutcome, CheckRunError>) {
        locked(&self.outcomes).insert(check_id.to_owned(), outcome);
    }

    /// How many runs were asked for, including those that did not run.
    pub fn calls(&self) -> usize {
        locked(&self.runs).len()
    }
}

impl CheckRunner for FakeChecks {
    fn environment(&self) -> RunEnvironment {
        self.environment.clone()
    }

    fn run_check(
        &self,
        _snapshot: &Snapshot,
        check: &Check,
        _inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        let id = check.common.id.as_str().to_owned();
        locked(&self.runs).push(id.clone());
        locked(&self.outcomes).get(&id).cloned().unwrap_or_else(|| {
            Err(CheckRunError {
                reason: format!("no scripted outcome for {id}"),
            })
        })
    }
}

/// What a scripted stub run reports. The fake builds the outcome from the inputs it is given, so the result carries the
/// identifier and revision of that run, as a real runner's does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    /// The result's outcome.
    pub outcome: RunOutcome,
    /// The outcome of the failing control.
    pub control: RunOutcome,
    /// Whether the witness reached the case.
    pub witness_reached: bool,
}

/// A check runner that returns scripted stub verdicts keyed by check and stub name, and counts the stub runs it was asked
/// for. A stub with no script does not run.
#[derive(Debug, Default)]
pub struct FakeStubs {
    verdicts: Mutex<HashMap<(String, String), Result<Verdict, CheckRunError>>>,
    runs: Mutex<Vec<(String, String)>>,
}

impl FakeStubs {
    /// A runner with no scripts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets what running `check_id` against the stub named `stub` reports.
    pub fn script(&self, check_id: &str, stub: &str, verdict: Result<Verdict, CheckRunError>) {
        locked(&self.verdicts).insert((check_id.to_owned(), stub.to_owned()), verdict);
    }

    /// Every stub run asked for, as (check, stub) names, in order, including those that did not run.
    pub fn runs(&self) -> Vec<(String, String)> {
        locked(&self.runs).clone()
    }
}

impl CheckRunner for FakeStubs {
    fn environment(&self) -> RunEnvironment {
        RunEnvironment {
            harness_sha256: Digest::of_bytes(b"fake harness"),
            image_id: "fake-image".to_owned(),
        }
    }

    fn run_check(
        &self,
        _snapshot: &Snapshot,
        _check: &Check,
        _inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        Err(CheckRunError {
            reason: "FakeStubs runs no checks".to_owned(),
        })
    }

    fn run_stub(
        &self,
        _snapshot: &Snapshot,
        check: &Check,
        stub: &Stub,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        let check_id = check.common.id.as_str().to_owned();
        let stub_name = stub.name();
        locked(&self.runs).push((check_id.clone(), stub_name.clone()));
        let verdict = locked(&self.verdicts)
            .get(&(check_id.clone(), stub_name.clone()))
            .cloned()
            .unwrap_or_else(|| {
                Err(CheckRunError {
                    reason: format!("no scripted verdict for {check_id} under {stub_name}"),
                })
            })?;
        let log = format!("stub {stub_name} under {check_id}\n").into_bytes();
        let result = CheckResult {
            common: Common {
                id: inputs.result_id.clone(),
                revision: inputs.revision.clone(),
                provenance: Provenance::Engine,
            },
            outcome: verdict.outcome,
            control_outcome: verdict.control,
            witness_reached: verdict.witness_reached,
            artifact: Artifact::Source,
            method: Method::Trace,
            coverage: Coverage::new(CoverageDegree::Sampled, Vec::new(), Vec::new()).map_err(
                |error| CheckRunError {
                    reason: error.to_string(),
                },
            )?,
            correspondence: Correspondence::Tested,
            log_digest: Digest::of_bytes(&log),
        };
        Ok(CheckOutcome { result, log })
    }
}

/// A clock that always reads the same instant.
#[derive(Debug, Clone)]
pub struct FixedClock(pub Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0.clone()
    }
}

/// A nonce source that counts from zero: `nonce-000000`, `nonce-000001`, and so on.
#[derive(Debug, Default)]
pub struct CounterNonce(AtomicU64);

impl NonceSource for CounterNonce {
    fn next_nonce(&self) -> String {
        format!("nonce-{:06}", self.0.fetch_add(1, Ordering::Relaxed))
    }
}

/// An id source that counts per kind from one: `clm-0001`, `clm-0002`, and so on.
#[derive(Debug, Default)]
pub struct CounterIds(Mutex<BTreeMap<&'static str, u64>>);

impl IdSource for CounterIds {
    fn allocate(&self, kind: IdKind) -> Result<RecordId, Error> {
        let mut counters = locked(&self.0);
        let counter = counters.entry(kind.prefix()).or_insert(0);
        *counter += 1;
        RecordId::new(&format!("{}-{:04}", kind.prefix(), counter)).map_err(|source| {
            Error::Encode {
                reason: source.to_string(),
            }
        })
    }
}
