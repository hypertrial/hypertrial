//! The command line. Every flag takes its value after it (`--state <dir>`), and each flag may appear once. A problem with
//! the command line is a usage error, which exits 2 before anything runs.

use hypertrial_contracts::{Cost, RecordId, Text};
use hypertrial_orchestration::ports::ModelProvider;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

/// A parsed command line.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// `--version --json`.
    Version,
    /// `verify`.
    Verify(Verify),
    /// `build`.
    Build(Build),
    /// `revise`.
    Revise(Revise),
    /// `check`.
    Check(Check),
    /// `report`.
    Report(Report),
}

/// Where a build's model calls go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelMode {
    /// Through the model gateway, which sends requests and needs a key.
    Live,
    /// Prepare the next encoded request locally without credentials.
    Prepare,
    /// Through the replay port, which sends nothing. The default.
    Replay,
}

/// The credential a live build's model calls are signed with. Named on the command line, so the operator always chooses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credentials {
    /// The API key in the macOS Keychain item `org.hypertrial.anthropic` / `api-key`.
    Keychain,
    /// The owner's `ant auth login` sign-in, read by running `ant` at call time.
    Ant,
}

/// The arguments of `verify`.
#[derive(Debug, PartialEq, Eq)]
pub struct Verify {
    /// The state directory.
    pub state: PathBuf,
    /// The target's name.
    pub target: String,
}

/// The arguments of `report`.
#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    /// The state directory.
    pub state: PathBuf,
    /// The target's name.
    pub target: String,
    /// The revision whose stored report is read, as given.
    pub revision: String,
}

/// The arguments of `build`.
#[derive(Debug, PartialEq, Eq)]
pub struct Build {
    /// The top level of the target's Git work tree.
    pub repo: PathBuf,
    /// The commit to build, as given. The repository pins it.
    pub revision: String,
    /// The package under test.
    pub package: String,
    /// The state directory.
    pub state: PathBuf,
    /// The target's name.
    pub target: String,
    /// The container image the checks run in.
    pub image: String,
    /// The provider the calls go to. `anthropic` when `--provider` is not given (O101).
    pub provider: ModelProvider,
    /// The model the calls go to.
    pub model: String,
    /// The budget, in micro-dollars. Always above zero.
    pub max_cost: Cost,
    /// Live or replay.
    pub mode: ModelMode,
    /// The credential of a live build. `Some` exactly when `mode` is live.
    pub credentials: Option<Credentials>,
    /// The `ant` profile, given with `Credentials::Ant` only. Its name is checked when the sign-in is resolved.
    pub ant_profile: Option<String>,
    /// The run to resume, when given.
    pub resume: Option<RecordId>,
    /// Whether the search for useless implementations is asked off. It skips the search and the missing-claim stage, and
    /// Sources Disagree still runs. Fixed for the run: a resume with another setting is refused.
    pub no_search: bool,
    /// The most stub runs the search may make. The search is skipped whole when its plan is over this cap. Above zero.
    pub max_stub_runs: u64,
}

/// The stub-run cap when `--max-stub-runs` is not given. The spec gives no value, so this is the build's choice.
pub const DEFAULT_MAX_STUB_RUNS: u64 = 1000;

/// What `revise` applies.
#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    /// A directory holding the changed tree.
    Directory(PathBuf),
    /// A commit of the repository.
    Commit(String),
}

/// The arguments of `revise`.
#[derive(Debug, PartialEq, Eq)]
pub struct Revise {
    /// The top level of the target's Git work tree, which holds the base revision.
    pub repo: PathBuf,
    /// The package under test.
    pub package: String,
    /// The container image the checks run in.
    pub image: String,
    /// The state directory.
    pub state: PathBuf,
    /// The target's name.
    pub target: String,
    /// The base revision, which must have a network in the store.
    pub base: String,
    /// What changed.
    pub change: Change,
    /// The new-checks step (O95 to O97). `Some` when the model flags are given and `--no-new-checks` is not.
    pub new_checks: Option<NewChecks>,
}

/// The new-checks step of `revise`: the model flags `build` takes, the most obligations asked, and the run to resume.
#[derive(Debug, PartialEq, Eq)]
pub struct NewChecks {
    /// The provider the calls go to.
    pub provider: ModelProvider,
    /// The model the calls go to.
    pub model: String,
    /// The budget, in micro-dollars, on the spend in the target's transfer log. Always above zero.
    pub max_cost: Cost,
    /// Live or replay.
    pub mode: ModelMode,
    /// The credential of a live step. `Some` exactly when `mode` is live.
    pub credentials: Option<Credentials>,
    /// The `ant` profile, given with `Credentials::Ant` only.
    pub ant_profile: Option<String>,
    /// The most obligations asked for. Above zero.
    pub max_new_obligations: usize,
    /// The run to resume, when given.
    pub resume: Option<RecordId>,
}

/// The most obligations the step asks for when `--max-new-obligations` is not given (O95).
pub const DEFAULT_MAX_NEW_OBLIGATIONS: usize = 40;

/// The arguments of `check`.
#[derive(Debug, PartialEq, Eq)]
pub struct Check {
    /// The top level of the target's Git work tree.
    pub repo: PathBuf,
    /// The package under test.
    pub package: String,
    /// The container image the checks run in.
    pub image: String,
    /// The state directory.
    pub state: PathBuf,
    /// The target's name.
    pub target: String,
    /// The revision whose network is checked again.
    pub revision: String,
}

const USAGE_VERSION: &str = "usage: hypertrial version";
const USAGE_VERIFY: &str = "usage: hypertrial verify --state <dir> --target <name>";
const USAGE_BUILD: &str = "usage: hypertrial build --repo <dir> --revision <sha> --package <name> --state <dir> --target <name> --image <id> --model <id> --max-dollars <usd> [--provider anthropic|openai] [--model-mode live|prepare|replay] [--credentials keychain|ant] [--ant-profile <name>] [--resume <run>] [--no-search | --max-stub-runs <n>]";
const USAGE_REVISE: &str = "usage: hypertrial revise --repo <dir> --package <name> --image <id> --state <dir> --target <name> --base <sha> (--change-dir <dir> | --change-commit <sha>) [--model <id> --max-dollars <usd> [--provider anthropic|openai] [--model-mode live|prepare|replay] [--credentials keychain|ant] [--ant-profile <name>] [--max-new-obligations <n>] [--resume <run>] | --no-new-checks]";
const USAGE_CHECK: &str = "usage: hypertrial check --repo <dir> --package <name> --image <id> --state <dir> --target <name> --revision <sha>";
const USAGE_REPORT: &str =
    "usage: hypertrial report --state <dir> --target <name> --revision <rev>";

