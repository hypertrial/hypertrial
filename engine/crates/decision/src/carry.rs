//! Carry-over and claim identity: every claim of the previous revision is carried over, Behavior Changed, or orphaned,
//! and no claim is in more than one class or in none. The rules are in the crate's README.

use crate::error::DecisionError;
use hypertrial_contracts::{
    ClaimRef, Common, Digest, Network, Provenance, Record, RecordId, Revision, RunOutcome,
    Succeeds, SuccessMatch, Symbol,
};
use hypertrial_evidence::{Changes, claim_evidence};
use std::collections::{BTreeMap, BTreeSet};

/// The facts about one check of the previous network, as the caller observed them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckFacts {
    /// The check's outcome at the previous revision.
    pub old_outcome: RunOutcome,
    /// The check's outcome at the new revision, or `None` when it no longer loads or runs against its claim's subject.
    pub new_outcome: Option<RunOutcome>,
}

/// The facts about the new revision that carry-over needs, as plain data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionFacts {
    /// The new revision. It must differ from the previous network's revision.
    pub revision: Revision,
    /// The subjects that still resolve at the new revision.
    pub resolving: BTreeSet<Symbol>,
    /// One entry for every check of the previous network, keyed by the check's identifier.
    pub checks: BTreeMap<RecordId, CheckFacts>,
}

/// Which class a previous claim is in.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CarryClass {
    /// The subject resolves, every check runs, and no check passed before and failed now.
    Carried,
    /// Carried over, and at least one check passed before and fails now. `checks` lists those checks, sorted.
    BehaviorChanged {
        /// The checks that passed before and fail now.
        checks: Vec<RecordId>,
    },
    /// Not carried over, and reported as an orphan.
    Orphaned {
        /// Whether the claim's subject still resolves.
        subject_resolves: bool,
        /// The checks that no longer load or run, sorted.
        unrun_checks: Vec<RecordId>,
    },
}

/// What carry-over decided about one previous claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimCarry {
    class: CarryClass,
    old_revision: Revision,
    old_digest: Digest,
    old_outcomes: BTreeMap<RecordId, RunOutcome>,
}

impl ClaimCarry {
    /// The class the claim is in.
    pub fn class(&self) -> &CarryClass {
        &self.class
    }

    /// The previous revision the claim was made at.
    pub fn old_revision(&self) -> &Revision {
        &self.old_revision
    }

    /// The digest of the previous claim record.
    pub fn old_digest(&self) -> Digest {
        self.old_digest
    }

    /// The outcome at the previous revision of each check the claim has, keyed by check identifier.
    pub fn old_outcomes(&self) -> &BTreeMap<RecordId, RunOutcome> {
        &self.old_outcomes
    }
}

/// The classification of every claim of the previous network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarryoverReport {
    revision: Revision,
    claims: BTreeMap<RecordId, ClaimCarry>,
}

/// The facts for a proposed match of an orphan to a claim of the new revision, as the model proposed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedMatch {
    /// The identifier for the `succeeds` edge, if the match counts.
    pub edge: RecordId,
    /// The claim of the new revision that the model says is the orphan's successor.
    pub new_claim: RecordId,
    /// Who or what proposed the match.
    pub provenance: Provenance,
    /// The outcome of each check of the orphan run against the new subject, or `None` when it does not load or run there.
    /// Must have one entry for every check of the orphan.
    pub runs_on_new_subject: BTreeMap<RecordId, Option<RunOutcome>>,
}

/// Why a proposed match does not count.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MatchFailure {
    /// The orphan has no check, so nothing shows that the new subject is the old one.
    NoChecks,
    /// A check does not load or run against the new subject.
    DidNotRun {
        /// The check.
        check: RecordId,
    },
    /// A check's outcome is `error` on one side, so it shows neither pass nor fail.
    Inconclusive {
        /// The check.
        check: RecordId,
    },
    /// A check's outcome on the new subject differs from its outcome on the old one.
    OutcomeDiffers {
        /// The check.
        check: RecordId,
        /// Its outcome at the previous revision.
        old: RunOutcome,
        /// Its outcome on the new subject.
        new: RunOutcome,
    },
}

/// Whether a proposed match counts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MatchJudgement {
    /// The match counts. The `succeeds` edge is `match` `proposed`, from the new claim to the orphan.
    Counts(Box<Succeeds>),
    /// The match does not count. The reasons are sorted by check.
    DoesNotCount(Vec<MatchFailure>),
}

