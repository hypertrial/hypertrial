//! Git storage that could make Git read objects from elsewhere, metadata in trees, and the size caps. Each refusal
//! is checked before any object is read or any output is written.

mod common;

use common::{TestRepo, git, write};
use hypertrial_repository::{
    MAX_BLOB_BYTES, MAX_SNAPSHOT_BYTES, Repository, RepositoryError, Snapshot,
};
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Runs `git` with `input` on stdin in `root`, returning its trimmed output.
fn git_with_input(root: &Path, args: &[&str], input: &[u8]) -> String {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("git runs");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input)
        .expect("input is written");
    let output = child.wait_with_output().expect("git finishes");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("UTF-8")
        .trim_end()
        .to_owned()
}

/// A repository with one committed file, whose work tree is the fixture.
fn one_commit() -> (TestRepo, String) {
    let repo = TestRepo::new();
    repo.write("pkg/mod.py", "def f():\n    return 1\n");
    let hash = repo.commit("first");
    (repo, hash)
}

fn refusal_of(root: &Path) -> RepositoryError {
    Repository::open(root)
        .err()
        .unwrap_or_else(|| panic!("the repository is refused"))
}

#[test]
fn refuses_a_partial_clone() {
    let (repo, _) = one_commit();
    git(&repo.root, &["config", "extensions.partialClone", "origin"]);
    assert!(matches!(
        refusal_of(&repo.root),
        RepositoryError::UnsafeStorage { .. }
    ));
}

#[test]
fn refuses_a_promisor_remote() {
    let (repo, _) = one_commit();
    git(
        &repo.root,
        &[
            "config",
            "remote.origin.url",
            "https://example.invalid/none.git",
        ],
    );
    git(&repo.root, &["config", "remote.origin.promisor", "true"]);
    assert!(matches!(
        refusal_of(&repo.root),
        RepositoryError::UnsafeStorage { .. }
    ));
}

#[test]
fn refuses_a_partial_clone_filter() {
    let (repo, _) = one_commit();
    git(
        &repo.root,
        &[
            "config",
            "remote.origin.url",
            "https://example.invalid/none.git",
        ],
    );
    git(
        &repo.root,
        &["config", "remote.origin.partialclonefilter", "blob:none"],
    );
    assert!(matches!(
        refusal_of(&repo.root),
        RepositoryError::UnsafeStorage { .. }
    ));
}

#[test]
fn refuses_object_alternates() {
    let (repo, _) = one_commit();
    let other = TestRepo::new();
    let other_objects = other.root.join(".git").join("objects");
    let alternates = repo.root.join(".git/objects/info/alternates");
    fs::create_dir_all(alternates.parent().expect("parent")).expect("info dir");
    fs::write(&alternates, format!("{}\n", other_objects.display())).expect("alternates");
    assert!(matches!(
        refusal_of(&repo.root),
        RepositoryError::UnsafeStorage { .. }
    ));
}

#[test]
fn refuses_a_git_file_that_points_elsewhere() {
    let (repo, _) = one_commit();
    let wrapper = repo.dir.path().join("wrapper");
    fs::create_dir(&wrapper).expect("wrapper dir");
    fs::write(
        wrapper.join(".git"),
        format!("gitdir: {}\n", repo.root.join(".git").display()),
    )
    .expect("gitfile");
    assert!(matches!(
        refusal_of(&wrapper),
        RepositoryError::UnsafeStorage { .. }
    ));
}

#[test]
fn an_ordinary_repository_still_opens() {
    let (repo, _) = one_commit();
    assert!(Repository::open(&repo.root).is_ok());
}

