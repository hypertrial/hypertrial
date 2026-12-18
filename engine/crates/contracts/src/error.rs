//! Errors from validating one record, and from validating a network of records.

use crate::common::{EdgeKind, Method, NodeKind};
use crate::primitives::RecordId;
use crate::primitives::Revision;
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

/// Why a set of records is not a valid network. The checks run in the order the variants are listed in
/// [`crate::Network::new`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum NetworkError {
    /// Two records share an identifier.
    DuplicateId {
        /// The repeated identifier.
        id: RecordId,
    },
    /// Records of different revisions are in one network. A network is the records at one revision.
    MixedRevisions {
        /// The record whose revision differs.
        record: RecordId,
        /// The revision of the network, taken from the record with the lowest identifier.
        expected: Revision,
        /// The revision the record has.
        found: Revision,
    },
    /// An edge names an identifier no record has. Only `succeeds` may name a record outside the network, and its
    /// `to` is never checked here.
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
    /// A `depends_on` edge leaves a claim and arrives at the same claim.
    SelfEdge {
        /// The edge.
        edge: RecordId,
        /// The kind of the edge.
        kind: EdgeKind,
    },
    /// A claim has more than one `succeeds` edge leaving it.
    DuplicateSuccessor {
        /// The claim with two or more successors.
        claim: RecordId,
    },
    /// A result's method differs from the method of the check it evidences.
    MethodMismatch {
        /// The result.
        result: RecordId,
        /// The check the result evidences.
        check: RecordId,
        /// The check's method.
        expected: Method,
        /// The result's method.
        found: Method,
    },
    /// A `derives` edge joins a claim to an obligation about a different subject.
    SubjectMismatch {
        /// The edge.
        edge: RecordId,
        /// The claim.
        claim: RecordId,
        /// The obligation, whose subject differs.
        obligation: RecordId,
    },
    /// The `depends_on` edges form a cycle. `claim` is a claim on that cycle.
    DependencyCycle {
        /// A claim on the cycle.
        claim: RecordId,
    },
}

impl fmt::Display for NetworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateId { id } => write!(f, "duplicate record id {id}"),
            Self::MixedRevisions {
                record,
                expected,
                found,
            } => write!(
                f,
                "record {record} is at revision {found}, but the network is at {expected}"
            ),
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
                write!(f, "edge {edge} ({}) joins a record to itself", kind.wire())
            }
            Self::DuplicateSuccessor { claim } => {
                write!(f, "claim {claim} has more than one succeeds edge")
            }
            Self::MethodMismatch {
                result,
                check,
                expected,
                found,
            } => write!(
                f,
                "result {result} has method {} but its check {check} has method {}",
                found.as_str(),
                expected.as_str()
            ),
            Self::SubjectMismatch {
                edge,
                claim,
                obligation,
            } => write!(
                f,
                "edge {edge} derives {obligation} from claim {claim}, but their subjects differ"
            ),
            Self::DependencyCycle { claim } => {
                write!(f, "claim {claim} lies on a cycle of depends_on edges")
            }
        }
    }
}

impl std::error::Error for NetworkError {}
