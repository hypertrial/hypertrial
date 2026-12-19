//! The harness is pinned: the bytes the crate embeds are the reviewed file, and their digest is the recorded pin.

use hypertrial_adapters::{Harness, PYTHON_SHA256, PYTHON_SOURCE, PythonHarness};
use hypertrial_contracts::Digest;

#[test]
fn the_embedded_harness_has_the_recorded_digest() {
    assert_eq!(Digest::of_bytes(PYTHON_SOURCE).to_string(), PYTHON_SHA256);
    assert_eq!(PythonHarness.pinned_sha256(), PYTHON_SHA256);
    assert_eq!(PythonHarness.source(), PYTHON_SOURCE);
}

#[test]
fn the_embedded_harness_is_the_file_in_the_repository() {
    let on_disk = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness/python/harness.py"
    ))
    .expect("the harness file is in the repository");
    assert_eq!(on_disk, PYTHON_SOURCE);
    assert_eq!(Digest::of_bytes(&on_disk).to_string(), PYTHON_SHA256);
}

#[test]
fn the_python_harness_is_run_with_isolated_mode_and_no_bytecode() {
    let argv = PythonHarness.argv("/inputs/harness.py", "/inputs/trace.json");
    assert_eq!(
        argv,
        [
            "python3",
            "-I",
            "-B",
            "/inputs/harness.py",
            "/inputs/trace.json"
        ]
    );
}
