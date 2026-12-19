//! The commands end to end, through the binary: build, a budget stop and its resume, verify, check, a no-op revision, a
//! revision with a seeded defect (from a directory and from a commit), a tampered store, and the exit codes.
//!
//! The model is a scripted fake and the checks are a fake runner, both behind the test seam (`HYPERTRIAL_TEST_SCRIPT`).
//! No test reaches the model gateway, the Keychain, Docker or the network. The target is a fixture committed to a
//! temporary Git repository.

use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const TARGET: &str = "waiting-queue";
const PACKAGE: &str = "waiting_queue";
const IMAGE: &str =
    "hypertrial-test-image@sha256:0000000000000000000000000000000000000000000000000000000000000000";
const MODEL: &str = "claude-haiku-5-5";
const COMMIT_DATE: &str = "2026-12-19T00:00:00Z";
const GUARD: &str = "if len(self._items) >= self.capacity:";
const DEFECT: &str = "if len(self._items) > self.capacity:";

/// The fixture target, as the build loop's fixture has it.
const FIXTURE: [(&str, &[u8]); 3] = [
    ("README.md", include_bytes!("fixtures/target/README.md")),
    (
        "waiting_queue/__init__.py",
        include_bytes!("fixtures/target/waiting_queue/__init__.py"),
    ),
    (
        "tests/test_queue.py",
        include_bytes!("fixtures/target/tests/test_queue.py"),
    ),
];

/// A temporary repository with the fixture committed, a state directory and a work directory.
struct Sandbox {
    _dir: TempDir,
    repo: PathBuf,
    state: PathBuf,
    work: PathBuf,
    revision: String,
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .env("GIT_AUTHOR_DATE", COMMIT_DATE)
        .env("GIT_COMMITTER_DATE", COMMIT_DATE)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("utf-8")
        .trim()
        .to_owned()
}

fn write_tree(root: &Path, files: &[(&str, Vec<u8>)]) {
    for (path, bytes) in files {
        let target = root.join(path);
        fs::create_dir_all(target.parent().expect("parent")).expect("directory");
        fs::write(&target, bytes).expect("write");
    }
}

fn fixture_files() -> Vec<(&'static str, Vec<u8>)> {
    FIXTURE
        .iter()
        .map(|(path, bytes)| (*path, bytes.to_vec()))
        .collect()
}

/// The fixture with the guard changed, so every enqueue check's body fails.
fn defective_files() -> Vec<(&'static str, Vec<u8>)> {
    fixture_files()
        .into_iter()
        .map(|(path, bytes)| {
            if path == "waiting_queue/__init__.py" {
                let text = String::from_utf8(bytes).expect("utf-8");
                assert!(text.contains(GUARD), "the fixture holds the guard");
                (path, text.replace(GUARD, DEFECT).into_bytes())
            } else {
                (path, bytes)
            }
        })
        .collect()
}

fn sandbox() -> Sandbox {
    let dir = TempDir::new().expect("temp dir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).expect("repo");
    write_tree(&repo, &fixture_files());
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "-A"]);
    git(
        &repo,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "fixture",
        ],
    );
    let revision = git(&repo, &["rev-parse", "HEAD"]);
    let state = dir.path().join("state");
    let work = dir.path().join("work");
    fs::create_dir_all(&work).expect("work");
    Sandbox {
        _dir: dir,
        repo,
        state,
        work,
        revision,
    }
}

/// Runs the binary with `args`. A script runs the seam; without one, no seam is active.
fn run(args: &[&str], script: Option<&Path>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hypertrial"));
    command.args(args).env_remove("HYPERTRIAL_TEST_SCRIPT");
    if let Some(script) = script {
        command.env("HYPERTRIAL_TEST_SCRIPT", script);
    }
    command.output().expect("run hypertrial")
}

fn stdout_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "one JSON object on stdout ({error}); stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn stderr_lines(output: &Output) -> Vec<String> {
    String::from_utf8(output.stderr.clone())
        .expect("utf-8")
        .lines()
        .map(str::to_owned)
        .collect()
}

