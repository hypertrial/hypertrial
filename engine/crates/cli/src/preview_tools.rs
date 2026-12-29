//! Read a bundled recording, or inspect prerequisites without dispatching a job.
use hypertrial_runner::{DockerRunner, ImageRef, RUNNER_START_COMMAND, Runner};
use serde_json::json;
use std::{
    ffi::OsString,
    fs::File,
    path::PathBuf,
    process::{Command, ExitCode},
};

const DEMO: &str = include_str!("../../../examples/python-queue/walkthrough.json");
const PYTHON: &str = "sha256:ca0acbce7a9875a9754242b734e8c8dfba114a9e7791669cf32eb2108ca7aff3";
const PYTEST: &str = "sha256:34a28049f9a37689f764ec890a3d4163c3337df798b13790212908b357f86037";
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) fn image(pytest: bool) -> Result<String> {
    let (key, fallback) = if pytest {
        ("HYPERTRIAL_PYTEST_IMAGE", PYTEST)
    } else {
        ("HYPERTRIAL_PYTHON_IMAGE", PYTHON)
    };
    let value = std::env::var_os(key).unwrap_or_else(|| fallback.into());
    let value = value.into_string().map_err(|_| "invalid local image ID")?;
    if !matches!(ImageRef::parse(&value), Ok(ImageRef::Id(_))) {
        return Err(format!("set {key} to the local sha256 ID from the pinned build").into());
    }
    Ok(value)
}

fn check(pytest: bool) -> Result<String> {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return Err("use the native Apple Silicon macOS build".into());
    }
    if !Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Err("install Git and check git --version".into());
    }
    let id = image(pytest)?;
    let runner = DockerRunner::new();
    runner.availability().map_err(|err| {
        format!(
            "{err}. Check Docker CLI and Colima. Approved startup command: {RUNNER_START_COMMAND}"
        )
    })?;
    let dir = PathBuf::from(std::env::var_os("HOME").ok_or("missing HOME")?)
        .join(".hypertrial/docker-config");
    let lock = File::open(dir)?;
    lock.try_lock().map_err(
        |_| "runner busy or lock unavailable. Wait for the current review to finish and retry",
    )?;
    if !runner.image_present(&ImageRef::parse(&id)?)? {
        return Err(format!("missing local image {id}. Build the pinned {} image following docs/python-preview.md and export its ID", if pytest {"pytest"} else {"Python"}).into());
    }
    Ok(id)
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    if args.len() == 1 && args[0] == "demo" {
        print!("{DEMO}");
        return ExitCode::SUCCESS;
    }
    if args.len() == 2 && args[0] == "demo" && args[1] == "--open" {
        return match crate::review::recorded_open() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Recorded walkthrough unavailable: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().is_none_or(|a| a != "doctor")
        || !(args.len() == 1 || (args.len() == 2 && args[1] == "--pytest"))
    {
        eprintln!("use hypertrial doctor [--pytest] or hypertrial demo [--open]");
        return ExitCode::FAILURE;
    }
    let result = check(args.len() == 2);
    println!(
        "{}",
        json!({"format":"hypertrial-preview-doctor/1","demo_available":true,"execution_prerequisites":result.is_ok(),"image":result.as_ref().ok(),"help":result.as_ref().err().map(ToString::to_string)})
    );
    if result.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
