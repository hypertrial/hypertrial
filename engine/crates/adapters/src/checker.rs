//! A common execution boundary for checks and proofs. The native log remains
//! available for backend-specific verification. A receipt grants no authority.
use crate::{AdapterError, CheckRun, PYTHON_SOURCE, PythonHarness, RunInputs, lean, run_check};
use hypertrial_contracts::{
    Artifact, Check, Correspondence, CoverageDegree, Digest, Method, RunOutcome,
};
use hypertrial_runner::Runner;
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

/// An isolated backend request. Missing or malformed evidence is an error.
/// A counterexample is a completed observation with a failed outcome.
pub trait Checker {
    /// Raw, backend-specific evidence retained for audit.
    type Evidence;
    /// An incomplete run, preserving the original error for recovery.
    type Error;
    /// Execute in an operator-selected runner. Never dispatch a provider call.
    fn execute(self, runner: &dyn Runner) -> Result<Observation<Self::Evidence>, Self::Error>;
}

/// A successful execution, which may still have exposed a failure.
#[derive(Debug)]
pub struct Observation<T> {
    receipt: Receipt,
    evidence: T,
}
impl<T> Observation<T> {
    /// Shared, read-only index into the native evidence.
    pub fn receipt(&self) -> &Receipt {
        &self.receipt
    }
    /// Inspect the raw evidence without granting approval.
    pub fn evidence(&self) -> &T {
        &self.evidence
    }
    /// Preserve the original backend format when writing an existing store.
    pub fn into_evidence(self) -> T {
        self.evidence
    }
}

/// Recorded inputs. Equality alone cannot establish freshness or permit reuse.
pub type Pins = BTreeMap<String, String>;

/// A comparison of independently collected inputs with one retained observation.
/// The environmental and semantic checks needed for reuse are deliberately absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InputAssessment {
    /// Names present only in the current input set.
    pub added: Vec<String>,
    /// Names absent from the current input set.
    pub missing: Vec<String>,
    /// Names whose values differ.
    pub changed: Vec<String>,
    /// The two named input sets have exactly the same entries.
    pub inputs_match: bool,
    /// The native evidence bytes still match the receipt.
    pub evidence_matches: bool,
    /// The recorded runner configuration is a syntactically valid digest.
    /// This does not verify the live runner or VM.
    pub runner_configuration_digest_present: bool,
    /// This comparison does not establish environmental freshness.
    pub freshness: &'static str,
    /// External assumptions have not been checked.
    pub external_assumptions: &'static str,
    /// This comparison never authorizes reuse.
    pub reusable: bool,
}

/// Immutable index of the checked artifact. Check freshness against an
/// independently prepared set of current pins. Never trust a stored fresh bit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Receipt {
    format: &'static str,
    backend: &'static str,
    artifact: Artifact,
    method: Method,
    coverage: CoverageDegree,
    correspondence: Correspondence,
    outcome: RunOutcome,
    control_outcome: RunOutcome,
    witness_reached: bool,
    pins: Pins,
    outputs: Pins,
    freshness: &'static str,
    evidence_sha256: Digest,
}
impl Receipt {
    /// Names and recorded values needed to prepare a separately sourced current set.
    /// Copying these values alone is not evidence that they are still current.
    pub fn pins(&self) -> &Pins {
        &self.pins
    }

    fn compare(&self, current: &Pins, native_digest: Digest) -> InputAssessment {
        let added: Vec<_> = current
            .keys()
            .filter(|k| !self.pins.contains_key(*k))
            .cloned()
            .collect();
        let missing: Vec<_> = self
            .pins
            .keys()
            .filter(|k| !current.contains_key(*k))
            .cloned()
            .collect();
        let changed: Vec<_> = self
            .pins
            .iter()
            .filter(|(k, v)| current.get(*k).is_some_and(|value| value != *v))
            .map(|(k, _)| k.clone())
            .collect();
        let inputs_match = added.is_empty() && missing.is_empty() && changed.is_empty();
        InputAssessment {
            added,
            missing,
            changed,
            inputs_match,
            evidence_matches: native_digest == self.evidence_sha256,
            runner_configuration_digest_present: self
                .pins
                .get("runner_configuration")
                .is_some_and(|pin| Digest::from_hex(pin).is_ok()),
            freshness: "unassessed",
            external_assumptions: "unassessed",
            reusable: false,
        }
    }
    /// Return every added, missing or different recorded input in stable order.
    /// An empty list never grants freshness. VM and host binary identity,
    /// approval and external assumptions must still be established separately.
    pub fn changed_inputs(&self, current: &Pins) -> Vec<String> {
        self.pins
            .keys()
            .chain(current.keys())
            .filter(|k| self.pins.get(*k) != current.get(*k))
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }
    /// Immutable digest over the complete canonical receipt.
    pub fn digest(&self) -> Result<Digest, serde_json::Error> {
        Ok(Digest::of_bytes(&serde_json_canonicalizer::to_vec(self)?))
    }
}

