//! The blocked checks of a changed claim (O108): the rule that decides whether a check that broke is blocked for a claim, the
//! cause of each blocked check, and the findings and the `unchecked` list that the blocked checks give.
//!
//! The facts are read from the two logs of a changed check by `orchestration`: a [`Trail`] says where each symbol was first
//! entered and what the first mismatched step was. This module reads no log, and it decides from the facts alone.

use crate::carry::{CarryoverReport, ClaimCarry};
use crate::error::DecisionError;
use crate::finding::{ChangedCheck, Finding, obligation_of, raises};
use crate::index::Chains;
use hypertrial_contracts::{Network, RecordId};
use std::collections::{BTreeMap, BTreeSet};

/// What the two logs of a changed check say about its first mismatched step (O108). `base_entered` and `entered` give, for
/// each symbol, the position at which it was first entered at the base and at the changed revision. `last` is the position of
/// the run's last step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trail {
    /// The first position at which each symbol was entered at the base, by the name the log gives.
    pub base_entered: BTreeMap<String, usize>,
    /// The first position at which each symbol was entered at the changed revision.
    pub entered: BTreeMap<String, usize>,
    /// The first mismatched step.
    pub mismatch: Mismatch,
    /// The position of the run's last step.
    pub last: usize,
}

/// The first mismatched step of a changed check, as its trace and its log give it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    /// The position of the mismatch in the order the steps ran, each round of a repeat counted.
    pub position: usize,
    /// The operation the step calls: the first symbol it resolves to at the base, or the operation as written.
    pub operation: String,
    /// What the step should do.
    pub expect: Expect,
    /// The number of observations of the step.
    pub observations: usize,
    /// What the call did.
    pub call: CallOutcome,
    /// What the first mismatched observation of the step was, or `Clean` when no observation mismatched.
    pub observed: Observed,
    /// The properties that the step's observations read, as `resolve_observation_in` names them (O79): each symbol is the
    /// class attribute as written and the definition it reaches. An observation that reads no property, a read that is not
    /// settled, and a cached property give none, so they do not make the check blocked.
    pub reads: Vec<String>,
    /// Whether the step is an assignment, not a call (O108). An assignment may run a setter or find the property gone, so the
    /// one-step exception does not hold for it.
    pub assignment: bool,
}

/// What a step expects of its call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    /// It returns a value. `no_more` is set when the step only had to end: its value is null and it is an assignment or a
    /// constructor, whose null is no value (O96, step 5).
    Returns {
        /// Whether the expectation only says that the step ends.
        no_more: bool,
    },
    /// It completes, whatever it returns.
    Completes,
    /// It raises the named exception.
    Raises(String),
}

/// What the call of the mismatched step did, as the log gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallOutcome {
    /// It returned.
    Returned,
    /// It raised. `matches` lists the exception names of the step's expectations that the raise is an instance of.
    Raised {
        /// The exception's name, as the log gives it.
        name: String,
        /// The expectation names the raise matches.
        matches: Vec<String>,
    },
    /// A saved value, field or argument the call needs is not there.
    Missing,
}

/// What the first mismatched observation of a step was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observed {
    /// No observation mismatched.
    Clean,
    /// An observation mismatched.
    Mismatched,
}

/// The kind of change at the first mismatch (O108).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Change {
    /// It should return, and it raised.
    Raised,
    /// It should raise, and it returned.
    Returned,
    /// It should raise, and it raised another exception.
    OtherException,
    /// The call's own status is missing: a saved value or argument it needs is not there.
    Missing,
    /// It returned as it should, or raised as it should, and an observation is mismatched.
    Reading,
    /// It returned as it should, and no observation is mismatched.
    Value,
}

impl Change {
    /// The word the output gives the change.
    pub fn name(self) -> &'static str {
        match self {
            Self::Raised => "raised",
            Self::Returned => "returned",
            Self::OtherException => "other_exception",
            Self::Missing => "missing",
            Self::Reading => "reading",
            Self::Value => "value",
        }
    }
}

/// The cause of a break: the operation of the first mismatched step, the kind of change, and the exception raised for
/// `raised` and `other_exception` only. Two checks with one cause are one group.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cause {
    /// The operation.
    pub operation: String,
    /// The kind of change.
    pub change: Change,
    /// The exception raised, for `raised` and `other_exception`.
    pub exception: Option<String>,
}

/// A claim's blocked checks of one cause.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Unchecked {
    /// The claim.
    pub claim: RecordId,
    /// The blocked checks of this cause, sorted, each with its obligation.
    pub checks: Vec<ChangedCheck>,
    /// The cause.
    pub cause: Cause,
}

