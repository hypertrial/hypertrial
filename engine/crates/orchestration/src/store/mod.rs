//! The on-disk store of one target: records, logs, network manifests, heads and id counters, under a state directory.
//!
//! Layout, below `<state>/targets/<target>/`:
//!
//! ```text
//! objects/<aa>/<sha256>.json   one record, RFC 8785 bytes; the name is the SHA-256 of those bytes
//! logs/<aa>/<sha256>.log       one log, verbatim bytes; the name is the SHA-256 of those bytes
//! networks/<sha256>.json       one network manifest, RFC 8785 bytes; the name is the SHA-256 of those bytes
//! revisions/<revision>/HEAD    the network digest that heads the revision: 64 hex, no newline
//! revisions/<revision>/history/<sha256>.transition  prior and successor network and report digests
//! runs/<run>/journal.jsonl     one run's model calls: JSON lines of intents and transfers
//! runs/<run>/index.jsonl       one run's index: opaque JSON-lines text, written by the build loop
//! ids.json                     the id counters, canonical JSON, one counter per IdKind
//! .lock                        held by an open store: exclusive for a writer, shared for a read-only verify
//! ```
//!
//! `<aa>` is the first two hex digits of the digest. `<run>` is a run identifier, `run-NNNN`. Writes are atomic: a temp
//! sibling in the same directory is written, synced, renamed over the name, and the directory is synced. Objects are
//! written once and never overwritten. A network is committed when its manifest is written and HEAD names it, in that
//! order. A run directory holds only the two files above, which are only appended to: an append first truncates a torn last
//! line, then appends. See [`RunDir`].
//!
//! Access. [`Store::open`] takes the exclusive lock, sweeps the temp files that interrupted writes left behind, and
//! refuses a store whose id counters are missing, or whose counter for any kind is below an identifier already issued
//! in a network manifest or a run directory. [`Store::open_read_only`] takes the shared lock, writes nothing and sweeps
//! nothing. Its [`Store::verify`] reports those problems as faults. A store with no lock file is checked without a
//! lock and reports that as a notice; the lock file is not created.
//!
//! Symbolic links are refused at and below the target directory. The state directory itself may be a link, because
//! the operating system may place it behind one (macOS `/var`).
//!
//! Limits. A file over its limit is never read: it is a fault (or, when written, an error). The limits are the
//! constants below. `.DS_Store` files are skipped everywhere and are neither faults nor notices.

mod blobs;
mod ids;
mod journal;
mod lock;
mod logs;
mod manifest;
mod network;
mod objects;
mod report;
mod run;
mod transitions;

pub(crate) use journal::Pairs;
pub use journal::{JournalEntry, TransferOutcome};
pub use manifest::{NETWORK_FORMAT, NetworkManifest, NetworkOrigin, Previous, RecordRef};
pub use report::{Fault, Notice, StoreReport};
pub(crate) use run::IndexRules;
pub use run::{RUN_FORMAT, RunCalls, RunDir, RunManifest};

use crate::Error;
use hypertrial_contracts::{Digest, Record, RecordId};
use network::Audit;
use report::relative;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The most bytes of one record object the store reads or writes.
pub const MAX_OBJECT_BYTES: u64 = 4 * 1024 * 1024;
/// The most bytes of one engine report the store reads or writes.
pub const MAX_REPORT_BYTES: u64 = 16 * 1024 * 1024;
/// The most bytes of one log the store reads or writes.
pub const MAX_LOG_BYTES: u64 = 64 * 1024 * 1024;

/// The largest search result, in bytes. A file over it is refused before it is read.
pub const MAX_SEARCH_BYTES: u64 = 16 * 1024 * 1024;

