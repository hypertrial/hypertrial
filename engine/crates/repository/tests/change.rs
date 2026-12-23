//! Applying a change to a pinned snapshot: file and symbol differences, renames, faults and determinism.

mod common;

use common::{DEMO_CORE, TestRepo, demo_files, snapshot_of, write};
use hypertrial_contracts::{RelPath, Symbol};
use hypertrial_repository::{
    Change, ChangeSource, FileChange, OutsideChange, Python, RepositoryError, Snapshot,
    SymbolChange, SymbolChangeKind, apply_change, code_changed_outside_definitions,
};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn rel(text: &str) -> RelPath {
    RelPath::new(text).expect("a valid path in the test")
}

fn symbol(text: &str) -> Symbol {
    Symbol::new(text).expect("a valid symbol in the test")
}

fn change(path: &str, symbol_name: &str, kind: SymbolChangeKind) -> SymbolChange {
    SymbolChange {
        symbol: symbol(symbol_name),
        kind,
        path: rel(path),
        fault: None,
    }
}

/// Writes `files` into a fresh changed-tree folder under `dir`, replacing the one it made before.
fn changed_tree(dir: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = dir.join(name);
    let _ = fs::remove_dir_all(&root);
    fs::create_dir(&root).expect("changed dir");
    for (path, content) in files {
        write(&root, path, content);
    }
    root
}

/// Applies the change `files` to the demo base, with the changed tree in a folder beside the base.
fn apply_demo(files: &[(&str, &str)]) -> (TempDir, Snapshot, Change) {
    let (dir, base) = snapshot_of(&demo_files());
    let source = changed_tree(dir.path(), "changed-src", files);
    let out = dir.path().join("changed-out");
    let result = apply_change(&base, ChangeSource::Directory(&source), &out, &[&Python])
        .expect("the change applies");
    (dir, base, result)
}

/// The demo package with `edit` applied to one file's text.
fn demo_with(path: &str, edit: impl Fn(&str) -> String) -> Vec<(String, String)> {
    demo_files()
        .into_iter()
        .map(|(name, text)| {
            let text = if name == path {
                edit(text)
            } else {
                text.to_owned()
            };
            (name.to_owned(), text)
        })
        .collect()
}

fn as_refs(files: &[(String, String)]) -> Vec<(&str, &str)> {
    files
        .iter()
        .map(|(name, text)| (name.as_str(), text.as_str()))
        .collect()
}

#[test]
fn an_identical_tree_yields_an_empty_change() {
    let (_dir, base, result) = apply_demo(&demo_files());
    assert!(result.is_empty(), "{result:?}");
    assert!(result.files.is_empty());
    assert!(result.symbols.is_empty());
    assert_eq!(result.changed.digest(), base.digest());
}

#[test]
fn a_body_change_is_one_modified_file_and_one_changed_symbol() {
    let files = demo_with("src/demo/core.py", |text| {
        text.replace("return self.sides\n", "return self.sides + 0\n")
    });
    let (_dir, _base, result) = apply_demo(&as_refs(&files));
    assert_eq!(
        result.files,
        vec![FileChange::Modified(rel("src/demo/core.py"))]
    );
    assert_eq!(
        result.symbols,
        vec![change(
            "src/demo/core.py",
            "demo.core.Shape.count",
            SymbolChangeKind::BodyChanged
        )]
    );
}

#[test]
fn moving_lines_without_changing_a_body_is_not_a_symbol_change() {
    let files = demo_with("src/demo/core.py", |text| {
        format!("# a new first line\n{text}")
    });
    let (_dir, _base, result) = apply_demo(&as_refs(&files));
    assert_eq!(
        result.files,
        vec![FileChange::Modified(rel("src/demo/core.py"))]
    );
    assert!(result.symbols.is_empty(), "{:?}", result.symbols);
}

#[test]
fn a_renamed_method_is_a_removed_symbol_and_an_added_one() {
    let files = demo_with("src/demo/core.py", |text| {
        text.replace("def count(self)", "def size(self)")
    });
    let (_dir, _base, result) = apply_demo(&as_refs(&files));
    assert_eq!(
        result.symbols,
        vec![
            change(
                "src/demo/core.py",
                "demo.core.Shape.count",
                SymbolChangeKind::Removed
            ),
            change(
                "src/demo/core.py",
                "demo.core.Shape.size",
                SymbolChangeKind::Added
            ),
        ]
    );
}

