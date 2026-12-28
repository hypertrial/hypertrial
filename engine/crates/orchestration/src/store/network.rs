//! Networks and heads: a network manifest is committed when its file is written, and a revision's head moves to it
//! when HEAD is replaced. Both are validated in full before they are written or trusted.
//!
//! Head rule. HEAD is not chained to the current head of its own revision. A network's `previous` names the network it was
//! built from: a network of an earlier revision, or, when a check runs again at the same revision, the network it replaced
//! (see `revise::check`). So a revision can hold more than one network, and a head moves to the newest one. Only `previous`
//! is checked against the store: its file must exist, hash to its name, and be at `previous.revision`. The earlier network's
//! records are audited by its own verification, not here.
//!
//! A HEAD is one line: the network digest, and, when a check or a revise moved it, a space and the digest of that
//! revision's engine report (see `set_head_reported`). A HEAD with no report names a network that a build made.

use super::ids::listing;
use super::manifest::{NetworkManifest, Previous};
use super::objects::check_name;
use super::{MAX_HEAD_BYTES, MAX_MANIFEST_BYTES, Store, corrupt, digest_from_name};
use crate::Error;
use hypertrial_contracts::{Digest, Network, Record, Revision};
use std::path::{Path, PathBuf};

/// The network and the report that a HEAD names. The report is absent when a build moved the head.
pub(super) type HeadEntry = (Digest, Option<Digest>);

/// The directory of network manifests, below the target.
const NETWORKS: &str = "networks";
/// The directory of revisions, below the target.
const REVISIONS: &str = "revisions";

/// What checking one stored network found. The manifest is present when the manifest itself loads. The network is
/// present only when nothing is wrong. Every error found is kept, so one check reports every problem.
pub(super) struct Audit {
    pub(super) manifest: Option<NetworkManifest>,
    pub(super) network: Option<Network>,
    pub(super) errors: Vec<Error>,
}

impl Audit {
    fn failed(error: Error) -> Self {
        Self {
            manifest: None,
            network: None,
            errors: vec![error],
        }
    }
}

impl Store {
    /// Validates a network manifest against the records, logs and previous network it names, then stores it. Returns
    /// its digest.
    ///
    /// Nothing is written unless the whole network loads. Writing the same manifest again writes nothing. Requires the
    /// exclusive lock.
    pub fn write_network(&self, manifest: &NetworkManifest) -> Result<Digest, Error> {
        let bytes = manifest.canonical_bytes()?;
        let digest = Digest::of_bytes(&bytes);
        let path = self.network_path(&digest);
        let (_, errors) = audit_manifest(self, manifest, &path);
        if let Some(error) = errors.into_iter().next() {
            return Err(error);
        }
        self.ensure_dirs(&[NETWORKS])?;
        self.write_once(&path, &bytes, MAX_MANIFEST_BYTES)?;
        Ok(digest)
    }

    /// The network digest that is the head of `revision`, or `None` when the revision has no head.
    pub fn head(&self, revision: &Revision) -> Result<Option<Digest>, Error> {
        Ok(self.head_entry(revision)?.map(|(network, _)| network))
    }

    /// The digest of the engine report that the head of `revision` records, or `None` when the head has none (a build
    /// moved it, or the revision has no head).
    pub fn head_report(&self, revision: &Revision) -> Result<Option<Digest>, Error> {
        Ok(self.head_entry(revision)?.and_then(|(_, report)| report))
    }