/// The largest rejected-output record, in bytes. A file over it is refused before it is read.
pub const MAX_REJECTED_BYTES: u64 = 64 * 1024;
/// The most bytes of one network manifest the store reads or writes.
pub const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
/// The most bytes of the id counter file.
pub const MAX_IDS_BYTES: u64 = 64 * 1024;
/// The most bytes of a HEAD file. A HEAD holds 64 hex digits.
pub const MAX_HEAD_BYTES: u64 = 256;
/// The most bytes of one journal file.
pub const MAX_JOURNAL_BYTES: u64 = 256 * 1024 * 1024;
/// The most bytes of one journal line, without its newline.
pub const MAX_JOURNAL_LINE_BYTES: u64 = 1024 * 1024;
/// The most bytes of one run's index file.
pub const MAX_INDEX_BYTES: u64 = 256 * 1024 * 1024;
/// The most bytes of one line of a run's index, without its newline.
pub const MAX_INDEX_LINE_BYTES: u64 = 1024 * 1024;

/// The directories a target holds, besides `ids.json` and `.lock`.
const DIRECTORIES: [&str; 8] = [
    "objects",
    "logs",
    "networks",
    "revisions",
    "runs",
    "search",
    "rejected",
    "reports",
];
const LOCK_FILE: &str = ".lock";
const IDS_FILE: &str = "ids.json";
const DS_STORE: &str = ".DS_Store";

/// How the store holds its target.
#[derive(Debug)]
enum Access {
    /// A writer holds the exclusive lock.
    Exclusive { _lock: fs::File },
    /// A reader holds the shared lock.
    Shared { _lock: fs::File },
    /// There is no lock file, so nothing holds the target. Only reading is allowed.
    Unlocked,
}

/// The store of one target. Holding a writer holds the target's lock until the value is dropped.
#[derive(Debug)]
pub struct Store {
    root: PathBuf,
    access: Access,
    temps: AtomicU64,
    notices: Vec<Notice>,
    /// The repairs that writes made: each torn last line that an append removed. A caller takes them with
    /// [`Store::take_repairs`], so a build reports them whether it finishes or fails.
    repairs: Mutex<Vec<Notice>>,
}

/// An entry of a directory, as the walks see it.
struct Entry {
    path: PathBuf,
    name: String,
    kind: fs::FileType,
}

/// What a verification walk collected from the store, for the cross-checks that need every walk to finish.
#[derive(Default)]
struct Walk {
    records: BTreeMap<Digest, Record>,
    logs: BTreeSet<Digest>,
    referenced: BTreeSet<Digest>,
    /// The logs that a run's index names: replies, stages, checks, check outcomes and the run manifest.
    index_logs: BTreeSet<Digest>,
    /// The records that a run's index names: the records each check wrote before its index entry.
    index_objects: BTreeSet<Digest>,
    /// The engine reports that check properly, by digest.
    reports: BTreeSet<Digest>,
    /// The engine reports that a HEAD names.
    head_reports: BTreeSet<Digest>,
    /// Ancestry from successfully audited manifests.
    ancestry: BTreeMap<Digest, (hypertrial_contracts::Revision, Option<Previous>)>,
    ids: Vec<RecordId>,
}

