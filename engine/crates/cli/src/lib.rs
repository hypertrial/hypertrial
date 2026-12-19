//! The `hypertrial` command line: the v2 build, check and revision loops, and `verify`, behind one binary.
//!
//! Machine output goes to stdout as one JSON object, and diagnostics go to stderr. The commands and their exit codes are
//! in `commands.rs`, the stdout and stderr formats in `output.rs`, the ports the loops call in `model.rs`, `checks.rs` and
//! `ports.rs`, and the command line in `args.rs`. `README.md` says what each command does and what is not built.

pub mod args;
mod checks;
mod commands;
mod model;
mod output;
mod ports;
mod seam;

use args::Command;
use commands::{Failure, Finish, Outcome};
use serde_json::json;
use std::ffi::OsString;
use std::process::ExitCode;

/// Runs the command line `args` (without the program name) and returns the exit code.
pub fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let args: Vec<OsString> = args.into_iter().collect();
    match execute(&args) {
        Ok(finish) => {
            if let Some(stdout) = &finish.stdout {
                println!("{stdout}");
            }
            for line in &finish.stderr {
                eprintln!("{line}");
            }
            ExitCode::from(finish.code)
        }
        Err(Failure { code, message }) => {
            eprintln!("error: {message}");
            ExitCode::from(code)
        }
    }
}

fn execute(args: &[OsString]) -> Outcome {
    match args::parse(args) {
        Err(usage) => Err(Failure {
            code: 2,
            message: usage,
        }),
        Ok(Command::Version) => Ok(Finish {
            code: 0,
            stdout: Some(json!({"name": "hypertrial", "version": env!("CARGO_PKG_VERSION")})),
            stderr: Vec::new(),
        }),
        Ok(Command::Verify(verify)) => commands::verify(&verify),
        Ok(Command::Build(build)) => commands::build_command(&build),
        Ok(Command::Revise(revise)) => commands::revise_command(&revise),
        Ok(Command::Check(check)) => commands::check_command(&check),
        Ok(Command::Report) => commands::report_command(),
    }
}
