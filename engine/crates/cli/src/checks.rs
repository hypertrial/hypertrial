//! The `CheckRunner` port over `hypertrial-adapters`, which runs each check in a runner container.
//!
//! Two things reach the commands from a run. A check that did not run is a [`CheckRunError`], which the loops list and
//! skip. A runner that is unavailable is also recorded in a shared flag, so the command can exit 4 once the loop returns.
//! The loops would otherwise record the runner's failure as a check that errored, and the command gates on availability
//! before it writes anything, which is the first line of defence.

use hypertrial_adapters::{AdapterError, PYTHON_SOURCE, PythonHarness, RunInputs, run_check};
use hypertrial_contracts::{Check, Digest};
use hypertrial_orchestration::ports::{
    CheckInputs, CheckOutcome, CheckRunError, CheckRunner, RunEnvironment,
};
use hypertrial_repository::Snapshot;
use hypertrial_runner::{DockerRunner, RunError};
use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

/// The reason the runner became unavailable during a command, when it did. Shared between the port and the command.
pub type UnavailableFlag = Rc<RefCell<Option<String>>>;

/// The reason an adapter error is the runner being unavailable, or `None` for any other error.
pub fn unavailable_reason(error: &AdapterError) -> Option<String> {
    match error {
        AdapterError::Runner {
            error: RunError::RunnerUnavailable(unavailable),
            ..
        } => Some(unavailable.to_string()),
        _ => None,
    }
}

/// Runs checks in the Docker runner, with the pinned Python harness and the image given on the command line.
pub struct DockerChecks {
    runner: DockerRunner,
    image: String,
    package: String,
    work: PathBuf,
    unavailable: UnavailableFlag,
}

impl DockerChecks {
    /// A port that runs every check of `package` in `image`. Work directories are made under `work`, one per run.
    pub fn new(
        image: String,
        package: String,
        work: PathBuf,
        unavailable: UnavailableFlag,
    ) -> Self {
        Self {
            runner: DockerRunner::new(),
            image,
            package,
            work,
            unavailable,
        }
    }
}

impl CheckRunner for DockerChecks {
    fn environment(&self) -> RunEnvironment {
        RunEnvironment {
            harness_sha256: Digest::of_bytes(PYTHON_SOURCE),
            image_id: self.image.clone(),
        }
    }

    /// Runs `check` against `snapshot`. The subjects of the claim are not passed to the port (see `README.md`), so no
    /// failing control can count as evidence, and every check that has a failing control ends as an error. That is the
    /// safe direction: it makes no evidence the port cannot justify.
    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        let work = self.work.join(inputs.result_id.as_str());
        let prepared = remove_if_present(&work).and_then(|()| fs::create_dir_all(&work));
        if let Err(error) = prepared {
            return Err(CheckRunError {
                reason: format!(
                    "the work directory {} cannot be prepared: {error}",
                    work.display()
                ),
            });
        }
        let run_inputs = RunInputs {
            result_id: &inputs.result_id,
            revision: &inputs.revision,
            package: &self.package,
            nonce: &inputs.nonce,
            // TODO(orchestration port): `CheckInputs` does not carry the claim's subjects yet. Until it does, this passes
            // none, and the adapter then counts no failing control as evidence. Replace `&[]` with the claim's subjects
            // (and take the package from the port) when the port change lands; see README.md "Port gap".
            subjects: &[],
        };
        let outcome = run_check(
            &self.runner,
            &PythonHarness,
            &self.image,
            snapshot.root(),
            &work,
            check,
            &run_inputs,
        );
        // The runs are finished, so their work directory is no longer needed. A directory that stays is removed by the
        // next run that uses the same identifier.
        let _ = fs::remove_dir_all(&work);
        match outcome {
            Ok(run) => Ok(CheckOutcome {
                result: run.result,
                log: run.log,
            }),
            Err(error) => {
                let reason = error.to_string();
                if let Some(unavailable) = unavailable_reason(&error) {
                    *self.unavailable.borrow_mut() = Some(unavailable);
                }
                Err(CheckRunError { reason })
            }
        }
    }
}

/// Removes `path` when something is there. A missing path is not an error.
fn remove_if_present(path: &std::path::Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => fs::remove_dir_all(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::{AdapterError, unavailable_reason};
    use hypertrial_adapters::Role;
    use hypertrial_runner::{RequestError, RunError, Unavailable};

    /// Every adapter error, with whether it is the runner being unavailable. The table is the contract of the exit code: only
    /// `RunnerUnavailable` may exit 4.
    #[test]
    fn only_an_unavailable_runner_is_flagged() {
        let cases: Vec<(AdapterError, bool)> = vec![
            (AdapterError::NotATraceCheck { method: "test" }, false),
            (
                AdapterError::InvalidInput {
                    what: "nonce",
                    reason: "too short",
                },
                false,
            ),
            (
                AdapterError::Request(RequestError::ImageNotPinned {
                    image: "image:tag".to_owned(),
                }),
                false,
            ),
            (
                AdapterError::HarnessNotPinned {
                    pinned: "a",
                    actual: "b".to_owned(),
                },
                false,
            ),
            (
                AdapterError::Staging {
                    role: Role::Body,
                    detail: "disk full".to_owned(),
                },
                false,
            ),
            (
                AdapterError::Runner {
                    role: Role::Body,
                    error: RunError::RunnerUnavailable(Unavailable::CliNotFound {
                        program: "docker".to_owned(),
                    }),
                },
                true,
            ),
            (
                AdapterError::Runner {
                    role: Role::Control,
                    error: RunError::ImageMissing {
                        image: "image".to_owned(),
                    },
                },
                false,
            ),
            (
                AdapterError::Runner {
                    role: Role::Witness,
                    error: RunError::Undetermined {
                        detail: "lost".to_owned(),
                    },
                },
                false,
            ),
            (
                AdapterError::Incomplete {
                    role: Role::Control,
                    reason: "the harness reported error".to_owned(),
                },
                false,
            ),
            (
                AdapterError::Snapshot {
                    detail: "changed".to_owned(),
                },
                false,
            ),
            (
                AdapterError::Log {
                    detail: "encode".to_owned(),
                },
                false,
            ),
            (
                AdapterError::Record {
                    detail: "field".to_owned(),
                },
                false,
            ),
        ];
        for (error, flagged) in cases {
            assert_eq!(unavailable_reason(&error).is_some(), flagged, "{error}");
        }
    }

    #[test]
    fn the_unavailable_reason_names_the_runner_problem() {
        let error = AdapterError::Runner {
            role: Role::Body,
            error: RunError::RunnerUnavailable(Unavailable::CliNotFound {
                program: "docker".to_owned(),
            }),
        };
        let reason = unavailable_reason(&error).expect("flagged");
        assert!(!reason.is_empty());
    }
}
