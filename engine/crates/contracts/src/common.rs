//! Fields every record carries, the closed vocabularies, and typed references between nodes.

use crate::primitives::{Cost, RecordId, Revision, Text};
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};

/// Declares a closed vocabulary whose wire values are fixed strings. A wire value keeps its meaning forever: variants
/// are never renamed or reordered, and a new meaning gets a new wire value.
macro_rules! wire_enum {
    ($(#[$doc:meta])* $name:ident { $($variant:ident = $wire:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, ::serde::Serialize)]
        #[non_exhaustive]
        pub enum $name {
            $(
                #[serde(rename = $wire)]
                #[doc = concat!("The wire value `", $wire, "`.")]
                $variant,
            )+
        }

        impl $name {
            /// Every wire value this vocabulary accepts, in declaration order.
            pub const WIRE_VALUES: &'static [&'static str] = &[$($wire),+];

            /// The wire value of this variant.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)+
                }
            }

            /// The variant named by `value`, or `None` for any other text.
            pub fn from_wire(value: &str) -> Option<Self> {
                match value {
                    $($wire => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

wire_enum! {
    /// How a claim is grounded: `stated` in docs or tests, or `inferred` from the code.
    Basis { Stated = "stated", Inferred = "inferred" }
}

wire_enum! {
    /// A claim's status. `proposed` is a claim the search for useless implementations put forward; it has no result
    /// yet. `observed` and `corroborated` are the prototype's statuses. `approved` is not in the prototype, and a
    /// later status is added as a new wire value, so the values here keep their meaning.
    ClaimStatus { Proposed = "proposed", Observed = "observed", Corroborated = "corroborated" }
}

wire_enum! {
    /// Where a source sits: the code, a document, or a test.
    SourceRole { Code = "code", Doc = "doc", Test = "test" }
}

wire_enum! {
    /// How a check is run, or how a result was produced. A check's `method` must equal the `method` of each result
    /// that evidences it. The prototype produces `trace` only.
    Method {
        Test = "test",
        Trace = "trace",
        ModelCheck = "model_check",
        Proof = "proof",
        Ruling = "ruling",
    }
}

wire_enum! {
    /// The outcome of one run of a check, or of its failing control.
    RunOutcome { Passed = "passed", Failed = "failed", Error = "error" }
}

wire_enum! {
    /// What a result was produced from. The prototype produces `source` only.
    Artifact { Model = "model", Source = "source", Mir = "mir", Executable = "executable" }
}

wire_enum! {
    /// How much of the code a result covers: none, sampled cases, a bound, or a universal claim.
    CoverageDegree { None = "none", Sampled = "sampled", Bounded = "bounded", Universal = "universal" }
}

wire_enum! {
    /// How well a check's subject corresponds to the code it tests: unknown, assumed, tested or proved.
    Correspondence { Unknown = "unknown", Assumed = "assumed", Tested = "tested", Proved = "proved" }
}

wire_enum! {
    /// How a `succeeds` edge's target was matched: the same subject, or a model's proposed match of an orphan.
    SuccessMatch { SameSubject = "same_subject", Proposed = "proposed" }
}

/// Who or what produced a record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Provenance {
    /// The engine produced the record and no model wrote it. Serialized as the string `"engine"`.
    Engine,
    /// An untrusted local agent drafted this record without a model call by the engine.
    AgentDraft,
    /// A model wrote the record. Serialized as an object with `model`, `prompt_version`, `call` and `cost_usd`.
    ///
    /// `call` names the model call that wrote the record, and `cost` is that call's cost, not this record's share of
    /// it. A call that writes ten records gives all ten the same `call` and the same `cost`. Totals must count each
    /// call once; the crate does not sum costs.
    Model {
        /// The model that wrote the record.
        model: Text,
        /// The version of the prompt the model ran under.
        prompt_version: Text,
        /// The identifier of the model call that wrote the record.
        call: RecordId,
        /// What the model call cost.
        cost: Cost,
    },
}

impl Serialize for Provenance {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Engine => serializer.serialize_str("engine"),
            Self::AgentDraft => serializer.serialize_str("agent_draft"),
            Self::Model {
                model,
                prompt_version,
                call,
                cost,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("model", model)?;
                map.serialize_entry("prompt_version", prompt_version)?;
                map.serialize_entry("call", call)?;
                map.serialize_entry("cost_usd", cost)?;
                map.end()
            }
        }
    }
}

/// The fields every record has: its identifier, the revision it was made at, and its provenance. No constructor
/// leaves one out, so a record cannot exist without provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Common {
    /// The record's identifier. Unique across a network.
    pub id: RecordId,
    /// The target commit the record was made at.
    pub revision: Revision,
    /// Who or what produced the record.
    pub provenance: Provenance,
}

