//! Runs: the run manifest, and the run directory `runs/<run>/` that holds a run's journal and index.
//!
//! The run manifest is written once per completed run, as canonical JSON in a log. The run's `complete` entry in its
//! index names the log's digest, and the manifest is stored before that entry is appended, so a completed run always
//! has one.
//!
//! A run directory holds two files, and the store checks only those. `journal.jsonl` is the run's model calls, read
//! with the strict journal reader. `index.jsonl` is JSON-lines text that the build loop writes, one reply, stage or
//! check record per line. The store checks its lines for size and shape, that each is a JSON object, reads the logs
//! they name, and reads its `complete` entry; other fields of a line are opaque to it. Any other file or directory in a
//! run directory is a notice, not a fault, except a symbolic link, which is a fault. Both files are only appended to, after a
//! torn last line is truncated. A torn last line of the journal or the
//! index is not an entry: the next append removes it, and the removal is recorded as a repair. A build's resume reads its
//! index through [`RunDir::index_lines_tolerant`], which leaves the torn line out, so the resumed build's first index
//! append repairs it.

use super::ids::{listing, run_number};
use super::journal::{self, Journal, JournalEntry};
use super::manifest::{
    array_field, canonical, cost_of, digest_of, expect_keys, id_of, parse_canonical, revision_of,
    str_field, text_of,
};
use super::{
    MAX_INDEX_BYTES, MAX_INDEX_LINE_BYTES, Store, StoreReport, Walk, complete_lines, corrupt,
    io_error, prepare_append, refuse_non_file,
};
use crate::Error;
use hypertrial_contracts::{Cost, Digest, RecordId, Revision, Text};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The format string every run manifest carries.
pub const RUN_FORMAT: &str = "hypertrial-run/1";

/// The directory of runs, below the target.
const RUNS: &str = "runs";
/// The journal of a run directory.
const JOURNAL_FILE: &str = "journal.jsonl";
/// The index of a run directory.
const INDEX_FILE: &str = "index.jsonl";

const RUN_KEYS: [&str; 14] = [
    "format",
    "run",
    "revision",
    "package",
    "build",
    "snapshot",
    "network",
    "harness_sha256",
    "image_id",
    "models",
    "spent",
    "calls",
    "search",
    "status",
];

/// The call counts of a run, as its journal gives them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunCalls {
    /// The calls begun, each with an intent in the journal.
    pub attempted: u64,
    /// The calls with a positive cost.
    pub billed: u64,
    /// The calls whose transfer was refused or failed. A call not sent is not counted.
    pub failed: u64,
}

/// The facts of a completed run. The manifest is written as a log under `logs/` before the run's `complete` entry is
/// appended, and the entry names its digest, so a completed run always has one (see [`Store::verify`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunManifest {
    /// The run. It is the run directory's name.
    pub run: RecordId,
    /// The revision the run built.
    pub revision: Revision,
    /// The package the run built.
    pub package: Text,
    /// The digest of the build key, which the run's index names.
    pub build: Digest,
    /// The digest of the snapshot the revision exported to.
    pub snapshot: Digest,
    /// The network the run completed with.
    pub network: Digest,
    /// The digest of the pinned harness the checks ran under.
    pub harness_sha256: Digest,
    /// The identifier of the container image the checks ran in.
    pub image_id: String,
    /// The models that answered the run's calls, sorted, without repeats.
    pub models: Vec<Text>,
    /// The total spend: each call's charge, or its worst case when it was interrupted.
    pub spent: Cost,
    /// The call counts.
    pub calls: RunCalls,
    /// The search setting the run started with: `off`, or `on:<cap>`.
    pub search: String,
    /// The statuses of the stages the search decides, as a JSON object. The store checks its shape only.
    pub status: Value,
}

impl RunManifest {
    /// The canonical bytes. Refuses a manifest that [`RunManifest::from_bytes`] would refuse.
    pub fn canonical_bytes(&self) -> Result<Vec<u8>, crate::Error> {
        self.check()
            .map_err(|reason| crate::Error::Encode { reason })?;
        let models: Vec<&str> = self.models.iter().map(Text::as_str).collect();
        let spent = serde_json::to_value(self.spent).map_err(|source| crate::Error::Encode {
            reason: source.to_string(),
        })?;
        let value = json!({
            "format": RUN_FORMAT,
            "run": self.run.as_str(),
            "revision": self.revision.as_str(),
            "package": self.package.as_str(),
            "build": self.build.to_string(),
            "snapshot": self.snapshot.to_string(),
            "network": self.network.to_string(),
            "harness_sha256": self.harness_sha256.to_string(),
            "image_id": self.image_id,
            "models": models,
            "spent": spent,
            "calls": {
                "attempted": self.calls.attempted,
                "billed": self.calls.billed,
                "failed": self.calls.failed,
            },
            "search": self.search,
            "status": self.status,
        });
        canonical(&value).map_err(|reason| crate::Error::Encode { reason })
    }