#[test]
fn refuses_a_dot_git_path_component_in_a_commit_tree() {
    let (repo, _) = one_commit();
    let blob = git_with_input(&repo.root, &["hash-object", "-w", "--stdin"], b"[core]\n");
    let inner = git_with_input(
        &repo.root,
        &["mktree"],
        format!("100644 blob {blob}\tconfig\n").as_bytes(),
    );
    let outer = git_with_input(
        &repo.root,
        &["mktree"],
        format!("040000 tree {inner}\t.git\n").as_bytes(),
    );
    let commit = git_with_input(&repo.root, &["commit-tree", &outer, "-m", "hostile"], b"");
    let repository = Repository::open(&repo.root).expect("the work tree opens");
    let revision = repository.pin(&commit).expect("the commit pins");
    let out = repo.dir.path().join("out");
    let error = repository
        .export(&revision, &out)
        .err()
        .unwrap_or_else(|| panic!("the export is refused"));
    assert!(
        matches!(error, RepositoryError::GitMetadata { .. }),
        "{error:?}"
    );
    assert!(!out.exists(), "nothing is written");
}

#[test]
fn a_blob_over_the_limit_is_refused_before_export_writes_anything() {
    let repo = TestRepo::new();
    let big = vec![b'a'; MAX_BLOB_BYTES as usize + 1];
    fs::write(repo.root.join("big.bin"), &big).expect("big file");
    let commit = repo.commit("big");
    let repository = Repository::open(&repo.root).expect("opens");
    let revision = repository.pin(&commit).expect("pins");
    let out = repo.dir.path().join("out");
    let error = repository
        .export(&revision, &out)
        .err()
        .unwrap_or_else(|| panic!("refused"));
    assert!(
        matches!(error, RepositoryError::BlobTooLarge { size, limit, .. } if size == big.len() as u64 && limit == MAX_BLOB_BYTES),
        "{error:?}"
    );
    assert!(!out.exists());
}

/// A sparse file of `size` bytes, which takes no disk space.
fn sparse(path: &Path, size: u64) {
    fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    File::create(path)
        .expect("file")
        .set_len(size)
        .expect("length");
}

#[test]
fn a_directory_file_over_the_limit_is_refused_before_any_write() {
    let dir = tempfile::tempdir().expect("temp dir");
    let source = dir.path().join("source");
    sparse(&source.join("big.bin"), MAX_BLOB_BYTES + 1);
    let out = dir.path().join("out");
    let error = Snapshot::copy_directory(&source, &out)
        .err()
        .unwrap_or_else(|| panic!("refused"));
    assert!(
        matches!(error, RepositoryError::BlobTooLarge { .. }),
        "{error:?}"
    );
    assert!(!out.exists());
}

#[test]
fn a_directory_over_the_snapshot_limit_is_refused_before_any_write() {
    let dir = tempfile::tempdir().expect("temp dir");
    let source = dir.path().join("source");
    let files = MAX_SNAPSHOT_BYTES / MAX_BLOB_BYTES + 1;
    for index in 0..files {
        sparse(&source.join(format!("part{index:02}.bin")), MAX_BLOB_BYTES);
    }
    let out = dir.path().join("out");
    let error = Snapshot::copy_directory(&source, &out)
        .err()
        .unwrap_or_else(|| panic!("refused"));
    assert!(
        matches!(error, RepositoryError::SnapshotTooLarge { .. }),
        "{error:?}"
    );
    assert!(!out.exists());
}

#[test]
fn a_file_with_only_the_owner_execute_bit_is_executable_in_both_exports() {
    // Git records a file with any owner execute bit as 100755, so the directory export must agree.
    let repo = TestRepo::new();
    repo.write("run.sh", "echo hi\n");
    let script = repo.root.join("run.sh");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o744)).expect("chmod");
    let commit = repo.commit("script");
    let repository = Repository::open(&repo.root).expect("opens");
    let revision = repository.pin(&commit).expect("pins");
    let from_commit = repository
        .export(&revision, &repo.dir.path().join("from-commit"))
        .expect("exports");

    let plain = repo.dir.path().join("plain");
    write(&plain, "run.sh", "echo hi\n");
    fs::set_permissions(plain.join("run.sh"), fs::Permissions::from_mode(0o744)).expect("chmod");
    let from_directory =
        Snapshot::copy_directory(&plain, &repo.dir.path().join("from-dir")).expect("copies");

    let path = hypertrial_contracts::RelPath::new("run.sh").expect("path");
    assert!(from_commit.file(&path).expect("in commit").executable());
    assert!(
        from_directory
            .file(&path)
            .expect("in directory")
            .executable()
    );
    assert_eq!(from_commit.digest(), from_directory.digest());
}