#[test]
fn a_renamed_file_with_the_same_bytes_is_one_rename() {
    let mut files: Vec<(String, String)> = demo_files()
        .into_iter()
        .map(|(name, text)| (name.to_owned(), text.to_owned()))
        .collect();
    for (name, _) in &mut files {
        if name == "src/demo/util.py" {
            *name = "src/demo/helpers.py".to_owned();
        }
    }
    let (_dir, _base, result) = apply_demo(&as_refs(&files));
    assert_eq!(
        result.files,
        vec![FileChange::Renamed {
            from: rel("src/demo/util.py"),
            to: rel("src/demo/helpers.py"),
        }]
    );
    // The package's `from .util import helper as tidy` now names a module that is gone, so the alias changed too.
    assert_eq!(
        result.symbols,
        vec![
            change(
                "src/demo/helpers.py",
                "demo.helpers.helper",
                SymbolChangeKind::Added
            ),
            change(
                "src/demo/__init__.py",
                "demo.tidy",
                SymbolChangeKind::BodyChanged
            ),
            change(
                "src/demo/util.py",
                "demo.util.helper",
                SymbolChangeKind::Removed
            ),
        ]
    );
}

#[test]
fn an_added_file_adds_its_symbols() {
    let mut files = demo_files();
    files.push(("src/demo/extra.py", "def run():\n    return 1\n"));
    let (_dir, _base, result) = apply_demo(&files);
    assert_eq!(
        result.files,
        vec![FileChange::Added(rel("src/demo/extra.py"))]
    );
    assert_eq!(
        result.symbols,
        vec![change(
            "src/demo/extra.py",
            "demo.extra.run",
            SymbolChangeKind::Added
        )]
    );
}

#[test]
fn a_removed_file_removes_its_symbols() {
    let files: Vec<(&str, &str)> = demo_files()
        .into_iter()
        .filter(|(name, _)| *name != "src/demo/util.py")
        .collect();
    let (_dir, _base, result) = apply_demo(&files);
    assert_eq!(
        result.files,
        vec![FileChange::Removed(rel("src/demo/util.py"))]
    );
    assert_eq!(
        result.symbols,
        vec![
            change(
                "src/demo/__init__.py",
                "demo.tidy",
                SymbolChangeKind::BodyChanged
            ),
            change(
                "src/demo/util.py",
                "demo.util.helper",
                SymbolChangeKind::Removed
            ),
        ]
    );
}

#[test]
fn a_non_python_file_change_is_a_file_change_only() {
    let files = demo_with("README.md", |_| "# Demo, revised\n".to_owned());
    let (_dir, _base, result) = apply_demo(&as_refs(&files));
    assert_eq!(result.files, vec![FileChange::Modified(rel("README.md"))]);
    assert!(result.symbols.is_empty());
}

#[test]
fn a_file_that_stops_parsing_makes_its_symbols_unknown_not_removed() {
    let files = demo_with("src/demo/util.py", |_| "def helper(:\n".to_owned());
    let (_dir, _base, result) = apply_demo(&as_refs(&files));
    assert_eq!(
        result.files,
        vec![FileChange::Modified(rel("src/demo/util.py"))]
    );
    let util_faults: Vec<_> = result
        .changed_faults
        .iter()
        .filter(|f| f.path.as_str() == "src/demo/util.py")
        .collect();
    assert_eq!(util_faults.len(), 1, "{:?}", result.changed_faults);
    // The helper's own fate is unknown. The alias that names it is compared as usual, and changed.
    assert_eq!(result.symbols.len(), 2, "{:?}", result.symbols);
    let helper = result
        .symbols
        .iter()
        .find(|s| s.symbol.as_str() == "demo.util.helper")
        .expect("the helper is listed");
    assert_eq!(helper.kind, SymbolChangeKind::Unknown);
    assert_eq!(helper.path.as_str(), "src/demo/util.py");
    assert!(helper.fault.is_some(), "an unknown symbol names its fault");
    assert!(
        result.symbols.iter().any(|s| {
            s.symbol.as_str() == "demo.tidy" && s.kind == SymbolChangeKind::BodyChanged
        })
    );
}