    /// Parses run manifest bytes. Refuses anything that is not the canonical form of a valid manifest.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let object = parse_canonical(bytes, "a run manifest")?;
        expect_keys(&object, &RUN_KEYS)?;
        if str_field(&object, "format")? != RUN_FORMAT {
            return Err(format!("format is not {RUN_FORMAT}"));
        }
        let models = array_field(&object, "models")?
            .iter()
            .map(|value| match value {
                Value::String(text) => text_of(text),
                _ => Err("a model is not a string".to_owned()),
            })
            .collect::<Result<Vec<_>, String>>()?;
        let spent = match object.get("spent") {
            Some(Value::String(text)) => cost_of(text)?,
            _ => return Err("spent is not a string".to_owned()),
        };
        let calls = match object.get("calls") {
            Some(Value::Object(calls)) => calls,
            _ => return Err("calls is not an object".to_owned()),
        };
        expect_keys(calls, &["attempted", "billed", "failed"])?;
        let status = match object.get("status") {
            Some(status @ Value::Object(_)) => status.clone(),
            _ => return Err("status is not an object".to_owned()),
        };
        let manifest = Self {
            run: id_of(str_field(&object, "run")?)?,
            revision: revision_of(str_field(&object, "revision")?)?,
            package: text_of(str_field(&object, "package")?)?,
            build: digest_of(str_field(&object, "build")?)?,
            snapshot: digest_of(str_field(&object, "snapshot")?)?,
            network: digest_of(str_field(&object, "network")?)?,
            harness_sha256: digest_of(str_field(&object, "harness_sha256")?)?,
            image_id: str_field(&object, "image_id")?.to_owned(),
            models,
            spent,
            calls: RunCalls {
                attempted: count_field(calls, "attempted")?,
                billed: count_field(calls, "billed")?,
                failed: count_field(calls, "failed")?,
            },
            search: str_field(&object, "search")?.to_owned(),
            status,
        };
        manifest.check()?;
        Ok(manifest)
    }

    /// The rules a manifest holds to, beyond its shape: a run identifier the allocator could issue, a non-empty image,
    /// sorted models, a search setting of `off` or `on:<digits>`, and a status object.
    fn check(&self) -> Result<(), String> {
        if run_id(self.run.as_str()).is_none() {
            return Err("run is not a run identifier".to_owned());
        }
        if self.image_id.is_empty() {
            return Err("image_id is empty".to_owned());
        }
        let names: Vec<&str> = self.models.iter().map(Text::as_str).collect();
        if names.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err("models are not sorted and without repeats".to_owned());
        }
        let search_ok = self.search == "off"
            || self
                .search
                .strip_prefix("on:")
                .is_some_and(|cap| !cap.is_empty() && cap.bytes().all(|b| b.is_ascii_digit()));
        if !search_ok {
            return Err(format!(
                "search {:?} is neither off nor on:<cap>",
                self.search
            ));
        }
        if !self.status.is_object() {
            return Err("status is not an object".to_owned());
        }
        Ok(())
    }
}

/// A count field of an object.
fn count_field(object: &Map<String, Value>, key: &str) -> Result<u64, String> {
    object
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{key} is not a count"))
}
/// The directory of one run, `runs/<run>/`, bound to the store that holds it.
///
/// Reads check the path for symbolic links. Writes need the store's exclusive lock, and they create the run directory
/// when it is missing. Nothing else in the run directory is written by the store.
#[derive(Debug)]
pub struct RunDir<'a> {
    store: &'a Store,
    id: RecordId,
    path: PathBuf,
}

