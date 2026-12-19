//! An append-only JSON-lines journal of model calls. Each entry is one canonical JSON object and a `\n`, synced before
//! `append` returns.
//!
//! Torn tails. A crash in the middle of an append leaves a last line with no `\n`. Reading never repairs it: [`Journal::entries`]
//! refuses it as corrupt. Appending does: [`Journal::append`] truncates the torn bytes first and returns a notice saying
//! so. Lines are split on `\n` only. A `\r` anywhere in a line is refused.
//!
//! Limits. The file is at most [`MAX_JOURNAL_BYTES`] and each line at most [`MAX_JOURNAL_LINE_BYTES`] without its
//! newline. Larger files are refused before they are read.

use super::manifest::{
    canonical, cost_of, expect_keys as expect, id_of, parse_canonical, str_field, text_of,
};
use super::{MAX_JOURNAL_BYTES, MAX_JOURNAL_LINE_BYTES, Notice};
use crate::Error;
use hypertrial_contracts::{Cost, RecordId, Text};
use serde_json::{Map, Value, json};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::PathBuf;

/// How a model call ended, as the journal records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferOutcome {
    /// The model replied.
    Replied,
    /// The model refused the request.
    Refused,
    /// The call failed.
    Failed,
}

impl TransferOutcome {
    fn wire(self) -> &'static str {
        match self {
            Self::Replied => "replied",
            Self::Refused => "refused",
            Self::Failed => "failed",
        }
    }

    fn from_wire(text: &str) -> Option<Self> {
        match text {
            "replied" => Some(Self::Replied),
            "refused" => Some(Self::Refused),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// One journal entry. An intent is written before a model call is made, and a transfer after it ends in any outcome.
/// A call with an intent and no transfer was interrupted, and its worst case is counted as spent.
#[derive(Debug, Clone, PartialEq, Eq)]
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
        /// What the call cost, which is zero when nothing was charged.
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

    /// Parses an entry. Every field of its kind is required and no other field is accepted.
    fn from_object(object: &Map<String, Value>) -> Result<Self, String> {
        let cost_field = |key: &str| match object.get(key) {
            Some(Value::String(text)) => cost_of(text),
            _ => Err(format!("{key} is not a cost text")),
        };
        match str_field(object, "kind")? {
            "intent" => {
                expect(object, &["kind", "call", "stage", "worst_case"])?;
                Ok(Self::Intent {
                    call: id_of(str_field(object, "call")?)?,
                    stage: text_of(str_field(object, "stage")?)?,
                    worst_case: cost_field("worst_case")?,
                })
            }
            "transfer" => {
                expect(
                    object,
                    &["kind", "call", "stage", "model", "outcome", "charged"],
                )?;
                let outcome = TransferOutcome::from_wire(str_field(object, "outcome")?)
                    .ok_or_else(|| "outcome is not replied, refused or failed".to_owned())?;
                Ok(Self::Transfer {
                    call: id_of(str_field(object, "call")?)?,
                    stage: text_of(str_field(object, "stage")?)?,
                    model: text_of(str_field(object, "model")?)?,
                    outcome,
                    charged: cost_field("charged")?,
                })
            }
            other => Err(format!("kind {other:?} is neither intent nor transfer")),
        }
    }
}

/// A journal file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Journal {
    path: PathBuf,
}

impl Journal {
    /// A journal at `path`. The file is created by the first append.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Appends one entry and syncs it. Any torn last line is removed first, and the removal is returned as a notice.
    ///
    /// Fails when the entry's line is over [`MAX_JOURNAL_LINE_BYTES`], or when the file is over
    /// [`MAX_JOURNAL_BYTES`].
    pub fn append(&self, entry: &JournalEntry) -> Result<Option<Notice>, Error> {
        self.refuse_symlink()?;
        let mut line = canonical(&entry.to_value()?).map_err(|reason| Error::Encode { reason })?;
        if line.len() as u64 > MAX_JOURNAL_LINE_BYTES {
            return Err(Error::Encode {
                reason: format!(
                    "a journal line of {} bytes is over the {MAX_JOURNAL_LINE_BYTES}-byte limit",
                    line.len()
                ),
            });
        }
        let notice = self.remove_torn_tail()?;
        line.push(b'\n');
        let created = !self.path.exists();
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|source| self.io(source))?;
        file.write_all(&line).map_err(|source| self.io(source))?;
        file.sync_all().map_err(|source| self.io(source))?;
        if let (true, Some(directory)) = (created, self.path.parent()) {
            fs::File::open(directory)
                .and_then(|dir| dir.sync_all())
                .map_err(|source| Error::Io {
                    path: directory.to_owned(),
                    source,
                })?;
        }
        Ok(notice)
    }

    /// Reads every entry. A missing file has no entries. A torn last line, a line that is not canonical JSON of a
    /// known entry, or a `\r` is a [`Error::Corrupt`]. Reading never repairs the file.
    pub fn entries(&self) -> Result<Vec<JournalEntry>, Error> {
        let Some(bytes) = self.read_capped()? else {
            return Ok(Vec::new());
        };
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        if !bytes.ends_with(b"\n") {
            return Err(self.corrupt("the last line is torn"));
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| self.corrupt("not UTF-8"))?;
        text.split_terminator('\n')
            .map(|line| self.parse_line(line))
            .collect()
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

    /// Truncates bytes after the last `\n` when the file ends without one. Returns the notice, or `None` when nothing
    /// was torn.
    fn remove_torn_tail(&self) -> Result<Option<Notice>, Error> {
        let Some(bytes) = self.read_capped()? else {
            return Ok(None);
        };
        if bytes.is_empty() || bytes.ends_with(b"\n") {
            return Ok(None);
        }
        let keep = bytes
            .iter()
            .rposition(|&byte| byte == b'\n')
            .map_or(0, |index| index + 1);
        let file = OpenOptions::new()
            .write(true)
            .open(&self.path)
            .map_err(|source| self.io(source))?;
        file.set_len(keep as u64)
            .map_err(|source| self.io(source))?;
        file.sync_all().map_err(|source| self.io(source))?;
        Ok(Some(Notice {
            path: self.path.display().to_string(),
            reason: format!(
                "removed {} torn bytes from the end of the journal",
                bytes.len() - keep
            ),
        }))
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

    fn refuse_symlink(&self) -> Result<(), Error> {
        match fs::symlink_metadata(&self.path) {
            Ok(meta) if meta.file_type().is_symlink() => Err(Error::Symlink {
                path: self.path.clone(),
            }),
            _ => Ok(()),
        }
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
