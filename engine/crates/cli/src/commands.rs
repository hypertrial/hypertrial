//! The commands. Each one checks its arguments and the repository first, then asks the runner whether it is available, and
//! only then touches the model's key and transfer log, the store and the scratch directory. A command that is refused
//! writes nothing. Each command returns what `lib.rs` prints. The exit codes are decided here: 0 success, 1 cannot run
//! (including a revision with no report yet), 2 usage, 3 a build that stopped and can be resumed, 4 the runner is
//! unavailable, and 5 a store fault the command reads: `verify` reads the whole store, and `report` the files on its path.

use crate::args::{
    Build, Change, Check, Credentials, ModelMode, NewChecks, Report, Revise, Verify,
};
use crate::checks::{UnavailableFlag, Watched};
use crate::env::{Environment, ModelSetup};
use crate::model::{CredentialFailure, LiveCredential, LiveModels};
use crate::output;
use crate::ports::{OsNonce, SystemClock};
use hypertrial_contracts::{Revision, Text};
use hypertrial_model::{
    AntProfile, ClaudeProvider, Credential, Gateway, OpenAiProvider, PriceTable, Provider,
    RetryPolicy, SecretSource, SecretStore, SystemStore, create_dir_durably, load_api_key,
    load_openai_key, sync_dir,
};
use hypertrial_orchestration::Error as StoreError;
use hypertrial_orchestration::build::{BuildError, BuildInput, Search, build};
use hypertrial_orchestration::identity::{self, ResumeModelError};
use hypertrial_orchestration::ports::{ModelCalls, ModelIdentity, ModelProvider};
use hypertrial_orchestration::report::stored_report;
use hypertrial_orchestration::revise::{self, Extend, Ports, ReviseError, Revised};
use hypertrial_orchestration::store::Store;
use hypertrial_repository::{
    ChangeSource, Language, Python, Repository, RepositoryError, Snapshot,
};
use serde_json::Value;
use std::cell::RefCell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// What a command prints when it finishes: its exit code, its stdout object, and its stderr lines.
#[derive(Debug, PartialEq)]
pub struct Finish {
    /// The exit code.
    pub code: u8,
    /// The one JSON object on stdout, when there is one.
    pub stdout: Option<Value>,
    /// The lines on stderr.
    pub stderr: Vec<String>,
}

/// A command that did not finish: its exit code and the one message on stderr. `notices` are the stderr lines that follow
/// the message: what the store repaired while the command wrote, when it removed a torn line before it failed.
#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    /// The exit code.
    pub code: u8,
    /// The message, printed as `error: <message>`.
    pub message: String,
    /// The notice lines printed after the message.
    pub notices: Vec<String>,
}

/// The result of a command.
pub type Outcome = Result<Finish, Failure>;

/// The exit code of a usage error.
const USAGE: u8 = 2;
/// The exit code of a command that cannot run.
const CANNOT_RUN: u8 = 1;
/// The exit code of a runner that is unavailable.
const UNAVAILABLE: u8 = 4;
/// The exit code of a store that does not hold what its name says: the states `verify` reports as faults.
const INVALID_STORE: u8 = 5;

fn cannot_run(message: impl std::fmt::Display) -> Failure {
    Failure {
        code: CANNOT_RUN,
        message: message.to_string(),
        notices: Vec::new(),
    }
}

fn usage(message: impl std::fmt::Display) -> Failure {
    Failure {
        code: USAGE,
        message: message.to_string(),
        notices: Vec::new(),
    }
}

fn unavailable(reason: impl std::fmt::Display) -> Failure {
    Failure {
        code: UNAVAILABLE,
        message: format!("runner unavailable: {reason}"),
        notices: Vec::new(),
    }
}

/// A store error, whatever command met it. A target name the store refuses is a usage error. A store that holds a fault,
/// which `verify` reports, is exit 5. A store that is absent, locked, or cannot be read or written is exit 1.
fn store_failure(error: StoreError) -> Failure {
    match error {
        StoreError::InvalidTarget { .. } => usage(error),
        StoreError::Corrupt { .. }
        | StoreError::Missing { .. }
        | StoreError::Conflict { .. }
        | StoreError::Symlink { .. }
        | StoreError::CounterBehind { .. } => Failure {
            code: INVALID_STORE,
            message: error.to_string(),
            notices: Vec::new(),
        },
        other => cannot_run(other),
    }
}

fn repository_failure(error: RepositoryError) -> Failure {
    cannot_run(format!("repository: {error}"))
}

/// The store's rule for a target name: one path component, a letter or digit, then letters, digits, `_`, `.` or `-`, at
/// most 63 bytes. The store keeps its own copy private, so the CLI checks the same rule before anything is touched.
pub fn valid_target(name: &str) -> Result<(), Failure> {
    let mut chars = name.chars();
    let valid = name.len() <= 63
        && chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    if valid {
        Ok(())
    } else {
        Err(usage(format!(
            "--target {name:?}: a target is one name of letters, digits, '_', '.' or '-', starting with a letter or digit, at most 63 bytes"
        )))
    }
}

/// The path with its links and its `.` and `..` resolved, for a path that may not exist yet: the longest existing prefix
/// is canonicalized, and the rest is appended. A `..` in the part that does not exist is an error.
pub fn resolve(path: &Path) -> io::Result<PathBuf> {
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut current = std::path::absolute(path)?;
    loop {
        match fs::canonicalize(&current) {
            Ok(mut base) => {
                for name in rest.iter().rev() {
                    base.push(name);
                }
                return Ok(base);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let (Some(name), Some(parent)) = (current.file_name(), current.parent()) else {
                    return Err(error);
                };
                rest.push(name.to_owned());
                current = parent.to_path_buf();
            }
            Err(error) => return Err(error),
        }
    }
}

/// Whether two resolved paths are the same, or one lies inside the other.
fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// Refuse a writable path that overlaps the source, including resolved aliases.
pub(crate) fn reject_source_overlap(path: &Path, source: &Path) -> io::Result<()> {
    if overlaps(&resolve(path)?, &source.canonicalize()?) {
        return Err(io::Error::other("writable path overlaps target source"));
    }
    Ok(())
}

/// The directory of a target's scratch: exports and check work directories, outside the store's files.
fn scratch_dir(state: &Path, target: &str) -> PathBuf {
    state.join("scratch").join(target)
}

/// The directory of one run of a target, which `--resume` names.
fn run_dir(state: &Path, target: &str, run: &hypertrial_contracts::RecordId) -> PathBuf {
    state
        .join("targets")
        .join(target)
        .join("runs")
        .join(run.as_str())
}

/// The transfer log of a target, which records the spend of its live calls. It sits outside the store, whose `verify`
/// faults any entry it does not know. A live build refuses to start a new store while this log exists, so a recreated
/// store cannot reuse call identifiers that the log already charges.
fn transfer_log(state: &Path, target: &str) -> PathBuf {
    state.join("transfer-logs").join(format!("{target}.jsonl"))
}