fn is_digest(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// Writes a script of model replies and returns its path.
fn script(work: &Path, name: &str, entries: Vec<Value>) -> PathBuf {
    let path = work.join(format!("{name}.json"));
    fs::write(&path, json!({"models": entries}).to_string()).expect("script");
    path
}

fn reply(stage: &str, cost_micro: u64, value: Value) -> Value {
    json!({"stage": stage, "cost_micro": cost_micro, "reply": value})
}

fn budget_stop(stage: &str) -> Value {
    json!({"stage": stage, "budget_stop": true})
}

fn step(operation: &str, args: Value, expect: Value, observations: Value) -> Value {
    json!({"call": {"operation": operation, "args": args}, "expect": expect, "observations": observations})
}

fn size(value: i64) -> Value {
    json!([{"name": "WaitingQueue.size", "value": value}])
}

/// The reply that states the claim: enqueue, on the README's one sentence.
fn stated_reply() -> Value {
    json!({"claims": [{
        "subject": "waiting_queue.WaitingQueue.enqueue",
        "condition": "the queue is full",
        "guarantee": "enqueue rejects the new item and leaves the size unchanged",
        "citations": [{
            "path": "README.md",
            "start": 3,
            "end": 3,
            "quote": "When the queue is full, `enqueue` rejects the new item and leaves the size unchanged.",
        }],
        "assumptions": [{
            "condition": "items are added one at a time",
            "invalidated_when": "enqueue is called from several threads at once",
        }],
    }]})
}

/// The reply that infers the claim: the class keeps its size within capacity, on the guard in the code.
fn inferred_reply() -> Value {
    json!({"claims": [{
        "subject": "waiting_queue.WaitingQueue",
        "condition": "an item is enqueued",
        "guarantee": "the size is at most the capacity",
        "citations": [{
            "path": "waiting_queue/__init__.py",
            "start": 18,
            "end": 19,
            "quote": GUARD,
        }],
        "assumptions": [],
    }]})
}

fn edges_reply() -> Value {
    json!({"edges": [{"from": 1, "to": 2}]})
}

fn obligations_reply() -> Value {
    json!({"obligations": [
        {"claim": 1, "subject": "waiting_queue.WaitingQueue.enqueue", "condition": "the queue is full", "guarantee": "enqueue raises QueueFull"},
        {"claim": 1, "subject": "waiting_queue.WaitingQueue.enqueue", "condition": "the queue is full", "guarantee": "the size is unchanged"},
        {"claim": 2, "subject": "waiting_queue.WaitingQueue", "condition": "an item is enqueued", "guarantee": "the size is at most the capacity"},
    ]})
}

fn fidelity_reply(verdicts: &[&str]) -> Value {
    let judgements: Vec<Value> = verdicts
        .iter()
        .enumerate()
        .map(|(index, verdict)| json!({"obligation": index + 1, "verdict": verdict}))
        .collect();
    json!({"judgements": judgements, "claim_covered": true, "missing": ""})
}

fn checks_reply() -> Value {
    let enqueue_body = json!({"steps": [
        step("WaitingQueue.__init__", json!([1]), json!({"returns": null}), json!([])),
        step("WaitingQueue.enqueue", json!(["a"]), json!({"returns": null}), size(1)),
        step("WaitingQueue.enqueue", json!(["b"]), json!({"raises": "waiting_queue.QueueFull"}), size(1)),
    ]});
    let enqueue_control = json!({"steps": [
        step("WaitingQueue.__init__", json!([1]), json!({"returns": null}), json!([])),
        step("WaitingQueue.enqueue", json!(["a"]), json!({"returns": null}), json!([])),
        step("WaitingQueue.enqueue", json!(["b"]), json!({"returns": null}), json!([])),
    ]});
    let enqueue_witness = json!({"steps": [
        step("WaitingQueue.__init__", json!([1]), json!({"returns": null}), json!([])),
        step("WaitingQueue.enqueue", json!(["a"]), json!({"returns": null}), size(1)),
    ]});
    let capacity_body = json!({"steps": [
        step("WaitingQueue.__init__", json!([2]), json!({"returns": null}), json!([])),
        step("WaitingQueue.enqueue", json!(["a"]), json!({"returns": null}), size(1)),
    ]});
    let capacity_control = json!({"steps": [
        step("WaitingQueue.__init__", json!([2]), json!({"returns": null}), json!([])),
        step("WaitingQueue.enqueue", json!(["a"]), json!({"raises": "waiting_queue.QueueFull"}), json!([])),
    ]});
    let capacity_witness = json!({"steps": [
        step("WaitingQueue.__init__", json!([2]), json!({"returns": null}), json!([])),
        step("WaitingQueue.enqueue", json!(["a"]), json!({"returns": null}), json!([])),
    ]});
    json!({"checks": [
        {"obligation": 1, "body": enqueue_body, "failing_control": enqueue_control, "witness": enqueue_witness},
        {"obligation": 2, "body": capacity_body, "failing_control": capacity_control, "witness": capacity_witness},
    ]})
}

/// The first half of the happy path: the stated claim, then a budget stop before the inferred claim.
fn first_run_script(work: &Path) -> PathBuf {
    script(
        work,
        "first",
        vec![
            reply("claims-stated", 10_000, stated_reply()),
            budget_stop("claims-inferred"),
        ],
    )
}

/// The rest of the happy path, for the resumed run. The stated stage is not here: a resumed run must replay it.
fn resumed_run_script(work: &Path) -> PathBuf {
    script(
        work,
        "resumed",
        vec![
            reply("claims-inferred", 8_000, inferred_reply()),
            reply("edges", 2_000, edges_reply()),
            reply("obligations", 6_000, obligations_reply()),
            reply(
                "fidelity",
                3_000,
                fidelity_reply(&["part_of_claim", "stronger"]),
            ),
            reply("fidelity", 3_000, fidelity_reply(&["part_of_claim"])),
            reply("checks", 5_000, checks_reply()),
        ],
    )
}

fn state_string(sandbox: &Sandbox) -> String {
    sandbox.state.to_str().expect("utf-8 path").to_owned()
}

fn repo_string(sandbox: &Sandbox) -> String {
    sandbox.repo.to_str().expect("utf-8 path").to_owned()
}

fn build_args(sandbox: &Sandbox) -> Vec<String> {
    [
        "build",
        "--repo",
        &repo_string(sandbox),
        "--revision",
        &sandbox.revision,
        "--package",
        PACKAGE,
        "--state",
        &state_string(sandbox),
        "--target",
        TARGET,
        "--image",
        IMAGE,
        "--model",
        MODEL,
        "--max-dollars",
        "1",
        "--model-mode",
        "replay",
    ]
    .iter()
    .map(|word| (*word).to_owned())
    .collect()
}

/// The arguments of a check or a revision, with the flags that name the store, the repository and the package.
fn common_args(sandbox: &Sandbox, command: &str) -> Vec<String> {
    [
        command,
        "--repo",
        &repo_string(sandbox),
        "--package",
        PACKAGE,
        "--image",
        IMAGE,
        "--state",
        &state_string(sandbox),
        "--target",
        TARGET,
    ]
    .iter()
    .map(|word| (*word).to_owned())
    .collect()
}

fn owned(words: &[String]) -> Vec<&str> {
    words.iter().map(String::as_str).collect()
}

fn verify(sandbox: &Sandbox) -> Output {
    run(
        &[
            "verify",
            "--state",
            &state_string(sandbox),
            "--target",
            TARGET,
        ],
        None,
    )
}

fn object_files(sandbox: &Sandbox) -> Vec<PathBuf> {
    let objects = sandbox.state.join("targets").join(TARGET).join("objects");
    let mut files = Vec::new();
    for shard in fs::read_dir(objects).expect("objects") {
        for file in fs::read_dir(shard.expect("shard").path()).expect("shard files") {
            files.push(file.expect("file").path());
        }
    }
    files.sort();
    files
}

#[test]
fn build_stops_at_the_budget_and_resumes_to_a_network_and_the_loops_run_after_it() {
    let sandbox = sandbox();
    let first = first_run_script(&sandbox.work);
    let resumed = resumed_run_script(&sandbox.work);

    // The build stops at the budget before the inferred claim: exit 3, a resumable run, and one stderr line.
    let stopped = run(&owned(&build_args(&sandbox)), Some(&first));
    assert_eq!(
        stopped.status.code(),
        Some(3),
        "stderr: {}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    let report = stdout_json(&stopped);
    assert_eq!(report["format"], "hypertrial-cli/1");
    assert_eq!(report["command"], "build");
    assert_eq!(report["run"], "run-0001");
    assert!(report["network"].is_null());
    assert_eq!(report["stopped"]["stage"], "claims-inferred");
    assert!(
        report["stopped"]["reason"]
            .as_str()
            .expect("reason")
            .contains("budget")
    );
    assert_eq!(report["spent_usd"], "0.010000");
    assert_eq!(report["no_search"], false);
    let lines = stderr_lines(&stopped);
    assert_eq!(lines.len(), 1, "stderr: {lines:?}");
    assert!(
        lines[0].starts_with("stopped claims-inferred "),
        "{lines:?}"
    );
    assert!(lines[0].ends_with("--resume run-0001"), "{lines:?}");

    // The store is valid after a stopped build.
    let checked = verify(&sandbox);
    assert_eq!(checked.status.code(), Some(0));

    // The resumed build replays the stated stage from its index, runs the rest, and writes a network.
    let mut args = build_args(&sandbox);
    args.extend(["--resume".to_owned(), "run-0001".to_owned()]);
    let finished = run(&owned(&args), Some(&resumed));
    assert_eq!(
        finished.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&finished.stderr)
    );
    let report = stdout_json(&finished);
    assert_eq!(report["run"], "run-0001");
    assert!(report["stopped"].is_null());
    assert!(is_digest(&report["network"]), "{report}");
    // The stated stage was completed and is restored from its index, so no call is made for it: the script holds no
    // stated reply, and a call for it would stop the build.
    assert_eq!(report["calls"]["replayed"], 0);
    assert_eq!(report["spent_usd"], "0.037000");
    assert!(stderr_lines(&finished).is_empty());
    assert_eq!(verify(&sandbox).status.code(), Some(0));

    // Check runs every check of the network at its revision.
    let check_args = [
        common_args(&sandbox, "check"),
        vec!["--revision".to_owned(), sandbox.revision.clone()],
    ]
    .concat();
    let checked = run(&owned(&check_args), Some(&resumed));
    assert_eq!(
        checked.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let report = stdout_json(&checked);
    assert_eq!(report["command"], "check");
    assert_eq!(report["revision"], sandbox.revision.as_str());
    assert_eq!(report["check_runs"], 2);
    assert!(stderr_lines(&checked).is_empty());
    assert_eq!(verify(&sandbox).status.code(), Some(0));

    // A revision with no change runs nothing and writes nothing new: its report carries every claim.
    let noop = sandbox.work.join("noop");
    write_tree(&noop, &fixture_files());
    let noop_args = [
        common_args(&sandbox, "revise"),
        vec![
            "--base".to_owned(),
            sandbox.revision.clone(),
            "--change-dir".to_owned(),
            noop.to_str().expect("utf-8").to_owned(),
            "--max-dollars".to_owned(),
            "1".to_owned(),
        ],
    ]
    .concat();
    let unchanged = run(&owned(&noop_args), Some(&resumed));
    assert_eq!(
        unchanged.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&unchanged.stderr)
    );
    let report = stdout_json(&unchanged);
    assert_eq!(report["command"], "revise");
    assert_eq!(report["base"], sandbox.revision.as_str());
    assert_eq!(report["check_runs"], 0);
    assert_eq!(report["spent_usd"], "0.000000");
    assert!(stderr_lines(&unchanged).is_empty());

    // A changed directory with a seeded defect re-runs every check at its own revision.
    let defect = sandbox.work.join("defect");
    write_tree(&defect, &defective_files());
    let defect_args = [
        common_args(&sandbox, "revise"),
        vec![
            "--base".to_owned(),
            sandbox.revision.clone(),
            "--change-dir".to_owned(),
            defect.to_str().expect("utf-8").to_owned(),
            "--max-dollars".to_owned(),
            "1".to_owned(),
        ],
    ]
    .concat();
    let changed = run(&owned(&defect_args), Some(&resumed));
    assert_eq!(
        changed.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&changed.stderr)
    );
    let report = stdout_json(&changed);
    assert_eq!(report["base"], sandbox.revision.as_str());
    assert_eq!(report["check_runs"], 2);
    assert!(
        is_digest(&report["revision"]),
        "a directory change is revised at its snapshot digest: {report}"
    );
    assert!(stderr_lines(&changed).is_empty());
    assert_eq!(verify(&sandbox).status.code(), Some(0));

    // The same defect as a commit is revised at the commit's identifier.
    write_tree(&sandbox.repo, &defective_files());
    git(&sandbox.repo, &["add", "-A"]);
    git(
        &sandbox.repo,
        &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "defect"],
    );
    let defect_commit = git(&sandbox.repo, &["rev-parse", "HEAD"]);
    let commit_args = [
        common_args(&sandbox, "revise"),
        vec![
            "--base".to_owned(),
            sandbox.revision.clone(),
            "--change-commit".to_owned(),
            defect_commit.clone(),
            "--max-dollars".to_owned(),
            "1".to_owned(),
        ],
    ]
    .concat();
    let committed = run(&owned(&commit_args), Some(&resumed));
    assert_eq!(
        committed.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&committed.stderr)
    );
    let report = stdout_json(&committed);
    assert_eq!(report["revision"], defect_commit.as_str());
    assert_eq!(report["check_runs"], 2);
    assert_eq!(verify(&sandbox).status.code(), Some(0));

    // A store whose object is tampered with fails verify with exit 5 and one fault line per fault.
    let victim = object_files(&sandbox)[0].clone();
    fs::write(&victim, b"tampered").expect("tamper");
    let invalid = verify(&sandbox);
    assert_eq!(invalid.status.code(), Some(5));
    let report = stdout_json(&invalid);
    assert_eq!(report["ok"], false);
    // Faults come first, then notices. The notices here are objects and logs that no network names, which a re-run
    // leaves behind; they do not make the store invalid.
    let lines = stderr_lines(&invalid);
    let first_notice = lines
        .iter()
        .position(|line| line.starts_with("notice verify "));
    let last_fault = lines
        .iter()
        .rposition(|line| line.starts_with("fault verify "));
    assert!(last_fault.is_some(), "{lines:?}");
    assert!(
        first_notice.is_none_or(|notice| notice > last_fault.expect("a fault")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .all(|line| line.starts_with("fault verify ") || line.starts_with("notice verify ")),
        "{lines:?}"
    );
}