impl Observation<CheckRun> {
    /// Compare current pins and the actual canonical Python log.
    pub fn assess_inputs(&self, current: &Pins) -> InputAssessment {
        let mut result = self
            .receipt
            .compare(current, Digest::of_bytes(&self.evidence.log));
        result.evidence_matches &= self.evidence.result.log_digest == self.receipt.evidence_sha256;
        result
    }
}

impl Observation<crate::go_execution::GoCheckEvidence> {
    /// Compare current pins and the canonical Go evidence.
    pub fn assess_inputs(&self, current: &Pins) -> Result<InputAssessment, serde_json::Error> {
        Ok(self.receipt.compare(
            current,
            Digest::of_bytes(&serde_json_canonicalizer::to_vec(&self.evidence)?),
        ))
    }
}

impl Observation<Value> {
    /// Compare current pins and the canonical queue-proof evidence.
    pub fn assess_inputs(&self, current: &Pins) -> Result<InputAssessment, serde_json::Error> {
        Ok(self.receipt.compare(
            current,
            Digest::of_bytes(&serde_json_canonicalizer::to_vec(&self.evidence)?),
        ))
    }
}

/// A Python trace in the existing three-run harness.
pub struct PythonTrace<'a> {
    /// Target image.
    pub image: &'a str,
    /// Exported source tree.
    pub snapshot: &'a Path,
    /// Exclusive staging directory.
    pub work: &'a Path,
    /// Structured trace, control and witness.
    pub check: &'a Check,
    /// Revision, result identity, package, nonce and subjects.
    pub inputs: RunInputs<'a>,
}

const FORMAT: &str = "hypertrial-observation/1";

fn stamp(pins: &mut Pins, runner: &dyn Runner, parts: &[(&str, &[u8])]) {
    pins.insert(
        "runner_configuration".into(),
        runner
            .configuration_digest()
            .map(|p| p.to_string())
            .unwrap_or_else(|| "unattested".into()),
    );
    for &(name, part) in parts {
        pins.insert(name.into(), Digest::of_bytes(part).to_string());
    }
    pins.insert(
        "adapter_interface".into(),
        Digest::of_bytes(include_bytes!("checker.rs")).to_string(),
    );
    pins.insert(
        "dependency_lock".into(),
        Digest::of_bytes(include_bytes!("../../../Cargo.lock")).to_string(),
    );
}

