//! The request the program builds: a golden test of the whole encoded request for a workspace with every kind of entry, the
//! lists it carries, and a property test of the source-header rule. Nothing here sends a request.

use hypertrial_model::{OpenAiKey, OpenAiProvider, Provider, Request};
use hypertrial_one_shot::input::{self, Change, Input, Listed, build};
use proptest::prelude::*;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const FAKE_KEY: &str = "sk-FAKE-ONE-SHOT-REQUEST-KEY-0123456789";
const MODEL: &str = "gpt-6.1-terra";
const RECORDED: &str = "2026-12-24T10:00:00Z";
const PROMPT: &[u8] = b"Review this change for correctness.\n";

fn write(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
    fs::write(path, bytes).expect("a file");
}

/// A workspace with a changed, an added and a removed file, a link, a file that is not text, a lock file, a settings file,
/// a licence, a `.git` directory in each tree, and an entry at the top level that is not read.
fn golden_workspace() -> TempDir {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let root = dir.path();
    let ws = root.join("ws");
    write(&ws, "revision1/src/a.py", b"x = 1\n");
    write(&ws, "revision1/src/gone.py", b"gone = True\n");
    write(&ws, "revision1/docs/guide.md", b"# Guide\n");
    write(&ws, "revision1/uv.lock", b"version = 1\n");
    write(&ws, "revision1/LICENSE", b"MIT\n");
    write(&ws, "revision1/settings.toml", b"[tool]\n");
    write(&ws, "revision1/data.bin", &[0, 1, 2]);
    write(&ws, "revision1/.git/HEAD", b"ref: refs/heads/main\n");
    std::os::unix::fs::symlink("src/a.py", ws.join("revision1/link.md")).expect("a link");
    write(&ws, "change/src/a.py", b"x = 2\n");
    write(&ws, "change/src/new.py", b"new = 1\n");
    write(&ws, "change/docs/guide.md", b"# Guide\n");
    write(&ws, "change/uv.lock", b"version = 2\n");
    write(&ws, "change/LICENSE", b"MIT\n");
    write(&ws, "change/settings.toml", b"[tool]\nname = \"x\"\n");
    write(&ws, "change/data.bin", &[0, 1, 9]);
    write(&ws, "change/.git/HEAD", b"ref: refs/heads/other\n");
    std::os::unix::fs::symlink("src/a.py", ws.join("change/link.md")).expect("a link");
    write(
        &ws,
        "change.diff",
        b"--- a/src/a.py\n+++ b/src/a.py\n@@ -1 +1 @@\n-x = 1\n+x = 2\n",
    );
    write(&ws, "notes.txt", b"not read\n");
    write(root, "prompt.txt", PROMPT);
    dir
}

fn build_in(root: &Path, model: &str) -> Result<Input, String> {
    build(&root.join("ws"), PROMPT, model, RECORDED)
}

fn request_of(input: Input) -> Request {
    input.request.expect("the request is sent as written")
}

fn fake_provider() -> OpenAiProvider {
    let key = OpenAiKey::new(FAKE_KEY).expect("the fake key has the shape");
    OpenAiProvider::with_loopback_base_url_for_tests(key, "http://127.0.0.1:9")
        .expect("a loopback base URL, which is never called")
}

/// The request as the provider encodes it, with the fake key (which is not in the body).
fn encoded_body(request: &Request) -> String {
    let body = fake_provider()
        .encode(request)
        .expect("the request encodes");
    let value: Value = serde_json::from_slice(&body).expect("the body is JSON");
    serde_json::to_string_pretty(&value).expect("the body prints") + "\n"
}

/// Compares `actual` with the golden file `name`. With `ONE_SHOT_UPDATE_GOLDEN` set, it writes the file instead.
fn check_golden(name: &str, actual: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var_os("ONE_SHOT_UPDATE_GOLDEN").is_some() {
        fs::write(&path, actual).expect("the golden file");
        return;
    }
    let expected = fs::read_to_string(&path).expect("the golden file");
    assert_eq!(
        actual,
        expected,
        "the request differs from {}",
        path.display()
    );
}

fn listed(items: &[Listed]) -> Vec<(String, Option<u64>, Change)> {
    items
        .iter()
        .map(|item| (item.path.clone(), item.bytes, item.change))
        .collect()
}

#[test]
fn the_golden_request_holds_the_files_the_lists_and_the_paragraph_in_order() {
    let root = golden_workspace();
    let input = build_in(root.path(), MODEL).expect("a workspace the program reads");
    let summary = input.summary.clone();
    let request = request_of(input);
    check_golden("request.json", &encoded_body(&request));

    assert_eq!(summary.files_sent, 5);
    assert_eq!(summary.bytes_sent, 40);
    assert_eq!(summary.ignored, vec!["notes.txt".to_owned()]);
    assert_eq!(
        listed(&summary.not_shown),
        vec![
            ("change/LICENSE".to_owned(), Some(4), Change::Unchanged),
            ("change/data.bin".to_owned(), Some(3), Change::Changed),
            ("change/settings.toml".to_owned(), Some(18), Change::Changed),
            (
                "revision1/src/gone.py".to_owned(),
                Some(12),
                Change::Removed
            ),
            ("change/uv.lock".to_owned(), Some(12), Change::Changed),
        ]
    );
    assert_eq!(
        listed(&summary.links),
        vec![("change/link.md".to_owned(), None, Change::Unchanged)]
    );

    // The sources are the sent files only, in the order of the request: revision1 first, then the changed or new files of change.
    let sources: Vec<String> = request.messages[0]
        .parts
        .iter()
        .filter_map(|part| match part {
            hypertrial_model::Part::Source { source, .. } => match source {
                hypertrial_model::Included::Path(path) => Some(path.clone()),
                hypertrial_model::Included::Record(_) => None,
            },
            hypertrial_model::Part::Text(_) => None,
        })
        .collect();
    assert_eq!(
        sources,
        vec![
            "change.diff",
            "revision1/docs/guide.md",
            "revision1/src/a.py",
            "revision1/src/gone.py",
            "change/src/a.py",
            "change/src/new.py",
        ]
    );
    assert_eq!(request.max_output_tokens, 8_192);
    assert_eq!(request.recorded_at, RECORDED);
    assert_eq!(request.model.as_str(), MODEL);
}

