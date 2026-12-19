//! Helpers for the integration tests: fixture Git repositories and plain directories, built in temporary folders.
//! Nothing here touches the network or a repository outside the temporary folders.

#![allow(dead_code)]

use hypertrial_repository::{Repository, Snapshot};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// Runs `git` in `root` with a fixed identity and no user, system or hook configuration.
pub fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-C",
        ])
        .arg(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("git output is UTF-8")
        .trim_end()
        .to_owned()
}

/// Writes `content` to `root/path`, creating directories.
pub fn write(root: &Path, path: &str, content: &str) {
    let target = root.join(path);
    fs::create_dir_all(target.parent().expect("a file has a parent")).expect("directories");
    fs::write(target, content).expect("write");
}

/// A fixture Git repository in a temporary folder. The work tree is `root`.
pub struct TestRepo {
    pub dir: TempDir,
    pub root: PathBuf,
}

impl TestRepo {
    /// An empty repository.
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("repo");
        fs::create_dir(&root).expect("repo dir");
        git(&root, &["init", "-q"]);
        Self { dir, root }
    }

    /// Writes a file in the work tree.
    pub fn write(&self, path: &str, content: &str) {
        write(&self.root, path, content);
    }

    /// Stages everything and commits, returning the full commit hash.
    pub fn commit(&self, message: &str) -> String {
        git(&self.root, &["add", "-A"]);
        git(
            &self.root,
            &["commit", "-q", "--allow-empty", "-m", message],
        );
        git(&self.root, &["rev-parse", "HEAD"])
    }

    /// Opens the repository through the crate.
    pub fn open(&self) -> Repository {
        Repository::open(&self.root).expect("the fixture repository opens")
    }
}

/// A plain directory holding `files`, and a snapshot of it in a sibling folder. The `TempDir` keeps both alive.
pub fn snapshot_of(files: &[(&str, &str)]) -> (TempDir, Snapshot) {
    let dir = tempfile::tempdir().expect("temp dir");
    let source = dir.path().join("source");
    fs::create_dir(&source).expect("source dir");
    for (path, content) in files {
        write(&source, path, content);
    }
    let snapshot = Snapshot::copy_directory(&source, &dir.path().join("snapshot"))
        .expect("the fixture copies");
    (dir, snapshot)
}

/// The 1-based line on which `needle` first appears in `text`.
pub fn line_of(text: &str, needle: &str) -> u32 {
    let index = text
        .lines()
        .position(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("{needle:?} is not in the fixture"));
    u32::try_from(index + 1).expect("fixture is short")
}

/// The 1-based line whose text, without surrounding whitespace, is exactly `line`.
pub fn line_exact(text: &str, line: &str) -> u32 {
    let index = text
        .lines()
        .position(|candidate| candidate.trim() == line.trim())
        .unwrap_or_else(|| panic!("{line:?} is not a line of the fixture"));
    u32::try_from(index + 1).expect("fixture is short")
}

/// The fixture package used by the symbol tests: re-exports, classes, methods, nested, decorated and async
/// functions, a re-defined name, and a file that does not parse.
pub const DEMO_CORE: &str = r#""""Core shapes."""

from dataclasses import dataclass
from typing import TYPE_CHECKING


class Shape:
    """A shape."""

    def __init__(self, sides: int) -> None:
        self.sides = sides

    @property
    def count(self) -> int:
        return self.sides

    @staticmethod
    def make() -> "Shape":
        return Shape(0)

    async def load(self) -> None:
        pass


def area(shape: Shape) -> float:
    def scale(value: float) -> float:
        return value * 2

    return scale(1.0)


@decorator_factory("x")
def decorated(value):
    return value


async def fetch(url: str) -> bytes:
    return b""


class Generic[T]:
    def get(self) -> T:
        raise NotImplementedError


if TYPE_CHECKING:

    def maybe() -> None: ...

else:

    def maybe() -> None:
        pass
"#;

pub const DEMO_INIT: &str = r#""""Demo package."""

from demo.core import Shape, area
from .util import helper as tidy
"#;

pub const DEMO_UTIL: &str = "def helper():\n    return 1\n";

pub const DEMO_BROKEN: &str = "def oops(:\n    pass\n";

/// The fixture package `demo` in a `src/` layout, as a list of (path, content).
pub fn demo_files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("src/demo/__init__.py", DEMO_INIT),
        ("src/demo/core.py", DEMO_CORE),
        ("src/demo/util.py", DEMO_UTIL),
        ("src/demo/broken.py", DEMO_BROKEN),
        ("README.md", "# Demo\n"),
    ]
}
