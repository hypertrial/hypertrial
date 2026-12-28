//! Bounded confirmation of a triaged, structured trace failure.
//!
//! See `docs/v2-confirmation.md` for the caller's responsibilities and the
//! boundaries of the resulting packet.
use crate::build::execute::mismatch;
use crate::ports::{
    CheckInputs, CheckOutcome, CheckRunner, IdKind, IdSource, NonceSource, RunEnvironment,
};
use hypertrial_contracts::{
    Artifact, Check, Correspondence, CoverageDegree, Digest, Method, Network, Purpose, Record,
    RecordId, RunOutcome, Step, Trace,
};
use hypertrial_repository::Snapshot;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fmt;

/// A separately made assessment and the evidence supporting it. The caller is
/// responsible for establishing the assessor's identity and the assessment.
#[derive(Debug, Clone)]
pub struct Triage {
    /// The classification.
    pub category: Category,
    /// Digest of the assessment and supporting evidence, retained in the packet.
    pub evidence: Digest,
}

/// Classification of a failure before confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    /// Harness or control defect.
    Harness,
    /// The trace does not test the intended operation.
    Mapping,
    /// A claim, model or obligation is incorrect.
    Model,
    /// A violation of the applicable claim.
    Code,
    /// The available evidence does not resolve the cause.
    Unresolved,
}

/// A refusal to form a packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incomplete(String);
impl fmt::Display for Incomplete {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Incomplete {}
fn held<T>(reason: &str) -> Result<T, Incomplete> {
    Err(Incomplete(reason.to_owned()))
}

/// Pinned inputs and resources for confirmation. The adapter tree pin must be
/// obtained from the same verified source snapshot the runner will mount.
pub struct Request<'a> {
    /// The network with a claim, obligation and the failing check.
    pub network: &'a Network,
    /// Identifier of the claim whose rule was violated.
    pub claim: &'a RecordId,
    /// Identifier of the connected trace check.
    pub check: &'a RecordId,
    /// Immutable exported snapshot. Caller must prevent concurrent mutation.
    pub snapshot: &'a Snapshot,
    /// Adapter-format digest of the full mounted tree.
    pub adapter_tree: Digest,
    /// Expected image and harness.
    pub environment: RunEnvironment,
    /// Pre-existing triage assessment.
    pub triage: Triage,
    /// Maximum total runner calls, including the original and final run.
    pub max_runs: usize,
    /// The check runner. It must isolate each call in a fresh environment.
    pub runner: &'a dyn CheckRunner,
    /// Unique result ID source.
    pub ids: &'a dyn IdSource,
    /// Fresh nonce source.
    pub nonces: &'a dyn NonceSource,
}

/// A pinned packet, ready for independent review. Its digest identifies the
/// canonical bytes returned by [`Packet::bytes`]. It grants no authority.
pub struct Packet {
    bytes: Vec<u8>,
    digest: Digest,
}
impl Packet {
    /// Canonical packet bytes, including the original and final logs.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    /// Digest of the canonical packet bytes.
    pub fn digest(&self) -> Digest {
        self.digest
    }
}

fn run(
    req: &Request<'_>,
    check: &Check,
    subject: &hypertrial_contracts::Symbol,
    tree: Digest,
    used_ids: &mut BTreeSet<RecordId>,
    used_nonces: &mut BTreeSet<String>,
) -> Result<(CheckOutcome, Value), Incomplete> {
    if req.runner.environment() != req.environment {
        return held("runner environment changed");
    }
    let id = req
        .ids
        .allocate(IdKind::Result)
        .map_err(|_| Incomplete("result identifier unavailable".into()))?;
    let nonce = req.nonces.next_nonce();
    if !used_ids.insert(id.clone()) || !used_nonces.insert(nonce.clone()) || nonce.is_empty() {
        return held("result identifiers or nonces are not fresh");
    }
    let input = CheckInputs {
        result_id: id,
        revision: check.common.revision.clone(),
        nonce,
        subjects: vec![subject.clone()],
        purpose: Purpose::Base,
    };
    let outcome = req
        .runner
        .run_check(req.snapshot, check, &input)
        .map_err(|_| Incomplete("check did not complete".into()))?;
    if req.runner.environment() != req.environment {
        return held("runner environment changed");
    }
    if mismatch(&outcome, check, &input).is_some() {
        return held("check result does not match its inputs");
    }
    let r = &outcome.result;
    if r.outcome == RunOutcome::Error
        || r.method != Method::Trace
        || r.artifact != Artifact::Source
        || !matches!(
            r.correspondence,
            Correspondence::Tested | Correspondence::Proved
        )
        || r.coverage.degree() == CoverageDegree::None
        || !r.counts_as_evidence()
    {
        return held("check is incomplete or its control and witness do not qualify");
    }
    if outcome.log.len() > 16 * 1024 * 1024 {
        return held("adapter log exceeds the limit");
    }
    let log: Value = serde_json::from_slice(&outcome.log)
        .map_err(|_| Incomplete("invalid adapter log".into()))?;
    if serde_json_canonicalizer::to_vec(&log)
        .map_err(|_| Incomplete("log serialization failed".into()))?
        != outcome.log
    {
        return held("adapter log is not canonical");
    }
    validate_run_log(check, &log, subject, r, tree, &req.environment)?;
    Ok((outcome, log))
}

