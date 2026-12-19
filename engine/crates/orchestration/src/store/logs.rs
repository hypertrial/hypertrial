//! Log objects: raw log bytes, named by their SHA-256.
//!
//! A log is stored verbatim and named by `Digest::of_bytes` of its bytes. A result's `log_digest` must name a log here,
//! so an adapter stores the exact bytes it hashed. A runner's own digest is not a log's name; see
//! `CheckOutcome::log_matches_result`. A file over [`MAX_LOG_BYTES`] is refused before it is read.

use super::objects::check_name;
use super::{MAX_LOG_BYTES, Store, check_size};
use crate::Error;
use hypertrial_contracts::Digest;

/// The directory of log objects, below the target.
const LOGS: &str = "logs";

impl Store {
    /// Stores log bytes and returns their digest. Storing the same bytes again writes nothing. Requires the exclusive
    /// lock.
    pub fn put_log(&self, bytes: &[u8]) -> Result<Digest, Error> {
        check_size(bytes, MAX_LOG_BYTES)?;
        let digest = Digest::of_bytes(bytes);
        let hex = digest.to_string();
        self.ensure_dirs(&[LOGS, &hex[..2]])?;
        self.write_once(
            &self.sharded_path(LOGS, &digest, "log"),
            bytes,
            MAX_LOG_BYTES,
        )?;
        Ok(digest)
    }

    /// The file a log with `digest` is stored at, whether or not it exists.
    pub(crate) fn log_path(&self, digest: &Digest) -> std::path::PathBuf {
        self.sharded_path(LOGS, digest, "log")
    }

    /// Reads log bytes. They must hash to `digest`.
    pub fn get_log(&self, digest: &Digest) -> Result<Vec<u8>, Error> {
        let path = self.sharded_path(LOGS, digest, "log");
        let bytes = self.read_capped(&path, MAX_LOG_BYTES)?;
        check_name(&path, digest, &bytes)?;
        Ok(bytes)
    }
}
