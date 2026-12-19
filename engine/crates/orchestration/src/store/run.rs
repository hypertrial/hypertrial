//! Runs: the run manifest, and the run directory `runs/<run>/` that holds a run's journal and index.
//!
//! The run manifest is written once per run, as canonical JSON, and its fields are the design's: the engine commit, the
//! harness and image, the models, the price table, the cap and the mode.
//!
//! A run directory holds two files, and the store checks only those. `journal.jsonl` is the run's model calls, read
//! with the strict journal reader. `index.jsonl` is opaque JSON-lines text that the build loop writes, one reply or
//! stage record per line, and the store checks its lines only for size and shape. Any other file or directory in a run
//! directory is a notice, not a fault. Both files are only ever appended to, so a torn last line is repaired by the next
//! append, which says so in a notice.

use super::ids::run_number;
use super::journal::{self, Journal, JournalEntry};
use super::manifest::{
    array_field, canonical, cost_of, digest_of, expect_keys, parse_canonical, revision_of,
    str_field, text_of,
};
use super::{
    MAX_INDEX_BYTES, MAX_INDEX_LINE_BYTES, Notice, Store, StoreReport, Walk, complete_lines,
    corrupt, io_error, prepare_append, refuse_non_file,
};
use crate::Error;
use hypertrial_contracts::{Cost, Digest, RecordId, Revision, Text};
use serde_json::{Value, json};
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

const RUN_KEYS: [&str; 9] = [
    "format",
    "engine_commit",
    "harness_sha256",
    "image_id",
    "models",
    "price_table",
    "price_effective",
    "cap",
    "mode",
];

/// Whether a run may call models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    /// Models are called.
    Live,
    /// Only recorded replies are used. A miss is an error.
    Replay,
}

impl RunMode {
    fn wire(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Replay => "replay",
        }
    }

    fn from_wire(text: &str) -> Option<Self> {
        match text {
            "live" => Some(Self::Live),
            "replay" => Some(Self::Replay),
            _ => None,
        }
    }
}

/// The facts a run was made with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunManifest {
    /// The engine commit that ran.
    pub engine_commit: Revision,
    /// The SHA-256 of the pinned harness source.
    pub harness_sha256: Digest,
    /// The identifier of the container image.
    pub image_id: String,
    /// The models the run may call, by identifier.
    pub models: Vec<Text>,
    /// The digest of the price table in force.
    pub price_table: Digest,
    /// The date the price table took effect, as `YYYY-MM-DD`.
    pub price_effective: String,
    /// The spend cap of the run.
    pub cap: Cost,
    /// Live or replay.
    pub mode: RunMode,
}

impl RunManifest {
    /// The canonical bytes. Refuses an empty image identifier or a malformed date.
    pub fn canonical_bytes(&self) -> Result<Vec<u8>, crate::Error> {
        self.check()
            .map_err(|reason| crate::Error::Encode { reason })?;
        let models: Vec<&str> = self.models.iter().map(Text::as_str).collect();
        let cap = serde_json::to_value(self.cap).map_err(|source| crate::Error::Encode {
            reason: source.to_string(),
        })?;
        let value = json!({
            "format": RUN_FORMAT,
            "engine_commit": self.engine_commit.as_str(),
            "harness_sha256": self.harness_sha256.to_string(),
            "image_id": self.image_id,
            "models": models,
            "price_table": self.price_table.to_string(),
            "price_effective": self.price_effective,
            "cap": cap,
            "mode": self.mode.wire(),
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
        let cap_text = match object.get("cap") {
            Some(Value::String(text)) => text.as_str(),
            _ => return Err("cap is not a string".to_owned()),
        };
        let mode = RunMode::from_wire(str_field(&object, "mode")?)
            .ok_or_else(|| "mode is neither live nor replay".to_owned())?;
        let manifest = Self {
            engine_commit: revision_of(str_field(&object, "engine_commit")?)?,
            harness_sha256: digest_of(str_field(&object, "harness_sha256")?)?,
            image_id: str_field(&object, "image_id")?.to_owned(),
            models,
            price_table: digest_of(str_field(&object, "price_table")?)?,
            price_effective: str_field(&object, "price_effective")?.to_owned(),
            cap: cost_of(cap_text)?,
            mode,
        };
        manifest.check()?;
        Ok(manifest)
    }

    fn check(&self) -> Result<(), String> {
        if self.image_id.is_empty() {
            return Err("image_id is empty".to_owned());
        }
        let date = self.price_effective.as_bytes();
        let shaped = date.len() == 10
            && date[4] == b'-'
            && date[7] == b'-'
            && [0, 1, 2, 3, 5, 6, 8, 9]
                .iter()
                .all(|&i| date[i].is_ascii_digit());
        if !shaped {
            return Err("price_effective is not YYYY-MM-DD".to_owned());
        }
        Ok(())
    }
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

    /// The index lines, in order. A missing index has none. A torn last line, an empty line, a line with a carriage
    /// return, a line over the limit, or an index over [`MAX_INDEX_BYTES`] is an error. Nothing is repaired.
    pub fn index_lines(&self) -> Result<Vec<String>, Error> {
        let path = self.file(INDEX_FILE)?;
        let bytes = match self.store.read_capped(&path, MAX_INDEX_BYTES) {
            Ok(bytes) => bytes,
            Err(Error::Missing { .. }) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        match parse_index(&bytes) {
            Ok((_, true)) => Err(corrupt(&path, "the last line is torn")),
            Ok((lines, false)) => Ok(lines),
            Err(reason) => Err(corrupt(&path, reason)),
        }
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
            walk.ids.push(id);
            for child in self.entries(&run.path, report) {
                match child.name.as_str() {
                    JOURNAL_FILE | INDEX_FILE if !child.kind.is_file() => {
                        report.fault(self.rel(&child.path), "not a regular file");
                    }
                    JOURNAL_FILE => self.verify_journal(&child.path, report),
                    INDEX_FILE => self.verify_index(&child.path, report),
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

    fn verify_index(&self, path: &Path, report: &mut StoreReport) {
        match self.read_capped(path, MAX_INDEX_BYTES) {
            Err(error) => report.push_error(self.root(), &error),
            Ok(bytes) => match parse_index(&bytes) {
                Err(reason) => report.fault(self.rel(path), reason),
                Ok((_, true)) => report.notice(
                    self.rel(path),
                    "a torn last line: the next append removes it",
                ),
                Ok((_, false)) => {}
            },
        }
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
