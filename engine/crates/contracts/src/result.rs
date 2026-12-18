//! Check results: one run of a check at one revision, with the five dimensions the prototype records (V2-012).

use crate::common::{Artifact, Common, Correspondence, Freshness, Method, RunOutcome, typed_ref};
use crate::digest::Digest;
use crate::error::RecordError;
use crate::primitives::Symbol;
use serde::Serialize;

/// One run of a check at one revision. Its fields are public: no rule links them beyond their types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckResult {
    /// Identifier, revision and provenance.
    #[serde(flatten)]
    pub common: Common,
    /// Passed, failed or errored.
    pub outcome: RunOutcome,
    /// What the run was produced from.
    pub artifact: Artifact,
    /// Whether the check ran as a test or as a trace.
    pub method: Method,
    /// The code the run reached, and the code it did not.
    pub coverage: Coverage,
    /// Whether the check's subject maps to code at this revision.
    pub correspondence: Correspondence,
    /// Whether this result still describes the current network.
    pub freshness: Freshness,
    /// Digest of the run's log.
    pub log_digest: Digest,
}

/// The symbols a check reached, and the symbols it did not. Each list has no repeats, and no symbol is in both.
/// Code no check reaches is listed in `gaps`, so it is visible rather than silently uncovered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Coverage {
    reached: Vec<Symbol>,
    gaps: Vec<Symbol>,
}

impl Coverage {
    /// Builds coverage. Fails when a list repeats a symbol or a symbol appears in both lists.
    pub fn new(reached: Vec<Symbol>, gaps: Vec<Symbol>) -> Result<Self, RecordError> {
        let distinct = |symbols: &[Symbol]| {
            let mut sorted: Vec<&Symbol> = symbols.iter().collect();
            sorted.sort();
            sorted.windows(2).all(|pair| pair[0] != pair[1])
        };
        if !distinct(&reached) || !distinct(&gaps) {
            return Err(RecordError::Invalid {
                path: "coverage".to_owned(),
                reason: "a symbol is listed at most once in each of reached and gaps",
            });
        }
        if reached.iter().any(|symbol| gaps.contains(symbol)) {
            return Err(RecordError::Invalid {
                path: "coverage".to_owned(),
                reason: "a symbol is either reached or a gap, not both",
            });
        }
        Ok(Self { reached, gaps })
    }

    /// The symbols the run reached.
    pub fn reached(&self) -> &[Symbol] {
        &self.reached
    }

    /// The symbols the run did not reach.
    pub fn gaps(&self) -> &[Symbol] {
        &self.gaps
    }
}

typed_ref!(
    /// A reference to a check result record.
    ResultRef,
    CheckResult
);