#[test]
fn usage_errors_exit_two_with_nothing_on_stdout() {
    let sandbox = sandbox();
    let cases: Vec<Vec<String>> = vec![
        vec!["build".to_owned()],
        {
            let mut args = build_args(&sandbox);
            args.extend(["--grow".to_owned()]);
            args
        },
        {
            let mut args = common_args(&sandbox, "revise");
            args.extend([
                "--base".to_owned(),
                sandbox.revision.clone(),
                "--change-dir".to_owned(),
                "/nowhere".to_owned(),
                "--change-commit".to_owned(),
                sandbox.revision.clone(),
                "--max-dollars".to_owned(),
                "1".to_owned(),
            ]);
            args
        },
        vec!["report".to_owned()],
        vec!["bogus".to_owned()],
    ];
    for args in cases {
        let output = run(&owned(&args), None);
        assert_eq!(output.status.code(), Some(2), "args {args:?}");
        assert!(output.stdout.is_empty(), "args {args:?}");
        let lines = stderr_lines(&output);
        assert_eq!(lines.len(), 1, "args {args:?}: {lines:?}");
        assert!(lines[0].starts_with("error: "), "args {args:?}: {lines:?}");
    }
    let reserved = run(&["report"], None);
    assert!(String::from_utf8_lossy(&reserved.stderr).contains("not built"));
}

#[test]
fn a_live_build_refuses_a_missing_budget_or_model_before_it_writes_anything() {
    let sandbox = sandbox();
    let mut args = build_args(&sandbox);
    let at = args
        .iter()
        .position(|word| word == "--max-dollars")
        .expect("flag");
    args[at + 1] = "0".to_owned();
    let mut live = args.clone();
    live.extend(["--model-mode".to_owned(), "live".to_owned()]);
    let output = run(&owned(&live), None);
    assert_eq!(
        output.status.code(),
        Some(2),
        "a zero budget is refused: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    assert!(
        !sandbox.state.exists(),
        "nothing is written before the arguments are checked"
    );
}

#[test]
fn check_on_a_missing_store_cannot_run_and_writes_nothing() {
    let sandbox = sandbox();
    let args = common_args(&sandbox, "check");
    let mut args = args;
    args.extend(["--revision".to_owned(), sandbox.revision.clone()]);
    let fake = first_run_script(&sandbox.work);
    let output = run(&owned(&args), Some(&fake));
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let lines = stderr_lines(&output);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("error: "), "{lines:?}");
    assert!(!sandbox.state.exists(), "a check on no store creates none");
}
