//! Bounded specification-model alternatives for the synthetic capacity-one queue.
//!
//! This experiment is restricted to its fixed model and explicit linked checks. It does not
//! mutate source or specifications, and never promotes its observations to approval.
use crate::{CheckRun, Purpose, PythonHarness, RunInputs, run_check};
use hypertrial_contracts::{
    Basis, Check, ClaimStatus, Digest, EdgeKind, Expectation, Integer, Network, Record, RecordId,
    RunOutcome, Scalar, Step, Symbol, Trace, Value,
};
use hypertrial_runner::{ImageRef, Runner};
use std::{collections::BTreeSet, fs, path::Path};

const SUBJECT: &str = "spec_trial.Queue.enqueue";
const BASE: &str = include_str!("spec_trial/base.py");
const BOUNDARY: &str = include_str!("spec_trial/boundary.py");
const RETURN: &str = include_str!("spec_trial/return_value.py");

/// Fixed, independently distinct alternatives to the capacity-one model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alternative {
    /// A full queue accepts one extra value.
    ExtraItem,
    /// A successful enqueue returns false while still inserting the item.
    FalseSuccess,
}
impl Alternative {
    fn source(self) -> &'static str {
        match self {
            Self::ExtraItem => BOUNDARY,
            Self::FalseSuccess => RETURN,
        }
    }
}
/// Outcome for an alternative after every linked check has completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Every linked check passed. This is a proposed gap for review.
    Survives,
    /// At least one linked check failed after the subject was reached.
    Rejected,
}
/// Complete trial evidence, including all unmodified check logs.
#[derive(Debug)]
pub struct Trial {
    /// Stable identifier of the selected claim.
    pub claim: RecordId,
    /// Alternative model exercised.
    pub alternative: Alternative,
    /// Result requiring interpretation by a reviewer.
    pub verdict: Verdict,
    /// Original check IDs in the same order as both result lists.
    pub check_ids: Vec<RecordId>,
    /// Baseline check runs in record ID order.
    pub baseline: Vec<CheckRun>,
    /// Alternative check runs in the same order.
    pub altered: Vec<CheckRun>,
    /// Digest of the fixed baseline model source.
    pub baseline_model: Digest,
    /// Digest of the fixed alternative model source.
    pub alternative_model: Digest,
}

/// Input to one bounded trial. A fresh nonce is requested for every check.
pub struct Request<'a> {
    /// Validated network holding the original claim, obligations and checks.
    pub network: &'a Network,
    /// Claim whose full directly linked obligations are checked.
    pub claim: &'a RecordId,
    /// Pinned local image ID.
    pub image: &'a str,
    /// Directory in which to create isolated temporary staging trees.
    pub work: &'a Path,
    /// One of the fixed, independently distinct alternatives.
    pub alternative: Alternative,
    /// Hard cap on container runs, at most 48. Each check uses six runs.
    pub max_runs: usize,
}

// This trial interprets only short sequences in its declared finite domain.
fn supported(trace: &Trace) -> bool {
    let steps = trace.steps();
    if !(2..=3).contains(&steps.len()) {
        return false;
    }
    let integer = |n| Value::Scalar(Scalar::Int(Integer::new(n).expect("small integer")));
    let null = Expectation::Returns(Value::Scalar(Scalar::Null));
    for (i, step) in steps.iter().enumerate() {
        let Step::Call(call) = step else { return false };
        if call.save.is_some() || !call.observations.is_empty() {
            return false;
        }
        if i == 0 {
            if call.call.operation.as_str() != "Queue.__init__"
                || call.call.args != [integer(1)]
                || call.expect != null
            {
                return false;
            }
        } else {
            if call.call.operation.as_str() != "Queue.enqueue"
                || ![vec![integer(0)], vec![integer(1)]].contains(&call.call.args)
            {
                return false;
            }
            if !matches!(
                call.expect,
                Expectation::Returns(Value::Scalar(Scalar::Bool(_) | Scalar::Null))
            ) {
                return false;
            }
        }
    }
    true
}

fn checks<'a>(network: &'a Network, claim: &RecordId) -> Result<Vec<&'a Check>, String> {
    let Some(Record::Claim(selected)) = network.get(claim) else {
        return Err("claim missing".into());
    };
    if selected.subject().as_str() != SUBJECT {
        return Err("unsupported claim subject".into());
    }
    if selected.basis() != Basis::Stated || selected.status() != ClaimStatus::Corroborated {
        return Err("claim must be stated and corroborated".into());
    }
    if network
        .records()
        .filter_map(|r| r.endpoints())
        .any(|e| e.edge == EdgeKind::DependsOn && e.from == claim)
    {
        return Err("dependent claims are unsupported".into());
    }
    let obligations: BTreeSet<_> = network
        .records()
        .filter_map(|r| r.endpoints())
        .filter(|e| e.edge == EdgeKind::Derives && e.from == claim)
        .map(|e| e.to.clone())
        .collect();
    if obligations.is_empty() {
        return Err("claim has no obligations".into());
    }
    let mut covered = BTreeSet::new();
    let mut ids = BTreeSet::new();
    for edge in network.records().filter_map(|r| r.endpoints()) {
        if edge.edge == EdgeKind::Discharges && obligations.contains(edge.to) {
            covered.insert(edge.to.clone());
            ids.insert(edge.from.clone());
            if ids.len() > 8 {
                return Err("too many checks".into());
            }
        }
    }
    if covered != obligations {
        return Err("obligation has no checks".into());
    }
    ids.into_iter()
        .map(|id| match network.get(&id) {
            Some(Record::Check(check))
                if supported(&check.body)
                    && supported(&check.failing_control)
                    && supported(&check.witness) =>
            {
                Ok(check)
            }
            Some(Record::Check(_)) => Err("unsupported trace domain".into()),
            _ => Err("check missing".into()),
        })
        .collect()
}

