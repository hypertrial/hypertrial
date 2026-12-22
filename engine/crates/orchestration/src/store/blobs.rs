//! Search results and rejected-output records: JSON objects named by the SHA-256 of their bytes. A search result is an
//! object of `search/`, and a refused model item is an object of `rejected/`. Both are written once, read back only when
//! their name matches their bytes, and checked by `verify` like logs. A file over its limit is refused before it is read.

use super::manifest::parse_canonical;
use super::objects::check_name;
use super::{
    MAX_REJECTED_BYTES, MAX_REPORT_BYTES, MAX_SEARCH_BYTES, Store, check_size, corrupt,
    digest_from_name,
};
use crate::Error;
use crate::report::FORMAT;
use hypertrial_contracts::{Digest, Revision};
use serde_json::Value;
use std::fs;

/// The directory of search results, below the target.
const SEARCH: &str = "search";
/// The directory of rejected-output records, below the target.
const REJECTED: &str = "rejected";
/// The directory of engine reports, below the target: one per check or revise that moved a head, named by its own digest.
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

    /// Stores the engine report of a check or a revise and returns its digest. The head of the revision records that
    /// digest (see [`Store::set_head_reported`]), so the report and the network it describes move together. Storing the
    /// same bytes again writes nothing. Requires the exclusive lock.
    pub fn put_report(&self, bytes: &[u8]) -> Result<Digest, Error> {
        self.put_blob(REPORTS, bytes, MAX_REPORT_BYTES)
    }

    /// Reads a stored engine report. Its bytes must hash to `digest`. Use `Store::read_report_for` to also check that it
    /// is the report of a given revision and network.
    pub fn get_report(&self, digest: &Digest) -> Result<Vec<u8>, Error> {
        self.get_blob(REPORTS, digest, MAX_REPORT_BYTES)
    }

    /// The file of the engine report `digest`, whether or not it is stored. A report that does not hold up is named by it.
    pub(crate) fn report_path(&self, digest: &Digest) -> std::path::PathBuf {
        self.sharded_path(REPORTS, digest, EXTENSION)
    }

    /// Reads the stored engine report `digest` and checks that it is the report of `network` at `revision`: its bytes hash
    /// to `digest`, and they are canonical JSON of the report format that name that network and revision and no run (a
    /// check or a revise has none). Fails with [`Error::Missing`] when it is not stored, and with [`Error::Corrupt`] at its
    /// file when it does not hold up.
    pub(crate) fn read_report_for(
        &self,
        digest: &Digest,
        network: &Digest,
        revision: &Revision,
    ) -> Result<Vec<u8>, Error> {
        let bytes = self.get_report(digest)?;
        let path = self.sharded_path(REPORTS, digest, EXTENSION);
        match report_names(&bytes) {
            Err(reason) => Err(corrupt(&path, reason)),
            Ok((named, _)) if named != *network => Err(corrupt(
                &path,
                "the report names another network than the head's",
            )),
            Ok((_, named)) if named != *revision => Err(corrupt(
                &path,
                "the report names another revision than the head's",
            )),
            Ok(_) => Ok(bytes),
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

    /// Checks each engine report: its bytes hash to its name, they are canonical JSON of the report format with no run, and
    /// the network they name is stored. Each one that holds up is recorded in the walk, for the heads and the notices.
    pub(super) fn verify_reports(&self, report: &mut super::StoreReport, walk: &mut super::Walk) {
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
                let Some(digest) = named.filter(|_| file.kind.is_file()) else {
                    report.fault(self.rel(&file.path), "unexpected name or entry");
                    continue;
                };
                match self.get_report(&digest) {
                    Err(error) => report.push_error(self.root(), &error),
                    Ok(bytes) => match report_names(&bytes) {
                        Err(reason) => report.fault(self.rel(&file.path), reason),
                        Ok((network, _)) => {
                            if !self.network_path(&network).is_file() {
                                report.fault(
                                    self.rel(&file.path),
                                    "the network this report names is not stored",
                                );
                            }
                            walk.reports.insert(digest);
                        }
                    },
                }
            }
        }
    }
}

/// The network and the revision an engine report names, when its bytes are canonical JSON of the report format, name a
/// network and a revision, and name no run. A check or a revise makes such a report.
fn report_names(bytes: &[u8]) -> Result<(Digest, Revision), String> {
    let object = parse_canonical(bytes, "an engine report")?;
    match object.get("format").and_then(Value::as_str) {
        Some(FORMAT) => {}
        _ => return Err(format!("the format is not {FORMAT}")),
    }
    if object.get("run").is_some_and(|run| !run.is_null()) {
        return Err("the report names a run, and a check or a revise has none".to_owned());
    }
    let network = object
        .get("network")
        .and_then(Value::as_str)
        .and_then(|text| Digest::from_hex(text).ok())
        .ok_or_else(|| "the report names no network".to_owned())?;
    let revision = object
        .get("revision")
        .and_then(Value::as_str)
        .and_then(|text| Revision::new(text).ok())
        .ok_or_else(|| "the report names no revision".to_owned())?;
    Ok((network, revision))
}
