//! Edge records. Each edge has the common fields plus `from` and `to`, and `succeeds` adds its carry-over fields. The endpoint types encode the edge table: an edge
//! cannot be built from a reference of the wrong node kind. Identifiers read from JSON are checked by
//! [`crate::Network::new`].

use crate::common::{Common, SuccessMatch};
use crate::digest::Digest;
use crate::nodes::{AssumptionRef, CheckRef, ClaimRef, ObligationRef, SourceRef};
use crate::primitives::{InvalidValue, Revision, invalid};
use crate::result::ResultRef;
use serde::Serialize;

macro_rules! edge {
    ($(#[$doc:meta])* $name:ident, $from:ty, $to:ty) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, ::serde::Serialize)]
        pub struct $name {
            /// Identifier, revision and provenance.
            #[serde(flatten)]
            pub common: Common,
            /// The record the edge leaves from.
            pub from: $from,
            /// The record the edge arrives at.
            pub to: $to,
        }
    };
}

edge!(
    /// A claim uses the other claim's guarantee.
    DependsOn,
    ClaimRef,
    ClaimRef
);
edge!(
    /// A claim rests on an assumption, which scopes it.
    RestsOn,
    ClaimRef,
    AssumptionRef
);
edge!(
    /// A claim cites a source.
    Cites,
    ClaimRef,
    SourceRef
);
edge!(
    /// A claim requires an obligation.
    Derives,
    ClaimRef,
    ObligationRef
);
edge!(
    /// A check tests an obligation.
    Discharges,
    CheckRef,
    ObligationRef
);
edge!(
    /// A result is one run of a check.
    Evidences,
    ResultRef,
    CheckRef
);
/// A claim is the same claim at a previous revision, or a model's proposed match of an orphan to this claim.
///
/// `from` is a claim in this network. `to` is the id of the claim at the previous revision, which is not in this
/// network, so `to` is not checked against it. `to_revision` is that previous revision and must differ from this
/// record's revision. `to_digest` is the digest of the old claim record, and `match_kind` says how the old claim was
/// matched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Succeeds {
    /// Identifier, revision and provenance.
    #[serde(flatten)]
    pub common: Common,
    /// The claim in this network.
    pub from: ClaimRef,
    /// The identifier of the claim at `to_revision`.
    pub to: ClaimRef,
    /// The revision the old claim was made at.
    pub to_revision: Revision,
    /// The digest of the old claim record.
    pub to_digest: Digest,
    /// How the old claim was matched.
    #[serde(rename = "match")]
    pub match_kind: SuccessMatch,
}

impl Succeeds {
    /// Builds a `succeeds` edge. Fails when `to_revision` equals the edge's own revision.
    pub fn new(
        common: Common,
        from: ClaimRef,
        to: ClaimRef,
        to_revision: Revision,
        to_digest: Digest,
        match_kind: SuccessMatch,
    ) -> Result<Self, InvalidValue> {
        if to_revision == common.revision {
            return Err(invalid(
                "to_revision must differ from the edge's own revision",
            ));
        }
        Ok(Self {
            common,
            from,
            to,
            to_revision,
            to_digest,
            match_kind,
        })
    }
}
