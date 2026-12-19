//! Stage S7: the search for useless implementations (V2-007). No model is called. For each subject of a corroborated claim,
//! each of the five fixed kinds is applied as a stub, and every check of that subject runs against it. The runs are
//! judged by `decision::judge_search`, and the survivors that the V2-004 gate raises are listed for stage S8.
//!
//! A stub run counts on its own facts: its control must fail and its witness must reach the case under the stub. The
//! revision-1 run's facts are not reused (open decision O1), because a stub changes what the witness reaches, and no
//! result is reused (D2). Each stub run is indexed as it completes, as a check is. A resumed search re-derives each indexed
//! run from its stored result and refuses a line that does not match, as S5 does.

use super::execute::{claim_of, mismatch};
use super::inventory::Inventory;
use super::state::{SearchEntry, StageOut, State, Survivor};
use super::{BuildError, Halt, Run, Step};
use crate::ports::{CheckInputs, CheckOutcome, CheckRunError, IdKind, Stub, StubKind};
use hypertrial_contracts::{
    Check, CheckResult, ClaimStatus, Digest, Network, Record, RecordId, RunOutcome, Symbol,
};
use hypertrial_decision::{
    Finding, ImplementationRuns, SearchOutcome, SearchVerdict, judge_search, survivor_findings,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The stage's name, as the index and the report name it.
pub(crate) const STAGE: &str = "search";

/// The search's cost in stub runs, as the report states it. A stub run is a harness run, and it costs no model spend.
pub(crate) const FORMULA: &str =
    "stub runs = 5 kinds x the checks of each subject of a corroborated claim; model calls = 0";

/// A subject of a corroborated claim, and the checks of the claims about it, in identifier order.
struct Subject {
    symbol: Symbol,
    checks: Vec<Check>,
}

/// The subjects of the corroborated claims, in symbol order, each with its checks.
fn subjects(state: &State) -> Vec<Subject> {
    let mut by_symbol: BTreeMap<Symbol, Vec<Check>> = BTreeMap::new();
    for record in state.records.values() {
        if let Record::Claim(claim) = record
            && claim.status() == ClaimStatus::Corroborated
        {
            by_symbol.entry(claim.subject().clone()).or_default();
        }
    }
    let discharges: BTreeMap<&RecordId, &RecordId> = state
        .records
        .values()
        .filter_map(|record| match record {
            Record::Discharges(edge) => Some((edge.from.id(), edge.to.id())),
            _ => None,
        })
        .collect();
    for record in state.records.values() {
        let Record::Check(check) = record else {
            continue;
        };
        let Some(obligation) = discharges.get(&check.common.id) else {
            continue;
        };
        let Some(claim) = claim_of(state, obligation) else {
            continue;
        };
        if let Some(checks) = by_symbol.get_mut(claim.subject()) {
            checks.push(check.clone());
        }
    }
    by_symbol
        .into_iter()
        .map(|(symbol, checks)| Subject { symbol, checks })
        .collect()
}

/// The stub runs the search makes when it runs: each kind, on each subject, against each check of that subject.
pub(crate) fn planned_runs(state: &State) -> u64 {
    let checks: usize = subjects(state)
        .iter()
        .map(|subject| subject.checks.len())
        .sum();
    let checks = u64::try_from(checks).unwrap_or(u64::MAX);
    checks.saturating_mul(u64::try_from(StubKind::ALL.len()).unwrap_or(u64::MAX))
}

/// Runs the search over the corroborated claims of the state, and returns its verdicts, its survivors and the object that
/// holds every stub run.
pub(crate) fn run(run: &mut Run<'_>, inventory: &Inventory, state: &State) -> Step<StageOut> {
    let mut runs: Vec<ImplementationRuns> = Vec::new();
    let mut subject_of: BTreeMap<String, Symbol> = BTreeMap::new();
    let mut trail: Vec<Value> = Vec::new();
    for subject in subjects(state) {
        for kind in StubKind::ALL {
            let stub = Stub {
                subject: subject.symbol.clone(),
                kind,
            };
            let name = stub.name();
            let mut results = BTreeMap::new();
            for check in &subject.checks {
                let key = format!("{name}|{}", check.common.id);
                let (result, entry) = stub_run(run, inventory, &stub, check, &key)?;
                trail.push(entry);
                if let Some(result) = result {
                    results.insert(check.common.id.clone(), result);
                }
            }
            subject_of.insert(name.clone(), subject.symbol.clone());
            runs.push(ImplementationRuns {
                implementation: name,
                results,
            });
        }
    }
    let network = Network::new(state.records.values().cloned().collect())?;
    let outcomes = judge_search(&network, &runs).map_err(BuildError::Decision)?;
    let claim_subject: BTreeMap<&RecordId, &Symbol> = state
        .records
        .values()
        .filter_map(|record| match record {
            Record::Claim(claim) => Some((&claim.common.id, claim.subject())),
            _ => None,
        })
        .collect();
    let mut out = StageOut::default();
    for outcome in &outcomes {
        // An implementation's verdicts are about the claims of its own subject: its results cover no other.
        if subject_of.get(&outcome.implementation) != claim_subject.get(&outcome.claim).copied() {
            continue;
        }
        out.search.push(entry_of(outcome)?);
    }
    out.survivors = survivors(&network, &outcomes)?;
    let stub_runs = u64::try_from(trail.len()).unwrap_or(u64::MAX);
    out.counts.insert("search.stub_runs".to_owned(), stub_runs);
    out.counts.insert(
        "search.survivors".to_owned(),
        u64::try_from(out.survivors.len()).unwrap_or(u64::MAX),
    );
    let object = serde_json_canonicalizer::to_vec(&json!({
        "format": "hypertrial-search/1",
        "revision": run.revision.as_str(),
        "stubs": trail,
        "outcomes": serde_json::to_value(&out.search)?,
    }))
    .map_err(|error| BuildError::Invariant(error.to_string()))?;
    out.search_object = Some(run.store.put_search(&object)?);
    Ok(out)
}

/// One verdict as the report keeps it.
fn entry_of(outcome: &SearchOutcome) -> Step<SearchEntry> {
    Ok(SearchEntry {
        implementation: outcome.implementation.clone(),
        claim: outcome.claim.clone(),
        verdict: verdict_name(outcome.verdict)?.to_owned(),
        failing: outcome.failing.clone(),
        unchecked: outcome.unchecked.clone(),
    })
}

/// The verdict's name, as the report and the stage log hold it.
fn verdict_name(verdict: SearchVerdict) -> Step<&'static str> {
    match verdict {
        SearchVerdict::Fails => Ok("fails"),
        SearchVerdict::Survives => Ok("survives"),
        SearchVerdict::Inconclusive => Ok("inconclusive"),
        SearchVerdict::NoObligation => Ok("no_obligation"),
        _ => Err(Halt::Failed(BuildError::Invariant(
            "the search returned a verdict this build does not know".to_owned(),
        ))),
    }
}