/// Classifies every claim of `previous` against the new revision's facts.
///
/// The facts must cover exactly the checks of `previous`: a missing check is an error, not an assumed outcome. Fails
/// when the new revision equals the previous one.
pub fn carry_over(
    previous: &Network,
    facts: &RevisionFacts,
) -> Result<CarryoverReport, DecisionError> {
    if previous.revision() == Some(&facts.revision) {
        return Err(DecisionError::SameRevision(facts.revision.clone()));
    }
    let mut check_ids = BTreeSet::new();
    for record in previous.records() {
        if matches!(record, Record::Check(_)) {
            check_ids.insert(record.id().clone());
        }
    }
    for id in facts.checks.keys() {
        if !check_ids.contains(id) {
            return Err(DecisionError::UnknownCheckFacts(id.clone()));
        }
    }
    for id in &check_ids {
        if !facts.checks.contains_key(id) {
            return Err(DecisionError::MissingCheckFacts(id.clone()));
        }
    }

    let mut claims = BTreeMap::new();
    for record in previous.records() {
        let Record::Claim(claim) = record else {
            continue;
        };
        let id = record.id();
        let evidence = claim_evidence(previous, &Changes::default(), id)?;
        let checks: BTreeSet<RecordId> = evidence
            .obligations
            .iter()
            .flat_map(|obligation| obligation.checks.iter().map(|check| check.check.clone()))
            .collect();

        let subject_resolves = facts.resolving.contains(claim.subject());
        let mut old_outcomes = BTreeMap::new();
        let mut unrun = Vec::new();
        let mut changed = Vec::new();
        for check in checks {
            let Some(check_facts) = facts.checks.get(&check) else {
                return Err(DecisionError::MissingCheckFacts(check));
            };
            old_outcomes.insert(check.clone(), check_facts.old_outcome);
            match check_facts.new_outcome {
                None => unrun.push(check),
                Some(new)
                    if check_facts.old_outcome == RunOutcome::Passed
                        && new == RunOutcome::Failed =>
                {
                    changed.push(check);
                }
                Some(_) => {}
            }
        }

        let class = if !subject_resolves || !unrun.is_empty() {
            CarryClass::Orphaned {
                subject_resolves,
                unrun_checks: unrun,
            }
        } else if !changed.is_empty() {
            CarryClass::BehaviorChanged { checks: changed }
        } else {
            CarryClass::Carried
        };
        let old_digest = record
            .digest()
            .map_err(|error| DecisionError::Canonical(error.to_string()))?;
        claims.insert(
            id.clone(),
            ClaimCarry {
                class,
                old_revision: record.common().revision.clone(),
                old_digest,
                old_outcomes,
            },
        );
    }
    Ok(CarryoverReport {
        revision: facts.revision.clone(),
        claims,
    })
}

impl CarryoverReport {
    /// The new revision the classification is for.
    pub fn revision(&self) -> &Revision {
        &self.revision
    }

    /// Every previous claim and its classification, in identifier order.
    pub fn claims(&self) -> impl Iterator<Item = (&RecordId, &ClaimCarry)> {
        self.claims.iter()
    }

    /// The classification of one previous claim, if the previous network had it.
    pub fn get(&self, claim: &RecordId) -> Option<&ClaimCarry> {
        self.claims.get(claim)
    }

    /// The `succeeds` edges of the carried-over claims (`Carried` and `BehaviorChanged`), with `match` `same_subject`.
    ///
    /// `edge_ids` names each such edge, keyed by the claim's identifier, which is also the identifier of the claim in the
    /// new network. The edges' provenance is `engine`. Orphans get no edge.
    pub fn succeeds(
        &self,
        edge_ids: &BTreeMap<RecordId, RecordId>,
    ) -> Result<Vec<Succeeds>, DecisionError> {
        let mut edges = Vec::new();
        for (claim, carry) in &self.claims {
            if matches!(carry.class, CarryClass::Orphaned { .. }) {
                continue;
            }
            let Some(edge) = edge_ids.get(claim) else {
                return Err(DecisionError::MissingEdgeId(claim.clone()));
            };
            let common = Common {
                id: edge.clone(),
                revision: self.revision.clone(),
                provenance: Provenance::Engine,
            };
            edges.push(Succeeds::new(
                common,
                ClaimRef::new(claim.clone()),
                ClaimRef::new(claim.clone()),
                carry.old_revision.clone(),
                carry.old_digest,
                SuccessMatch::SameSubject,
            )?);
        }
        Ok(edges)
    }

    /// Whether a model's proposed match of an orphan to a new claim counts (see the crate's README).
    ///
    /// Fails when `orphan` is not in the report, is not an orphan, or when the proposal's runs do not cover exactly the
    /// orphan's checks.
    pub fn judge_proposed_match(
        &self,
        orphan: &RecordId,
        proposal: &ProposedMatch,
    ) -> Result<MatchJudgement, DecisionError> {
        let Some(carry) = self.claims.get(orphan) else {
            return Err(DecisionError::UnknownRecord(orphan.clone()));
        };
        if !matches!(carry.class, CarryClass::Orphaned { .. }) {
            return Err(DecisionError::NotOrphaned(orphan.clone()));
        }
        let old_checks: BTreeSet<&RecordId> = carry.old_outcomes.keys().collect();
        let new_checks: BTreeSet<&RecordId> = proposal.runs_on_new_subject.keys().collect();
        if old_checks != new_checks {
            return Err(DecisionError::RunsDoNotMatch(orphan.clone()));
        }
        if carry.old_outcomes.is_empty() {
            return Ok(MatchJudgement::DoesNotCount(vec![MatchFailure::NoChecks]));
        }

        let mut failures = Vec::new();
        for (check, &old) in &carry.old_outcomes {
            match proposal.runs_on_new_subject.get(check).copied().flatten() {
                None => failures.push(MatchFailure::DidNotRun {
                    check: check.clone(),
                }),
                Some(new) if old == RunOutcome::Error || new == RunOutcome::Error => {
                    failures.push(MatchFailure::Inconclusive {
                        check: check.clone(),
                    });
                }
                Some(new) if new != old => failures.push(MatchFailure::OutcomeDiffers {
                    check: check.clone(),
                    old,
                    new,
                }),
                Some(_) => {}
            }
        }
        if !failures.is_empty() {
            return Ok(MatchJudgement::DoesNotCount(failures));
        }
        let common = Common {
            id: proposal.edge.clone(),
            revision: self.revision.clone(),
            provenance: proposal.provenance.clone(),
        };
        let edge = Succeeds::new(
            common,
            ClaimRef::new(proposal.new_claim.clone()),
            ClaimRef::new(orphan.clone()),
            carry.old_revision.clone(),
            carry.old_digest,
            SuccessMatch::Proposed,
        )?;
        Ok(MatchJudgement::Counts(Box::new(edge)))
    }
}
