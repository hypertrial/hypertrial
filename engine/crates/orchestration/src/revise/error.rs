//! The errors of the check and revision loops.

use crate::Error as StoreError;
use crate::build::BuildError;
use crate::ports::ModelProvider;
use crate::report::Environment;
use hypertrial_contracts::{Digest, RecordId, Revision};
use hypertrial_decision::DecisionError;
use hypertrial_evidence::EvidenceError;
use hypertrial_repository::RepositoryError;
use std::fmt;

/// The flags a resume of the new-checks step of an Anthropic run must give, with the values left to the operator: the
/// engine does not know them. A resume must give the same base, change, package and `--max-new-obligations` as its run,
/// and the provider, model and effort are checked against the run's (O102). The budget is not the run's: it is the target's
/// cumulative budget, and a resume must give the same `--max-dollars`. The live mode and credential are needed for a call
/// to be sent.
pub const STEP_RESUME_FLAGS: &str = "--model <id> --max-dollars <usd> --max-new-obligations <n> --model-mode live --credentials keychain|ant[ --ant-profile <name>]";

/// The flags of a resume of an OpenAI run's new-checks step: the same as [`STEP_RESUME_FLAGS`], with the provider, and the
/// keychain as the only credential (O102).
pub const STEP_RESUME_FLAGS_OPENAI: &str = "--model <id> --max-dollars <usd> --max-new-obligations <n> --provider openai --model-mode live --credentials keychain";

/// The flags a resume of a run of `provider` must give for its new-checks step. The Anthropic flags are unchanged.
pub fn step_resume_flags(provider: ModelProvider) -> &'static str {
    match provider {
        ModelProvider::Anthropic => STEP_RESUME_FLAGS,
        ModelProvider::OpenAi => STEP_RESUME_FLAGS_OPENAI,
    }
}

/// An error from the check or revision loop. A loop that fails before it commits writes no head, so the base head stays
/// in force. Objects it stored before the failure are unnamed by any network and are harmless.
#[derive(Debug)]
#[non_exhaustive]
pub enum ReviseError {
    /// The store failed to read or write.
    Store(StoreError),
    /// The repository layer failed: a change could not be applied, or a snapshot could not be read or indexed.
    Repository(RepositoryError),
    /// The decision crate refused its input.
    Decision(DecisionError),
    /// The evidence crate refused its input.
    Evidence(EvidenceError),
    /// A record, network or identifier could not be built.
    Contracts(String),
    /// The base snapshot or the given snapshot does not match the network it is used with, or the revision is already
    /// committed from another base.
    Base {
        /// What does not match.
        reason: String,
    },
    /// A check's outcome does not belong to its inputs, or its method is not the check's. The outcome is refused, and
    /// nothing is committed.
    Outcome {
        /// The check whose outcome was refused.
        check: RecordId,
        /// What is wrong with it.
        reason: String,
    },
    /// `check` was asked to rewrite a revision that a later network names as its previous. Rewriting it would change
    /// the network the later one was built from, so the head is not moved.
    Superseded {
        /// The revision that was asked to be checked.
        revision: Revision,
        /// The digest of the stored network that names it as previous.
        successor: Digest,
    },
    /// The changed tree is at the revision of the base.
    SameRevision(Revision),
    /// The base's checks were made under another environment than this runner's, or their environment is not recorded.
    /// Behavior Changed compares a result at the base with one at the new revision, so a difference of harness or image
    /// may be the environment's and not the change's. Nothing was run or committed.
    Environment {
        /// The base revision, whose head records the environment.
        base: Revision,
        /// The environment the base's head records, or `None` when it records none. Boxed to keep `ReviseError` small.
        recorded: Option<Box<Environment>>,
        /// The environment of this runner. Boxed to keep `ReviseError` small.
        runner: Box<Environment>,
        /// The digest of a stored network whose `previous` is the base's head, when one exists. `check` refuses such a
        /// revision, so the base cannot be checked under this runner.
        successor: Option<Digest>,
    },
    /// The check runner is unavailable. Nothing was committed: no network and no head were written, and the command can be
    /// run again once the runner is back.
    Unavailable {
        /// The check that found the runner unavailable.
        check: RecordId,
        /// Why, as the runner reported it.
        reason: String,
        /// The run of the new checks, when the step was running. It is resumed with `--resume`.
        run: Option<RecordId>,
    },
    /// The new checks' step failed with a fault, not a stop. Nothing was committed, and the run is resumed with `--resume`.
    Step {
        /// The run of the step.
        run: RecordId,
        /// The fault of the build that made the step fail.
        source: Box<BuildError>,
        /// The provider of the run, which its resume must name.
        provider: ModelProvider,
    },
    /// The step stopped before commit and requires an explicit resume.
    Stopped {
        /// Run to resume.
        run: RecordId,
        /// Stage where it stopped.
        stage: String,
        /// Reason for the stop.
        reason: String,
        /// Provider of the run.
        provider: ModelProvider,
    },
    /// `--resume` names a run that is not a run of this change, or was started with another cap, or cannot be resumed here.
    Resume {
        /// What does not match.
        reason: String,
    },
    /// The revision's head was made without the new checks, and the request asks for them. Nothing was run or written.
    StepMissing {
        /// The revision.
        revision: Revision,
    },
    /// The revision's head was moved by `check` after the new checks were made, so a revise cannot repeat them. Nothing was
    /// run or written.
    RecheckedAfterStep {
        /// The revision.
        revision: Revision,
    },
    /// The revision's head was made with the new checks, and their run has no `complete` entry yet, so `check` is refused.
    /// `--resume RUN` of the revise writes the entry.
    StepIncomplete {
        /// The revision.
        revision: Revision,
        /// The run whose `complete` entry is missing.
        run: RecordId,
        /// The provider of the run, which its resume must name.
        provider: ModelProvider,
    },
    /// An internal invariant does not hold. This is a bug in the loop, and nothing was committed.
    Internal(String),
}