#[test]
fn a_file_that_was_broken_and_is_fixed_is_reported_as_a_base_fault() {
    let files = demo_with("src/demo/broken.py", |_| {
        "def oops():\n    pass\n".to_owned()
    });
    let (_dir, _base, result) = apply_demo(&as_refs(&files));
    assert_eq!(result.base_faults.len(), 1);
    assert_eq!(result.base_faults[0].path.as_str(), "src/demo/broken.py");
    assert!(result.changed_faults.is_empty());
    assert_eq!(
        result.files,
        vec![FileChange::Modified(rel("src/demo/broken.py"))]
    );
    // The file faulted before and defines `oops` now. The base could not say what `oops` was, so it is unknown.
    assert_eq!(result.symbols.len(), 1, "{:?}", result.symbols);
    assert_eq!(result.symbols[0].symbol.as_str(), "demo.broken.oops");
    assert_eq!(result.symbols[0].kind, SymbolChangeKind::Unknown);
    assert!(result.symbols[0].fault.is_some());
}

#[test]
fn a_changed_tree_with_git_metadata_is_refused() {
    let (dir, base) = snapshot_of(&demo_files());
    let source = changed_tree(dir.path(), "changed-src", &demo_files());
    fs::create_dir(source.join(".git")).expect("dir");
    let error = apply_change(
        &base,
        ChangeSource::Directory(&source),
        &dir.path().join("changed-out"),
        &[&Python],
    )
    .expect_err("a .git entry is refused");
    assert!(
        matches!(error, RepositoryError::GitMetadata { .. }),
        "{error}"
    );
}

#[test]
fn the_changed_output_may_not_overlap_the_base() {
    let (dir, base) = snapshot_of(&demo_files());
    let source = changed_tree(dir.path(), "changed-src", &demo_files());
    let error = apply_change(
        &base,
        ChangeSource::Directory(&source),
        &base.root().join("inside"),
        &[&Python],
    )
    .expect_err("the output must not be inside the base");
    assert!(
        matches!(error, RepositoryError::OutputOverlaps { .. }),
        "{error}"
    );
}

#[test]
fn applying_the_same_change_twice_gives_the_same_result() {
    let files = demo_with("src/demo/core.py", |text| {
        text.replace("return self.sides\n", "return self.sides + 0\n")
    });
    let (dir, base) = snapshot_of(&demo_files());
    let source = changed_tree(dir.path(), "changed-src", &as_refs(&files));
    let first = apply_change(
        &base,
        ChangeSource::Directory(&source),
        &dir.path().join("first"),
        &[&Python],
    )
    .expect("applies");
    let second = apply_change(
        &base,
        ChangeSource::Directory(&source),
        &dir.path().join("second"),
        &[&Python],
    )
    .expect("applies");
    assert_eq!(first.files, second.files);
    assert_eq!(first.symbols, second.symbols);
    assert_eq!(first.changed.digest(), second.changed.digest());
}

#[test]
fn a_commit_is_applied_like_a_directory() {
    let repo = TestRepo::new();
    for (path, content) in demo_files() {
        repo.write(path, content);
    }
    let first = repo.commit("revision 1");
    let opened = repo.open();
    let base_out = repo.dir.path().join("base");
    let base = opened
        .export(&opened.pin(&first).expect("pins"), &base_out)
        .expect("exports");

    repo.write(
        "src/demo/core.py",
        &DEMO_CORE.replace("return self.sides\n", "return self.sides + 0\n"),
    );
    let second = repo.commit("revision 2");
    let result = apply_change(
        &base,
        ChangeSource::Commit {
            repository: &opened,
            revision: &second,
        },
        &repo.dir.path().join("changed"),
        &[&Python],
    )
    .expect("applies");
    assert_eq!(
        result.symbols,
        vec![change(
            "src/demo/core.py",
            "demo.core.Shape.count",
            SymbolChangeKind::BodyChanged
        )]
    );
    assert_eq!(
        result.changed.origin(),
        &hypertrial_repository::Origin::Commit(opened.pin(&second).expect("pins"))
    );
}

#[test]
fn a_commit_change_must_name_a_full_hash() {
    let repo = TestRepo::new();
    for (path, content) in demo_files() {
        repo.write(path, content);
    }
    let first = repo.commit("revision 1");
    let opened = repo.open();
    let base = opened
        .export(
            &opened.pin(&first).expect("pins"),
            &repo.dir.path().join("base"),
        )
        .expect("exports");
    let error = apply_change(
        &base,
        ChangeSource::Commit {
            repository: &opened,
            revision: "HEAD",
        },
        &repo.dir.path().join("changed"),
        &[&Python],
    )
    .expect_err("HEAD is not a full hash");
    assert!(
        matches!(error, RepositoryError::NotAFullRevision { .. }),
        "{error}"
    );
}