impl Store {
    /// Creates the target's directories under `state_dir` if they are missing, opens it for writing, and writes zero
    /// id counters if `ids.json` is absent.
    ///
    /// Fails when the target name is invalid, when a directory on the way is a symbolic link, when the target is
    /// already open for writing elsewhere, or when the target holds records but no id counters.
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
        let store = Self::open(state_dir, target)?;
        store.ensure_counters()?;
        Ok(store)
    }

    /// Opens an existing target for writing: takes the exclusive lock, refuses a store whose id counters are missing
    /// while it holds records, refuses a counter below an identifier already issued, and sweeps the temp files left by
    /// interrupted writes. Each swept file is recorded as a notice that only a [`Store::verify`] on this same instance reports; the
    /// CLI does not print it.
    ///
    /// The issued identifiers are read from the network manifests and the run directory names, which costs one read of
    /// each manifest. Objects are not read here; [`Store::verify`] checks them.
    ///
    /// Fails with [`Error::NoStore`] when the target directory is absent, with [`Error::Locked`] when another store
    /// holds the lock, and with [`Error::Symlink`] when the target directory or its lock file is a link. A counter
    /// below an issued identifier, or a manifest that cannot be read, is [`Error::Corrupt`] on `ids.json` or on the
    /// manifest: opening would otherwise let an identifier be handed out again.
    pub fn open(state_dir: &Path, target: &str) -> Result<Self, Error> {
        let root = target_root(state_dir, target)?;
        let lock_path = root.join(LOCK_FILE);
        refuse_symlink(&lock_path)?;
        let lock = lock::acquire(&lock_path)?;
        let mut store = Self {
            root,
            access: Access::Exclusive { _lock: lock },
            temps: AtomicU64::new(0),
            notices: Vec::new(),
            repairs: Mutex::new(Vec::new()),
        };
        store.refuse_missing_counters()?;
        store.refuse_behind_issued()?;
        store.notices = store.sweep_temps()?;
        Ok(store)
    }

    /// Opens an existing target read-only: takes the shared lock, writes nothing, and sweeps nothing. A target with no
    /// lock file is opened without a lock, and [`Store::verify`] says so in a notice. The lock file is not created.
    ///
    /// Fails like [`Store::open`], and with [`Error::Locked`] while a writer holds the exclusive lock.
    pub fn open_read_only(state_dir: &Path, target: &str) -> Result<Self, Error> {
        let root = target_root(state_dir, target)?;
        let lock_path = root.join(LOCK_FILE);
        refuse_symlink(&lock_path)?;
        let (access, notices) = match lock::acquire_shared(&lock_path)? {
            Some(lock) => (Access::Shared { _lock: lock }, Vec::new()),
            None => (
                Access::Unlocked,
                vec![Notice {
                    path: LOCK_FILE.to_owned(),
                    reason:
                        "no lock file: nothing holds the target, so it was checked without a lock"
                            .to_owned(),
                }],
            ),
        };
        Ok(Self {
            root,
            access,
            temps: AtomicU64::new(0),
            notices,
            repairs: Mutex::new(Vec::new()),
        })
    }

    /// Checks every entry of the store and returns every fault, not only the first. Faults are deduplicated: one
    /// problem found by two walks is reported once. Notices are not faults: temp files, unreferenced objects and logs,
    /// and a missing lock file.
    pub fn verify(&self) -> StoreReport {
        let mut report = StoreReport {
            faults: Vec::new(),
            notices: self.notices.clone(),
        };
        let mut walk = Walk::default();
        let mut ids_present = false;
        for entry in self.entries(&self.root, &mut report) {
            if entry.name == IDS_FILE && entry.kind.is_file() {
                ids_present = true;
            } else if entry.name != LOCK_FILE
                && !(entry.kind.is_dir() && DIRECTORIES.contains(&entry.name.as_str()))
            {
                report.fault(self.rel(&entry.path), "unexpected entry");
            }
        }
        self.verify_objects(&mut report, &mut walk);
        self.verify_logs(&mut report, &mut walk);
        self.verify_blobs(&mut report);
        self.verify_reports(&mut report, &mut walk);
        self.verify_networks(&mut report, &mut walk);
        self.verify_revisions(&mut report, &mut walk);
        self.verify_runs(&mut report, &mut walk);
        self.verify_counters(&mut report, &walk, ids_present);
        self.verify_reachability(&mut report, &walk);
        report.sort();
        report
    }

    /// Records a repair that a write made. Used by the store's own modules.
    pub(super) fn record_repair(&self, notice: &Notice) {
        lock_repairs(&self.repairs).push(notice.clone());
    }

    /// Returns the repairs that writes made since the last call, in order, and forgets them. A repair is a torn last line
    /// that an append removed, so each one is a notice: the build puts them in its report, and the CLI prints them even
    /// when the build fails.
    pub fn take_repairs(&self) -> Vec<Notice> {
        std::mem::take(&mut *lock_repairs(&self.repairs))
    }

    /// The directory of the target. Used by the store's own modules.
    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    /// Fails unless this store holds the exclusive lock. Every write goes through this check.
    pub(super) fn require_exclusive(&self) -> Result<(), Error> {
        match self.access {
            Access::Exclusive { .. } => Ok(()),
            Access::Shared { .. } | Access::Unlocked => Err(Error::ReadOnly {
                path: self.root.clone(),
            }),
        }
    }

    /// Creates `parts` below the target directory, one level at a time, refusing symbolic links. Returns the directory.
    pub(super) fn ensure_dirs(&self, parts: &[&str]) -> Result<PathBuf, Error> {
        self.require_exclusive()?;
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

    /// Reads a file below the target directory, refusing it when it is larger than `limit` bytes. The file is not read
    /// when its size is over the limit. A missing file is [`Error::Missing`].
    pub(super) fn read_capped(&self, path: &Path, limit: u64) -> Result<Vec<u8>, Error> {
        self.check_path(path)?;
        let meta = fs::metadata(path).map_err(|source| match source.kind() {
            io::ErrorKind::NotFound => Error::Missing {
                path: path.to_owned(),
            },
            _ => io_error(path, source),
        })?;
        if !meta.is_file() {
            return Err(corrupt(path, "not a regular file"));
        }
        if meta.len() > limit {
            return Err(corrupt(
                path,
                format!(
                    "{} bytes, over the {limit}-byte limit; the file was not read",
                    meta.len()
                ),
            ));
        }
        let file = fs::File::open(path).map_err(|source| io_error(path, source))?;
        let mut bytes = Vec::new();
        file.take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|source| io_error(path, source))?;
        if bytes.len() as u64 > limit {
            return Err(corrupt(path, "grew past the limit while it was read"));
        }
        Ok(bytes)
    }

    /// Writes `bytes` to `dest` through a temp sibling, replacing whatever `dest` held.
    pub(super) fn write_atomic(&self, dest: &Path, bytes: &[u8]) -> Result<(), Error> {
        self.require_exclusive()?;
        self.check_path(dest)?;
        let Some(directory) = dest.parent() else {
            return Err(corrupt(dest, "the file has no directory"));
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
    /// a [`Error::Conflict`], and the existing file is left alone. Bytes over `limit` are refused before anything is
    /// written.
    pub(super) fn write_once(&self, dest: &Path, bytes: &[u8], limit: u64) -> Result<(), Error> {
        self.require_exclusive()?;
        check_size(bytes, limit)?;
        self.check_path(dest)?;
        match self.read_capped(dest, limit) {
            Ok(existing) if existing == bytes => Ok(()),
            Ok(_) => Err(Error::Conflict {
                path: dest.to_owned(),
            }),
            Err(Error::Missing { .. }) => self.write_atomic(dest, bytes),
            Err(error) => Err(error),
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

    /// The path of a file in the target, shown relative to the target.
    fn rel(&self, path: &Path) -> String {
        relative(&self.root, path)
    }

    /// Opens an existing store's id counters requirement: a target that holds records must have its counter file.
    fn refuse_missing_counters(&self) -> Result<(), Error> {
        if !self.file_exists(IDS_FILE) && self.holds_records() {
            return Err(corrupt(
                &self.root.join(IDS_FILE),
                "ids.json is missing from a store that holds objects, networks or revisions",
            ));
        }
        Ok(())
    }

    /// Whether `name`, a file directly in the target, exists without following a link.
    fn file_exists(&self, name: &str) -> bool {
        fs::symlink_metadata(self.root.join(name)).is_ok()
    }

    /// Whether any of the directories that hold records has an entry.
    fn holds_records(&self) -> bool {
        ["objects", "networks", "revisions"]
            .iter()
            .any(|directory| {
                fs::read_dir(self.root.join(directory))
                    .map(|mut listing| listing.next().is_some())
                    .unwrap_or(false)
            })
    }

    /// Deletes the temp files of interrupted writes, under the exclusive lock, and returns one notice for each.
    fn sweep_temps(&self) -> Result<Vec<Notice>, Error> {
        let mut notices = Vec::new();
        for directory in self.scan_directories() {
            let Ok(listing) = fs::read_dir(&directory) else {
                continue;
            };
            for entry in listing.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let path = entry.path();
                let is_file = entry
                    .file_type()
                    .map(|kind| kind.is_file())
                    .unwrap_or(false);
                if is_temp(&name) && is_file {
                    fs::remove_file(&path).map_err(|source| io_error(&path, source))?;
                    notices.push(Notice {
                        path: self.rel(&path),
                        reason: "removed a temp file left by an interrupted write".to_owned(),
                    });
                }
            }
        }
        Ok(notices)
    }

    /// Every directory a temp file can be in: the target, the shard directories, the network directory and each
    /// revision directory. Symbolic links are not followed.
    fn scan_directories(&self) -> Vec<PathBuf> {
        let mut found = vec![self.root.clone(), self.root.join("networks")];
        for parent in ["objects", "logs", "revisions", "search", "rejected"] {
            found.extend(subdirectories(&self.root.join(parent)));
        }
        for revision in subdirectories(&self.root.join("revisions")) {
            found.extend(subdirectories(&revision));
        }
        found
    }

    /// Lists the entries of `dir`, sorted by name. `.DS_Store` is skipped. A symbolic link is a fault and is skipped.
    /// A temp file is a notice and is skipped.
    fn entries(&self, dir: &Path, report: &mut StoreReport) -> Vec<Entry> {
        let listing = match fs::read_dir(dir) {
            Ok(listing) => listing,
            Err(source) => {
                report.fault(self.rel(dir), format!("cannot list: {source}"));
                return Vec::new();
            }
        };
        let mut found = Vec::new();
        for entry in listing {
            let entry = match entry {
                Ok(entry) => entry,
                Err(source) => {
                    report.fault(self.rel(dir), format!("cannot list: {source}"));
                    continue;
                }
            };
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == DS_STORE {
                continue;
            }
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(source) => {
                    report.fault(self.rel(&path), format!("cannot read type: {source}"));
                    continue;
                }
            };
            if kind.is_symlink() {
                report.fault(self.rel(&path), "symbolic link refused");
            } else if is_temp(&name) {
                report.notice(self.rel(&path), "a temp file left by an interrupted write");
            } else {
                found.push(Entry { path, name, kind });
            }
        }
        found.sort_by(|a, b| a.name.cmp(&b.name));
        found
    }

    /// Verifies the objects: each file is a record whose bytes hash to its name, and each readable record is kept.
    fn verify_objects(&self, report: &mut StoreReport, walk: &mut Walk) {
        let dir = self.root.join("objects");
        for shard in self.entries(&dir, report) {
            if !shard.kind.is_dir() || shard.name.len() != 2 {
                report.fault(self.rel(&shard.path), "unexpected entry");
                continue;
            }
            for file in self.entries(&shard.path, report) {
                let named = digest_from_name(&file.name, "json")
                    .filter(|digest| digest.to_string().starts_with(&shard.name));
                let Some(digest) = named else {
                    report.fault(self.rel(&file.path), "unexpected name");
                    continue;
                };
                if !file.kind.is_file() {
                    report.fault(self.rel(&file.path), "unexpected entry");
                    continue;
                }
                match self.get_record(&digest) {
                    Ok(record) => {
                        walk.ids.push(record.id().clone());
                        walk.records.insert(digest, record);
                    }
                    Err(error) => report.push_error(&self.root, &error),
                }
            }
        }
    }

    /// Verifies the logs: each file is a log whose bytes hash to its name.
    fn verify_logs(&self, report: &mut StoreReport, walk: &mut Walk) {
        let dir = self.root.join("logs");
        for shard in self.entries(&dir, report) {
            if !shard.kind.is_dir() || shard.name.len() != 2 {
                report.fault(self.rel(&shard.path), "unexpected entry");
                continue;
            }
            for file in self.entries(&shard.path, report) {
                let named = digest_from_name(&file.name, "log")
                    .filter(|digest| digest.to_string().starts_with(&shard.name));
                let Some(digest) = named else {
                    report.fault(self.rel(&file.path), "unexpected name");
                    continue;
                };
                match self.get_log(&digest) {
                    Ok(_) => {
                        walk.logs.insert(digest);
                    }
                    Err(error) => report.push_error(&self.root, &error),
                }
            }
        }
    }

    /// Audits each network manifest, collecting every error it has. Its records feed the other walks.
    fn verify_networks(&self, report: &mut StoreReport, walk: &mut Walk) {
        let dir = self.root.join("networks");
        for file in self.entries(&dir, report) {
            let Some(digest) = digest_from_name(&file.name, "json").filter(|_| file.kind.is_file())
            else {
                report.fault(self.rel(&file.path), "unexpected name");
                continue;
            };
            let audit = self.audit_by_digest(&digest);
            for error in &audit.errors {
                report.push_error(&self.root, error);
            }
            if let Some(manifest) = audit.manifest {
                for reference in &manifest.records {
                    walk.referenced.insert(reference.digest);
                    walk.ids.push(reference.id.clone());
                }
                if audit.errors.is_empty() {
                    walk.ancestry
                        .insert(digest, (manifest.revision, manifest.previous));
                }
            }
        }
    }

    /// Audits each revision and its optional transition history. HEAD names a network at that revision. A HEAD
    /// that names a report must name a stored report of that network and revision. A HEAD with no report must name a build's
    /// network: one a check or a revise made always names its report, and so a check's or a revise's network has a
    /// `previous`. A build's network with no completed run is an interrupted build, which is a notice.
    fn verify_revisions(&self, report: &mut StoreReport, walk: &mut Walk) {
        let dir = self.root.join("revisions");
        for revision_dir in self.entries(&dir, report) {
            let revision = match hypertrial_contracts::Revision::new(&revision_dir.name) {
                Ok(revision) if revision_dir.kind.is_dir() => revision,
                _ => {
                    report.fault(self.rel(&revision_dir.path), "unexpected entry");
                    continue;
                }
            };
            let mut has_head = false;
            let mut history = None;
            for child in self.entries(&revision_dir.path, report) {
                if child.name == "HEAD" && child.kind.is_file() {
                    has_head = true;
                } else if child.name == "history" && child.kind.is_dir() {
                    history = Some(child.path);
                } else {
                    report.fault(self.rel(&child.path), "unexpected entry");
                }
            }
            if !has_head {
                report.notice(
                    self.rel(&revision_dir.path),
                    "the revision has no HEAD: an interrupted set_head left it",
                );
                if let Some(history) = history {
                    self.verify_transitions(&revision, &history, None, report, walk);
                }
                continue;
            }
            let head_path = self.rel(&revision_dir.path.join("HEAD"));
            let head = self.head_entry(&revision);
            if let Some(history) = history {
                self.verify_transitions(
                    &revision,
                    &history,
                    head.as_ref().ok().copied().flatten(),
                    report,
                    walk,
                );
            }
            match head {
                Err(error) => report.push_error(&self.root, &error),
                Ok(None) => {}
                Ok(Some((network, named_report))) => {
                    let audit = self.audit_by_digest(&network);
                    for error in &audit.errors {
                        report.push_error(&self.root, error);
                    }
                    let Some(manifest) = audit.manifest else {
                        continue;
                    };
                    if manifest.revision != revision {
                        report.fault(head_path, "HEAD names a network of another revision");
                        continue;
                    }
                    match named_report {
                        Some(digest) => match self.read_report_for(&digest, &network, &revision) {
                            Ok(_) => {
                                walk.head_reports.insert(digest);
                            }
                            Err(Error::Missing { .. }) => {
                                report.fault(head_path, "HEAD names a report that is not stored")
                            }
                            Err(error) => report.push_error(&self.root, &error),
                        },
                        None if manifest.previous.is_some() => report.fault(
                            head_path,
                            "HEAD names no report, but its network was made by a check or a revise",
                        ),
                        // A build's HEAD does not name its run, and it is moved before the run's `complete` entry. A
                        // crash between them leaves a network with no completed run, which resuming the run completes.
                        // Nothing here reports it (O68).
                        None => {}
                    }
                }
            }
        }
    }

    /// Checks each id counter against the highest id of its kind found in objects and manifests. A counter below an
    /// issued id could hand the same id out again, so it is a fault.
    fn verify_counters(&self, report: &mut StoreReport, walk: &Walk, ids_present: bool) {
        let mut highest: BTreeMap<&'static str, u64> = BTreeMap::new();
        for id in &walk.ids {
            if let Some((prefix, number)) = ids::counter_of(id.as_str()) {
                let slot = highest.entry(prefix).or_insert(0);
                *slot = (*slot).max(number);
            }
        }
        if !ids_present && self.holds_records() {
            report.fault(
                IDS_FILE.to_owned(),
                "ids.json is missing from a store that holds records",
            );
        }
        if highest.is_empty() {
            return;
        }
        match self.read_counters() {
            Ok(counters) => {
                for (prefix, issued) in highest {
                    let counter = counters.get(prefix).copied().unwrap_or(0);
                    if counter < issued {
                        report.fault(
                            IDS_FILE.to_owned(),
                            format!(
                                "the {prefix} counter is {counter}, below the issued id {prefix}-{issued:04}"
                            ),
                        );
                    }
                }
            }
            Err(error) => report.push_error(&self.root, &error),
        }
    }

    /// Notices for objects, logs and reports with no verified reference. A replaced report is referenced only when a
    /// verified transition chain reaches the current HEAD. Interrupted and legacy unproven reports remain notices.
    fn verify_reachability(&self, report: &mut StoreReport, walk: &Walk) {
        for digest in walk.reports.difference(&walk.head_reports) {
            report.notice(
                self.rel(&self.sharded_path("reports", digest, "json")),
                "unreferenced report: no HEAD names it (replaced, or left by a crash before its HEAD moved)",
            );
        }
        for digest in walk.records.keys() {
            if !walk.referenced.contains(digest) && !walk.index_objects.contains(digest) {
                report.notice(
                    self.rel(&self.sharded_path("objects", digest, "json")),
                    "unreferenced object: no network manifest names it",
                );
            }
        }
        let mut referenced_logs = walk.index_logs.clone();
        for (digest, record) in &walk.records {
            if let (true, Record::Result(result)) = (walk.referenced.contains(digest), record) {
                referenced_logs.insert(result.log_digest);
            }
        }
        for digest in &walk.logs {
            if !referenced_logs.contains(digest) {
                report.notice(
                    self.rel(&self.sharded_path("logs", digest, "log")),
                    "unreferenced log: no referenced result names it",
                );
            }
        }
    }

    /// Audits the network stored under `digest`. Used by the store's own modules.
    fn audit_by_digest(&self, digest: &Digest) -> Audit {
        network::audit_stored(self, digest)
    }
}

impl StoreReport {
    fn notice(&mut self, path: String, reason: impl Into<String>) {
        self.notices.push(Notice {
            path,
            reason: reason.into(),
        });
    }
}

/// The repairs of a store, locked. A poisoned lock still holds its list, so it is read anyway.
fn lock_repairs(repairs: &Mutex<Vec<Notice>>) -> MutexGuard<'_, Vec<Notice>> {
    repairs.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The directory of a target under a state directory, after the checks every open makes.
fn target_root(state_dir: &Path, target: &str) -> Result<PathBuf, Error> {
    validate_target(target)?;
    let targets = state_dir.join("targets");
    refuse_symlink(&targets)?;
    let root = targets.join(target);
    match fs::symlink_metadata(&root) {
        Ok(meta) if meta.file_type().is_symlink() => Err(Error::Symlink { path: root }),
        Ok(meta) if meta.is_dir() => Ok(root),
        Ok(_) => Err(corrupt(&root, "the target path is not a directory")),
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            Err(Error::NoStore { path: root })
        }
        Err(source) => Err(io_error(&root, source)),
    }
}