/// Parses the arguments after the program name. The error is the usage message to print.
pub fn parse(args: &[OsString]) -> Result<Command, String> {
    let text: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
    if text == [OsStr::new("--version"), OsStr::new("--json")] {
        return Ok(Command::Version);
    }
    let Some((command, rest)) = text.split_first() else {
        return Err(commands_help());
    };
    match command.to_str() {
        Some("version") if rest.is_empty() => Ok(Command::Version),
        Some("version") => Err(USAGE_VERSION.to_owned()),
        Some("verify") => {
            let flags = Flags::take(rest, &["--state", "--target"], &[], USAGE_VERIFY)?;
            Ok(Command::Verify(Verify {
                state: flags.path("--state")?,
                target: flags.text("--target")?,
            }))
        }
        Some("build") => parse_build(rest),
        Some("revise") => parse_revise(rest),
        Some("check") => {
            let flags = Flags::take(
                rest,
                &[
                    "--repo",
                    "--package",
                    "--image",
                    "--state",
                    "--target",
                    "--revision",
                ],
                &[],
                USAGE_CHECK,
            )?;
            Ok(Command::Check(Check {
                repo: flags.path("--repo")?,
                package: flags.text("--package")?,
                image: flags.text("--image")?,
                state: flags.absolute("--state")?,
                target: flags.text("--target")?,
                revision: flags.text("--revision")?,
            }))
        }
        Some("report") => {
            let flags = Flags::take(
                rest,
                &["--state", "--target", "--revision"],
                &[],
                USAGE_REPORT,
            )?;
            Ok(Command::Report(Report {
                state: flags.path("--state")?,
                target: flags.text("--target")?,
                revision: flags.text("--revision")?,
            }))
        }
        _ => Err(commands_help()),
    }
}

fn commands_help() -> String {
    "usage: hypertrial <version | build | revise | check | verify | report> ...; see README.md"
        .to_owned()
}

fn parse_build(rest: &[&OsStr]) -> Result<Command, String> {
    let flags = Flags::take(
        rest,
        &[
            "--repo",
            "--revision",
            "--package",
            "--state",
            "--target",
            "--image",
            "--model",
            "--max-dollars",
            "--provider",
            "--model-mode",
            "--credentials",
            "--ant-profile",
            "--resume",
            "--max-stub-runs",
        ],
        &["--no-search"],
        USAGE_BUILD,
    )?;
    let no_search = flags.switch("--no-search");
    let max_stub_runs = match flags.optional("--max-stub-runs") {
        None => DEFAULT_MAX_STUB_RUNS,
        Some(_) if no_search => {
            return Err(format!(
                "--max-stub-runs is not used with --no-search; {USAGE_BUILD}"
            ));
        }
        Some(text) => match text.parse::<u64>() {
            Ok(count) if count > 0 => count,
            _ => {
                return Err(format!(
                    "--max-stub-runs is a whole number above zero, not {text:?}; {USAGE_BUILD}"
                ));
            }
        },
    };
    let models = model_flags(&flags)?;
    let resume = flags
        .optional("--resume")
        .map(|run| RecordId::new(&run).map_err(|error| format!("--resume {run:?}: {error}")))
        .transpose()?;
    Ok(Command::Build(Build {
        repo: flags.path("--repo")?,
        revision: flags.text("--revision")?,
        package: flags.text("--package")?,
        state: flags.absolute("--state")?,
        target: flags.text("--target")?,
        image: flags.text("--image")?,
        provider: models.provider,
        model: models.model,
        max_cost: models.max_cost,
        mode: models.mode,
        credentials: models.credentials,
        ant_profile: models.ant_profile,
        resume,
        no_search,
        max_stub_runs,
    }))
}

/// The model flags that `build` and the new-checks step of `revise` take, checked as one set (O96).
struct ModelFlags {
    provider: ModelProvider,
    model: String,
    max_cost: Cost,
    mode: ModelMode,
    credentials: Option<Credentials>,
    ant_profile: Option<String>,
}

/// Reads the model flags. The mode, the credential and the `ant` profile are checked against each other first; `--model`
/// and `--max-dollars` are required.
fn model_flags(flags: &Flags) -> Result<ModelFlags, String> {
    let usage = flags.usage;
    let mode = match flags.optional("--model-mode").as_deref() {
        None | Some("replay") => ModelMode::Replay,
        Some("live") => ModelMode::Live,
        Some("prepare") => ModelMode::Prepare,
        Some(other) => {
            return Err(format!(
                "--model-mode is live, prepare or replay, not {other:?}; {usage}"
            ));
        }
    };
    let provider = match flags.optional("--provider").as_deref() {
        None => ModelProvider::Anthropic,
        Some(name) => ModelProvider::parse(name)
            .ok_or_else(|| format!("--provider is anthropic or openai, not {name:?}; {usage}"))?,
    };
    let credentials = match flags.optional("--credentials").as_deref() {
        None => None,
        Some("keychain") => Some(Credentials::Keychain),
        Some("ant") => Some(Credentials::Ant),
        Some(other) => {
            // OpenAI takes the keychain only, so its message names only that.
            let choices = match provider {
                ModelProvider::Anthropic => "keychain or ant",
                ModelProvider::OpenAi => "keychain",
            };
            return Err(format!(
                "--credentials is {choices}, not {other:?}; {usage}"
            ));
        }
    };
    match (mode, credentials) {
        (ModelMode::Live, None) => {
            // OpenAI takes the keychain only, so the message names only that (O101).
            let choices = match provider {
                ModelProvider::Anthropic => "keychain or ant",
                ModelProvider::OpenAi => "keychain",
            };
            return Err(format!(
                "--model-mode live needs --credentials {choices}; {usage}"
            ));
        }
        (ModelMode::Replay | ModelMode::Prepare, Some(_)) => {
            return Err(format!(
                "--credentials is used only with --model-mode live; {usage}"
            ));
        }
        _ => {}
    }
    let ant_profile = match flags.optional("--ant-profile") {
        None => None,
        Some(name) if name.is_empty() => {
            return Err(format!("--ant-profile needs a value; {usage}"));
        }
        Some(_) if credentials != Some(Credentials::Ant) => {
            return Err(format!(
                "--ant-profile is used only with --credentials ant; {usage}"
            ));
        }
        Some(name) => Some(name),
    };
    // The OpenAI key is read from its own Keychain item only (O101), so the `ant` sign-in is not a credential for it.
    if provider == ModelProvider::OpenAi && credentials == Some(Credentials::Ant) {
        return Err(format!(
            "--provider openai takes --credentials keychain only; {usage}"
        ));
    }
    Ok(ModelFlags {
        provider,
        model: flags.text("--model")?,
        max_cost: flags.dollars("--max-dollars")?,
        mode,
        credentials,
        ant_profile,
    })
}