/// The survivors the V2-004 gate raises, from the decision crate's findings.
fn survivors(network: &Network, outcomes: &[SearchOutcome]) -> Step<Vec<Survivor>> {
    let findings = survivor_findings(network, outcomes).map_err(BuildError::Decision)?;
    findings
        .into_iter()
        .map(|finding| match finding {
            Finding::ProposedMissingClaim {
                claim,
                implementation,
            } => Ok(Survivor {
                claim,
                implementation,
            }),
            _ => Err(Halt::Failed(BuildError::Invariant(
                "the search raised a finding other than a proposed claim".to_owned(),
            ))),
        })
        .collect()
}

/// Runs one stub against one check, or restores the run that the index holds. Returns the result the run produced, when it
/// produced one, and the entry the search object keeps for the run.
fn stub_run(
    run: &mut Run<'_>,
    inventory: &Inventory,
    stub: &Stub,
    check: &Check,
    key: &str,
) -> Step<(Option<CheckResult>, Value)> {
    if let Some(log) = run.index.stub(key) {
        let line = run.index.stub_line(key).ok_or_else(|| {
            Halt::Failed(BuildError::Invariant(format!(
                "stub run {key} is indexed but has no line"
            )))
        })?;
        return reuse(run, inventory, check, key, line, &log);
    }
    let inputs = begin(run, inventory, key)?;
    let outcome = run
        .checks
        .run_stub(&inventory.snapshot, check, stub, &inputs);
    let (result, entry) = classify(run, key, check, &inputs, outcome)?;
    let payload = serde_json_canonicalizer::to_vec(&entry)
        .map_err(|error| BuildError::Invariant(error.to_string()))?;
    let log = run.store.put_log(&payload)?;
    run.index.append(
        &run.dir,
        &json!({"kind": "stub", "key": key, "log": log.to_string()}),
    )?;
    Ok((result, entry))
}

