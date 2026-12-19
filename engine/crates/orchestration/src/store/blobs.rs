//! Search results and rejected-output records: JSON objects named by the SHA-256 of their bytes. A search result is an
//! object of `search/`, and a refused model item is an object of `rejected/`. Both are written once, read back only when
//! their name matches their bytes, and checked by `verify` like logs. A file over its limit is refused before it is read.

use super::manifest::parse_canonical;
use super::objects::check_name;
use super::{
    MAX_REJECTED_BYTES, MAX_REPORT_BYTES, MAX_SEARCH_BYTES, Store, check_size, digest_from_name,
};
use crate::Error;
use crate::report::FORMAT;
use hypertrial_contracts::Digest;
use std::fs;

/// The directory of search results, below the target.
const SEARCH: &str = "search";
/// The directory of rejected-output records, below the target.
const REJECTED: &str = "rejected";
/// The directory of engine reports, below the target: one per network a check or a revise committed.
const REPORTS: &str = "reports";
/// The extension of every object here.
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

    /// Stores the engine report of a network that a check or a revise committed. It is named by that network's digest, not
    /// by its own bytes, and `verify` checks that the bytes name the same network and that the network is stored. Storing
    /// the same bytes again writes nothing, and different bytes under the name are a conflict. Requires the exclusive lock.
    pub fn put_report(&self, network: &Digest, bytes: &[u8]) -> Result<(), Error> {
        check_size(bytes, MAX_REPORT_BYTES)?;
        let hex = network.to_string();
        self.ensure_dirs(&[REPORTS, &hex[..2]])?;
        self.write_once(
            &self.sharded_path(REPORTS, network, EXTENSION),
            bytes,
            MAX_REPORT_BYTES,
        )
    }

    /// The stored engine report of `network`, or `None` when none was stored. Reading checks nothing; `verify` does.
    pub fn get_report(&self, network: &Digest) -> Result<Option<Vec<u8>>, Error> {
        let path = self.sharded_path(REPORTS, network, EXTENSION);
        match self.read_capped(&path, MAX_REPORT_BYTES) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(Error::Missing { .. }) => Ok(None),
            Err(error) => Err(error),
        }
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

    /// Checks each engine report: its name is the digest of a stored network, its bytes are canonical JSON of the engine
    /// report format whose `network` is that digest, and the network is stored.
    pub(super) fn verify_reports(&self, report: &mut super::StoreReport) {
        let root = self.root().join(REPORTS);
        if fs::symlink_metadata(&root).is_err() {
            return;
        }
        for shard in self.entries(&root, report) {
            if !shard.kind.is_dir() || shard.name.len() != 2 {
                report.fault(self.rel(&shard.path), "unexpected entry");
                continue;
            }
            for file in self.entries(&shard.path, report) {
                let named = digest_from_name(&file.name, EXTENSION)
                    .filter(|digest| digest.to_string().starts_with(&shard.name));
                let Some(network) = named.filter(|_| file.kind.is_file()) else {
                    report.fault(self.rel(&file.path), "unexpected name or entry");
                    continue;
                };
                match self.get_report(&network) {
                    Err(error) => report.push_error(self.root(), &error),
                    Ok(None) => {}
                    Ok(Some(bytes)) => {
                        if let Err(reason) = check_report(&bytes, &network) {
                            report.fault(self.rel(&file.path), reason);
                        }
                        if !self.network_path(&network).is_file() {
                            report.fault(
                                self.rel(&file.path),
                                "the network this report belongs to is not stored",
                            );
                        }
                    }
                }
            }
        }
    }
}

/// Checks the bytes of an engine report against the network they are stored under.
fn check_report(bytes: &[u8], network: &Digest) -> Result<(), String> {
    let object = parse_canonical(bytes, "an engine report")?;
    match object.get("format").and_then(serde_json::Value::as_str) {
        Some(FORMAT) => {}
        _ => return Err(format!("the format is not {FORMAT}")),
    }
    match object.get("network").and_then(serde_json::Value::as_str) {
        Some(named) if named == network.to_string() => Ok(()),
        _ => Err("the report names another network than the one it is stored under".to_owned()),
    }
}
