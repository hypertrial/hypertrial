//! The ports the commands call, and the production choices for them. The library's tests call [`crate::execute_with`] with
//! their own [`Environment`], so no code path reads a variable or a file that a test sets: a shipped binary has no switch
//! that replaces a port.

use crate::args::{Credentials, ModelMode};
use crate::checks::DockerChecks;
use crate::commands;
use crate::model::{CredentialFailure, ReplayModels};
use hypertrial_contracts::Cost;
use hypertrial_model::Credential;
use hypertrial_orchestration::ports::{CheckRunner, ModelCalls};
use hypertrial_runner::{DockerRunner, Runner};
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

/// What a build needs to make its model port.
pub struct ModelSetup<'a> {
    /// Live or replay.
    pub mode: ModelMode,
    /// The model id, as given on the command line.
    pub model: &'a str,
    /// The budget: the cap on the spend recorded in the target's transfer log.
    pub max_cost: Cost,
    /// The state directory.
    pub state: &'a Path,
    /// The target's name, already checked.
    pub target: &'a str,
    /// The credential of a live build. `None` in replay mode.
    pub credentials: Option<Credentials>,
    /// The `ant` profile, when the credential is `ant` and one is named.
    pub ant_profile: Option<&'a str>,
    /// Set by the live port to the credential failure of a call that had one: its `ant` sign-in could not be read, so that
    /// attempt was not sent, or the provider rejected the credential. The command reads it after the build stops, and
    /// prints its cause, with the hint to run `ant auth login` for an `ant` sign-in.
    pub sign_in_failed: Rc<RefCell<Option<CredentialFailure>>>,
}

/// The ports a command calls.
pub trait Environment {
    /// Whether the check runner is available: the reason when it is not. A command asks before it writes anything.
    fn runner_gate(&self) -> Result<(), String>;

    /// Whether the model port of a build can be made, without writing anything. A live build reads its key here, once,
    /// before the store is created, so a missing key leaves nothing behind. For `ant`, only the program is resolved here,
    /// on `PATH`: the token is fetched before each attempt, not here. The credential is returned for `models`, so the key
    /// is not looked up after anything is written. A build calls this after the runner gate.
    fn model_preflight(&self, setup: &ModelSetup<'_>) -> Result<Option<Credential>, String>;

    /// The model port of a build, with the credential that `model_preflight` returned, if any. Called once the store is
    /// open, so a live transfer log can sit in the target directory. It reads no secret.
    fn models(
        &self,
        setup: &ModelSetup<'_>,
        credential: Option<Credential>,
    ) -> Result<Box<dyn ModelCalls>, String>;

    /// The check runner of a command, with the scratch directory it may use for work.
    fn checks(
        &self,
        image: &str,
        package: &str,
        scratch: &Path,
    ) -> Result<Box<dyn CheckRunner>, String>;
}

/// The real ports: Docker for the checks, and for the model a replay port or the live gateway.
pub struct Production;

impl Environment for Production {
    fn runner_gate(&self) -> Result<(), String> {
        DockerRunner::new()
            .availability()
            .map_err(|error| error.to_string())
    }

    fn model_preflight(&self, setup: &ModelSetup<'_>) -> Result<Option<Credential>, String> {
        match setup.mode {
            ModelMode::Replay => Ok(None),
            ModelMode::Live => commands::live_preflight(setup),
        }
    }

    fn models(
        &self,
        setup: &ModelSetup<'_>,
        credential: Option<Credential>,
    ) -> Result<Box<dyn ModelCalls>, String> {
        match setup.mode {
            ModelMode::Replay => Ok(Box::new(ReplayModels)),
            ModelMode::Live => commands::live_models(setup, credential),
        }
    }

    fn checks(
        &self,
        image: &str,
        package: &str,
        scratch: &Path,
    ) -> Result<Box<dyn CheckRunner>, String> {
        let work = scratch.join("work");
        // The runner refuses a relative inputs path, so a relative work directory is refused here, before any model call.
        if !work.is_absolute() {
            return Err(format!(
                "the checks work directory {} must be absolute",
                work.display()
            ));
        }
        let checks = DockerChecks::new(image.to_owned(), package.to_owned(), work)
            .map_err(|error| format!("the random source: {error}"))?;
        Ok(Box::new(checks))
    }
}

#[cfg(test)]
mod tests {
    use super::{Environment, Production};
    use std::path::Path;

    #[test]
    fn a_relative_checks_work_directory_is_refused_and_an_absolute_one_is_built() {
        let refused = match Production.checks("image", "package", Path::new("scratch/target")) {
            Ok(_) => panic!("a relative work directory must be refused"),
            Err(error) => error,
        };
        assert!(refused.contains("must be absolute"), "{refused}");
        assert!(
            Production
                .checks("image", "package", Path::new("/scratch/target"))
                .is_ok()
        );
    }
}