fn parse_revise(rest: &[&OsStr]) -> Result<Command, String> {
    if rest.iter().any(|arg| arg.to_str() == Some("--grow")) {
        return Err(
            "--grow is not built: claims for added symbols need the orphan matching that is not built yet".to_owned(),
        );
    }
    let flags = Flags::take(
        rest,
        &[
            "--repo",
            "--package",
            "--image",
            "--state",
            "--target",
            "--base",
            "--change-dir",
            "--change-commit",
            "--model",
            "--max-dollars",
            "--provider",
            "--model-mode",
            "--credentials",
            "--ant-profile",
            "--max-new-obligations",
            "--resume",
        ],
        &["--no-new-checks"],
        USAGE_REVISE,
    )?;
    let change = match (
        flags.optional("--change-dir"),
        flags.optional("--change-commit"),
    ) {
        (Some(dir), None) => Change::Directory(PathBuf::from(dir)),
        (None, Some(commit)) => Change::Commit(commit),
        _ => {
            return Err(format!(
                "revise needs exactly one of --change-dir and --change-commit; {USAGE_REVISE}"
            ));
        }
    };
    let no_new_checks = flags.switch("--no-new-checks");
    let model_given = MODEL_FLAGS
        .iter()
        .any(|name| flags.optional(name).is_some());
    let step_given =
        flags.optional("--max-new-obligations").is_some() || flags.optional("--resume").is_some();
    if step_given && !model_given {
        return Err(format!(
            "--max-new-obligations and --resume need the model flags --model and --max-dollars; {USAGE_REVISE}"
        ));
    }
    if step_given && no_new_checks {
        return Err(format!(
            "--no-new-checks is not used with --max-new-obligations or --resume; {USAGE_REVISE}"
        ));
    }
    let models = if model_given {
        Some(model_flags(&flags)?)
    } else {
        None
    };
    // The model name is checked whether or not the step runs, as `build` checks it (O96).
    if let Some(models) = &models {
        Text::new(&models.model).map_err(|error| format!("--model: {error}; {USAGE_REVISE}"))?;
    }
    // A replay step has no call to make, so a revise that names the model flags, with or without `--resume`, must say how its
    // calls are made before anything is written. A resume that forgot the live mode would commit the stop of a replay.
    if let Some(models) = &models
        && !no_new_checks
        && models.mode == ModelMode::Replay
    {
        let choices = match models.provider {
            ModelProvider::Anthropic => "keychain or ant",
            ModelProvider::OpenAi => "keychain",
        };
        return Err(format!(
            "revise with --model and --max-dollars runs its new checks live: add --model-mode live and --credentials {choices}, or add --no-new-checks; {USAGE_REVISE}"
        ));
    }
    let new_checks = match models {
        Some(models) if !no_new_checks => {
            let max_new_obligations = match flags.optional("--max-new-obligations") {
                None => DEFAULT_MAX_NEW_OBLIGATIONS,
                Some(text) => match text.parse::<usize>() {
                    Ok(count) if count > 0 && text.bytes().all(|byte| byte.is_ascii_digit()) => {
                        count
                    }
                    _ => {
                        return Err(format!(
                            "--max-new-obligations is a whole number above zero, not {text:?}; {USAGE_REVISE}"
                        ));
                    }
                },
            };
            let resume = flags
                .optional("--resume")
                .map(|run| {
                    RecordId::new(&run).map_err(|error| format!("--resume {run:?}: {error}"))
                })
                .transpose()?;
            Some(NewChecks {
                provider: models.provider,
                model: models.model,
                max_cost: models.max_cost,
                mode: models.mode,
                credentials: models.credentials,
                ant_profile: models.ant_profile,
                max_new_obligations,
                resume,
            })
        }
        _ => None,
    };
    Ok(Command::Revise(Revise {
        repo: flags.path("--repo")?,
        package: flags.text("--package")?,
        image: flags.text("--image")?,
        state: flags.absolute("--state")?,
        target: flags.text("--target")?,
        base: flags.text("--base")?,
        change,
        new_checks,
    }))
}

/// The flags of the model, which `build` and the new-checks step of `revise` take.
const MODEL_FLAGS: [&str; 6] = [
    "--model",
    "--max-dollars",
    "--provider",
    "--model-mode",
    "--credentials",
    "--ant-profile",
];

/// The flags of one command, each with its value. Every flag is named in the command's own list.
struct Flags {
    values: BTreeMap<String, String>,
    switches: BTreeSet<String>,
    usage: &'static str,
}

