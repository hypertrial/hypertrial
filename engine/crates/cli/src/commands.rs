//! The commands. Each one checks the runner before it writes anything, opens the store, runs its loop, and returns what
//! `lib.rs` prints. The exit codes are decided here: 0 success, 1 cannot run, 2 usage, 3 a build that stopped and can be
//! resumed, 4 the runner is unavailable, and 5 an invalid store (from `verify` only).

use crate::args::{Build, Change, Check, ModelMode, Revise, Verify};
use crate::checks::{DockerChecks, UnavailableFlag};
use crate::model::{LiveModels, ReplayModels, allow_rule};
use crate::output;
use crate::ports::{OsNonce, SystemClock};
use crate::seam;
use hypertrial_contracts::Cost;
use hypertrial_contracts::{Revision, Text};
use hypertrial_model::{
    ClaudeProvider, Gateway, PriceTable, SecretSource, SystemStore, load_api_key,
};
use hypertrial_orchestration::Error as StoreError;
use hypertrial_orchestration::build::{BuildInput, build};
use hypertrial_orchestration::ports::{CheckRunner, ModelCalls};
use hypertrial_orchestration::revise::{self, Ports};
use hypertrial_orchestration::store::Store;
use hypertrial_repository::{
    ChangeSource, Language, Python, Repository, RepositoryError, Snapshot,
};
use hypertrial_runner::{DockerRunner, Runner};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// What a command prints when it finishes: its exit code, its stdout object, and its stderr lines.
#[derive(Debug, PartialEq)]
pub struct Finish {
    pub code: u8,
    pub stdout: Option<Value>,
    pub stderr: Vec<String>,
}

/// A command that did not finish: its exit code and the one message on stderr.
#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    pub code: u8,
    pub message: String,
}

/// The result of a command.
pub type Outcome = Result<Finish, Failure>;

/// The exit code of a usage error.
const USAGE: u8 = 2;
/// The exit code of a command that cannot run.
const CANNOT_RUN: u8 = 1;
/// The exit code of a runner that is unavailable.
const UNAVAILABLE: u8 = 4;

fn cannot_run(message: impl std::fmt::Display) -> Failure {
    Failure {
        code: CANNOT_RUN,
        message: message.to_string(),
    }
}

fn usage(message: impl std::fmt::Display) -> Failure {
    Failure {
        code: USAGE,
        message: message.to_string(),
    }
}

fn unavailable(reason: impl std::fmt::Display) -> Failure {
    Failure {
        code: UNAVAILABLE,
        message: format!("runner unavailable: {reason}"),
    }
}

/// A store error: a target name the store refuses is a usage error, and anything else cannot run.
fn store_failure(error: StoreError) -> Failure {
    match error {
        StoreError::InvalidTarget { .. } => usage(error),
        other => cannot_run(other),
    }
}

/// `build`, `revise` and `check` make their checks in the runner. It is asked whether it is available before the
/// command writes anything, so an unavailable runner leaves the store as it was. The test seam replaces the runner.
fn gate_runner() -> Result<(), Failure> {
    if seam::active() {
        return Ok(());
    }
    DockerRunner::new().availability().map_err(unavailable)
}

/// The check runner of a command: the scripted fake under the seam, or Docker. The flag records the runner becoming
/// unavailable during the run, which the command turns into exit 4 after the loop returns.
fn checks_for(
    image: &str,
    package: &str,
    scratch: &Path,
    flag: &UnavailableFlag,
) -> Box<dyn CheckRunner> {
    seam::checks().unwrap_or_else(|| {
        Box::new(DockerChecks::new(
            image.to_owned(),
            package.to_owned(),
            scratch.join("work"),
            Rc::clone(flag),
        ))
    })
}

/// The scratch directory of a target. Exports and check work directories live here, outside the store's target directory.
fn scratch_dir(state: &Path, target: &str) -> PathBuf {
    state.join("scratch").join(target)
}

/// The model port of a build: the scripted fake under the seam, the replay port, or the live gateway.
fn models_for(
    mode: ModelMode,
    model: &str,
    max_cost: Cost,
    state: &Path,
    target: &str,
) -> Result<Box<dyn ModelCalls>, Failure> {
    if let Some(models) = seam::models() {
        return models.map_err(cannot_run);
    }
    match mode {
        ModelMode::Replay => Ok(Box::new(ReplayModels)),
        ModelMode::Live => live_models(model, max_cost, state, target),
    }
}

