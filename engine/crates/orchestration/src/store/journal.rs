//! An append-only JSON-lines journal of model calls, in a run directory. Each entry is one canonical JSON object and a
//! `\n`, synced before `append` returns. The journal is reached through [`super::RunDir`], which holds the store's lock
//! for every write.
//!
//! Torn tails. A crash in the middle of an append leaves a last line with no `\n`. Reading never repairs it:
//! [`Journal::entries`] refuses it as corrupt, and [`Journal::read`] reports it as `torn`, which `verify` shows as a
//! notice. Appending does repair it: [`Journal::append`] truncates the torn bytes first and records a repair saying so (see `Store::take_repairs`).
//! Lines are split on `\n` only. A `\r` anywhere in a line is refused.
//!
//! Limits. The file is at most [`MAX_JOURNAL_BYTES`] and each line at most [`MAX_JOURNAL_LINE_BYTES`] without its
//! newline. Larger files are refused before they are read, and an append that would pass the file limit is refused
//! before anything is written.

use super::manifest::{
    canonical, cost_of, expect_keys as expect, id_of, parse_canonical, str_field, text_of,
};
use super::{
    MAX_JOURNAL_BYTES, MAX_JOURNAL_LINE_BYTES, Notice, complete_lines, prepare_append,
    refuse_non_file,
};
use crate::Error;
use hypertrial_contracts::{Cost, RecordId, Text};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

/// How a model call ended, as the journal records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransferOutcome {
    /// The model replied.
    Replied,
    /// The model refused the request.
    Refused,
    /// The call failed. Its charge is the total over its attempts, which is zero when every attempt failed before its
    /// send.
    Failed,
    /// Nothing was sent, and the charge is zero. The cases are, for example: a budget stop, a refusal before any send, a
    /// credential that could not be read on the only attempt, or a connection that could not be opened on the only attempt
    /// (for example a refused connection, a name that does not resolve, a lookup that timed out, or a failed connection).
    /// After an earlier attempt, such a call is `Failed`, charged for the attempts before it.
    NotSent,
}

impl TransferOutcome {
    fn wire(self) -> &'static str {
        match self {
            Self::Replied => "replied",
            Self::Refused => "refused",
            Self::Failed => "failed",
            Self::NotSent => "not_sent",
        }
    }

    fn from_wire(text: &str) -> Option<Self> {
        match text {
            "replied" => Some(Self::Replied),
            "refused" => Some(Self::Refused),
            "failed" => Some(Self::Failed),
            "not_sent" => Some(Self::NotSent),
            _ => None,
        }
    }
}

/// One journal entry. An intent is written before a model call is made, and a transfer after it ends in any outcome.
/// A call with an intent and no transfer was interrupted, and its worst case is counted as spent.
///
/// The entries pair. A call has at most one intent, written first, and at most one transfer, written after that
/// intent. An intent with no transfer is valid: it is a call that was interrupted, which the build's ledger charges at its worst case.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum JournalEntry {
    /// Written before the call, with the most the call may cost.
    Intent {
        /// The call's identifier.
        call: RecordId,
        /// The stage that made the call.
        stage: Text,
        /// The most the call may cost.
        worst_case: Cost,
    },
    /// Written after the call ends.
    Transfer {
        /// The call's identifier, the same as its intent's.
        call: RecordId,
        /// The stage that made the call.
        stage: Text,
        /// The model that was called.
        model: Text,
        /// How the call ended.
        outcome: TransferOutcome,
        /// What the call cost, which is zero when nothing was charged. A [`TransferOutcome::NotSent`] transfer is
        /// always zero.
        charged: Cost,
    },
}

impl JournalEntry {
    /// The JSON object of the entry. Costs are their six-decimal text, as in the other manifests.
    fn to_value(&self) -> Result<Value, Error> {
        let cost = |value: Cost| {
            serde_json::to_value(value).map_err(|source| Error::Encode {
                reason: source.to_string(),
            })
        };
        Ok(match self {
            Self::Intent {
                call,
                stage,
                worst_case,
            } => json!({
                "kind": "intent",
                "call": call.as_str(),
                "stage": stage.as_str(),
                "worst_case": cost(*worst_case)?,
            }),
            Self::Transfer {
                call,
                stage,
                model,
                outcome,
                charged,
            } => json!({
                "kind": "transfer",
                "call": call.as_str(),
                "stage": stage.as_str(),
                "model": model.as_str(),
                "outcome": outcome.wire(),
                "charged": cost(*charged)?,
            }),
        })
    }

