//! A small local entry point for one pinned Python checkout.
use hypertrial_contracts::{Digest, Revision};
use hypertrial_orchestration::{report::stored_report, store::Store};
use hypertrial_repository::Repository;
use hypertrial_runner::{DockerRunner, ImageRef};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const TARGET: &str = "preview";
const MAX_DRAFT: u64 = 256 * 1024;
const MAX_CONFIG: u64 = 64 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    format: String,
    repository: PathBuf,
    image: String,
    pytest: bool,
    tests: Vec<String>,
    #[serde(deserialize_with = "digest")]
    draft: Digest,
    #[serde(deserialize_with = "digest")]
    harness: Digest,
}

fn digest<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Digest, D::Error> {
    Digest::from_hex(&String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
}

fn harness_digest(pytest: bool, tests: &[String]) -> Digest {
    Digest::of_bytes(if pytest && tests == ["@all"] {
        hypertrial_adapters::existing_tests::PYTEST_SUITE_HARNESS
    } else if pytest {
        hypertrial_adapters::existing_tests::PYTEST_HARNESS
    } else {
        hypertrial_adapters::existing_tests::HARNESS
    })
}

fn git(path: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let mut command = Command::new("git");
    command.current_dir(path).env_clear();
    if let Some(value) = std::env::var_os("PATH") {
        command.env("PATH", value);
    }
    let output = command
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "--no-pager",
            "--no-replace-objects",
        ])
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err("cannot read the current Git checkout".into());
    }
    Ok(output.stdout)
}

