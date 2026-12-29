//! The `hypertrial` command line: the v2 build, check and revision loops, and `verify`, behind one binary.
//!
//! Machine output goes to stdout as one JSON object, and diagnostics go to stderr. The commands and their exit codes are
//! in `commands.rs`, the ports they call in `env.rs`, the stdout and stderr formats in `output.rs`, the ports the loops call
//! in `model.rs`, `checks.rs` and `ports.rs`, and the command line in `args.rs`. `README.md` says what each command does and
//! what is not built.
//!
//! [`run`] is the binary's entry point, with the production ports. [`execute_with`] takes an [`Environment`], so a test can
//! run a command with its own fake model and check runner.

pub mod args;
mod checks;
mod commands;
mod env;
mod go_check;
mod model;
mod observe_tests;
mod onboard;
mod output;
mod ports;
mod preparation;
mod preview;
mod preview_tools;
mod queue_mapping;
mod queue_proof;
mod recovery_status;
mod review;
mod sweep;
mod transfer_policy;

pub use commands::{Failure, Finish, Outcome};
#[cfg(feature = "test-seam")]
pub use commands::{
    live_port_for_tests, live_preflight_for_tests, policy_port_for_tests, prepare_port_for_tests,
    replay_port_for_tests,
};
pub use env::{Environment, ModelSetup, Production};
#[cfg(feature = "test-seam")]
pub use model::LiveCredential;

use args::Command;
use serde_json::json;
use std::ffi::OsString;
use std::process::ExitCode;

/// Runs the command line `args` (without the program name) with the production ports, and returns the exit code.
pub fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let args: Vec<OsString> = args.into_iter().collect();
    if args
        .first()
        .is_some_and(|a| a == "observe-go" || a == "inspect-go")
    {
        return go_check::run(&args);
    }
    if args
        .first()
        .is_some_and(|a| a == "observe-tests" || a == "observe-pytest")
    {
        return observe_tests::run(&args);
    }
    match args.first().and_then(|a| a.to_str()) {
        Some("init" | "review" | "open") => return preview::run(&args),
        Some("doctor" | "demo") => return preview_tools::run(&args),
        _ => {}
    }
    if args.first().is_some_and(|a| a == "onboard") {
        return onboard::run(&args);
    }
    if args.first().is_some_and(|a| a == "sweep") {
        return sweep::run(&args);
    }
    if args.first().is_some_and(|a| a == "queue-mapping") {
        return queue_mapping::run(&args);
    }
    if args.first().is_some_and(|a| a == "queue-proof") {
        return queue_proof::run(&args);
    }
    if args.first().is_some_and(|a| a == "recovery-status") {
        return recovery_status::run(&args);
    }
    if args.first().is_some_and(|a| {
        a == "api"
            || a == "present"
            || a == "discover-review"
            || a == "register-review"
            || a == "suspend-review"
            || a == "reconcile-feedback"
            || a == "prepare-report"
            || a == "reenable-feedback"
            || a == "reproduce"
            || a == "review-stage"
            || a == "serve"
            || a == "owner"
    }) {
        return review::run(&args);
    }
    match execute_with(&args, &Production) {
        Ok(finish) => {
            if let Some(stdout) = &finish.stdout {
                println!("{stdout}");
            }
            for line in &finish.stderr {
                eprintln!("{line}");
            }
            ExitCode::from(finish.code)
        }
        Err(Failure {
            code,
            message,
            notices,
        }) => {
            eprintln!("error: {message}");
            for line in &notices {
                eprintln!("{line}");
            }
            ExitCode::from(code)
        }
    }
}

/// Runs the command line `args` (without the program name) with the ports of `env`, and returns what it printed.
pub fn execute_with(args: &[OsString], env: &dyn Environment) -> Outcome {
    match args::parse(args) {
        Err(usage) => Err(Failure {
            code: 2,
            message: usage,
            notices: Vec::new(),
        }),
        Ok(Command::Version) => Ok(Finish {
            code: 0,
            stdout: Some(json!({"name": "hypertrial", "version": env!("CARGO_PKG_VERSION")})),
            stderr: Vec::new(),
        }),
        Ok(Command::Verify(verify)) => commands::verify(&verify),
        Ok(Command::Build(build)) => commands::build_command(env, &build),
        Ok(Command::Revise(revise)) => commands::revise_command(env, &revise),
        Ok(Command::Check(check)) => commands::check_command(env, &check),
        Ok(Command::Report(report)) => commands::report_command(&report),
    }
}

// Test processes can inherit a journal lock between fork and exec.
#[cfg(test)]
static JOURNAL_PROCESS_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());
