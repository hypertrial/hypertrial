//! The finding kinds the prototype counts, and the candidates for them. A finding is plain data; nothing here decides
//! whether a finding is correct. The rules are in the crate's README.

use crate::carry::{CarryClass, CarryoverReport};
use crate::search::{SearchJudgement, SearchVerdict};
use hypertrial_contracts::{Basis, EdgeKind, Network, Record, RecordId, SourceRole, Symbol};
use hypertrial_evidence::Gap;
use std::collections::BTreeMap;

/// The kinds of finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum FindingKind {
    /// A carried-over claim whose check passed before and fails now.
    BehaviorChanged,
    /// A claim that carry-over could not carry over.
    Orphan,
    /// A symbol no current trace reaches.
    Gap,
    /// A degenerate implementation that survives a claim, which may be missing from the spec.
    ProposedMissingClaim,
    /// Two stated claims, each citing a document or test, that disagree.
    SourcesDisagree,
}

/// One finding. Each variant names the records it is about.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Finding {
    /// The claim is carried over, and these checks passed before and fail now.
    BehaviorChanged {
        /// The claim.
        claim: RecordId,
        /// The checks that changed, sorted.
        checks: Vec<RecordId>,
    },
    /// The claim is an orphan. Every orphan is listed, never dropped.
    Orphan {
        /// The claim.
        claim: RecordId,
        /// Whether its subject still resolves.
        subject_resolves: bool,
        /// Its checks that no longer load or run, sorted.
        unrun_checks: Vec<RecordId>,
    },
    /// The symbol is in the inventory and no current trace reaches it.
    Gap {
        /// The symbol.
        symbol: Symbol,
    },
    /// The implementation survives the claim, which is proposed as a missing claim.
    ProposedMissingClaim {
        /// The claim the implementation survives.
        claim: RecordId,
        /// The implementation.
        implementation: String,
    },
    /// Two stated claims disagree. `sources` names the document or test each one cites, in the same order as `claims`.
    SourcesDisagree {
        /// The two claims, in identifier order.
        claims: (RecordId, RecordId),
        /// The sources cited, one for each claim.
        sources: (RecordId, RecordId),
    },
}

impl Finding {
    /// The kind of the finding.
    pub fn kind(&self) -> FindingKind {
        match self {
            Self::BehaviorChanged { .. } => FindingKind::BehaviorChanged,
            Self::Orphan { .. } => FindingKind::Orphan,
            Self::Gap { .. } => FindingKind::Gap,
            Self::ProposedMissingClaim { .. } => FindingKind::ProposedMissingClaim,
            Self::SourcesDisagree { .. } => FindingKind::SourcesDisagree,
        }
    }
}

/// The Behavior Changed and orphan findings of a carry-over, in identifier order.
///
/// Both kinds apply to every basis. An inferred claim that is carried over was inferred at an earlier revision, so a
/// failure now is against a later revision than the one it was inferred from (V2-004).
pub fn carry_findings(report: &CarryoverReport) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (claim, carry) in report.claims() {
        match carry.class() {
            CarryClass::BehaviorChanged { checks } => findings.push(Finding::BehaviorChanged {
                claim: claim.clone(),
                checks: checks.clone(),
            }),
            CarryClass::Orphaned {
                subject_resolves,
                unrun_checks,
            } => findings.push(Finding::Orphan {
                claim: claim.clone(),
                subject_resolves: *subject_resolves,
                unrun_checks: unrun_checks.clone(),
            }),
            CarryClass::Carried => {}
        }
    }
    findings
}

/// The gap findings: one for each symbol no current trace reaches. The structural gaps are not findings (see the README).
pub fn gap_findings(gaps: &[Gap]) -> Vec<Finding> {
    gaps.iter()
        .filter_map(|gap| match gap {
            Gap::UnreachedSymbol(symbol) => Some(Finding::Gap {
                symbol: symbol.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// The proposed-missing-claim findings: one for each implementation that survives a claim.
pub fn survivor_findings(judgements: &[SearchJudgement]) -> Vec<Finding> {
    judgements
        .iter()
        .filter(|judgement| judgement.verdict == SearchVerdict::Survives)
        .map(|judgement| Finding::ProposedMissingClaim {
            claim: judgement.claim.clone(),
            implementation: judgement.implementation.clone(),
        })
        .collect()
}

/// Candidate Sources Disagree findings in `network`: pairs of stated claims with the same subject and condition but
/// different guarantees, which cite different documents or tests.
///
/// This is only the pure part. Whether the two documents really disagree is a model's judgement, left to Phase 2. Both
/// claims must be stated, so an inferred claim never raises a finding of this kind (V2-004). The pairs are in identifier
/// order, and each pair names the first pair of differing sources in identifier order.
pub fn sources_disagree_candidates(network: &Network) -> Vec<Finding> {
    let mut stated = Vec::new();
    for record in network.records() {
        if let Record::Claim(claim) = record
            && claim.basis() == Basis::Stated
        {
            stated.push((record.id(), claim));
        }
    }
    let mut documents: BTreeMap<&RecordId, Vec<&RecordId>> = BTreeMap::new();
    for record in network.records() {
        let Some(ends) = record.endpoints() else {
            continue;
        };
        if ends.edge != EdgeKind::Cites {
            continue;
        }
        let is_document = matches!(
            network.get(ends.to),
            Some(Record::Source(source)) if matches!(source.role, SourceRole::Doc | SourceRole::Test)
        );
        if is_document {
            documents.entry(ends.from).or_default().push(ends.to);
        }
    }
    let mut findings = Vec::new();
    for (index, &(first_id, first)) in stated.iter().enumerate() {
        for &(second_id, second) in stated.iter().skip(index + 1) {
            if first.subject() != second.subject()
                || first.statement().condition != second.statement().condition
                || first.statement().guarantee == second.statement().guarantee
            {
                continue;
            }
            let empty = Vec::new();
            let first_docs = documents.get(first_id).unwrap_or(&empty);
            let second_docs = documents.get(second_id).unwrap_or(&empty);
            let pair = first_docs
                .iter()
                .flat_map(|&a| second_docs.iter().map(move |&b| (a, b)))
                .find(|(a, b)| a != b);
            if let Some((a, b)) = pair {
                findings.push(Finding::SourcesDisagree {
                    claims: (first_id.clone(), second_id.clone()),
                    sources: (a.clone(), b.clone()),
                });
            }
        }
    }
    findings
}
