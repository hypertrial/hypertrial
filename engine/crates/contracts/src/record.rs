//! The record enum: every node and edge of the schema, with its canonical bytes and digest.

use crate::common::{Common, EdgeKind, NodeKind};
use crate::digest::Digest;
use crate::edges::{Cites, DependsOn, Derives, Discharges, Evidences, RestsOn, Succeeds};
use crate::nodes::{Assumption, Check, Claim, Obligation, Source};
use crate::primitives::RecordId;
use crate::result::CheckResult;
use serde::Serialize;

/// One record of the schema. Serialized, it is a JSON object whose `type` names the variant.
///
/// Two records are equal when their fields are equal. A record's identity on disk is the digest of its canonical
/// bytes, see [`Record::digest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Record {
    /// A claim.
    Claim(Claim),
    /// An assumption.
    Assumption(Assumption),
    /// A source location.
    Source(Source),
    /// An obligation.
    Obligation(Obligation),
    /// A check.
    Check(Check),
    /// A check result.
    Result(CheckResult),
    /// A `depends_on` edge.
    DependsOn(DependsOn),
    /// A `rests_on` edge.
    RestsOn(RestsOn),
    /// A `cites` edge.
    Cites(Cites),
    /// A `derives` edge.
    Derives(Derives),
    /// A `discharges` edge.
    Discharges(Discharges),
    /// An `evidences` edge.
    Evidences(Evidences),
    /// A `succeeds` edge.
    Succeeds(Succeeds),
}

/// The two ends of an edge record, with the edge's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoints<'a> {
    /// Which edge this is.
    pub edge: EdgeKind,
    /// The identifier the edge leaves from.
    pub from: &'a RecordId,
    /// The identifier the edge arrives at.
    pub to: &'a RecordId,
}

impl Record {
    /// The fields every record has.
    pub fn common(&self) -> &Common {
        match self {
            Self::Claim(r) => &r.common,
            Self::Assumption(r) => &r.common,
            Self::Source(r) => &r.common,
            Self::Obligation(r) => &r.common,
            Self::Check(r) => &r.common,
            Self::Result(r) => &r.common,
            Self::DependsOn(r) => &r.common,
            Self::RestsOn(r) => &r.common,
            Self::Cites(r) => &r.common,
            Self::Derives(r) => &r.common,
            Self::Discharges(r) => &r.common,
            Self::Evidences(r) => &r.common,
            Self::Succeeds(r) => &r.common,
        }
    }

    /// The record's identifier.
    pub fn id(&self) -> &RecordId {
        &self.common().id
    }

    /// The wire value of the record's `type`.
    pub fn wire_type(&self) -> &'static str {
        match self {
            Self::Claim(_) => NodeKind::Claim.wire(),
            Self::Assumption(_) => NodeKind::Assumption.wire(),
            Self::Source(_) => NodeKind::Source.wire(),
            Self::Obligation(_) => NodeKind::Obligation.wire(),
            Self::Check(_) => NodeKind::Check.wire(),
            Self::Result(_) => NodeKind::Result.wire(),
            Self::DependsOn(_) => EdgeKind::DependsOn.wire(),
            Self::RestsOn(_) => EdgeKind::RestsOn.wire(),
            Self::Cites(_) => EdgeKind::Cites.wire(),
            Self::Derives(_) => EdgeKind::Derives.wire(),
            Self::Discharges(_) => EdgeKind::Discharges.wire(),
            Self::Evidences(_) => EdgeKind::Evidences.wire(),
            Self::Succeeds(_) => EdgeKind::Succeeds.wire(),
        }
    }

    /// The node kind of a node record, or `None` for an edge.
    pub fn node_kind(&self) -> Option<NodeKind> {
        match self {
            Self::Claim(_) => Some(NodeKind::Claim),
            Self::Assumption(_) => Some(NodeKind::Assumption),
            Self::Source(_) => Some(NodeKind::Source),
            Self::Obligation(_) => Some(NodeKind::Obligation),
            Self::Check(_) => Some(NodeKind::Check),
            Self::Result(_) => Some(NodeKind::Result),
            _ => None,
        }
    }

    /// The endpoints and kind of an edge record, or `None` for a node.
    pub fn endpoints(&self) -> Option<Endpoints<'_>> {
        let (edge, from, to) = match self {
            Self::DependsOn(r) => (EdgeKind::DependsOn, r.from.id(), r.to.id()),
            Self::RestsOn(r) => (EdgeKind::RestsOn, r.from.id(), r.to.id()),
            Self::Cites(r) => (EdgeKind::Cites, r.from.id(), r.to.id()),
            Self::Derives(r) => (EdgeKind::Derives, r.from.id(), r.to.id()),
            Self::Discharges(r) => (EdgeKind::Discharges, r.from.id(), r.to.id()),
            Self::Evidences(r) => (EdgeKind::Evidences, r.from.id(), r.to.id()),
            Self::Succeeds(r) => (EdgeKind::Succeeds, r.from.id(), r.to.id()),
            _ => return None,
        };
        Some(Endpoints { edge, from, to })
    }

    /// The RFC 8785 canonical JSON bytes of the record.
    ///
    /// Returns `Err` only if the canonicalizer's serializer fails. Every record type serializes to strings, booleans,
    /// nulls, safe integers and objects with string keys, which the canonicalizer always accepts, so no valid record
    /// fails. The error type is kept rather than hidden, because the dependency's contract is wider than this use.
    pub fn canonical_bytes(&self) -> serde_json::Result<Vec<u8>> {
        serde_json_canonicalizer::to_vec(self)
    }

    /// The SHA-256 digest of [`Record::canonical_bytes`].
    pub fn digest(&self) -> serde_json::Result<Digest> {
        Ok(Digest::of_bytes(&self.canonical_bytes()?))
    }
}