/// Creates a directory if it is missing, then syncs its parent so the entry is durable. A symbolic link or a file in
/// its place is refused.
fn ensure_dir(path: &Path) -> Result<(), Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(Error::Symlink {
            path: path.to_owned(),
        }),
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(corrupt(path, "expected a directory")),
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(path).map_err(|source| io_error(path, source))?;
            if let Some(parent) = path.parent() {
                fs::File::open(parent)
                    .and_then(|dir| dir.sync_all())
                    .map_err(|source| io_error(parent, source))?;
            }
            Ok(())
        }
        Err(source) => Err(io_error(path, source)),
    }
}

/// Refuses bytes over `limit`. Callers check before they create any directory, so a refused write leaves no trace.
pub(super) fn check_size(bytes: &[u8], limit: u64) -> Result<(), Error> {
    if bytes.len() as u64 > limit {
        return Err(Error::Encode {
            reason: format!("{} bytes, over the {limit}-byte limit", bytes.len()),
        });
    }
    Ok(())
}

/// Splits the bytes of a line file into its complete lines, which end at the last `\n`, and says whether bytes follow
/// that newline. Those bytes are a torn last line.
pub(super) fn complete_lines(bytes: &[u8]) -> (&[u8], bool) {
    let end = bytes
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |index| index + 1);
    (&bytes[..end], end < bytes.len())
}

