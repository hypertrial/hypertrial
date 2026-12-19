//! In-process fakes of every port, for tests of this crate and of crates that depend on it. Built with the `fake`
//! feature, or for this crate's own tests.
//!
//! Each fake records what it was asked, so a test can check that a cost was counted, a check was not run, or a model
//! was not called. The fakes never touch the network, a model or a container.

use crate::Error;
use crate::ports::{
    CheckInputs, CheckOutcome, CheckRunError, CheckRunner, Clock, IdKind, IdSource, ModelCallError,
    ModelCalls, ModelReply, ModelRequest, NonceSource, RunEnvironment, Timestamp,
};
use hypertrial_contracts::{Check, Cost, RecordId};
use hypertrial_repository::Snapshot;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks a fake's state. A poisoned lock is still read, because a fake's state is only ever appended to.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A model that replies from a script, keyed by stage, and records every request. An unscripted call fails with
/// nothing charged.
#[derive(Debug, Default)]
pub struct FakeModel {
    scripted: Mutex<Vec<(String, Result<ModelReply, ModelCallError>)>>,
    requests: Mutex<Vec<ModelRequest>>,
}

impl FakeModel {
    /// A model with no script.
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues `reply` as the answer to the next call of `stage`.
    pub fn script(&self, stage: &str, reply: Result<ModelReply, ModelCallError>) {
        locked(&self.scripted).push((stage.to_owned(), reply));
    }

    /// Every request received, in order.
    pub fn requests(&self) -> Vec<ModelRequest> {
        locked(&self.requests).clone()
    }
}

impl ModelCalls for FakeModel {
    fn call(&self, request: &ModelRequest) -> Result<ModelReply, ModelCallError> {
        locked(&self.requests).push(request.clone());
        let mut scripted = locked(&self.scripted);
        match scripted
            .iter()
            .position(|(stage, _)| stage == request.stage.as_str())
        {
            Some(index) => scripted.remove(index).1,
            None => Err(ModelCallError::Failed {
                charged: Cost::from_micro_dollars(0),
            }),
        }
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
