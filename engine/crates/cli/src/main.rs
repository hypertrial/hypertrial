//! The `hypertrial` binary. Machine JSON goes to stdout and diagnostics to stderr.

use std::ffi::OsStr;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let wanted = [OsStr::new("--version"), OsStr::new("--json")];
    if args.iter().map(|arg| arg.as_os_str()).eq(wanted) {
        println!(
            r#"{{"name":"hypertrial","version":"{}"}}"#,
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }
    eprintln!("usage: hypertrial --version --json");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    #[test]
    fn scaffold_builds() {}
}
