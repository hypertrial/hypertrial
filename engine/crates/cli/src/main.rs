//! The `hypertrial` binary. The commands are in the library crate, `hypertrial_cli`.

use std::process::ExitCode;

fn main() -> ExitCode {
    hypertrial_cli::run(std::env::args_os().skip(1))
}
