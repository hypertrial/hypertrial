//! Claim identity (carry-over), the verdicts it is built from, and the judgement of proposed matches for orphans.
//!
//! Every verdict comes from result records inside this crate. The caller supplies new runs as `CheckResult` records and
//! the symbols that resolve; it does not supply outcomes.

use crate::error::DecisionError;
use crate::index::Chains;
use hypertrial_contracts::{
    Basis, CheckResult, Network, Record, RecordId, RelPath, Revision, RunOutcome, Symbol,
};
use hypertrial_evidence::{EvidenceError, SymbolChanges};
use std::collections::{BTreeMap, BTreeSet};

/// What the previous revision said about one check: the verdict of its counting results (V2-010).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Verdict {
    /// Every counting result passed, and there is at least one.
    Passed,
    /// Every counting result failed, and there is at least one.
    Failed,
    /// No result counts, or the counting results disagree.
    Inconclusive,
}

/// What a new run says about one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum CheckRun {
    /// No run was supplied for the check.
    NotRun,
    /// The run ended in an error, so the check has not run (V2-010 and the brief's identity rule).
    Errored,
    /// The run finished but does not count: the control did not fail, or the witness did not reach the case.
    Inconclusive,
    /// A counting run that passed.
    Passed,
    /// A run that failed. The search and judged proposals count it only when it counts as evidence. Carry-over and the
    /// status hold read a failed run as `Failed` whether or not it counts (O93).
    Failed,
}

/// The old and new verdict of one check of a claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckVerdict {
    /// The check.
    pub check: RecordId,
    /// What the previous revision's results said.
    pub before: Verdict,
    /// What the new run says, as carry-over reads it: a failed run is `Failed` whether or not it counts.
    pub now: CheckRun,
}

/// Why a claim's subject cannot be settled at a revision, although it is not a definition the index can name: the index
/// cannot tell which definition it is, so it is not missing either.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Ambiguity {
    /// A module on the subject's path has a star import or a module-level `__getattr__`, which may bind the name. `path` is
    /// the file of that module.
    DynamicModule {
        /// The file of the module that may bind the name.
        path: RelPath,
    },
    /// The subject is re-exported through more imports than the engine follows, or through a cycle, so it may resolve further.
    TooManyHops,
}

/// Why a claim did not carry over.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum OrphanReason {
    /// The claim's subject does not resolve at the new revision, and the index does not report it as ambiguous: a real miss,
    /// such as a removed or renamed symbol.
    SubjectUnresolved,
    /// The claim's subject does not resolve at the new revision because the index cannot settle it, and `Ambiguity` says why.
    SubjectAmbiguous(Ambiguity),
    /// A check has no run.
    NotRun(RecordId),
    /// A check's run ended in an error, which is reported here with the orphan.
    Errored(RecordId),
}

/// How a previous claim fared at the new revision.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CarryClass {
    /// The claim carries over and no check that passed before fails now.
    Carried,
    /// The claim carries over and a check that passed before fails now.
    BehaviorChanged,
    /// The claim does not carry over. The reasons are sorted. Any check that changed is still listed on the claim.
    Orphaned(Vec<OrphanReason>),
    /// The claim is not in the new network and no orphan reason holds. It is listed, not dropped.
    Removed,
}

/// One claim of the previous network, with its verdicts and class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimCarry {
    /// The claim's identifier.
    pub claim: RecordId,
    /// The claim's subject in the previous network.
    pub subject: Symbol,
    /// The claim's basis.
    pub basis: Basis,
    /// The revision the claim was inferred at.
    pub inferred_from: Revision,
    /// Each check of the claim, sorted by identifier.
    pub checks: Vec<CheckVerdict>,
    /// How the claim fared.
    pub class: CarryClass,
    /// The checks that passed before and fail now, sorted, whether or not the failing run counts (O93). Non-empty only for
    /// `BehaviorChanged` and for orphans whose changed check still fails; empty for `Removed`.
    pub behavior_changed: Vec<RecordId>,
}

/// The carry-over of one previous network to a new revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarryoverReport {
    revision: Revision,
    previous: Option<Revision>,
    claims: Vec<ClaimCarry>,
}

impl CarryoverReport {
    /// The new revision the claims were judged at.
    pub fn revision(&self) -> &Revision {
        &self.revision
    }

    /// The revision of the previous network, or `None` when it had no revision (no records).
    pub fn previous_revision(&self) -> Option<&Revision> {
        self.previous.as_ref()
    }

    /// Every claim of the previous network, sorted by identifier.
    pub fn claims(&self) -> &[ClaimCarry] {
        &self.claims
    }

