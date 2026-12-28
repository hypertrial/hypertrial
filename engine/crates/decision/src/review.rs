//! Pure review decisions. No delivery, external action or live enforcement.
//! The orchestrator supplies verified run facts, distinct review identities,
//! personal decisions and chronological feedback from the owner ledger.
use hypertrial_contracts::{
    Artifact, CheckResult, Correspondence, CoverageDegree, Digest, Method, RecordId, RunOutcome,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub mod feedback;

/// A failure must be mapped before confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Triage {
    /// The checker or control is defective.
    Harness,
    /// The trace does not exercise the rule.
    Mapping,
    /// The model, claim or obligation needs amendment.
    Model,
    /// The implementation violates the applicable rule.
    Code,
    /// No cause has yet been established.
    Unresolved,
}
/// Category of an engine observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    /// Documentation and execution differ.
    SourcesDisagree,
    /// A prior observation no longer holds.
    BehaviorChanged,
    /// A changed operation has blocked a downstream check.
    StepChanged,
    /// A currently applicable approved rule failed.
    BreaksApprovedClaim,
}
/// An owner's response to one confirmed, displayed finding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The owner chose a fix.
    Fix,
    /// The owner marked the finding unhelpful.
    NotUseful,
}

/// A separate assessment of the consequences of a hypothetical block.
/// The evidence digest must bind the finding, scope and outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShadowAudit {
    /// The exact previously presented occurrence.
    pub finding: Digest,
    /// Independently retained evidence for this particular judgment.
    pub evidence: Digest,
    /// Whether this block would have been incorrect.
    pub false_block: bool,
}

/// Aggregates persisted by replaying an ordered, owner-specific event stream.
#[derive(Default, Debug)]
pub struct History {
    presented: BTreeMap<Digest, (Category, u64)>,
    answered: BTreeSet<Digest>,
    audited: BTreeSet<Digest>,
    audit_evidence: BTreeSet<Digest>,
    categories: BTreeMap<Category, Track>,
    weeks: BTreeMap<u64, usize>,
    seconds: u64,
}

#[derive(Default, Debug)]
struct Track {
    generation: u64,
    answers: VecDeque<Answer>,
    unaudited: usize,
    false_blocks: usize,
    off: bool,
    total: usize,
    fixed: usize,
    answered: usize,
}

/// Separate denominator for usage, ranking and category eligibility.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metrics {
    /// Confirmed and displayed.
    pub shown: usize,
    /// Explicitly answered.
    pub answered: usize,
    /// Responses requesting a fix.
    pub fixes: usize,
    /// Includes silence, even when the category is suspended.
    pub ignored: usize,
    /// Paused by the noise threshold.
    pub disabled: bool,
    /// Current category presentations without an independently audited outcome.
    pub unaudited: usize,
    /// Incorrect shadow blocks since the most recent category reactivation.
    pub false_blocks: usize,
    /// Enough clean responses and audited outcomes to consider shadow blocking.
    pub earned: bool,
}

impl History {
    /// Replay an actually shown, confirmed item once. Duplicates never consume
    /// attention twice. Weeks are owner-defined chronological buckets.
    pub fn shown(&mut self, id: Digest, kind: Category, week: u64) -> bool {
        if self.presented.contains_key(&id) {
            return false;
        }
        let generation = self.categories.entry(kind).or_default().generation;
        self.presented.insert(id, (kind, generation));
        let track = self.categories.entry(kind).or_default();
        track.total += 1;
        track.unaudited += 1;
        *self.weeks.entry(week).or_default() += 1;
        true
    }
    /// Record at most one answer for a previously displayed item. The last 20
    /// answered items are ordered by response, not by the original display time.
    pub fn answer(&mut self, id: Digest, answer: Answer, seconds: u32) -> bool {
        let Some(&(kind, generation)) = self.presented.get(&id) else {
            return false;
        };
        if !self.answered.insert(id) {
            return false;
        }
        let t = self.categories.entry(kind).or_default();
        t.answered += 1;
        t.fixed += usize::from(answer == Answer::Fix);
        self.seconds = self.seconds.saturating_add(u64::from(seconds));
        if generation != t.generation {
            return true;
        }
        if t.answers.len() == 20 {
            t.answers.pop_front();
        }
        t.answers.push_back(answer);
        if t.answers
            .iter()
            .filter(|&&a| a == Answer::NotUseful)
            .count()
            * 10
            > t.answers.len()
        {
            t.off = true;
        }
        true
    }
    /// Apply one authenticated outcome. The caller must independently verify
    /// the binding and the judgment. Neither a Fix nor silence supplies it.
    pub fn audit_shadow(
        &mut self,
        audit: ShadowAudit,
        verify: impl FnOnce(Category, &ShadowAudit) -> bool,
    ) -> bool {
        let Some(&(category, generation)) = self.presented.get(&audit.finding) else {
            return false;
        };
        if self.audited.contains(&audit.finding)
            || self.audit_evidence.contains(&audit.evidence)
            || !verify(category, &audit)
        {
            return false;
        }
        self.audited.insert(audit.finding);
        self.audit_evidence.insert(audit.evidence);
        let track = self.categories.entry(category).or_default();
        if generation == track.generation {
            track.unaudited -= 1;
            track.false_blocks += usize::from(audit.false_block);
        }
        true
    }