impl Flags {
    /// Reads `rest` against the flags the command takes. A flag not in either list, a flag given twice, a flag with no
    /// value and a positional argument are all errors.
    fn take(
        rest: &[&OsStr],
        valued: &[&str],
        switches: &[&str],
        usage: &'static str,
    ) -> Result<Self, String> {
        let mut flags = Self {
            values: BTreeMap::new(),
            switches: BTreeSet::new(),
            usage,
        };
        let mut words = rest.iter();
        while let Some(word) = words.next() {
            let Some(name) = word.to_str() else {
                return Err(format!("an argument is not valid text; {usage}"));
            };
            if switches.contains(&name) {
                if !flags.switches.insert(name.to_owned()) {
                    return Err(format!("{name} is given twice; {usage}"));
                }
            } else if valued.contains(&name) {
                let value = words
                    .next()
                    .ok_or_else(|| format!("{name} needs a value; {usage}"))?;
                let Some(value) = value.to_str() else {
                    return Err(format!("the value of {name} is not valid text; {usage}"));
                };
                if flags
                    .values
                    .insert(name.to_owned(), value.to_owned())
                    .is_some()
                {
                    return Err(format!("{name} is given twice; {usage}"));
                }
            } else {
                return Err(format!("unexpected argument {name:?}; {usage}"));
            }
        }
        Ok(flags)
    }

    fn optional(&self, name: &str) -> Option<String> {
        self.values.get(name).cloned()
    }

    fn text(&self, name: &str) -> Result<String, String> {
        match self.values.get(name) {
            Some(value) if !value.is_empty() => Ok(value.clone()),
            _ => Err(format!("{name} is required; {}", self.usage)),
        }
    }

    fn path(&self, name: &str) -> Result<PathBuf, String> {
        self.text(name).map(PathBuf::from)
    }

    /// The `--state` of a command that reaches the runner, made absolute once, here. The runner receives only the derived
    /// scratch and work paths. `std::path::absolute` joins a relative path onto the working directory and resolves no link,
    /// so an absolute path names the same files as before.
    fn absolute(&self, name: &str) -> Result<PathBuf, String> {
        let text = self.text(name)?;
        std::path::absolute(&text)
            .map_err(|error| format!("{name} {text}: {error}; {}", self.usage))
    }

    fn switch(&self, name: &str) -> bool {
        self.switches.contains(name)
    }

    /// A budget in US dollars, as `5`, `0.5` or `0.012345` (at most six fractional digits). It must be above zero.
    fn dollars(&self, name: &str) -> Result<Cost, String> {
        let text = self.text(name)?;
        let micro = parse_dollars(&text).ok_or_else(|| {
            format!(
                "{name} is a dollar amount such as 5 or 0.25, with at most six decimals; {}",
                self.usage
            )
        })?;
        if micro == 0 {
            return Err(format!("{name} must be above zero; {}", self.usage));
        }
        Ok(Cost::from_micro_dollars(micro))
    }
}

/// Reads a dollar amount into micro-dollars. `None` for anything that is not digits, optionally with a point and one to
/// six digits after it, or that does not fit.
pub fn parse_dollars(text: &str) -> Option<u64> {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) if digits(fraction) && fraction.len() <= 6 => (whole, fraction),
        Some(_) => return None,
        None => (text, "0"),
    };
    if !digits(whole) {
        return None;
    }
    let whole: u64 = whole.parse().ok()?;
    let fraction: u64 = format!("{fraction:0<6}").parse().ok()?;
    whole.checked_mul(1_000_000)?.checked_add(fraction)
}

#[cfg(test)]
mod tests {
    use super::{
        Build, Change, Check, Command, Credentials, DEFAULT_MAX_NEW_OBLIGATIONS,
        DEFAULT_MAX_STUB_RUNS, ModelMode, NewChecks, Report, Revise, USAGE_BUILD, Verify, parse,
        parse_dollars,
    };
    use hypertrial_contracts::{Cost, RecordId};
    use hypertrial_orchestration::ports::ModelProvider;
    use std::ffi::OsString;
    use std::path::PathBuf;

    fn args(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    fn build_words() -> Vec<&'static str> {
        vec![
            "build",
            "--repo",
            "/r",
            "--revision",
            "abc",
            "--package",
            "waiting_queue",
            "--state",
            "/s",
            "--target",
            "waiting-queue",
            "--image",
            "img@sha256:1",
            "--model",
            "claude-haiku-5-5",
            "--max-dollars",
            "1.5",
        ]
    }

    #[test]
    fn dollars_are_micro_dollars_and_zero_is_refused_by_the_command() {
        assert_eq!(parse_dollars("5"), Some(5_000_000));
        assert_eq!(parse_dollars("0.25"), Some(250_000));
        assert_eq!(parse_dollars("0.012345"), Some(12_345));
        assert_eq!(parse_dollars(""), None);
        assert_eq!(parse_dollars("."), None);
        assert_eq!(parse_dollars("1."), None);
        assert_eq!(parse_dollars(".5"), None);
        assert_eq!(parse_dollars("0.0000001"), None);
        assert_eq!(parse_dollars("-1"), None);
        assert_eq!(parse_dollars("1e3"), None);
        assert_eq!(parse_dollars("99999999999999999999"), None);
        assert_eq!(parse_dollars("0"), Some(0));
    }

    #[test]
    fn version_is_the_only_flag_form_that_prints_the_version() {
        assert_eq!(parse(&args(&["--version", "--json"])), Ok(Command::Version));
        assert!(parse(&args(&["--version"])).is_err());
    }

    #[test]
    fn verify_takes_its_state_and_target() {
        assert_eq!(
            parse(&args(&["verify", "--target", "t", "--state", "/s"])),
            Ok(Command::Verify(Verify {
                state: PathBuf::from("/s"),
                target: "t".to_owned(),
            }))
        );
        assert!(parse(&args(&["verify", "--state", "/s"])).is_err());
        assert!(
            parse(&args(&[
                "verify", "--state", "/s", "--target", "t", "extra"
            ]))
            .is_err()
        );
        assert!(
            parse(&args(&[
                "verify", "--state", "/s", "--state", "/s", "--target", "t"
            ]))
            .is_err()
        );
        assert!(parse(&args(&["verify", "--state", "/s", "--target"])).is_err());
    }

    #[test]
    fn build_defaults_to_replay_and_records_no_search() {
        let mut words = build_words();
        let Ok(Command::Build(build)) = parse(&args(&words)) else {
            panic!("a build");
        };
        assert_eq!(build.mode, ModelMode::Replay);
        assert_eq!(build.max_cost, Cost::from_micro_dollars(1_500_000));
        assert!(!build.no_search);
        assert!(build.resume.is_none());
        words.extend([
            "--model-mode",
            "live",
            "--credentials",
            "keychain",
            "--no-search",
            "--resume",
            "run-0001",
        ]);
        let Ok(Command::Build(build)) = parse(&args(&words)) else {
            panic!("a build");
        };
        assert_eq!(build.mode, ModelMode::Live);
        assert!(build.no_search);
        assert_eq!(build.resume, Some(RecordId::new("run-0001").expect("run")));
    }

