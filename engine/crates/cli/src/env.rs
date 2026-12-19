//! The ports the commands call, and the production choices for them. The library's tests call [`crate::execute_with`] with
//! their own [`Environment`], so no code path reads a variable or a file that a test sets: a shipped binary has no switch
//! that replaces a port.

use crate::args::ModelMode;
use crate::checks::{DockerChecks, UnavailableFlag};
use crate::commands;
use crate::model::ReplayModels;
use hypertrial_contracts::Cost;
use hypertrial_orchestration::ports::{CheckRunner, ModelCalls};
use hypertrial_runner::{DockerRunner, Runner};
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
}

/// The ports a command calls.
pub trait Environment {
    /// Whether the check runner is available: the reason when it is not. A command asks before it writes anything.
    fn runner_gate(&self) -> Result<(), String>;

    /// Whether the model port of a build can be made, without writing anything. A live build reads its key here, before
    /// the store is created, so a missing key leaves nothing behind.
    fn model_preflight(&self, _setup: &ModelSetup<'_>) -> Result<(), String> {
        Ok(())
    }

    /// The model port of a build. Called once the store is open, so a live transfer log can sit in the target directory.
    fn models(&self, setup: &ModelSetup<'_>) -> Result<Box<dyn ModelCalls>, String>;

    /// The check runner of a command. The runner sets `unavailable` when it becomes unavailable during a run.
    fn checks(
        &self,
        image: &str,
        package: &str,
        scratch: &Path,
        unavailable: &UnavailableFlag,
    ) -> Box<dyn CheckRunner>;
}

/// The real ports: Docker for the checks, and for the model a replay port or the live gateway.
pub struct Production;

impl Environment for Production {
    fn runner_gate(&self) -> Result<(), String> {
        DockerRunner::new()
            .availability()
            .map_err(|error| error.to_string())
    }

    fn model_preflight(&self, setup: &ModelSetup<'_>) -> Result<(), String> {
        match setup.mode {
            ModelMode::Replay => Ok(()),
            ModelMode::Live => commands::live_preflight(),
        }
    }

    fn models(&self, setup: &ModelSetup<'_>) -> Result<Box<dyn ModelCalls>, String> {
        match setup.mode {
            ModelMode::Replay => Ok(Box::new(ReplayModels)),
            ModelMode::Live => {
                commands::live_models(setup.model, setup.max_cost, setup.state, setup.target)
            }
        }
    }

    fn checks(
        &self,
        image: &str,
        package: &str,
        scratch: &Path,
        unavailable: &UnavailableFlag,
    ) -> Box<dyn CheckRunner> {
        Box::new(DockerChecks::new(
            image.to_owned(),
            package.to_owned(),
            scratch.join("work"),
            Rc::clone(unavailable),
        ))
    }
}
