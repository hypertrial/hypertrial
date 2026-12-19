//! Pinning a revision, exporting its tree, and the refusals around both.

mod common;

use common::{TestRepo, git};
use hypertrial_contracts::Revision;
use hypertrial_repository::{Origin, Repository, RepositoryError};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

fn repo_with_one_commit() -> (TestRepo, String) {
    let repo = TestRepo::new();
    repo.write("pkg/mod.py", "def f():\n    return 1\n");
    repo.write("docs/readme.md", "# Notes\n");
    let hash = repo.commit("first");
    (repo, hash)
}

/// Every file and directory under `root`, with its length and modification time, for detecting writes.
fn fingerprint(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).expect("readable") {
            let path = entry.expect("entry").path();
            let metadata = fs::symlink_metadata(&path).expect("metadata");
            found.push(format!(
                "{} {} {:?}",
                path.display(),
                metadata.len(),
                metadata.modified().ok()
            ));
            if metadata.is_dir() {
                pending.push(path);
            }
        }
    }
    found.sort();
    found
}

#[test]
fn pins_a_full_hash_and_exports_its_tree() {
    let (repo, hash) = repo_with_one_commit();
    let opened = repo.open();
    let revision = opened.pin(&hash).expect("a full hash of a commit pins");
    assert_eq!(revision.as_str(), hash);

    let first_out = repo.dir.path().join("first");
    let second_out = repo.dir.path().join("second");
    let first = opened.export(&revision, &first_out).expect("exports");
    let second = opened
        .export(&revision, &second_out)
        .expect("exports again");

    assert_eq!(
        first.digest(),
        second.digest(),
        "the same tree has the same digest"
    );
    assert_eq!(first.origin(), &Origin::Commit(revision.clone()));
    assert_eq!(
        fs::read_to_string(first_out.join("pkg/mod.py")).expect("exported file"),
        "def f():\n    return 1\n"
    );
    assert!(!first_out.join(".git").exists(), "a snapshot holds no .git");
    let mode = fs::metadata(first_out.join("pkg/mod.py"))
        .expect("metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o222, 0, "exported files are read-only");
}

#[test]
fn an_identical_tree_from_another_commit_has_the_same_digest() {
    let (repo, first) = repo_with_one_commit();
    repo.write("docs/readme.md", "# Notes\n");
    let second = repo.commit("same tree, different message");
    assert_ne!(first, second);
    let opened = repo.open();
    let a = opened
        .export(
            &opened.pin(&first).expect("pins"),
            &repo.dir.path().join("a"),
        )
        .expect("exports");
    let b = opened
        .export(
            &opened.pin(&second).expect("pins"),
            &repo.dir.path().join("b"),
        )
        .expect("exports");
    assert_eq!(a.digest(), b.digest());
}

#[test]
fn a_changed_file_changes_the_digest() {
    let (repo, first) = repo_with_one_commit();
    repo.write("pkg/mod.py", "def f():\n    return 2\n");
    let second = repo.commit("edit");
    let opened = repo.open();
    let a = opened
        .export(
            &opened.pin(&first).expect("pins"),
            &repo.dir.path().join("a"),
        )
        .expect("exports");
    let b = opened
        .export(
            &opened.pin(&second).expect("pins"),
            &repo.dir.path().join("b"),
        )
        .expect("exports");
    assert_ne!(a.digest(), b.digest());
}

#[test]
fn refuses_an_unknown_full_hash() {
    let (repo, _) = repo_with_one_commit();
    let unknown = "0123456789abcdef0123456789abcdef01234567";
    let error = repo.open().pin(unknown).expect_err("not in the repository");
    assert!(
        matches!(error, RepositoryError::UnknownRevision { .. }),
        "{error}"
    );
}

#[test]
fn refuses_a_short_hash() {
    let (repo, hash) = repo_with_one_commit();
    let error = repo
        .open()
        .pin(&hash[..12])
        .expect_err("short hashes are ambiguous");
    assert!(
        matches!(error, RepositoryError::NotAFullRevision { .. }),
        "{error}"
    );
}

#[test]
fn refuses_a_branch_name_and_other_expressions() {
    let (repo, _) = repo_with_one_commit();
    let opened = repo.open();
    for name in [
        "master",
        "main",
        "HEAD",
        "HEAD~1",
        "HEAD^{commit}",
        "v1.0",
        "",
    ] {
        let error = opened.pin(name).expect_err("only full hashes pin");
        assert!(
            matches!(error, RepositoryError::NotAFullRevision { .. }),
            "{name:?}: {error}"
        );
    }
}

#[test]
fn refuses_an_uppercase_or_padded_hash() {
    let (repo, hash) = repo_with_one_commit();
    let opened = repo.open();
    let error = opened
        .pin(&hash.to_uppercase())
        .expect_err("uppercase is not the canonical form");
    assert!(
        matches!(error, RepositoryError::NotAFullRevision { .. }),
        "{error}"
    );
    let error = opened
        .pin(&format!("{hash}\n"))
        .expect_err("surrounding whitespace is not a hash");
    assert!(
        matches!(error, RepositoryError::NotAFullRevision { .. }),
        "{error}"
    );
}

#[test]
fn refuses_a_tree_hash_as_not_a_commit() {
    let (repo, _) = repo_with_one_commit();
    let tree = git(&repo.root, &["rev-parse", "HEAD^{tree}"]);
    let error = repo.open().pin(&tree).expect_err("a tree is not a commit");
    match error {
        RepositoryError::NotACommit { found, .. } => assert_eq!(found, "tree"),
        other => panic!("expected NotACommit, got {other}"),
    }
}

#[test]
fn open_refuses_a_subdirectory_and_a_plain_folder() {
    let (repo, _) = repo_with_one_commit();
    let subdirectory = repo.root.join("pkg");
    let error = Repository::open(&subdirectory).expect_err("a subdirectory is not a top level");
    assert!(
        matches!(error, RepositoryError::NotARepository { .. }),
        "{error}"
    );

    let plain = tempfile::tempdir().expect("temp dir");
    let error = Repository::open(plain.path()).expect_err("not a repository");
    assert!(
        matches!(error, RepositoryError::NotARepository { .. }),
        "{error}"
    );
}

#[test]
fn export_refuses_a_tree_with_a_symbolic_link() {
    let repo = TestRepo::new();
    repo.write("pkg/mod.py", "x = 1\n");
    symlink("mod.py", repo.root.join("pkg/alias.py")).expect("symlink");
    let hash = repo.commit("with a link");
    let opened = repo.open();
    let out = repo.dir.path().join("out");
    let error = opened
        .export(&opened.pin(&hash).expect("pins"), &out)
        .expect_err("links are not snapshot entries");
    assert!(
        matches!(error, RepositoryError::UnsupportedEntry { .. }),
        "{error}"
    );
    assert!(!out.exists(), "nothing is written for a refused tree");
}

#[test]
fn export_refuses_an_output_inside_the_repository() {
    let (repo, hash) = repo_with_one_commit();
    let opened = repo.open();
    let out = repo.root.join("snapshot");
    let error = opened
        .export(&opened.pin(&hash).expect("pins"), &out)
        .expect_err("writing into the target is a mutation");
    assert!(
        matches!(error, RepositoryError::OutputOverlaps { .. }),
        "{error}"
    );
    assert!(!out.exists());
}

#[test]
fn export_refuses_a_non_empty_output() {
    let (repo, hash) = repo_with_one_commit();
    let opened = repo.open();
    let out = repo.dir.path().join("out");
    fs::create_dir(&out).expect("dir");
    fs::write(out.join("stray.txt"), "x").expect("write");
    let error = opened
        .export(&opened.pin(&hash).expect("pins"), &out)
        .expect_err("the output must be empty");
    assert!(
        matches!(error, RepositoryError::OutputNotEmpty { .. }),
        "{error}"
    );
}

#[test]
fn pinning_and_exporting_do_not_change_the_repository() {
    let (repo, hash) = repo_with_one_commit();
    repo.write("pkg/mod.py", "uncommitted edit\n");
    let git_dir = repo.root.join(".git");
    let before = fingerprint(&git_dir);
    let opened = repo.open();
    let revision: Revision = opened.pin(&hash).expect("pins");
    opened
        .export(&revision, &repo.dir.path().join("out"))
        .expect("exports");
    let refused = opened.pin("main").expect_err("refused");
    assert!(matches!(refused, RepositoryError::NotAFullRevision { .. }));
    assert_eq!(fingerprint(&git_dir), before, ".git is untouched");
    assert_eq!(
        fs::read_to_string(repo.root.join("pkg/mod.py")).expect("work tree file"),
        "uncommitted edit\n",
        "the work tree is untouched"
    );
}

#[test]
fn an_export_is_exactly_the_committed_tree_not_the_work_tree() {
    let (repo, hash) = repo_with_one_commit();
    repo.write("pkg/mod.py", "uncommitted edit\n");
    let opened = repo.open();
    let out = repo.dir.path().join("out");
    opened
        .export(&opened.pin(&hash).expect("pins"), &out)
        .expect("exports");
    assert_eq!(
        fs::read_to_string(out.join("pkg/mod.py")).expect("file"),
        "def f():\n    return 1\n"
    );
}