fn checkout(path: &Path) -> Result<(Repository, Revision)> {
    let output = git(path, &["rev-parse", "--show-toplevel"])?;
    let root = PathBuf::from(OsStr::from_bytes(
        output
            .strip_suffix(b"\n")
            .ok_or("invalid Git checkout output")?,
    ))
    .canonicalize()?;
    let repository = Repository::open(&root)?;
    let output = git(&root, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    let revision = repository.pin(std::str::from_utf8(output.trim_ascii_end())?)?;
    Ok((repository, revision))
}

fn private_dir(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => File::open(path.parent().ok_or("missing directory parent")?)?.sync_all()?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    require_private_dir(path)
}

fn require_private_dir(path: &Path) -> Result<()> {
    let meta = path.symlink_metadata()?;
    if !meta.is_dir() || meta.file_type().is_symlink() || meta.permissions().mode() & 0o077 != 0 {
        return Err("a private Hypertrial directory is required".into());
    }
    Ok(())
}

fn projects(app: &Path, create: bool) -> Result<PathBuf> {
    if !app.is_absolute() {
        return Err("preview home must be an absolute path".into());
    }
    if create {
        private_dir(app)?;
    } else {
        require_private_dir(app)?;
    }
    let projects = app.join("projects");
    if create {
        private_dir(&projects)?;
    } else {
        require_private_dir(&projects)?;
    }
    Ok(projects.canonicalize()?)
}

fn project_path(projects: &Path, repository: &Repository) -> Result<PathBuf> {
    let key = Digest::of_bytes(repository.root().as_os_str().as_bytes());
    let path = projects.join(key.to_string());
    crate::commands::reject_source_overlap(&path, repository.root())?;
    Ok(path)
}

fn read_private(path: &Path, max: u64) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file()
        || meta.file_type().is_symlink()
        || meta.permissions().mode() & 0o077 != 0
        || meta.len() > max
    {
        return Err("invalid private preview file".into());
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != meta.len() {
        return Err("preview file changed while reading".into());
    }
    Ok(bytes)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn load(project: &Path, repository: &Repository) -> Result<(Config, Vec<u8>)> {
    let meta = project
        .symlink_metadata()
        .map_err(|_| "run hypertrial init in this checkout first")?;
    if !meta.is_dir() || meta.file_type().is_symlink() || meta.permissions().mode() & 0o077 != 0 {
        return Err("invalid private preview directory".into());
    }
    require_private_dir(&project.join("state"))?;
    let config: Config =
        serde_json::from_slice(&read_private(&project.join("config.json"), MAX_CONFIG)?)?;
    let draft = read_private(&project.join("draft.json"), MAX_DRAFT)?;
    if config.format != "hypertrial-preview/1"
        || config.repository != repository.root()
        || !hypertrial_adapters::existing_tests::valid_selection(&config.tests, config.pytest)
        || Digest::of_bytes(&draft) != config.draft
        || !matches!(ImageRef::parse(&config.image)?, ImageRef::Id(_))
    {
        return Err("preview configuration changed or is incomplete".into());
    }
    Ok((config, draft))
}

fn init(args: &[OsString], cwd: &Path, app: &Path) -> Result<Value> {
    let (repository, revision) = checkout(cwd)?;
    let mut draft = None;
    let mut image = None;
    let mut abandon = false;
    let mut index = 1;
    let mut framework = None;
    while index < args.len() {
        match args[index].to_str() {
            Some("--draft") if draft.is_none() && index + 1 < args.len() => {
                draft = Some(PathBuf::from(&args[index + 1]));
                index += 2;
            }
            Some("--image") if image.is_none() && index + 1 < args.len() => {
                image = Some(args[index + 1].to_str().ok_or("invalid image")?.to_owned());
                index += 2;
            }
            Some("--abandon") if !abandon => {
                abandon = true;
                index += 1;
            }
            Some("--pytest") | Some("--unittest") => {
                framework = Some(args[index] == "--pytest");
                index += 1;
                break;
            }
            _ => {
                return Err(
                    "use init --draft FILE [--image ID] [--abandon] --pytest|--unittest TEST_ID..."
                        .into(),
                );
            }
        }
    }
    let pytest = framework.ok_or("choose --pytest or --unittest")?;
    let tests = args[index..]
        .iter()
        .map(|arg| {
            let value = arg.to_str().ok_or("test IDs must be UTF-8")?;
            if value.is_empty() || value.starts_with('-') || value.len() > 256 {
                return Err("invalid test ID".into());
            }
            Ok(value.to_owned())
        })
        .collect::<Result<Vec<_>>>()?;
    if !hypertrial_adapters::existing_tests::valid_selection(&tests, pytest) {
        return Err("choose one to 128 explicit test IDs or --pytest @all".into());
    }
    let draft_path = draft.ok_or("missing --draft")?;
    let meta = fs::metadata(&draft_path)?;
    if !meta.is_file() || meta.len() > MAX_DRAFT {
        return Err("draft is missing or too large".into());
    }
    let mut bytes = Vec::new();
    File::open(draft_path)?
        .take(MAX_DRAFT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != meta.len() {
        return Err("draft changed while reading".into());
    }
    crate::onboard::validate_draft(&bytes, &revision)?;
    let image = match image {
        Some(image) => image,
        None if pytest && tests==["@all"] => return Err("full pytest collection needs the extended pytest-suite image with Hypothesis. Use --image sha256:ID before --pytest @all".into()),
        None => crate::preview_tools::image(pytest)?,
    };
    if !matches!(ImageRef::parse(&image)?, ImageRef::Id(_)) {
        return Err("a local pinned image ID is required".into());
    }
    let config = Config {
        format: "hypertrial-preview/1".into(),
        repository: repository.root().to_owned(),
        image,
        pytest,
        harness: harness_digest(pytest, &tests),
        tests,
        draft: Digest::of_bytes(&bytes),
    };
    let serialized = serde_json_canonicalizer::to_vec(&config)?;
    if serialized.len() as u64 > MAX_CONFIG {
        return Err("preview configuration is too large".into());
    }
    crate::commands::reject_source_overlap(app, repository.root())?;
    let projects = projects(app, true)?;
    let guard = File::open(&projects)?;
    guard.try_lock()?;
    let project = project_path(&projects, &repository)?;
    let mut archived = None;
    if project.try_exists()? {
        if !abandon {
            return Err("checkout already initialized; use review or init --abandon to preserve and replace it".into());
        }
        let meta = project.symlink_metadata()?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err("invalid existing preview directory".into());
        }
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let name = project
            .file_name()
            .ok_or("missing project identity")?
            .to_string_lossy();
        let destination = projects.join(format!("abandoned-{name}-{stamp}"));
        if destination.try_exists()? {
            return Err("preview archive already exists".into());
        }
        fs::rename(&project, &destination)?;
        archived = Some(destination);
        File::open(&projects)?.sync_all()?;
    } else if abandon {
        return Err("there is no preview to abandon".into());
    }
    let temp = tempfile::Builder::new()
        .prefix(".preview-")
        .tempdir_in(&projects)?;
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700))?;
    private_dir(&temp.path().join("state"))?;
    write_private(&temp.path().join("config.json"), &serialized)?;
    write_private(&temp.path().join("draft.json"), &bytes)?;
    File::open(temp.path())?.sync_all()?;
    let staged = temp.keep();
    fs::rename(staged, &project)?;
    File::open(&projects)?.sync_all()?;
    Ok(
        json!({"format":"hypertrial-preview/1","initialized":true,"repository":repository.root(),
        "revision":revision,"state":project.join("state"),"draft_sha256":config.draft,"archived":archived,
        "message":"Run hypertrial review to check the committed revision in the isolated runner. Uncommitted changes are not reviewed."}),
    )
}