impl fmt::Display for ReviseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => write!(f, "store: {error}"),
            Self::Repository(error) => write!(f, "repository: {error}"),
            Self::Decision(error) => write!(f, "decision: {error}"),
            Self::Evidence(error) => write!(f, "evidence: {error}"),
            Self::Contracts(reason) => write!(f, "contracts: {reason}"),
            Self::Base { reason } => write!(f, "base: {reason}"),
            Self::Outcome { check, reason } => write!(f, "check {check}: {reason}"),
            Self::Superseded {
                revision,
                successor,
            } => write!(
                f,
                "revision {revision} is the previous revision of stored network {successor}, so its head is not rewritten"
            ),
            Self::SameRevision(revision) => {
                write!(f, "the change is at the base revision {revision}")
            }
            Self::Environment {
                base,
                recorded,
                runner,
                successor,
            } => {
                match recorded {
                    Some(recorded) => write!(
                        f,
                        "the checks of base {base} ran under {recorded}, and this runner is {runner}"
                    )?,
                    None => write!(
                        f,
                        "the environment of base {base} is not recorded, and this runner is {runner}"
                    )?,
                }
                match successor {
                    None => write!(f, "; run `check` on {base} under this runner first"),
                    Some(successor) => write!(
                        f,
                        "; {base} has the successor network {successor}, and `check` refuses a revision that has one, so build the base in a new state directory under this runner"
                    ),
                }
            }
            Self::Unavailable { check, reason, run } => match run {
                None => write!(
                    f,
                    "the check runner is unavailable at check {check}, so nothing was committed: {reason}"
                ),
                Some(run) => write!(
                    f,
                    "the check runner is unavailable at check {check}, so nothing was committed: {reason}; resume with --resume {run}"
                ),
            },
            Self::Step {
                run,
                source,
                provider,
            } => write!(
                f,
                "the new checks of run {run} failed, so nothing was committed: {source}; resume with --resume {run} {}",
                step_resume_flags(*provider)
            ),
            Self::Stopped {
                run,
                stage,
                reason,
                provider,
            } => write!(
                f,
                "the new checks of run {run} stopped at {stage}: {reason}; nothing was committed; resume with --resume {run} {}",
                step_resume_flags(*provider)
            ),
            Self::Resume { reason } => write!(f, "cannot resume: {reason}"),
            Self::StepMissing { revision } => write!(
                f,
                "revision {revision} has a head made without the new checks, so they cannot be added to it; revise the change into a new store"
            ),
            Self::RecheckedAfterStep { revision } => write!(
                f,
                "revision {revision} was checked after its new checks were made, so they cannot be repeated; `hypertrial report` shows the current head"
            ),
            Self::StepIncomplete {
                revision,
                run,
                provider,
            } => write!(
                f,
                "revision {revision} has the new checks of run {run}, which has no complete entry yet; resume it with --resume {run} {} before checking",
                step_resume_flags(*provider)
            ),
            Self::Internal(reason) => write!(f, "internal: {reason}"),
        }
    }
}

impl std::error::Error for ReviseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(error) => Some(error),
            Self::Repository(error) => Some(error),
            Self::Decision(error) => Some(error),
            Self::Evidence(error) => Some(error),
            Self::Step { source, .. } => Some(source.as_ref()),
            _ => None,
        }
    }
}

impl From<StoreError> for ReviseError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<RepositoryError> for ReviseError {
    fn from(error: RepositoryError) -> Self {
        Self::Repository(error)
    }
}

impl From<DecisionError> for ReviseError {
    fn from(error: DecisionError) -> Self {
        Self::Decision(error)
    }
}

impl From<EvidenceError> for ReviseError {
    fn from(error: EvidenceError) -> Self {
        Self::Evidence(error)
    }
}

#[cfg(test)]
mod tests {
    use super::{ReviseError, STEP_RESUME_FLAGS};
    use crate::build::BuildError;
    use crate::ports::ModelProvider;
    use hypertrial_contracts::RecordId;

    #[test]
    fn a_failed_step_names_the_flags_its_resume_needs() {
        let run = RecordId::new("run-0002").expect("an id");
        let failed = ReviseError::Step {
            run,
            source: Box::new(BuildError::Input("a line that is not JSON".to_owned())),
            provider: ModelProvider::Anthropic,
        };
        let message = failed.to_string();
        assert!(
            message.ends_with(&format!(
                "; resume with --resume run-0002 {STEP_RESUME_FLAGS}"
            )),
            "{message}"
        );
        assert!(message.contains("--model-mode live"), "{message}");
    }
}