    /// The claim with this identifier, if the previous network had it.
    pub fn claim(&self, id: &RecordId) -> Option<&ClaimCarry> {
        self.claims.iter().find(|claim| &claim.claim == id)
    }

    /// The number of claims that carry over, including those `BehaviorChanged`. This counts the report's own verdicts. The
    /// identity bar counts [`SuccessCheck::verified`](crate::SuccessCheck::verified) instead, which also needs each carried
    /// claim's `succeeds` edge to be in the new network and correct.
    pub fn carried_count(&self) -> usize {
        self.claims
            .iter()
            .filter(|claim| {
                matches!(
                    claim.class,
                    CarryClass::Carried | CarryClass::BehaviorChanged
                )
            })
            .count()
    }

    /// The orphans, sorted by identifier. A listing, not a finding.
    pub fn orphans(&self) -> Vec<&ClaimCarry> {
        self.claims
            .iter()
            .filter(|claim| matches!(claim.class, CarryClass::Orphaned(_)))
            .collect()
    }
}

/// What the caller supplies about the new revision, besides the networks and the symbol changes. It names the revision pair
/// it is about: `carry_over` and `corroborate_all` refuse it when the previous network or the new network is at another
/// revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionFacts {
    from: Revision,
    to: Revision,
    resolving: BTreeSet<Symbol>,
    ambiguous: BTreeMap<Symbol, Ambiguity>,
    runs: BTreeMap<RecordId, CheckResult>,
}

impl RevisionFacts {
    /// The facts about the change from revision `from` to revision `to`: the symbols that resolve at `to`, and one run per
    /// check, keyed by the check's identifier. A check with no run has not run. Each run is a `CheckResult` at `to`.
    pub fn new(
        from: Revision,
        to: Revision,
        resolving: BTreeSet<Symbol>,
        runs: BTreeMap<RecordId, CheckResult>,
    ) -> Self {
        Self {
            from,
            to,
            resolving,
            ambiguous: BTreeMap::new(),
            runs,
        }
    }

    /// The subjects the index cannot settle at the new revision, with the reason. A subject that resolves, or is missing, is
    /// not here. Set with [`RevisionFacts::with_ambiguous`].
    pub fn with_ambiguous(mut self, ambiguous: BTreeMap<Symbol, Ambiguity>) -> Self {
        self.ambiguous = ambiguous;
        self
    }

    /// The revision the previous network is at.
    pub fn from(&self) -> &Revision {
        &self.from
    }

    /// The revision the new network is at.
    pub fn to(&self) -> &Revision {
        &self.to
    }

    /// The symbols that resolve at the new revision.
    pub fn resolving(&self) -> &BTreeSet<Symbol> {
        &self.resolving
    }

    /// The subjects the index cannot settle at the new revision, with the reason.
    pub fn ambiguous(&self) -> &BTreeMap<Symbol, Ambiguity> {
        &self.ambiguous
    }

    /// The run of each check, keyed by the check's identifier.
    pub fn runs(&self) -> &BTreeMap<RecordId, CheckResult> {
        &self.runs
    }
}

/// Carries the claims of `previous` over to `current`.
///
/// A claim carries over when its subject resolves, its checks all ran, and it has a claim record with the same identifier
/// in `current`. A claim that carries over and has a check that passed before and fails now is `BehaviorChanged`. A claim
/// whose subject does not resolve, or a check of which has no run or an errored run, is an orphan. A claim absent from
/// `current` without an orphan reason is `Removed`. A failed run raises a change whether or not it counts (O93): the
/// body failed. A run that passed and does not count is `Inconclusive`: it raises no change, and no run that does not
/// count orphans the claim.
///
/// `symbols` must go from the revision of `previous` to the revision of `current`, and is refused otherwise. Its change
/// values are not read by this rule: the rule depends on resolution and on runs, and a changed subject is judged by its runs.
///
/// Fails when a run disagrees with a result that `current` records for its check at the new revision (`RunDisagrees`).
pub fn carry_over(
    previous: &Network,
    current: &Network,
    symbols: &SymbolChanges,
    facts: &RevisionFacts,
) -> Result<CarryoverReport, DecisionError> {
    let revision = current.revision().ok_or(DecisionError::NoRevision)?.clone();
    if previous.revision() == Some(&revision) {
        return Err(DecisionError::SameRevision(revision));
    }
    check_symbols(previous, current, symbols)?;
    let identity = judge_identity(previous, current, facts)?;
    let before = Chains::new(previous);
    let now = Chains::new(current);

    let mut claims = Vec::new();
    for (&claim_id, &claim) in &before.claims {
        let checks: Vec<CheckVerdict> = before
            .checks_of_claim(claim_id)
            .into_iter()
            .map(|check| CheckVerdict {
                check: check.clone(),
                before: verdict(&before, check),
                now: changed_run_of(facts.runs(), check),
            })
            .collect();
        let reasons = identity.get(claim_id).cloned().unwrap_or_default();
        let behavior_changed: Vec<RecordId> = checks
            .iter()
            .filter(|check| check.before == Verdict::Passed && check.now == CheckRun::Failed)
            .map(|check| check.check.clone())
            .collect();
        let present = now.claims.contains_key(claim_id);
        let (class, behavior_changed) = if !reasons.is_empty() {
            (CarryClass::Orphaned(reasons), behavior_changed)
        } else if !present {
            (CarryClass::Removed, Vec::new())
        } else if !behavior_changed.is_empty() {
            (CarryClass::BehaviorChanged, behavior_changed)
        } else {
            (CarryClass::Carried, Vec::new())
        };
        claims.push(ClaimCarry {
            claim: claim_id.clone(),
            subject: claim.subject().clone(),
            basis: claim.basis(),
            inferred_from: before
                .inferred_from(claim_id)
                .cloned()
                .unwrap_or_else(|| claim.common.revision.clone()),
            checks,
            class,
            behavior_changed,
        });
    }
    Ok(CarryoverReport {
        revision,
        previous: previous.revision().cloned(),
        claims,
    })
}