/// The scratch of one command. It removes the target's scratch when it ends, and the scratch root too when the command
/// created it, so a command leaves no export behind and says so in the README.
struct ScratchGuard {
    target_scratch: PathBuf,
    root: PathBuf,
    root_existed: bool,
}

impl ScratchGuard {
    fn new(state: &Path, target: &str) -> Self {
        let root = state.join("scratch");
        Self {
            target_scratch: scratch_dir(state, target),
            root_existed: root.exists(),
            root,
        }
    }
}

impl Drop for ScratchGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.target_scratch);
        if !self.root_existed {
            let _ = fs::remove_dir(&self.root);
        }
    }
}

/// Empties `path` so an export can write it. It is removed only when it lies inside `scratch`, after both are resolved,
/// so an input directory is never cleared.
fn clear(path: &Path, scratch: &Path) -> Result<(), Failure> {
    let inside =
        resolve(path).map_err(|error| cannot_run(format!("{}: {error}", path.display())))?;
    let root =
        resolve(scratch).map_err(|error| cannot_run(format!("{}: {error}", scratch.display())))?;
    if !inside.starts_with(&root) {
        return Err(cannot_run(format!(
            "refusing to clear {}: it is not inside the scratch directory {}",
            path.display(),
            scratch.display()
        )));
    }
    match fs::symlink_metadata(path) {
        Ok(_) => fs::remove_dir_all(path)
            .map_err(|error| cannot_run(format!("{}: {error}", path.display()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(cannot_run(format!("{}: {error}", path.display()))),
    }
}

/// Exports `revision` of `repository` to a fresh `dir` inside `scratch`, and returns the snapshot.
fn export(
    repository: &Repository,
    revision: &Revision,
    dir: &Path,
    scratch: &Path,
) -> Result<Snapshot, Failure> {
    clear(dir, scratch)?;
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| cannot_run(format!("{}: {error}", parent.display())))?;
    }
    repository.export(revision, dir).map_err(repository_failure)
}

/// The model setup of a build, from its arguments. `sign_in_failed` is the slot the live port fills with a credential failure.
fn model_setup(
    args: &Build,
    sign_in_failed: Rc<RefCell<Option<CredentialFailure>>>,
) -> ModelSetup<'_> {
    ModelSetup {
        mode: args.mode,
        provider: args.provider,
        model: &args.model,
        max_cost: args.max_cost,
        state: &args.state,
        target: &args.target,
        credentials: args.credentials,
        ant_profile: args.ant_profile.as_deref(),
        sign_in_failed,
    }
}

/// The live model's preflight: the prices load, and the credential is found before anything is written. A key is read from
/// the Keychain here, once, and the credential is returned for the port, so the port never reads it again. An `ant`
/// sign-in is found on `PATH` once. Nothing is sent.
pub fn live_preflight(setup: &ModelSetup<'_>) -> Result<Option<LiveCredential>, String> {
    crate::transfer_policy::load(setup)?;
    live_preflight_with(&SystemStore::new(), setup)
}

/// The preflight over `store`, which holds the key. Production passes the Keychain store. Tests pass a fake, so no test
/// reads the Keychain.
#[cfg(feature = "test-seam")]
pub fn live_preflight_for_tests(
    store: &dyn SecretStore,
    setup: &ModelSetup<'_>,
) -> Result<Option<LiveCredential>, String> {
    live_preflight_with(store, setup)
}

fn live_preflight_with(
    store: &dyn SecretStore,
    setup: &ModelSetup<'_>,
) -> Result<Option<LiveCredential>, String> {
    PriceTable::builtin().map_err(|error| format!("the price table: {error}"))?;
    match (setup.provider, setup.credentials) {
        (ModelProvider::Anthropic, Some(Credentials::Keychain)) => {
            load_api_key(store, &SecretSource::anthropic_keychain())
                .map(|key| Some(LiveCredential::Claude(Credential::ApiKey(key))))
                .map_err(|error| format!("the API key: {error}"))
        }
        (ModelProvider::Anthropic, Some(Credentials::Ant)) => {
            AntProfile::on_path(setup.ant_profile)
                .map(|profile| Some(LiveCredential::Claude(Credential::Ant(profile))))
                .map_err(|error| error.to_string())
        }
        // The OpenAI key is read from its own Keychain item, and no other credential reaches the OpenAI provider (O101).
        (ModelProvider::OpenAi, Some(Credentials::Keychain)) => {
            load_openai_key(store, &SecretSource::openai_keychain())
                .map(|key| Some(LiveCredential::OpenAi(key)))
                .map_err(|error| format!("the OpenAI key: {error}"))
        }
        (ModelProvider::OpenAi, Some(Credentials::Ant)) => {
            Err("--provider openai takes --credentials keychain only".to_owned())
        }
        (ModelProvider::Anthropic, None) => {
            Err("a live build needs --credentials keychain or ant".to_owned())
        }
        (ModelProvider::OpenAi, None) => {
            Err("a live build needs --credentials keychain".to_owned())
        }
    }
}

/// The directory that holds the entry of the state directory, as `--state` names it. A link's entry is in the link's
/// own parent, so a link is not resolved. A trailing `..` is resolved, since its entry is in the parent of the
/// directory it names. A trailing `.` is dropped lexically, as `Path::components` drops it, so `.` is held by the
/// parent of the current directory. `None` for the root, which has no entry.
fn state_entry_holder(state: &Path) -> io::Result<Option<PathBuf>> {
    let absolute = std::path::absolute(state)?;
    let resolved = match absolute.components().next_back() {
        Some(std::path::Component::ParentDir) => absolute.canonicalize()?,
        _ => absolute,
    };
    Ok(resolved.parent().map(Path::to_path_buf))
}

/// The live model port, for the credential the preflight returned. The budget is the transfer log of the target, so the
/// spend it records counts against `max_cost` on every run. It reads no secret.
pub fn live_models(
    setup: &ModelSetup<'_>,
    credential: Option<LiveCredential>,
) -> Result<Box<dyn ModelCalls>, String> {
    let credential = credential
        .ok_or_else(|| "the live model's credential was not resolved at preflight".to_owned())?;
    let provider: Box<dyn Provider> = match (setup.provider, credential) {
        (ModelProvider::Anthropic, LiveCredential::Claude(credential)) => {
            Box::new(ClaudeProvider::with_credential(credential))
        }
        (ModelProvider::OpenAi, LiveCredential::OpenAi(key)) => Box::new(OpenAiProvider::new(key)),
        _ => {
            return Err(
                "the live model's credential is not the credential of its provider".to_owned(),
            );
        }
    };
    live_port(setup, provider, crate::transfer_policy::load(setup)?)
}