fn validate_run_log(
    check: &Check,
    log: &Value,
    subject: &hypertrial_contracts::Symbol,
    r: &hypertrial_contracts::CheckResult,
    tree: Digest,
    environment: &RunEnvironment,
) -> Result<(), Incomplete> {
    if log["format"] != "hypertrial-adapter-log/2"
        || log["revision"] != check.common.revision.as_str()
        || log["result"] != r.common.id.as_str()
        || log["purpose"] != "base"
        || log["harness"]["sha256"] != environment.harness_sha256.to_string()
        || log["snapshot"]["tree_sha256"] != tree.to_string()
    {
        return held("adapter log pins do not match");
    }
    let runs = log["runs"]
        .as_array()
        .ok_or_else(|| Incomplete("missing runs".into()))?;
    if runs.len() != 3 {
        return held("missing or duplicate run roles");
    }
    for (role, trace) in [
        ("body", &check.body),
        ("control", &check.failing_control),
        ("witness", &check.witness),
    ] {
        let selected: Vec<_> = runs.iter().filter(|r| r["role"] == role).collect();
        let package = log["package"]
            .as_str()
            .ok_or_else(|| Incomplete("missing package".into()))?;
        if package != subject.as_str().split('.').next().unwrap_or_default() {
            return held("wrong package");
        }
        let document = json!({"format":"hypertrial-trace/2","package":package,"purpose":"base","steps":trace.steps()});
        let trace_digest = Digest::of_bytes(
            &serde_json::to_vec(&document)
                .map_err(|_| Incomplete("trace serialization failed".into()))?,
        );
        if selected.len() != 1
            || selected[0]["image_id"] != environment.image_id
            || selected[0]["trace_sha256"] != trace_digest.to_string()
            || selected[0]["outcome"]
                != match role {
                    "body" => r.outcome.as_str(),
                    "control" => "failed",
                    _ => "passed",
                }
            || selected[0]["report"]["outcome"] != selected[0]["outcome"]
            || selected[0]["runner"]["stdout_truncated"] != false
            || selected[0]["runner"]["stderr_truncated"] != false
        {
            return held("run pins or output are incomplete");
        }
    }
    Ok(())
}

/// Recompute the mismatch from all three logs of a pinned archival packet.
/// The caller must bind the stored log to the network, authenticate the packet
/// and verify the archived run digests against their typed results separately.
pub fn verify_archived_mismatch(
    packet: &Value,
    subject: &hypertrial_contracts::Symbol,
    check: &Check,
    minimized: &Check,
    original: &hypertrial_contracts::CheckResult,
    fresh: &hypertrial_contracts::CheckResult,
) -> Result<(), Incomplete> {
    let digest = |key: &str| {
        Digest::from_hex(packet[key].as_str().unwrap_or_default())
            .map_err(|_| Incomplete("missing archived pin".into()))
    };
    let env = RunEnvironment {
        image_id: packet["image"]
            .as_str()
            .ok_or_else(|| Incomplete("missing image".into()))?
            .to_owned(),
        harness_sha256: digest("harness")?,
    };
    let tree = digest("adapter_tree")?;
    let mut expected = check.clone();
    expected.body = minimized.body.clone();
    if &expected != minimized {
        return held("minimization changed other check fields");
    }
    validate_run_log(
        check,
        &packet["original_log"],
        subject,
        original,
        tree,
        &env,
    )?;
    validate_run_log(minimized, &packet["fresh_log"], subject, fresh, tree, &env)?;
    let observed = fingerprint(check, &packet["original_log"], subject)?;
    let reduced = fingerprint(minimized, &packet["fresh_log"], subject)?;
    if observed != fingerprint(check, &packet["stored_log"], subject)?
        || observed.1 != reduced.1
        || observed.1 != packet["fingerprint"]
        || !valid_reduction(check, minimized, subject, observed.0, reduced.0)
    {
        return held("archived failures differ");
    }
    Ok(())
}