/// A model's proposal that an orphan matches a new claim (the identity rule of the brief). The orphan's checks are re-run
/// on the new subject, and the runs are supplied here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedMatch {
    /// The `succeeds` edge the match would be recorded as, with `match` `proposed`.
    pub edge: RecordId,
    /// The claim of the new revision that is proposed as the successor.
    pub new_claim: RecordId,
    /// The orphan of the carry-over the new claim is proposed to match.
    pub orphan: RecordId,
    /// One run per check of the orphan, at the new revision, on the new subject.
    pub runs: BTreeMap<RecordId, CheckResult>,
}

/// Why a proposed match does not count. Every reason is listed, sorted.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum MatchFailure {
    /// The new claim is already a carried-over claim of the previous network.
    TakenByCarryOver,
    /// Another proposal names the same new claim or the same orphan. The other party is named.
    Collision(RecordId),
    /// Another proposal has the same edge identifier, so the two cannot both be recorded.
    DuplicateEdge,
    /// The orphan has no checks, so there is nothing to compare.
    NoChecks,
    /// A check was not judged: its old verdict was not pass or fail, or its new run did not count.
    Inconclusive(RecordId),
    /// A check's new counting verdict differs from its old one.
    NotIdentical(RecordId),
}

/// Whether a proposed match counts as a carry-over.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MatchJudgement {
    /// The old checks pass or fail identically on the new subject.
    Counts,
    /// The match does not count, for the listed reasons.
    DoesNotCount(Vec<MatchFailure>),
}

/// One proposed match and its judgement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchOutcome {
    /// The proposed edge.
    pub edge: RecordId,
    /// The new claim.
    pub new_claim: RecordId,
    /// The orphan.
    pub orphan: RecordId,
    /// The judgement.
    pub judgement: MatchJudgement,
}

