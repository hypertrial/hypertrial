//! Results with the five evidence dimensions, freshness derived from the revision and what changed, and the gap listing
//! (V2-012).
//!
//! This crate is pure: it reads a [`Network`](hypertrial_contracts::Network) and plain data, and returns plain data. It
//! does no I/O and reads no clock, randomness, thread or model. Every function is deterministic and total, and returns
//! a typed error instead of panicking.
//!
//! See the crate's `README.md` for the rules and for what the crate leaves to other crates.

#![warn(missing_docs)]

mod freshness;
mod gap;
mod index;
mod view;

pub use freshness::{Changes, Freshness, StaleReason};
pub use gap::Gap;
pub use view::{
    CheckEvidence, ClaimEvidence, Evidence, EvidenceError, ObligationEvidence, ResultView,
    claim_evidence, evidence,
};