    /// The build's arguments with `extra` added after the required flags.
    /// The end of every build usage message: the usage line.
    const USAGE_TAIL: &str = "--max-stub-runs <n>]";

    fn build_with(extra: &[&str]) -> Vec<OsString> {
        let mut words = build_words();
        words.extend_from_slice(extra);
        args(&words)
    }

    #[test]
    fn a_live_build_names_its_credential_and_the_others_refuse_the_flags() {
        let Ok(Command::Build(live)) = parse(&build_with(&[
            "--model-mode",
            "live",
            "--credentials",
            "keychain",
        ])) else {
            panic!("a live keychain build");
        };
        assert_eq!(live.mode, ModelMode::Live);
        assert_eq!(live.credentials, Some(Credentials::Keychain));
        assert_eq!(live.ant_profile, None);

        let Ok(Command::Build(ant)) = parse(&build_with(&[
            "--model-mode",
            "live",
            "--credentials",
            "ant",
            "--ant-profile",
            "console",
        ])) else {
            panic!("a live ant build");
        };
        assert_eq!(ant.credentials, Some(Credentials::Ant));
        assert_eq!(ant.ant_profile.as_deref(), Some("console"));

        let Ok(Command::Build(ant_default)) = parse(&build_with(&[
            "--model-mode",
            "live",
            "--credentials",
            "ant",
        ])) else {
            panic!("a live ant build with the default profile");
        };
        assert_eq!(ant_default.ant_profile, None);

        let Ok(Command::Build(replay)) = parse(&build_with(&[])) else {
            panic!("a replay build");
        };
        assert_eq!(replay.credentials, None);
        assert_eq!(replay.ant_profile, None);

        let usage: &[(&[&str], &str)] = &[
            // Live needs a credential, whichever the profile is.
            (
                &["--model-mode", "live"],
                "--model-mode live needs --credentials",
            ),
            (
                &["--model-mode", "live", "--ant-profile", "console"],
                "--model-mode live needs --credentials",
            ),
            // A credential is for live mode only, by default or in replay.
            (
                &["--credentials", "ant"],
                "--credentials is used only with --model-mode live",
            ),
            (
                &["--credentials", "keychain"],
                "--credentials is used only with --model-mode live",
            ),
            (
                &["--model-mode", "replay", "--credentials", "ant"],
                "--credentials is used only with --model-mode live",
            ),
            // A profile is for ant only.
            (
                &[
                    "--model-mode",
                    "live",
                    "--credentials",
                    "keychain",
                    "--ant-profile",
                    "console",
                ],
                "--ant-profile is used only with --credentials ant",
            ),
            (
                &["--ant-profile", "console"],
                "--ant-profile is used only with --credentials ant",
            ),
            // A value that is not a choice, or is empty, and an empty profile.
            (
                &["--model-mode", "live", "--credentials", "password"],
                "--credentials is keychain or ant, not \"password\"",
            ),
            (
                &["--model-mode", "live", "--credentials", ""],
                "--credentials is keychain or ant, not \"\"",
            ),
            (
                &[
                    "--model-mode",
                    "live",
                    "--credentials",
                    "ant",
                    "--ant-profile",
                    "",
                ],
                "--ant-profile needs a value",
            ),
        ];
        for (extra, expected) in usage {
            match parse(&build_with(extra)) {
                Ok(command) => panic!("{extra:?} is a usage error, not {command:?}"),
                Err(message) => assert!(
                    message.contains(expected) && message.ends_with(USAGE_TAIL),
                    "{extra:?}: {message}"
                ),
            }
        }
    }

    #[test]
    fn build_takes_a_stub_run_cap_and_refuses_it_with_no_search_or_a_bad_count() {
        let mut words = build_words();
        let Ok(Command::Build(build)) = parse(&args(&words)) else {
            panic!("a build");
        };
        assert_eq!(build.max_stub_runs, DEFAULT_MAX_STUB_RUNS);
        words.extend(["--max-stub-runs", "7"]);
        let Ok(Command::Build(build)) = parse(&args(&words)) else {
            panic!("a build with a cap");
        };
        assert_eq!(build.max_stub_runs, 7);
        assert!(!build.no_search);

        for bad in ["0", "-3", "many", "1.5"] {
            let mut words = build_words();
            words.extend(["--max-stub-runs", bad]);
            let refused = parse(&args(&words));
            assert!(
                refused.is_err_and(|message| message.contains("--max-stub-runs")),
                "{bad}"
            );
        }

        let mut words = build_words();
        words.extend(["--no-search", "--max-stub-runs", "7"]);
        let refused = parse(&args(&words));
        assert!(
            refused.is_err_and(|message| message.contains("not used with --no-search")),
            "the two search settings are one choice"
        );
    }

    #[test]
    fn build_refuses_each_missing_or_bad_flag() {
        let required = [
            "--repo",
            "--revision",
            "--package",
            "--state",
            "--target",
            "--image",
            "--model",
            "--max-dollars",
        ];
        for flag in required {
            let mut words = build_words();
            let at = words.iter().position(|word| *word == flag).expect("flag");
            words.drain(at..at + 2);
            assert!(parse(&args(&words)).is_err(), "without {flag}");
        }
        let mut zero = build_words();
        let last = zero.len() - 1;
        zero[last] = "0";
        assert!(parse(&args(&zero)).is_err(), "a zero budget");
        let mut mode = build_words();
        mode.extend(["--model-mode", "sometimes"]);
        assert!(parse(&args(&mode)).is_err(), "a bad mode");
        let mut run = build_words();
        run.extend(["--resume", "../run"]);
        assert!(parse(&args(&run)).is_err(), "a bad run id");
        let mut extra = build_words();
        extra.extend(["--grow"]);
        assert!(parse(&args(&extra)).is_err(), "an unknown flag");
    }

