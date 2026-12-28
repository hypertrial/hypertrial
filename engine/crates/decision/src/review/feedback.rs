//! Versioned, replayable observations from an authenticated owner journal.
//!
//! This layer makes no decision on who may write the journal, whether a claim
//! remains approved, or whether a proposed finding is actually confirmed.
//! The caller must establish those facts independently before replay.
use super::{Answer, Candidate, Category, History, Metrics, Preview, rank, rank_prioritized};
use hypertrial_contracts::Digest;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Event schema understood by this version of the replay logic.
pub const VERSION: u32 = 1;

/// One immutable, owner-specific journal entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// Schema version. Unknown versions are refused.
    pub version: u32,
    /// Immutable event identity supplied by the journal.
    pub id: Digest,
    /// Contiguous position, beginning at one.
    pub sequence: u64,
    /// Owner-defined chronological week. Weeks must not decrease.
    pub week: u64,
    /// One recorded action or observation.
    pub kind: Kind,
}

/// The event's explicit action. The journal authenticates its origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// A confirmed finding was actually shown. The verifier must validate both pins.
    Shown {
        /// Unique occurrence, pinned to target, revision and claim externally.
        finding: Digest,
        /// Category of the confirmed finding.
        category: Category,
        /// Digest of its independently confirmed evidence.
        confirmation: Digest,
    },
    /// A response to a previously shown finding, with active review time.
    Answered {
        /// Previously shown finding.
        finding: Digest,
        /// Owner response.
        answer: Answer,
        /// Active seconds spent on this response.
        seconds: u32,
    },
    /// Active time spent reviewing a shown finding, including an unanswered one.
    /// An occurrence may use this entry or the answer's nonzero seconds once.
    Reviewed {
        /// Previously shown finding.
        finding: Digest,
        /// Active review time in seconds.
        seconds: u32,
    },
    /// The owner re-enabled a revised, currently disabled category.
    Reenabled {
        /// Revised finding category.
        category: Category,
        /// Pin for the reviewed change to that category.
        revision: Digest,
    },
    /// A separately established missed bug, counted once per occurrence.
    MissedBug {
        /// Stable identity of the missed bug occurrence.
        bug: Digest,
        /// Digest of supporting evidence.
        evidence: Digest,
    },
    /// A claim became retained or ceased being retained after an owner decision.
    Retention {
        /// Stable claim identity.
        claim: Digest,
        /// Whether that claim is currently retained.
        retained: bool,
        /// Digest of the supporting decision.
        decision: Digest,
    },
}

/// Invalid or ambiguous history. No partial result is returned on error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// An unsupported event format was encountered.
    Version,
    /// One event identity was reused for different contents.
    ConflictingEvent,
    /// New events are missing, reversed or move backward in time.
    Order,
    /// A presentation lacked independently verified confirmation.
    Unconfirmed,
    /// A finding was presented twice or a response had no unique presentation.
    Finding,
    /// A presentation exceeded the owner's weekly limit.
    Attention,
    /// A disabled category was presented, or a category was re-enabled without being disabled.
    Category,
    /// A missed bug or retention transition repeats existing information.
    RepeatedObservation,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "feedback replay failed: {self:?}")
    }
}
impl std::error::Error for Error {}

/// Aggregates derived only from the supplied, verified event sequence.
#[derive(Debug)]
pub struct Report {
    history: History,
    missed: BTreeSet<Digest>,
    retention: BTreeMap<Digest, bool>,
    accepted: usize,
    weekly_limit: usize,
    last_week: Option<u64>,
}
impl Report {
    /// Attach independently retained assessments to this exact verified
    /// journal. Refuse an inconsistent batch without exposing partial credit.
    /// A legacy journal alone cannot satisfy the shadow gate.
    pub fn with_shadow_audits(
        mut self,
        audits: &[super::ShadowAudit],
        verify: impl Fn(Category, &super::ShadowAudit) -> bool,
    ) -> Result<Self, Error> {
        for audit in audits {
            if !self.history.audit_shadow(*audit, &verify) {
                return Err(Error::Unconfirmed);
            }
        }
        Ok(self)
    }

