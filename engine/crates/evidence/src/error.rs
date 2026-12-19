//! The typed errors of the evidence view.

use hypertrial_contracts::{InvalidValue, RecordId, Revision};
use std::fmt;

/// Why the evidence view refused its input.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EvidenceError {
    /// No record in the network has this identifier.
    UnknownRecord(RecordId),
    /// The record is not a claim.
    NotAClaim(RecordId),
    /// The symbol changes do not cover the revisions of the networks they are given for.
    SymbolRevisions {
        /// The revision of the network the symbol changes start from, or the one they end at.
        network: Revision,
        /// The revision the symbol changes name.
        symbols: Revision,
    },
    /// A value the crate builds from its input was refused by the contracts crate.
    Invalid(InvalidValue),
    /// A record's canonical bytes could not be produced.
    Canonical(String),
}

impl fmt::Display for EvidenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownRecord(id) => write!(f, "no record {id} in the network"),
            Self::NotAClaim(id) => write!(f, "record {id} is not a claim"),
            Self::SymbolRevisions { network, symbols } => write!(
                f,
                "the symbol changes name revision {symbols}, but the network is at {network}"
            ),
            Self::Invalid(error) => write!(f, "a record could not be built: {error}"),
            Self::Canonical(message) => {
                write!(f, "canonical bytes could not be produced: {message}")
            }
        }
    }
}

impl std::error::Error for EvidenceError {}

impl From<InvalidValue> for EvidenceError {
    fn from(error: InvalidValue) -> Self {
        Self::Invalid(error)
    }
}