/// Judges a set of proposed matches together. Collisions are judged over the whole set, so the result does not depend on
/// the order of `proposals`. A new claim or an orphan named by two proposals refuses both, with a `Collision` reason.
///
/// Fails when a proposal names an unknown or non-claim record, names a record that is not an orphan, or supplies a run
/// for a check the orphan does not have or at another revision.
pub fn judge_proposals(
    current: &Network,
    report: &CarryoverReport,
    proposals: &[ProposedMatch],
) -> Result<Vec<MatchOutcome>, DecisionError> {
    for proposal in proposals {
        match current.get(&proposal.new_claim) {
            Some(Record::Claim(_)) => {}
            Some(_) => return Err(DecisionError::NotAClaim(proposal.new_claim.clone())),
            None => return Err(DecisionError::UnknownRecord(proposal.new_claim.clone())),
        }
        let orphan = report
            .claim(&proposal.orphan)
            .filter(|claim| matches!(claim.class, CarryClass::Orphaned(_)))
            .ok_or_else(|| DecisionError::NotOrphaned(proposal.orphan.clone()))?;
        for (check, run) in &proposal.runs {
            if !orphan.checks.iter().any(|verdict| &verdict.check == check) {
                return Err(DecisionError::UnknownCheck(check.clone()));
            }
            if run.common.revision != *report.revision() {
                return Err(DecisionError::RunRevision {
                    check: check.clone(),
                    found: run.common.revision.clone(),
                });
            }
        }
    }

    let mut outcomes = Vec::new();
    for (index, proposal) in proposals.iter().enumerate() {
        let mut failures = Vec::new();
        for (other_index, other) in proposals.iter().enumerate() {
            if other_index == index {
                continue;
            }
            if other.edge == proposal.edge {
                failures.push(MatchFailure::DuplicateEdge);
            } else if other.new_claim == proposal.new_claim {
                failures.push(MatchFailure::Collision(other.orphan.clone()));
            } else if other.orphan == proposal.orphan {
                failures.push(MatchFailure::Collision(other.new_claim.clone()));
            }
        }
        let taken = report.claim(&proposal.new_claim).is_some_and(|claim| {
            matches!(
                claim.class,
                CarryClass::Carried | CarryClass::BehaviorChanged
            )
        });
        if taken {
            failures.push(MatchFailure::TakenByCarryOver);
        }
        if let Some(orphan) = report.claim(&proposal.orphan) {
            if orphan.checks.is_empty() {
                failures.push(MatchFailure::NoChecks);
            }
            for check in &orphan.checks {
                if let Some(failure) = mismatch(
                    &check.check,
                    check.before,
                    run_of(&proposal.runs, &check.check),
                ) {
                    failures.push(failure);
                }
            }
        }
        failures.sort();
        failures.dedup();
        let judgement = if failures.is_empty() {
            MatchJudgement::Counts
        } else {
            MatchJudgement::DoesNotCount(failures)
        };
        outcomes.push(MatchOutcome {
            edge: proposal.edge.clone(),
            new_claim: proposal.new_claim.clone(),
            orphan: proposal.orphan.clone(),
            judgement,
        });
    }
    outcomes.sort_by(|a, b| {
        (&a.new_claim, &a.orphan, &a.edge).cmp(&(&b.new_claim, &b.orphan, &b.edge))
    });
    Ok(outcomes)
}

/// Why a check does not give the same counting verdict as before, or `None` when it does.
fn mismatch(check: &RecordId, before: Verdict, now: CheckRun) -> Option<MatchFailure> {
    match (before, now) {
        (Verdict::Passed, CheckRun::Passed) | (Verdict::Failed, CheckRun::Failed) => None,
        (Verdict::Inconclusive, _)
        | (_, CheckRun::NotRun | CheckRun::Errored | CheckRun::Inconclusive) => {
            Some(MatchFailure::Inconclusive(check.clone()))
        }
        _ => Some(MatchFailure::NotIdentical(check.clone())),
    }
}

/// The verdict of the previous revision's counting results for a check.
pub(crate) fn verdict(chains: &Chains<'_>, check: &RecordId) -> Verdict {
    let outcomes: Vec<RunOutcome> = chains
        .results(check)
        .iter()
        .filter(|result| result.counts_as_evidence())
        .map(|result| result.outcome)
        .collect();
    match outcomes.as_slice() {
        [] => Verdict::Inconclusive,
        all if all.iter().all(|outcome| *outcome == RunOutcome::Passed) => Verdict::Passed,
        all if all.iter().all(|outcome| *outcome == RunOutcome::Failed) => Verdict::Failed,
        _ => Verdict::Inconclusive,
    }
}

/// The orphan reasons of every claim of `previous` at the new revision, under `facts`. A claim that carries over has an
/// empty list. Carry-over and the status rule both call this with the same `previous`, `current` and `facts`, so they
/// cannot disagree about who is an orphan. The symbol changes are not an input: identity reads resolution and runs only.
///
/// Fails when `previous` or `current` is not at the revision the facts name, or when a run is at another revision than the
/// facts' `to`, or is for a record that is not a check of `previous`.
pub(crate) fn judge_identity(
    previous: &Network,
    current: &Network,
    facts: &RevisionFacts,
) -> Result<BTreeMap<RecordId, Vec<OrphanReason>>, DecisionError> {
    check_revisions(previous, current, facts)?;
    let chains = Chains::new(previous);
    check_runs(&chains, facts)?;
    check_run_results(&Chains::new(current), facts, facts.to())?;
    let mut identity = BTreeMap::new();
    for (&claim_id, &claim) in &chains.claims {
        let reasons = orphan_reasons(
            facts.resolving().contains(claim.subject()),
            facts.ambiguous().get(claim.subject()),
            chains
                .checks_of_claim(claim_id)
                .into_iter()
                .map(|check| (check, run_of(facts.runs(), check))),
        );
        identity.insert(claim_id.clone(), reasons);
    }
    Ok(identity)
}

