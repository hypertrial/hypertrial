"""Export the old revision's scripted history from a disposable clean worktree."""

import argparse
import os
import subprocess
from pathlib import Path

REVISION = "b45862606ff2b5e03bc0f950a6f1a0c38a854739"
MARKER = "    steps\n}\n\nfn append(path: &Path, text: &str)"
EXPORT = """    if let Some(out) = std::env::var_os("HYPERTRIAL_REFERENCE_EXPORT") {
        fn copy_tree(from: &Path, to: &Path) {
            fs::create_dir_all(to).unwrap();
            for entry in fs::read_dir(from).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let target = to.join(entry.file_name());
                if path.is_dir() { copy_tree(&path, &target); }
                else { fs::copy(&path, &target).unwrap(); }
            }
        }
        let out = PathBuf::from(out);
        if !out.exists() { copy_tree(&fixture.state, &out.join("state")); }
    }
    steps
}

fn append(path: &Path, text: &str)"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--target-dir", type=Path, required=True)
    args = parser.parse_args()
    reference = args.reference.resolve(strict=True)
    output = args.output.resolve()
    if output.exists():
        raise ValueError("output must not exist")

    def git(*command):
        return subprocess.check_output(["git", "-C", str(reference), *command], text=True).strip()

    if git("rev-parse", "HEAD") != REVISION or git("status", "--porcelain"):
        raise ValueError("reference checkout must be clean and at the pinned revision")
    tests = reference / "engine/crates/orchestration/tests"
    source = (tests / "end_to_end.rs").read_text()
    if source.count(MARKER) != 1:
        raise ValueError("reference test does not match the pinned exporter")
    temporary_test = tests / "compat_export.rs"
    if temporary_test.exists():
        raise ValueError("temporary test already exists")
    try:
        temporary_test.write_text(source.replace(MARKER, EXPORT))
        env = os.environ.copy()
        env["HYPERTRIAL_REFERENCE_EXPORT"] = str(output)
        env["CARGO_TARGET_DIR"] = str(args.target_dir.resolve())
        subprocess.run(
            [
                "cargo",
                "test",
                "--offline",
                "--locked",
                "--manifest-path",
                "engine/Cargo.toml",
                "-p",
                "hypertrial-orchestration",
                "--test",
                "compat_export",
                "end_to_end_the_sequence_matches_its_golden_reports_and_is_byte_identical_from_scratch",
            ],
            cwd=reference,
            env=env,
            check=True,
        )
    finally:
        temporary_test.unlink(missing_ok=True)
    if git("status", "--porcelain") or not (output / "state").is_dir():
        raise ValueError("export failed or left the reference checkout dirty")


if __name__ == "__main__":
    main()
