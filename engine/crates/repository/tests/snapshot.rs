//! Reading source from a snapshot: line ranges, digests, and the refusals for traversal, absolute paths and symbolic
//! links.

mod common;

use common::{TestRepo, snapshot_of};
use hypertrial_contracts::{Digest, LineRange};
use hypertrial_repository::{PathRefusal, RepositoryError, Snapshot};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

const BODY: &str = "one\ntwo\nthree\n";

fn refused_for(error: &RepositoryError) -> Option<PathRefusal> {
    match error {
        RepositoryError::PathRefused { reason, .. } => Some(*reason),
        _ => None,
    }
}

#[test]
fn reads_a_whole_file_with_its_digest() {
    let (_dir, snapshot) = snapshot_of(&[("pkg/mod.py", BODY)]);
    let source = snapshot.read_source("pkg/mod.py", None).expect("reads");
    assert_eq!(source.text, BODY);
    assert_eq!(source.content_digest, Digest::of_bytes(BODY.as_bytes()));
    assert_eq!(source.lines, Some(LineRange::new(1, 3).expect("range")));
}

#[test]
fn reads_a_line_range_with_the_digest_of_the_whole_file() {
    let (_dir, snapshot) = snapshot_of(&[("pkg/mod.py", BODY)]);
    let range = LineRange::new(2, 3).expect("range");
    let source = snapshot
        .read_source("pkg/mod.py", Some(range))
        .expect("reads");
    assert_eq!(source.text, "two\nthree\n");
    assert_eq!(source.lines, Some(range));
    assert_eq!(source.content_digest, Digest::of_bytes(BODY.as_bytes()));
}

#[test]
fn a_file_without_a_final_newline_has_its_last_line() {
    let (_dir, snapshot) = snapshot_of(&[("a.py", "one\ntwo")]);
    let source = snapshot
        .read_source("a.py", Some(LineRange::new(2, 2).expect("range")))
        .expect("reads");
    assert_eq!(source.text, "two");
}

#[test]
fn refuses_lines_outside_the_file() {
    let (_dir, snapshot) = snapshot_of(&[("a.py", BODY)]);
    let error = snapshot
        .read_source("a.py", Some(LineRange::new(3, 4).expect("range")))
        .expect_err("line 4 does not exist");
    assert!(
        matches!(error, RepositoryError::LinesOutOfRange { available: 3, .. }),
        "{error}"
    );
}

#[test]
fn refuses_traversal_and_absolute_paths() {
    let (dir, snapshot) = snapshot_of(&[("pkg/mod.py", BODY)]);
    fs::write(dir.path().join("secret.txt"), "outside").expect("write");
    for path in [
        "../secret.txt",
        "pkg/../../secret.txt",
        "/etc/passwd",
        "pkg//mod.py",
        "./pkg/mod.py",
        "pkg/./mod.py",
        "",
        "pkg\\mod.py",
    ] {
        let error = snapshot
            .read_source(path, None)
            .expect_err("only normalised relative paths read");
        assert_eq!(
            refused_for(&error),
            Some(PathRefusal::Malformed),
            "{path:?}: {error}"
        );
    }
}

#[test]
fn refuses_a_file_the_snapshot_does_not_hold() {
    let (dir, snapshot) = snapshot_of(&[("pkg/mod.py", BODY)]);
    fs::write(snapshot.root().join("planted.py"), "x = 1\n").expect("plant");
    let error = snapshot
        .read_source("planted.py", None)
        .expect_err("a file added after export is not in the snapshot");
    assert_eq!(refused_for(&error), Some(PathRefusal::NotInSnapshot));
    let error = snapshot
        .read_source("missing.py", None)
        .expect_err("absent files are refused");
    assert_eq!(refused_for(&error), Some(PathRefusal::NotInSnapshot));
    drop(dir);
}

#[test]
fn refuses_a_file_replaced_by_a_symbolic_link_out_of_the_snapshot() {
    let (dir, snapshot) = snapshot_of(&[("pkg/mod.py", BODY)]);
    let outside = dir.path().join("outside.txt");
    fs::write(&outside, "outside\n").expect("write");
    let target = snapshot.root().join("pkg/mod.py");
    fs::remove_file(&target).expect("remove");
    symlink(&outside, &target).expect("symlink");
    let error = snapshot
        .read_source("pkg/mod.py", None)
        .expect_err("a link out of the snapshot is refused");
    assert_eq!(refused_for(&error), Some(PathRefusal::Symlink), "{error}");
}