/// Fails when a run in `facts` disagrees with a result `network` holds for the same check at `revision`: the two must give the
/// same outcome, control outcome and witness. Results at other revisions are not compared, and a run with no such result is
/// not compared.
pub(crate) fn check_run_results(
    chains: &Chains<'_>,
    facts: &RevisionFacts,
    revision: &Revision,
) -> Result<(), DecisionError> {
    fn observed(result: &CheckResult) -> (RunOutcome, RunOutcome, bool) {
        (
            result.outcome,
            result.control_outcome,
            result.witness_reached,
        )
    }
    for (check, run) in facts.runs() {
        for result in chains.results(check) {
            if &result.common.revision == revision && observed(result) != observed(run) {
                return Err(DecisionError::RunDisagrees {
                    check: check.clone(),
                    result: result.common.id.clone(),
                });
            }
        }
    }
    Ok(())
}

/// Fails unless `previous` is at the facts' `from` and `current` is at their `to`.
fn check_revisions(
    previous: &Network,
    current: &Network,
    facts: &RevisionFacts,
) -> Result<(), DecisionError> {
    if previous.revision() == Some(facts.from()) && current.revision() == Some(facts.to()) {
        return Ok(());
    }
    Err(DecisionError::RevisionPair {
        facts: (facts.from().clone(), facts.to().clone()),
        networks: (previous.revision().cloned(), current.revision().cloned()),
    })
}

/// Why a claim does not carry over, sorted: its subject does not resolve (ambiguous, when the index cannot settle it, and
/// missing otherwise), or one of its checks has no run or an errored run.
fn orphan_reasons<'a>(
    resolves: bool,
    ambiguity: Option<&Ambiguity>,
    checks: impl IntoIterator<Item = (&'a RecordId, CheckRun)>,
) -> Vec<OrphanReason> {
    let mut reasons = Vec::new();
    if !resolves {
        reasons.push(match ambiguity {
            Some(cause) => OrphanReason::SubjectAmbiguous(cause.clone()),
            None => OrphanReason::SubjectUnresolved,
        });
    }
    for (check, now) in checks {
        match now {
            CheckRun::NotRun => reasons.push(OrphanReason::NotRun(check.clone())),
            CheckRun::Errored => reasons.push(OrphanReason::Errored(check.clone())),
            _ => {}
        }
    }
    reasons.sort();
    reasons
}

/// What the supplied run says about a check.
pub(crate) fn run_of(runs: &BTreeMap<RecordId, CheckResult>, check: &RecordId) -> CheckRun {
    match runs.get(check) {
        None => CheckRun::NotRun,
        Some(run) if run.outcome == RunOutcome::Error => CheckRun::Errored,
        Some(run) if !run.counts_as_evidence() => CheckRun::Inconclusive,
        Some(run) if run.outcome == RunOutcome::Passed => CheckRun::Passed,
        Some(_) => CheckRun::Failed,
    }
}

/// What the supplied run says for the Behavior Changed judgement and for the status hold (O93). A run that failed is
/// `Failed` whether or not it counts, since its body failed; every other run reads as [`run_of`].
pub(crate) fn changed_run_of(runs: &BTreeMap<RecordId, CheckResult>, check: &RecordId) -> CheckRun {
    match runs.get(check) {
        Some(run) if run.outcome == RunOutcome::Failed => CheckRun::Failed,
        _ => run_of(runs, check),
    }
}

pub(crate) fn check_symbols(
    previous: &Network,
    current: &Network,
    symbols: &SymbolChanges,
) -> Result<(), DecisionError> {
    if let Some(revision) = previous.revision()
        && revision != symbols.from()
    {
        return Err(EvidenceError::SymbolRevisions {
            network: revision.clone(),
            symbols: symbols.from().clone(),
        }
        .into());
    }
    if let Some(revision) = current.revision()
        && revision != symbols.to()
    {
        return Err(EvidenceError::SymbolRevisions {
            network: revision.clone(),
            symbols: symbols.to().clone(),
        }
        .into());
    }
    Ok(())
}

/// Fails when a run is for a record that is not a check of `chains`, or was made at another revision than the facts' `to`.
fn check_runs(chains: &Chains<'_>, facts: &RevisionFacts) -> Result<(), DecisionError> {
    for (check, run) in facts.runs() {
        if !chains.checks.contains(check) {
            return Err(DecisionError::UnknownCheck(check.clone()));
        }
        if &run.common.revision != facts.to() {
            return Err(DecisionError::RunRevision {
                check: check.clone(),
                found: run.common.revision.clone(),
            });
        }
    }
    Ok(())
}
