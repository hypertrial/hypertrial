//! The on-disk store of one target: records, logs, network manifests, heads and id counters, under a state directory.
//!
//! Layout, below `<state>/targets/<target>/`:
//!
//! ```text
//! objects/<aa>/<sha256>.json   one record, RFC 8785 bytes; the name is the SHA-256 of those bytes
//! logs/<aa>/<sha256>.log       one log, raw bytes; the name is the SHA-256 of those bytes
//! networks/<sha256>.json       one network manifest, RFC 8785 bytes; the name is the SHA-256 of those bytes
//! revisions/<revision>/HEAD    the network digest that is the current head of the revision, 64 hex, no newline
//! ids.json                     the id counters, canonical JSON
//! .lock                        held by an open Store; a second open fails with Error::Locked
//! ```
//!
//! `<aa>` is the first two hex digits of the digest. Writes are atomic: a temp sibling in the same directory is written,
//! synced, renamed over the name, and the directory is synced. Objects are written once and never overwritten. A
//! network is committed when its manifest is written and HEAD names it, in that order.
//!
//! A `Store` holds the target's lock for its whole life. Opening a target that another `Store` holds fails at once.
//! Symbolic links are refused at and below the target directory. The state directory itself may be a link, because the
//! operating system may place it behind one (macOS `/var`), and the refusal applies to what the store writes.

mod ids;
mod journal;
mod lock;
mod logs;
mod manifest;
mod network;
mod objects;
mod report;
mod run;

pub use journal::Journal;
pub use manifest::{NETWORK_FORMAT, NetworkManifest, NetworkOrigin, Previous, RecordRef};
pub use report::{Fault, StoreReport};
pub use run::{RUN_FORMAT, RunManifest, RunMode};

use crate::Error;
use hypertrial_contracts::Digest;
use report::relative;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The directories a target holds, besides `ids.json` and `.lock`.
const DIRECTORIES: [&str; 4] = ["objects", "logs", "networks", "revisions"];
const LOCK_FILE: &str = ".lock";
const IDS_FILE: &str = "ids.json";

/// The store of one target. Holding it holds the target's lock.
///
/// Every method takes `&self`, and the lock is released when the value is dropped.
#[derive(Debug)]
pub struct Store {
    root: PathBuf,
    _lock: fs::File,
    temps: AtomicU64,
}

impl Store {
    /// Creates the target's directories under `state_dir` if they are missing, then opens the target.
    ///
    /// Fails when the target name is invalid, when a directory on the way is a symbolic link, or when the target is
    /// already open elsewhere.
    pub fn create(state_dir: &Path, target: &str) -> Result<Self, Error> {
        validate_target(target)?;
        fs::create_dir_all(state_dir).map_err(|source| io_error(state_dir, source))?;
        let targets = state_dir.join("targets");
        ensure_dir(&targets)?;
        let root = targets.join(target);
        ensure_dir(&root)?;
        for directory in DIRECTORIES {
            ensure_dir(&root.join(directory))?;
        }
        Self::open(state_dir, target)
    }

