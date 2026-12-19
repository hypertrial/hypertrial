//! Record objects: the canonical bytes of one record, named by their SHA-256. A file over [`MAX_OBJECT_BYTES`] is refused
//! before it is read.

use super::{MAX_OBJECT_BYTES, Store, check_size, corrupt};
use crate::Error;
use hypertrial_contracts::{Digest, Record};
use std::path::Path;

/// The directory of record objects, below the target.
const RECORDS: &str = "objects";

impl Store {
    /// Stores a record and returns its digest. Storing the same record again writes nothing. Requires the exclusive
    /// lock.
    pub fn put_record(&self, record: &Record) -> Result<Digest, Error> {
        let bytes = record.canonical_bytes().map_err(|source| Error::Encode {
            reason: source.to_string(),
        })?;
        check_size(&bytes, MAX_OBJECT_BYTES)?;
        let digest = Digest::of_bytes(&bytes);
        let hex = digest.to_string();
        self.ensure_dirs(&[RECORDS, &hex[..2]])?;
        self.write_once(
            &self.sharded_path(RECORDS, &digest, "json"),
            &bytes,
            MAX_OBJECT_BYTES,
        )?;
        Ok(digest)
    }

    /// Reads a record. Its bytes must hash to `digest`, parse strictly, and be canonical.
    pub fn get_record(&self, digest: &Digest) -> Result<Record, Error> {
        let path = self.sharded_path(RECORDS, digest, "json");
        let bytes = self.read_capped(&path, MAX_OBJECT_BYTES)?;
        check_name(&path, digest, &bytes)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| corrupt(&path, "not UTF-8"))?;
        let record =
            Record::from_json(text).map_err(|source| corrupt(&path, source.to_string()))?;
        let canonical = record
            .canonical_bytes()
            .map_err(|source| corrupt(&path, source.to_string()))?;
        if canonical != bytes {
            return Err(corrupt(&path, "not canonical RFC 8785 bytes"));
        }
        Ok(record)
    }
}

/// Refuses bytes whose SHA-256 is not the name the file was found under.
pub(super) fn check_name(path: &Path, digest: &Digest, bytes: &[u8]) -> Result<(), Error> {
    if Digest::of_bytes(bytes) == *digest {
        Ok(())
    } else {
        Err(corrupt(path, "the bytes do not hash to the file name"))
    }
}