fn report_matches(store: &Store, revision: &Revision, config: &Config) -> Result<()> {
    let report: Value = serde_json::from_slice(&stored_report(store, revision)?)?;
    let onboarding = &report["onboarding"];
    if onboarding["draft_sha256"] != config.draft.to_string()
        || report["environment"]["image_id"] != config.image
        || onboarding["existing_tests"]["image_id"] != config.image
        || onboarding["existing_tests"]["harness_digest"] != config.harness.to_string()
        || onboarding["existing_tests"]["input_digest"]
            != Digest::of_bytes(&serde_json::to_vec(&config.tests)?).to_string()
        || onboarding["existing_tests"]["tests"]
            .as_array()
            .is_none_or(|tests| {
                if config.pytest && config.tests == ["@all"] {
                    return tests.is_empty()
                        || tests.len() > 4096
                        || tests.iter().any(|t| {
                            !matches!(t["outcome"].as_str(), Some("passed" | "failed"))
                                || t["id"]
                                    .as_str()
                                    .is_none_or(|id| id.is_empty() || id.len() > 1024)
                        });
                }
                tests.len() != config.tests.len()
                    || tests
                        .iter()
                        .zip(&config.tests)
                        .any(|(test, id)| test["id"] != *id)
            })
    {
        return Err("stored review does not match the initialized draft, tests and image".into());
    }
    Ok(())
}

fn scope_args(
    project: &Path,
    repository: &Repository,
    revision: &Revision,
    network: Digest,
) -> Vec<OsString> {
    vec![
        "api".into(),
        project.join("state").into(),
        TARGET.into(),
        revision.to_string().into(),
        network.to_string().into(),
        "--repo".into(),
        repository.root().into(),
    ]
}

