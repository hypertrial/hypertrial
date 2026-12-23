//! The trace harnesses. A harness is a file of code the crate embeds, pinned by digest, that runs inside the container
//! and turns a trace into a report. The Python harness is the first; a Go harness fits the same trait in Phase 5.

/// The Python trace harness, exactly as it is in the repository. Its bytes are reviewed like any code of this crate.
pub const PYTHON_SOURCE: &[u8] = include_bytes!("../harness/python/harness.py");

/// The SHA-256 of [`PYTHON_SOURCE`], as 64 lowercase hexadecimal digits. The crate refuses to stage a harness whose bytes
/// differ, and every result records this digest. A test recomputes it. Changing the harness means changing this value,
/// and that change is reviewed on its own.
pub const PYTHON_SHA256: &str = "79f883d73713f049cc3fc902a561c53171858c67d8474d554689887e84f23597";

mod sealed {
    /// Implemented only by this crate's harnesses. A caller cannot add one, so every harness `run_check` accepts is
    /// pinned by this crate.
    pub trait Sealed {}
}

/// A language's trace harness: the code the container runs, its pin, and how it is started. The trait is sealed: only
/// the harnesses in this crate implement it.
pub trait Harness: sealed::Sealed {
    /// The harness's name, recorded in the log.
    fn name(&self) -> &'static str;

    /// The file name the source is staged under in the run's inputs.
    fn file_name(&self) -> &'static str;

    /// The source bytes to stage. Their digest must equal [`Harness::pinned_sha256`].
    fn source(&self) -> &'static [u8];

    /// The SHA-256 the source is pinned to, as 64 lowercase hexadecimal digits.
    fn pinned_sha256(&self) -> &'static str;

    /// The command that runs the staged source on the staged trace. Both paths are container paths inside the inputs
    /// directory. The command runs with no shell and in the image's own interpreter.
    fn argv(&self, source_path: &str, trace_path: &str) -> Vec<String>;
}

/// The Python harness. It runs as `python3 -I -B <source> <trace>` in the runner image, whose `python3` is 3.14.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PythonHarness;

impl sealed::Sealed for PythonHarness {}

impl Harness for PythonHarness {
    fn name(&self) -> &'static str {
        "python"
    }

    fn file_name(&self) -> &'static str {
        "harness.py"
    }

    fn source(&self) -> &'static [u8] {
        PYTHON_SOURCE
    }

    fn pinned_sha256(&self) -> &'static str {
        PYTHON_SHA256
    }

    fn argv(&self, source_path: &str, trace_path: &str) -> Vec<String> {
        // -I: isolated mode, so no environment variable and no script directory reaches sys.path. -B: no bytecode files.
        ["python3", "-I", "-B", source_path, trace_path]
            .into_iter()
            .map(str::to_owned)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AdapterError, Purpose, RunInputs, run_check};
    use hypertrial_contracts::{Record, RecordId, Revision};
    use hypertrial_runner::FakeRunner;
    use std::path::Path;

    /// A harness whose pin does not match its bytes. Only a test inside this crate can write one, since the trait is
    /// sealed.
    struct Unpinned;

    impl sealed::Sealed for Unpinned {}

    impl Harness for Unpinned {
        fn name(&self) -> &'static str {
            "unpinned"
        }
        fn file_name(&self) -> &'static str {
            "harness.py"
        }
        fn source(&self) -> &'static [u8] {
            PYTHON_SOURCE
        }
        fn pinned_sha256(&self) -> &'static str {
            "1111111111111111111111111111111111111111111111111111111111111111"
        }
        fn argv(&self, source_path: &str, trace_path: &str) -> Vec<String> {
            vec![
                "python3".to_owned(),
                source_path.to_owned(),
                trace_path.to_owned(),
            ]
        }
    }

    #[test]
    fn a_harness_whose_bytes_do_not_match_its_pin_is_refused_before_anything_runs() {
        let check = match Record::from_json(include_str!("../tests/fixtures/full_queue_check.json"))
            .expect("the fixture parses")
        {
            Record::Check(check) => check,
            _ => panic!("the fixture is not a check"),
        };
        let runner = FakeRunner::new();
        let result_id = RecordId::new("result-1").expect("id");
        let revision = Revision::new("246b8b2f94f7004707a42582b1560eba41178ea7").expect("revision");
        let inputs = RunInputs {
            result_id: &result_id,
            purpose: Purpose::Base,
            revision: &revision,
            package: "waiting_queue",
            nonce: "0123456789abcdef0123456789abcdef",
            subjects: &[],
        };
        // The pin is checked first, so neither path is read.
        let outcome = run_check(
            &runner,
            &Unpinned,
            "sha256:0000000000000000000000000000000000000000000000000000000000000000",
            Path::new("/nonexistent/snapshot"),
            Path::new("/nonexistent/work"),
            &check,
            &inputs,
        );
        assert!(matches!(
            outcome,
            Err(AdapterError::HarnessNotPinned { .. })
        ));
        assert!(runner.requests().is_empty());
    }
}
