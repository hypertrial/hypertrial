//! Applying a change to a pinned snapshot: file and symbol differences, renames, faults and determinism.

mod common;

use common::{DEMO_CORE, TestRepo, demo_files, snapshot_of, write};
use hypertrial_contracts::{RelPath, Symbol};
use hypertrial_repository::{
    Change, ChangeSource, FileChange, Python, RepositoryError, Snapshot, SymbolChange,
    SymbolChangeKind, apply_change,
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
    assert_eq!(
        result.symbols,
        vec![
            change(
                "src/demo/helpers.py",
                "demo.helpers.helper",
                SymbolChangeKind::Added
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
        vec![change(
            "src/demo/util.py",
            "demo.util.helper",
            SymbolChangeKind::Removed
        )]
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
fn a_file_that_stops_parsing_is_reported_and_its_symbols_are_not_called_removed() {
    let files = demo_with("src/demo/util.py", |_| "def helper(:\n".to_owned());
    let (_dir, _base, result) = apply_demo(&as_refs(&files));
    assert_eq!(
        result.files,
        vec![FileChange::Modified(rel("src/demo/util.py"))]
    );
    assert!(
        result
            .changed_faults
            .iter()
            .any(|f| f.path.as_str() == "src/demo/util.py")
    );
    assert!(
        result
            .symbols
            .iter()
            .all(|s| s.symbol.as_str() != "demo.util.helper"),
        "{:?}",
        result.symbols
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
    assert!(
        result
            .symbols
            .iter()
            .all(|s| !s.symbol.as_str().starts_with("demo.broken"))
    );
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
