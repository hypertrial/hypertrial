//! Check results: one run of a check at one revision, with the facts the prototype records (V2-012).

use crate::common::{
    Artifact, Common, Correspondence, CoverageDegree, Method, RunOutcome, typed_ref,
};
use crate::digest::Digest;
use crate::primitives::{InvalidValue, Symbol, invalid};
use serde::Serialize;
use std::collections::BTreeSet;

/// One run of a check at one revision.
///
/// The record stores what the run observed. It does not refuse a result whose failing control passed, and it does not
/// decide anything: [`CheckResult::counts_as_evidence`] is a pure reading of the stored facts, and the decision rules
/// that use it belong to the `decision` crate. Freshness is not stored; it is derived from the revision and the
/// staleness rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckResult {
    /// Identifier, revision and provenance.
    #[serde(flatten)]
    pub common: Common,
    /// Passed, failed or errored.
    pub outcome: RunOutcome,
    /// The outcome of the failing control: the check's own trace run against a case it must fail.
    pub control_outcome: RunOutcome,
    /// Whether the witness trace reached the case the check tests.
    pub witness_reached: bool,
    /// What the run was produced from.
    pub artifact: Artifact,
    /// How the run was made. Equal to the `method` of the check it evidences.
    pub method: Method,
    /// How much of the code the run covers, and which symbols it reached and did not reach.
    pub coverage: Coverage,
    /// How well the check's subject corresponds to the code it tests.
    pub correspondence: Correspondence,
    /// Digest of the run's log.
    pub log_digest: Digest,
}

impl CheckResult {
    /// Whether the stored facts make this result evidence (V2-010): the failing control failed, so the check can
    /// fail, and the witness reached the case, so the check's case can occur.
    ///
    /// This is a reading of the record, not a decision. It does not look at `outcome`, which says whether the check
    /// itself passed, and it does not check that the control was run on the right implementation.
    pub fn counts_as_evidence(&self) -> bool {
        self.control_outcome == RunOutcome::Failed && self.witness_reached
    }
}

/// The coverage of a run: its degree, and the symbols it reached and did not reach.
///
/// `reached` and `gaps` are sets. Each is stored sorted and without repeats, and a symbol is in at most one of them.
/// Input that is unsorted or repeats a symbol is refused, not reordered, so a parsed record has one canonical form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Coverage {
    degree: CoverageDegree,
    reached: Vec<Symbol>,
    gaps: Vec<Symbol>,
}

impl Coverage {
    /// Builds coverage. Fails when either list is not strictly increasing (which also refuses repeats), or when a
    /// symbol is in both lists.
    pub fn new(
        degree: CoverageDegree,
        reached: Vec<Symbol>,
        gaps: Vec<Symbol>,
    ) -> Result<Self, InvalidValue> {
        if !is_strictly_increasing(&reached) || !is_strictly_increasing(&gaps) {
            return Err(invalid(
                "reached and gaps are sorted and hold no symbol twice",
            ));
        }
        let reached_set: BTreeSet<&Symbol> = reached.iter().collect();
        if gaps.iter().any(|symbol| reached_set.contains(symbol)) {
            return Err(invalid("a symbol is either reached or a gap, not both"));
        }
        Ok(Self {
            degree,
            reached,
            gaps,
        })
    }

    /// The degree of coverage.
    pub fn degree(&self) -> CoverageDegree {
        self.degree
    }

    /// The symbols the run reached, sorted.
    pub fn reached(&self) -> &[Symbol] {
        &self.reached
    }

    /// The symbols the run did not reach, sorted.
    pub fn gaps(&self) -> &[Symbol] {
        &self.gaps
    }
}

fn is_strictly_increasing(symbols: &[Symbol]) -> bool {
    symbols.windows(2).all(|pair| pair[0] < pair[1])
}

typed_ref!(
    /// A reference to a check result record.
    ResultRef,
    CheckResult
);