    /// Opens an existing target and takes its lock.
    ///
    /// Fails with [`Error::NoStore`] when the target directory is absent, with [`Error::Locked`] when another open
    /// `Store` holds the lock, and with [`Error::Symlink`] when the target directory or its lock file is a link.
    pub fn open(state_dir: &Path, target: &str) -> Result<Self, Error> {
        validate_target(target)?;
        let targets = state_dir.join("targets");
        refuse_symlink(&targets)?;
        let root = targets.join(target);
        match fs::symlink_metadata(&root) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(Error::Symlink { path: root }),
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(Error::Corrupt {
                    path: root,
                    reason: "the target path is not a directory".to_owned(),
                });
            }
            Err(source) if source.kind() == io::ErrorKind::NotFound => {
                return Err(Error::NoStore { path: root });
            }
            Err(source) => return Err(io_error(&root, source)),
        }
        let lock_path = root.join(LOCK_FILE);
        refuse_symlink(&lock_path)?;
        let lock = lock::acquire(&lock_path)?;
        Ok(Self {
            root,
            _lock: lock,
            temps: AtomicU64::new(0),
        })
    }

    /// Checks every entry of the store and returns every fault, not only the first. Temp files left by an interrupted
    /// write are not faults: they are listed in [`StoreReport::ignored`].
    pub fn verify(&self) -> StoreReport {
        let mut report = StoreReport::default();
        for (path, name, kind) in self.entries(&self.root, &mut report) {
            if name == LOCK_FILE {
                continue;
            }
            if name == IDS_FILE && kind.is_file() {
                if let Err(error) = self.read_counters() {
                    report.push_error(&self.root, &error);
                }
                continue;
            }
            if kind.is_dir() && DIRECTORIES.contains(&name.as_str()) {
                match name.as_str() {
                    "objects" => {
                        self.verify_sharded(&path, "json", &mut report, |store, digest| {
                            store.get_record(digest).map(drop)
                        })
                    }
                    "logs" => self.verify_sharded(&path, "log", &mut report, |store, digest| {
                        store.get_log(digest).map(drop)
                    }),
                    "networks" => self.verify_networks(&path, &mut report),
                    _ => self.verify_revisions(&path, &mut report),
                }
                continue;
            }
            report.fault(relative(&self.root, &path), "unexpected entry");
        }
        report.sort();
        report
    }

    /// The directory of the target. Used by the store's own modules.
    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    /// Creates `parts` below the target directory, one level at a time, refusing symbolic links. Returns the directory.
    pub(super) fn ensure_dirs(&self, parts: &[&str]) -> Result<PathBuf, Error> {
        let mut dir = self.root.clone();
        for part in parts {
            dir.push(part);
            ensure_dir(&dir)?;
        }
        Ok(dir)
    }

    /// Refuses a symbolic link at any component of `path` below the target directory. Missing components are fine.
    pub(super) fn check_path(&self, path: &Path) -> Result<(), Error> {
        let relative_path = path.strip_prefix(&self.root).map_err(|_| Error::Corrupt {
            path: path.to_owned(),
            reason: "the path is outside the target".to_owned(),
        })?;
        let mut current = self.root.clone();
        for component in relative_path.components() {
            let Component::Normal(part) = component else {
                return Err(Error::Corrupt {
                    path: path.to_owned(),
                    reason: "the path is not normalised".to_owned(),
                });
            };
            current.push(part);
            match fs::symlink_metadata(&current) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(Error::Symlink { path: current });
                }
                Ok(_) => {}
                Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(source) => return Err(io_error(&current, source)),
            }
        }
        Ok(())
    }

    /// Reads a whole file below the target directory. A missing file is [`Error::Missing`].
    pub(super) fn read_file(&self, path: &Path) -> Result<Vec<u8>, Error> {
        self.check_path(path)?;
        fs::read(path).map_err(|source| match source.kind() {
            io::ErrorKind::NotFound => Error::Missing {
                path: path.to_owned(),
            },
            _ => io_error(path, source),
        })
    }

    /// Writes `bytes` to `dest` through a temp sibling, replacing whatever `dest` held.
    pub(super) fn write_atomic(&self, dest: &Path, bytes: &[u8]) -> Result<(), Error> {
        self.check_path(dest)?;
        let Some(directory) = dest.parent() else {
            return Err(Error::Corrupt {
                path: dest.to_owned(),
                reason: "the file has no directory".to_owned(),
            });
        };
        let name = dest
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let serial = self.temps.fetch_add(1, Ordering::Relaxed);
        let temp = directory.join(format!(".{name}.tmp-{}-{serial}", std::process::id()));
        if let Err(source) = write_then_rename(&temp, dest, directory, bytes) {
            let _ = fs::remove_file(&temp);
            return Err(io_error(dest, source));
        }
        Ok(())
    }

    /// Writes an object once. The same bytes already in place are accepted. Different bytes under the same name are
    /// a [`Error::Conflict`], and the existing file is left alone.
    pub(super) fn write_once(&self, dest: &Path, bytes: &[u8]) -> Result<(), Error> {
        self.check_path(dest)?;
        match fs::read(dest) {
            Ok(existing) if existing == bytes => Ok(()),
            Ok(_) => Err(Error::Conflict {
                path: dest.to_owned(),
            }),
            Err(source) if source.kind() == io::ErrorKind::NotFound => {
                self.write_atomic(dest, bytes)
            }
            Err(source) => Err(io_error(dest, source)),
        }
    }

    /// The path of a digest-named file in a sharded directory: `<dir>/<aa>/<hex>.<extension>`.
    pub(super) fn sharded_path(
        &self,
        directory: &str,
        digest: &Digest,
        extension: &str,
    ) -> PathBuf {
        let hex = digest.to_string();
        self.root
            .join(directory)
            .join(&hex[..2])
            .join(format!("{hex}.{extension}"))
    }

    /// Lists the entries of `dir`, sorted by name. Symbolic links are reported and skipped. Temp files are listed in
    /// the report's `ignored` and skipped.
    fn entries(
        &self,
        dir: &Path,
        report: &mut StoreReport,
    ) -> Vec<(PathBuf, String, fs::FileType)> {
        let listing = match fs::read_dir(dir) {
            Ok(listing) => listing,
            Err(source) => {
                report.fault(relative(&self.root, dir), format!("cannot list: {source}"));
                return Vec::new();
            }
        };
        let mut found = Vec::new();
        for entry in listing {
            let entry = match entry {
                Ok(entry) => entry,
                Err(source) => {
                    report.fault(relative(&self.root, dir), format!("cannot list: {source}"));
                    continue;
                }
            };
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(source) => {
                    report.fault(
                        relative(&self.root, &path),
                        format!("cannot read type: {source}"),
                    );
                    continue;
                }
            };
            if kind.is_symlink() {
                report.fault(relative(&self.root, &path), "symbolic link refused");
            } else if is_temp(&name) {
                report.ignore(relative(&self.root, &path));
            } else {
                found.push((path, name, kind));
            }
        }
        found.sort_by(|a, b| a.1.cmp(&b.1));
        found
    }

    /// Verifies a sharded directory of digest-named files, calling `check` on each digest.
    fn verify_sharded(
        &self,
        dir: &Path,
        extension: &str,
        report: &mut StoreReport,
        check: impl Fn(&Self, &Digest) -> Result<(), Error>,
    ) {
        for (shard, shard_name, kind) in self.entries(dir, report) {
            if !kind.is_dir() || shard_name.len() != 2 {
                report.fault(relative(&self.root, &shard), "unexpected entry");
                continue;
            }
            for (file, name, kind) in self.entries(&shard, report) {
                match digest_from_name(&name, extension) {
                    Some(digest)
                        if kind.is_file() && digest.to_string().starts_with(&shard_name) =>
                    {
                        if let Err(error) = check(self, &digest) {
                            report.push_error(&self.root, &error);
                        }
                    }
                    _ => report.fault(relative(&self.root, &file), "unexpected name"),
                }
            }
        }
    }

    /// Verifies the network manifests, each by loading the whole network it names.
    fn verify_networks(&self, dir: &Path, report: &mut StoreReport) {
        for (file, name, kind) in self.entries(dir, report) {
            match digest_from_name(&name, "json") {
                Some(digest) if kind.is_file() => {
                    if let Err(error) = self.load_by_digest(&digest) {
                        report.push_error(&self.root, &error);
                    }
                }
                _ => report.fault(relative(&self.root, &file), "unexpected name"),
            }
        }
    }

    /// Verifies each revision directory: its name is a revision, it holds only HEAD, and HEAD loads.
    fn verify_revisions(&self, dir: &Path, report: &mut StoreReport) {
        for (revision_dir, name, kind) in self.entries(dir, report) {
            let revision = match hypertrial_contracts::Revision::new(&name) {
                Ok(revision) if kind.is_dir() => revision,
                _ => {
                    report.fault(relative(&self.root, &revision_dir), "unexpected entry");
                    continue;
                }
            };
            for (file, child, child_kind) in self.entries(&revision_dir, report) {
                if child != "HEAD" || !child_kind.is_file() {
                    report.fault(relative(&self.root, &file), "unexpected entry");
                }
            }
            if let Err(error) = self.load_network(&revision) {
                report.push_error(&self.root, &error);
            }
        }
    }
}