/// Prepares the line file at `path` for an append of `line_len` bytes under `limit`. The torn last line, if any, is
/// found from the end of the file, so an append reads only the bytes it needs. The size check is made after that
/// repair: the file would be what remains of its complete lines, plus the line. An append that would take it over the
/// limit is refused before anything is written, including the repair. Otherwise a torn last line is removed, and the
/// removal is recorded through `record` as soon as it is made (see `Store::take_repairs`).
pub(super) fn prepare_append(
    root: &Path,
    path: &Path,
    line_len: u64,
    limit: u64,
    record: impl FnOnce(&Notice),
) -> Result<(), Error> {
    let len = match fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(source) if source.kind() == io::ErrorKind::NotFound => 0,
        Err(source) => return Err(io_error(path, source)),
    };
    let keep = complete_end(path, len)?;
    let torn = len - keep;
    if keep + line_len > limit {
        return Err(Error::Encode {
            reason: format!(
                "the file would be {} bytes, over the {limit}-byte limit",
                keep + line_len
            ),
        });
    }
    if torn == 0 {
        return Ok(());
    }
    let file = fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|source| io_error(path, source))?;
    file.set_len(keep)
        .map_err(|source| io_error(path, source))?;
    // The removal is recorded as soon as it is made, before the sync that can fail, so the notice is never lost.
    record(&Notice {
        path: relative(root, path),
        reason: format!("removed {torn} torn bytes from the end of the file"),
    });
    file.sync_all().map_err(|source| io_error(path, source))?;
    Ok(())
}

