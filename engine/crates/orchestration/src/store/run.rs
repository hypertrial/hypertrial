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
//! run directory is a notice, not a fault. Both files are only ever appended to. A torn last line of the journal or the
//! index is not an entry: the next append removes it, and the removal is returned as a notice. A build's resume reads its
//! index through [`RunDir::index_lines_tolerant`], which leaves the torn line out, so the resumed build's first index
//! append repairs it.

use super::ids::{listing, run_number};
use super::journal::{self, Journal, JournalEntry};
use super::manifest::{
    array_field, canonical, cost_of, digest_of, expect_keys, id_of, parse_canonical, revision_of,
    str_field, text_of,
};
use super::{
    MAX_INDEX_BYTES, MAX_INDEX_LINE_BYTES, Notice, Store, StoreReport, Walk, complete_lines,
    corrupt, io_error, prepare_append, refuse_non_file,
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
    /// The models the run's calls named, sorted, without repeats.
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

    /// Appends one entry to the run's journal and syncs it. Returns a notice when a torn last line was removed first.
    ///
    /// Fails when the entry is not valid, when its line is over the journal line limit, or when the file would pass the
    /// journal limit. Each is refused before the run directory or anything in it is written. Requires the exclusive
    /// lock.
    pub fn append_journal(&self, entry: &JournalEntry) -> Result<Option<Notice>, Error> {
        self.store.require_exclusive()?;
        let line = journal::encode(entry)?;
        let journal = Journal::new(self.store.root(), self.file(JOURNAL_FILE)?);
        journal.check_next(entry)?;
        self.make_dir()?;
        journal.append(entry, &line)
    }

    /// The intents of this run that have no transfer: calls that were started and whose outcome was never written. A
    /// loop charges these their worst case when it resumes. A torn last line is not an intent, so it is left out. An
    /// intent with no transfer is valid, so this is not an error.
    pub fn unsettled(&self) -> Result<Vec<JournalEntry>, Error> {
        let path = self.file(JOURNAL_FILE)?;
        let entries = Journal::new(self.store.root(), path).read()?.entries;
        let settled: BTreeSet<&RecordId> = entries
            .iter()
            .filter_map(|entry| match entry {
                JournalEntry::Transfer { call, .. } => Some(call),
                JournalEntry::Intent { .. } => None,
            })
            .collect();
        Ok(entries
            .iter()
            .filter(|entry| {
                matches!(entry, JournalEntry::Intent { call, .. } if !settled.contains(call))
            })
            .cloned()
            .collect())
    }

    /// The run's journal entries, read with the strict reader. A torn last line is an error here. [`Store::verify`]
    /// reports it as a notice instead.
    pub fn journal_entries(&self) -> Result<Vec<JournalEntry>, Error> {
        let path = self.file(JOURNAL_FILE)?;
        Journal::new(self.store.root(), path).entries()
    }

    /// Appends one line to the run's index and syncs it. Returns a notice when a torn last line was removed first.
    ///
    /// The line must be non-empty, have no line break or carriage return, and be at most [`MAX_INDEX_LINE_BYTES`]. An
    /// append that would take the index over [`MAX_INDEX_BYTES`] is refused before anything is written. Requires the
    /// exclusive lock.
    pub fn append_index(&self, line: &str) -> Result<Option<Notice>, Error> {
        check_index_line(line).map_err(|reason| Error::Encode { reason })?;
        let directory = self.make_dir()?;
        let path = directory.join(INDEX_FILE);
        self.store.check_path(&path)?;
        refuse_non_file(&path)?;
        let existed = path.exists();
        let mut bytes = line.as_bytes().to_vec();
        bytes.push(b'\n');
        let notice = prepare_append(
            self.store.root(),
            &path,
            bytes.len() as u64,
            MAX_INDEX_BYTES,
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
        Ok(notice)
    }

    /// The file of the run's index, whether or not it exists.
    pub(crate) fn index_path(&self) -> PathBuf {
        self.path.join(INDEX_FILE)
    }

    /// The index entries, in order, each a JSON object: what a lookup in the index may rely on. A torn last line is
    /// skipped, because it is torn: `verify` reports it as a notice, and the next append removes it. Any other line that
    /// is not a JSON object is corrupt at the index, the last line included. A missing index has no entries. This is the
    /// reader of the report's lookups only: [`RunDir::index_lines`] is unchanged.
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
    /// [`RunDir::append_index`] removes it and returns a notice. A build's resume reads through this. Any other fault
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
            for child in self.entries(&run.path, report) {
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
        }
    }

    fn verify_journal(&self, path: &Path, report: &mut StoreReport) {
        match Journal::new(self.root(), path.to_owned()).read() {
            Ok(contents) if contents.torn => report.notice(
                self.rel(path),
                "a torn last line: the next append removes it",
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
                        "a torn last line: the next append removes it",
                    );
                }
                self.verify_references(run, dir, &lines, report, walk);
            }
        }
    }

    /// Reads the lines of an index that the store interprets. Each log a line names (a reply's, a stage's, a check's and a
    /// check's outcome) and each record a check line names must be stored and hold up, and is referenced, so it is not a
    /// notice. The `complete` entry names the network, which must be stored, and the run manifest, which must be stored, be
    /// a manifest of this run and network, of the revision of the head that names the network, and agree with the
    /// journal's spend. A line that is not a JSON object is a fault, and so is a stage named twice, a stage line with no
    /// stage or no log digest, and a second `complete` entry. `build --resume` refuses each of these, and `report` refuses
    /// each one in a run it reads. The first `complete` entry decides, as `report` decides. Other lines are left alone.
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
        let mut stages = BTreeSet::new();
        for (position, line) in lines.iter().enumerate() {
            let number = position + 1;
            let entry = match serde_json::from_str::<Value>(line) {
                Ok(Value::Object(entry)) => entry,
                _ => {
                    report.fault(
                        self.rel(&path),
                        format!("line {number} is not a JSON object"),
                    );
                    continue;
                }
            };
            let kind = entry.get("kind").and_then(Value::as_str);
            let mut logs = Vec::new();
            match kind {
                Some("reply") => logs.extend(digest_entry(&entry, "log")),
                Some("stage") => {
                    match entry.get("stage").and_then(Value::as_str) {
                        None => report.fault(
                            self.rel(&path),
                            format!("line {number}: a stage line names no stage"),
                        ),
                        Some(stage) if !stages.insert(stage.to_owned()) => report.fault(
                            self.rel(&path),
                            format!("line {number}: stage {stage} is complete twice"),
                        ),
                        Some(_) => {}
                    }
                    match digest_entry(&entry, "log") {
                        Some(log) => logs.push(log),
                        None => report.fault(
                            self.rel(&path),
                            format!("line {number}: a stage line names no log digest"),
                        ),
                    }
                }
                Some("check") => {
                    logs.extend(digest_entry(&entry, "log"));
                    logs.extend(digest_entry(&entry, "outcome"));
                    for record in digests_entry(&entry, "records") {
                        if let Err(error) = self.get_record(&record) {
                            report.push_error(&self.root, &error);
                        }
                        walk.index_objects.insert(record);
                    }
                }
                Some("complete") => {
                    if complete.is_some() {
                        report.fault(
                            self.rel(&path),
                            format!("line {number}: the run is complete twice"),
                        );
                    } else {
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
        let named_network = entry.get("network").and_then(Value::as_str);
        match digest_entry(&entry, "network") {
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
        if named_network != Some(stored.network.to_string().as_str()) {
            report.fault(
                log.clone(),
                "the run manifest names another network than the run's complete entry",
            );
        }
        if let Some(network) = digest_entry(&entry, "network")
            && let Some(head) = walk.build_heads.get(&network)
            && &stored.revision != head
        {
            report.fault(
                log.clone(),
                "the run manifest names another revision than the head's",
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