fn review(cwd: &Path, app: &Path, run_checks: bool) -> Result<Vec<OsString>> {
    let (repository, revision) = checkout(cwd)?;
    crate::commands::reject_source_overlap(app, repository.root())?;
    let projects = projects(app, false)?;
    let guard = File::open(&projects)?;
    guard.try_lock()?;
    let project = project_path(&projects, &repository)?;
    let (config, draft) = load(&project, &repository)?;
    crate::onboard::validate_draft(&draft, &revision)?;
    let state = project.join("state");
    let targets = state.join("targets");
    match targets.symlink_metadata() {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Ok(_) => return Err("invalid preview evidence directory".into()),
        Err(error) => return Err(error.into()),
    }
    let target = targets.join(TARGET);
    let exists = match target.symlink_metadata() {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => true,
        Ok(_) => return Err("invalid preview evidence directory".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    let prior = if exists {
        let store = Store::open_read_only(&state, TARGET)?;
        let verified = store.verify();
        if !verified.ok() || !verified.notices.is_empty() {
            return Err("preview evidence needs recovery; preserve it or run init --abandon with the draft and test selection".into());
        }
        if let Some(network) = store.head(&revision)? {
            report_matches(&store, &revision, &config)?;
            let (current, now) = checkout(cwd)?;
            if current.root() != repository.root() || now != revision {
                return Err(
                    "checkout changed during review; recorded evidence was preserved".into(),
                );
            }
            return Ok(scope_args(&project, &repository, &revision, network));
        }
        if !run_checks {
            return Err("the current commit has no stored review; run hypertrial review".into());
        }
        let heads = store.heads()?;
        if heads.is_empty() {
            return Err("preview has no committed history. Preserve it or run init --abandon with the draft and test selection".into());
        }
        let parent = repository
            .parents(&revision)?
            .first()
            .cloned()
            .ok_or("stored history exists but this commit has no parent")?;
        let network = store
            .head(&parent)?
            .ok_or("review the immediate parent before this commit")?;
        report_matches(&store, &parent, &config)?;
        Some((parent, network))
    } else {
        if !run_checks {
            return Err("the current commit has no stored review; run hypertrial review".into());
        }
        None
    };
    if config.harness != harness_digest(config.pytest, &config.tests) {
        return Err("the test harness changed. Existing reviews remain available, but a new review needs a new initialization".into());
    }
    let mut args: Vec<OsString> = vec![
        "onboard".into(),
        "--repo".into(),
        repository.root().into(),
        "--revision".into(),
        revision.to_string().into(),
        "--image".into(),
        config.image.clone().into(),
        "--input-sha256".into(),
        config.draft.to_string().into(),
        "--state".into(),
        state.clone().into(),
        "--target".into(),
        TARGET.into(),
    ];
    if let Some((parent, network)) = prior {
        args.extend([
            "--previous".into(),
            parent.to_string().into(),
            network.to_string().into(),
        ]);
    }
    args.push(if config.pytest {
        "--pytest".into()
    } else {
        "--unittest".into()
    });
    args.extend(config.tests.iter().map(OsString::from));
    let observed = crate::onboard::execute(&args, draft.as_slice(), &DockerRunner::new())?;
    let network = Digest::from_hex(
        observed["stored"]["network"]
            .as_str()
            .ok_or("missing stored network")?,
    )?;
    let (current, now) = checkout(cwd)?;
    if current.root() != repository.root() || now != revision {
        return Err("checkout changed during review; recorded evidence was preserved".into());
    }
    let store = Store::open_read_only(&state, TARGET)?;
    if store.head(&revision)? != Some(network) {
        return Err("stored review changed".into());
    }
    report_matches(&store, &revision, &config)?;
    Ok(scope_args(&project, &repository, &revision, network))
}

fn application_dir() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("HYPERTRIAL_PREVIEW_HOME") {
        let path = PathBuf::from(path);
        if !path.is_absolute() {
            return Err("HYPERTRIAL_PREVIEW_HOME must be absolute".into());
        }
        return Ok(path);
    }
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is required")?);
    Ok(home
        .join("Library")
        .join("Application Support")
        .join("Hypertrial"))
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    let command = args
        .first()
        .and_then(|arg| arg.to_str())
        .unwrap_or_default();
    let action = || -> Result<Value> {
        let cwd = std::env::current_dir()?;
        let app = application_dir()?;
        match command {
            "init" => init(args, &cwd, &app),
            "review" if args.len() == 1 || (args.len() == 2 && args[1] == "--stored") => {
                let scope = review(&cwd, &app, args.len() == 1)?;
                let mut value = crate::review::preview_summary(&scope)?;
                let (current, revision) = checkout(&cwd)?;
                if current.root() != Path::new(&scope[6]) || scope[3] != revision.as_str() {
                    return Err(
                        "checkout changed during review; recorded evidence was preserved".into(),
                    );
                }
                value["checkout_scope"] = json!("uncommitted changes are not reviewed");
                Ok(value)
            }
            _ => Err("use hypertrial init, review or open".into()),
        }
    };
    if command == "open" && args.len() == 1 {
        let scope = (|| -> Result<Vec<OsString>> {
            let cwd = std::env::current_dir()?;
            let app = application_dir()?;
            review(&cwd, &app, false)
        })();
        return match scope {
            Ok(mut args) => {
                args[0] = "serve".into();
                match crate::review::preview_open(&args) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(error) => {
                        eprintln!(
                            "{}",
                            json!({"format":"hypertrial-preview/1","error":error.to_string()})
                        );
                        ExitCode::FAILURE
                    }
                }
            }
            Err(error) => {
                eprintln!(
                    "{}",
                    json!({"format":"hypertrial-preview/1","error":error.to_string()})
                );
                ExitCode::FAILURE
            }
        };
    }
    match action() {
        Ok(value) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!(
                "{}",
                json!({"format":"hypertrial-preview/1","error":error.to_string()})
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