/// Applies `changed` to a base made of exactly `base` files, and returns the change.
fn apply_pair(base: &[(&str, &str)], changed: &[(&str, &str)]) -> Change {
    let (dir, base_snapshot) = snapshot_of(base);
    let source = changed_tree(dir.path(), "changed-src", changed);
    let out = dir.path().join("changed-out");
    apply_change(
        &base_snapshot,
        ChangeSource::Directory(&source),
        &out,
        &[&Python],
    )
    .expect("the change applies")
}

const CLASS_BASE: &str = "class A:\n    x = 1\n\n    def m(self):\n        return 1\n";

#[test]
fn blank_lines_and_comments_in_a_class_body_are_not_a_class_change() {
    let changed =
        "class A:\n    # a note\n    x = 1\n\n\n    def m(self):\n        return 1  # same\n";
    let result = apply_pair(
        &[("src/demo/a.py", CLASS_BASE)],
        &[("src/demo/a.py", changed)],
    );
    assert_eq!(
        result.files,
        vec![FileChange::Modified(rel("src/demo/a.py"))],
        "the bytes differ"
    );
    assert!(result.symbols.is_empty(), "{:?}", result.symbols);
}

#[test]
fn adding_a_method_marks_the_method_added_and_not_the_class() {
    let changed = "class A:\n    x = 1\n\n    def m(self):\n        return 1\n\n    def n(self):\n        return 2\n";
    let result = apply_pair(
        &[("src/demo/a.py", CLASS_BASE)],
        &[("src/demo/a.py", changed)],
    );
    assert_eq!(
        result.symbols,
        vec![change(
            "src/demo/a.py",
            "demo.a.A.n",
            SymbolChangeKind::Added
        )]
    );
}

#[test]
fn a_comment_only_edit_inside_a_function_is_not_a_change() {
    let base = "def f():\n    \"\"\"Doc.\"\"\"\n    return 1\n";
    let changed = "def f():\n    \"\"\"Doc.\"\"\"\n    # the answer\n\n    return 1  # one\n";
    let result = apply_pair(&[("src/demo/a.py", base)], &[("src/demo/a.py", changed)]);
    assert!(result.symbols.is_empty(), "{:?}", result.symbols);
}

#[test]
fn a_docstring_edit_inside_a_function_is_a_body_change() {
    let base = "def f():\n    \"\"\"Doc.\"\"\"\n    return 1\n";
    let changed = "def f():\n    \"\"\"Doc, revised.\"\"\"\n    return 1\n";
    let result = apply_pair(&[("src/demo/a.py", base)], &[("src/demo/a.py", changed)]);
    assert_eq!(
        result.symbols,
        vec![change(
            "src/demo/a.py",
            "demo.a.f",
            SymbolChangeKind::BodyChanged
        )]
    );
}

#[test]
fn re_indenting_and_wrapping_inside_brackets_are_not_changes() {
    let base = "def f():\n    x = [\n        1,\n        2,\n    ]\n    return x\n";
    let changed = "def f():\n  x = [1,\n    2,]\n  return x\n";
    let result = apply_pair(&[("src/demo/a.py", base)], &[("src/demo/a.py", changed)]);
    assert!(result.symbols.is_empty(), "{:?}", result.symbols);
}

#[test]
fn moving_a_function_above_a_block_is_not_a_change() {
    let base = "if flag:\n    x = 1\n\ndef g():\n    return 3\n";
    let changed = "def g():\n    return 3\n\nif flag:\n    x = 1\n";
    let result = apply_pair(&[("src/demo/a.py", base)], &[("src/demo/a.py", changed)]);
    assert_eq!(
        result.files,
        vec![FileChange::Modified(rel("src/demo/a.py"))],
        "the bytes differ"
    );
    assert!(result.symbols.is_empty(), "{:?}", result.symbols);
}

#[test]
fn moving_a_method_within_its_class_is_not_a_change() {
    let base =
        "class A:\n    def m1(self):\n        return 1\n\n    def m2(self):\n        return 2\n";
    let changed =
        "class A:\n    def m2(self):\n        return 2\n\n    def m1(self):\n        return 1\n";
    let result = apply_pair(&[("src/demo/a.py", base)], &[("src/demo/a.py", changed)]);
    assert!(result.symbols.is_empty(), "{:?}", result.symbols);
}