    /// Reads HEAD of `revision` in full: the network it names, and the report, when it names one.
    pub(super) fn head_entry(&self, revision: &Revision) -> Result<Option<HeadEntry>, Error> {
        let path = self.head_path(revision);
        match self.read_capped(&path, MAX_HEAD_BYTES) {
            Ok(bytes) => {
                let text =
                    std::str::from_utf8(&bytes).map_err(|_| corrupt(&path, "HEAD is not UTF-8"))?;
                let mut parts = text.split(' ');
                let network = parts.next().unwrap_or_default();
                let network = Digest::from_hex(network)
                    .map_err(|source| corrupt(&path, source.to_string()))?;
                let report = match parts.next() {
                    None => None,
                    Some(text) => Some(
                        Digest::from_hex(text)
                            .map_err(|source| corrupt(&path, source.to_string()))?,
                    ),
                };
                if parts.next().is_some() {
                    return Err(corrupt(
                        &path,
                        "HEAD names more than a network and a report",
                    ));
                }
                Ok(Some((network, report)))
            }
            Err(Error::Missing { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Moves the head of `revision` to `network`, after the network loads in full and is at `revision`. HEAD is the
    /// commit point of a network: until it moves, the previous head stands. The head names no report, so it is the head of
    /// a build; a network that a check or a revise made moves the head with [`Store::set_head_reported`]. Requires the
    /// exclusive lock.
    pub fn set_head(&self, revision: &Revision, network: &Digest) -> Result<(), Error> {
        self.write_head(revision, network, None)
    }

    /// Moves the head of `revision` to `network` and records `report`, the stored engine report of that network. The
    /// report must be stored and be the report of `network` at `revision` (see `Store::read_report_for`). HEAD is written
    /// in one piece, so the network and its report move together. Requires the exclusive lock.
    pub fn set_head_reported(
        &self,
        revision: &Revision,
        network: &Digest,
        report: &Digest,
    ) -> Result<(), Error> {
        self.read_report_for(report, network, revision)?;
        self.write_head(revision, network, Some(report))
    }

    fn write_head(
        &self,
        revision: &Revision,
        network: &Digest,
        report: Option<&Digest>,
    ) -> Result<(), Error> {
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
        let line = match report {
            None => network.to_string(),
            Some(report) => format!("{network} {report}"),
        };
        self.ensure_dirs(&[REVISIONS, revision.as_str()])?;
        if let (Some((old_network, Some(old_report))), Some(new_report)) =
            (self.head_entry(revision)?, report)
            && old_network != *network
            && manifest.previous.as_ref().is_some_and(|previous| {
                previous.revision == *revision && previous.network == old_network
            })
        {
            self.write_transition(revision, old_network, old_report, *network, *new_report)?;
        }
        self.write_atomic(&self.head_path(revision), line.as_bytes())
    }

    /// The manifest of the network stored under `digest`, after the network loads in full. Used by the store's own modules
    /// and by the loops, which read a network's `previous` chain.
    pub fn network_manifest(&self, digest: &Digest) -> Result<NetworkManifest, Error> {
        Ok(self.load_by_digest(digest)?.1)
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

    /// The heads of the revisions that have one, sorted by revision. A revision directory with no HEAD is not listed.
    /// Each HEAD is read as [`Store::head`] reads it, so a corrupt HEAD is an error.
    pub fn heads(&self) -> Result<Vec<(Revision, Digest)>, Error> {
        let dir = self.root().join(REVISIONS);
        self.check_path(&dir)?;
        let mut heads = Vec::new();
        for entry in listing(&dir)? {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(revision) = Revision::new(&name) else {
                continue;
            };
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            if let Some(digest) = self.head(&revision)? {
                heads.push((revision, digest));
            }
        }
        heads.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(heads)
    }

    /// The stored networks whose `previous` names `network`, sorted by digest. Empty when no stored network names it.
    /// Every stored manifest is read, so a manifest that cannot be read is an error.
    pub fn successors(&self, network: &Digest) -> Result<Vec<Digest>, Error> {
        Ok(self
            .stored_manifests()?
            .into_iter()
            .filter(|(_, manifest)| {
                manifest
                    .previous
                    .as_ref()
                    .is_some_and(|previous| previous.network == *network)
            })
            .map(|(digest, _)| digest)
            .collect())
    }

    /// Every stored network manifest with its digest, sorted by digest. A file whose name is not a digest is skipped,
    /// and verify reports it. Each manifest is checked for its name and format, and a failure is an error.
    pub(super) fn stored_manifests(&self) -> Result<Vec<(Digest, NetworkManifest)>, Error> {
        let dir = self.root().join(NETWORKS);
        self.check_path(&dir)?;
        let mut manifests = Vec::new();
        for entry in listing(&dir)? {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(digest) = digest_from_name(&name, "json") else {
                continue;
            };
            let path = dir.join(&name);
            let bytes = self.read_capped(&path, MAX_MANIFEST_BYTES)?;
            check_name(&path, &digest, &bytes)?;
            let manifest =
                NetworkManifest::from_bytes(&bytes).map_err(|reason| corrupt(&path, reason))?;
            manifests.push((digest, manifest));
        }
        manifests.sort_by_key(|(digest, _)| *digest);
        Ok(manifests)
    }

    /// Loads the network stored under `digest`. Returns the first error the audit found.
    pub(super) fn load_by_digest(
        &self,
        digest: &Digest,
    ) -> Result<(Network, NetworkManifest), Error> {
        let audit = audit_stored(self, digest);
        if let Some(error) = audit.errors.into_iter().next() {
            return Err(error);
        }
        match (audit.network, audit.manifest) {
            (Some(network), Some(manifest)) => Ok((network, manifest)),
            _ => Err(corrupt(
                &self.network_path(digest),
                "the network could not be built",
            )),
        }
    }

    pub(super) fn network_path(&self, digest: &Digest) -> PathBuf {
        self.root().join(NETWORKS).join(format!("{digest}.json"))
    }

    /// The file that holds the head of `revision`, whether or not it exists.
    pub(crate) fn head_path(&self, revision: &Revision) -> PathBuf {
        self.root()
            .join(REVISIONS)
            .join(revision.as_str())
            .join("HEAD")
    }
}

/// Checks the network stored under `digest` and collects every error: its file name, its manifest, each record, each
/// record's id, each log, the previous network, and the network's own rules.
pub(super) fn audit_stored(store: &Store, digest: &Digest) -> Audit {
    let path = store.network_path(digest);
    let bytes = match store.read_capped(&path, MAX_MANIFEST_BYTES) {
        Ok(bytes) => bytes,
        Err(error) => return Audit::failed(error),
    };
    if let Err(error) = check_name(&path, digest, &bytes) {
        return Audit::failed(error);
    }
    let manifest = match NetworkManifest::from_bytes(&bytes) {
        Ok(manifest) => manifest,
        Err(reason) => return Audit::failed(corrupt(&path, reason)),
    };
    let (network, errors) = audit_manifest(store, &manifest, &path);
    Audit {
        manifest: Some(manifest),
        network,
        errors,
    }
}

/// Checks a manifest against the store. Returns the network when it has no errors, and every error otherwise.
fn audit_manifest(
    store: &Store,
    manifest: &NetworkManifest,
    path: &Path,
) -> (Option<Network>, Vec<Error>) {
    let mut errors = Vec::new();
    let mut records = Vec::with_capacity(manifest.records.len());
    for reference in &manifest.records {
        match store.get_record(&reference.digest) {
            Ok(record) if record.id() == &reference.id => records.push(record),
            Ok(record) => errors.push(corrupt(
                path,
                format!("record {} is stored as {}", reference.id, record.id()),
            )),
            Err(error) => errors.push(error),
        }
    }
    if let Some(previous) = &manifest.previous
        && let Err(error) = check_previous(store, previous)
    {
        errors.push(error);
    }
    for record in &records {
        if let Record::Result(result) = record
            && let Err(error) = store.get_log(&result.log_digest)
        {
            errors.push(error);
        }
    }
    if !errors.is_empty() {
        return (None, errors);
    }
    let network = match Network::new(records) {
        Ok(network) => network,
        Err(source) => return (None, vec![corrupt(path, source.to_string())]),
    };
    if network.record_count() > 0 && network.revision() != Some(&manifest.revision) {
        return (
            None,
            vec![corrupt(path, "a record is not at the manifest's revision")],
        );
    }
    (Some(network), errors)
}

/// Checks that the previous network is stored, hashes to its name, and is at the revision the manifest names.
fn check_previous(store: &Store, previous: &Previous) -> Result<(), Error> {
    let path = store.network_path(&previous.network);
    let bytes = store.read_capped(&path, MAX_MANIFEST_BYTES)?;
    check_name(&path, &previous.network, &bytes)?;
    let manifest = NetworkManifest::from_bytes(&bytes).map_err(|reason| corrupt(&path, reason))?;
    if manifest.revision != previous.revision {
        return Err(corrupt(
            &path,
            format!(
                "the previous network is at revision {}, not {}",
                manifest.revision, previous.revision
            ),
        ));
    }
    Ok(())
}
