//! Pure decision functions for the prototype: the status rule (V2-003), claim identity and carry-over, the judgement of
//! proposed matches for orphans, the survivors of the search for useless implementations (V2-007), and the counted
//! findings, unjudged candidates and listings.
//!
//! This crate is pure: it reads networks and plain data, and returns plain data. It does no I/O and reads no clock,
//! randomness, thread or model. Every function is deterministic and total, and returns a typed [`DecisionError`] instead
//! of panicking. Every list it returns is sorted, so its output does not depend on the order of its inputs.
//!
//! See the crate's `README.md` for the rules and for what the crate leaves to other crates.

#![warn(missing_docs)]

mod blocked;
mod carry;
mod error;
mod finding;
mod index;
mod preservation;
pub mod review;
mod search;
mod status;
mod succeeds;

pub use blocked::{
    Blocked, Blocker, CallOutcome, Cause, Change, Expect, Mismatch, Observed, Trail, Unchecked,
    blocked_findings, blocker, cause_of, change_of, is_blocked,
};
pub use carry::{
    Ambiguity, CarryClass, CarryoverReport, CheckRun, CheckVerdict, ClaimCarry, MatchFailure,
    MatchJudgement, MatchOutcome, OrphanReason, ProposedMatch, RevisionFacts, Verdict, carry_over,
    judge_proposals,
};
pub use error::DecisionError;
pub use finding::{
    Candidate, ChangedCheck, Finding, carry_findings, source_candidates, source_candidates_where,
    survivor_findings,
};
pub use preservation::{
    ClaimPair, PreservationHold, PreservationReport, SupportKind, compare_preservation,
};
pub use search::{ImplementationRuns, SearchOutcome, SearchVerdict, judge_search};
pub use status::{
    Attempt, Corroboration, Hold, ObligationBlock, Rejection, corroborate_all, corroborate_built,
};
pub use succeeds::{
    SuccessCheck, SuccessDiscrepancy, SuccessField, check_succeeds, succeeds_edges,
};