    /// Refuses a combination the journal never holds: a call that was not sent cannot have been charged.
    pub(super) fn check(&self) -> Result<(), String> {
        match self {
            Self::Transfer {
                outcome: TransferOutcome::NotSent,
                charged,
                ..
            } if *charged != Cost::from_micro_dollars(0) => {
                Err("a transfer that was not sent is charged, but nothing was sent".to_owned())
            }
            _ => Ok(()),
        }
    }

    /// Parses an entry. Every field of its kind is required and no other field is accepted.
    fn from_object(object: &Map<String, Value>) -> Result<Self, String> {
        let cost_field = |key: &str| match object.get(key) {
            Some(Value::String(text)) => cost_of(text),
            _ => Err(format!("{key} is not a cost text")),
        };
        let entry = match str_field(object, "kind")? {
            "intent" => {
                expect(object, &["kind", "call", "stage", "worst_case"])?;
                Self::Intent {
                    call: id_of(str_field(object, "call")?)?,
                    stage: text_of(str_field(object, "stage")?)?,
                    worst_case: cost_field("worst_case")?,
                }
            }
            "transfer" => {
                expect(
                    object,
                    &["kind", "call", "stage", "model", "outcome", "charged"],
                )?;
                let outcome = TransferOutcome::from_wire(str_field(object, "outcome")?)
                    .ok_or_else(|| {
                        "outcome is not replied, refused, failed or not_sent".to_owned()
                    })?;
                Self::Transfer {
                    call: id_of(str_field(object, "call")?)?,
                    stage: text_of(str_field(object, "stage")?)?,
                    model: text_of(str_field(object, "model")?)?,
                    outcome,
                    charged: cost_field("charged")?,
                }
            }
            other => return Err(format!("kind {other:?} is neither intent nor transfer")),
        };
        entry.check()?;
        Ok(entry)
    }
}

/// The bytes of one journal line for `entry`: its canonical JSON and a `\n`. Refuses an entry that is not valid, and a
/// line over [`MAX_JOURNAL_LINE_BYTES`]. Nothing is written by this function.
pub(super) fn encode(entry: &JournalEntry) -> Result<Vec<u8>, Error> {
    entry.check().map_err(|reason| Error::Encode { reason })?;
    let mut line = canonical(&entry.to_value()?).map_err(|reason| Error::Encode { reason })?;
    if line.len() as u64 > MAX_JOURNAL_LINE_BYTES {
        return Err(Error::Encode {
            reason: format!(
                "a journal line of {} bytes is over the {MAX_JOURNAL_LINE_BYTES}-byte limit",
                line.len()
            ),
        });
    }
    line.push(b'\n');
    Ok(line)
}

/// The calls a journal has seen, used to check that its entries pair.
#[derive(Debug, Default)]
pub(crate) struct Pairs {
    intents: BTreeMap<String, Text>,
    transfers: BTreeSet<String>,
}

impl Pairs {
    /// Admits the next entry, or says why it cannot follow the entries before it: a second intent for a call, a transfer
    /// with no matching intent and stage before it, or a second transfer for a call.
    pub(crate) fn admit(&mut self, entry: &JournalEntry) -> Result<(), String> {
        entry.check()?;
        match entry {
            JournalEntry::Intent { call, stage, .. } => {
                if self
                    .intents
                    .insert(call.as_str().to_owned(), stage.clone())
                    .is_some()
                {
                    return Err(format!("a second intent for {call}"));
                }
            }
            JournalEntry::Transfer { call, stage, .. } => {
                let Some(expected) = self.intents.get(call.as_str()) else {
                    return Err(format!("a transfer for {call} has no intent before it"));
                };
                if expected != stage {
                    return Err(format!(
                        "a transfer for {call} has a different stage from its intent"
                    ));
                }
                if !self.transfers.insert(call.as_str().to_owned()) {
                    return Err(format!("a second transfer for {call}"));
                }
            }
        }
        Ok(())
    }
}

/// What reading a journal found: its entries, and whether the file ends in a torn line that was not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Contents {
    pub(super) entries: Vec<JournalEntry>,
    pub(super) torn: bool,
}

/// A journal file. Its paths in errors are absolute, and its notices are relative to the target directory `root`. A
/// journal whose complete lines do not pair is refused by every read and every append.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Journal {
    root: PathBuf,
    path: PathBuf,
}

impl Journal {
    /// A journal at `path`, below the target directory `root`. The file is created by the first append.
    pub(super) fn new(root: &Path, path: PathBuf) -> Self {
        Self {
            root: root.to_owned(),
            path,
        }
    }

    /// Checks that `entry` may follow the journal as it is: its calls pair. Nothing is written. A journal whose complete
    /// lines do not pair is a [`Error::Corrupt`] here, as on read.
    pub(super) fn check_next(&self, entry: &JournalEntry) -> Result<(), Error> {
        let mut pairs = Pairs::default();
        for existing in self.read()?.entries {
            pairs
                .admit(&existing)
                .map_err(|reason| self.corrupt(&reason))?;
        }
        pairs.admit(entry).map_err(|reason| self.corrupt(&reason))
    }