#[test]
fn refuses_a_directory_replaced_by_a_symbolic_link() {
    let (dir, snapshot) = snapshot_of(&[("pkg/mod.py", BODY)]);
    let outside = dir.path().join("elsewhere");
    fs::create_dir(&outside).expect("dir");
    fs::write(outside.join("mod.py"), BODY).expect("write");
    fs::remove_dir_all(snapshot.root().join("pkg")).expect("remove");
    symlink(&outside, snapshot.root().join("pkg")).expect("symlink");
    let error = snapshot
        .read_source("pkg/mod.py", None)
        .expect_err("a directory link is refused");
    assert_eq!(refused_for(&error), Some(PathRefusal::Symlink), "{error}");
}

#[test]
fn refuses_a_file_changed_after_export() {
    let (_dir, snapshot) = snapshot_of(&[("pkg/mod.py", BODY)]);
    let target = snapshot.root().join("pkg/mod.py");
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).expect("chmod");
    fs::write(&target, "edited\n").expect("edit");
    let error = snapshot
        .read_source("pkg/mod.py", None)
        .expect_err("the digest no longer matches");
    assert!(
        matches!(error, RepositoryError::SnapshotChanged { .. }),
        "{error}"
    );
}

#[test]
fn refuses_a_file_that_is_not_utf8() {
    let dir = tempfile::tempdir().expect("temp dir");
    let source = dir.path().join("source");
    fs::create_dir(&source).expect("dir");
    fs::write(source.join("bin.py"), [0xff_u8, 0xfe, 0x00]).expect("write");
    let snapshot = Snapshot::copy_directory(&source, &dir.path().join("snap")).expect("copies");
    let error = snapshot.read_source("bin.py", None).expect_err("not text");
    assert!(matches!(error, RepositoryError::NotUtf8 { .. }), "{error}");
}

#[test]
fn copying_a_directory_refuses_symbolic_links() {
    let dir = tempfile::tempdir().expect("temp dir");
    let source = dir.path().join("source");
    fs::create_dir(&source).expect("dir");
    fs::write(source.join("a.py"), "x = 1\n").expect("write");
    symlink("/etc/hosts", source.join("link.py")).expect("symlink");
    let out = dir.path().join("out");
    let error = Snapshot::copy_directory(&source, &out).expect_err("links are refused");
    assert!(
        matches!(error, RepositoryError::UnsupportedEntry { .. }),
        "{error}"
    );
}

#[test]
fn copying_a_directory_refuses_git_metadata() {
    let dir = tempfile::tempdir().expect("temp dir");
    let source = dir.path().join("source");
    fs::create_dir_all(source.join(".git")).expect("dir");
    fs::write(source.join("a.py"), "x = 1\n").expect("write");
    let error = Snapshot::copy_directory(&source, &dir.path().join("out"))
        .expect_err("a .git entry is refused");
    assert!(
        matches!(error, RepositoryError::GitMetadata { .. }),
        "{error}"
    );
}

#[test]
fn copying_a_directory_refuses_an_output_inside_the_source() {
    let dir = tempfile::tempdir().expect("temp dir");
    let source = dir.path().join("source");
    fs::create_dir(&source).expect("dir");
    fs::write(source.join("a.py"), "x = 1\n").expect("write");
    let error = Snapshot::copy_directory(&source, &source.join("out"))
        .expect_err("the copy would recurse into itself");
    assert!(
        matches!(error, RepositoryError::OutputOverlaps { .. }),
        "{error}"
    );
    assert!(!source.join("out").exists());
}

#[test]
fn a_directory_copy_and_a_commit_export_have_the_same_digest() {
    let repo = TestRepo::new();
    repo.write("pkg/mod.py", BODY);
    repo.write("run.sh", "#!/bin/sh\n");
    let hash = repo.commit("tree");
    let opened = repo.open();
    let exported = opened
        .export(
            &opened.pin(&hash).expect("pins"),
            &repo.dir.path().join("exported"),
        )
        .expect("exports");
    // Copy the exported files into a plain folder, keeping their modes, and copy that folder as a directory.
    let plain = repo.dir.path().join("plain");
    for (path, entry) in exported.files() {
        let target = plain.join(path.as_str());
        fs::create_dir_all(target.parent().expect("a file has a parent")).expect("dirs");
        fs::write(
            &target,
            fs::read(exported.root().join(path.as_str())).expect("read"),
        )
        .expect("write");
        let mode = if entry.executable() { 0o755 } else { 0o644 };
        fs::set_permissions(&target, fs::Permissions::from_mode(mode)).expect("chmod");
    }
    let copied = Snapshot::copy_directory(&plain, &repo.dir.path().join("copied")).expect("copies");
    assert_eq!(copied.digest(), exported.digest());
    assert_eq!(copied.files().count(), exported.files().count());
}