#[test]
fn an_empty_file_is_listed_and_not_sent_because_the_gateway_refuses_an_empty_source() {
    let root = tempfile::tempdir().expect("a temporary directory");
    write(&root.path().join("ws"), "revision1/empty.py", b"");
    write(&root.path().join("ws"), "change/empty.py", b"");
    write(&root.path().join("ws"), "change.diff", b"");
    let input = build_in(root.path(), MODEL).expect("a readable workspace");
    assert_eq!(input.summary.files_sent, 0);
    assert_eq!(
        listed(&input.summary.not_shown),
        vec![("change/empty.py".to_owned(), Some(0), Change::Unchanged)]
    );
    assert!(input.request.is_ok());
}

#[test]
fn a_workspace_without_its_directories_is_a_usage_error() {
    let root = tempfile::tempdir().expect("a temporary directory");
    write(&root.path().join("ws"), "change.diff", b"");
    let Err(error) = build_in(root.path(), MODEL) else {
        panic!("a workspace with no revision1/ is a usage error");
    };
    assert!(error.contains("revision1/"), "{error}");
}

#[test]
fn a_prompt_that_is_not_utf8_is_not_sent_with_its_reason() {
    let root = golden_workspace();
    let input = build(&root.path().join("ws"), &[0xff, b'\n'], MODEL, RECORDED)
        .expect("a readable workspace");
    let reason = input.request.expect_err("not sent");
    assert!(reason.contains("UTF-8"), "{reason}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// A sent file is refused exactly when one of its lines starts with the gateway's source header, which the gateway does not
    /// escape. Every other content is sent.
    #[test]
    fn a_sent_file_is_refused_exactly_when_a_line_starts_with_the_source_header(
        content in prop_oneof![
            "[-a-z =\n]{1,80}",
            "[a-z \n]{0,10}--- source [a-z]{0,8}\n[a-z\n ]{0,20}",
        ],
    ) {
        let root = tempfile::tempdir().expect("a temporary directory");
        write(&root.path().join("ws"), "revision1/a.py", b"x = 1\n");
        write(&root.path().join("ws"), "change/a.py", content.as_bytes());
        write(&root.path().join("ws"), "change.diff", b"");
        let header = content.split('\n').any(|line| line.starts_with("--- source "));
        let built = build_in(root.path(), MODEL);
        prop_assert_eq!(built.is_err(), header);
    }
}

#[test]
fn only_the_engines_source_names_are_sent() {
    // The sent suffixes are the engine's own rule: names that end in .py, .md or .rst, and no others.
    assert!(input::is_sent_path("revision1/a.py"));
    assert!(input::is_sent_path("change/docs/x.md"));
    assert!(input::is_sent_path("change/x.rst"));
    assert!(!input::is_sent_path("change/settings.toml"));
    assert!(!input::is_sent_path("change/uv.lock"));
    assert!(!input::is_sent_path("change/x.MD"));
}

#[test]
fn an_empty_diff_is_not_a_source_and_the_lists_say_so() {
    let root = golden_workspace();
    write(&root.path().join("ws"), "change.diff", b"");
    let request = request_of(build_in(root.path(), MODEL).expect("a readable workspace"));
    let parts = &request.messages[0].parts;
    let sources: Vec<String> = parts
        .iter()
        .filter_map(|part| match part {
            hypertrial_model::Part::Source {
                source: hypertrial_model::Included::Path(path),
                ..
            } => Some(path.clone()),
            _ => None,
        })
        .collect();
    assert!(!sources.iter().any(|path| path == "change.diff"));
    let first = match &parts[0] {
        hypertrial_model::Part::Text(text) => text.clone(),
        hypertrial_model::Part::Source { .. } => panic!("the first part is the text"),
    };
    assert!(
        first.contains("Diff (change.diff): empty, so nothing changed"),
        "{first}"
    );
}

#[test]
fn the_request_text_holds_the_paragraph_and_the_lists_before_the_diff_and_the_files() {
    let root = golden_workspace();
    let request = request_of(build_in(root.path(), MODEL).expect("a readable workspace"));
    let parts = &request.messages[0].parts;
    let text = match &parts[0] {
        hypertrial_model::Part::Text(text) => text.clone(),
        hypertrial_model::Part::Source { .. } => panic!("the first part is the text"),
    };
    let paragraph = text.find("There are no file tools").expect("the paragraph");
    let lists = text.find("Listed as removed:").expect("the lists");
    assert!(paragraph < lists, "the lists follow the paragraph");
    assert!(
        text.starts_with("Review this change"),
        "the prompt is first"
    );
    assert!(
        matches!(parts[1], hypertrial_model::Part::Source { .. }),
        "the diff is the next source"
    );
}

#[test]
fn the_effort_the_output_names_is_the_effort_of_the_request_body() {
    let root = golden_workspace();
    let request = request_of(build_in(root.path(), MODEL).expect("a readable workspace"));
    let body: serde_json::Value =
        serde_json::from_slice(&fake_provider().encode(&request).expect("encodes")).expect("JSON");
    assert_eq!(
        body["reasoning"]["effort"],
        hypertrial_model::REASONING_EFFORT
    );
    assert_eq!(hypertrial_model::REASONING_EFFORT, "xhigh");
}