// A matching output cannot establish that a different subject history reaches
// the same state. Preserve its preceding calls and all constructors while
// allowing unrelated setup and trailing steps to be tested for deletion.
fn protected_setup(step: &Step, subject: &hypertrial_contracts::Symbol) -> bool {
    match step {
        Step::Call(call) => {
            let operation = call.call.operation.as_str();
            let local_subject = subject
                .as_str()
                .split_once('.')
                .map_or(subject.as_str(), |(_, s)| s);
            operation.ends_with(".__init__")
                || operation == local_subject
                || operation == subject.as_str()
        }
        Step::Assign(_) | Step::Repeat(_) => false,
    }
}

fn valid_reduction(
    original: &Check,
    reduced: &Check,
    subject: &hypertrial_contracts::Symbol,
    original_failure: usize,
    reduced_failure: usize,
) -> bool {
    let before = original.body.steps();
    let after = reduced.body.steps();
    if original_failure >= before.len() || reduced_failure >= after.len() {
        return false;
    }
    let mut remaining = after.iter();
    let mut next = remaining.next();
    for step in before {
        if next == Some(step) {
            next = remaining.next();
        }
    }
    next.is_none()
        && before[original_failure] == after[reduced_failure]
        && before[..original_failure]
            .iter()
            .filter(|s| protected_setup(s, subject))
            .eq(after[..reduced_failure]
                .iter()
                .filter(|s| protected_setup(s, subject)))
}

// Identical expectation, observed mismatch, call and reached symbols are all
// required. Steps that happen to fail for another reason do not count.
fn fingerprint(
    check: &Check,
    log: &Value,
    subject: &hypertrial_contracts::Symbol,
) -> Result<(usize, Value), Incomplete> {
    let body = log["runs"]
        .as_array()
        .and_then(|runs| runs.iter().find(|r| r["role"] == "body"))
        .ok_or_else(|| Incomplete("body missing".into()))?;
    if body["outcome"] != "failed" {
        return held("body did not fail");
    }
    let steps = body["report"]["steps"]
        .as_array()
        .ok_or_else(|| Incomplete("missing step report".into()))?;
    if steps.len() != check.body.steps().len() {
        return held("step report length differs");
    }
    let entered = body["report"]["entered"]
        .as_object()
        .ok_or_else(|| Incomplete("missing subject entries".into()))?;
    let first_subject = entered
        .iter()
        .filter_map(|(name, pos)| {
            hypertrial_contracts::Symbol::new(name)
                .ok()
                .filter(|s| s.is_within(subject))
                .and_then(|_| pos.as_u64())
        })
        .min()
        .ok_or_else(|| Incomplete("subject was not entered".into()))?;
    let mut found = None;
    for (index, step) in steps.iter().enumerate() {
        if step["index"] != index || !step["round"].is_null() {
            return held("step index or round is invalid");
        }
        if !step["last_mismatch"].is_null() {
            if step["status"] != "mismatched" || step["last_mismatch"] != index {
                return held("mismatch status is inconsistent");
            }
            if step["call"].is_null()
                || !step["observations"].is_array()
                || !step["reached"].is_array()
                || !step["mismatch_reached"].is_array()
            {
                return held("mismatch details missing");
            }
            if (index as u64) < first_subject || found.is_some() {
                return held("failure is ambiguous or precedes the subject");
            }
            found = Some((
                index,
                json!({"step":check.body.steps()[index],"call":step["call"],"observations":step["observations"],"reached":step["reached"],"mismatch_reached":step["mismatch_reached"]}),
            ));
        }
    }
    found.ok_or_else(|| Incomplete("no mismatched step".into()))
}

/// Run a deterministic deletion search and an independent final rerun.
/// A `Code` triage assessment is an input, not an automated truth claim.
pub fn confirm(req: &Request<'_>) -> Result<Packet, Incomplete> {
    confirm_inner(req, None)
}

/// Confirm the same mismatch as a directly linked, stored changed-revision result.
/// The caller must load the result and log from the verified pinned store.
pub fn confirm_matching(req: &Request<'_>, stored: &CheckOutcome) -> Result<Packet, Incomplete> {
    confirm_inner(req, Some(stored))
}