/// The identity a call of `setup` carries: its provider and its model (O102).
pub fn identity_of(setup: &ModelSetup<'_>) -> Result<ModelIdentity, String> {
    let model = Text::new(setup.model).map_err(|error| format!("--model: {error}"))?;
    Ok(ModelIdentity::new(setup.provider, model))
}

/// The deadline of an OpenAI attempt, which may take 930 seconds and may be retried. The default of 1,200 seconds would leave
/// no room for a retry of such an attempt (docs/v2-openai-provider.md, "The request").
const OPENAI_DEADLINE: Duration = Duration::from_secs(3600);

/// The live model port over `provider`, with the model, the budget, the transfer log and the clock of a build. The
/// provider decides where calls go and how they are signed. Production passes the Anthropic provider for the credential,
/// and a test may pass a provider for a loopback stub.
fn live_port(
    setup: &ModelSetup<'_>,
    provider: Box<dyn Provider>,
    allow: hypertrial_model::AllowRule,
) -> Result<Box<dyn ModelCalls>, String> {
    let identity = identity_of(setup)?;
    let prices = PriceTable::builtin().map_err(|error| format!("the price table: {error}"))?;
    // Every entry on the path from the directory that holds the state directory's entry down to the transfer log is
    // synced before the first call, on every live build. An earlier build may have created one of these and failed
    // before syncing its parent, so this does not depend on what this build creates.
    let sync_entry =
        |dir: &Path| sync_dir(dir).map_err(|error| format!("{}: {error}", dir.display()));
    let holder = state_entry_holder(setup.state)
        .map_err(|error| format!("{}: {error}", setup.state.display()))?;
    if let Some(holder) = holder {
        sync_entry(&holder)?;
    }
    sync_entry(setup.state)?;
    let targets = setup.state.join("targets");
    if targets.is_dir() {
        sync_entry(&targets)?;
        let target_dir = targets.join(setup.target);
        if target_dir.is_dir() {
            sync_entry(&target_dir)?;
        }
    }
    let log = transfer_log(setup.state, setup.target);
    if let Some(dir) = log.parent() {
        create_dir_durably(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    }
    let mut gateway = Gateway::open(provider, Arc::new(prices), setup.max_cost, allow, &log)
        .map_err(|error| format!("the transfer log {}: {error}", log.display()))?
        .with_presend_retries_only();
    if setup.provider == ModelProvider::OpenAi {
        gateway = gateway.with_retry(RetryPolicy {
            deadline: OPENAI_DEADLINE,
            ..RetryPolicy::default()
        });
    }
    Ok(Box::new(LiveModels::new(
        gateway,
        identity,
        Box::new(SystemClock),
        Rc::clone(&setup.sign_in_failed),
    )))
}

/// The replay port of a build or a revision: it makes no call, and refuses each one. The end-to-end tests use it to show what
/// a replay run does. It is built only with the `test-seam` feature.
#[cfg(feature = "test-seam")]
pub fn replay_port_for_tests(identity: ModelIdentity) -> Box<dyn ModelCalls> {
    Box::new(crate::model::ReplayModels::new(identity))
}

/// The live port over a provider that a test chooses. The end-to-end tests use it to send an `ant` call to a loopback stub.
/// It is built only with the `test-seam` feature, which only this crate's dev-dependency on itself enables, so no shipped
/// build can route a call through it.
#[cfg(feature = "test-seam")]
pub fn live_port_for_tests(
    setup: &ModelSetup<'_>,
    provider: Box<dyn Provider>,
) -> Result<Box<dyn ModelCalls>, String> {
    live_port(setup, provider, crate::model::allow_rule())
}

/// Test-only preparation port; has no network or secret access.
#[cfg(feature = "test-seam")]
pub fn prepare_port_for_tests(setup: &ModelSetup<'_>) -> Result<Box<dyn ModelCalls>, String> {
    Ok(Box::new(crate::preparation::PrepareModels::new(setup)?))
}

/// Test-only live port with the real owner policy and a caller-supplied loopback provider.
#[cfg(feature = "test-seam")]
pub fn policy_port_for_tests(
    setup: &ModelSetup<'_>,
    provider: Box<dyn Provider>,
) -> Result<Box<dyn ModelCalls>, String> {
    live_port(setup, provider, crate::transfer_policy::load(setup)?)
}

/// The flags a resume must give again. A run does not store the model mode or the credential, and a resume does not check
/// them, so the advice names them. A replay build needs none. The provider is the run's, from its `run` line (O102).
fn resume_flags(args: &Build, provider: ModelProvider) -> String {
    format!(
        "{}{}",
        provider_flag(provider),
        credential_flags(args.mode, args.credentials, args.ant_profile.as_deref())
    )
}

/// The `--provider` a resume must give for a run of `provider`: nothing for Claude, which is the default, and
/// `--provider openai` for an OpenAI run. A Claude hint does not change by a byte.
fn provider_flag(provider: ModelProvider) -> &'static str {
    match provider {
        ModelProvider::Anthropic => "",
        ModelProvider::OpenAi => " --provider openai",
    }
}

/// Refuses a model that is not a model of `provider`, before anything is written (O101). A model the price table gives to
/// the other provider is refused. An OpenAI model with no price is refused. A Claude model with no price is found when it is
/// called, as it is today. The model's name is not echoed.
fn check_provider_model(provider: ModelProvider, model: &str) -> Result<(), Failure> {
    let prices =
        PriceTable::builtin().map_err(|error| cannot_run(format!("the price table: {error}")))?;
    match prices.provider(model) {
        Some(name) if name == provider.name() => Ok(()),
        Some(name) => Err(usage(format!(
            "--model is a model of {name}, not of {}",
            provider.name()
        ))),
        None if provider == ModelProvider::OpenAi => Err(usage(
            "--model is not a model with a price, so it is not an OpenAI model",
        )),
        None => Ok(()),
    }
}

/// The identity a command asks a resume to name: its provider and its model (O102).
fn requested_identity(provider: ModelProvider, model: &str) -> Result<ModelIdentity, Failure> {
    let model = Text::new(model).map_err(|error| usage(format!("--model: {error}")))?;
    Ok(ModelIdentity::new(provider, model))
}

/// Refuses a resume that names another provider, model or effort than its run began with. Nothing is written or sent: the
/// store is read under a shared lock, and the lock is released before the command writes anything. A finished run is not
/// checked, since it is returned as stored (O96).
fn check_resume(
    state: &Path,
    target: &str,
    run: &hypertrial_contracts::RecordId,
    requested: &ModelIdentity,
) -> Result<(), Failure> {
    let store = Store::open_read_only(state, target).map_err(store_failure)?;
    identity::check_resume(&store, run, requested).map_err(|error| match error {
        ResumeModelError::Changed(reason) => usage(reason),
        ResumeModelError::Store(error) => store_failure(error),
    })
}

