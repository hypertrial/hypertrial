//! The writes the loops make, behind one trait, so that a test can fail one of them in the middle of a run.

use crate::Error;
use crate::ports::IdSource;
use crate::store::{NetworkManifest, Store};
use hypertrial_contracts::{Digest, Network, Record, Revision};

/// The store operations the loops use. [`Store`] implements it. A wrapper can fail one operation to simulate a crash.
///
/// The order a loop calls them in is the commit order: records and logs first, then the manifest, then the head. The
/// identifiers of results come from the same store, through [`IdSource`].
pub trait Ledger: IdSource {
    /// The network digest that heads `revision`, or `None` when the revision has no head.
    fn head(&self, revision: &Revision) -> Result<Option<Digest>, Error>;

    /// The network at the head of `revision`, checked in full.
    fn load_network(&self, revision: &Revision) -> Result<(Network, NetworkManifest), Error>;

    /// Stores a record and returns its digest.
    fn put_record(&self, record: &Record) -> Result<Digest, Error>;

    /// Stores log bytes and returns their digest.
    fn put_log(&self, bytes: &[u8]) -> Result<Digest, Error>;

    /// Stores the engine report of a network the loop committed, and returns its digest, which the head records.
    fn put_report(&self, bytes: &[u8]) -> Result<Digest, Error>;

    /// The manifest of the stored network `network`, checked in full.
    fn network_manifest(&self, network: &Digest) -> Result<NetworkManifest, Error>;

    /// Validates a network manifest against the records it names, then stores it. Returns its digest.
    fn write_network(&self, manifest: &NetworkManifest) -> Result<Digest, Error>;

    /// The digests of the stored networks whose `previous` names `network`, sorted. Empty when none does.
    fn successors(&self, network: &Digest) -> Result<Vec<Digest>, Error>;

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
}