fn stored_fingerprint(
    req: &Request<'_>,
    check: &Check,
    subject: &hypertrial_contracts::Symbol,
    stored: &CheckOutcome,
) -> Result<(usize, Value), Incomplete> {
    let result = &stored.result;
    if req.network.get(&result.common.id) != Some(&Record::Result(result.clone()))
        || !req.network.records().any(|r| matches!(r, Record::Evidences(e) if e.from.id() == &result.common.id && e.to.id() == req.check))
        || result.common.revision != check.common.revision
        || result.outcome != RunOutcome::Failed || result.method != Method::Trace
        || result.artifact != Artifact::Source || !stored.log_matches_result()
        || stored.log.len() > 16 * 1024 * 1024
    { return held("stored result does not evidence the selected failed check"); }
    let log: Value =
        serde_json::from_slice(&stored.log).map_err(|_| Incomplete("invalid stored log".into()))?;
    if serde_json_canonicalizer::to_vec(&log)
        .map_err(|_| Incomplete("stored log serialization failed".into()))?
        != stored.log
        || log["format"] != "hypertrial-adapter-log/2"
        || log["revision"] != check.common.revision.as_str()
        || log["result"] != result.common.id.as_str()
        || log["purpose"] != "changed"
        || log["harness"]["sha256"] != req.environment.harness_sha256.to_string()
        || log["snapshot"]["tree_sha256"] != req.adapter_tree.to_string()
    {
        return held("stored log pins do not match");
    }
    let package = subject.as_str().split('.').next().unwrap_or_default();
    if log["package"] != package {
        return held("stored package does not match");
    }
    let runs = log["runs"]
        .as_array()
        .ok_or_else(|| Incomplete("missing stored runs".into()))?;
    if runs.len() != 3 {
        return held("missing or duplicate stored run roles");
    }
    for (role, trace) in [
        ("body", &check.body),
        ("control", &check.failing_control),
        ("witness", &check.witness),
    ] {
        let selected: Vec<_> = runs.iter().filter(|run| run["role"] == role).collect();
        let document = json!({"format":"hypertrial-trace/2","package":package,"purpose":"changed","steps":trace.steps()});
        let trace_digest = Digest::of_bytes(
            &serde_json::to_vec(&document)
                .map_err(|_| Incomplete("trace serialization failed".into()))?,
        );
        if selected.len() != 1
            || selected[0]["image_id"] != req.environment.image_id
            || selected[0]["trace_sha256"] != trace_digest.to_string()
            || selected[0]["outcome"] != selected[0]["report"]["outcome"]
            || selected[0]["runner"]["stdout_truncated"] != false
            || selected[0]["runner"]["stderr_truncated"] != false
        {
            return held("stored run pins or output are incomplete");
        }
    }
    fingerprint(check, &log, subject)
}