    #[test]
    fn version_is_a_bare_command_and_takes_no_arguments() {
        assert_eq!(parse(&args(&["version"])), Ok(Command::Version));
        assert_eq!(parse(&args(&["--version", "--json"])), Ok(Command::Version));
        assert_eq!(
            parse(&args(&["version", "--json"])),
            Err(super::USAGE_VERSION.to_owned())
        );
    }

    fn revise_words(extra: &[&str]) -> Vec<OsString> {
        let mut words = vec![
            "revise",
            "--repo",
            "/r",
            "--package",
            "p",
            "--image",
            "i",
            "--state",
            "/s",
            "--target",
            "t",
            "--base",
            "abc",
            "--change-dir",
            "/d",
        ];
        words.extend_from_slice(extra);
        args(&words)
    }

    fn revise_step(extra: &[&str]) -> NewChecks {
        match parse(&revise_words(extra)) {
            Ok(Command::Revise(Revise {
                new_checks: Some(step),
                ..
            })) => step,
            other => panic!("expected a revise with the step: {other:?}"),
        }
    }

    #[test]
    fn a_count_with_a_sign_and_a_model_name_that_is_not_text_are_refused() {
        let live = ["--model-mode", "live", "--credentials", "keychain"];
        let mut signed = vec![
            "--model",
            "m",
            "--max-dollars",
            "1",
            "--max-new-obligations",
            "+3",
        ];
        signed.extend(live);
        assert!(
            parse(&revise_words(&signed)).is_err(),
            "a count with a sign is refused"
        );
        // The model name is checked whether or not the step runs, as `build` checks it.
        let mut bad = vec!["--model", "m.", "--max-dollars", "1", "--no-new-checks"];
        bad.extend(live);
        let refused = parse(&revise_words(&bad)).expect_err("a model name that is not text");
        assert!(refused.starts_with("--model: "), "{refused}");
    }

    #[test]
    fn revise_takes_the_model_flags_and_runs_the_step_with_the_default_cap() {
        assert!(matches!(
            parse(&revise_words(&[])),
            Ok(Command::Revise(Revise {
                new_checks: None,
                ..
            }))
        ));
        // A replay step is refused, fresh or resumed: a revise with the model flags needs the live mode.
        let resumed = revise_step(&[
            "--model",
            "m",
            "--max-dollars",
            "2",
            "--model-mode",
            "live",
            "--credentials",
            "keychain",
            "--resume",
            "run-0001",
        ]);
        assert_eq!(resumed.model, "m");
        assert_eq!(resumed.max_cost, Cost::from_micro_dollars(2_000_000));
        assert_eq!(resumed.mode, ModelMode::Live);
        assert_eq!(resumed.max_new_obligations, 40, "the default cap (O95)");
        assert_eq!(DEFAULT_MAX_NEW_OBLIGATIONS, 40);
        assert_eq!(
            resumed.resume,
            Some(RecordId::new("run-0001").expect("an id"))
        );
        for fresh in [
            vec![
                "--model",
                "m",
                "--max-dollars",
                "2",
                "--model-mode",
                "replay",
            ],
            vec!["--model", "m", "--max-dollars", "2"],
            vec![
                "--model",
                "m",
                "--max-dollars",
                "2",
                "--model-mode",
                "replay",
                "--resume",
                "run-0001",
            ],
            vec!["--model", "m", "--max-dollars", "2", "--resume", "run-0001"],
        ] {
            let words = revise_words(&fresh);
            let refused = parse(&words).expect_err("a replay step is refused, fresh or resumed");
            assert!(refused.contains("--model-mode live"), "{refused}");
            assert!(refused.contains("--no-new-checks"), "{refused}");
        }
        let live = revise_step(&[
            "--model",
            "m",
            "--max-dollars",
            "1",
            "--model-mode",
            "live",
            "--credentials",
            "ant",
            "--ant-profile",
            "p",
            "--max-new-obligations",
            "7",
            "--resume",
            "run-0003",
        ]);
        assert_eq!(live.mode, ModelMode::Live);
        assert_eq!(live.credentials, Some(Credentials::Ant));
        assert_eq!(live.ant_profile.as_deref(), Some("p"));
        assert_eq!(live.max_new_obligations, 7);
        assert_eq!(live.resume.as_ref().map(RecordId::as_str), Some("run-0003"));
    }

    #[test]
    fn no_new_checks_turns_the_step_off_and_refuses_the_step_flags() {
        assert!(matches!(
            parse(&revise_words(&[
                "--model",
                "m",
                "--max-dollars",
                "1",
                "--no-new-checks"
            ])),
            Ok(Command::Revise(Revise {
                new_checks: None,
                ..
            }))
        ));
        for extra in [
            vec!["--no-new-checks", "--max-new-obligations", "3"],
            vec!["--no-new-checks", "--resume", "run-0001"],
        ] {
            let extra: Vec<&str> = extra;
            let mut words = extra.clone();
            words.extend(["--model", "m", "--max-dollars", "1"]);
            assert!(
                parse(&revise_words(&words)).is_err(),
                "{extra:?} with --no-new-checks"
            );
        }
    }

    #[test]
    fn the_step_flags_need_the_model_flags_and_a_positive_count() {
        for extra in [
            vec!["--max-new-obligations", "3"],
            vec!["--resume", "run-0001"],
        ] {
            assert!(parse(&revise_words(&extra)).is_err(), "{extra:?} alone");
        }
        for count in ["0", "x", "-1", "2.5"] {
            let words = [
                "--model",
                "m",
                "--max-dollars",
                "1",
                "--max-new-obligations",
                count,
            ];
            assert!(parse(&revise_words(&words)).is_err(), "count {count:?}");
        }
        assert!(
            parse(&revise_words(&[
                "--model",
                "m",
                "--max-dollars",
                "1",
                "--credentials",
                "keychain"
            ]))
            .is_err()
        );
        assert!(
            parse(&revise_words(&[
                "--model",
                "m",
                "--max-dollars",
                "1",
                "--model-mode",
                "live"
            ]))
            .is_err()
        );
    }

