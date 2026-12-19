//! Search results and rejected-output records: JSON objects named by the SHA-256 of their bytes. A search result is an
//! object of `search/`, and a refused model item is an object of `rejected/`. Both are written once, read back only when
//! their name matches their bytes, and checked by `verify` like logs. A file over its limit is refused before it is read.

use super::objects::check_name;
use super::{MAX_REJECTED_BYTES, MAX_SEARCH_BYTES, Store, check_size, digest_from_name};
use crate::Error;
use hypertrial_contracts::Digest;
use std::fs;

/// The directory of search results, below the target.
const SEARCH: &str = "search";
/// The directory of rejected-output records, below the target.
const REJECTED: &str = "rejected";
/// The extension of both kinds of object.
const EXTENSION: &str = "json";

impl Store {
    /// Stores a search result and returns its digest. Storing the same bytes again writes nothing. Requires the exclusive
    /// lock.
    pub fn put_search(&self, bytes: &[u8]) -> Result<Digest, Error> {
        self.put_blob(SEARCH, bytes, MAX_SEARCH_BYTES)
    }

    /// Reads a search result. Its bytes must hash to `digest`.
    pub fn get_search(&self, digest: &Digest) -> Result<Vec<u8>, Error> {
        self.get_blob(SEARCH, digest, MAX_SEARCH_BYTES)
    }

    /// Stores a rejected-output record and returns its digest. Storing the same bytes again writes nothing. Requires the
    /// exclusive lock.
    pub fn put_rejected(&self, bytes: &[u8]) -> Result<Digest, Error> {
        self.put_blob(REJECTED, bytes, MAX_REJECTED_BYTES)
    }

    /// Reads a rejected-output record. Its bytes must hash to `digest`.
    pub fn get_rejected(&self, digest: &Digest) -> Result<Vec<u8>, Error> {
        self.get_blob(REJECTED, digest, MAX_REJECTED_BYTES)
    }

    fn put_blob(&self, directory: &str, bytes: &[u8], limit: u64) -> Result<Digest, Error> {
        check_size(bytes, limit)?;
        let digest = Digest::of_bytes(bytes);
        let hex = digest.to_string();
        self.ensure_dirs(&[directory, &hex[..2]])?;
        self.write_once(
            &self.sharded_path(directory, &digest, EXTENSION),
            bytes,
            limit,
        )?;
        Ok(digest)
    }

    fn get_blob(&self, directory: &str, digest: &Digest, limit: u64) -> Result<Vec<u8>, Error> {
        let path = self.sharded_path(directory, digest, EXTENSION);
        let bytes = self.read_capped(&path, limit)?;
        check_name(&path, digest, &bytes)?;
        Ok(bytes)
    }

    /// Checks each object of `search/` and `rejected/`: its name is a digest, and its bytes hash to it. A directory that
    /// does not exist, as in a store made before these directories existed, has nothing to check.
    pub(super) fn verify_blobs(&self, report: &mut super::StoreReport) {
        for (directory, limit) in [(SEARCH, MAX_SEARCH_BYTES), (REJECTED, MAX_REJECTED_BYTES)] {
            let root = self.root().join(directory);
            if fs::symlink_metadata(&root).is_err() {
                continue;
            }
            for shard in self.entries(&root, report) {
                if !shard.kind.is_dir() || shard.name.len() != 2 {
                    report.fault(self.rel(&shard.path), "unexpected entry");
                    continue;
                }
                for file in self.entries(&shard.path, report) {
                    let named = digest_from_name(&file.name, EXTENSION)
                        .filter(|digest| digest.to_string().starts_with(&shard.name));
                    let Some(digest) = named else {
                        report.fault(self.rel(&file.path), "unexpected name");
                        continue;
                    };
                    if let Err(error) = self.get_blob(directory, &digest, limit) {
                        report.push_error(self.root(), &error);
                    }
                }
            }
        }
    }
}
