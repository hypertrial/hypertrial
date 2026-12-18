//! Errors from validating one record, and from validating a network of records.

use crate::common::{EdgeKind, NodeKind};
use crate::primitives::RecordId;
use std::fmt;

/// Why one JSON value is not a valid record. Paths are dotted field names, such as `statement.subject`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RecordError {
    /// The text is not JSON, or it repeats an object key.
    InvalidJson {
        /// The parser's description.
        reason: String,
    },
    /// The value is not a JSON object.
    NotAnObject,
    /// The `type` names no record kind.
    UnknownType {
        /// The `type` found.
        found: String,
    },
    /// A required field is absent.
    MissingField {
        /// The field's path.
        path: String,
    },
    /// A field the record kind does not have, which is refused rather than ignored.
    UnknownField {
        /// The field's path.
        path: String,
    },
    /// A field has the wrong JSON type.
    WrongType {
        /// The field's path.
        path: String,
        /// The JSON type or shape required.
        expected: &'static str,
    },
    /// A string is not one of a closed vocabulary's wire values.
    WrongValue {
        /// The field's path.
        path: String,
        /// The text found.
        found: String,
        /// The wire values accepted.
        allowed: &'static [&'static str],
    },
    /// A value breaks its rule.
    Invalid {
        /// The field's path.
        path: String,
        /// What the rule requires.
        reason: &'static str,
    },
    /// A stored sentence is not the rendering of its statement.
    SentenceMismatch {
        /// The sentence regenerated from the statement.
        expected: String,
        /// The sentence stored in the record.
        found: String,
    },
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson { reason } => write!(f, "not valid JSON: {reason}"),
            Self::NotAnObject => f.write_str("a record is a JSON object"),
            Self::UnknownType { found } => write!(f, "unknown record type {found:?}"),
            Self::MissingField { path } => write!(f, "missing field {path}"),
            Self::UnknownField { path } => write!(f, "unknown field {path}"),
            Self::WrongType { path, expected } => write!(f, "{path} must be {expected}"),
            Self::WrongValue {
                path,
                found,
                allowed,
            } => write!(f, "{path} is {found:?}, expected one of {allowed:?}"),
            Self::Invalid { path, reason } => write!(f, "{path}: {reason}"),
            Self::SentenceMismatch { expected, found } => write!(
                f,
                "sentence {found:?} does not regenerate from its statement, which gives {expected:?}"
            ),
        }
    }
}

impl std::error::Error for RecordError {}

/// Why a set of records is not a valid network.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum NetworkError {
    /// Two records share an identifier.
    DuplicateId {
        /// The repeated identifier.
        id: RecordId,
    },
    /// An edge names an identifier no record has.
    DanglingEndpoint {
        /// The edge.
        edge: RecordId,
        /// The identifier that is missing.
        endpoint: RecordId,
    },
    /// An edge names a record of the wrong node kind.
    WrongEndpointKind {
        /// The edge.
        edge: RecordId,
        /// The endpoint with the wrong kind.
        endpoint: RecordId,
        /// The node kind the edge table requires.
        expected: NodeKind,
        /// The node kind the endpoint has, or `None` when the endpoint is an edge record.
        found: Option<NodeKind>,
    },
    /// An edge leaves a record and arrives at the same record, such as a claim that depends on itself.
    SelfEdge {
        /// The edge.
        edge: RecordId,
        /// The kind of the edge.
        kind: EdgeKind,
    },
    /// Claims depend on each other in a cycle. `claim` is a claim on the cycle or downstream of it.
    DependencyCycle {
        /// A claim whose dependencies never resolve.
        claim: RecordId,
    },
}

impl fmt::Display for NetworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateId { id } => write!(f, "duplicate record id {id}"),
            Self::DanglingEndpoint { edge, endpoint } => {
                write!(f, "edge {edge} names {endpoint}, which is not a record")
            }
            Self::WrongEndpointKind {
                edge,
                endpoint,
                expected,
                found,
            } => match found {
                Some(found) => write!(
                    f,
                    "edge {edge} needs a {} at {endpoint}, found a {}",
                    expected.wire(),
                    found.wire()
                ),
                None => write!(
                    f,
                    "edge {edge} needs a {} at {endpoint}, found an edge",
                    expected.wire()
                ),
            },
            Self::SelfEdge { edge, kind } => {
                write!(
                    f,
                    "edge {edge} ({}) leaves and arrives at one record",
                    kind.wire()
                )
            }
            Self::DependencyCycle { claim } => {
                write!(
                    f,
                    "claim {claim} depends on itself through depends_on edges"
                )
            }
        }
    }
}

impl std::error::Error for NetworkError {}