    #[test]
    fn revise_needs_exactly_one_change_and_refuses_grow() {
        let base = [
            "revise",
            "--repo",
            "/r",
            "--package",
            "p",
            "--image",
            "i",
            "--state",
            "/s",
            "--target",
            "t",
            "--base",
            "abc",
        ];
        let mut dir = base.to_vec();
        dir.extend(["--change-dir", "/d"]);
        assert_eq!(
            parse(&args(&dir)),
            Ok(Command::Revise(Revise {
                repo: PathBuf::from("/r"),
                package: "p".to_owned(),
                image: "i".to_owned(),
                state: PathBuf::from("/s"),
                target: "t".to_owned(),
                base: "abc".to_owned(),
                change: Change::Directory(PathBuf::from("/d")),
                new_checks: None,
            }))
        );
        let mut commit = base.to_vec();
        commit.extend(["--change-commit", "def"]);
        assert!(matches!(
            parse(&args(&commit)),
            Ok(Command::Revise(Revise { change: Change::Commit(ref sha), .. })) if sha == "def"
        ));
        let mut both = dir.clone();
        both.extend(["--change-commit", "def"]);
        assert!(parse(&args(&both)).is_err());
        assert!(parse(&args(&base)).is_err());
        let mut grow = dir.clone();
        grow.push("--grow");
        let message = parse(&args(&grow)).expect_err("grow is refused");
        assert!(message.starts_with("--grow is not built"), "{message}");
    }

    #[test]
    fn check_takes_a_revision_and_the_checkout() {
        assert_eq!(
            parse(&args(&[
                "check",
                "--repo",
                "/r",
                "--package",
                "p",
                "--image",
                "i",
                "--state",
                "/s",
                "--target",
                "t",
                "--revision",
                "abc",
            ])),
            Ok(Command::Check(Check {
                repo: PathBuf::from("/r"),
                package: "p".to_owned(),
                image: "i".to_owned(),
                state: PathBuf::from("/s"),
                target: "t".to_owned(),
                revision: "abc".to_owned(),
            }))
        );
        assert!(
            parse(&args(&[
                "check",
                "--state",
                "/s",
                "--target",
                "t",
                "--revision",
                "abc"
            ]))
            .is_err()
        );
    }

    /// The state directory that a command which reaches the runner parses to.
    fn parsed_state(command: Result<Command, String>) -> PathBuf {
        match command.expect("the arguments parse") {
            Command::Build(build) => build.state,
            Command::Revise(revise) => revise.state,
            Command::Check(check) => check.state,
            other => panic!("not a command that reaches the runner: {other:?}"),
        }
    }

    #[test]
    fn a_relative_state_is_made_absolute_by_each_command_that_reaches_the_runner() {
        let state = std::env::current_dir()
            .expect("the working directory")
            .join("relative-state");
        assert!(state.is_absolute());
        let build = [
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
        ];
        let revise = [
            "revise",
            "--repo",
            "/r",
            "--package",
            "p",
            "--image",
            "i",
            "--state",
            "relative-state",
            "--target",
            "t",
            "--base",
            "abc",
            "--change-commit",
            "def",
        ];
        let check = [
            "check",
            "--repo",
            "/r",
            "--package",
            "p",
            "--image",
            "i",
            "--state",
            "relative-state",
            "--target",
            "t",
            "--revision",
            "abc",
        ];
        assert_eq!(parsed_state(parse(&args(&build))), state);
        assert_eq!(parsed_state(parse(&args(&revise))), state);
        assert_eq!(parsed_state(parse(&args(&check))), state);
        // A verify reaches no runner, so its state is kept as given.
        assert_eq!(
            parse(&args(&[
                "verify",
                "--state",
                "relative-state",
                "--target",
                "t"
            ])),
            Ok(Command::Verify(Verify {
                state: PathBuf::from("relative-state"),
                target: "t".to_owned(),
            }))
        );
    }

    #[test]
    fn std_path_absolute_keeps_dot_dot_and_a_single_trailing_slash() {
        // The state path is made absolute with this function, so what it does is pinned here. A `..` is kept, so the
        // path resolves as the kernel resolves it, through any link. A single trailing slash is kept. A `.` component and
        // a repeated separator are dropped, and a doubled trailing slash collapses to one.
        assert_eq!(
            std::path::absolute("/x/a/../b").expect("absolute"),
            PathBuf::from("/x/a/../b")
        );
        assert_eq!(
            std::path::absolute("/x/./b//c/").expect("absolute"),
            PathBuf::from("/x/b/c/")
        );
        assert_eq!(
            std::path::absolute("/x/b//").expect("absolute"),
            PathBuf::from("/x/b/")
        );
        let cwd = std::env::current_dir().expect("the working directory");
        assert_eq!(
            std::path::absolute("a/../b").expect("absolute"),
            cwd.join("a/../b")
        );
    }

    #[test]
    fn report_takes_its_state_target_and_revision_and_refuses_each_missing_or_repeated_flag() {
        let words = [
            "report",
            "--state",
            "/s",
            "--target",
            "t",
            "--revision",
            "abc",
        ];
        assert_eq!(
            parse(&args(&words)),
            Ok(Command::Report(Report {
                state: PathBuf::from("/s"),
                target: "t".to_owned(),
                revision: "abc".to_owned(),
            }))
        );
        for flag in ["--state", "--target", "--revision"] {
            let mut without = words.to_vec();
            let at = without.iter().position(|word| *word == flag).expect("flag");
            without.drain(at..at + 2);
            assert!(parse(&args(&without)).is_err(), "without {flag}");
        }
        let mut repeated = words.to_vec();
        repeated.extend(["--revision", "def"]);
        assert!(parse(&args(&repeated)).is_err(), "a flag given twice");
        let mut unknown = words.to_vec();
        unknown.push("--grow");
        assert!(parse(&args(&unknown)).is_err(), "an unknown flag");
        let mut positional = words.to_vec();
        positional.push("extra");
        assert!(parse(&args(&positional)).is_err(), "a positional argument");
        assert!(
            parse(&args(&[
                "report",
                "--state",
                "/s",
                "--target",
                "t",
                "--revision"
            ]))
            .is_err(),
            "a flag with no value"
        );
    }

    #[test]
    fn an_unknown_command_is_refused() {
        assert!(parse(&args(&["bogus"])).is_err());
        assert!(parse(&args(&[])).is_err());
    }

