//! The snapshot tree digest: what it covers and what changes it.

mod support;

use hypertrial_adapters::{AdapterError, snapshot_digest};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use support::Scratch;

fn write(root: &Path, path: &str, content: &str) {
    let full = root.join(path);
    fs::create_dir_all(full.parent().expect("parent")).expect("directory");
    fs::write(full, content).expect("write");
}

#[test]
fn the_digest_is_the_same_for_the_same_content_whatever_the_order_it_was_written_in() {
    let first = Scratch::new("tree-order-a");
    write(first.snapshot(), "pkg/__init__.py", "A = 1\n");
    write(first.snapshot(), "pkg/queue.py", "B = 2\n");
    write(first.snapshot(), "top.py", "C = 3\n");
    let second = Scratch::new("tree-order-b");
    write(second.snapshot(), "top.py", "C = 3\n");
    write(second.snapshot(), "pkg/queue.py", "B = 2\n");
    write(second.snapshot(), "pkg/__init__.py", "A = 1\n");
    assert_eq!(
        snapshot_digest(first.snapshot()).expect("digest"),
        snapshot_digest(second.snapshot()).expect("digest")
    );
}

#[test]
fn content_a_file_name_and_the_execute_bit_each_change_the_digest() {
    let scratch = Scratch::new("tree-change");
    write(scratch.snapshot(), "pkg/queue.py", "B = 2\n");
    let base = snapshot_digest(scratch.snapshot()).expect("digest");

    write(scratch.snapshot(), "pkg/queue.py", "B = 3\n");
    let edited = snapshot_digest(scratch.snapshot()).expect("digest");
    assert_ne!(edited, base, "content");

    fs::rename(
        scratch.snapshot().join("pkg/queue.py"),
        scratch.snapshot().join("pkg/other.py"),
    )
    .expect("rename");
    let renamed = snapshot_digest(scratch.snapshot()).expect("digest");
    assert_ne!(renamed, edited, "name");

    let path = scratch.snapshot().join("pkg/other.py");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    let executable = snapshot_digest(scratch.snapshot()).expect("digest");
    assert_ne!(executable, renamed, "execute bit");
}

#[test]
fn an_empty_directory_does_not_change_the_digest() {
    let scratch = Scratch::new("tree-empty");
    write(scratch.snapshot(), "top.py", "C = 3\n");
    let before = snapshot_digest(scratch.snapshot()).expect("digest");
    fs::create_dir_all(scratch.snapshot().join("empty")).expect("directory");
    assert_eq!(snapshot_digest(scratch.snapshot()).expect("digest"), before);
}

#[test]
fn a_symbolic_link_is_refused_and_never_followed() {
    let scratch = Scratch::new("tree-refuse");
    write(scratch.snapshot(), "top.py", "C = 3\n");
    std::os::unix::fs::symlink("/etc/hosts", scratch.snapshot().join("link.py")).expect("link");
    assert!(matches!(
        snapshot_digest(scratch.snapshot()),
        Err(AdapterError::Snapshot { .. })
    ));
}

#[test]
fn legacy_framing_matches_an_independently_computed_digest() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "z", "sample");
    write(dir.path(), "pkg/run", "job\n");
    fs::set_permissions(
        dir.path().join("pkg/run"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert_eq!(
        snapshot_digest(dir.path()).unwrap().to_string(),
        "bf7ec853c96024faf9a5da9a4ca8da2cc8d9c74eb74de11ae90064698e4eda35"
    );
}

#[test]
fn deeply_nested_snapshot_is_refused_before_execution() {
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("a/".repeat(129));
    fs::create_dir_all(nested).unwrap();
    assert!(snapshot_digest(dir.path()).is_err());
}
