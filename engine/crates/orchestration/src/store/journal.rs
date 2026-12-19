//! An append-only JSON-lines journal. Each entry is one canonical JSON object and a newline, synced before `append`
//! returns. A torn last line, left by a crash in the middle of an append, is an error on read. It is never skipped.

use crate::Error;
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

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

    /// Appends one entry and syncs it. The entry is written as canonical JSON.
    pub fn append(&self, entry: &Value) -> Result<(), Error> {
        self.refuse_symlink()?;
        let mut line =
            super::manifest::canonical(entry).map_err(|reason| Error::Encode { reason })?;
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
        Ok(())
    }

    /// Reads every entry. A missing file has no entries. A torn last line, or a line that is not canonical JSON, is a
    /// [`Error::Corrupt`].
    pub fn entries(&self) -> Result<Vec<Value>, Error> {
        self.refuse_symlink()?;
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => return Err(self.io(source)),
        };
        let text = std::str::from_utf8(&bytes).map_err(|_| self.corrupt("not UTF-8"))?;
        if !text.is_empty() && !text.ends_with('\n') {
            return Err(self.corrupt("the last line is torn"));
        }
        text.lines()
            .map(|line| {
                let value: Value =
                    serde_json::from_str(line).map_err(|_| self.corrupt("a line is not JSON"))?;
                let canonical = super::manifest::canonical(&value)
                    .map_err(|_| self.corrupt("a line cannot be encoded"))?;
                if canonical != line.as_bytes() {
                    return Err(self.corrupt("a line is not canonical RFC 8785 bytes"));
                }
                Ok(value)
            })
            .collect()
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
