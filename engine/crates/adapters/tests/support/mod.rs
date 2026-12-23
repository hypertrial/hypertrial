//! Shared helpers for the adapter's integration tests: the image and nonce the tests use, the report a harness writes,
//! a runner result around it, and a scratch directory that is removed when the test ends.

#![allow(dead_code)]

use hypertrial_adapters::PYTHON_SHA256;
use hypertrial_runner::{Outcome, RunResult, log_digest};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// A local image ID in the form the runner accepts. The fake runner only compares it.
pub const IMAGE: &str = "sha256:0000000000000000000000000000000000000000000000000000000000000000";
/// A nonce the crate accepts: 32 lowercase hexadecimal digits.
pub const NONCE: &str = "0123456789abcdef0123456789abcdef";

/// The JSON report a pinned harness writes, with the given outcome, nonce and reached symbols and no steps.
pub fn report(outcome: &str, nonce: &str, reached: &[&str]) -> String {
    report_with_steps(outcome, nonce, reached, &[])
}

/// The JSON report a pinned harness writes. `steps` gives each step's status (`matched`, `mismatched` or `unattempted`)
/// and the symbols it entered. A symbol's position is the first step that entered it, or 0 when no step did.
pub fn report_with_steps(
    outcome: &str,
    nonce: &str,
    reached: &[&str],
    steps: &[(&str, &[&str])],
) -> String {
    let entered: serde_json::Map<String, serde_json::Value> = reached
        .iter()
        .map(|symbol| {
            let position = steps
                .iter()
                .position(|(_, names)| names.contains(symbol))
                .unwrap_or(0);
            ((*symbol).to_owned(), serde_json::json!(position))
        })
        .collect();
    let steps: Vec<serde_json::Value> = steps
        .iter()
        .enumerate()
        .map(|(index, (status, names))| {
            let mismatched = *status == "mismatched";
            serde_json::json!({
                "index": index,
                "rounds": 1,
                "round": null,
                "status": status,
                "call": {"status": "returned", "value": null},
                "observations": [],
                "reached": names,
                "mismatch_reached": if mismatched { *names } else { &[] as &[&str] },
                "last_mismatch": if mismatched { serde_json::json!(index) } else { serde_json::Value::Null },
            })
        })
        .collect();
    let document = serde_json::json!({
        "report": "hypertrial-trace-report",
        "version": 2,
        "nonce": nonce,
        "harness_sha256": PYTHON_SHA256,
        "isolation": "non-dumpable",
        "outcome": outcome,
        "reason": if outcome == "error" { serde_json::json!("scripted error") } else { serde_json::Value::Null },
        "reached": reached,
        "entered": entered,
        "steps": steps,
        "target": null,
        "interpreter": "3.14.5",
    });
    format!("{document}\n")
}

/// A runner result that ended with `outcome` and wrote `stdout`.
pub fn result(outcome: Outcome, stdout: impl AsRef<[u8]>) -> RunResult {
    let stdout = stdout.as_ref().to_vec();
    RunResult {
        outcome,
        image_id: IMAGE.to_owned(),
        log_digest: log_digest(&stdout, false, &[], false),
        stdout,
        stdout_truncated: false,
        stderr: Vec::new(),
        stderr_truncated: false,
        duration: Duration::ZERO,
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A directory tree for one test: `snapshot` (an empty directory the request names) and `work` (the caller's work
/// directory). Removed on drop.
pub struct Scratch {
    root: PathBuf,
}

impl Scratch {
    pub fn new(label: &str) -> Self {
        let root = env::temp_dir().join(format!(
            "hypertrial-adapters-{}-{label}-{}",
            process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("snapshot")).expect("create the snapshot directory");
        fs::create_dir_all(root.join("work")).expect("create the work directory");
        Self { root }
    }

    pub fn snapshot(&self) -> &Path {
        self.root.join("snapshot").leak()
    }

    pub fn work(&self) -> &Path {
        self.root.join("work").leak()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