fn confirm_inner(req: &Request<'_>, stored: Option<&CheckOutcome>) -> Result<Packet, Incomplete> {
    if req.triage.category != Category::Code {
        return held("triage is not a code failure");
    }
    if req.max_runs < 2 {
        return held("run budget cannot cover original and final checks");
    }
    let Some(Record::Claim(claim)) = req.network.get(req.claim) else {
        return held("claim missing");
    };
    let Some(Record::Check(check)) = req.network.get(req.check) else {
        return held("check missing");
    };
    if req.network.revision() != Some(&check.common.revision) || check.method != Method::Trace {
        return held("network or check does not match");
    }
    let obligations: BTreeSet<_> = req
        .network
        .records()
        .filter_map(|r| match r {
            Record::Derives(e) if e.from.id() == req.claim => Some(e.to.id().clone()),
            _ => None,
        })
        .collect();
    if !req.network.records().any(|r|matches!(r,Record::Discharges(e) if e.from.id()==req.check && obligations.contains(e.to.id()))) {return held("check is not connected to claim");}
    if check
        .body
        .steps()
        .iter()
        .any(|s| matches!(s, Step::Repeat(_)))
    {
        return held("repeated steps are not supported");
    }
    let recorded = stored
        .map(|outcome| stored_fingerprint(req, check, claim.subject(), outcome))
        .transpose()?;
    let mut used_ids = BTreeSet::new();
    let mut used_nonces = BTreeSet::new();
    let (original, initial_log) = run(
        req,
        check,
        claim.subject(),
        req.adapter_tree,
        &mut used_ids,
        &mut used_nonces,
    )?;
    if original.result.outcome != RunOutcome::Failed {
        return held("original check does not fail");
    }
    let (failure_index, expected) = fingerprint(check, &initial_log, claim.subject())?;
    if recorded
        .as_ref()
        .is_some_and(|fingerprint| fingerprint != &(failure_index, expected.clone()))
    {
        return held("fresh failure does not match the stored mismatch");
    }
    let mut current = check.clone();
    let mut calls = 1;
    let mut failure = failure_index;
    let mut i = 0;
    while i < current.body.steps().len() {
        if i == failure
            || (i < failure && protected_setup(&current.body.steps()[i], claim.subject()))
        {
            i += 1;
            continue;
        }
        let mut steps = current.body.steps().to_vec();
        steps.remove(i);
        let Ok(body) = Trace::new(steps) else {
            i += 1;
            continue;
        };
        if calls + 1 >= req.max_runs {
            return held("run budget exhausted before deletion search completed");
        }
        let mut candidate = current.clone();
        candidate.body = body;
        let (result, log) = run(
            req,
            &candidate,
            claim.subject(),
            req.adapter_tree,
            &mut used_ids,
            &mut used_nonces,
        )?;
        calls += 1;
        if result.result.outcome == RunOutcome::Failed
            && fingerprint(&candidate, &log, claim.subject())?.1 == expected
        {
            current = candidate;
            if i < failure {
                failure -= 1;
            }
            i = 0;
        } else {
            i += 1;
        }
    }
    if calls >= req.max_runs {
        return held("run budget exhausted before final rerun");
    }
    let (fresh, final_log) = run(
        req,
        &current,
        claim.subject(),
        req.adapter_tree,
        &mut used_ids,
        &mut used_nonces,
    )?;
    calls += 1;
    if original.result.common.id == fresh.result.common.id
        || fresh.result.outcome != RunOutcome::Failed
        || fingerprint(&current, &final_log, claim.subject())?.1 != expected
    {
        return held("fresh rerun did not reproduce the same violation");
    }
    let records: Vec<_> = req.network.records().collect();
    let records_digest = Digest::of_bytes(
        &serde_json_canonicalizer::to_vec(&records)
            .map_err(|_| Incomplete("network serialization failed".into()))?,
    );
    let payload = json!({"network_records_sha256":records_digest,"format":"hypertrial-confirmation/1","claim":claim,"network_revision":check.common.revision,"snapshot":req.snapshot.digest(),"adapter_tree":req.adapter_tree,"harness":req.environment.harness_sha256,"image":req.environment.image_id,"triage":{"category":"code","evidence":req.triage.evidence},"stored_result":stored.map(|o| &o.result),"stored_log":stored.map(|o| serde_json::from_slice::<Value>(&o.log)).transpose().map_err(|_| Incomplete("invalid stored log".into()))?,"original_check":check,"minimized_check":current,"original_result":original.result,"original_log":initial_log,"fresh_result":fresh.result,"fresh_log":final_log,"fingerprint":expected,"runs":calls,"reviews":[]});
    let bytes = serde_json_canonicalizer::to_vec(&payload)
        .map_err(|_| Incomplete("packet serialization failed".into()))?;
    let digest = Digest::of_bytes(&bytes);
    Ok(Packet { bytes, digest })
}

/// Review of a completed reproduction. No owner authority is granted here.
pub mod reviews;

#[cfg(test)]
mod minimization_tests {
    use super::*;

    #[test]
    fn archived_reduction_must_preserve_subject_setup_and_step_order() {
        let rows: Vec<Value> = serde_json::from_str(include_str!(
            "../../contracts/tests/fixtures/waiting_queue.json"
        ))
        .unwrap();
        let Record::Check(check) = Record::from_value(
            rows.iter()
                .find(|v| v["id"] == "check-full-enqueue")
                .unwrap(),
        )
        .unwrap() else {
            panic!("check missing")
        };
        let Record::Claim(claim) = Record::from_value(
            rows.iter()
                .find(|v| v["id"] == "claim-full-rejects")
                .unwrap(),
        )
        .unwrap() else {
            panic!("claim missing")
        };
        let mut before = check.clone();
        let mut steps = before.body.steps().to_vec();
        let mut unrelated = steps[1].clone();
        if let Step::Call(ref mut call) = unrelated {
            call.call.operation = hypertrial_contracts::Symbol::new("WaitingQueue.size").unwrap();
        }
        steps.insert(1, unrelated);
        before.body = Trace::new(steps).unwrap();
        assert!(valid_reduction(&before, &check, claim.subject(), 3, 2));
        let mut without_setup = check.clone();
        without_setup.body = Trace::new(vec![
            check.body.steps()[0].clone(),
            check.body.steps()[2].clone(),
        ])
        .unwrap();
        assert!(!valid_reduction(
            &before,
            &without_setup,
            claim.subject(),
            3,
            1
        ));
        let mut reordered = check.clone();
        reordered.body = Trace::new(vec![
            check.body.steps()[1].clone(),
            check.body.steps()[0].clone(),
            check.body.steps()[2].clone(),
        ])
        .unwrap();
        assert!(!valid_reduction(&before, &reordered, claim.subject(), 3, 2));
        assert!(!valid_reduction(&before, &check, claim.subject(), 20, 2));
    }
}