/// The credential flags a resume must give again, with a leading space, or nothing for a replay.
fn credential_flags(
    mode: ModelMode,
    credentials: Option<Credentials>,
    ant_profile: Option<&str>,
) -> String {
    if mode == ModelMode::Prepare {
        return " --model-mode prepare".to_owned();
    }
    match credentials {
        None => String::new(),
        Some(Credentials::Keychain) => " --model-mode live --credentials keychain".to_owned(),
        Some(Credentials::Ant) => {
            let profile =
                ant_profile.map_or_else(String::new, |name| format!(" --ant-profile {name}"));
            format!(" --model-mode live --credentials ant{profile}")
        }
    }
}

/// The failure of a build that returned an error. An input the loop refuses is a usage error, such as a resume with another
/// search setting. Anything else cannot run, and a head that would move is refused with nothing written.
fn build_failure(error: BuildError) -> Failure {
    match error {
        BuildError::Input(_) => usage(error),
        BuildError::Store(error) => store_failure(error),
        other => cannot_run(format!("build: {other}")),
    }
}

/// The failure of a revision or a check that the loop refused. An unavailable runner is exit 4, and nothing is committed. A
/// `--resume` of another change, cap, package or revision is a usage error (spec section 7). `step` is the new-checks flags,
/// which the resume must give again, because the run does not store them. The provider of the step's run comes from its
/// `run` line.
fn revise_failure(
    error: ReviseError,
    stage: &str,
    step: Option<&NewChecks>,
    store: &Store,
) -> Failure {
    match error {
        ReviseError::Unavailable { reason, run, .. } => {
            let reason = output::safe_text(&reason);
            let flags = match (&run, step) {
                (Some(run), Some(step)) => match identity::recorded_provider(store, run) {
                    Ok(provider) => revise_resume_flags(step, provider),
                    Err(error) => return store_failure(error),
                },
                _ => String::new(),
            };
            Failure {
                code: UNAVAILABLE,
                message: match run {
                    Some(run) => format!(
                        "runner unavailable: {reason}; nothing was committed; resume with --resume {run}{flags}"
                    ),
                    None => format!("runner unavailable: {reason}; nothing was committed"),
                },
                notices: Vec::new(),
            }
        }
        ReviseError::Stopped {
            run,
            stage,
            reason,
            provider,
        } => {
            let stage = output::safe_text(&stage);
            let reason = output::safe_text(&reason);
            let flags = step.map_or_else(String::new, |step| revise_resume_flags(step, provider));
            Failure {
                code: 3,
                message: format!(
                    "new checks stopped at {stage}: {reason}; nothing was committed; resume with --resume {run}{flags}"
                ),
                notices: Vec::new(),
            }
        }
        ReviseError::Store(error) => store_failure(error),
        other @ ReviseError::Resume { .. } => usage(format!("{stage}: {other}")),
        other => cannot_run(format!("{stage}: {other}")),
    }
}

/// The flags a revision's resume must give again: the model flags the step takes, the cap it ran with, the provider of its
/// run, and the credential.
fn revise_resume_flags(step: &NewChecks, provider: ModelProvider) -> String {
    format!(
        " --model {} --max-dollars {} --max-new-obligations {}{}{}",
        shell_word(&step.model),
        step.max_cost,
        step.max_new_obligations,
        provider_flag(provider),
        credential_flags(step.mode, step.credentials, step.ant_profile.as_deref())
    )
}