fn result_ids(
    network: &Network,
    count: usize,
    alternative: Alternative,
) -> Result<Vec<Vec<RecordId>>, String> {
    let variant = match alternative {
        Alternative::ExtraItem => "extra",
        Alternative::FalseSuccess => "false",
    };
    let mut used = BTreeSet::new();
    let mut groups = Vec::new();
    for model in ["base", variant] {
        let mut ids = Vec::new();
        for index in 0..count {
            let id = RecordId::new(&format!("result-spec-{model}-{index}"))
                .map_err(|e| e.to_string())?;
            if network.get(&id).is_some() || !used.insert(id.clone()) {
                return Err("trial result ID collision".into());
            }
            ids.push(id);
        }
        groups.push(ids);
    }
    Ok(groups)
}

/// Runs every original check unchanged on the fixed reference and one alternative.
/// Any unsupported input, invalid control, missing reach, bad pin or incomplete run returns an error.
pub fn run_trial(
    runner: &dyn Runner,
    request: &Request<'_>,
    nonce: &mut dyn FnMut() -> String,
) -> Result<Trial, String> {
    if !matches!(ImageRef::parse(request.image), Ok(ImageRef::Id(_))) {
        return Err("image ID required".into());
    }
    let runner_pin = runner
        .configuration_digest()
        .ok_or("runner identity unavailable")?;
    let checks = checks(request.network, request.claim)?;
    if request.max_runs > 48 || checks.len() * 6 > request.max_runs {
        return Err("run budget insufficient".into());
    }
    let result_ids = result_ids(request.network, checks.len(), request.alternative)?;
    let revision = request
        .network
        .revision()
        .ok_or("network revision missing")?;
    let subject = Symbol::new(SUBJECT).map_err(|e| e.to_string())?;
    let subjects = [subject];
    let temp = tempfile::tempdir_in(request.work).map_err(|e| e.to_string())?;
    let mut groups = Vec::new();
    for (group_index, source) in [BASE, request.alternative.source()].into_iter().enumerate() {
        let tree = tempfile::tempdir_in(temp.path()).map_err(|e| e.to_string())?;
        let package = tree.path().join("spec_trial");
        fs::create_dir(&package).map_err(|e| e.to_string())?;
        fs::write(package.join("__init__.py"), source).map_err(|e| e.to_string())?;
        let mut runs = Vec::new();
        for (check_index, check) in checks.iter().enumerate() {
            let work = tempfile::tempdir_in(temp.path()).map_err(|e| e.to_string())?;
            let next_nonce = nonce();
            let result = run_check(
                runner,
                &PythonHarness,
                request.image,
                tree.path(),
                work.path(),
                check,
                &RunInputs {
                    purpose: Purpose::Base,
                    result_id: &result_ids[group_index][check_index],
                    revision,
                    package: "spec_trial",
                    nonce: &next_nonce,
                    subjects: &subjects,
                },
            )
            .map_err(|e| e.to_string())?;
            let log: serde_json::Value =
                serde_json::from_slice(&result.log).map_err(|e| e.to_string())?;
            if runner.configuration_digest() != Some(runner_pin)
                || !log["runs"].as_array().is_some_and(|v| {
                    v.len() == 3 && v.iter().all(|r| r["image_id"] == request.image)
                })
            {
                return Err("runner or image pin changed".into());
            }
            if !result.result.counts_as_evidence()
                || !result.result.coverage.gaps().is_empty()
                || !matches!(
                    result.result.outcome,
                    RunOutcome::Passed | RunOutcome::Failed
                )
            {
                return Err("incomplete check or missing subject coverage".into());
            }
            runs.push(result);
        }
        groups.push(runs);
    }
    let altered = groups.pop().ok_or("missing alternative")?;
    let baseline = groups.pop().ok_or("missing baseline")?;
    if baseline
        .iter()
        .any(|r| r.result.outcome != RunOutcome::Passed)
    {
        return Err("baseline model did not satisfy all checks".into());
    }
    let verdict = if altered
        .iter()
        .all(|r| r.result.outcome == RunOutcome::Passed)
    {
        Verdict::Survives
    } else {
        Verdict::Rejected
    };
    Ok(Trial {
        claim: request.claim.clone(),
        check_ids: checks.iter().map(|check| check.common.id.clone()).collect(),
        alternative: request.alternative,
        verdict,
        baseline,
        altered,
        baseline_model: Digest::of_bytes(BASE.as_bytes()),
        alternative_model: Digest::of_bytes(request.alternative.source().as_bytes()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn result_ids_are_distinct_and_reject_input_collisions() {
        let network = Network::new(vec![]).unwrap();
        let ids = result_ids(&network, 8, Alternative::ExtraItem).unwrap();
        let all: BTreeSet<_> = ids.iter().flatten().collect();
        assert_eq!(all.len(), 16);
        assert_ne!(ids[0][0], ids[1][0]);
        assert_ne!(
            ids[1][0],
            result_ids(&network, 8, Alternative::FalseSuccess).unwrap()[1][0]
        );
    }
}
