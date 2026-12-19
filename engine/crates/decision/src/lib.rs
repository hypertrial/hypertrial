//! Pure decision functions for the prototype: the status rule (Observed to Corroborated, V2-003), the no-self-judging
//! predicate (V2-004), carry-over and claim identity, the survivors of the search for useless implementations (V2-007),
//! and the finding kinds.
//!
//! This crate is pure: it reads networks and plain data, and returns plain data and new records. It does no I/O and reads
//! no clock, randomness, thread or model. Every function is deterministic and total, and returns a typed
//! [`DecisionError`] instead of panicking. Every list it returns is sorted by identifier, so its output does not depend
//! on the order of its inputs.
//!
//! See the crate's `README.md` for the rules, their requirement IDs and what the crate leaves to other crates.

#![warn(missing_docs)]

mod carry;
mod error;
mod finding;
mod provenance;
mod search;
mod status;

pub use carry::{
    CarryClass, CarryoverReport, CheckFacts, ClaimCarry, MatchFailure, MatchJudgement,
    ProposedMatch, RevisionFacts, carry_over,
};
pub use error::DecisionError;
pub use finding::{
    Finding, FindingKind, carry_findings, gap_findings, sources_disagree_candidates,
    survivor_findings,
};
pub use provenance::self_judging;
pub use search::{SearchJudgement, SearchRun, SearchVerdict, judge_search};
pub use status::{Attempt, Corroboration, Hold, ObligationBlock, Rejection, corroborate};