impl RunDir<'_> {
    /// The run's identifier.
    pub fn id(&self) -> &RecordId {
        &self.id
    }

    /// Appends one entry to the run's journal and syncs it. A torn last line is removed first, and the removal is recorded
    /// as a repair (see [`Store::take_repairs`]).
    ///
    /// Fails when the entry is not valid, when its line is over the journal line limit, or when the file would pass the
    /// journal limit. Each is refused before the run directory or anything in it is written. Requires the exclusive
    /// lock.
    pub fn append_journal(&self, entry: &JournalEntry) -> Result<(), Error> {
        self.store.require_exclusive()?;
        let line = journal::encode(entry)?;
        let journal = Journal::new(self.store.root(), self.file(JOURNAL_FILE)?);
        journal.check_next(entry)?;
        self.make_dir()?;
        journal.append(entry, &line, |notice| self.store.record_repair(notice))
    }

    /// The run's journal entries, read with the strict reader. A torn last line is an error here. [`Store::verify`]
    /// reports it as a notice instead.
    pub fn journal_entries(&self) -> Result<Vec<JournalEntry>, Error> {
        let path = self.file(JOURNAL_FILE)?;
        Journal::new(self.store.root(), path).entries()
    }

    /// The run's journal entries, left out a torn last line. A resume reads its calls through this: a torn last line is not
    /// an entry, and the next append removes it (see [`RunDir::append_journal`]). Unlike [`RunDir::journal_entries`], it
    /// is not an error.
    pub fn journal_entries_tolerant(&self) -> Result<Vec<JournalEntry>, Error> {
        let path = self.file(JOURNAL_FILE)?;
        Ok(Journal::new(self.store.root(), path).read()?.entries)
    }

    /// Appends one line to the run's index and syncs it. A torn last line is removed first, and the removal is recorded as
    /// a repair (see [`Store::take_repairs`]).
    ///
    /// The line must be non-empty, have no line break or carriage return, and be at most [`MAX_INDEX_LINE_BYTES`]. An
    /// append that would take the index over [`MAX_INDEX_BYTES`] is refused before anything is written. Requires the
    /// exclusive lock.
    pub fn append_index(&self, line: &str) -> Result<(), Error> {
        check_index_line(line).map_err(|reason| Error::Encode { reason })?;
        let directory = self.make_dir()?;
        let path = directory.join(INDEX_FILE);
        self.store.check_path(&path)?;
        refuse_non_file(&path)?;
        let existed = path.exists();
        let mut bytes = line.as_bytes().to_vec();
        bytes.push(b'\n');
        prepare_append(
            self.store.root(),
            &path,
            bytes.len() as u64,
            MAX_INDEX_BYTES,
            |notice| self.store.record_repair(notice),
        )?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|source| io_error(&path, source))?;
        file.write_all(&bytes)
            .map_err(|source| io_error(&path, source))?;
        file.sync_all().map_err(|source| io_error(&path, source))?;
        if !existed {
            fs::File::open(&directory)
                .and_then(|dir| dir.sync_all())
                .map_err(|source| io_error(&directory, source))?;
        }
        Ok(())
    }

    /// The file of the run's index, whether or not it exists.
    pub(crate) fn index_path(&self) -> PathBuf {
        self.path.join(INDEX_FILE)
    }

    /// The index entries, in order, each a JSON object: what a lookup in the index may rely on. A torn last line is
    /// skipped, because it is torn: `verify` reports it as a notice, and the next append removes it. Any other line that
    /// is not a JSON object is corrupt at the index, the last line included. A missing index has no entries.
    pub(crate) fn complete_index_entries(&self) -> Result<Vec<Map<String, Value>>, Error> {
        let path = self.file(INDEX_FILE)?;
        let bytes = match self.store.read_capped(&path, MAX_INDEX_BYTES) {
            Ok(bytes) => bytes,
            Err(Error::Missing { .. }) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let (lines, _) = parse_index(&bytes).map_err(|reason| corrupt(&path, reason))?;
        lines
            .iter()
            .map(|line| match serde_json::from_str::<Value>(line) {
                Ok(Value::Object(entry)) => Ok(entry),
                _ => Err(corrupt(&path, "an index line is not a JSON object")),
            })
            .collect()
    }

    /// The index lines, in order. A missing index has none. A torn last line, an empty line, a line with a carriage
    /// return, a line over the limit, or an index over [`MAX_INDEX_BYTES`] is an error. Nothing is repaired.
    pub fn index_lines(&self) -> Result<Vec<String>, Error> {
        match self.index_lines_tolerant()? {
            (_, true) => Err(corrupt(&self.file(INDEX_FILE)?, "the last line is torn")),
            (lines, false) => Ok(lines),
        }
    }

    /// The index lines, in order, and whether a torn last line was left out of them. A missing index has none. Unlike
    /// [`RunDir::index_lines`], a torn last line is not an error: it is not an entry, and the next
    /// [`RunDir::append_index`] removes it and records a repair. A build's resume reads through this. Any other fault
    /// (an empty line, a carriage return, a line over the limit, an index over [`MAX_INDEX_BYTES`]) is an error.
    pub fn index_lines_tolerant(&self) -> Result<(Vec<String>, bool), Error> {
        let path = self.file(INDEX_FILE)?;
        let bytes = match self.store.read_capped(&path, MAX_INDEX_BYTES) {
            Ok(bytes) => bytes,
            Err(Error::Missing { .. }) => return Ok((Vec::new(), false)),
            Err(error) => return Err(error),
        };
        parse_index(&bytes).map_err(|reason| corrupt(&path, reason))
    }

    /// Creates the run directory when it is missing, under the exclusive lock, and returns it.
    fn make_dir(&self) -> Result<PathBuf, Error> {
        self.store.ensure_dirs(&[RUNS, self.id.as_str()])
    }

    /// The path of a file in the run directory, after the check for symbolic links.
    fn file(&self, name: &str) -> Result<PathBuf, Error> {
        let path = self.path.join(name);
        self.store.check_path(&path)?;
        Ok(path)
    }
}