#[test]
fn refuses_a_git_internal_that_is_a_symbolic_link() {
    // Each of these is read by Git from .git. A link at any of them could point at another repository's storage.
    for name in [
        "objects",
        "objects/info",
        "refs",
        "info",
        "packed-refs",
        "HEAD",
        "config",
    ] {
        let (repo, _) = one_commit();
        let target = repo.root.join(".git").join(name);
        if fs::symlink_metadata(&target).is_ok() {
            if target.is_dir() {
                fs::remove_dir_all(&target).expect("removed");
            } else {
                fs::remove_file(&target).expect("removed");
            }
        }
        let elsewhere = repo.dir.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).expect("dir");
        std::os::unix::fs::symlink(&elsewhere, &target).expect("link");
        assert!(
            matches!(
                refusal_of(&repo.root),
                RepositoryError::UnsafeStorage { .. }
            ),
            "{name} as a link is refused"
        );
    }
}

/// Replaces `target` with a symbolic link to a folder outside the repository, removing what was there.
fn replace_with_link(repo: &TestRepo, target: &Path) {
    if fs::symlink_metadata(target).is_ok() {
        if target.is_dir() {
            fs::remove_dir_all(target).expect("removed");
        } else {
            fs::remove_file(target).expect("removed");
        }
    }
    let elsewhere = repo.dir.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).expect("dir");
    std::os::unix::fs::symlink(&elsewhere, target).expect("link");
}

/// The first two-character fan-out directory under `.git/objects` that holds loose objects.
fn first_fanout(root: &Path) -> PathBuf {
    let mut names: Vec<PathBuf> = fs::read_dir(root.join(".git/objects"))
        .expect("objects")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.is_dir() && path.file_name().is_some_and(|name| name.len() == 2))
        .collect();
    names.sort();
    names.into_iter().next().expect("a fan-out directory")
}

#[test]
fn refuses_a_link_at_any_depth_under_objects_and_refs() {
    // A pack directory, a fan-out directory, a single loose object, and a ref.
    let (repo, _) = one_commit();
    replace_with_link(&repo, &repo.root.join(".git/objects/pack"));
    assert!(
        matches!(
            refusal_of(&repo.root),
            RepositoryError::UnsafeStorage { .. }
        ),
        "objects/pack as a link is refused"
    );

    let (repo, _) = one_commit();
    let fanout = first_fanout(&repo.root);
    replace_with_link(&repo, &fanout);
    assert!(
        matches!(
            refusal_of(&repo.root),
            RepositoryError::UnsafeStorage { .. }
        ),
        "a fan-out directory as a link is refused"
    );

    let (repo, _) = one_commit();
    let object = fs::read_dir(first_fanout(&repo.root))
        .expect("fan-out")
        .map(|entry| entry.expect("entry").path())
        .find(|path| path.is_file())
        .expect("a loose object");
    replace_with_link(&repo, &object);
    assert!(
        matches!(
            refusal_of(&repo.root),
            RepositoryError::UnsafeStorage { .. }
        ),
        "a loose object as a link is refused"
    );

    let (repo, _) = one_commit();
    let tags = repo.root.join(".git/refs/tags");
    fs::create_dir_all(&tags).expect("tags");
    replace_with_link(&repo, &tags.join("linked"));
    assert!(
        matches!(
            refusal_of(&repo.root),
            RepositoryError::UnsafeStorage { .. }
        ),
        "a ref as a link is refused"
    );
}
