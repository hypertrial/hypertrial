//! The `CheckRunner` port over `hypertrial-adapters`, which runs each check in a runner container.
//!
//! A check that did not run is a [`CheckRunError`] the loops list and skip. A runner that is unavailable is a
//! `CheckRunError::unavailable`, which the loops stop on. [`Watched`] records that error, so a build can exit 4 once its
//! loop has stopped and name the run to resume.

use hypertrial_adapters::{
    AdapterError, PYTHON_SOURCE, PythonHarness, RunInputs, Stub as AdapterStub, StubInputs,
    StubKind as AdapterStubKind, StubRun, StubVerdict,
    checker::{Checker, PythonTrace},
    run_check_stubbed,
};
use hypertrial_contracts::{Check, Digest, Revision};
use hypertrial_orchestration::ports::{
    CheckInputs, CheckOutcome, CheckRunError, CheckRunner, NonceSource, RunEnvironment, Stub,
    StubOutcome,
};
use hypertrial_repository::{Origin, Snapshot};
use hypertrial_runner::{DockerRunner, RunError};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::ports::OsNonce;

/// The inputs the harness runs one check with. The purpose is the one the port was given (O92).
fn run_inputs_of<'a>(package: &'a str, inputs: &'a CheckInputs) -> RunInputs<'a> {
    RunInputs {
        purpose: inputs.purpose,
        result_id: &inputs.result_id,
        revision: &inputs.revision,
        package,
        nonce: &inputs.nonce,
        subjects: &inputs.subjects,
    }
}

/// The reason the runner became unavailable during a command, when it did. Shared between [`Watched`] and the command.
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

/// The port error of an adapter error: an unavailable runner is [`CheckRunError::unavailable`], and every other error is a
/// check that did not run.
pub fn check_run_error(error: &AdapterError) -> CheckRunError {
    match unavailable_reason(error) {
        Some(reason) => CheckRunError::unavailable(reason),
        None => CheckRunError::new(error.to_string()),
    }
}

/// The port's outcome of a stubbed run. Each verdict maps to its own outcome, and an adapter error is an error, never a
/// verdict: an unavailable runner is [`CheckRunError::unavailable`].
pub fn stub_outcome(result: Result<StubRun, AdapterError>) -> Result<StubOutcome, CheckRunError> {
    match result {
        Ok(run) => Ok(match run.verdict {
            StubVerdict::Survives { .. } => StubOutcome::Survives,
            StubVerdict::Killed { .. } => StubOutcome::Killed,
            StubVerdict::NotReached => StubOutcome::NotReached,
            StubVerdict::NotApplicable { reason } => StubOutcome::NotApplicable { reason },
        }),
        Err(error) => Err(check_run_error(&error)),
    }
}

/// The adapter's name for an orchestration stub kind. The names are the same in both crates.
fn adapter_kind(
    kind: hypertrial_orchestration::ports::StubKind,
) -> Result<AdapterStubKind, CheckRunError> {
    AdapterStubKind::from_name(kind.name()).map_err(|error| check_run_error(&error))
}

/// The revision a snapshot is at, as the loops name it: its commit, or for a directory, its snapshot digest.
fn revision_of(snapshot: &Snapshot) -> Result<Revision, CheckRunError> {
    match snapshot.origin() {
        Origin::Commit(revision) => Ok(revision.clone()),
        Origin::Directory => Revision::new(&snapshot.digest().to_string())
            .map_err(|error| CheckRunError::new(error.to_string())),
        _ => Err(CheckRunError::new(
            "a snapshot origin this runner does not know",
        )),
    }
}

/// Runs checks in the Docker runner, with the pinned Python harness and the image given on the command line.
pub struct DockerChecks {
    runner: DockerRunner,
    image: String,
    package: String,
    work: PathBuf,
    nonces: OsNonce,
}

impl DockerChecks {
    /// A port that runs every check of `package` in `image`. Work directories are made under `work`, one per run.
    pub fn new(image: String, package: String, work: PathBuf) -> std::io::Result<Self> {
        Ok(Self {
            runner: DockerRunner::new(),
            image,
            package,
            work,
            nonces: OsNonce::new()?,
        })
    }

