//! Edge records. Each edge has the common fields plus `from` and `to`. The endpoint types encode the edge table: an edge
//! cannot be built from a reference of the wrong node kind. Identifiers read from JSON are checked by
//! [`crate::Network::new`].

use crate::common::Common;
use crate::nodes::{AssumptionRef, CheckRef, ClaimRef, ObligationRef, SourceRef};
use crate::result::ResultRef;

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
edge!(
    /// A claim is the same claim at the previous revision.
    Succeeds,
    ClaimRef,
    ClaimRef
);
