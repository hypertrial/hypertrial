//! Read-only snapshots of a target's files, with a content digest for the whole tree and for each file.

use crate::error::{PathRefusal, RepositoryError, io_at, surfaced};
use crate::lines::LineIndex;
use hypertrial_contracts::{Digest, LineRange, RelPath, Revision};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Where a snapshot's files came from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Origin {
    /// Exported from a commit of a Git repository.
    Commit(Revision),
    /// Copied from a plain directory, such as a changed version of the target.
    Directory,
}

/// One file recorded in a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileEntry {
    executable: bool,
    digest: Digest,
}

impl FileEntry {
    /// An entry for a file with the given mode and bytes.
    pub(crate) fn new(executable: bool, digest: Digest) -> Self {
        Self { executable, digest }
    }

    /// Whether the file is executable (Git mode `100755`).
    pub fn executable(&self) -> bool {
        self.executable
    }

    /// SHA-256 of the file's bytes.
    pub fn digest(&self) -> Digest {
        self.digest
    }

    /// The file's mode as Git writes it: `100755` or `100644`.
    pub fn mode(&self) -> &'static str {
        if self.executable { "100755" } else { "100644" }
    }
}

/// The largest file a snapshot holds, in bytes. A larger file is refused before any of its bytes are written or read.
pub const MAX_BLOB_BYTES: u64 = 16 * 1024 * 1024;

/// The largest total size of a snapshot's files, in bytes. A larger snapshot is refused before any file is written.
pub const MAX_SNAPSHOT_BYTES: u64 = 256 * 1024 * 1024;

/// The files of a snapshot, keyed by path in byte order.
pub(crate) type Manifest = BTreeMap<RelPath, FileEntry>;

/// The text of a file or of some of its lines, with the digest of the whole file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceText {
    /// The file's path in the snapshot.
    pub path: RelPath,
    /// The lines returned, 1-based and inclusive. For a whole non-empty file, its full range. `None` only for an
    /// empty file read whole.
    pub lines: Option<LineRange>,
    /// The text of those lines, with their line terminators.
    pub text: String,
    /// SHA-256 of the whole file's bytes, as a contracts `Source` record needs it.
    pub content_digest: Digest,
}

/// A read-only directory holding the files of one tree, with a digest for the tree.
///
/// The tree digest is SHA-256 over one line per file in path order, `"<mode> <file digest> <path>\n"`, so it does
/// not depend on where the snapshot sits on disk. Empty directories are not part of a snapshot. Every read checks
/// the file on disk against its recorded digest, so a file changed after export is refused.
#[derive(Debug)]
pub struct Snapshot {
    root: PathBuf,
    origin: Origin,
    manifest: Manifest,
    digest: Digest,
}

impl Snapshot {
    /// Builds a snapshot from files already written under `root`.
    pub(crate) fn from_manifest(root: PathBuf, origin: Origin, manifest: Manifest) -> Self {
        let digest = manifest_digest(&manifest);
        Self {
            root,
            origin,
            manifest,
            digest,
        }
    }

    /// The directory holding the snapshot.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where the snapshot's files came from.
    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    /// The digest of the whole tree.
    pub fn digest(&self) -> Digest {
        self.digest
    }

    /// The files in path order.
    pub fn files(&self) -> impl Iterator<Item = (&RelPath, &FileEntry)> {
        self.manifest.iter()
    }

    /// The entry for `path`, when the snapshot holds that file.
    pub fn file(&self, path: &RelPath) -> Option<&FileEntry> {
        self.manifest.get(path)
    }

    /// Reads a file's text, or some of its lines, from the snapshot.
    ///
    /// `path` must be a normalised relative path that the snapshot holds. Absolute paths, `..` segments, paths
    /// that name no file in the snapshot, and paths with a symbolic link on them are refused.
    pub fn read_source(
        &self,
        path: &str,
        lines: Option<LineRange>,
    ) -> Result<SourceText, RepositoryError> {
        let relative = RelPath::new(path).map_err(|_| refused(path, PathRefusal::Malformed))?;
        let entry = self
            .manifest
            .get(&relative)
            .ok_or_else(|| refused(path, PathRefusal::NotInSnapshot))?;
        let bytes = self.read_checked(&relative, entry)?;
        let text = String::from_utf8(bytes).map_err(|_| RepositoryError::NotUtf8 {
            path: path.to_owned(),
        })?;
        let index = LineIndex::new(&text);
        let available = index.line_count();
        let whole = LineRange::new(1, available.max(1)).ok();
        let (text, lines) = match lines {
            None => (text, whole.filter(|_| available > 0)),
            Some(range) => {
                let (start, end) =
                    index
                        .byte_range(range)
                        .ok_or_else(|| RepositoryError::LinesOutOfRange {
                            path: path.to_owned(),
                            start: range.start(),
                            end: range.end(),
                            available,
                        })?;
                (text[start..end].to_owned(), Some(range))
            }
        };
        Ok(SourceText {
            path: relative,
            lines,
            text,
            content_digest: entry.digest,
        })
    }