#[test]
fn reordering_two_functions_is_not_a_change() {
    let base = "def f():\n    return 1\n\ndef g():\n    return 2\n";
    let changed = "def g():\n    return 2\n\ndef f():\n    return 1\n";
    let result = apply_pair(&[("src/demo/a.py", base)], &[("src/demo/a.py", changed)]);
    assert!(result.symbols.is_empty(), "{:?}", result.symbols);
}

#[test]
fn a_docstring_on_an_enclosing_method_does_not_change_its_nested_function() {
    let base = "class W:\n    def method(self):\n        def nested():\n            return 1\n\n        return nested\n";
    let changed = "class W:\n    def method(self):\n        \"\"\"Added.\"\"\"\n        def nested():\n            return 1\n\n        return nested\n";
    let result = apply_pair(&[("src/demo/a.py", base)], &[("src/demo/a.py", changed)]);
    assert_eq!(
        result.symbols,
        vec![change(
            "src/demo/a.py",
            "demo.a.W.method",
            SymbolChangeKind::BodyChanged
        )],
        "only the method changed"
    );
}

/// Every code change outside definitions or outside a class's members, between a base of `base` files and a changed tree of
/// `changed` files.
fn outside_of(base: &[(&str, &str)], changed: &[(&str, &str)]) -> Vec<OutsideChange> {
    let (dir, base_snapshot) = snapshot_of(base);
    let source = changed_tree(dir.path(), "changed-src", changed);
    let changed_snapshot = Snapshot::copy_directory(&source, &dir.path().join("changed-out"))
        .expect("the changed tree copies");
    code_changed_outside_definitions(&base_snapshot, &changed_snapshot, &[&Python])
        .expect("the comparison runs")
}

/// The files whose code outside every definition differs.
fn outside_changes(base: &[(&str, &str)], changed: &[(&str, &str)]) -> Vec<RelPath> {
    outside_of(base, changed)
        .into_iter()
        .filter(|change| change.class.is_none())
        .map(|change| change.path)
        .collect()
}

const MODULE_BASE: &str = "LIMIT = 3\n\n\ndef f():\n    return LIMIT\n";