/// The live port. The key comes from the Keychain item through the model crate, and the budget is the transfer log of this
/// target, so its recorded spend counts against `max_cost` on every run.
fn live_models(
    model: &str,
    max_cost: Cost,
    state: &Path,
    target: &str,
) -> Result<Box<dyn ModelCalls>, Failure> {
    let model = Text::new(model).map_err(|error| usage(format!("--model: {error}")))?;
    let prices =
        PriceTable::builtin().map_err(|error| cannot_run(format!("the price table: {error}")))?;
    let key = load_api_key(&SystemStore::new(), &SecretSource::anthropic_keychain())
        .map_err(|error| cannot_run(format!("the API key: {error}")))?;
    let log_dir = state.join("transfer-logs");
    fs::create_dir_all(&log_dir)
        .map_err(|error| cannot_run(format!("{}: {error}", log_dir.display())))?;
    let log = log_dir.join(format!("{target}.jsonl"));
    let gateway = Gateway::open(
        Box::new(ClaudeProvider::new(key)),
        Arc::new(prices),
        max_cost,
        allow_rule(),
        &log,
    )
    .map_err(|error| cannot_run(format!("the transfer log {}: {error}", log.display())))?;
    Ok(Box::new(LiveModels::new(
        gateway,
        model,
        Box::new(SystemClock),
    )))
}

/// Empties `path` so an export can write it: removes it when it exists.
fn clear(path: &Path) -> Result<(), Failure> {
    match fs::symlink_metadata(path) {
        Ok(_) => fs::remove_dir_all(path)
            .map_err(|error| cannot_run(format!("{}: {error}", path.display()))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(cannot_run(format!("{}: {error}", path.display()))),
    }
}

fn repository_failure(error: RepositoryError) -> Failure {
    cannot_run(format!("repository: {error}"))
}

/// Exports `revision` of `repository` to a fresh `dir`, and returns the snapshot.
fn export(repository: &Repository, revision: &Revision, dir: &Path) -> Result<Snapshot, Failure> {
    clear(dir)?;
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| cannot_run(format!("{}: {error}", parent.display())))?;
    }
    repository.export(revision, dir).map_err(repository_failure)
}

/// `verify`: opens the store read-only and reports its faults and notices. Exit 5 when it has a fault.
pub fn verify(args: &Verify) -> Outcome {
    let store = Store::open_read_only(&args.state, &args.target).map_err(store_failure)?;
    let report = store.verify();
    let code = if report.ok() { 0 } else { 5 };
    Ok(Finish {
        code,
        stdout: Some(output::verify(&report)),
        stderr: output::verify_lines(&report),
    })
}

/// `build`: runs stages S0 to S6 for one revision and package, in a new run or in the run named by `--resume`.
pub fn build_command(args: &Build) -> Outcome {
    gate_runner()?;
    let scratch = scratch_dir(&args.state, &args.target);
    let flag: UnavailableFlag = Rc::default();
    let models = models_for(
        args.mode,
        &args.model,
        args.max_cost,
        &args.state,
        &args.target,
    )?;
    let checks = checks_for(&args.image, &args.package, &scratch, &flag);
    let store = Store::create(&args.state, &args.target).map_err(store_failure)?;
    let nonces =
        OsNonce::new().map_err(|error| cannot_run(format!("the random source: {error}")))?;
    fs::create_dir_all(&scratch)
        .map_err(|error| cannot_run(format!("{}: {error}", scratch.display())))?;
    let input = BuildInput {
        repo: &args.repo,
        revision: &args.revision,
        package: &args.package,
        scratch: &scratch,
        store: &store,
        state: &args.state,
        target: &args.target,
        resume: args.resume.as_ref(),
        models: models.as_ref(),
        checks: checks.as_ref(),
        nonces: &nonces,
    };
    let result = build(&input);
    let unavailable_reason = flag.borrow().clone();
    if let Some(reason) = unavailable_reason {
        return Err(unavailable(reason));
    }
    let report = result.map_err(|error| cannot_run(format!("build: {error}")))?;
    let stdout = output::build(&report, args.no_search);
    match &report.stopped {
        Some(stopped) => Ok(Finish {
            code: 3,
            stdout: Some(stdout),
            stderr: vec![output::build_stop_line(stopped, &report.run)],
        }),
        None => Ok(Finish {
            code: 0,
            stdout: Some(stdout),
            stderr: Vec::new(),
        }),
    }
}