/// What the blocked checks give: the counted findings, and the claims' blocked checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocked {
    /// The `behavior_changed` findings of the claims with a direct check, then the `step_changed` findings by cause.
    pub findings: Vec<Finding>,
    /// The blocked checks, by claim, then cause.
    pub unchecked: Vec<Unchecked>,
}

/// Whether `name` is `subject` or a member of it: `subject` itself, or a name under it.
fn names(name: &str, subject: &str) -> bool {
    name.strip_prefix(subject)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// The first position at which `subject` or a member of it was entered.
fn first_entry(entered: &BTreeMap<String, usize>, subject: &str) -> Option<usize> {
    entered
        .iter()
        .filter(|(name, _)| names(name, subject))
        .map(|(_, position)| *position)
        .min()
}

/// The rule that blocks a check for a claim (O108). A and B are separate: a check with a reading or an ordinary null can
/// still be blocked by A.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocker {
    /// The run broke before the subject had its turn (rule A).
    A,
    /// A step that only had to end did not (rule B).
    B,
}

/// The rule that blocks the check of `trail` for the claim with `subject`, or `None` when the check is direct (O108). A
/// check that both rules block is reported as A.
pub fn blocker(trail: &Trail, subject: &str) -> Option<Blocker> {
    if breaks_before_subject(trail, subject) {
        Some(Blocker::A)
    } else if ends_quietly(trail) {
        Some(Blocker::B)
    } else {
        None
    }
}

/// Whether the claim with `subject` is held back by the check of `trail` (O108): [`blocker`] gives a rule.
pub fn is_blocked(trail: &Trail, subject: &str) -> bool {
    blocker(trail, subject).is_some()
}

/// Rule A. The run broke before the subject had its turn: at the base the subject, or a member of it, was first entered later
/// than the first mismatch, and at the changed revision neither was entered at or before it. Within one step the call comes
/// before its observations, so a base that entered the subject at the mismatch itself also gives A when
/// [`breaks_within_step`] holds (O108).
fn breaks_before_subject(trail: &Trail, subject: &str) -> bool {
    let position = trail.mismatch.position;
    let Some(base) = first_entry(&trail.base_entered, subject) else {
        return false;
    };
    let reached_later = base > position || (base == position && breaks_within_step(trail, subject));
    reached_later && first_entry(&trail.entered, subject).is_none_or(|changed| changed > position)
}

/// Whether the first mismatched step broke before its call reached the subject, within the step (O108). The step is a call,
/// not an assignment, and it does not name the subject; the subject is a property that one of the step's observations reads;
/// no observation of the step mismatched, so the property is not what broke; and the call raised, as it should not, or raised
/// another exception. A missing call is not this: what it needs may be the property itself. A class, a constructor, or a
/// reading, value or return that is not expected is not this either.
fn breaks_within_step(trail: &Trail, subject: &str) -> bool {
    let mismatch = &trail.mismatch;
    let (change, _) = change_of(mismatch);
    mismatch.reads.iter().any(|read| read == subject)
        && !mismatch.assignment
        && !names(&mismatch.operation, subject)
        && matches!(mismatch.observed, Observed::Clean)
        && matches!(change, Change::Raised | Change::OtherException)
}

/// Rule B. A step that only had to end did not: the first mismatched step expects no more than that it returns, it has no
/// observations, its call raised, and its position is not the last of the run.
fn ends_quietly(trail: &Trail) -> bool {
    let mismatch = &trail.mismatch;
    let no_more = matches!(
        mismatch.expect,
        Expect::Completes | Expect::Returns { no_more: true }
    );
    no_more
        && mismatch.observations == 0
        && matches!(mismatch.call, CallOutcome::Raised { .. })
        && mismatch.position != trail.last
}

/// The change at the first mismatch, and the exception for `raised` and `other_exception` (O108). A raise is as it should when
/// the log's `matches` names the expected exception. A mismatched observation is a `reading` whether or not its field is there.
pub fn change_of(mismatch: &Mismatch) -> (Change, Option<String>) {
    match (&mismatch.expect, &mismatch.call) {
        (_, CallOutcome::Missing) => (Change::Missing, None),
        (Expect::Raises(expected), CallOutcome::Raised { matches, .. })
            if matches.contains(expected) =>
        {
            (Change::Reading, None)
        }
        (Expect::Raises(_), CallOutcome::Raised { name, .. }) => {
            (Change::OtherException, Some(name.clone()))
        }
        (Expect::Raises(_), CallOutcome::Returned) => (Change::Returned, None),
        (_, CallOutcome::Raised { name, .. }) => (Change::Raised, Some(name.clone())),
        (_, CallOutcome::Returned) if mismatch.observed == Observed::Mismatched => {
            (Change::Reading, None)
        }
        (_, CallOutcome::Returned) => (Change::Value, None),
    }
}

