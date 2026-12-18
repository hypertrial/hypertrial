//! The `hypertrial` binary. Machine JSON goes to stdout and diagnostics to stderr.

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["--version", "--json"] {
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