    /// Replay an explicit re-enable after a category revision. A fresh record
    /// of usefulness must be earned. Lifetime action counts remain available.
    pub fn reenable(&mut self, kind: Category) {
        if let Some(t) = self.categories.get_mut(&kind)
            && t.off
        {
            t.off = false;
            t.answers.clear();
            t.unaudited = 0;
            t.false_blocks = 0;
            t.generation = t.generation.saturating_add(1);
        }
    }
    /// Owner time spent responding to unique findings.
    pub fn review_seconds(&self) -> u64 {
        self.seconds
    }
    /// Usage and current category gates.
    pub fn metrics(&self, kind: Category) -> Metrics {
        let Some(t) = self.categories.get(&kind) else {
            return Metrics::default();
        };
        Metrics {
            shown: t.total,
            answered: t.answered,
            fixes: t.fixed,
            ignored: t.total - t.answered,
            disabled: t.off,
            unaudited: t.unaudited,
            false_blocks: t.false_blocks,
            earned: !t.off
                && t.unaudited == 0
                && t.false_blocks == 0
                && t.answers.len() == 20
                && t.answers.iter().all(|a| *a == Answer::Fix),
        }
    }
}

/// Personal authority is independent of whether the last execution passed.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Authority {
    /// No applicable approval, including withdrawn and stale approvals.
    None,
    /// A directly quoted rule approved by delegation.
    Delegated,
    /// A personally approved rule with its current support verified.
    Personal,
}

/// A receipt for one independent assessment of the exact reproducer.
pub struct Assessment {
    /// Identity of the reviewer or run, established by the review harness.
    pub reviewer: Digest,
    /// Digest of the minimized evidence packet reviewed.
    pub packet: Digest,
    /// Whether the review was blind.
    pub blind: bool,
    /// Whether the reviewer agreed that the rule was violated.
    pub confirmed: bool,
}
/// Execution and review facts for a particular candidate.
pub struct Candidate<'a> {
    /// Unique occurrence, bound to target, revision, claim and evidence.
    pub id: Digest,
    /// Finding category, distinct from a specification gap.
    pub category: Category,
    /// The failure classification.
    pub cause: Triage,
    /// Effective decision for this claim.
    pub authority: Authority,
    /// Identity of the rule and check body that failed.
    pub check: Digest,
    /// Previous rule and check body, with its result.
    pub previous: Option<(Digest, &'a CheckResult)>,
    /// The original failed execution.
    pub failure: &'a CheckResult,
    /// A rerun from a clean runner of the minimized reproducer at the same revision.
    pub fresh: &'a CheckResult,
    /// Did minimization preserve the exact violation?
    pub same_violation: bool,
    /// The independently assembled reproducer packet.
    pub minimized: Digest,
    /// Independent reviews in order.
    pub reviews: [Assessment; 2],
    /// Recommendation to the maintainer.
    pub suggested_fix: &'a str,
}
fn qualifying(run: &CheckResult, outcome: RunOutcome) -> bool {
    run.counts_as_evidence()
        && run.outcome == outcome
        && matches!(run.artifact, Artifact::Source | Artifact::Executable)
        && matches!(run.method, Method::Trace | Method::Test)
        && matches!(
            run.correspondence,
            Correspondence::Tested | Correspondence::Proved
        )
        && run.coverage.degree() != CoverageDegree::None
}
fn compatible(a: &CheckResult, b: &CheckResult) -> bool {
    a.artifact == b.artifact && a.method == b.method && a.correspondence == b.correspondence
}
impl Candidate<'_> {
    /// No failure becomes a confirmed code finding without two independent
    /// judgements about the same minimized and freshly reproduced failure.
    pub fn confirmed(&self) -> bool {
        let [a, b] = &self.reviews;
        self.category != Category::SourcesDisagree
            && self.cause == Triage::Code
            && compatible(self.failure, self.fresh)
            && self.same_violation
            && qualifying(self.failure, RunOutcome::Failed)
            && qualifying(self.fresh, RunOutcome::Failed)
            && self.failure.common.id != self.fresh.common.id
            && self.failure.common.revision == self.fresh.common.revision
            && a.blind
            && a.reviewer != b.reviewer
            && a.confirmed
            && b.confirmed
            && a.packet == self.minimized
            && b.packet == self.minimized
            && !self.suggested_fix.trim().is_empty()
    }

    fn approved_break(&self) -> bool {
        self.category == Category::BreaksApprovedClaim
            && self.authority == Authority::Personal
            && self.previous.is_some_and(|(check, r)| {
                check == self.check
                    && r.common.revision != self.failure.common.revision
                    && compatible(r, self.failure)
                    && qualifying(r, RunOutcome::Passed)
            })
    }
}
/// The local preview. No field grants authority to publish or enforce.
#[derive(Debug, PartialEq, Eq)]
pub struct Preview {
    /// Occurrence.
    pub id: Digest,
    /// Position before applying the weekly budget.
    pub rank: usize,
    /// Deferred by the weekly limit.
    pub deferred: bool,
    /// Would satisfy the shadow gate if enforcement were separately enabled.
    pub would_block: bool,
}