/// Creates a directory if it is missing. A symbolic link or a file in its place is refused.
fn ensure_dir(path: &Path) -> Result<(), Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(Error::Symlink {
            path: path.to_owned(),
        }),
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(Error::Corrupt {
            path: path.to_owned(),
            reason: "expected a directory".to_owned(),
        }),
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(path).map_err(|source| io_error(path, source))
        }
        Err(source) => Err(io_error(path, source)),
    }
}

/// Refuses a symbolic link at `path`. A missing path is fine.
fn refuse_symlink(path: &Path) -> Result<(), Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(Error::Symlink {
            path: path.to_owned(),
        }),
        Ok(_) => Ok(()),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(io_error(path, source)),
    }
}

/// A target name is one path component: a letter or digit, then letters, digits, `_`, `.` or `-`, at most 63 bytes.
/// That rule keeps `..`, `/` and other separators out of the path.
fn validate_target(name: &str) -> Result<(), Error> {
    let mut chars = name.chars();
    let valid = name.len() <= 63
        && chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    if valid {
        Ok(())
    } else {
        Err(Error::InvalidTarget {
            name: name.to_owned(),
        })
    }
}

/// Writes the temp file, syncs it, renames it over `dest`, and syncs the directory.
fn write_then_rename(temp: &Path, dest: &Path, directory: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)?;
    io::Write::write_all(&mut file, bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(temp, dest)?;
    fs::File::open(directory)?.sync_all()
}

/// Whether `name` is a temp file the atomic writer leaves behind: a dot name with `.tmp-` in it.
fn is_temp(name: &str) -> bool {
    name.starts_with('.') && name.contains(".tmp-")
}

/// The digest a file name holds, when the name is `<64 hex>.<extension>`.
fn digest_from_name(name: &str, extension: &str) -> Option<Digest> {
    let stem = name.strip_suffix(extension)?.strip_suffix('.')?;
    Digest::from_hex(stem).ok()
}

/// Wraps a filesystem error with the path it concerns.
fn io_error(path: &Path, source: io::Error) -> Error {
    Error::Io {
        path: path.to_owned(),
        source,
    }
}