impl Store {
    /// The directory of run `run`, bound to this store. Nothing is created: the first write makes the directory.
    ///
    /// Fails with [`Error::Corrupt`] when `run` is not a run identifier (`run-NNNN`, with at least four digits), and
    /// with [`Error::Symlink`] when a link is on the way to the directory.
    pub fn run_dir(&self, run: &RecordId) -> Result<RunDir<'_>, Error> {
        let path = self.root().join(RUNS).join(run.as_str());
        if run_id(run.as_str()).is_none() {
            return Err(corrupt(
                &path,
                "not a run identifier: a run is run-NNNN, with at least four digits",
            ));
        }
        self.check_path(&path)?;
        Ok(RunDir {
            store: self,
            id: run.clone(),
            path,
        })
    }

    /// Any unresolved model charge in this target holds new provider requests.
    pub fn unsettled_call(&self) -> Result<Option<RecordId>, Error> {
        let dir = self.root().join(RUNS);
        self.check_path(&dir)?;
        for entry in recovery_runs(&dir)? {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = run_id(&name) else { continue };
            let run = self.run_dir(&id)?;
            recovery_entries(&run)?;
            let mut pending = BTreeSet::new();
            for entry in run.journal_entries_tolerant()? {
                match entry {
                    JournalEntry::Intent { call, .. } => {
                        pending.insert(call);
                    }
                    JournalEntry::Transfer { call, .. } => {
                        pending.remove(&call);
                    }
                }
            }
            if let Some(call) = pending.into_iter().next() {
                return Ok(Some(call));
            }
        }
        Ok(None)
    }

    /// Find an unfinished revision step for these immutable inputs.
    pub(crate) fn unfinished_step(&self, key: &str) -> Result<Option<RecordId>, Error> {
        let dir = self.root().join(RUNS);
        self.check_path(&dir)?;
        for entry in recovery_runs(&dir)? {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = run_id(&name) else { continue };
            let run = self.run_dir(&id)?;
            let lines = recovery_entries(&run)?;
            let matches = lines.iter().any(|line| {
                line.get("kind").and_then(Value::as_str) == Some("run")
                    && line.get("build").and_then(Value::as_str) == Some(key)
            });
            let complete = lines
                .iter()
                .any(|line| line.get("kind").and_then(Value::as_str) == Some("complete"));
            if matches && !complete {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// Find an incomplete revision step for this base and changed revision.
    pub(crate) fn unfinished_revision(
        &self,
        base: &Revision,
        changed: &Revision,
    ) -> Result<Option<RecordId>, Error> {
        let dir = self.root().join(RUNS);
        self.check_path(&dir)?;
        for entry in recovery_runs(&dir)? {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = run_id(&name) else { continue };
            let run = self.run_dir(&id)?;
            let lines = recovery_entries(&run)?;
            let matches = lines.iter().any(|line| {
                line.get("kind").and_then(Value::as_str) == Some("run")
                    && line.get("revision_base").and_then(Value::as_str) == Some(base.as_str())
                    && line.get("revision_changed").and_then(Value::as_str)
                        == Some(changed.as_str())
            });
            let complete = lines
                .iter()
                .any(|line| line.get("kind").and_then(Value::as_str) == Some("complete"));
            let ambiguous = lines.first().is_some_and(|line| {
                !line.contains_key("revision_base")
                    && line.get("operation").and_then(Value::as_str) != Some("build")
            });
            if !complete && (matches || ambiguous) {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// Verifies `runs/`. Each entry must be a directory named for a run identifier, and each run holds only the journal
    /// and the index: a journal is read strictly, an index is checked for size and line shape, and any other entry is a
    /// notice. The run identifiers join the walk, so their counters are checked with the others.
    pub(super) fn verify_runs(&self, report: &mut StoreReport, walk: &mut Walk) {
        let dir = self.root().join(RUNS);
        if !fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir()) {
            return;
        }
        for run in self.entries(&dir, report) {
            let Some(id) = run_id(&run.name).filter(|_| run.kind.is_dir()) else {
                report.fault(self.rel(&run.path), "unexpected entry");
                continue;
            };
            walk.ids.push(id.clone());
            let children = self.entries(&run.path, report);
            let index_seen = children.iter().any(|child| child.name == INDEX_FILE);
            for child in children {
                match child.name.as_str() {
                    JOURNAL_FILE | INDEX_FILE if !child.kind.is_file() => {
                        report.fault(self.rel(&child.path), "not a regular file");
                    }
                    JOURNAL_FILE => self.verify_journal(&child.path, report),
                    INDEX_FILE => self.verify_index(&id, &run.path, report, walk),
                    _ => report.notice(
                        self.rel(&child.path),
                        "not a file the store checks in a run directory; left in place",
                    ),
                }
            }
            // A journal with entries was written by a call, so its run started, and its run line is in the index.
            if !index_seen && self.journal_started(&run.path) {
                report.fault(
                    self.rel(&run.path.join(INDEX_FILE)),
                    "the journal has entries and the index has no run line",
                );
            }
        }
    }

    /// Whether the run's journal holds entries. A journal that cannot be read is faulted by its own check, so it counts
    /// as holding none here.
    fn journal_started(&self, dir: &Path) -> bool {
        Journal::new(self.root(), dir.join(JOURNAL_FILE))
            .read()
            .is_ok_and(|contents| !contents.entries.is_empty())
    }

    fn verify_journal(&self, path: &Path, report: &mut StoreReport) {
        match Journal::new(self.root(), path.to_owned()).read() {
            Ok(contents) if contents.torn => report.notice(
                self.rel(path),
                "a torn last line: the next append removes it, unless the run has no complete index line, which a resume refuses without appending",
            ),
            Ok(_) => {}
            Err(error) => report.push_error(self.root(), &error),
        }
    }

    /// Verifies a run's index: its size and line shape, the logs its lines name, and its `complete` entry, if any.
    fn verify_index(&self, run: &RecordId, dir: &Path, report: &mut StoreReport, walk: &mut Walk) {
        let path = dir.join(INDEX_FILE);
        let bytes = match self.read_capped(&path, MAX_INDEX_BYTES) {
            Err(error) => return report.push_error(self.root(), &error),
            Ok(bytes) => bytes,
        };
        match parse_index(&bytes) {
            Err(reason) => report.fault(self.rel(&path), reason),
            Ok((lines, torn)) => {
                if torn {
                    report.notice(
                        self.rel(&path),
                        "a torn last line: the next append removes it, unless the run has no complete index line, which a resume refuses without appending",
                    );
                }
                if lines.is_empty() && self.journal_started(dir) {
                    report.fault(
                        self.rel(&path),
                        "the journal has entries and the index has no run line",
                    );
                }
                self.verify_references(run, dir, &lines, report, walk);
            }
        }
    }

    /// Reads the lines of an index that the store interprets. Each line must be a JSON object that [`IndexRules`] admits,
    /// in order: that is what `build --resume` reads, so a store `verify` passes is one a resume reads. Each log a line
    /// names (a reply's, a stage's, a check's and a check's outcome) and each record a check or a stage line names must be
    /// stored and hold up, and is referenced, so it is not a notice. The first `complete` entry names the network, which must be
    /// stored, and its run manifest, which must be stored, be a manifest of this run and of that network's revision, and
    /// agree with the journal's spend. Other lines are left alone.
    fn verify_references(
        &self,
        run: &RecordId,
        dir: &Path,
        lines: &[String],
        report: &mut StoreReport,
        walk: &mut Walk,
    ) {
        let path = dir.join(INDEX_FILE);
        let mut complete: Option<Map<String, Value>> = None;
        let mut rules = IndexRules::default();
        for (position, line) in lines.iter().enumerate() {
            let number = position + 1;
            let value = match serde_json::from_str::<Value>(line) {
                Ok(value @ Value::Object(_)) => value,
                _ => {
                    report.fault(
                        self.rel(&path),
                        format!("line {number}: an index line is not a JSON object"),
                    );
                    continue;
                }
            };
            if let Err(reason) = rules.admit(&value) {
                report.fault(self.rel(&path), format!("line {number}: {reason}"));
                continue;
            }
            let Value::Object(entry) = value else {
                continue;
            };
            // The run line names the run of its directory: a run line of another run is not this run's start.
            if entry.get("kind").and_then(Value::as_str) == Some("run")
                && entry.get("run").and_then(Value::as_str) != Some(run.as_str())
            {
                report.fault(
                    self.rel(&path),
                    format!("line {number}: the run line names another run"),
                );
                continue;
            }
            let mut logs = Vec::new();
            match entry.get("kind").and_then(Value::as_str) {
                Some("reply") => logs.extend(digest_entry(&entry, "log")),
                // A stage line names the records it wrote, when it wrote any, as a check line does.
                Some(kind @ ("check" | "stage")) => {
                    logs.extend(digest_entry(&entry, "log"));
                    if kind == "check" {
                        logs.extend(digest_entry(&entry, "outcome"));
                    }
                    for record in digests_entry(&entry, "records") {
                        if let Err(error) = self.get_record(&record) {
                            report.push_error(&self.root, &error);
                        }
                        walk.index_objects.insert(record);
                    }
                }
                Some("complete") => {
                    if complete.is_none() {
                        complete = Some(entry);
                    }
                    continue;
                }
                _ => continue,
            }
            for log in logs {
                if let Err(error) = self.get_log(&log) {
                    report.push_error(&self.root, &error);
                }
                walk.index_logs.insert(log);
            }
        }
        if !lines.is_empty() && !rules.started() {
            report.fault(self.rel(&path), "the index has entries but no run line");
        }
        let Some(entry) = complete else {
            return;
        };
        let Some(manifest) = digest_entry(&entry, "manifest") else {
            return report.fault(
                self.rel(&path),
                "a completed run has no run manifest, or its digest is not a digest",
            );
        };
        walk.index_logs.insert(manifest);
        let named_network = digest_entry(&entry, "network");
        match named_network {
            Some(network) if self.network_path(&network).is_file() => {}
            Some(_) => report.fault(
                self.rel(&path),
                "the complete entry names a network that is not stored",
            ),
            None => report.fault(
                self.rel(&path),
                "the complete entry names no network digest",
            ),
        }
        let bytes = match self.get_log(&manifest) {
            Err(error) => return report.push_error(&self.root, &error),
            Ok(bytes) => bytes,
        };
        let stored = match RunManifest::from_bytes(&bytes) {
            Ok(stored) => stored,
            Err(reason) => {
                return report.fault(
                    self.rel(&self.sharded_path("logs", &manifest, "log")),
                    format!("the run manifest: {reason}"),
                );
            }
        };
        let log = self.rel(&self.sharded_path("logs", &manifest, "log"));
        if &stored.run != run {
            report.fault(log.clone(), "the run manifest names another run");
        }
        if named_network != Some(stored.network) {
            report.fault(
                log.clone(),
                "the run manifest names another network than the run's complete entry",
            );
        }
        if let Some(network) = named_network
            && let Some(network_manifest) = self.audit_by_digest(&network).manifest
            && network_manifest.revision != stored.revision
        {
            report.fault(
                log.clone(),
                "the run manifest names another revision than its network",
            );
        }
        if let Ok(contents) = Journal::new(self.root(), dir.join(JOURNAL_FILE)).read()
            && journal_spent(&contents.entries) != stored.spent.micro_dollars()
        {
            report.fault(
                log,
                "the spent of the run manifest is not the sum of the run's journal",
            );
        }
    }
}

/// The rules a run's index is read by. `build --resume` admits each line with them as it loads the index, and `verify`
/// admits each line the same way, so the two cannot disagree: a store `verify` passes is one a resume reads. A line is
/// admitted when its kind is known and its fields are of the types the resume reads, and when it does not repeat an
/// entry the index may name only once. A `void` takes back a reply or a cut-off answer, so the request may be answered
/// again.
#[derive(Debug, Default)]
pub(crate) struct IndexRules {
    runs: usize,
    replies: BTreeSet<String>,
    /// The requests whose answer reached the output limit (O87). A request is answered by one reply or one cut-off answer.
    cut: BTreeSet<String>,
    stages: BTreeSet<String>,
    begun: BTreeSet<String>,
    checks: BTreeSet<String>,
    stubs: BTreeSet<String>,
    complete: bool,
}

impl IndexRules {
    /// Whether a run line has been admitted. A resume reads an index with no run line as a run that never started.
    pub(crate) fn started(&self) -> bool {
        self.runs > 0
    }

    /// Admits the next line of the index, or says why the resume cannot read it. The reason is the text after the
    /// line's number.
    pub(crate) fn admit(&mut self, entry: &Value) -> Result<(), String> {
        match text(entry, "kind")? {
            "run" => {
                RecordId::new(text(entry, "run")?)
                    .map_err(|_| "a run identifier is not valid".to_owned())?;
                text(entry, "build")?;
                text(entry, "search")?;
                if let Some(object) = entry.as_object() {
                    crate::identity::model_field(object)?;
                }
                self.runs += 1;
                if self.runs > 1 {
                    return Err("the index names two runs".to_owned());
                }
            }
            "reply" => {
                let key = text(entry, "key")?;
                RecordId::new(text(entry, "call")?)
                    .map_err(|_| "a call identifier is not valid".to_owned())?;
                digest(entry, "log")?;
                if !self.replies.insert(key.to_owned()) {
                    return Err(format!("request {key} has two replies"));
                }
                if self.cut.contains(key) {
                    return Err(format!("request {key} has a reply and a cut-off answer"));
                }
            }
            "truncated" => {
                let key = text(entry, "key")?;
                RecordId::new(text(entry, "call")?)
                    .map_err(|_| "a call identifier is not valid".to_owned())?;
                Cost::parse(text(entry, "charged")?)
                    .map_err(|_| "a charge is not valid".to_owned())?;
                if !self.cut.insert(key.to_owned()) {
                    return Err(format!("request {key} has two cut-off answers"));
                }
                if self.replies.contains(key) {
                    return Err(format!("request {key} has a reply and a cut-off answer"));
                }
            }
            "stage" => {
                let stage = text(entry, "stage")?;
                digest(entry, "log")?;
                if !self.stages.insert(stage.to_owned()) {
                    return Err(format!("stage {stage} is complete twice"));
                }
            }
            "void" => {
                let key = text(entry, "key")?;
                self.replies.remove(key);
                self.cut.remove(key);
            }
            "check_begun" => {
                let check = text(entry, "check")?;
                RecordId::new(text(entry, "result")?)
                    .map_err(|_| "a result identifier is not valid".to_owned())?;
                text(entry, "nonce")?;
                if !self.begun.insert(check.to_owned()) {
                    return Err(format!("check {check} began twice"));
                }
            }
            "stub" => {
                let key = text(entry, "key")?;
                text(entry, "outcome")?;
                if !self.stubs.insert(key.to_owned()) {
                    return Err(format!("stub run {key} is complete twice"));
                }
            }
            "check" => {
                let check = text(entry, "check")?;
                digest(entry, "log")?;
                if !self.checks.insert(check.to_owned()) {
                    return Err(format!("check {check} is complete twice"));
                }
            }
            "complete" => {
                digest(entry, "network")?;
                if self.complete {
                    return Err("the run is complete twice".to_owned());
                }
                self.complete = true;
            }
            other => return Err(format!("an index entry has the kind {other:?}")),
        }
        Ok(())
    }
}

/// A text field of an index line. A line without it is one the resume cannot read.
fn text<'a>(entry: &'a Value, name: &str) -> Result<&'a str, String> {
    entry
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("an entry lacks the text field `{name}`"))
}

/// A digest field of an index line.
fn digest(entry: &Value, name: &str) -> Result<Digest, String> {
    Digest::from_hex(text(entry, name)?).map_err(|_| "a digest is not valid".to_owned())
}

/// The digest in a JSON object's field, when the field is a digest.
fn digest_entry(entry: &Map<String, Value>, key: &str) -> Option<Digest> {
    Digest::from_hex(entry.get(key)?.as_str()?).ok()
}

/// The digests in a JSON object's array field. Entries that are not digests are skipped.
fn digests_entry(entry: &Map<String, Value>, key: &str) -> Vec<Digest> {
    entry
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| Digest::from_hex(item.as_str()?).ok())
        .collect()
}