impl Checker for PythonTrace<'_> {
    type Evidence = CheckRun;
    type Error = AdapterError;

    fn execute(self, runner: &dyn Runner) -> Result<Observation<CheckRun>, AdapterError> {
        let evidence = run_check(
            runner,
            &PythonHarness,
            self.image,
            self.snapshot,
            self.work,
            self.check,
            &self.inputs,
        )?;
        let facts = &evidence.result;
        let document: Value =
            serde_json::from_slice(&evidence.log).map_err(|e| AdapterError::Log {
                detail: e.to_string(),
            })?;
        let image = document["runs"][0]["image_id"]
            .as_str()
            .ok_or_else(|| AdapterError::Log {
                detail: "missing image".into(),
            })?;
        if !document["runs"]
            .as_array()
            .is_some_and(|runs| runs.len() == 3 && runs.iter().all(|r| r["image_id"] == image))
        {
            return Err(AdapterError::Log {
                detail: "inconsistent runner images".into(),
            });
        }
        let check =
            serde_json_canonicalizer::to_vec(&(self.check, self.inputs.subjects)).map_err(|e| {
                AdapterError::Log {
                    detail: e.to_string(),
                }
            })?;
        let mut pins = Pins::from([
            ("image".into(), image.into()),
            ("source".into(), evidence.snapshot_digest.to_string()),
            (
                "checker".into(),
                Digest::of_bytes(PYTHON_SOURCE).to_string(),
            ),
            ("check".into(), Digest::of_bytes(&check).to_string()),
            ("package".into(), self.inputs.package.to_owned()),
            ("purpose".into(), self.inputs.purpose.name().to_string()),
            ("revision".into(), self.inputs.revision.to_string()),
        ]);
        stamp(
            &mut pins,
            runner,
            &[
                ("run.rs", include_bytes!("run.rs")),
                ("report.rs", include_bytes!("report.rs")),
                ("trace_file.rs", include_bytes!("trace_file.rs")),
                ("tree.rs", include_bytes!("tree.rs")),
                ("harness.rs", include_bytes!("harness.rs")),
            ],
        );
        let receipt = Receipt {
            format: FORMAT,
            backend: "python/1",
            freshness: "unassessed",
            outputs: Pins::new(),
            artifact: facts.artifact,
            method: facts.method,
            coverage: facts.coverage.degree(),
            correspondence: facts.correspondence,
            outcome: facts.outcome,
            control_outcome: facts.control_outcome,
            witness_reached: facts.witness_reached,
            pins,
            evidence_sha256: facts.log_digest,
        };
        Ok(Observation { receipt, evidence })
    }
}

/// Development queue model. Approval of the input statement is external.
/// A successful proof applies only to the model.
pub struct QueueProof<'a> {
    /// Pinned Lean image.
    pub image: &'a str,
    /// Challenge digest supplied independently from the proof.
    pub challenge: Digest,
    /// Candidate tactics.
    pub script: &'a str,
    /// Capacity in the concrete observations.
    pub capacity: u32,
    /// Observed sizes, starting from an empty queue.
    pub sizes: &'a [u32],
}
impl Checker for QueueProof<'_> {
    type Evidence = Value;
    type Error = Box<dyn std::error::Error>;
    fn execute(self, runner: &dyn Runner) -> Result<Observation<Value>, Self::Error> {
        let evidence = lean::check_queue(
            runner,
            self.image,
            self.challenge,
            self.script,
            self.capacity,
            self.sizes,
        )?;
        let mut pins = Pins::new();
        for name in [
            "image",
            "challenge",
            "policy",
            "checker",
            "model",
            "solution",
        ] {
            pins.insert(
                name.into(),
                evidence[name]
                    .as_str()
                    .ok_or("incomplete proof pins")?
                    .into(),
            );
        }
        let trace = serde_json_canonicalizer::to_vec(&(self.capacity, self.sizes))?;
        pins.insert("trace".into(), Digest::of_bytes(&trace).to_string());
        stamp(
            &mut pins,
            runner,
            &[
                ("lean/Parser.lean", include_bytes!("lean/Parser.lean")),
                ("lean/Audit.lean", include_bytes!("lean/Audit.lean")),
                ("lean/Exporter.lean", include_bytes!("lean/Exporter.lean")),
                ("lean/Queue.lean", include_bytes!("lean/Queue.lean")),
            ],
        );
        let receipt = Receipt {
            format: FORMAT,
            backend: "lean-queue/1",
            freshness: "unassessed",
            outputs: Pins::new(),
            artifact: Artifact::Model,
            method: Method::Proof,
            coverage: CoverageDegree::Universal,
            correspondence: Correspondence::Unknown,
            outcome: RunOutcome::Passed,
            control_outcome: RunOutcome::Failed,
            witness_reached: true,
            pins,
            evidence_sha256: Digest::of_bytes(&serde_json_canonicalizer::to_vec(&evidence)?),
        };
        Ok(Observation { receipt, evidence })
    }
}

