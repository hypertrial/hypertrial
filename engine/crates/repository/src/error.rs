//! Errors of the repository crate. Each refusal names what was refused and why, so a caller can report it.

use hypertrial_contracts::Revision;
use std::fmt;
use std::path::PathBuf;

/// The most bytes of Git's messages, or of a name from the target, that an error carries.
const MAX_SURFACED_BYTES: usize = 512;

/// Text from Git or from the target, made safe to show in an error: control characters become `?`, and the text is
/// cut to `MAX_SURFACED_BYTES` with `...` appended when it is longer.
pub(crate) fn surfaced(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        let shown = if ch.is_control() { '?' } else { ch };
        if out.len() + shown.len_utf8() > MAX_SURFACED_BYTES {
            out.push_str("...");
            break;
        }
        out.push(shown);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{MAX_SURFACED_BYTES, surfaced};

    #[test]
    fn control_characters_are_replaced_and_long_text_is_cut() {
        assert_eq!(surfaced("a\nb\u{1b}[31mc"), "a?b?[31mc");
        let long = "x".repeat(MAX_SURFACED_BYTES * 2);
        let shown = surfaced(&long);
        assert!(shown.len() <= MAX_SURFACED_BYTES + 3, "{}", shown.len());
        assert!(shown.ends_with("..."));
    }
}

/// Why a path inside a snapshot was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PathRefusal {
    /// Not a normalised relative path: absolute, containing `..`, `.`, empty segments or control characters.
    Malformed,
    /// Not a file recorded in the snapshot.
    NotInSnapshot,
    /// A component on disk is a symbolic link, so the path could leave the snapshot.
    Symlink,
    /// The path names a directory or another non-regular file.
    NotAFile,
}

impl fmt::Display for PathRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Malformed => "not a normalised relative path",
            Self::NotInSnapshot => "not a file in the snapshot",
            Self::Symlink => "a symbolic link on the path",
            Self::NotAFile => "not a regular file",
        })
    }
}

/// Every refusal and failure of the repository crate.
#[derive(Debug)]
#[non_exhaustive]
pub enum RepositoryError {
    /// The path is not the top level of a non-bare Git work tree, or Git cannot read it as one.
    NotARepository {
        /// The path given.
        path: PathBuf,
    },
    /// The revision is not exactly 40 (or 64) lowercase hexadecimal digits. Short hashes, branch names,
    /// tags, `HEAD` and expressions such as `main~1` are refused rather than resolved.
    NotAFullRevision {
        /// The text given.
        given: String,
    },
    /// No object of that name exists in the repository.
    UnknownRevision {
        /// The full revision that was looked up.
        revision: Revision,
    },
    /// The object exists but is not a commit.
    NotACommit {
        /// The full revision that was looked up.
        revision: Revision,
        /// The object type Git reports, such as `tree` or `blob`.
        found: String,
    },
    /// A tree entry the snapshot cannot represent: a symbolic link or a submodule.
    UnsupportedEntry {
        /// The entry's path in the tree.
        path: String,
        /// What the entry is, in words.
        kind: &'static str,
    },
    /// A path that cannot be a snapshot path: not UTF-8, or refused by the contracts path rule.
    InvalidPath {
        /// The path as found, lossily decoded.
        path: String,
    },
    /// A directory given as a snapshot contains a `.git` entry, which a snapshot never holds.
    GitMetadata {
        /// The directory holding the entry.
        path: PathBuf,
    },
    /// The output directory exists and is not empty, or is not a directory.
    OutputNotEmpty {
        /// The output directory.
        path: PathBuf,
    },
    /// The output directory is inside the target repository or another snapshot, which would mutate it or
    /// make a walk recurse into its own output.
    OutputOverlaps {
        /// The output directory.
        path: PathBuf,
    },
    /// The repository's storage could make Git fetch objects or read them from elsewhere: a partial clone, a promisor
    /// remote, object alternates, or a `.git` file instead of a directory. Refused before any object is read.
    UnsafeStorage {
        /// The work tree.
        path: PathBuf,
        /// What was found, in words.
        reason: &'static str,
    },
    /// A blob is larger than `MAX_BLOB_BYTES`. Refused before any of its bytes are written.
    BlobTooLarge {
        /// The file's path.
        path: String,
        /// The blob's size in bytes.
        size: u64,
        /// The limit it exceeds.
        limit: u64,
    },
    /// The snapshot's files add up to more than `MAX_SNAPSHOT_BYTES`. Refused before any file is written.
    SnapshotTooLarge {
        /// The total size of the files, in bytes.
        size: u64,
        /// The limit it exceeds.
        limit: u64,
    },
    /// A snapshot path was refused.
    PathRefused {
        /// The path requested.
        path: String,
        /// Why it was refused.
        reason: PathRefusal,
    },
    /// The requested line range is not inside the file.
    LinesOutOfRange {
        /// The file's path.
        path: String,
        /// The first line requested, 1-based.
        start: u32,
        /// The last line requested, inclusive.
        end: u32,
        /// The number of lines the file has.
        available: u32,
    },
    /// The file is not valid UTF-8 text.
    NotUtf8 {
        /// The file's path.
        path: String,
    },
    /// The file on disk no longer matches the digest recorded when the snapshot was made.
    SnapshotChanged {
        /// The file's path.
        path: String,
    },
    /// Git produced output the crate cannot parse, or exited unexpectedly.
    Git {
        /// The Git subcommand that failed.
        command: &'static str,
        /// What went wrong, in words.
        detail: String,
    },
    /// A file-system operation failed.
    Io {
        /// The path the operation used.
        path: PathBuf,
        /// The underlying error.
        source: std::io::Error,
    },
}