    /// Category totals, including unanswered presentations.
    pub fn category(&self, category: Category) -> Metrics {
        self.history.metrics(category)
    }
    /// Active seconds recorded on unique responses.
    pub fn review_seconds(&self) -> u64 {
        self.history.review_seconds()
    }
    /// Unique missed bug occurrences.
    pub fn missed_bugs(&self) -> usize {
        self.missed.len()
    }
    /// Number of claim identities currently retained.
    pub fn retained_claims(&self) -> usize {
        self.retention.values().filter(|value| **value).count()
    }
    /// Number of distinct event identities replayed.
    pub fn events(&self) -> usize {
        self.accepted
    }
    /// Preview independently confirmed candidates under the same weekly limit.
    /// The output is advisory and grants no enforcement or publication authority.
    pub fn rank(&self, week: u64, items: &[Candidate<'_>]) -> Option<Vec<Preview>> {
        if self.last_week.is_some_and(|last| week < last) {
            return None;
        }
        rank(&self.history, week, self.weekly_limit, items)
    }
    /// Rank eligible approved breaks first, then verified impact and feedback.
    pub fn rank_prioritized(
        &self,
        week: u64,
        items: &[Candidate<'_>],
        priorities: &BTreeMap<Digest, u8>,
    ) -> Option<Vec<Preview>> {
        if self.last_week.is_some_and(|last| week < last) {
            return None;
        }
        rank_prioritized(&self.history, week, self.weekly_limit, items, priorities)
    }
}

/// Replay authenticated journal entries under a single owner attention limit.
///
/// `verify` must independently check the occurrence, category and confirmation
/// digest against validated evidence. It must not merely trust the event. Exact
/// repeated entries are idempotent. A conflicting identity, duplicate finding,
/// nonconsecutive new sequence, decreasing week or invalid transition fails the
/// whole replay. Silence is derived from shown entries without an answer.
///
/// The format is typed rather than serialized. A future journal must bind these
/// complete values to authenticated storage and preserve their order. Neither
/// replay nor a successful verification callback establishes owner consent.
pub fn replay(
    events: &[Event],
    weekly_limit: usize,
    verify: impl Fn(Digest, Category, Digest) -> bool,
) -> Result<Report, Error> {
    let mut history = History::default();
    let mut seen = BTreeMap::new();
    let mut missed = BTreeSet::new();
    let mut timed = BTreeSet::new();
    let mut retention = BTreeMap::new();
    let mut sequence = 0_u64;
    let mut week = 0_u64;
    for event in events {
        if event.version != VERSION {
            return Err(Error::Version);
        }
        if let Some(previous) = seen.get(&event.id) {
            if *previous != event {
                return Err(Error::ConflictingEvent);
            }
            continue;
        }
        if sequence.checked_add(1) != Some(event.sequence) || event.week < week {
            return Err(Error::Order);
        }
        match &event.kind {
            Kind::Shown {
                finding,
                category,
                confirmation,
            } => {
                if !verify(*finding, *category, *confirmation) {
                    return Err(Error::Unconfirmed);
                }
                if history.metrics(*category).disabled {
                    return Err(Error::Category);
                }
                if history.presented.contains_key(finding) {
                    return Err(Error::Finding);
                }
                if history.weeks.get(&event.week).copied().unwrap_or(0) >= weekly_limit {
                    return Err(Error::Attention);
                }
                if !history.shown(*finding, *category, event.week) {
                    return Err(Error::Finding);
                }
            }
            Kind::Answered {
                finding,
                answer,
                seconds,
            } => {
                if !history.presented.contains_key(finding) || history.answered.contains(finding) {
                    return Err(Error::Finding);
                }
                if *seconds > 0 && !timed.insert(*finding) {
                    return Err(Error::RepeatedObservation);
                }
                if !history.answer(*finding, *answer, *seconds) {
                    return Err(Error::Finding);
                }
            }
            Kind::Reviewed { finding, seconds } => {
                if *seconds == 0 || !history.presented.contains_key(finding) {
                    return Err(Error::Finding);
                }
                if !timed.insert(*finding) {
                    return Err(Error::RepeatedObservation);
                }
                history.seconds = history.seconds.saturating_add(u64::from(*seconds));
            }
            Kind::Reenabled { category, .. } => {
                if !history.metrics(*category).disabled {
                    return Err(Error::Category);
                }
                history.reenable(*category);
            }
            Kind::MissedBug { bug, .. } => {
                if !missed.insert(*bug) {
                    return Err(Error::RepeatedObservation);
                }
            }
            Kind::Retention {
                claim, retained, ..
            } => {
                if retention.insert(*claim, *retained) == Some(*retained) {
                    return Err(Error::RepeatedObservation);
                }
            }
        }
        sequence = event.sequence;
        week = event.week;
        seen.insert(event.id, event);
    }
    Ok(Report {
        history,
        missed,
        retention,
        accepted: seen.len(),
        weekly_limit,
        last_week: (sequence > 0).then_some(week),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pin(n: u64) -> Digest {
        Digest::of_bytes(&n.to_be_bytes())
    }
    fn event(n: u64, week: u64, kind: Kind) -> Event {
        Event {
            version: VERSION,
            id: pin(n),
            sequence: n,
            week,
            kind,
        }
    }
    fn shown(n: u64, week: u64, finding: u64, category: Category) -> Event {
        event(
            n,
            week,
            Kind::Shown {
                finding: pin(finding),
                category,
                confirmation: pin(500),
            },
        )
    }
    fn verified(_: Digest, _: Category, proof: Digest) -> bool {
        proof == pin(500)
    }
    fn replay_ok(events: &[Event], limit: usize) -> Report {
        replay(events, limit, verified).unwrap()
    }
    #[test]
    fn replay_never_infers_false_block_judgments_from_usefulness() {
        let category = Category::BreaksApprovedClaim;
        let mut events = Vec::new();
        let mut audits = Vec::new();
        for n in 0..20 {
            let finding = pin(n + 101);
            events.push(shown(2 * n + 1, 1, n + 101, category));
            events.push(event(
                2 * n + 2,
                1,
                Kind::Answered {
                    finding,
                    answer: Answer::Fix,
                    seconds: 1,
                },
            ));
            audits.push(super::super::ShadowAudit {
                finding,
                evidence: pin(n + 301),
                false_block: false,
            });
        }
        let report = || replay_ok(&events, 20);
        assert!(!report().category(category).earned);
        let verify = |kind, a: &super::super::ShadowAudit| kind == category && audits.contains(a);
        let partial = report()
            .with_shadow_audits(&audits[..19], verify)
            .unwrap()
            .category(category);
        assert_eq!(partial.unaudited, 1);
        assert!(!partial.earned);
        assert!(
            report()
                .with_shadow_audits(&audits, verify)
                .unwrap()
                .category(category)
                .earned
        );
        let mut adverse = audits.clone();
        adverse[0].false_block = true;
        assert!(report().with_shadow_audits(&adverse, verify).is_err());
        let checked = report()
            .with_shadow_audits(&adverse, |_, _| true)
            .unwrap()
            .category(category);
        assert_eq!(checked.false_blocks, 1);
        assert!(!checked.earned);
        let mut reused = audits.clone();
        reused[1].evidence = reused[0].evidence;
        assert!(report().with_shadow_audits(&reused, |_, _| true).is_err());
        assert!(
            report()
                .with_shadow_audits(&[audits[0], audits[0]], verify)
                .is_err()
        );
        assert!(
            report()
                .with_shadow_audits(
                    &[super::super::ShadowAudit {
                        finding: pin(999),
                        ..audits[0]
                    }],
                    |_, _| true
                )
                .is_err()
        );
    }

    #[test]
    fn replay_counts_silence_unique_answers_and_retained_claims() {
        let c = Category::BehaviorChanged;
        let events = vec![
            shown(1, 1, 101, c),
            shown(2, 1, 102, c),
            event(
                3,
                1,
                Kind::Answered {
                    finding: pin(101),
                    answer: Answer::Fix,
                    seconds: 8,
                },
            ),
            event(
                4,
                2,
                Kind::MissedBug {
                    bug: pin(201),
                    evidence: pin(202),
                },
            ),
            event(
                5,
                2,
                Kind::Retention {
                    claim: pin(301),
                    retained: true,
                    decision: pin(302),
                },
            ),
            event(
                6,
                2,
                Kind::Retention {
                    claim: pin(301),
                    retained: false,
                    decision: pin(303),
                },
            ),
            event(
                7,
                2,
                Kind::Retention {
                    claim: pin(304),
                    retained: true,
                    decision: pin(305),
                },
            ),
        ];
        let mut repeated = events.clone();
        repeated.push(events[2].clone());
        let r = replay_ok(&repeated, 2);
        assert_eq!(r.events(), 7);
        assert_eq!(
            (
                r.category(c).shown,
                r.category(c).answered,
                r.category(c).fixes,
                r.category(c).ignored
            ),
            (2, 1, 1, 1)
        );
        assert_eq!(
            (r.review_seconds(), r.missed_bugs(), r.retained_claims()),
            (8, 1, 1)
        );
    }
    #[test]
    fn limits_cover_all_categories_and_deny_unverified_findings() {
        let first = shown(1, 9, 20, Category::BreaksApprovedClaim);
        let second = shown(2, 9, 21, Category::BehaviorChanged);
        assert_eq!(
            replay(&[first.clone(), second], 1, verified).unwrap_err(),
            Error::Attention
        );
        assert_eq!(
            replay(&[first], 1, |_, _, _| false).unwrap_err(),
            Error::Unconfirmed
        );
    }
    #[test]
    fn rejects_gaps_backwards_conflicts_and_duplicate_occurrences() {
        let a = shown(1, 1, 40, Category::StepChanged);
        let mut conflict = a.clone();
        conflict.week = 2;
        assert_eq!(
            replay(&[a.clone(), conflict], 3, verified).unwrap_err(),
            Error::ConflictingEvent
        );
        assert_eq!(
            replay(
                &[a.clone(), shown(3, 2, 41, Category::StepChanged)],
                3,
                verified
            )
            .unwrap_err(),
            Error::Order
        );
        assert_eq!(
            replay(
                &[a.clone(), shown(2, 0, 41, Category::StepChanged)],
                3,
                verified
            )
            .unwrap_err(),
            Error::Order
        );
        assert_eq!(
            replay(
                &[a, shown(2, 2, 40, Category::BehaviorChanged)],
                3,
                verified
            )
            .unwrap_err(),
            Error::Finding
        );
        let mut bad = shown(1, 1, 40, Category::StepChanged);
        bad.version = 2;
        assert_eq!(replay(&[bad], 3, verified).unwrap_err(), Error::Version);
    }
    #[test]
    fn rejects_answer_before_presentation_and_repeated_responses() {
        let response = |n| {
            event(
                n,
                1,
                Kind::Answered {
                    finding: pin(9),
                    answer: Answer::Fix,
                    seconds: 12,
                },
            )
        };
        assert_eq!(
            replay(&[response(1)], 1, verified).unwrap_err(),
            Error::Finding
        );
        assert_eq!(
            replay(
                &[
                    shown(1, 1, 9, Category::StepChanged),
                    response(2),
                    response(3)
                ],
                1,
                verified
            )
            .unwrap_err(),
            Error::Finding
        );
    }
    #[test]
    fn owner_can_reenable_a_disabled_category_without_erasing_totals() {
        let c = Category::BreaksApprovedClaim;
        let prefix = vec![
            shown(1, 1, 7, c),
            event(
                2,
                1,
                Kind::Answered {
                    finding: pin(7),
                    answer: Answer::NotUseful,
                    seconds: 3,
                },
            ),
        ];
        assert!(replay_ok(&prefix, 2).category(c).disabled);
        let mut blocked = prefix.clone();
        blocked.push(shown(3, 2, 8, c));
        assert_eq!(replay(&blocked, 2, verified).unwrap_err(), Error::Category);
        let mut fixed = prefix;
        fixed.push(event(
            3,
            2,
            Kind::Reenabled {
                category: c,
                revision: pin(50),
            },
        ));
        fixed.push(shown(4, 2, 8, c));
        let report = replay_ok(&fixed, 2);
        assert!(!report.category(c).disabled);
        assert!(!report.category(c).earned);
        assert_eq!(
            (
                report.category(c).shown,
                report.category(c).ignored,
                report.review_seconds()
            ),
            (2, 1, 3)
        );
    }
    #[test]
    fn repeated_missed_and_retention_observations_are_ambiguous() {
        let missed = |n| {
            event(
                n,
                1,
                Kind::MissedBug {
                    bug: pin(88),
                    evidence: pin(n + 400),
                },
            )
        };
        assert_eq!(
            replay(&[missed(1), missed(2)], 2, verified).unwrap_err(),
            Error::RepeatedObservation
        );
        let retained = |n| {
            event(
                n,
                1,
                Kind::Retention {
                    claim: pin(99),
                    retained: true,
                    decision: pin(n + 400),
                },
            )
        };
        assert_eq!(
            replay(&[retained(1), retained(2)], 2, verified).unwrap_err(),
            Error::RepeatedObservation
        );
    }
    #[test]
    fn time_for_unanswered_reviews_is_recorded_once() {
        let present = shown(1, 1, 42, Category::BehaviorChanged);
        let time = event(
            2,
            1,
            Kind::Reviewed {
                finding: pin(42),
                seconds: 17,
            },
        );
        let answer = event(
            3,
            1,
            Kind::Answered {
                finding: pin(42),
                answer: Answer::Fix,
                seconds: 0,
            },
        );
        let report = replay_ok(&[present.clone(), time.clone()], 1);
        assert_eq!(report.review_seconds(), 17);
        assert_eq!(report.category(Category::BehaviorChanged).ignored, 1);
        assert_eq!(
            replay_ok(&[present.clone(), time.clone(), answer], 1).review_seconds(),
            17
        );
        let second = event(
            3,
            1,
            Kind::Answered {
                finding: pin(42),
                answer: Answer::Fix,
                seconds: 2,
            },
        );
        assert_eq!(
            replay(&[present, time, second], 1, verified).unwrap_err(),
            Error::RepeatedObservation
        );
        let orphan = event(
            1,
            1,
            Kind::Reviewed {
                finding: pin(42),
                seconds: 9,
            },
        );
        assert_eq!(replay(&[orphan], 1, verified).unwrap_err(), Error::Finding);
    }
    #[test]
    fn ranking_refuses_a_week_before_the_latest_journal_event() {
        let events = [
            shown(1, 4, 7, Category::BehaviorChanged),
            event(
                2,
                6,
                Kind::Answered {
                    finding: pin(7),
                    answer: Answer::Fix,
                    seconds: 3,
                },
            ),
        ];
        let report = replay_ok(&events, 1);
        assert!(report.rank(5, &[]).is_none());
        assert!(report.rank(6, &[]).is_some());
        assert!(report.rank(7, &[]).is_some());
        assert!(replay_ok(&[], 0).rank(0, &[]).is_some());
    }
}
