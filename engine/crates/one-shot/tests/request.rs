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

fn listed(items: &[Listed]) -> Vec<(String, Option<u64>, Option<Change>)> {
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
    // Each side is named on its own: a revision1/ entry carries a mark only when it is removed, and an identical change/ entry is
    // not named. The removed file whose text was sent is in `removed`, not in `not_shown`.
    assert_eq!(
        listed(&summary.not_shown),
        vec![
            ("revision1/LICENSE".to_owned(), Some(4), None),
            ("revision1/data.bin".to_owned(), Some(3), None),
            ("change/data.bin".to_owned(), Some(3), Some(Change::Changed)),
            ("revision1/settings.toml".to_owned(), Some(7), None),
            (
                "change/settings.toml".to_owned(),
                Some(18),
                Some(Change::Changed)
            ),
            ("revision1/uv.lock".to_owned(), Some(12), None),
            ("change/uv.lock".to_owned(), Some(12), Some(Change::Changed)),
        ]
    );
    assert_eq!(
        listed(&summary.removed),
        vec![(
            "revision1/src/gone.py".to_owned(),
            Some(12),
            Some(Change::Removed)
        )]
    );
    assert_eq!(
        listed(&summary.links),
        vec![("revision1/link.md".to_owned(), None, None)]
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
    // The trees are identical, so the file is named once, on its revision1/ side, with no mark.
    assert_eq!(
        listed(&input.summary.not_shown),
        vec![("revision1/empty.py".to_owned(), Some(0), None)]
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
        write(&root.path().join("ws"), "change.diff", b"-x = 1\n+x = 2\n");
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
    // With an empty diff the two trees must be identical, so the lists say so.
    let root = tempfile::tempdir().expect("a temporary directory");
    write(&root.path().join("ws"), "revision1/a.py", b"x = 1\n");
    write(&root.path().join("ws"), "change/a.py", b"x = 1\n");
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
        first.contains("Diff (change.diff): empty, and the two trees are identical"),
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
    let paragraph = text
        .find("Where the text above says to read files with tools")
        .expect("the paragraph");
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

/// A workspace with the given `revision1/` and `change/` files, and a diff.
fn workspace(files: &[(&str, &[u8])], diff: &[u8]) -> TempDir {
    let root = tempfile::tempdir().expect("a temporary directory");
    for (relative, bytes) in files {
        write(&root.path().join("ws"), relative, bytes);
    }
    write(&root.path().join("ws"), "change.diff", diff);
    root
}

#[test]
fn an_old_file_that_is_empty_or_not_text_is_named_when_its_new_version_is_sent() {
    let root = workspace(
        &[
            ("revision1/pkg/__init__.py", b""),
            ("change/pkg/__init__.py", b"y = 1\n"),
            ("revision1/latin.py", &[0xe9, b'\n']),
            ("change/latin.py", b"e\n"),
        ],
        b"-x\n+y\n",
    );
    let input = build_in(root.path(), MODEL).expect("a readable workspace");
    assert_eq!(
        listed(&input.summary.not_shown),
        vec![
            ("revision1/latin.py".to_owned(), Some(2), None),
            ("revision1/pkg/__init__.py".to_owned(), Some(0), None),
        ]
    );
    assert_eq!(input.summary.files_sent, 2);
}

#[test]
fn a_link_that_becomes_a_file_or_the_reverse_is_named_on_the_side_where_it_was() {
    let root = tempfile::tempdir().expect("a temporary directory");
    let ws = root.path().join("ws");
    write(&ws, "revision1/a.py", b"x = 1\n");
    write(&ws, "change/a.py", b"x = 1\n");
    write(&ws, "change.diff", b"-\n+\n");
    std::os::unix::fs::symlink("a.py", ws.join("revision1/l.py")).expect("a link");
    write(&ws, "change/l.py", b"real = 1\n");
    write(&ws, "revision1/s.py", b"s = 1\n");
    std::os::unix::fs::symlink("a.py", ws.join("change/s.py")).expect("a link");
    let input = build_in(root.path(), MODEL).expect("a readable workspace");
    assert_eq!(
        listed(&input.summary.links),
        vec![
            ("revision1/l.py".to_owned(), None, None),
            ("change/s.py".to_owned(), None, Some(Change::Changed)),
        ]
    );
    assert!(input.summary.not_shown.is_empty());
}

#[test]
fn a_name_with_a_control_character_in_either_tree_is_a_usage_error() {
    for tree in ["revision1", "change"] {
        for name in ["n\nm.py", "n\r.md", "t\tx.py"] {
            let path = format!("{tree}/{name}");
            let root = workspace(
                &[
                    ("revision1/a.py", b"x = 1\n"),
                    ("change/a.py", b"x = 1\n"),
                    (path.as_str(), b"x = 1\n"),
                ],
                b"",
            );
            let Err(error) = build_in(root.path(), MODEL) else {
                panic!("a name with a control character in {tree}/ is a usage error");
            };
            assert!(error.contains("control character"), "{error}");
        }
    }
}

#[test]
fn a_link_for_the_diff_or_a_workspace_root_is_a_usage_error_and_never_followed() {
    let root = tempfile::tempdir().expect("a temporary directory");
    let ws = root.path().join("ws");
    write(&root.path().join("outside"), "x.txt", b"outside\n");
    write(&ws, "revision1/a.py", b"x = 1\n");
    write(&ws, "change/a.py", b"x = 1\n");
    write(&ws, "change.diff", b"");
    fs::remove_file(ws.join("change.diff")).expect("the diff");
    std::os::unix::fs::symlink(root.path().join("outside/x.txt"), ws.join("change.diff"))
        .expect("a link");
    let Err(error) = build_in(root.path(), MODEL) else {
        panic!("a link for change.diff is a usage error");
    };
    assert!(error.contains("change.diff"), "{error}");

    let root = workspace(&[("change/a.py", b"x = 1\n")], b"-\n+\n");
    let ws = root.path().join("ws");
    fs::create_dir_all(root.path().join("outside/revision1")).expect("a directory");
    fs::remove_dir_all(ws.join("revision1")).ok();
    std::os::unix::fs::symlink(root.path().join("outside/revision1"), ws.join("revision1"))
        .expect("a link");
    let Err(error) = build_in(root.path(), MODEL) else {
        panic!("a link for revision1/ is a usage error");
    };
    assert!(error.contains("revision1/"), "{error}");
}

#[test]
fn an_empty_diff_with_trees_that_differ_is_a_usage_error() {
    let root = workspace(
        &[("revision1/a.py", b"x = 1\n"), ("change/a.py", b"x = 2\n")],
        b"",
    );
    let Err(error) = build_in(root.path(), MODEL) else {
        panic!("an empty diff with differing trees is a usage error");
    };
    assert!(
        error.contains("the diff is empty but the trees differ"),
        "{error}"
    );
}

/// A property test of the listing: for 300 generated workspaces, the request's sources and its three lists, and the output's
/// lists, are exactly what the rules say. Each entry is named once, on its own side. An added file is marked added, a removed
/// file whose text was not sent is in the removed list, and no entry is in two lists.
mod listing_property {
    use hypertrial_model::{Included, Part};
    use hypertrial_one_shot::input::build;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Entry {
        File(Vec<u8>),
        Link(String),
    }

    type Tree = BTreeMap<String, Entry>;

    /// A small xorshift generator, so that the cases are the same on every run.
    struct Random(u64);

    impl Random {
        fn below(&mut self, bound: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) % bound
        }
    }

    const NAMES: [&str; 20] = [
        "a.py",
        "b.md",
        "c.rst",
        "s.toml",
        "uv.lock",
        "LICENSE",
        "UP.PY",
        "sp ace.py",
        "é.py",
        "d",
        "d/e.py",
        "d/f.toml",
        "x.py/y.py",
        "x.py",
        ".hid/h.py",
        ".git",
        "change.diff",
        "revision1/a.py",
        "pkg/__init__.py",
        "-.md",
    ];

    fn entry(random: &mut Random) -> Entry {
        match random.below(11) {
            0 | 1 => Entry::File(vec![]),
            2 => Entry::File(vec![0xff, b'\n']),
            3 | 4 => Entry::File(b"one\n".to_vec()),
            5 => Entry::File(b"two\n".to_vec()),
            6 => Entry::File(b"no newline".to_vec()),
            7 => Entry::File("caf\u{e9}\r\n- change/a.py (3 bytes)\n".as_bytes().to_vec()),
            8 => Entry::Link("a.py".to_owned()),
            9 => Entry::Link("b.md".to_owned()),
            _ => Entry::Link("/etc/hosts".to_owned()),
        }
    }

    /// Adds `entry` at `name` unless a path would be both a file and a directory.
    fn put(tree: &mut Tree, name: &str, entry: Entry) {
        if tree
            .keys()
            .any(|key| key.starts_with(&format!("{name}/")) || name.starts_with(&format!("{key}/")))
        {
            return;
        }
        tree.insert(name.to_owned(), entry);
    }

    fn write(root: &Path, tree: &Tree, git: bool) {
        fs::create_dir_all(root).expect("a directory");
        if git && !tree.contains_key(".git") {
            fs::create_dir_all(root.join(".git")).expect("a directory");
            fs::write(root.join(".git/x.py"), "GITSECRET").expect("a file");
        }
        for (name, entry) in tree {
            let path = root.join(name);
            fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
            match entry {
                Entry::File(bytes) => fs::write(path, bytes).expect("a file"),
                Entry::Link(target) => symlink(target, path).expect("a link"),
            }
        }
    }

    /// Whether the gateway would send this entry: a non-empty UTF-8 file with a sent name.
    fn sent(name: &str, entry: &Entry) -> bool {
        matches!(entry, Entry::File(bytes) if !bytes.is_empty() && std::str::from_utf8(bytes).is_ok())
            && (name.ends_with(".py") || name.ends_with(".md") || name.ends_with(".rst"))
    }

    #[test]
    fn every_entry_is_named_once_on_its_side_for_300_workspaces() {
        for seed in 1..=300_u64 {
            let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            for _ in 0..5 {
                random.below(2);
            }
            let (mut before, mut after) = (Tree::new(), Tree::new());
            for name in NAMES {
                match random.below(7) {
                    0 => {}
                    1 => {
                        let e = entry(&mut random);
                        put(&mut before, name, e);
                    }
                    2 => {
                        let e = entry(&mut random);
                        put(&mut after, name, e);
                    }
                    3 => {
                        let e = entry(&mut random);
                        put(&mut before, name, e.clone());
                        put(&mut after, name, e);
                    }
                    _ => {
                        let e = entry(&mut random);
                        put(&mut before, name, e);
                        let e = entry(&mut random);
                        put(&mut after, name, e);
                    }
                }
            }
            if random.below(12) == 0 {
                after = before.clone();
            }
            let dir = tempfile::tempdir().expect("a temporary directory");
            let ws = dir.path();
            write(&ws.join("revision1"), &before, random.below(2) == 0);
            write(&ws.join("change"), &after, random.below(2) == 0);
            let diff = if random.below(6) == 0 { "" } else { "-x\n+y\n" };
            fs::write(ws.join("change.diff"), diff).expect("the diff");

            let built = build(ws, b"PROMPT", "gpt-6.1-terra", "2026-12-24T10:00:00Z");
            if diff.is_empty() && before != after {
                assert!(
                    built.is_err(),
                    "seed {seed}: an empty diff with differing trees is refused"
                );
                continue;
            }
            let input = built.unwrap_or_else(|error| panic!("seed {seed}: {error}"));
            let request = input.request.expect("the request is built");
            request.validate().expect("the request is valid");

            // The expected sources, and the expected lines of each list.
            let mut sources: Vec<(String, String)> = Vec::new();
            let (mut removed, mut not_shown, mut links) = (Vec::new(), Vec::new(), Vec::new());
            if !diff.is_empty() {
                sources.push(("change.diff".to_owned(), diff.to_owned()));
            }
            for (side, tree, other) in [("revision1", &before, &after), ("change", &after, &before)]
            {
                for (name, entry) in tree {
                    let same = other.get(name) == Some(entry);
                    if side == "change" && same {
                        continue;
                    }
                    let mark = match (side, other.contains_key(name)) {
                        ("revision1", false) => ", removed",
                        ("revision1", true) => "",
                        (_, true) => ", changed",
                        (_, false) => ", added",
                    };
                    let path = format!("{side}/{name}");
                    match entry {
                        Entry::Link(_) => {
                            links.push(format!("- {path} (symbolic link, not followed{mark})"));
                        }
                        Entry::File(bytes) => {
                            let line = format!("- {path} ({} bytes{mark})", bytes.len());
                            if sent(name, entry) {
                                let text = String::from_utf8(bytes.clone()).expect("UTF-8");
                                sources.push((path, text));
                                if mark == ", removed" {
                                    removed.push(line);
                                }
                            } else if mark == ", removed" {
                                removed.push(line);
                            } else {
                                not_shown.push(line);
                            }
                        }
                    }
                }
            }

            let parts = &request.messages[0].parts;
            let Part::Text(text) = &parts[0] else {
                panic!("seed {seed}: the first part is the text");
            };
            let got: Vec<(String, String)> = parts[1..]
                .iter()
                .map(|part| match part {
                    Part::Source {
                        source: Included::Path(path),
                        bytes,
                    } => (path.clone(), bytes.clone()),
                    _ => panic!("seed {seed}: a source is a path"),
                })
                .collect();
            assert_eq!(got, sources, "seed {seed}: the sources");

            // Each list of the text: its lines, sorted, against the expected lines.
            let section = |title: &str| -> Vec<String> {
                let start = text.find(title).expect("the list") + title.len() + 1;
                let body = &text[start..];
                let lines: Vec<String> = body[..body.find("\n\n").expect("the list ends")]
                    .lines()
                    .map(str::to_owned)
                    .collect();
                let mut lines: Vec<String> = if lines == ["- none"] { vec![] } else { lines };
                lines.sort();
                lines
            };
            for (title, mut want) in [
                ("Listed as removed:", removed.clone()),
                ("Listed as not shown:", not_shown.clone()),
                ("Listed as links, not followed:", links.clone()),
            ] {
                want.sort();
                assert_eq!(section(title), want, "seed {seed}: {title}");
            }
            assert!(
                !request.messages[0].content().contains("GITSECRET"),
                "seed {seed}"
            );
            assert_eq!(
                text.contains("the two trees are identical"),
                diff.is_empty(),
                "seed {seed}: the identical-trees line"
            );

            // The output's lists: each entry once, the removed files whose text was sent in `removed` only.
            let summary = &input.summary;
            let all: Vec<&String> = summary
                .not_shown
                .iter()
                .chain(&summary.removed)
                .chain(&summary.links)
                .map(|item| &item.path)
                .collect();
            let unique: BTreeSet<&&String> = all.iter().collect();
            assert_eq!(
                unique.len(),
                all.len(),
                "seed {seed}: an entry is in two lists"
            );
            assert_eq!(
                all.len(),
                removed.len() + not_shown.len() + links.len(),
                "seed {seed}: the output lists hold every entry the text lists"
            );
            let sent_paths: BTreeSet<&String> = sources.iter().map(|(path, _)| path).collect();
            assert!(
                summary
                    .removed
                    .iter()
                    .all(|item| sent_paths.contains(&item.path)),
                "seed {seed}: a removed entry in `removed` has its text sent"
            );
            assert!(
                summary
                    .not_shown
                    .iter()
                    .chain(&summary.links)
                    .all(|item| !sent_paths.contains(&item.path)),
                "seed {seed}: an entry not sent is not a source"
            );
        }
    }
}