/// What a run spent, in micro-dollars, as its ledger counts it: each transfer's charge, and the worst case of each intent
/// that has no transfer, because that call was interrupted.
pub(super) fn journal_spent(entries: &[JournalEntry]) -> u64 {
    let settled: BTreeSet<&RecordId> = entries
        .iter()
        .filter_map(|entry| match entry {
            JournalEntry::Transfer { call, .. } => Some(call),
            JournalEntry::Intent { .. } => None,
        })
        .collect();
    entries
        .iter()
        .map(|entry| match entry {
            JournalEntry::Transfer { charged, .. } => charged.micro_dollars(),
            JournalEntry::Intent {
                call, worst_case, ..
            } if !settled.contains(call) => worst_case.micro_dollars(),
            JournalEntry::Intent { .. } => 0,
        })
        .sum()
}

impl Store {
    /// Writes a run's manifest as a log and returns its digest. The run's `complete` entry names that digest, and it is
    /// appended after this write, so a completed run always has its manifest.
    pub fn put_run_manifest(&self, manifest: &RunManifest) -> Result<Digest, Error> {
        self.put_log(&manifest.canonical_bytes()?)
    }

    /// The manifest of the completed run that made `network`, or `None` when no completed run did. The runs are read in
    /// numeric order, each run's index in full, and the first `complete` entry that names `network` decides. So a fault
    /// in an earlier run's index is reached even when the run that decides comes later. A torn last line is skipped
    /// (see `RunDir::complete_index_entries`). A `complete` entry that names `network` but no manifest digest is
    /// corrupt, and so is a manifest that names another network or another run. Reads the run directories and writes
    /// nothing.
    pub fn run_manifest_of(&self, network: &Digest) -> Result<Option<RunManifest>, Error> {
        let dir = self.root().join(RUNS);
        if !dir.is_dir() {
            return Ok(None);
        }
        let mut runs: Vec<(u64, RecordId)> = listing(&dir)?
            .iter()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                Some((run_number(&name)?, run_id(&name)?))
            })
            .collect();
        runs.sort_by_key(|(number, _)| *number);
        for (_, id) in runs {
            let run = self.run_dir(&id)?;
            for complete in run.complete_index_entries()? {
                if complete.get("kind").and_then(Value::as_str) != Some("complete")
                    || complete.get("network").and_then(Value::as_str)
                        != Some(network.to_string().as_str())
                {
                    continue;
                }
                let Some(manifest) = digest_entry(&complete, "manifest") else {
                    return Err(corrupt(
                        &run.index_path(),
                        "the complete entry names no manifest digest",
                    ));
                };
                let bytes = self.get_log(&manifest)?;
                let path = self.sharded_path("logs", &manifest, "log");
                let found =
                    RunManifest::from_bytes(&bytes).map_err(|reason| corrupt(&path, reason))?;
                if found.network != *network {
                    return Err(corrupt(
                        &path,
                        "the run manifest names another network than the head's",
                    ));
                }
                if found.run != id {
                    return Err(corrupt(&path, "the run manifest names another run"));
                }
                return Ok(Some(found));
            }
        }
        Ok(None)
    }
}