impl Checker for &crate::go_execution::GoCheckRequest<'_> {
    type Evidence = crate::go_execution::GoCheckEvidence;
    type Error = crate::go_execution::GoCheckError;
    fn execute(self, runner: &dyn Runner) -> Result<Observation<Self::Evidence>, Self::Error> {
        let evidence = crate::go_execution::run_go_check(self, runner)?;
        let mut pins = Pins::from([
            ("source".into(), evidence.snapshot_digest.to_string()),
            ("image".into(), evidence.image_id.clone()),
            ("toolchain".into(), evidence.toolchain.clone()),
            ("runner".into(), evidence.runner_digest.to_string()),
            ("harness".into(), evidence.harness_digest.to_string()),
            ("allowlist".into(), evidence.allowlist_digest.to_string()),
            ("subject".into(), evidence.subject.clone()),
            ("control_step".into(), evidence.control_step.to_string()),
            ("control_mismatch".into(), evidence.control_mismatch.clone()),
        ]);
        let mut outputs = Pins::new();
        for role in &evidence.roles {
            pins.insert(
                format!("{}_source", role.role),
                role.source_digest.to_string(),
            );
            outputs.insert(
                format!("{}_binary", role.role),
                role.binary_digest.to_string(),
            );
        }
        let canonical = serde_json_canonicalizer::to_vec(&evidence).map_err(|e| {
            crate::go_execution::GoCheckError {
                stage: "receipt",
                reason: e.to_string(),
            }
        })?;
        stamp(
            &mut pins,
            runner,
            &[
                ("go_execution.rs", include_bytes!("go_execution.rs")),
                ("go_trace.rs", include_bytes!("go_trace.rs")),
                ("tree.rs", include_bytes!("tree.rs")),
            ],
        );
        let receipt = Receipt {
            format: FORMAT,
            backend: "go/1",
            freshness: "unassessed",
            outputs,
            artifact: Artifact::Source,
            method: Method::Trace,
            coverage: CoverageDegree::Sampled,
            correspondence: Correspondence::Tested,
            outcome: evidence.body_outcome,
            control_outcome: RunOutcome::Failed,
            witness_reached: true,
            pins,
            evidence_sha256: Digest::of_bytes(&canonical),
        };
        Ok(Observation { receipt, evidence })
    }
}

/// A runtime-selected request prepared by a trusted caller. This is deliberately
/// not deserializable. In particular JSON from an agent cannot choose a path,
/// a runner, a proof policy or a container image.
pub enum Job<'a> {
    /// Structured Python check.
    Python(PythonTrace<'a>),
    /// Reviewed single-package Go check.
    Go(&'a crate::go_execution::GoCheckRequest<'a>),
    /// Check the bounded queue statement against the model.
    Queue(QueueProof<'a>),
}

/// Backend evidence retained alongside a normalized observation.
#[derive(Debug)]
pub enum NativeEvidence {
    /// Original result and canonical log.
    Python(Box<CheckRun>),
    /// Generated traces, controls, binaries and runner results.
    Go(Box<crate::go_execution::GoCheckEvidence>),
    /// Original model proof transcript.
    Queue(Value),
}

impl Observation<NativeEvidence> {
    /// Compare independently supplied current pins with the retained backend evidence.
    pub fn assess_inputs(&self, current: &Pins) -> Result<InputAssessment, serde_json::Error> {
        let (digest, consistent) = match &self.evidence {
            NativeEvidence::Python(run) => (
                Digest::of_bytes(&run.log),
                run.result.log_digest == self.receipt.evidence_sha256,
            ),
            NativeEvidence::Go(run) => (
                Digest::of_bytes(&serde_json_canonicalizer::to_vec(run)?),
                true,
            ),
            NativeEvidence::Queue(run) => (
                Digest::of_bytes(&serde_json_canonicalizer::to_vec(run)?),
                true,
            ),
        };
        let mut result = self.receipt.compare(current, digest);
        result.evidence_matches &= consistent;
        Ok(result)
    }
}

/// Failure to obtain a complete observation. This cannot be counted as a pass.
#[derive(Debug)]
pub enum Incomplete {
    /// The Python check cannot be assessed.
    Python(AdapterError),
    /// A Go role could not be validated.
    Go(crate::go_execution::GoCheckError),
    /// Incomplete, refused or unavailable proof.
    Queue(Box<dyn std::error::Error>),
}

impl std::fmt::Display for Incomplete {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Python(e) => write!(f, "incomplete Python check: {e}"),
            Self::Go(e) => write!(f, "incomplete Go check: {e}"),
            Self::Queue(e) => write!(f, "incomplete queue proof: {e}"),
        }
    }
}
impl std::error::Error for Incomplete {}