    /// The bytes of a file the snapshot holds, checked against its recorded digest.
    pub(crate) fn read_bytes(&self, path: &RelPath) -> Result<Vec<u8>, RepositoryError> {
        let entry = self
            .manifest
            .get(path)
            .ok_or_else(|| refused(path.as_str(), PathRefusal::NotInSnapshot))?;
        self.read_checked(path, entry)
    }

    /// Reads `path` after checking every component on disk is a directory or the file itself, not a symbolic
    /// link, and that the bytes still match the recorded digest.
    fn read_checked(&self, path: &RelPath, entry: &FileEntry) -> Result<Vec<u8>, RepositoryError> {
        let mut current = self.root.clone();
        for component in path.as_str().split('/') {
            current.push(component);
            let metadata = match fs::symlink_metadata(&current) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Err(RepositoryError::SnapshotChanged {
                        path: path.as_str().to_owned(),
                    });
                }
                Err(error) => return Err(io_at(&current)(error)),
            };
            if metadata.file_type().is_symlink() {
                return Err(refused(path.as_str(), PathRefusal::Symlink));
            }
        }
        let metadata = fs::metadata(&current).map_err(io_at(&current))?;
        if !metadata.is_file() {
            return Err(refused(path.as_str(), PathRefusal::NotAFile));
        }
        if metadata.len() > MAX_BLOB_BYTES {
            return Err(RepositoryError::BlobTooLarge {
                path: path.as_str().to_owned(),
                size: metadata.len(),
                limit: MAX_BLOB_BYTES,
            });
        }
        let bytes = fs::read(&current).map_err(io_at(&current))?;
        if Digest::of_bytes(&bytes) != entry.digest {
            return Err(RepositoryError::SnapshotChanged {
                path: path.as_str().to_owned(),
            });
        }
        Ok(bytes)
    }

    /// Copies a plain directory into a new snapshot at `out`. Symbolic links, special files and `.git` entries
    /// are refused, so the snapshot holds regular files only. `out` must be missing or empty and must not be
    /// inside `source`.
    pub fn copy_directory(source: &Path, out: &Path) -> Result<Self, RepositoryError> {
        copy_directory_avoiding(source, out, &[])
    }
}

/// The refusal of `path` for `reason`.
pub(crate) fn refused(path: &str, reason: PathRefusal) -> RepositoryError {
    RepositoryError::PathRefused {
        path: path.to_owned(),
        reason,
    }
}

/// The digest of a manifest: SHA-256 over `"<mode> <file digest> <path>\n"` for each file in path order.
pub(crate) fn manifest_digest(manifest: &Manifest) -> Digest {
    let mut text = String::new();
    for (path, entry) in manifest {
        text.push_str(&format!(
            "{} {} {}\n",
            entry.mode(),
            entry.digest,
            path.as_str()
        ));
    }
    Digest::of_bytes(text.as_bytes())
}

/// Creates `out` as an empty directory, refusing it when it exists and is not empty, or lies inside one of
/// `avoid`. The overlap check runs before anything is created.
pub(crate) fn prepare_output(out: &Path, avoid: &[&Path]) -> Result<(), RepositoryError> {
    let resolved = resolve_missing_tail(out)?;
    for root in avoid {
        let root = root.canonicalize().map_err(io_at(root))?;
        if resolved.starts_with(&root) {
            return Err(RepositoryError::OutputOverlaps {
                path: out.to_owned(),
            });
        }
    }
    match fs::symlink_metadata(out) {
        Ok(metadata) => {
            if !metadata.is_dir() || fs::read_dir(out).map_err(io_at(out))?.next().is_some() {
                return Err(RepositoryError::OutputNotEmpty {
                    path: out.to_owned(),
                });
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(out).map_err(io_at(out))?;
        }
        Err(error) => return Err(io_at(out)(error)),
    }
    Ok(())
}

/// The path of `out` with its existing ancestor made canonical, so a symbolic link cannot hide an overlap. A relative
/// `out` whose parent is the working directory resolves through `.`.
fn resolve_missing_tail(out: &Path) -> Result<PathBuf, RepositoryError> {
    let mut existing = out.to_path_buf();
    let mut tail: Vec<OsString> = Vec::new();
    while fs::symlink_metadata(&existing).is_err() {
        let name = existing
            .file_name()
            .ok_or_else(|| RepositoryError::OutputNotEmpty {
                path: out.to_owned(),
            })?
            .to_owned();
        tail.push(name);
        existing.pop();
        if existing.as_os_str().is_empty() {
            existing.push(".");
        }
    }
    let mut resolved = existing.canonicalize().map_err(io_at(&existing))?;
    for name in tail.iter().rev() {
        resolved.push(name);
    }
    Ok(resolved)
}

/// Writes one snapshot file under `out`, creating its directories, and makes it read-only.
pub(crate) fn write_file(
    out: &Path,
    path: &RelPath,
    executable: bool,
    content: &[u8],
) -> Result<(), RepositoryError> {
    use std::io::Write;
    let target = out.join(path.as_str());
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(io_at(parent))?;
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&target)
        .map_err(io_at(&target))?;
    file.write_all(content).map_err(io_at(&target))?;
    drop(file);
    let mode = if executable { 0o555 } else { 0o444 };
    fs::set_permissions(&target, fs::Permissions::from_mode(mode)).map_err(io_at(&target))
}