/// `revise`: applies the change to the base revision and commits the network at the changed revision.
pub fn revise_command(args: &Revise) -> Outcome {
    gate_runner()?;
    let scratch = scratch_dir(&args.state, &args.target);
    let flag: UnavailableFlag = Rc::default();
    let checks = checks_for(&args.image, &args.package, &scratch, &flag);
    let store = Store::open(&args.state, &args.target).map_err(store_failure)?;
    let repository = Repository::open(&args.repo).map_err(repository_failure)?;
    let base_revision = repository.pin(&args.base).map_err(repository_failure)?;
    let base = export(
        &repository,
        &base_revision,
        &scratch.join("base").join(base_revision.as_str()),
    )?;
    let changed = scratch.join("changed");
    clear(&changed)?;
    let change = match &args.change {
        Change::Directory(dir) => ChangeSource::Directory(dir),
        Change::Commit(sha) => ChangeSource::Commit {
            repository: &repository,
            revision: sha,
        },
    };
    let nonces =
        OsNonce::new().map_err(|error| cannot_run(format!("the random source: {error}")))?;
    let languages: [&dyn Language; 1] = [&Python];
    let ports = Ports {
        runner: checks.as_ref(),
        nonces: &nonces,
        languages: &languages,
    };
    let result = revise::revise(&store, &base_revision, &base, change, &changed, &ports);
    let unavailable_reason = flag.borrow().clone();
    if let Some(reason) = unavailable_reason {
        return Err(unavailable(reason));
    }
    let report = result.map_err(|error| cannot_run(format!("revise: {error}")))?;
    let (stdout, stderr) = output::revise(&report);
    Ok(Finish {
        code: 0,
        stdout: Some(stdout),
        stderr,
    })
}

/// `check`: runs every check of the revision's network against its own snapshot, and commits the network again.
pub fn check_command(args: &Check) -> Outcome {
    gate_runner()?;
    let scratch = scratch_dir(&args.state, &args.target);
    let flag: UnavailableFlag = Rc::default();
    let checks = checks_for(&args.image, &args.package, &scratch, &flag);
    let store = Store::open(&args.state, &args.target).map_err(store_failure)?;
    let repository = Repository::open(&args.repo).map_err(repository_failure)?;
    let revision = repository.pin(&args.revision).map_err(repository_failure)?;
    let snapshot = export(
        &repository,
        &revision,
        &scratch.join("check").join(revision.as_str()),
    )?;
    let nonces =
        OsNonce::new().map_err(|error| cannot_run(format!("the random source: {error}")))?;
    let languages: [&dyn Language; 1] = [&Python];
    let ports = Ports {
        runner: checks.as_ref(),
        nonces: &nonces,
        languages: &languages,
    };
    let result = revise::check(&store, &revision, &snapshot, &ports);
    let unavailable_reason = flag.borrow().clone();
    if let Some(reason) = unavailable_reason {
        return Err(unavailable(reason));
    }
    let report = result.map_err(|error| cannot_run(format!("check: {error}")))?;
    let (stdout, stderr) = output::check(&report);
    Ok(Finish {
        code: 0,
        stdout: Some(stdout),
        stderr,
    })
}

/// `report` is reserved. The engine report needs stages that are not built.
pub fn report_command() -> Outcome {
    Err(usage(
        "report is not built yet: it needs the engine report, which waits for search and the missing-claim and Sources Disagree stages",
    ))
}

#[cfg(test)]
mod tests {
    use super::{Failure, cannot_run, store_failure, usage};
    use hypertrial_orchestration::Error as StoreError;
    use std::path::PathBuf;

    #[test]
    fn an_invalid_target_is_a_usage_error_and_other_store_errors_cannot_run() {
        let invalid = store_failure(StoreError::InvalidTarget {
            name: "../x".to_owned(),
        });
        assert_eq!(invalid.code, 2);
        let missing = store_failure(StoreError::NoStore {
            path: PathBuf::from("/nowhere"),
        });
        assert_eq!(missing.code, 1);
        assert_eq!(cannot_run("x").code, 1);
        assert_eq!(usage("x").code, 2);
    }

    #[test]
    fn a_failure_keeps_its_message() {
        assert_eq!(
            cannot_run("boom"),
            Failure {
                code: 1,
                message: "boom".to_owned()
            }
        );
    }
}
