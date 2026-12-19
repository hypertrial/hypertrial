//! The trace harnesses. A harness is a file of code the crate embeds, pinned by digest, that runs inside the container
//! and turns a trace into a report. The Python harness is the first; a Go harness fits the same trait in Phase 5.

/// The Python trace harness, exactly as it is in the repository. Its bytes are reviewed like any code of this crate.
pub const PYTHON_SOURCE: &[u8] = include_bytes!("../harness/python/harness.py");

/// The SHA-256 of [`PYTHON_SOURCE`], as 64 lowercase hexadecimal digits. The crate refuses to stage a harness whose bytes
/// differ, and every result records this digest. A test recomputes it. Changing the harness means changing this value,
/// and that change is reviewed on its own.
pub const PYTHON_SHA256: &str = "e3b86300c863b8223c58255e184f2cf7316c8fcf66c1e273fcef55bade33a83c";

/// A language's trace harness: the code the container runs, its pin, and how it is started.
pub trait Harness {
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
