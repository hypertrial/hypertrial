//! The `hypertrial` binary. Machine JSON goes to stdout and diagnostics to stderr.
//!
//! Commands: `--version --json`, and `verify --state <dir> --target <name>`. `verify` opens the target's store read-only,
//! checks every entry, and prints one JSON object. It never writes to the store.
//!
//! Exit codes: 0 when the store is valid, 1 when the store cannot be opened, 2 for a usage error, 5 when the store is
//! invalid. On exit 1 and 2, stdout is empty and stderr is one line, `error: <message>`. On exit 0 and 5, stderr has
//! one line per fault and per notice, `<level> <stage> <message>`: the level is `fault` or `notice`, the stage is
//! `verify`, and the message is `<path>: <reason>`. Faults come first. Notices do not make a store invalid.

use hypertrial_orchestration::Error;
use hypertrial_orchestration::store::Store;
use serde_json::{Value, json};
use std::ffi::{OsStr, OsString};
use std::fmt::Display;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str =
    "usage: hypertrial --version --json | hypertrial verify --state <dir> --target <name>";

/// The arguments of `verify`.
struct VerifyOptions {
    state: PathBuf,
    target: String,
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let wanted = [OsStr::new("--version"), OsStr::new("--json")];
    if args.iter().map(|arg| arg.as_os_str()).eq(wanted) {
        println!(
            r#"{{"name":"hypertrial","version":"{}"}}"#,
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }
    match args.split_first() {
        Some((command, rest)) if command.as_os_str() == OsStr::new("verify") => {
            match parse_verify(rest) {
                Some(options) => verify(&options),
                None => fail(2, USAGE),
            }
        }
        _ => fail(2, USAGE),
    }
}

/// Reads `--state <dir>` and `--target <name>`, each exactly once and in either order. Anything else is `None`.
fn parse_verify(args: &[OsString]) -> Option<VerifyOptions> {
    let mut state = None;
    let mut target = None;
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        let value = rest.next()?;
        match flag.to_str() {
            Some("--state") if state.is_none() => state = Some(PathBuf::from(value)),
            Some("--target") if target.is_none() => target = Some(value.to_str()?.to_owned()),
            _ => return None,
        }
    }
    Some(VerifyOptions {
        state: state?,
        target: target?,
    })
}

/// Opens the store read-only, verifies it, and prints the report. Diagnostics go to stderr.
fn verify(options: &VerifyOptions) -> ExitCode {
    let store = match Store::open_read_only(&options.state, &options.target) {
        Ok(store) => store,
        Err(error @ Error::InvalidTarget { .. }) => return fail(2, error),
        Err(error) => return fail(1, error),
    };
    let report = store.verify();
    for fault in &report.faults {
        eprintln!("fault verify {}", detail(&fault.path, &fault.reason));
    }
    for notice in &report.notices {
        eprintln!("notice verify {}", detail(&notice.path, &notice.reason));
    }
    let faults: Vec<Value> = report
        .faults
        .iter()
        .map(|fault| json!({"path": fault.path, "reason": fault.reason}))
        .collect();
    let notices: Vec<Value> = report
        .notices
        .iter()
        .map(|notice| json!({"path": notice.path, "reason": notice.reason}))
        .collect();
    let ok = report.ok();
    println!(
        "{}",
        json!({
            "format": "hypertrial-cli/1",
            "command": "verify",
            "ok": ok,
            "faults": faults,
            "notices": notices,
        })
    );
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(5)
    }
}

/// `path: reason`, or the reason alone when the problem is with the target as a whole.
fn detail(path: &str, reason: &str) -> String {
    if path.is_empty() {
        reason.to_owned()
    } else {
        format!("{path}: {reason}")
    }
}

/// Prints one `error:` line to stderr and returns the exit code. Nothing goes to stdout.
fn fail(code: u8, message: impl Display) -> ExitCode {
    eprintln!("error: {message}");
    ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    #[test]
    fn scaffold_builds() {}
}