/// Rank confirmed findings. Refuse duplicate input IDs rather than choosing
/// among conflicting facts. Do not consume budget until display is recorded.
pub fn rank(
    history: &History,
    week: u64,
    weekly_limit: usize,
    items: &[Candidate<'_>],
) -> Option<Vec<Preview>> {
    rank_prioritized(history, week, weekly_limit, items, &BTreeMap::new())
}

/// Rank with independently verified priority values from 1 (highest) to 4.
/// An empty map preserves the original ranking. A nonempty map must cover the queue exactly.
pub fn rank_prioritized(
    history: &History,
    week: u64,
    weekly_limit: usize,
    items: &[Candidate<'_>],
    priorities: &BTreeMap<Digest, u8>,
) -> Option<Vec<Preview>> {
    if !priorities.is_empty()
        && (priorities.len() != items.len()
            || priorities.values().any(|p| !(1..=4).contains(p))
            || items.iter().any(|item| !priorities.contains_key(&item.id)))
    {
        return None;
    }
    let mut ids = BTreeSet::new();
    let mut sorted = Vec::new();
    for c in items {
        if !ids.insert(c.id) {
            return None;
        }
        let m = history.metrics(c.category);
        if m.disabled || history.presented.contains_key(&c.id) || !c.confirmed() {
            continue;
        }
        sorted.push((
            c.approved_break(),
            m,
            *priorities.get(&c.id).unwrap_or(&4),
            c.id,
        ));
    }
    sorted.sort_by(|(a, x, p, i), (b, y, q, j)| {
        let left = (x.fixes as u128) * (y.answered.max(1) as u128);
        let right = (y.fixes as u128) * (x.answered.max(1) as u128);
        b.cmp(a)
            .then_with(|| p.cmp(q))
            .then_with(|| right.cmp(&left))
            .then_with(|| i.cmp(j))
    });
    let left = weekly_limit.saturating_sub(history.weeks.get(&week).copied().unwrap_or_default());
    Some(
        sorted
            .into_iter()
            .enumerate()
            .map(|(i, (approved_break, metrics, _, id))| Preview {
                id,
                rank: i + 1,
                deferred: i >= left,
                would_block: approved_break && metrics.earned && i < left,
            })
            .collect(),
    )
}

/// Select checks for one fast or deep run. The caller computes stale checks
/// from the evidence graph. Unknown affected IDs are refused.
pub fn select_checks(
    all: &BTreeSet<RecordId>,
    affected: &BTreeSet<RecordId>,
    deep: bool,
) -> Option<Vec<RecordId>> {
    if !affected.is_subset(all) {
        return None;
    }
    Some(
        (if deep { all } else { affected })
            .iter()
            .cloned()
            .collect(),
    )
}
