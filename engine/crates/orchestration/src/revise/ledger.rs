//! The writes the loops make, behind one trait, so that a test can fail one of them in the middle of a run.

use crate::Error;
use crate::ports::{IdSource, ModelProvider};
use crate::report::{Environment, environment_of};
use crate::store::{NetworkManifest, RunManifest, Store};
use hypertrial_contracts::{Digest, Network, Record, RecordId, Revision};

/// The store operations the loops use. [`Store`] implements it. A wrapper can fail one operation to simulate a crash.
///
/// The order a loop calls them in is the commit order: records and logs first, then the manifest, then the head. The
/// identifiers of results come from the same store, through [`IdSource`].
pub trait Ledger: IdSource {
    /// An unfinished step of this revision, if present. A ledger must not silently skip run enumeration.
    fn unfinished_revision(
        &self,
        base: &Revision,
        changed: &Revision,
    ) -> Result<Option<RecordId>, Error>;

    /// The network digest that heads `revision`, or `None` when the revision has no head.
    fn head(&self, revision: &Revision) -> Result<Option<Digest>, Error>;

    /// The network at the head of `revision`, checked in full.
    fn load_network(&self, revision: &Revision) -> Result<(Network, NetworkManifest), Error>;

    /// Stores a record and returns its digest.
    fn put_record(&self, record: &Record) -> Result<Digest, Error>;

    /// Stores log bytes and returns their digest.
    fn put_log(&self, bytes: &[u8]) -> Result<Digest, Error>;

    /// The log bytes that `digest` names, checked against it (O108 reads the logs of the changed checks).
    fn log(&self, digest: &Digest) -> Result<Vec<u8>, Error>;

    /// Stores the engine report of a network the loop committed, and returns its digest, which the head records.
    fn put_report(&self, bytes: &[u8]) -> Result<Digest, Error>;

    /// The manifest of the stored network `network`, checked in full.
    fn network_manifest(&self, network: &Digest) -> Result<NetworkManifest, Error>;

    /// Validates a network manifest against the records it names, then stores it. Returns its digest.
    fn write_network(&self, manifest: &NetworkManifest) -> Result<Digest, Error>;

    /// The digests of the stored networks whose `previous` names `network`, sorted. Empty when none does.
    fn successors(&self, network: &Digest) -> Result<Vec<Digest>, Error>;

    /// The environment that the head of `revision` records: the one in its stored report, for a check's or a revise's head,
    /// and the run manifest's, for a build's head. `None` when it records none: a report from before the field was added,
    /// or a build whose run has not completed. Fails with [`Error::NoReport`] when the revision has no head.
    fn environment(&self, revision: &Revision) -> Result<Option<Environment>, Error>;

    /// The engine report that the head of `revision` names, as stored, or `None` when the revision has no head or its head
    /// names no report. The bytes are checked against the digest the head names.
    fn head_report(&self, revision: &Revision) -> Result<Option<Vec<u8>>, Error>;

    /// The manifest of the completed run that made `network`, or `None` when no run that made it has its `complete` entry.
    fn completed_run(&self, network: &Digest) -> Result<Option<RunManifest>, Error>;

    /// The provider the run `run` began with, which a resume's hint names (O102). A run from before the provider was
    /// recorded is Anthropic.
    fn run_provider(&self, run: &RecordId) -> Result<ModelProvider, Error>;

    /// Moves the head of `revision` to `network` and records `report`, the digest of its engine report. This is the commit
    /// point.
    fn set_head_reported(
        &self,
        revision: &Revision,
        network: &Digest,
        report: &Digest,
    ) -> Result<(), Error>;
}

impl Ledger for Store {
    fn unfinished_revision(
        &self,
        base: &Revision,
        changed: &Revision,
    ) -> Result<Option<RecordId>, Error> {
        Store::unfinished_revision(self, base, changed)
    }

    fn head(&self, revision: &Revision) -> Result<Option<Digest>, Error> {
        Store::head(self, revision)
    }

    fn load_network(&self, revision: &Revision) -> Result<(Network, NetworkManifest), Error> {
        Store::load_network(self, revision)
    }

    fn put_record(&self, record: &Record) -> Result<Digest, Error> {
        Store::put_record(self, record)
    }

    fn put_log(&self, bytes: &[u8]) -> Result<Digest, Error> {
        Store::put_log(self, bytes)
    }

    fn put_report(&self, bytes: &[u8]) -> Result<Digest, Error> {
        Store::put_report(self, bytes)
    }

    fn log(&self, digest: &Digest) -> Result<Vec<u8>, Error> {
        Store::get_log(self, digest)
    }

    fn network_manifest(&self, network: &Digest) -> Result<NetworkManifest, Error> {
        Store::network_manifest(self, network)
    }

    fn write_network(&self, manifest: &NetworkManifest) -> Result<Digest, Error> {
        Store::write_network(self, manifest)
    }

    fn set_head_reported(
        &self,
        revision: &Revision,
        network: &Digest,
        report: &Digest,
    ) -> Result<(), Error> {
        Store::set_head_reported(self, revision, network, report)
    }

    fn successors(&self, network: &Digest) -> Result<Vec<Digest>, Error> {
        Store::successors(self, network)
    }

    fn head_report(&self, revision: &Revision) -> Result<Option<Vec<u8>>, Error> {
        let Some(network) = Store::head(self, revision)? else {
            return Ok(None);
        };
        match Store::head_report(self, revision)? {
            Some(report) => Store::read_report_for(self, &report, &network, revision).map(Some),
            None => Ok(None),
        }
    }

    fn completed_run(&self, network: &Digest) -> Result<Option<RunManifest>, Error> {
        Store::run_manifest_of(self, network)
    }

    fn run_provider(&self, run: &RecordId) -> Result<ModelProvider, Error> {
        crate::identity::recorded_provider(self, run)
    }

    fn environment(&self, revision: &Revision) -> Result<Option<Environment>, Error> {
        let network = Store::head(self, revision)?.ok_or_else(|| Error::NoReport {
            revision: revision.clone(),
            reason: "the revision has no head".to_owned(),
        })?;
        match Store::head_report(self, revision)? {
            Some(report) => {
                let bytes = Store::read_report_for(self, &report, &network, revision)?;
                environment_of(&bytes).map_err(|reason| Error::Corrupt {
                    path: self.report_path(&report),
                    reason: format!("the environment of its report: {reason}"),
                })
            }
            None if Store::network_manifest(self, &network)?.previous.is_some() => {
                Err(Error::Corrupt {
                    path: self.head_path(revision),
                    reason: "its head names no report, but a check or a revise made its network"
                        .to_owned(),
                })
            }
            None => Ok(
                Store::run_manifest_of(self, &network)?.map(|run| Environment {
                    harness_sha256: run.harness_sha256,
                    image_id: run.image_id,
                }),
            ),
        }
    }
}