/// Copies `source` into `out` as a snapshot, refusing overlaps with `avoid` and with `source` itself.
pub(crate) fn copy_directory_avoiding(
    source: &Path,
    out: &Path,
    avoid: &[&Path],
) -> Result<Snapshot, RepositoryError> {
    let source_root = source.canonicalize().map_err(io_at(source))?;
    let mut all_avoid: Vec<&Path> = avoid.to_vec();
    all_avoid.push(&source_root);
    let mut found = Vec::new();
    collect_files(&source_root, "", &mut found)?;
    // Sizes are checked from metadata before anything is written, so an oversize copy leaves nothing behind.
    let mut total: u64 = 0;
    for (path, _, size) in &found {
        if *size > MAX_BLOB_BYTES {
            return Err(RepositoryError::BlobTooLarge {
                path: path.as_str().to_owned(),
                size: *size,
                limit: MAX_BLOB_BYTES,
            });
        }
        total = total.saturating_add(*size);
    }
    if total > MAX_SNAPSHOT_BYTES {
        return Err(RepositoryError::SnapshotTooLarge {
            size: total,
            limit: MAX_SNAPSHOT_BYTES,
        });
    }
    prepare_output(out, &all_avoid)?;
    let mut manifest = Manifest::new();
    for (path, file, _) in found {
        let bytes = fs::read(&file).map_err(io_at(&file))?;
        let metadata = fs::metadata(&file).map_err(io_at(&file))?;
        // Git's rule: a file is executable when its owner may execute it. The group and other bits do not count.
        let entry = FileEntry::new(
            metadata.permissions().mode() & 0o100 != 0,
            Digest::of_bytes(&bytes),
        );
        write_file(out, &path, entry.executable, &bytes)?;
        manifest.insert(path, entry);
    }
    let root = out.canonicalize().map_err(io_at(out))?;
    Ok(Snapshot::from_manifest(root, Origin::Directory, manifest))
}

/// Lists the regular files under `dir` in name order with their sizes, refusing links, special files and `.git`
/// entries.
fn collect_files(
    dir: &Path,
    relative: &str,
    found: &mut Vec<(RelPath, PathBuf, u64)>,
) -> Result<(), RepositoryError> {
    let mut names = fs::read_dir(dir)
        .map_err(io_at(dir))?
        .map(|entry| entry.map(|entry| entry.file_name()).map_err(io_at(dir)))
        .collect::<Result<Vec<_>, _>>()?;
    names.sort();
    for name in names {
        let child = dir.join(&name);
        let name_text = name.to_str().ok_or_else(|| RepositoryError::InvalidPath {
            path: surfaced(&child.to_string_lossy()),
        })?;
        if name_text.eq_ignore_ascii_case(".git") {
            return Err(RepositoryError::GitMetadata {
                path: dir.to_owned(),
            });
        }
        let joined = if relative.is_empty() {
            name_text.to_owned()
        } else {
            format!("{relative}/{name_text}")
        };
        let metadata = fs::symlink_metadata(&child).map_err(io_at(&child))?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            return Err(RepositoryError::UnsupportedEntry {
                path: joined,
                kind: "a symbolic link",
            });
        } else if file_type.is_dir() {
            collect_files(&child, &joined, found)?;
        } else if file_type.is_file() {
            let path = RelPath::new(&joined).map_err(|_| RepositoryError::InvalidPath {
                path: surfaced(&joined),
            })?;
            found.push((path, child, metadata.len()));
        } else {
            return Err(RepositoryError::UnsupportedEntry {
                path: joined,
                kind: "not a regular file or directory",
            });
        }
    }
    Ok(())
}
