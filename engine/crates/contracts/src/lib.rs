//! Record types for the v2 engine: the node and edge schema, strict validation of JSON into records, cross-record
//! validation of a network, RFC 8785 canonical bytes and SHA-256 digests, and sentences generated from statements.
//!
//! This crate does no I/O. It takes JSON text or values and returns records or errors. It never reads a clock, a
//! random source, the filesystem or the network.
//!
//! The schema is unstable until the schema freeze at the end of Phase 2 of `docs/v2-plan.md`.
//!
//! See the crate's `README.md` for what the crate guarantees and what it leaves to other crates.

#![warn(missing_docs)]

mod common;
mod digest;
mod edges;
mod error;
mod network;
mod nodes;
mod parse;
mod primitives;
mod record;
mod result;
mod sentence;
mod trace;

pub use common::{
    Artifact, Basis, ClaimStatus, Common, Correspondence, CoverageDegree, EdgeKind, Method,
    NodeKind, Provenance, RunOutcome, SourceRole, SuccessMatch,
};
pub use digest::Digest;
pub use edges::{Cites, DependsOn, Derives, Discharges, Evidences, RestsOn, Succeeds};
pub use error::{NetworkError, RecordError};
pub use network::Network;
pub use nodes::{
    Assumption, AssumptionRef, AssumptionStatement, Check, CheckRef, Claim, ClaimRef, LineRange,
    Obligation, ObligationRef, Source, SourceRef, Statement,
};
pub use primitives::{Cost, InvalidValue, Purpose, RecordId, RelPath, Revision, Symbol, Text};
pub use record::{Endpoints, Record};
pub use result::{CheckResult, Coverage, ResultRef};
pub use sentence::Sentence;
pub use trace::{
    Assign, AssignStep, Call, CallStep, Expectation, Field, Integer, MAX_RUN_STEPS,
    MAX_VALUE_DEPTH, MAX_WRITTEN_STEPS, Observation, Observed, Repeat, RepeatItem, Round, SaveName,
    SavedRef, Scalar, Step, Trace, Value,
};