    #[test]
    fn the_provider_is_anthropic_by_default_and_openai_takes_only_the_keychain() {
        let Ok(Command::Build(build)) = parse(&build_with(&[])) else {
            panic!("a build");
        };
        assert_eq!(build.provider, ModelProvider::Anthropic);
        let openai = build_with(&[
            "--provider",
            "openai",
            "--model-mode",
            "live",
            "--credentials",
            "keychain",
        ]);
        let openai: Vec<OsString> = openai
            .into_iter()
            .map(|word| {
                if word == "claude-haiku-5-5" {
                    OsString::from("gpt-5")
                } else {
                    word
                }
            })
            .collect();
        let Ok(Command::Build(build)) = parse(&openai) else {
            panic!("an OpenAI build");
        };
        assert_eq!(build.provider, ModelProvider::OpenAi);
        for extra in [
            &[
                "--provider",
                "openai",
                "--model-mode",
                "live",
                "--credentials",
                "ant",
            ][..],
            &[
                "--provider",
                "openai",
                "--model-mode",
                "live",
                "--credentials",
                "keychain",
                "--ant-profile",
                "work",
            ][..],
        ] {
            let Err(message) = parse(&build_with(extra)) else {
                panic!("the flags {extra:?} must be refused");
            };
            assert!(
                message.contains("--provider openai takes --credentials keychain only")
                    || message.contains("--ant-profile is used only with --credentials ant"),
                "{message}"
            );
            assert!(message.ends_with(USAGE_BUILD), "{message}");
        }
        let Err(message) = parse(&build_with(&["--provider", "azure"])) else {
            panic!("an unknown provider must be refused");
        };
        assert!(
            message.contains("anthropic or openai, not \"azure\""),
            "{message}"
        );
    }

    #[test]
    fn a_live_openai_build_without_a_credential_names_only_the_keychain() {
        let openai = build_with(&["--provider", "openai", "--model-mode", "live"]);
        let openai: Vec<OsString> = openai
            .into_iter()
            .map(|word| {
                if word == "claude-haiku-5-5" {
                    OsString::from("gpt-6.1-terra")
                } else {
                    word
                }
            })
            .collect();
        let Err(message) = parse(&openai) else {
            panic!("a live OpenAI build needs a credential");
        };
        assert_eq!(
            message,
            format!("--model-mode live needs --credentials keychain; {USAGE_BUILD}")
        );
        // Claude's message is unchanged.
        let Err(message) = parse(&build_with(&["--model-mode", "live"])) else {
            panic!("a live build needs a credential");
        };
        assert_eq!(
            message,
            format!("--model-mode live needs --credentials keychain or ant; {USAGE_BUILD}")
        );
    }

    #[test]
    fn the_credential_messages_name_only_the_keychain_for_openai_and_are_unchanged_for_claude() {
        let openai_words = |extra: &[&str]| -> Vec<OsString> {
            build_with(extra)
                .into_iter()
                .map(|word| {
                    if word == "claude-haiku-5-5" {
                        OsString::from("gpt-6.1-terra")
                    } else {
                        word
                    }
                })
                .collect()
        };
        let Err(message) = parse(&openai_words(&[
            "--provider",
            "openai",
            "--credentials",
            "password",
        ])) else {
            panic!("an unknown credential is refused");
        };
        assert_eq!(
            message,
            format!("--credentials is keychain, not \"password\"; {USAGE_BUILD}")
        );
        let Err(message) = parse(&build_with(&["--credentials", "password"])) else {
            panic!("an unknown credential is refused");
        };
        assert_eq!(
            message,
            format!("--credentials is keychain or ant, not \"password\"; {USAGE_BUILD}")
        );

        // A replay step with openai asks for the keychain, and a Claude step still asks for keychain or ant.
        let revise = |provider: &str, model: &str| -> Vec<OsString> {
            args(&[
                "revise",
                "--repo",
                "/r",
                "--package",
                "waiting_queue",
                "--image",
                "img@sha256:1",
                "--state",
                "/s",
                "--target",
                "waiting-queue",
                "--base",
                "abc",
                "--change-dir",
                "/c",
                "--model",
                model,
                "--max-dollars",
                "1",
                "--provider",
                provider,
            ])
        };
        let Err(message) = parse(&revise("openai", "gpt-6.1-terra")) else {
            panic!("a replay step is refused");
        };
        assert!(
            message.starts_with(
                "revise with --model and --max-dollars runs its new checks live: add --model-mode live and --credentials keychain, or add --no-new-checks;"
            ),
            "{message}"
        );
        let Err(message) = parse(&revise("anthropic", "claude-haiku-5-5")) else {
            panic!("a replay step is refused");
        };
        assert!(
            message.starts_with(
                "revise with --model and --max-dollars runs its new checks live: add --model-mode live and --credentials keychain or ant, or add --no-new-checks;"
            ),
            "{message}"
        );
    }

    #[test]
    fn revise_takes_the_provider_on_its_new_checks_step() {
        let revise_with = |credentials: &'static str| {
            args(&[
                "revise",
                "--repo",
                "/r",
                "--package",
                "waiting_queue",
                "--image",
                "img@sha256:1",
                "--state",
                "/s",
                "--target",
                "waiting-queue",
                "--base",
                "abc",
                "--change-dir",
                "/c",
                "--model",
                "gpt-5",
                "--max-dollars",
                "1",
                "--provider",
                "openai",
                "--model-mode",
                "live",
                "--credentials",
                credentials,
            ])
        };
        let Ok(Command::Revise(revise)) = parse(&revise_with("keychain")) else {
            panic!("a revise");
        };
        assert_eq!(
            revise.new_checks.as_ref().map(|step| step.provider),
            Some(ModelProvider::OpenAi)
        );
        let Err(message) = parse(&revise_with("ant")) else {
            panic!("an OpenAI revise with the ant sign-in must be refused");
        };
        assert!(
            message.contains("--provider openai takes --credentials keychain only"),
            "{message}"
        );
    }

    #[test]
    fn build_takes_the_target_and_package_as_given() {
        let words = build_words();
        let Ok(Command::Build(Build {
            target, package, ..
        })) = parse(&args(&words))
        else {
            panic!("a build");
        };
        assert_eq!(target, "waiting-queue");
        assert_eq!(package, "waiting_queue");
    }
}