impl fmt::Display for RepositoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotARepository { path } => write!(
                f,
                "{} is not the top level of a non-bare Git work tree",
                path.display()
            ),
            Self::NotAFullRevision { given } => write!(
                f,
                "revision {given:?} is not a full commit hash (40 or 64 lowercase hexadecimal digits)"
            ),
            Self::UnknownRevision { revision } => {
                write!(f, "no commit {revision} in the repository")
            }
            Self::NotACommit { revision, found } => {
                write!(f, "{revision} is a {found}, not a commit")
            }
            Self::UnsupportedEntry { path, kind } => {
                write!(f, "{path:?} is {kind}, which a snapshot does not hold")
            }
            Self::InvalidPath { path } => write!(f, "{path:?} is not a valid snapshot path"),
            Self::GitMetadata { path } => write!(
                f,
                "{} contains a .git entry, which a snapshot never holds",
                path.display()
            ),
            Self::OutputNotEmpty { path } => write!(
                f,
                "output {} must be a missing or empty directory",
                path.display()
            ),
            Self::OutputOverlaps { path } => write!(
                f,
                "output {} is inside the repository or another snapshot",
                path.display()
            ),
            Self::UnsafeStorage { path, reason } => write!(
                f,
                "{} is refused: {reason}; objects must come only from this repository",
                path.display()
            ),
            Self::BlobTooLarge { path, size, limit } => {
                write!(f, "{path:?} is {size} bytes, over the {limit}-byte limit")
            }
            Self::SnapshotTooLarge { size, limit } => {
                write!(
                    f,
                    "the snapshot is {size} bytes, over the {limit}-byte limit"
                )
            }
            Self::PathRefused { path, reason } => write!(f, "{path:?} refused: {reason}"),
            Self::LinesOutOfRange {
                path,
                start,
                end,
                available,
            } => write!(
                f,
                "lines {start} to {end} of {path:?} are outside its {available} lines"
            ),
            Self::NotUtf8 { path } => write!(f, "{path:?} is not valid UTF-8 text"),
            Self::SnapshotChanged { path } => write!(
                f,
                "{path:?} on disk no longer matches its digest in the snapshot"
            ),
            Self::Git { command, detail } => write!(f, "git {command} failed: {detail}"),
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
        }
    }
}

impl std::error::Error for RepositoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Wraps an I/O error with the path it concerned.
pub(crate) fn io_at(path: impl Into<PathBuf>) -> impl FnOnce(std::io::Error) -> RepositoryError {
    let path = path.into();
    move |source| RepositoryError::Io { path, source }
}