/// Validate every complete index entry before deciding that it names no pending work.
fn recovery_entries(run: &RunDir<'_>) -> Result<Vec<Map<String, Value>>, Error> {
    let entries = run.complete_index_entries()?;
    let journal = run.journal_entries_tolerant()?;
    if (!entries.is_empty() || !journal.is_empty())
        && !entries.first().is_some_and(|entry| {
            entry.get("kind").and_then(Value::as_str) == Some("run")
                && entry.get("run").and_then(Value::as_str) == Some(run.id().as_str())
        })
    {
        return Err(corrupt(
            &run.index_path(),
            "missing or mismatched run entry",
        ));
    }
    if let Some(first) = entries.first() {
        let base = first.get("revision_base");
        let changed = first.get("revision_changed");
        if (first.get("operation").and_then(Value::as_str) == Some("revise") && base.is_none())
            || (first.get("operation").and_then(Value::as_str) == Some("build") && base.is_some())
            || base.is_some() != changed.is_some()
            || base.is_some_and(|v| v.as_str().and_then(|s| Revision::new(s).ok()).is_none())
            || changed.is_some_and(|v| v.as_str().and_then(|s| Revision::new(s).ok()).is_none())
        {
            return Err(corrupt(&run.index_path(), "invalid revision pair"));
        }
    }
    let mut rules = IndexRules::default();
    for (number, entry) in entries.iter().enumerate() {
        rules
            .admit(&Value::Object(entry.clone()))
            .map_err(|reason| {
                corrupt(
                    &run.index_path(),
                    format!("index line {}: {reason}", number + 1),
                )
            })?;
    }
    Ok(entries)
}

