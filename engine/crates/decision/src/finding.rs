//! Findings (the counted kinds), candidates (unjudged) and the V2-004 gate.
//!
//! A finding is what the bars count. A candidate is listed for a reader to judge and is not counted. Gaps and orphans are
//! listings and are not findings: orphans come from [`CarryoverReport::orphans`](crate::CarryoverReport::orphans), and gaps
//! from `hypertrial_evidence::Evidence::gaps`.

use crate::carry::CarryoverReport;
use crate::error::DecisionError;
use crate::index::Chains;
use crate::search::{SearchOutcome, SearchVerdict};
use hypertrial_contracts::{
    Basis, Cites, Network, Record, RecordId, RelPath, Revision, SourceRole, Symbol,
};
use std::collections::{BTreeMap, BTreeSet};

/// A counted finding.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Finding {
    /// A claim that carries over has a check that passed before and fails now. The checks are sorted.
    BehaviorChanged {
        /// The claim.
        claim: RecordId,
        /// The checks that changed.
        checks: Vec<RecordId>,
    },
    /// An implementation survives a claim, so the claim does not catch it, and a missing claim is proposed.
    ProposedMissingClaim {
        /// The claim the implementation survives.
        claim: RecordId,
        /// The implementation.
        implementation: String,
    },
}

/// An unjudged candidate. It is listed for a reader and is not counted.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Candidate {
    /// Two stated claims on the same subject cite documents or tests in different files, and may disagree. The condition text
    /// is not compared, so a candidate is a pair to read, not a contradiction.
    SourcesDisagree {
        /// The shared subject.
        subject: Symbol,
        /// The two claims, in identifier order.
        claims: (RecordId, RecordId),
        /// One document or test cited by each claim, in the same order, the two in different files.
        sources: (RecordId, RecordId),
    },
}

/// The findings of a carry-over. Each claim with a changed check is raised once, unless the V2-004 gate holds it back.
pub fn carry_findings(report: &CarryoverReport) -> Vec<Finding> {
    report
        .claims()
        .iter()
        .filter(|claim| !claim.behavior_changed.is_empty())
        .filter(|claim| raises(claim.basis, &claim.inferred_from, report.revision()))
        .map(|claim| Finding::BehaviorChanged {
            claim: claim.claim.clone(),
            checks: claim.behavior_changed.clone(),
        })
        .collect()
}

/// The findings of the survivors of `outcomes`, judged against `current`. Survivors of a claim whose basis gate holds it
/// back are not raised. Fails when a survivor names a record that is not a claim of `current`.
pub fn survivor_findings(
    current: &Network,
    outcomes: &[SearchOutcome],
) -> Result<Vec<Finding>, DecisionError> {
    let revision = current.revision().ok_or(DecisionError::NoRevision)?;
    let chains = Chains::new(current);
    let mut findings = Vec::new();
    for outcome in outcomes
        .iter()
        .filter(|outcome| outcome.verdict == SearchVerdict::Survives)
    {
        let Some(Record::Claim(claim)) = current.get(&outcome.claim) else {
            return Err(DecisionError::UnknownRecord(outcome.claim.clone()));
        };
        let inferred_from = chains
            .inferred_from(&outcome.claim)
            .unwrap_or(&claim.common.revision);
        if raises(claim.basis(), inferred_from, revision) {
            findings.push(Finding::ProposedMissingClaim {
                claim: outcome.claim.clone(),
                implementation: outcome.implementation.clone(),
            });
        }
    }
    findings.sort();
    findings.dedup();
    Ok(findings)
}

/// The Sources Disagree candidates of `current`: pairs of stated claims on one subject that cite documents or tests in
/// different files. Sorted.
pub fn source_candidates(current: &Network) -> Vec<Candidate> {
    let mut roles: BTreeMap<&RecordId, SourceRole> = BTreeMap::new();
    let mut paths: BTreeMap<&RecordId, &RelPath> = BTreeMap::new();
    let mut cites: BTreeMap<&RecordId, BTreeSet<&RecordId>> = BTreeMap::new();
    for record in current.records() {
        if let Record::Source(source) = record {
            roles.insert(record.id(), source.role);
            paths.insert(record.id(), &source.path);
        }
    }
    for record in current.records() {
        if let Record::Cites(Cites { from, to, .. }) = record {
            let source = to.id();
            if matches!(roles.get(source), Some(SourceRole::Doc | SourceRole::Test)) {
                cites.entry(from.id()).or_default().insert(source);
            }
        }
    }
    let mut groups: BTreeMap<&Symbol, Vec<(&RecordId, &BTreeSet<&RecordId>)>> = BTreeMap::new();
    for record in current.records() {
        if let Record::Claim(claim) = record
            && claim.basis() == Basis::Stated
            && let Some(sources) = cites.get(record.id())
        {
            groups
                .entry(claim.subject())
                .or_default()
                .push((record.id(), sources));
        }
    }
    let mut candidates = Vec::new();
    for (subject, claims) in groups {
        for (i, (first, first_sources)) in claims.iter().enumerate() {
            for (second, second_sources) in &claims[i + 1..] {
                // The first pair whose sources are two different files. Two passages of one file are not a disagreement
                // between sources, so a claim pair whose sources are one file has no candidate pair.
                let pair = first_sources
                    .iter()
                    .flat_map(|a| second_sources.iter().map(move |b| (*a, *b)))
                    .find(|(a, b)| paths.get(a) != paths.get(b));
                if let Some((a, b)) = pair {
                    candidates.push(Candidate::SourcesDisagree {
                        subject: subject.clone(),
                        claims: ((*first).clone(), (*second).clone()),
                        sources: (a.clone(), b.clone()),
                    });
                }
            }
        }
    }
    candidates.sort();
    candidates
}

/// The V2-004 gate: an inferred claim raises no finding against the revision it was inferred from. A stated claim may.
fn raises(basis: Basis, inferred_from: &Revision, judged: &Revision) -> bool {
    basis == Basis::Stated || inferred_from != judged
}
