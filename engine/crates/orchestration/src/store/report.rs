//! The result of verifying a store: every fault found, and the temp files that were ignored.

use crate::Error;
use std::path::Path;

/// One fault: a path under the target and what is wrong with it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Fault {
    /// The path relative to the target directory. Empty for the target itself.
    pub path: String,
    /// What is wrong, in words.
    pub reason: String,
}

/// What [`super::Store::verify`] found. The store is valid when there are no faults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreReport {
    /// Every fault, sorted by path.
    pub faults: Vec<Fault>,
    /// Temp files left by an interrupted write, relative to the target directory, sorted. They are not faults.
    pub ignored: Vec<String>,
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

    pub(super) fn ignore(&mut self, path: String) {
        self.ignored.push(path);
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

    pub(super) fn sort(&mut self) {
        self.faults.sort();
        self.ignored.sort();
    }
}

/// `path` relative to `root`, or `path` as given when it lies outside `root`.
pub(super) fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}