/// A value as one shell word, so the flags the message prints can be pasted: bare when a shell reads it as it is, otherwise in
/// single quotes.
fn shell_word(value: &str) -> String {
    let bare = !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._/:@+=,-".contains(&byte));
    if bare {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

/// `build`: runs stages S0 to S9 for one revision and package, in a new run or in the run named by `--resume`. A runner
/// that becomes unavailable during the run stops it, and the command exits 4 and names the run to resume.
pub fn build_command(env: &dyn Environment, args: &Build) -> Outcome {
    valid_target(&args.target)?;
    Text::new(&args.model).map_err(|error| usage(format!("--model: {error}")))?;
    check_provider_model(args.provider, &args.model)?;
    let repository = Repository::open(&args.repo).map_err(repository_failure)?;
    repository.pin(&args.revision).map_err(repository_failure)?;
    if let Some(run) = args
        .resume
        .as_ref()
        .filter(|run| !run_dir(&args.state, &args.target, run).is_dir())
    {
        return Err(cannot_run(format!(
            "no run {run} in target {} under {}",
            args.target,
            args.state.display()
        )));
    }
    if let Some(run) = &args.resume {
        let requested = requested_identity(args.provider, &args.model)?;
        check_resume(&args.state, &args.target, run, &requested)?;
    }
    env.runner_gate().map_err(unavailable)?;
    let sign_in_failed: Rc<RefCell<Option<CredentialFailure>>> = Rc::default();
    let setup = model_setup(args, Rc::clone(&sign_in_failed));
    let credential = env.model_preflight(&setup).map_err(cannot_run)?;
    let log = transfer_log(&args.state, &args.target);
    if args.mode == ModelMode::Live
        && !args.state.join("targets").join(&args.target).exists()
        && log.exists()
    {
        return Err(cannot_run(format!(
            "the transfer log {} is left from an earlier store of this target: a new store cannot start over its spend, so remove the log to start over",
            log.display()
        )));
    }
    let store = match args.resume {
        Some(_) => Store::open(&args.state, &args.target),
        None => {
            create_dir_durably(&args.state)
                .map_err(|error| cannot_run(format!("{}: {error}", args.state.display())))?;
            Store::create(&args.state, &args.target)
        }
    }
    .map_err(store_failure)?;
    let models = env.models(&setup, credential).map_err(cannot_run)?;
    let scratch = scratch_dir(&args.state, &args.target);
    let _scratch = ScratchGuard::new(&args.state, &args.target);
    let checks = env
        .checks(&args.image, &args.package, &scratch)
        .map_err(cannot_run)?;
    let unavailable: UnavailableFlag = Rc::default();
    let watched = Watched::new(checks.as_ref(), Rc::clone(&unavailable));
    let nonces =
        OsNonce::new().map_err(|error| cannot_run(format!("the random source: {error}")))?;
    fs::create_dir_all(&scratch)
        .map_err(|error| cannot_run(format!("{}: {error}", scratch.display())))?;
    let search = if args.no_search {
        Search::Off
    } else {
        Search::On {
            max_stub_runs: args.max_stub_runs,
        }
    };
    let input = BuildInput {
        repo: &args.repo,
        revision: &args.revision,
        package: &args.package,
        scratch: &scratch,
        store: &store,
        state: &args.state,
        target: &args.target,
        max_cost: args.max_cost,
        resume: args.resume.as_ref(),
        models: models.as_ref(),
        checks: &watched,
        nonces: &nonces,
        search,
    };
    let report = build(&input).map_err(|error| {
        // A build that fails has still removed any torn line its appends found, and the removal is printed with the error.
        let mut failure = build_failure(error);
        failure.notices = output::build_notice_lines(&store.take_repairs());
        failure
    })?;
    // The hints name the provider the run began with, from its `run` line (O102).
    let provider = identity::recorded_provider(&store, &report.run).map_err(store_failure)?;
    let notices = output::build_notice_lines(&report.notices);
    if let Some(reason) = unavailable.borrow().clone() {
        return Err(Failure {
            code: UNAVAILABLE,
            message: format!(
                "runner unavailable: {reason}; resume with --resume {}{}",
                report.run,
                resume_flags(args, provider)
            ),
            notices,
        });
    }
    let stdout = output::build(&report).map_err(|error| Failure {
        code: CANNOT_RUN,
        message: format!("the engine report: {error}"),
        notices: notices.clone(),
    })?;
    match &report.stopped {
        Some(stopped) => {
            let mut stderr = vec![output::build_stop_line(
                stopped,
                &report.run,
                &resume_flags(args, provider),
            )];
            let failure = sign_in_failed.borrow().clone();
            if let Some(failure) = failure {
                // The cause line is printed for every credential failure. The hint is for `ant` only: a keychain key that
                // the provider rejected has no sign-in to run `ant auth login` for.
                let sign_in = args.credentials == Some(Credentials::Ant);
                stderr.push(output::sign_in_cause(&failure.cause(sign_in)));
                if sign_in {
                    let rejected = matches!(failure, CredentialFailure::Rejected(_));
                    stderr.push(output::sign_in_hint(
                        &report.run,
                        args.ant_profile.as_deref(),
                        rejected,
                    ));
                }
            }
            stderr.extend(notices);
            Ok(Finish {
                code: 3,
                stdout: Some(stdout),
                stderr,
            })
        }
        None => {
            // A pair not judged, lost to cut-off answers or refused, is listed and counted by the output module (O106).
            let mut stderr = output::build_sources_lines(&report);
            stderr.extend(notices);
            Ok(Finish {
                code: 0,
                stdout: Some(stdout),
                stderr,
            })
        }
    }
}

/// `revise`: applies the change to the base revision and commits the network at the changed revision. With the model flags it
/// also runs the new-checks step (O96), whose calls are made as a build's are, under the target's cumulative budget. A step
/// that stops leaves the revision uncommitted and exits 3 with the run to resume.
pub fn revise_command(env: &dyn Environment, args: &Revise) -> Outcome {
    valid_target(&args.target)?;
    if let Some(step) = &args.new_checks {
        Text::new(&step.model).map_err(|error| usage(format!("--model: {error}")))?;
        check_provider_model(step.provider, &step.model)?;
    }
    let repository = Repository::open(&args.repo).map_err(repository_failure)?;
    let base_revision = repository.pin(&args.base).map_err(repository_failure)?;
    let state = resolve(&args.state)
        .map_err(|error| cannot_run(format!("{}: {error}", args.state.display())))?;
    let scratch = scratch_dir(&args.state, &args.target);
    let scratch_resolved =
        resolve(&scratch).map_err(|error| cannot_run(format!("{}: {error}", scratch.display())))?;
    let change = match &args.change {
        Change::Directory(dir) => {
            let canonical = fs::canonicalize(dir)
                .map_err(|error| usage(format!("--change-dir {}: {error}", dir.display())))?;
            if !canonical.is_dir() {
                return Err(usage(format!(
                    "--change-dir {} is not a directory",
                    dir.display()
                )));
            }
            if overlaps(&canonical, &state) || overlaps(&canonical, &scratch_resolved) {
                return Err(usage(format!(
                    "--change-dir {} must not be, contain or lie inside the state directory {} or its scratch",
                    dir.display(),
                    args.state.display()
                )));
            }
            ChangeSource::Directory(dir)
        }
        Change::Commit(sha) => {
            repository.pin(sha).map_err(repository_failure)?;
            ChangeSource::Commit {
                repository: &repository,
                revision: sha,
            }
        }
    };
    if let Some(run) = args
        .new_checks
        .as_ref()
        .and_then(|step| step.resume.as_ref())
        .filter(|run| !run_dir(&args.state, &args.target, run).is_dir())
    {
        return Err(cannot_run(format!(
            "no run {run} in target {} under {}",
            args.target,
            args.state.display()
        )));
    }
    if let Some(step) = &args.new_checks
        && let Some(run) = &step.resume
    {
        let requested = requested_identity(step.provider, &step.model)?;
        check_resume(&args.state, &args.target, run, &requested)?;
    }
    env.runner_gate().map_err(unavailable)?;
    let sign_in_failed: Rc<RefCell<Option<CredentialFailure>>> = Rc::default();
    let setup = args.new_checks.as_ref().map(|step| ModelSetup {
        mode: step.mode,
        provider: step.provider,
        model: &step.model,
        max_cost: step.max_cost,
        state: &args.state,
        target: &args.target,
        credentials: step.credentials,
        ant_profile: step.ant_profile.as_deref(),
        sign_in_failed: Rc::clone(&sign_in_failed),
    });
    let credential = match &setup {
        Some(setup) => env.model_preflight(setup).map_err(cannot_run)?,
        None => None,
    };
    let store = Store::open(&args.state, &args.target).map_err(store_failure)?;
    let _scratch = ScratchGuard::new(&args.state, &args.target);
    let models = match &setup {
        Some(setup) => Some(env.models(setup, credential).map_err(cannot_run)?),
        None => None,
    };
    let checks = env
        .checks(&args.image, &args.package, &scratch)
        .map_err(cannot_run)?;
    let base = export(
        &repository,
        &base_revision,
        &scratch.join("base").join(base_revision.as_str()),
        &scratch,
    )?;
    let changed = scratch.join("changed");
    clear(&changed, &scratch)?;
    let nonces =
        OsNonce::new().map_err(|error| cannot_run(format!("the random source: {error}")))?;
    let languages: [&dyn Language; 1] = [&Python];
    let ports = Ports {
        runner: checks.as_ref(),
        nonces: &nonces,
        languages: &languages,
    };
    let extend = match (&args.new_checks, &models) {
        (Some(step), Some(models)) => Some(Extend {
            store: &store,
            models: models.as_ref(),
            package: &args.package,
            max_cost: step.max_cost,
            max_new_obligations: step.max_new_obligations,
            resume: step.resume.as_ref(),
        }),
        _ => None,
    };
    let revised = revise::revise(
        &store,
        &base_revision,
        &base,
        change,
        &changed,
        &ports,
        extend.as_ref(),
    )
    .map_err(|error| {
        let stopped = matches!(error, ReviseError::Stopped { .. });
        let mut failure = revise_failure(error, "revise", args.new_checks.as_ref(), &store);
        failure
            .notices
            .extend(output::build_notice_lines(&store.take_repairs()));
        if stopped
            && let Some(step) = &args.new_checks
            && let Some(cause) = sign_in_failed.borrow().clone()
        {
            let sign_in = step.credentials == Some(Credentials::Ant);
            failure
                .notices
                .push(output::sign_in_cause(&cause.cause(sign_in)));
        }
        failure
    })?;
    let (stdout, mut stderr) = match &revised {
        Revised::Made(report) => output::revise(report),
        Revised::Stored(stored) => output::stored_revise(stored),
    }
    .map_err(|error| cannot_run(format!("the engine report: {error}")))?;
    let Revised::Made(report) = &revised else {
        return Ok(Finish {
            code: 0,
            stdout: Some(stdout),
            stderr,
        });
    };
    stderr.extend(output::new_checks_lines(report));
    // Older completed reports can contain a stopped step. Preserve their recorded notices when displayed.
    let stopped = report
        .new_checks
        .as_ref()
        .and_then(|checks| checks.stopped.as_ref());
    if let (Some(stopped), Some(step)) = (stopped, &args.new_checks) {
        stderr.push(output::revise_stop_line(stopped));
        let failure = sign_in_failed.borrow().clone();
        if let Some(failure) = failure {
            let sign_in = step.credentials == Some(Credentials::Ant);
            stderr.push(output::sign_in_cause(&failure.cause(sign_in)));
        }
    }
    Ok(Finish {
        code: 0,
        stdout: Some(stdout),
        stderr,
    })
}

/// `check`: runs every check of the revision's network against its own snapshot, and commits the network again.
pub fn check_command(env: &dyn Environment, args: &Check) -> Outcome {
    valid_target(&args.target)?;
    let repository = Repository::open(&args.repo).map_err(repository_failure)?;
    let revision = repository.pin(&args.revision).map_err(repository_failure)?;
    env.runner_gate().map_err(unavailable)?;
    let store = Store::open(&args.state, &args.target).map_err(store_failure)?;
    let scratch = scratch_dir(&args.state, &args.target);
    let _scratch = ScratchGuard::new(&args.state, &args.target);
    let checks = env
        .checks(&args.image, &args.package, &scratch)
        .map_err(cannot_run)?;
    let snapshot = export(
        &repository,
        &revision,
        &scratch.join("check").join(revision.as_str()),
        &scratch,
    )?;
    let nonces =
        OsNonce::new().map_err(|error| cannot_run(format!("the random source: {error}")))?;
    let languages: [&dyn Language; 1] = [&Python];
    let ports = Ports {
        runner: checks.as_ref(),
        nonces: &nonces,
        languages: &languages,
    };
    let report = revise::check(&store, &revision, &snapshot, &ports)
        .map_err(|error| revise_failure(error, "check", None, &store))?;
    let (stdout, stderr) = output::check(&report)
        .map_err(|error| cannot_run(format!("the engine report: {error}")))?;
    Ok(Finish {
        code: 0,
        stdout: Some(stdout),
        stderr,
    })
}

/// `report`: the engine report of a revision, read from the store alone. Read-only: nothing is written, swept or created,
/// and no runner, repository, key or model is touched. A revision with no report yet is a cannot-run error (exit 1). A
/// fault on the files it reads is exit 5, and a file it does not read is not checked (O69).
pub fn report_command(args: &Report) -> Outcome {
    valid_target(&args.target)?;
    let revision = Revision::new(&args.revision)
        .map_err(|error| cannot_run(format!("--revision {:?}: {error}", args.revision)))?;
    let store = Store::open_read_only(&args.state, &args.target).map_err(store_failure)?;
    let bytes = stored_report(&store, &revision).map_err(store_failure)?;
    let stdout = output::report(&bytes)
        .map_err(|error| cannot_run(format!("the engine report: {error}")))?;
    Ok(Finish {
        code: 0,
        stdout: Some(stdout),
        stderr: Vec::new(),
    })
}

/// `verify`: opens the store read-only and reports its faults and notices. Exit 5 when it has a fault.
pub fn verify(args: &Verify) -> Outcome {
    valid_target(&args.target)?;
    let store = Store::open_read_only(&args.state, &args.target).map_err(store_failure)?;
    let report = store.verify();
    let code = if report.ok() { 0 } else { 5 };
    Ok(Finish {
        code,
        stdout: Some(output::verify(&report)),
        stderr: output::verify_lines(&report),
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Failure, cannot_run, live_models, live_preflight_with, resolve, revise_failure,
        revise_resume_flags, shell_word, state_entry_holder, store_failure, usage, valid_target,
    };
    use crate::args::{Credentials, ModelMode, NewChecks};
    use crate::env::ModelSetup;
    use crate::model::LiveCredential;
    use hypertrial_contracts::{Cost, RecordId, Revision};
    use hypertrial_model::fake::FakeStore;
    use hypertrial_model::{AntProfile, Credential};
    use hypertrial_orchestration::Error as StoreError;
    use hypertrial_orchestration::ports::{IdKind, ModelProvider};
    use hypertrial_orchestration::revise::ReviseError;
    use hypertrial_orchestration::store::Store;
    use std::cell::RefCell;
    use std::io;
    use std::path::PathBuf;
    use std::rc::Rc;
    use tempfile::TempDir;

    /// A fake key of the shape the model crate accepts. No test reads a real one.
    const FAKE_KEY: &str = "sk-ant-api03-0123456789abcdefghij";

    #[test]
    fn resume_hints_preserve_no_send_preparation_mode() {
        assert_eq!(
            super::credential_flags(ModelMode::Prepare, None, None),
            " --model-mode prepare"
        );
        assert_eq!(super::credential_flags(ModelMode::Replay, None, None), "");
    }

    #[test]
    fn the_production_ant_branch_builds_its_port_and_sends_nothing() {
        // The profile's program is never run here: a port is built, and no call is made, so no token is fetched and no
        // request leaves the machine. The path is absolute and does not exist, which `AntProfile::at` does not check.
        let state = tempfile::TempDir::new().expect("temp dir");
        let profile = AntProfile::at(PathBuf::from("/nonexistent-stand-in/ant"), Some("console"))
            .expect("an absolute path and a valid profile");
        let setup = ModelSetup {
            mode: ModelMode::Live,
            provider: ModelProvider::Anthropic,
            model: "claude-haiku-5-5",
            max_cost: Cost::from_micro_dollars(1_000_000),
            state: state.path(),
            target: "waiting-queue",
            credentials: Some(Credentials::Ant),
            ant_profile: Some("console"),
            sign_in_failed: Rc::default(),
        };
        crate::transfer_policy::fixture(&setup);
        assert!(
            live_models(
                &setup,
                Some(LiveCredential::Claude(Credential::Ant(profile)))
            )
            .is_ok()
        );
    }

    /// A live keychain setup for a fresh state directory. The state holds nothing, so a test can see what was written.
    fn keychain_setup(state: &std::path::Path) -> ModelSetup<'_> {
        ModelSetup {
            mode: ModelMode::Live,
            provider: ModelProvider::Anthropic,
            model: "claude-haiku-5-5",
            max_cost: Cost::from_micro_dollars(1_000_000),
            state,
            target: "waiting-queue",
            credentials: Some(Credentials::Keychain),
            ant_profile: None,
            sign_in_failed: Rc::new(RefCell::new(None)),
        }
    }

    #[test]
    fn transfer_policy_requires_exact_scope_and_refuses_links() {
        let state = tempfile::tempdir().unwrap();
        let mut setup = keychain_setup(state.path());
        assert!(crate::transfer_policy::load(&setup).is_err());
        crate::transfer_policy::fixture(&setup);
        assert!(crate::transfer_policy::load(&setup).is_ok());
        let dir = state.path().join("transfer-policy");
        let policy = dir.join("waiting-queue.anthropic.json");
        std::fs::copy(&policy, dir.join("waiting-queue.openai.json")).unwrap();
        setup.provider = ModelProvider::OpenAi;
        assert!(crate::transfer_policy::load(&setup).is_err());
        setup.provider = ModelProvider::Anthropic;
        setup.model = "other";
        assert!(crate::transfer_policy::load(&setup).is_err());
        setup.model = "claude-haiku-5-5";
        setup.target = "different";
        std::fs::copy(&policy, dir.join("different.anthropic.json")).unwrap();
        assert!(crate::transfer_policy::load(&setup).is_err());
        setup.target = "waiting-queue";
        let moved = dir.join("elsewhere");
        std::fs::rename(&policy, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &policy).unwrap();
        assert!(crate::transfer_policy::load(&setup).is_err());
    }

    #[test]
    fn the_key_is_read_once_at_preflight_and_the_port_takes_that_credential() {
        let state = tempfile::TempDir::new().expect("temp dir");
        let store = FakeStore::holding(FAKE_KEY);
        let setup = keychain_setup(state.path());
        let credential = live_preflight_with(&store, &setup)
            .expect("the key is found")
            .expect("a keychain build carries the key");
        assert!(matches!(
            credential,
            LiveCredential::Claude(Credential::ApiKey(_))
        ));
        assert_eq!(store.reads(), 1, "the key is read once, at preflight");
        // The port takes the credential as an argument and has no store to read, so it cannot read the key again.
        crate::transfer_policy::fixture(&setup);
        assert!(live_models(&setup, Some(credential)).is_ok());
    }

    #[test]
    fn a_missing_key_is_refused_at_preflight_after_one_read_and_names_no_value() {
        let state = tempfile::TempDir::new().expect("temp dir");
        let store = FakeStore::empty();
        let error =
            live_preflight_with(&store, &keychain_setup(state.path())).expect_err("no key is set");
        assert_eq!(
            error,
            "the API key: no API key is set in the macOS Keychain item org.hypertrial.anthropic / api-key"
        );
        assert_eq!(store.reads(), 1);
    }

    #[test]
    fn a_key_that_is_not_in_the_expected_form_is_refused_without_echoing_it() {
        let state = tempfile::TempDir::new().expect("temp dir");
        let store = FakeStore::holding("not-a-key-but-a-secret-anyway");
        let error = live_preflight_with(&store, &keychain_setup(state.path()))
            .expect_err("the value is not a key");
        assert!(error.starts_with("the API key: "), "{error}");
        assert!(!error.contains("not-a-key-but-a-secret-anyway"), "{error}");
    }

    #[test]
    fn a_store_that_cannot_be_read_is_refused_at_preflight() {
        let state = tempfile::TempDir::new().expect("temp dir");
        let store =
            FakeStore::unreadable("macOS Keychain access failed; unlock your login keychain");
        let error = live_preflight_with(&store, &keychain_setup(state.path()))
            .expect_err("the store cannot be read");
        assert_eq!(
            error,
            "the API key: the secret store could not be read: macOS Keychain access failed; unlock your login keychain"
        );
        assert_eq!(store.reads(), 1);
    }

    #[test]
    fn every_store_error_has_one_exit_code() {
        let path = PathBuf::from("/state/targets/t/file");
        let invalid_store = [
            StoreError::Corrupt {
                path: path.clone(),
                reason: "not canonical".to_owned(),
            },
            StoreError::Missing { path: path.clone() },
            StoreError::Conflict { path: path.clone() },
            StoreError::Symlink { path: path.clone() },
            StoreError::CounterBehind {
                kind: IdKind::Check,
                counter: 0,
                issued: RecordId::new("chk-0001").expect("id"),
            },
        ];
        for error in invalid_store {
            let text = error.to_string();
            let failure = store_failure(error);
            assert_eq!(failure.code, 5, "{text}");
            assert_eq!(failure.message, text);
        }
        let cannot_run_errors = [
            StoreError::NoReport {
                revision: Revision::new(&"0".repeat(40)).expect("revision"),
                reason: "the revision has no head".to_owned(),
            },
            StoreError::NoStore { path: path.clone() },
            StoreError::Locked { path: path.clone() },
            StoreError::ReadOnly { path: path.clone() },
            StoreError::Io {
                path: path.clone(),
                source: io::Error::other("disk"),
            },
            StoreError::Encode {
                reason: "a value".to_owned(),
            },
        ];
        for error in cannot_run_errors {
            assert_eq!(store_failure(error).code, 1);
        }
        let usage_error = store_failure(StoreError::InvalidTarget {
            name: "../x".to_owned(),
        });
        assert_eq!(usage_error.code, 2);
        assert_eq!(cannot_run("x").code, 1);
        assert_eq!(usage("x").code, 2);
    }

    #[test]
    fn a_stopped_revise_returns_its_run_and_resume_flags() {
        let state = tempfile::TempDir::new().expect("temp dir");
        let store = Store::create(state.path(), "waiting-queue").expect("store");
        let step = NewChecks {
            provider: hypertrial_orchestration::ports::ModelProvider::Anthropic,
            model: "test-model".into(),
            max_cost: Cost::from_micro_dollars(5_000_000),
            mode: ModelMode::Live,
            credentials: Some(Credentials::Keychain),
            ant_profile: None,
            max_new_obligations: 40,
            resume: None,
        };
        let error = ReviseError::Stopped {
            run: RecordId::new("run-0001").expect("run"),
            stage: "checks-change".into(),
            reason: "budget\nforged".into(),
            provider: hypertrial_orchestration::ports::ModelProvider::Anthropic,
        };
        let failure = revise_failure(error, "revise", Some(&step), &store);
        assert_eq!(failure.code, 3);
        assert!(failure.message.contains("--resume run-0001"));
        assert!(failure.message.contains("--max-dollars 5"));
        assert!(failure.message.contains("budget\\nforged"));
        assert!(!failure.message.contains('\n'));
    }

    #[test]
    fn a_revise_refused_under_another_environment_is_a_cannot_run_error() {
        use hypertrial_contracts::Digest;
        use hypertrial_orchestration::report::Environment;
        let environment = |harness: &[u8], image: &str| Environment {
            harness_sha256: Digest::of_bytes(harness),
            image_id: image.to_owned(),
        };
        let store_state = tempfile::TempDir::new().expect("temp dir");
        let store = Store::create(store_state.path(), "waiting-queue").expect("a store");
        let failure = revise_failure(
            ReviseError::Environment {
                base: Revision::new(&"0".repeat(40)).expect("revision"),
                recorded: Some(Box::new(environment(b"recorded", "image-a"))),
                runner: Box::new(environment(b"runner", "image-a")),
                successor: None,
            },
            "revise",
            None,
            &store,
        );
        assert_eq!(failure.code, 1);
        assert!(
            failure.message.starts_with("revise: the checks of base "),
            "{}",
            failure.message
        );
    }

    #[test]
    fn a_failure_keeps_its_message() {
        assert_eq!(
            cannot_run("boom"),
            Failure {
                code: 1,
                message: "boom".to_owned(),
                notices: Vec::new(),
            }
        );
    }

    #[test]
    fn the_target_rule_matches_the_store_rule() {
        for good in ["waiting-queue", "a", "A1.b_c-d", &"x".repeat(63)] {
            assert!(valid_target(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "-x",
            ".x",
            "_x",
            "../x",
            "a/b",
            "/abs",
            "a b",
            &"x".repeat(64),
        ] {
            assert_eq!(valid_target(bad).map_err(|f| f.code), Err(2), "{bad}");
        }
    }

    #[test]
    fn the_state_entry_holder_follows_how_the_state_is_named() {
        let cwd = std::env::current_dir()
            .expect("cwd")
            .canonicalize()
            .expect("cwd");
        let parent = cwd.parent().expect("a parent").to_path_buf();
        let grandparent = parent.parent().expect("a grandparent").to_path_buf();
        let holder = |name: &str| state_entry_holder(std::path::Path::new(name)).expect("a holder");
        assert_eq!(holder("state"), Some(cwd.clone()));
        assert_eq!(holder("./state"), Some(cwd.clone()));
        assert_eq!(holder("state/"), Some(cwd.clone()));
        assert_eq!(holder("."), Some(parent));
        assert_eq!(holder(".."), Some(grandparent));
        assert_eq!(holder("/x"), Some(PathBuf::from("/")));
        assert_eq!(holder("/"), None);
    }

    #[test]
    fn a_link_to_the_state_directory_is_held_by_the_link_not_by_its_target() {
        let dir = TempDir::new().expect("temp dir");
        // The target sits in a sibling of the link's directory, so resolving the link would name `other`, not `dir`.
        let other = dir.path().join("other");
        std::fs::create_dir(&other).expect("other");
        let real = other.join("real");
        std::fs::create_dir(&real).expect("real");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("link");
        assert_eq!(
            state_entry_holder(&link).expect("a holder"),
            Some(dir.path().to_path_buf())
        );
    }

    #[test]
    fn a_parent_reached_through_a_link_is_held_by_the_directory_it_resolves_to() {
        let dir = TempDir::new().expect("temp dir");
        let real = dir.path().join("real");
        std::fs::create_dir_all(real.join("sub")).expect("real/sub");
        std::os::unix::fs::symlink(real.join("sub"), dir.path().join("a")).expect("link");
        // `a/..` resolves through the link to `real`, which is where the entry of `real/state` lives.
        let holder = state_entry_holder(&dir.path().join("a").join("..").join("state"))
            .expect("a holder")
            .expect("a holder path");
        assert_eq!(
            holder.canonicalize().expect("the holder"),
            real.canonicalize().expect("real")
        );
        // A trailing `..` through the link names `real`, whose entry is in `dir`.
        let trailing = state_entry_holder(&dir.path().join("a").join(".."))
            .expect("a holder")
            .expect("a holder path");
        assert_eq!(
            trailing.canonicalize().expect("the holder"),
            dir.path().canonicalize().expect("dir")
        );
    }

    #[test]
    fn resolve_follows_existing_links_and_keeps_missing_tails() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let real = dir.path().join("real");
        std::fs::create_dir_all(&real).expect("dir");
        let missing = real.join("not-yet").join("deeper");
        let resolved = resolve(&missing).expect("resolves");
        assert!(resolved.ends_with("real/not-yet/deeper"), "{resolved:?}");
        assert!(resolved.starts_with(std::fs::canonicalize(&real).expect("canonical")));
    }

    #[test]
    fn the_transfer_log_of_a_relative_state_is_the_log_of_the_absolute_state() {
        // The state is the one the parser hands the command, so the log is derived from what `build_command` derives it
        // from. Live mode cannot run in the end-to-end tests, so the path is checked here.
        use super::transfer_log;
        use crate::args::{Command, parse};
        let words = [
            "build",
            "--repo",
            "/r",
            "--revision",
            "abc",
            "--package",
            "p",
            "--state",
            "relative-state",
            "--target",
            "t",
            "--image",
            "i",
            "--model",
            "m",
            "--max-dollars",
            "1",
        ]
        .map(std::ffi::OsString::from);
        let state = match parse(&words).expect("the arguments parse") {
            Command::Build(build) => build.state,
            other => panic!("not a build: {other:?}"),
        };
        let cwd = std::env::current_dir().expect("the working directory");
        let log = transfer_log(&state, "t");
        assert!(log.is_absolute(), "{log:?}");
        assert_eq!(log, transfer_log(&cwd.join("relative-state"), "t"));
        assert_eq!(
            log,
            cwd.join("relative-state")
                .join("transfer-logs")
                .join("t.jsonl")
        );
    }

    #[test]
    fn the_flags_a_step_prints_paste_as_the_words_they_are() {
        assert_eq!(shell_word("claude-haiku-5-5"), "claude-haiku-5-5");
        assert_eq!(shell_word("claude haiku"), "'claude haiku'");
        assert_eq!(shell_word("it's"), "'it'\\''s'");
        assert_eq!(shell_word(""), "''");
        let step = NewChecks {
            provider: ModelProvider::Anthropic,
            model: "claude haiku".to_owned(),
            max_cost: Cost::from_micro_dollars(1_000_000),
            mode: ModelMode::Live,
            credentials: Some(Credentials::Ant),
            ant_profile: Some("work".to_owned()),
            max_new_obligations: 40,
            resume: None,
        };
        assert_eq!(
            revise_resume_flags(&step, ModelProvider::Anthropic),
            " --model 'claude haiku' --max-dollars 1.000000 --max-new-obligations 40 --model-mode live --credentials ant --ant-profile work"
        );
    }
}
