//! Networks and heads: a network manifest is committed when its file is written, and a revision's head moves to it
//! when HEAD is replaced. Both are validated in full before they are written or trusted.

use super::Store;
use super::manifest::NetworkManifest;
use super::objects::{check_name, corrupt};
use crate::Error;
use hypertrial_contracts::{Digest, Network, Record, Revision};
use std::path::{Path, PathBuf};

/// The directory of network manifests, below the target.
const NETWORKS: &str = "networks";
/// The directory of revisions, below the target.
const REVISIONS: &str = "revisions";

impl Store {
    /// Validates a network manifest against the records and logs it names, then stores it. Returns its digest.
    ///
    /// Nothing is written unless the whole network loads. Writing the same manifest again writes nothing.
    pub fn write_network(&self, manifest: &NetworkManifest) -> Result<Digest, Error> {
        let bytes = manifest.canonical_bytes()?;
        let digest = Digest::of_bytes(&bytes);
        let path = self.network_path(&digest);
        self.assemble(manifest, &path)?;
        self.ensure_dirs(&[NETWORKS])?;
        self.write_once(&path, &bytes)?;
        Ok(digest)
    }

    /// The network digest that is the head of `revision`, or `None` when the revision has no head.
    pub fn head(&self, revision: &Revision) -> Result<Option<Digest>, Error> {
        let path = self.head_path(revision);
        match self.read_file(&path) {
            Ok(bytes) => {
                let text =
                    std::str::from_utf8(&bytes).map_err(|_| corrupt(&path, "HEAD is not UTF-8"))?;
                Digest::from_hex(text)
                    .map(Some)
                    .map_err(|source| corrupt(&path, source.to_string()))
            }
            Err(Error::Missing { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Moves the head of `revision` to `network`, after the network loads in full and is at `revision`. HEAD is the
    /// commit point of a network: until it moves, the previous head stands.
    pub fn set_head(&self, revision: &Revision, network: &Digest) -> Result<(), Error> {
        let (_, manifest) = self.load_by_digest(network)?;
        if manifest.revision != *revision {
            return Err(corrupt(
                &self.network_path(network),
                format!(
                    "the network is at revision {}, not {revision}",
                    manifest.revision
                ),
            ));
        }
        self.ensure_dirs(&[REVISIONS, revision.as_str()])?;
        self.write_atomic(&self.head_path(revision), network.to_string().as_bytes())
    }

    /// Loads the network at the head of `revision`, checking every record, log and rule. Returns the network and its
    /// manifest.
    pub fn load_network(&self, revision: &Revision) -> Result<(Network, NetworkManifest), Error> {
        let digest = self.head(revision)?.ok_or_else(|| Error::Missing {
            path: self.head_path(revision),
        })?;
        let (network, manifest) = self.load_by_digest(&digest)?;
        if manifest.revision != *revision {
            return Err(corrupt(
                &self.head_path(revision),
                "HEAD names a network of another revision",
            ));
        }
        Ok((network, manifest))
    }

    /// Loads the network stored under `digest`, checking its file name, its manifest and everything it names.
    pub(super) fn load_by_digest(
        &self,
        digest: &Digest,
    ) -> Result<(Network, NetworkManifest), Error> {
        let path = self.network_path(digest);
        let bytes = self.read_file(&path)?;
        check_name(&path, digest, &bytes)?;
        let manifest =
            NetworkManifest::from_bytes(&bytes).map_err(|reason| corrupt(&path, reason))?;
        let network = self.assemble(&manifest, &path)?;
        Ok((network, manifest))
    }

    /// Builds the network a manifest names. Every record must load and carry the id the manifest gives it, the records
    /// must form a valid network at the manifest's revision, every result's log must exist, and every reused result
    /// must be a result of the network.
    fn assemble(&self, manifest: &NetworkManifest, path: &Path) -> Result<Network, Error> {
        let mut records = Vec::with_capacity(manifest.records.len());
        for reference in &manifest.records {
            let record = self.get_record(&reference.digest)?;
            if record.id() != &reference.id {
                return Err(corrupt(
                    path,
                    format!("record {} is stored as {}", reference.id, record.id()),
                ));
            }
            records.push(record);
        }
        let network = Network::new(records).map_err(|source| corrupt(path, source.to_string()))?;
        if network.record_count() > 0 && network.revision() != Some(&manifest.revision) {
            return Err(corrupt(path, "a record is not at the manifest's revision"));
        }
        for record in network.records() {
            if let Record::Result(result) = record {
                self.get_log(&result.log_digest)?;
            }
        }
        for id in &manifest.reused_results {
            if !matches!(network.get(id), Some(Record::Result(_))) {
                return Err(corrupt(
                    path,
                    format!("reused result {id} is not a result of the network"),
                ));
            }
        }
        Ok(network)
    }

    fn network_path(&self, digest: &Digest) -> PathBuf {
        self.root().join(NETWORKS).join(format!("{digest}.json"))
    }

    fn head_path(&self, revision: &Revision) -> PathBuf {
        self.root()
            .join(REVISIONS)
            .join(revision.as_str())
            .join("HEAD")
    }
}