/// Read every directory entry or fail closed before deciding no resumable run exists.
fn recovery_runs(dir: &Path) -> Result<Vec<fs::DirEntry>, Error> {
    match fs::read_dir(dir) {
        Ok(entries) => entries
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| io_error(dir, error)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(io_error(dir, error)),
    }
}

/// The run identifier a directory name is, when the allocator could have issued it (see [`run_number`]).
fn run_id(name: &str) -> Option<RecordId> {
    run_number(name)?;
    RecordId::new(name).ok()
}

/// Checks one index line: non-empty, no line break or carriage return, and within the line limit.
fn check_index_line(line: &str) -> Result<(), String> {
    if line.is_empty() {
        Err("an index line is empty".to_owned())
    } else if line.contains(['\r', '\n']) {
        Err("an index line has a line break or a carriage return".to_owned())
    } else if line.len() as u64 > MAX_INDEX_LINE_BYTES {
        Err(format!(
            "an index line of {} bytes is over the {MAX_INDEX_LINE_BYTES}-byte limit",
            line.len()
        ))
    } else {
        Ok(())
    }
}

/// Parses index bytes into their lines, and says whether a torn last line was left out. Each complete line must pass
/// [`check_index_line`].
fn parse_index(bytes: &[u8]) -> Result<(Vec<String>, bool), String> {
    let (complete, torn) = complete_lines(bytes);
    let text = std::str::from_utf8(complete).map_err(|_| "the index is not UTF-8".to_owned())?;
    let lines = text
        .split_terminator('\n')
        .map(|line| check_index_line(line).map(|()| line.to_owned()))
        .collect::<Result<Vec<_>, String>>()?;
    Ok((lines, torn))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_run_names_with_four_digits_are_runs() {
        assert!(run_id("run-0001").is_some());
        assert!(run_id("run-0010").is_some());
        assert!(run_id("run-12345").is_some());
        for name in [
            "run-1",
            "run-000",
            "run-0000",
            "run-00000",
            "run-00001",
            "run-+001",
            "run-0x01",
            "clm-0001",
            "run-",
            "run-0001x",
            "RUN-0001",
            ".run-0001",
        ] {
            assert!(run_id(name).is_none(), "accepted {name}");
        }
    }
}
