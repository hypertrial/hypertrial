//! The `hypertrial` binary. Machine JSON goes to stdout and diagnostics to stderr.
//!
//! Commands: `--version --json`, and `verify --state <dir> --target <name>`. `verify` opens the target's store, checks
//! every entry, and prints one JSON object. Exit codes: 0 when the store is valid, 1 when the store cannot be opened,
//! 2 for a usage error, 5 when the store is invalid.

use hypertrial_orchestration::Error;
use hypertrial_orchestration::store::Store;
use serde_json::{Value, json};
use std::ffi::{OsStr, OsString};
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
                None => usage(),
            }
        }
        _ => usage(),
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

/// Opens the store, verifies it, and prints the report. Diagnostics go to stderr.
fn verify(options: &VerifyOptions) -> ExitCode {
    let store = match Store::open(&options.state, &options.target) {
        Ok(store) => store,
        Err(error @ Error::InvalidTarget { .. }) => {
            eprintln!("hypertrial: {error}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
        Err(error) => {
            eprintln!("hypertrial: {error}");
            return ExitCode::from(1);
        }
    };
    let report = store.verify();
    for ignored in &report.ignored {
        eprintln!("hypertrial: ignored temp file {ignored}");
    }
    for fault in &report.faults {
        eprintln!("hypertrial: fault at {:?}: {}", fault.path, fault.reason);
    }
    let faults: Vec<Value> = report
        .faults
        .iter()
        .map(|fault| json!({"path": fault.path, "reason": fault.reason}))
        .collect();
    let ok = report.ok();
    println!(
        "{}",
        json!({"format": "hypertrial-cli/1", "command": "verify", "ok": ok, "faults": faults})
    );
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(5)
    }
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    #[test]
    fn scaffold_builds() {}
}
