//! Log objects: raw log bytes, named by their SHA-256.
//!
//! A log is stored verbatim and named by `Digest::of_bytes` of its bytes. A result's `log_digest` must name a log here,
//! so an adapter stores the log it hashed. See `CheckOutcome::log_matches_result`.

use super::Store;
use super::objects::check_name;
use crate::Error;
use hypertrial_contracts::Digest;

/// The directory of log objects, below the target.
const LOGS: &str = "logs";

impl Store {
    /// Stores log bytes and returns their digest. Storing the same bytes again writes nothing.
    pub fn put_log(&self, bytes: &[u8]) -> Result<Digest, Error> {
        let digest = Digest::of_bytes(bytes);
        let hex = digest.to_string();
        self.ensure_dirs(&[LOGS, &hex[..2]])?;
        self.write_once(&self.sharded_path(LOGS, &digest, "log"), bytes)?;
        Ok(digest)
    }

    /// Reads log bytes. They must hash to `digest`.
    pub fn get_log(&self, digest: &Digest) -> Result<Vec<u8>, Error> {
        let path = self.sharded_path(LOGS, digest, "log");
        let bytes = self.read_file(&path)?;
        check_name(&path, digest, &bytes)?;
        Ok(bytes)
    }
}