/// The length of the file up to and including its last `\n`, which is 0 when it has none. The file is read backwards
/// in chunks, so a file with a long torn tail is not read whole.
fn complete_end(path: &Path, len: u64) -> Result<u64, Error> {
    use std::io::{Read, Seek, SeekFrom};
    const CHUNK: u64 = 8 * 1024;
    if len == 0 {
        return Ok(0);
    }
    let mut file = fs::File::open(path).map_err(|source| io_error(path, source))?;
    let mut end = len;
    while end > 0 {
        let start = end.saturating_sub(CHUNK);
        let mut chunk = vec![0u8; (end - start) as usize];
        file.seek(SeekFrom::Start(start))
            .and_then(|_| file.read_exact(&mut chunk))
            .map_err(|source| io_error(path, source))?;
        if let Some(index) = chunk.iter().rposition(|&byte| byte == b'\n') {
            return Ok(start + index as u64 + 1);
        }
        end = start;
    }
    Ok(0)
}

/// Refuses a path that is a symbolic link, or that exists and is not a regular file. A missing path is fine.
pub(super) fn refuse_non_file(path: &Path) -> Result<(), Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(Error::Symlink {
            path: path.to_owned(),
        }),
        Ok(meta) if !meta.is_file() => Err(corrupt(path, "not a regular file")),
        Ok(_) => Ok(()),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(()),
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

/// The directories directly under `dir`, without following links. A missing `dir` has none.
fn subdirectories(dir: &Path) -> Vec<PathBuf> {
    let Ok(listing) = fs::read_dir(dir) else {
        return Vec::new();
    };
    listing
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| entry.path())
        .collect()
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

/// A corruption error at `path`.
pub(super) fn corrupt(path: &Path, reason: impl Into<String>) -> Error {
    Error::Corrupt {
        path: path.to_owned(),
        reason: reason.into(),
    }
}

/// Wraps a filesystem error with the path it concerns.
pub(super) fn io_error(path: &Path, source: io::Error) -> Error {
    Error::Io {
        path: path.to_owned(),
        source,
    }
}
