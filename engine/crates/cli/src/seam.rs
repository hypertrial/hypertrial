//! The test-only seam. When the `test-fakes` feature is on and `HYPERTRIAL_TEST_SCRIPT` names a script, the commands use a
//! scripted model and a fake check runner instead of the gateway and Docker. A normal build has no seam: the functions
//! below return nothing, so every command takes the real path.
//!
//! The script is a JSON object `{"models": [...]}`. Each entry is `{"stage": "<stage>", "reply": <value>, "cost_micro": <n>}`
//! for a reply, or `{"stage": "<stage>", "budget_stop": true}` for a call the budget stops. The entries of a stage are given
//! in the order its calls are made, as the scripted fake takes them.

#[cfg(feature = "test-fakes")]
mod fake {
    use hypertrial_contracts::{
        Artifact, Check, CheckResult, Common, Correspondence, Cost, Coverage, CoverageDegree,
        Digest, Method, Provenance, RecordId, RunOutcome, Text,
    };
    use hypertrial_orchestration::fake::FakeModel;
    use hypertrial_orchestration::ports::{
        CheckInputs, CheckOutcome, CheckRunError, CheckRunner, ModelCallError, ModelCalls,
        ModelReply, RunEnvironment,
    };
    use hypertrial_repository::Snapshot;
    use serde_json::Value;
    use std::path::Path;

    /// The variable that names the script.
    const VARIABLE: &str = "HYPERTRIAL_TEST_SCRIPT";
    /// The guard the fixture's enqueue checks. A snapshot that still holds it passes the body check, and one that does not
    /// fails it, so a change to the guard is a defect the revision finds.
    const GUARD: &[u8] = b"if len(self._items) >= self.capacity:";
    /// The file that holds the guard, relative to the target.
    const GUARDED_FILE: &str = "waiting_queue/__init__.py";

    pub fn active() -> bool {
        std::env::var_os(VARIABLE).is_some()
    }

    pub fn models() -> Option<Result<Box<dyn ModelCalls>, String>> {
        let path = std::env::var_os(VARIABLE)?;
        Some(load_models(Path::new(&path)).map(|model| Box::new(model) as Box<dyn ModelCalls>))
    }

    pub fn checks() -> Option<Box<dyn CheckRunner>> {
        active().then(|| Box::new(FixtureChecks) as Box<dyn CheckRunner>)
    }

    /// Reads the script at `path` into a fake model, with its replies queued in order.
    fn load_models(path: &Path) -> Result<FakeModel, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let script: Value =
            serde_json::from_str(&text).map_err(|error| format!("the script: {error}"))?;
        let entries = script["models"]
            .as_array()
            .ok_or_else(|| "the script has no models array".to_owned())?;
        let model = FakeModel::new();
        for entry in entries {
            let stage = entry["stage"]
                .as_str()
                .ok_or_else(|| "a script entry has no stage".to_owned())?;
            if entry["budget_stop"] == Value::Bool(true) {
                model.script(
                    stage,
                    Err(ModelCallError::BudgetStop {
                        spent: Cost::from_micro_dollars(0),
                    }),
                );
                continue;
            }
            let cost = Cost::from_micro_dollars(entry["cost_micro"].as_u64().unwrap_or(0));
            model.script(
                stage,
                Ok(ModelReply {
                    value: entry["reply"].clone(),
                    call: RecordId::new("call-scripted").map_err(|error| error.to_string())?,
                    model: Text::new("scripted-model").map_err(|error| error.to_string())?,
                    cost,
                }),
            );
        }
        Ok(model)
    }

    /// The fake check runner. Each check runs to a result: its body passes while the guard holds in the snapshot, and its
    /// failing control fails and its witness is reached, so every result counts as evidence when the body passes.
    struct FixtureChecks;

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
            let source = std::fs::read(snapshot.root().join(GUARDED_FILE)).unwrap_or_default();
            let guard_holds = source.windows(GUARD.len()).any(|window| window == GUARD);
            let outcome = if guard_holds {
                RunOutcome::Passed
            } else {
                RunOutcome::Failed
            };
            let log = format!("log of {}\n", check.common.id).into_bytes();
            let result = CheckResult {
                common: Common {
                    id: inputs.result_id.clone(),
                    revision: inputs.revision.clone(),
                    provenance: Provenance::Engine,
                },
                outcome,
                control_outcome: RunOutcome::Failed,
                witness_reached: true,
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
}

#[cfg(feature = "test-fakes")]
pub use fake::{active, checks, models};

#[cfg(not(feature = "test-fakes"))]
mod normal {
    use hypertrial_orchestration::ports::{CheckRunner, ModelCalls};

    /// No seam in a normal build.
    pub fn active() -> bool {
        false
    }

    /// No scripted model in a normal build.
    pub fn models() -> Option<Result<Box<dyn ModelCalls>, String>> {
        None
    }

    /// No fake check runner in a normal build.
    pub fn checks() -> Option<Box<dyn CheckRunner>> {
        None
    }
}

#[cfg(not(feature = "test-fakes"))]
pub use normal::{active, checks, models};