    /// Makes an empty work directory for one run, named by `id`, and returns its path.
    fn work_for(&self, id: &str) -> Result<PathBuf, CheckRunError> {
        let work = self.work.join(id);
        let prepared = remove_if_present(&work).and_then(|()| fs::create_dir_all(&work));
        prepared.map(|()| work.clone()).map_err(|error| {
            CheckRunError::new(format!(
                "the work directory {} cannot be prepared: {error}",
                work.display()
            ))
        })
    }
}

impl CheckRunner for DockerChecks {
    fn environment(&self) -> RunEnvironment {
        RunEnvironment {
            harness_sha256: Digest::of_bytes(PYTHON_SOURCE),
            image_id: self.image.clone(),
        }
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        let work = self.work_for(inputs.result_id.as_str())?;
        let run_inputs = run_inputs_of(&self.package, inputs);
        let outcome = PythonTrace {
            image: &self.image,
            snapshot: snapshot.root(),
            work: &work,
            check,
            inputs: run_inputs,
        }
        .execute(&self.runner)
        .map(|observation| observation.into_evidence());
        // The runs are finished, so their work directory is no longer needed.
        let _ = fs::remove_dir_all(&work);
        match outcome {
            Ok(run) => Ok(CheckOutcome {
                result: run.result,
                log: run.log,
            }),
            Err(error) => Err(check_run_error(&error)),
        }
    }

    fn run_stub(
        &self,
        snapshot: &Snapshot,
        check: &Check,
        stub: &Stub,
    ) -> Result<StubOutcome, CheckRunError> {
        let adapter_stub = AdapterStub {
            subject: stub.subject.clone(),
            kind: adapter_kind(stub.kind)?,
        };
        let revision = revision_of(snapshot)?;
        let nonce = self.nonces.next_nonce();
        let work = self.work_for(&nonce)?;
        let inputs = StubInputs {
            revision: &revision,
            package: &self.package,
            nonce: &nonce,
            stub: &adapter_stub,
        };
        let outcome = run_check_stubbed(
            &self.runner,
            &PythonHarness,
            &self.image,
            snapshot.root(),
            &work,
            check,
            &inputs,
        );
        let _ = fs::remove_dir_all(&work);
        stub_outcome(outcome)
    }
}

/// A check runner that records, in a shared flag, the runner being unavailable. The loops stop on that error, and the
/// command reads the flag to exit 4 and name the run to resume.
pub struct Watched<'a> {
    inner: &'a dyn CheckRunner,
    unavailable: UnavailableFlag,
}

impl<'a> Watched<'a> {
    /// Wraps `inner`, recording any unavailable runner in `unavailable`.
    pub fn new(inner: &'a dyn CheckRunner, unavailable: UnavailableFlag) -> Self {
        Self { inner, unavailable }
    }

    fn note(&self, error: Option<&CheckRunError>) {
        if let Some(error) = error
            && error.unavailable
        {
            *self.unavailable.borrow_mut() = Some(error.reason.clone());
        }
    }
}

impl CheckRunner for Watched<'_> {
    fn environment(&self) -> RunEnvironment {
        self.inner.environment()
    }

    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        let result = self.inner.run_check(snapshot, check, inputs);
        self.note(result.as_ref().err());
        result
    }

    fn run_stub(
        &self,
        snapshot: &Snapshot,
        check: &Check,
        stub: &Stub,
    ) -> Result<StubOutcome, CheckRunError> {
        let result = self.inner.run_stub(snapshot, check, stub);
        self.note(result.as_ref().err());
        result
    }
}