/// The seven node kinds of the schema, as a closed set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NodeKind {
    /// A claim.
    Claim,
    /// An assumption a claim rests on.
    Assumption,
    /// A source location: code, a document or a test.
    Source,
    /// An obligation a claim requires.
    Obligation,
    /// A check that tests an obligation.
    Check,
    /// One run of a check at one revision.
    Result,
}

impl NodeKind {
    /// The wire value of the node kind, which is also the record's `type`.
    pub const fn wire(self) -> &'static str {
        match self {
            Self::Claim => "claim",
            Self::Assumption => "assumption",
            Self::Source => "source",
            Self::Obligation => "obligation",
            Self::Check => "check",
            Self::Result => "result",
        }
    }
}

/// The seven edge kinds of the schema. Each has fixed source and target node kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EdgeKind {
    /// A claim uses another claim's guarantee.
    DependsOn,
    /// A claim's scope: it rests on an assumption.
    RestsOn,
    /// A claim's origin: it cites a source.
    Cites,
    /// An obligation is part of what a claim requires.
    Derives,
    /// A check tests an obligation.
    Discharges,
    /// One run of a check at one revision.
    Evidences,
    /// The same claim at the previous revision.
    Succeeds,
}

impl EdgeKind {
    /// The wire value of the edge kind, which is also the record's `type`.
    pub const fn wire(self) -> &'static str {
        match self {
            Self::DependsOn => "depends_on",
            Self::RestsOn => "rests_on",
            Self::Cites => "cites",
            Self::Derives => "derives",
            Self::Discharges => "discharges",
            Self::Evidences => "evidences",
            Self::Succeeds => "succeeds",
        }
    }

    /// The node kind an edge of this kind leaves from.
    pub const fn source_kind(self) -> NodeKind {
        match self {
            Self::DependsOn | Self::RestsOn | Self::Cites | Self::Derives | Self::Succeeds => {
                NodeKind::Claim
            }
            Self::Discharges => NodeKind::Check,
            Self::Evidences => NodeKind::Result,
        }
    }

    /// The node kind an edge of this kind arrives at.
    pub const fn target_kind(self) -> NodeKind {
        match self {
            Self::DependsOn | Self::Succeeds => NodeKind::Claim,
            Self::RestsOn => NodeKind::Assumption,
            Self::Cites => NodeKind::Source,
            Self::Derives | Self::Discharges => NodeKind::Obligation,
            Self::Evidences => NodeKind::Check,
        }
    }
}

/// Declares a typed reference: the identifier of a record that must be of one node kind. The constructor takes any
/// identifier, so the network validation checks the kind; building from a record (`From<&Node>`) cannot mismatch.
macro_rules! typed_ref {
    ($(#[$doc:meta])* $name:ident, $node:ty) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, ::serde::Serialize)]
        #[serde(transparent)]
        pub struct $name($crate::primitives::RecordId);

        impl $name {
            /// A reference to the record with identifier `id`. Whether that record has this node kind is checked by
            /// [`crate::Network::new`].
            pub fn new(id: $crate::primitives::RecordId) -> Self {
                Self(id)
            }

            /// The identifier referred to.
            pub fn id(&self) -> &$crate::primitives::RecordId {
                &self.0
            }
        }

        impl From<&$node> for $name {
            fn from(node: &$node) -> Self {
                Self(node.common.id.clone())
            }
        }
    };
}

pub(crate) use typed_ref;