#[test]
fn a_comment_or_layout_outside_every_definition_is_not_a_code_change() {
    let changed = "# a note\nLIMIT = 3\n\n\n\ndef f():\n    return LIMIT  # same\n";
    let found = outside_changes(
        &[("src/demo/a.py", MODULE_BASE)],
        &[("src/demo/a.py", changed)],
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_changed_constant_outside_every_definition_is_a_code_change() {
    let changed = "LIMIT = 4\n\n\ndef f():\n    return LIMIT\n";
    let found = outside_changes(
        &[("src/demo/a.py", MODULE_BASE)],
        &[("src/demo/a.py", changed)],
    );
    assert_eq!(found, vec![rel("src/demo/a.py")]);
}

#[test]
fn a_class_held_by_one_side_only_is_not_a_code_change_outside_its_members() {
    // The change removes `Gone` and adds `Added`: each is a change of the class's symbol, not of the code outside a class.
    let base = "class Gone:\n    LIMIT = 1\n\n\nclass Kept:\n    LIMIT = 1\n";
    let changed = "class Kept:\n    LIMIT = 1\n\n\nclass Added:\n    LIMIT = 2\n";
    let found = outside_of(&[("src/demo/a.py", base)], &[("src/demo/a.py", changed)]);
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_changed_import_outside_every_definition_is_a_code_change() {
    let base = "import os\n\n\ndef f():\n    return 1\n";
    let changed = "import sys\n\n\ndef f():\n    return 1\n";
    let found = outside_changes(&[("src/demo/a.py", base)], &[("src/demo/a.py", changed)]);
    assert_eq!(found, vec![rel("src/demo/a.py")]);
}

#[test]
fn a_change_inside_a_definition_is_not_a_code_change_outside_it() {
    let changed = "LIMIT = 3\n\n\ndef f():\n    return 2\n";
    let found = outside_changes(
        &[("src/demo/a.py", MODULE_BASE)],
        &[("src/demo/a.py", changed)],
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn only_the_file_whose_code_outside_definitions_changed_is_listed() {
    let found = outside_changes(
        &[
            ("src/demo/a.py", MODULE_BASE),
            ("src/demo/b.py", MODULE_BASE),
            ("README.md", "# Demo\n"),
        ],
        &[
            (
                "src/demo/a.py",
                "LIMIT = 4\n\n\ndef f():\n    return LIMIT\n",
            ),
            ("src/demo/b.py", "LIMIT = 3\n\n\ndef f():\n    return 2\n"),
            ("README.md", "# Demo, changed\n"),
        ],
    );
    assert_eq!(found, vec![rel("src/demo/a.py")]);
}

#[test]
fn a_file_that_does_not_parse_on_one_side_is_listed_since_its_code_cannot_be_compared() {
    let found = outside_changes(
        &[("src/demo/a.py", MODULE_BASE)],
        &[("src/demo/a.py", "def f(:\n    return 1\n")],
    );
    assert_eq!(found, vec![rel("src/demo/a.py")]);
}

#[test]
fn an_added_or_removed_code_file_is_not_judged_here() {
    let found = outside_changes(
        &[("src/demo/a.py", MODULE_BASE)],
        &[("src/demo/c.py", "LIMIT = 9\n")],
    );
    assert!(found.is_empty(), "{found:?}");
}

const QUEUE_BASE: &str =
    "class Queue(Base):\n    LIMIT = 3\n\n    def size(self):\n        return 1\n";

#[test]
fn a_class_constant_changed_outside_its_members_is_a_change_of_that_class() {
    let changed = "class Queue(Base):\n    LIMIT = 4\n\n    def size(self):\n        return 1\n";
    let found = outside_of(
        &[("src/demo/a.py", QUEUE_BASE)],
        &[("src/demo/a.py", changed)],
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].path, rel("src/demo/a.py"));
    assert_eq!(found[0].class, Some(symbol("demo.a.Queue")));
}

#[test]
fn a_changed_base_or_decorator_of_a_class_is_a_change_of_that_class() {
    let changed =
        "@final\nclass Queue(Other):\n    LIMIT = 3\n\n    def size(self):\n        return 1\n";
    let found = outside_of(
        &[("src/demo/a.py", QUEUE_BASE)],
        &[("src/demo/a.py", changed)],
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].class, Some(symbol("demo.a.Queue")));
}

#[test]
fn a_change_inside_a_method_or_a_comment_in_a_class_body_is_not_a_class_change() {
    let method = "class Queue(Base):\n    LIMIT = 3\n\n    def size(self):\n        return 2\n";
    let comment = "class Queue(Base):\n    # a note\n    LIMIT = 3\n\n    def size(self):\n        return 1\n";
    for changed in [method, comment] {
        let found = outside_of(
            &[("src/demo/a.py", QUEUE_BASE)],
            &[("src/demo/a.py", changed)],
        );
        assert!(found.is_empty(), "{changed:?} gave {found:?}");
    }
}

#[test]
fn a_token_that_moves_out_of_a_block_is_a_code_change_though_the_same_tokens_remain() {
    let base = "if True:\n    X = 1\n    Y = 2\n";
    let changed = "if True:\n    X = 1\nY = 2\n";
    let found = outside_changes(&[("src/demo/a.py", base)], &[("src/demo/a.py", changed)]);
    assert_eq!(found, vec![rel("src/demo/a.py")]);
}

#[test]
fn a_file_that_is_not_utf_8_on_one_side_is_listed_since_its_code_cannot_be_compared() {
    // The base has no code outside its definitions, so an empty stand-in for the changed side would match it.
    let base = "def f():\n    return 1\n";
    let (dir, base_snapshot) = snapshot_of(&[("src/demo/a.py", base)]);
    let source = changed_tree(dir.path(), "changed-src", &[("src/demo/a.py", base)]);
    fs::write(source.join("src/demo/a.py"), b"def f():\n    return \xff\n")
        .expect("the bytes are written");
    let changed_snapshot = Snapshot::copy_directory(&source, &dir.path().join("changed-out"))
        .expect("the changed tree copies");
    let found = code_changed_outside_definitions(&base_snapshot, &changed_snapshot, &[&Python])
        .expect("the comparison runs");
    assert_eq!(
        found,
        vec![OutsideChange {
            path: rel("src/demo/a.py"),
            class: None,
        }]
    );
}