    /// Appends one encoded line, from [`encode`], and syncs it. Any torn last line is removed first, and `record` is called
    /// with the removal as soon as it is made, before any later step that can fail. `entry` is the entry `line` encodes:
    /// its pairing is checked first, so a refused entry writes nothing.
    ///
    /// Fails when the entry does not pair, or when the append would take the file over [`MAX_JOURNAL_BYTES`], before
    /// anything is written.
    pub(super) fn append(
        &self,
        entry: &JournalEntry,
        line: &[u8],
        record: impl FnOnce(&Notice),
    ) -> Result<(), Error> {
        self.refuse_symlink()?;
        self.check_next(entry)?;
        prepare_append(
            &self.root,
            &self.path,
            line.len() as u64,
            MAX_JOURNAL_BYTES,
            record,
        )?;
        let created = !self.path.exists();
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|source| self.io(source))?;
        file.write_all(line).map_err(|source| self.io(source))?;
        file.sync_all().map_err(|source| self.io(source))?;
        if let (true, Some(directory)) = (created, self.path.parent()) {
            fs::File::open(directory)
                .and_then(|dir| dir.sync_all())
                .map_err(|source| Error::Io {
                    path: directory.to_owned(),
                    source,
                })?;
        }
        Ok(())
    }

    /// Reads every entry. A missing file has no entries. A torn last line, a line that is not canonical JSON of a
    /// known entry, or a `\r` is a [`Error::Corrupt`]. Reading never repairs the file.
    pub(super) fn entries(&self) -> Result<Vec<JournalEntry>, Error> {
        let contents = self.read()?;
        if contents.torn {
            return Err(self.corrupt("the last line is torn"));
        }
        Ok(contents.entries)
    }

    /// Reads the complete lines and reports whether a torn last line was left out. Each complete line must be a valid
    /// entry, so a malformed line is a [`Error::Corrupt`] even when a torn line follows it, and the entries must pair.
    /// Reading never repairs the file.
    pub(super) fn read(&self) -> Result<Contents, Error> {
        let Some(bytes) = self.read_capped()? else {
            return Ok(Contents {
                entries: Vec::new(),
                torn: false,
            });
        };
        let (complete, torn) = complete_lines(&bytes);
        let text = std::str::from_utf8(complete).map_err(|_| self.corrupt("not UTF-8"))?;
        let entries = text
            .split_terminator('\n')
            .map(|line| self.parse_line(line))
            .collect::<Result<Vec<_>, Error>>()?;
        let mut pairs = Pairs::default();
        for entry in &entries {
            pairs.admit(entry).map_err(|reason| self.corrupt(&reason))?;
        }
        Ok(Contents { entries, torn })
    }

    fn parse_line(&self, line: &str) -> Result<JournalEntry, Error> {
        if line.contains('\r') {
            return Err(self.corrupt("a line has a carriage return"));
        }
        if line.len() as u64 > MAX_JOURNAL_LINE_BYTES {
            return Err(self.corrupt("a line is over the length limit"));
        }
        let object = parse_canonical(line.as_bytes(), "a journal line")
            .map_err(|reason| self.corrupt(&reason))?;
        let entry = JournalEntry::from_object(&object).map_err(|reason| self.corrupt(&reason))?;
        if entry.to_value()? != Value::Object(object) {
            return Err(self.corrupt("a line does not match its entry"));
        }
        Ok(entry)
    }

    /// Reads the file, refusing a symbolic link and a file over [`MAX_JOURNAL_BYTES`] before it is read. A missing
    /// file is `None`.
    fn read_capped(&self) -> Result<Option<Vec<u8>>, Error> {
        self.refuse_symlink()?;
        let meta = match fs::metadata(&self.path) {
            Ok(meta) => meta,
            Err(source) if source.kind() == ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(self.io(source)),
        };
        if meta.len() > MAX_JOURNAL_BYTES {
            return Err(self.corrupt("over the journal size limit; the file was not read"));
        }
        fs::read(&self.path)
            .map(Some)
            .map_err(|source| self.io(source))
    }

    /// Refuses a symbolic link at the file, and a file that exists but is not a regular file.
    fn refuse_symlink(&self) -> Result<(), Error> {
        refuse_non_file(&self.path)
    }

    fn io(&self, source: std::io::Error) -> Error {
        Error::Io {
            path: self.path.clone(),
            source,
        }
    }

    fn corrupt(&self, reason: &str) -> Error {
        Error::Corrupt {
            path: self.path.clone(),
            reason: reason.to_owned(),
        }
    }
}