/// Removes `path` when something is there. A missing path is not an error.
fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => fs::remove_dir_all(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::{AdapterError, check_run_error, stub_outcome, unavailable_reason};
    use hypertrial_adapters::{Role, Stub, StubKind, StubRun, StubVerdict};
    use hypertrial_contracts::{Digest, Purpose, RecordId, Revision, RunOutcome, Symbol};
    use hypertrial_orchestration::ports::{CheckInputs, StubKind as PortKind, StubOutcome};
    use hypertrial_runner::{RequestError, RunError, Unavailable};

    fn a_stub() -> Stub {
        Stub {
            subject: Symbol::new("waiting_queue.WaitingQueue.enqueue").expect("symbol"),
            kind: StubKind::Empty,
        }
    }

    fn run_with(verdict: StubVerdict) -> StubRun {
        StubRun {
            stub: a_stub(),
            verdict,
            body: RunOutcome::Passed,
            log: Vec::new(),
            snapshot_digest: Digest::of_bytes(b"snapshot"),
        }
    }

    /// Every adapter error, with whether it is the runner being unavailable. Only `RunnerUnavailable` may exit 4.
    fn adapter_errors() -> Vec<(AdapterError, bool)> {
        vec![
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
            // The other runner errors, so that every `RunError` variant is in the table: each is a check that did not run,
            // and none is an unavailable runner.
            (
                AdapterError::Runner {
                    role: Role::Body,
                    error: RunError::Request(RequestError::ImageNotPinned {
                        image: "image:tag".to_owned(),
                    }),
                },
                false,
            ),
            (
                AdapterError::Runner {
                    role: Role::Body,
                    error: RunError::ImageRefused {
                        image: "image".to_owned(),
                        reason: "it declares volumes",
                    },
                },
                false,
            ),
            (
                AdapterError::Runner {
                    role: Role::Body,
                    error: RunError::NeverStarted {
                        step: "create",
                        detail: "no such command".to_owned(),
                    },
                },
                false,
            ),
            (
                AdapterError::Runner {
                    role: Role::Body,
                    error: RunError::Cancelled,
                },
                false,
            ),
            (
                AdapterError::Runner {
                    role: Role::Body,
                    error: RunError::CleanupFailed {
                        container: "container".to_owned(),
                        detail: "still listed".to_owned(),
                        verdict: None,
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
        ]
    }

    #[test]
    fn each_run_is_given_the_purpose_of_its_inputs() {
        for purpose in [Purpose::Base, Purpose::Changed] {
            let inputs = CheckInputs {
                result_id: RecordId::new("result-1").expect("an identifier"),
                revision: Revision::new(&"a".repeat(40)).expect("a revision"),
                nonce: "n".repeat(32),
                subjects: Vec::new(),
                purpose,
            };
            assert_eq!(
                super::run_inputs_of("waiting_queue", &inputs).purpose,
                purpose
            );
        }
    }

    /// Only an unavailable runner is flagged, and the port error carries the flag.
    #[test]
    fn only_an_unavailable_runner_is_flagged() {
        // `RunError` has eight variants at this version, and each appears once in the table.
        let runner_errors = adapter_errors()
            .into_iter()
            .filter(|(error, _)| matches!(error, AdapterError::Runner { .. }))
            .count();
        assert_eq!(runner_errors, 8);
        for (error, flagged) in adapter_errors() {
            assert_eq!(unavailable_reason(&error).is_some(), flagged, "{error}");
            assert_eq!(check_run_error(&error).unavailable, flagged, "{error}");
        }
    }

    /// Every stub verdict maps to its own outcome, one to one.
    #[test]
    fn every_stub_verdict_maps_to_its_outcome() {
        let cases = [
            (
                StubVerdict::Survives { stub_calls: 2 },
                StubOutcome::Survives,
            ),
            (StubVerdict::Killed { stub_calls: 1 }, StubOutcome::Killed),
            (StubVerdict::NotReached, StubOutcome::NotReached),
            (
                StubVerdict::NotApplicable {
                    reason: "the subject is a class".to_owned(),
                },
                StubOutcome::NotApplicable {
                    reason: "the subject is a class".to_owned(),
                },
            ),
        ];
        for (verdict, expected) in cases {
            assert_eq!(
                stub_outcome(Ok(run_with(verdict.clone()))),
                Ok(expected),
                "{verdict:?}"
            );
        }
    }

    /// An adapter error is never a verdict: it is an error, and only an unavailable runner is flagged unavailable.
    #[test]
    fn every_adapter_error_of_a_stub_is_an_error_and_never_a_verdict() {
        for (error, flagged) in adapter_errors() {
            let mapped = stub_outcome(Err(error.clone()));
            let port_error = mapped.expect_err("an error, not a verdict");
            assert_eq!(port_error.unavailable, flagged, "{error}");
        }
    }

    /// Every orchestration stub kind names an adapter stub kind, so no stub is refused for its name.
    #[test]
    fn every_stub_kind_has_the_same_name_in_the_adapter() {
        for kind in PortKind::ALL {
            let adapter = StubKind::from_name(kind.name()).expect("the adapter knows the kind");
            assert_eq!(adapter.name(), kind.name());
        }
    }
}
