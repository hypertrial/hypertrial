//! The result of verifying a store: the faults found, and the notices that are not faults.

use crate::Error;
use std::path::Path;

/// One fault: a path under the target and what is wrong with it. A store with any fault is invalid.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Fault {
    /// The path relative to the target directory. Empty for the target itself.
    pub path: String,
    /// What is wrong, in words.
    pub reason: String,
}

/// Something verification or a write saw that is not a fault: a temp file, an object, log or report that nothing names, a
/// revision directory without a HEAD, a missing lock file, a torn last line, a file in a run directory that the store
/// does not check, or a repair a write made.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Notice {
    /// The path relative to the target directory.
    pub path: String,
    /// What was seen, in words.
    pub reason: String,
}

/// What [`super::Store::verify`] found. The store is valid when there are no faults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreReport {
    /// Every fault, sorted by path, with no fault repeated.
    pub faults: Vec<Fault>,
    /// Every notice, sorted by path, with no notice repeated.
    pub notices: Vec<Notice>,
}

impl StoreReport {
    /// Whether the store has no faults.
    pub fn ok(&self) -> bool {
        self.faults.is_empty()
    }

    pub(super) fn fault(&mut self, path: String, reason: impl Into<String>) {
        self.faults.push(Fault {
            path,
            reason: reason.into(),
        });
    }

    pub(super) fn push_error(&mut self, root: &Path, error: &Error) {
        let fault = match error {
            Error::Corrupt { path, reason } => Fault {
                path: relative(root, path),
                reason: reason.clone(),
            },
            Error::Missing { path } => Fault {
                path: relative(root, path),
                reason: "missing".to_owned(),
            },
            Error::Conflict { path } => Fault {
                path: relative(root, path),
                reason: "a different file already holds this name".to_owned(),
            },
            Error::Symlink { path } => Fault {
                path: relative(root, path),
                reason: "symbolic link refused".to_owned(),
            },
            Error::Io { path, source } => Fault {
                path: relative(root, path),
                reason: format!("io error: {source}"),
            },
            other => Fault {
                path: String::new(),
                reason: other.to_string(),
            },
        };
        self.faults.push(fault);
    }

    /// Sorts both lists and removes repeats, so a problem found by two walks is listed once.
    pub(super) fn sort(&mut self) {
        self.faults.sort();
        self.faults.dedup();
        self.notices.sort();
        self.notices.dedup();
    }
}

/// `path` relative to `root`, or `path` as given when it lies outside `root`.
pub(super) fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}