/// The identifiers of a stub run. A run that began and did not complete keeps them. Otherwise they are new, and they are
/// recorded in the index before the run starts.
fn begin(run: &mut Run<'_>, inventory: &Inventory, key: &str) -> Step<CheckInputs> {
    if let Some((result_id, nonce)) = run.index.stub_begun(key) {
        return Ok(CheckInputs {
            result_id,
            revision: inventory.revision.clone(),
            nonce,
        });
    }
    let result_id = run
        .store
        .allocate_id(IdKind::Result)
        .map_err(BuildError::Store)?;
    let nonce = run.nonces.next_nonce();
    run.index.append(
        &run.dir,
        &json!({"kind": "stub_begun", "key": key, "result": result_id.as_str(), "nonce": nonce}),
    )?;
    Ok(CheckInputs {
        result_id,
        revision: inventory.revision.clone(),
        nonce,
    })
}

/// Decides what a stub run produced. A run that did not run, that does not match its inputs, or that ended in an error
/// has no result, and its error is kept. Any other run keeps its result and its log, whether or not it counts.
fn classify(
    run: &Run<'_>,
    key: &str,
    check: &Check,
    inputs: &CheckInputs,
    outcome: Result<CheckOutcome, CheckRunError>,
) -> Step<(Option<CheckResult>, Value)> {
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => return Ok((None, entry(key, None, Some(error.reason)))),
    };
    if let Some(problem) = mismatch(&outcome, check, inputs) {
        return Ok((None, entry(key, None, Some(problem))));
    }
    if outcome.result.outcome == RunOutcome::Error {
        return Ok((
            None,
            entry(key, None, Some("the stub run ended in an error".to_owned())),
        ));
    }
    run.store.put_log(&outcome.log)?;
    let record = serde_json::to_value(Record::Result(outcome.result.clone()))?;
    Ok((Some(outcome.result.clone()), entry(key, Some(record), None)))
}

/// A stub run's entry: the run's key, its result record or `null`, and its error or `null`.
fn entry(key: &str, result: Option<Value>, error: Option<String>) -> Value {
    json!({
        "key": key,
        "result": result.unwrap_or(Value::Null),
        "error": error.map_or(Value::Null, Value::from),
    })
}

/// Re-derives an indexed stub run from its stored log. The stored entry must be what the stored result decides, or the
/// index line is refused. An errored run has no result to decide again, so its entry is kept only in the shape the engine
/// writes for an error.
fn reuse(
    run: &Run<'_>,
    inventory: &Inventory,
    check: &Check,
    key: &str,
    line: usize,
    log: &Digest,
) -> Step<(Option<CheckResult>, Value)> {
    let refuse = |reason: String| Halt::Failed(BuildError::Index { line, reason });
    let bytes = run
        .store
        .get_log(log)
        .map_err(|error| refuse(format!("its log {log} cannot be read: {error}")))?;
    let stored: Value = serde_json::from_slice(&bytes)
        .map_err(|_| refuse("its log is not a stub record".to_owned()))?;
    if stored.get("key").and_then(Value::as_str) != Some(key) {
        return Err(refuse(format!("its log is not the log of stub run {key}")));
    }
    let Some((result_id, nonce)) = run.index.stub_begun(key) else {
        return Err(refuse(format!("stub run {key} has no begun entry")));
    };
    let Some(result_value) = stored.get("result").filter(|value| !value.is_null()) else {
        return if stored.get("error").is_some_and(Value::is_string) {
            Ok((None, stored))
        } else {
            Err(refuse(
                "its log records neither a result nor an error".to_owned(),
            ))
        };
    };
    let Ok(Record::Result(result)) = Record::from_value(result_value) else {
        return Err(refuse("its result is not a check result".to_owned()));
    };
    let outcome_log = run
        .store
        .get_log(&result.log_digest)
        .map_err(|error| refuse(format!("the result's log cannot be read: {error}")))?;
    let inputs = CheckInputs {
        result_id,
        revision: inventory.revision.clone(),
        nonce,
    };
    let outcome = CheckOutcome {
        result,
        log: outcome_log,
    };
    let (fresh_result, fresh) = classify(run, key, check, &inputs, Ok(outcome))?;
    if fresh != stored {
        return Err(refuse(
            "the stored stub run does not match what its stored result decides".to_owned(),
        ));
    }
    Ok((fresh_result, fresh))
}