impl<T> Observation<T> {
    fn map(self, f: impl FnOnce(T) -> NativeEvidence) -> Observation<NativeEvidence> {
        Observation {
            receipt: self.receipt,
            evidence: f(self.evidence),
        }
    }
}

impl Checker for Job<'_> {
    type Evidence = NativeEvidence;
    type Error = Incomplete;
    fn execute(self, runner: &dyn Runner) -> Result<Observation<NativeEvidence>, Incomplete> {
        match self {
            Self::Python(request) => request
                .execute(runner)
                .map(|o| o.map(|e| NativeEvidence::Python(Box::new(e))))
                .map_err(Incomplete::Python),
            Self::Go(request) => request
                .execute(runner)
                .map(|o| o.map(|e| NativeEvidence::Go(Box::new(e))))
                .map_err(Incomplete::Go),
            Self::Queue(request) => request
                .execute(runner)
                .map(|o| o.map(NativeEvidence::Queue))
                .map_err(Incomplete::Queue),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt(evidence: &[u8]) -> Receipt {
        Receipt {
            format: FORMAT,
            backend: "lean-queue/1",
            artifact: Artifact::Model,
            method: Method::Proof,
            coverage: CoverageDegree::Universal,
            correspondence: Correspondence::Unknown,
            outcome: RunOutcome::Passed,
            control_outcome: RunOutcome::Failed,
            witness_reached: true,
            pins: Pins::from([
                ("runner_configuration".into(), "unattested".into()),
                ("image".into(), "image-a".into()),
                ("model".into(), "model-a".into()),
            ]),
            outputs: Pins::new(),
            freshness: "unassessed",
            evidence_sha256: Digest::of_bytes(evidence),
        }
    }

    #[test]
    fn input_comparison_distinguishes_missing_changed_and_added_and_never_grants_reuse() {
        let proof = serde_json::json!({"proof":"synthetic"});
        let canonical = serde_json_canonicalizer::to_vec(&proof).unwrap();
        let mut observed = Observation {
            receipt: receipt(&canonical),
            evidence: proof,
        };
        let mut independent = observed.receipt.pins.clone();
        let matching = observed.assess_inputs(&independent).unwrap();
        assert!(matching.inputs_match && matching.evidence_matches);
        assert!(!matching.runner_configuration_digest_present && !matching.reusable);
        assert_eq!(matching.freshness, "unassessed");
        assert_eq!(matching.external_assumptions, "unassessed");
        assert_eq!(observed.receipt.correspondence, Correspondence::Unknown);

        independent.remove("model");
        independent.insert("image".into(), "image-b".into());
        independent.insert("assumption".into(), "external".into());
        let changed = observed.assess_inputs(&independent).unwrap();
        assert_eq!(changed.added, ["assumption"]);
        assert_eq!(changed.missing, ["model"]);
        assert_eq!(changed.changed, ["image"]);
        assert!(!changed.inputs_match && !changed.reusable);

        observed.evidence["proof"] = serde_json::json!("altered");
        assert!(
            !observed
                .assess_inputs(observed.receipt.pins())
                .unwrap()
                .evidence_matches
        );
        let pin = Digest::of_bytes(b"recorded runner").to_string();
        observed
            .receipt
            .pins
            .insert("runner_configuration".into(), pin);
        let attested = observed.assess_inputs(observed.receipt.pins()).unwrap();
        assert!(attested.runner_configuration_digest_present);
        assert!(!attested.evidence_matches && !attested.reusable);
        let dispatched = Observation {
            receipt: observed.receipt.clone(),
            evidence: NativeEvidence::Queue(observed.evidence.clone()),
        };
        assert_eq!(
            dispatched.assess_inputs(dispatched.receipt.pins()).unwrap(),
            attested
        );
    }

    #[test]
    fn runtime_dispatch_keeps_refused_proofs_incomplete() {
        let runner = hypertrial_runner::FakeRunner::new();
        let job = Job::Queue(QueueProof {
            image: "unknown",
            challenge: Digest::of_bytes(b"wrong statement"),
            script: lean::CAPACITY_PROOF,
            capacity: 2,
            sizes: &[1, 2],
        });
        assert!(matches!(job.execute(&runner), Err(Incomplete::Queue(_))));
        assert!(runner.requests().is_empty());
    }
}