/// The cause of a trail's first mismatch.
pub fn cause_of(trail: &Trail) -> Cause {
    let (change, exception) = change_of(&trail.mismatch);
    Cause {
        operation: trail.mismatch.operation.clone(),
        change,
        exception,
    }
}

/// The findings and the blocked checks of a carry-over, given the trails of its changed checks (O108). A check with no trail
/// is direct. A claim the V2-004 gate holds back is listed nowhere. Fails as [`carry_findings`](crate::carry_findings) does.
///
/// Every blocked pair of a claim that passes the gate and a check is in the group of its cause, so each `unchecked` entry has a
/// `step_changed` finding with the same cause (O108). A check that is direct for another claim does not change this: that
/// claim's `behavior_changed` finding is separate.
pub fn blocked_findings(
    previous: &Network,
    report: &CarryoverReport,
    trails: &BTreeMap<RecordId, Trail>,
) -> Result<Blocked, DecisionError> {
    let chains = Chains::new(previous);
    let claims: Vec<(&ClaimCarry, Vec<RecordId>, Held)> = report
        .claims()
        .iter()
        .filter(|claim| !claim.behavior_changed.is_empty())
        .filter(|claim| raises(claim.basis, &claim.inferred_from, report.revision()))
        .map(|claim| {
            let (direct, held) = split_checks(claim, trails);
            (claim, direct, held)
        })
        .collect();
    let mut findings = Vec::new();
    let mut unchecked = Vec::new();
    // Each cause, with the position, the check and the claim of each blocked check that has it.
    let mut groups: BTreeMap<Cause, Vec<(usize, RecordId, RecordId)>> = BTreeMap::new();
    for (claim, direct, held) in &claims {
        if !direct.is_empty() {
            let checks = changed_checks(&chains, &claim.claim, direct)?;
            findings.push(Finding::BehaviorChanged {
                claim: claim.claim.clone(),
                checks,
            });
        }
        for (cause, members) in held {
            for (position, check) in members {
                groups.entry(cause.clone()).or_default().push((
                    *position,
                    check.clone(),
                    claim.claim.clone(),
                ));
            }
            let ids: Vec<RecordId> = members.iter().map(|(_, check)| check.clone()).collect();
            unchecked.push(Unchecked {
                claim: claim.claim.clone(),
                checks: changed_checks(&chains, &claim.claim, &ids)?,
                cause: cause.clone(),
            });
        }
    }
    for (cause, members) in groups {
        let check = members
            .iter()
            .min_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)))
            .map(|(_, check, _)| check.clone())
            .expect("a group has a member");
        let claims: BTreeSet<RecordId> = members.into_iter().map(|(_, _, claim)| claim).collect();
        findings.push(Finding::StepChanged {
            cause,
            check,
            claims: claims.into_iter().collect(),
        });
    }
    unchecked.sort();
    Ok(Blocked {
        findings,
        unchecked,
    })
}

/// The blocked checks of a claim by cause, each with its first-mismatch position and its identifier.
type Held = BTreeMap<Cause, Vec<(usize, RecordId)>>;

/// The direct checks of a claim, and its blocked checks grouped by cause, each with its first-mismatch position.
fn split_checks(claim: &ClaimCarry, trails: &BTreeMap<RecordId, Trail>) -> (Vec<RecordId>, Held) {
    let mut direct = Vec::new();
    let mut held: Held = BTreeMap::new();
    for check in &claim.behavior_changed {
        match trails.get(check) {
            Some(trail) if is_blocked(trail, claim.subject.as_str()) => held
                .entry(cause_of(trail))
                .or_default()
                .push((trail.mismatch.position, check.clone())),
            _ => direct.push(check.clone()),
        }
    }
    (direct, held)
}

/// Each check with the obligation of its claim that it stands for (O89).
fn changed_checks(
    chains: &Chains<'_>,
    claim: &RecordId,
    checks: &[RecordId],
) -> Result<Vec<ChangedCheck>, DecisionError> {
    checks
        .iter()
        .map(|check| {
            Ok(ChangedCheck {
                check: check.clone(),
                obligation: obligation_of(chains, claim, check)?,
            })
        })
        .collect()
}
