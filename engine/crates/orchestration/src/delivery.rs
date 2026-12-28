//! Owner-scoped advisory ranking and authenticated feedback persistence.
//! The external verifier establishes reviewer independence, evidence and owner authority.
use crate::{confirmation::reviews::Disposition, feedback};
use hypertrial_contracts::Digest;
use hypertrial_decision::review::{
    Candidate, Preview,
    feedback::{Event, Kind, VERSION},
};
use serde_json::Value;
use std::{collections::BTreeSet, path::Path};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// The caller retains the disposition digest independently of the case directory.
pub struct Finding<'a> {
    /// Candidate facts, pinned to the current occurrence.
    pub candidate: Candidate<'a>,
    /// Disposition produced by the two staged reviews.
    pub disposition: &'a Disposition,
    /// Independently retained digest of canonical disposition bytes.
    pub disposition_digest: Digest,
}

/// Independently authenticate all input evidence and journal events.
/// Returning true is a caller assertion, not authentication by the bridge.
pub trait Verifier {
    /// Verify occurrence, scope, packet, views, reviewer identity and independence,
    /// category, candidate facts, and the pinned disposition against trusted evidence.
    fn finding(&self, finding: &Finding<'_>, disposition_bytes: &[u8]) -> bool;
    /// Verify that the supplied candidates are the complete queue for this owner and scope.
    fn queue(&self, findings: &[Finding<'_>]) -> bool;
    /// Authenticate the event and its referenced evidence or owner action.
    fn event(&self, event: &Event) -> bool;
}

/// A ranked occurrence. No output grants authority to enforce or publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Unique occurrence digest.
    pub finding: Digest,
    /// One-based rank.
    pub rank: usize,
    /// Deferred because the owner's weekly attention is exhausted.
    pub deferred: bool,
}

/// A preview bound to the journal state used to rank it.
pub struct Delivery {
    /// Digest of the complete authenticated journal.
    pub journal: Digest,
    /// Ranked confirmed occurrences, with no blocking permission.
    pub items: Vec<Item>,
}

fn validate(f: &Finding<'_>, verify: &dyn Verifier) -> Result<()> {
    if !f.disposition.eligible_for_owner_review() || !f.candidate.confirmed() {
        return Err("finding is not suitable for owner review".into());
    }
    let bytes = f.disposition.bytes()?;
    if Digest::of_bytes(&bytes) != f.disposition_digest {
        return Err("disposition digest mismatch".into());
    }
    let v: Value = serde_json::from_slice(&bytes)?;
    if v["evidence"] != f.candidate.minimized.to_string()
        || v["first"]["evidence"] != v["evidence"]
        || v["second"]["evidence"] != v["evidence"]
        || v["first_blind_attested_by_caller"] != true
        || v["eligible_for_owner_review"] != true
        || !v["hold"].is_null()
        || v["permitted_to_block"] != false
        || v["permitted_to_publish"] != false
    {
        return Err("disposition and packet do not agree".into());
    }
    for (i, key) in ["first", "second"].into_iter().enumerate() {
        let name = v[key]["reviewer"].as_str().ok_or("missing reviewer")?;
        if Digest::of_bytes(name.as_bytes()) != f.candidate.reviews[i].reviewer {
            return Err("reviewer pin does not match disposition".into());
        }
    }
    if v["first"]["suggested_fix"] != f.candidate.suggested_fix
        && v["second"]["suggested_fix"] != f.candidate.suggested_fix
    {
        return Err("suggested fix does not match either review".into());
    }
    if !verify.finding(f, &bytes) {
        return Err("finding authentication failed".into());
    }
    Ok(())
}

/// Validate and rank all submitted candidates using an authenticated journal.
/// Any unsuitable candidate or duplicate occurrence rejects the entire preview.
pub fn preview(
    dir: &Path,
    weekly_limit: usize,
    week: u64,
    findings: &[Finding<'_>],
    verify: &dyn Verifier,
) -> Result<Delivery> {
    let (journal, report) = feedback::read(dir, weekly_limit, &|e| verify.event(e))?;
    if !verify.queue(findings) {
        return Err("finding queue authentication failed".into());
    }
    let mut ids = BTreeSet::new();
    for f in findings {
        if !ids.insert(f.candidate.id) {
            return Err("duplicate finding".into());
        }
        validate(f, verify)?;
    }
    // Candidate owns no mutable state, and the same references are used for both
    // verification and ranking. Copy the references into lightweight candidates.
    let candidates: Vec<_> = findings
        .iter()
        .map(|f| clone_candidate(&f.candidate))
        .collect();
    let priorities = findings
        .iter()
        .map(|f| {
            f.disposition
                .priority()
                .map(|p| (f.candidate.id, p))
                .ok_or("missing agreed priority")
        })
        .collect::<std::result::Result<std::collections::BTreeMap<_, _>, _>>()?;
    let ranked = report
        .rank_prioritized(week, &candidates, &priorities)
        .ok_or("invalid ranking")?;
    Ok(Delivery {
        journal,
        items: ranked.into_iter().map(item).collect(),
    })
}

fn item(value: Preview) -> Item {
    Item {
        finding: value.id,
        rank: value.rank,
        deferred: value.deferred,
    }
}
fn clone_candidate<'a>(c: &'a Candidate<'a>) -> Candidate<'a> {
    use hypertrial_decision::review::Assessment;
    let review = |i: usize| Assessment {
        reviewer: c.reviews[i].reviewer,
        packet: c.reviews[i].packet,
        blind: c.reviews[i].blind,
        confirmed: c.reviews[i].confirmed,
    };
    Candidate {
        id: c.id,
        category: c.category,
        cause: c.cause,
        authority: c.authority,
        check: c.check,
        previous: c.previous,
        failure: c.failure,
        fresh: c.fresh,
        same_violation: c.same_violation,
        minimized: c.minimized,
        reviews: [review(0), review(1)],
        suggested_fix: c.suggested_fix,
    }
}

/// Record an actual presentation after recomputing the ranking on the same tip.
/// The caller authenticates the displayed occurrence through [`Verifier::event`].
#[allow(clippy::too_many_arguments)]
pub fn record_shown(
    dir: &Path,
    expected: Digest,
    weekly_limit: usize,
    week: u64,
    event_id: Digest,
    sequence: u64,
    findings: &[Finding<'_>],
    selected: Digest,
    verify: &dyn Verifier,
) -> Result<Digest> {
    let current = preview(dir, weekly_limit, week, findings, verify)?;
    if current.journal != expected {
        return Err("stale journal tip".into());
    }
    if !current
        .items
        .iter()
        .any(|item| item.finding == selected && !item.deferred)
    {
        return Err("finding is not eligible within the weekly limit".into());
    }
    let finding = findings
        .iter()
        .find(|f| f.candidate.id == selected)
        .ok_or("missing finding")?;
    let event = Event {
        version: VERSION,
        id: event_id,
        sequence,
        week,
        kind: Kind::Shown {
            finding: selected,
            category: finding.candidate.category,
            confirmation: finding.disposition_digest,
        },
    };
    feedback::append(dir, expected, &event, weekly_limit, &|e| verify.event(e))
}

/// Record an authenticated owner response to an already displayed occurrence.
pub fn record_response(
    dir: &Path,
    expected: Digest,
    weekly_limit: usize,
    event: &Event,
    verify: &dyn Verifier,
) -> Result<Digest> {
    if !matches!(event.kind, Kind::Answered { .. }) {
        return Err("expected an owner response".into());
    }
    feedback::append(dir, expected, event, weekly_limit, &|e| verify.event(e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::confirmation::reviews::{BlindStage, Impact, Review, Verdict};
    use hypertrial_contracts::{
        Artifact, CheckResult, Common, Correspondence, Coverage, CoverageDegree, Method,
        Provenance, RecordId, Revision, RunOutcome, Symbol,
    };
    use hypertrial_decision::review::{Answer, Assessment, Authority, Category, Triage};
    use serde_json::json;

    fn disposition(verdict: Verdict) -> (Digest, Disposition) {
        disposition_with_impact(verdict, Impact::High)
    }
    fn disposition_with_impact(verdict: Verdict, impact: Impact) -> (Digest, Disposition) {
        let claim = json!({"id":"claim","subject":"queue.put","statement":{"condition":"full","guarantee":"reject"}});
        let check =
            json!({"id":"check","method":"trace","body":{},"failing_control":{},"witness":{}});
        let result = json!({"id":"fresh","revision":"rev","outcome":"failed","control_outcome":"failed","witness_reached":true,"artifact":"source","method":"trace","coverage":{},"correspondence":"tested","log_digest":"digest"});
        let run = json!({"role":"body","trace_sha256":"trace","image_id":"image","outcome":"failed","report":{"outcome":"failed","steps":[]}});
        let packet = json!({"format":"hypertrial-confirmation/1","network_revision":"rev","snapshot":"snap","adapter_tree":"tree","harness":"harness","image":"image","claim":claim,"minimized_check":check,"fresh_result":result,"fresh_log":{"runs":[run]},"reviews":[]});
        let bytes = serde_json_canonicalizer::to_vec(&packet).unwrap();
        let evidence = Digest::of_bytes(&bytes);
        let blind = json!({"format":"hypertrial-blind-review/1","evidence":evidence,"network_revision":"rev","snapshot":"snap","adapter_tree":"tree","harness":"harness","image":"image","claim":claim,"minimized_check":check,"fresh_result":result,"runs":[run]});
        let blind_bytes = serde_json_canonicalizer::to_vec(&blind).unwrap();
        let first = BlindStage::resume(bytes, evidence, Digest::of_bytes(&blind_bytes)).unwrap();
        let review1 = Review::new(
            "reviewer-a",
            evidence,
            first.view_digest(),
            Verdict::CodeViolation,
            impact,
            "reviewed",
            "fix it",
        )
        .unwrap();
        let second = first.record(review1, true).unwrap();
        let review2 = Review::new(
            "reviewer-b",
            evidence,
            second.view_digest(),
            verdict,
            impact,
            "reviewed",
            "fix it",
        )
        .unwrap();
        (evidence, second.record(review2).unwrap())
    }
    fn result(id: &str) -> CheckResult {
        CheckResult {
            common: Common {
                id: RecordId::new(id).unwrap(),
                revision: Revision::new(&"a".repeat(40)).unwrap(),
                provenance: Provenance::Engine,
            },
            outcome: RunOutcome::Failed,
            control_outcome: RunOutcome::Failed,
            witness_reached: true,
            artifact: Artifact::Source,
            method: Method::Trace,
            coverage: Coverage::new(
                CoverageDegree::Sampled,
                vec![Symbol::new("queue.put").unwrap()],
                vec![],
            )
            .unwrap(),
            correspondence: Correspondence::Tested,
            log_digest: Digest::of_bytes(id.as_bytes()),
        }
    }
    fn finding<'a>(
        packet: Digest,
        disposition: &'a Disposition,
        failure: &'a CheckResult,
        fresh: &'a CheckResult,
        id: u8,
    ) -> Finding<'a> {
        let assessment = |name: &str, blind| Assessment {
            reviewer: Digest::of_bytes(name.as_bytes()),
            packet,
            blind,
            confirmed: true,
        };
        Finding {
            candidate: Candidate {
                id: Digest::of_bytes(&[id]),
                category: Category::BehaviorChanged,
                cause: Triage::Code,
                authority: Authority::None,
                check: Digest::of_bytes(b"check"),
                previous: None,
                failure,
                fresh,
                same_violation: true,
                minimized: packet,
                reviews: [
                    assessment("reviewer-a", true),
                    assessment("reviewer-b", false),
                ],
                suggested_fix: "fix it",
            },
            disposition,
            disposition_digest: Digest::of_bytes(&disposition.bytes().unwrap()),
        }
    }
    struct Trust {
        findings: bool,
        events: bool,
    }
    impl Verifier for Trust {
        fn finding(&self, _: &Finding<'_>, _: &[u8]) -> bool {
            self.findings
        }
        fn queue(&self, _: &[Finding<'_>]) -> bool {
            true
        }
        fn event(&self, _: &Event) -> bool {
            self.events
        }
    }
    struct MissingQueue;
    impl Verifier for MissingQueue {
        fn finding(&self, _: &Finding<'_>, _: &[u8]) -> bool {
            true
        }
        fn queue(&self, _: &[Finding<'_>]) -> bool {
            false
        }
        fn event(&self, _: &Event) -> bool {
            true
        }
    }
    fn dir() -> tempfile::TempDir {
        tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
    }

    #[test]
    fn ranked_presentation_and_owner_response_are_persisted_and_budgeted() {
        let dir = dir();
        let (packet, d) = disposition(Verdict::CodeViolation);
        let failure = result("failed");
        let fresh = result("fresh");
        let findings = [
            finding(packet, &d, &failure, &fresh, 1),
            finding(packet, &d, &failure, &fresh, 2),
        ];
        let trust = Trust {
            findings: true,
            events: true,
        };
        let p = preview(dir.path(), 1, 1, &findings, &trust).unwrap();
        assert_eq!(p.items.len(), 2);
        assert!(!p.items[0].deferred);
        assert!(p.items[1].deferred);
        let selected = p.items[0].finding;
        let deferred = p.items[1].finding;
        assert!(
            record_shown(
                dir.path(),
                p.journal,
                1,
                1,
                Digest::of_bytes(b"bad"),
                1,
                &findings,
                deferred,
                &trust
            )
            .is_err()
        );
        let tip = record_shown(
            dir.path(),
            p.journal,
            1,
            1,
            Digest::of_bytes(b"shown"),
            1,
            &findings,
            selected,
            &trust,
        )
        .unwrap();
        assert!(
            record_shown(
                dir.path(),
                p.journal,
                1,
                1,
                Digest::of_bytes(b"stale"),
                2,
                &findings,
                deferred,
                &trust
            )
            .is_err()
        );
        let again = preview(dir.path(), 1, 1, &findings, &trust).unwrap();
        assert_eq!(again.journal, tip);
        assert_eq!(again.items.len(), 1);
        assert!(again.items[0].deferred);
        let event = Event {
            version: VERSION,
            id: Digest::of_bytes(b"response"),
            sequence: 2,
            week: 1,
            kind: Kind::Answered {
                finding: selected,
                answer: Answer::Fix,
                seconds: 12,
            },
        };
        assert!(
            record_response(
                dir.path(),
                tip,
                1,
                &event,
                &Trust {
                    findings: true,
                    events: false
                }
            )
            .is_err()
        );
        let next = record_response(dir.path(), tip, 1, &event, &trust).unwrap();
        let (actual, report) = feedback::read(dir.path(), 1, &|_| true).unwrap();
        assert_eq!(actual, next);
        assert_eq!(report.category(Category::BehaviorChanged).fixes, 1);
        assert_eq!(report.review_seconds(), 12);
        assert_eq!(report.events(), 2);
        assert!(record_response(dir.path(), next, 1, &event, &trust).is_err());
    }
    #[test]
    fn disagreement_forged_pins_and_untrusted_inputs_are_rejected() {
        let dir = dir();
        let (packet, d) = disposition(Verdict::CodeViolation);
        let failure = result("failed");
        let fresh = result("fresh");
        let trust = Trust {
            findings: true,
            events: true,
        };
        let mut f = finding(packet, &d, &failure, &fresh, 1);
        assert!(preview(dir.path(), 4, 1, std::slice::from_ref(&f), &MissingQueue).is_err());
        assert!(
            preview(
                dir.path(),
                4,
                1,
                std::slice::from_ref(&f),
                &Trust {
                    findings: false,
                    events: true
                }
            )
            .is_err()
        );
        f.disposition_digest = Digest::of_bytes(b"wrong");
        assert!(preview(dir.path(), 4, 1, std::slice::from_ref(&f), &trust).is_err());
        f.disposition_digest = Digest::of_bytes(&d.bytes().unwrap());
        f.candidate.reviews[0].reviewer = Digest::of_bytes(b"impostor");
        assert!(preview(dir.path(), 4, 1, std::slice::from_ref(&f), &trust).is_err());
        f.candidate.reviews[0].reviewer = Digest::of_bytes(b"reviewer-a");
        f.candidate.suggested_fix = "not reviewed";
        assert!(preview(dir.path(), 4, 1, std::slice::from_ref(&f), &trust).is_err());
        f.candidate.suggested_fix = "fix it";
        f.candidate.minimized = Digest::of_bytes(b"wrong packet");
        assert!(preview(dir.path(), 4, 1, std::slice::from_ref(&f), &trust).is_err());
        let (packet, d) = disposition(Verdict::Unresolved);
        let f = finding(packet, &d, &failure, &fresh, 2);
        assert!(preview(dir.path(), 4, 1, &[f], &trust).is_err());
    }
    #[test]
    fn duplicate_occurrences_and_disabled_categories_are_held() {
        let d = dir();
        let (packet, disposition) = disposition(Verdict::CodeViolation);
        let failure = result("failure");
        let fresh = result("fresh");
        let trust = Trust {
            findings: true,
            events: true,
        };
        let one = finding(packet, &disposition, &failure, &fresh, 1);
        let duplicate = finding(packet, &disposition, &failure, &fresh, 1);
        assert!(preview(d.path(), 2, 1, &[one, duplicate], &trust).is_err());
        let a = finding(packet, &disposition, &failure, &fresh, 1);
        let b = finding(packet, &disposition, &failure, &fresh, 2);
        let all = [a, b];
        let initial = preview(d.path(), 2, 1, &all, &trust).unwrap();
        let selected = initial.items[0].finding;
        let tip = record_shown(
            d.path(),
            initial.journal,
            2,
            1,
            Digest::of_bytes(b"shown"),
            1,
            &all,
            selected,
            &trust,
        )
        .unwrap();
        let answer = Event {
            version: VERSION,
            id: Digest::of_bytes(b"answer"),
            sequence: 2,
            week: 1,
            kind: Kind::Answered {
                finding: selected,
                answer: Answer::NotUseful,
                seconds: 0,
            },
        };
        let tip = record_response(d.path(), tip, 2, &answer, &trust).unwrap();
        let next = preview(d.path(), 2, 2, &all, &trust).unwrap();
        assert_eq!(next.journal, tip);
        assert!(next.items.is_empty());
        assert!(preview(d.path(), 2, 0, &all, &trust).is_err());
    }
    #[test]
    fn agreed_impact_breaks_rank_ties_before_digest() {
        let dir = dir();
        let (high_packet, high) = disposition_with_impact(Verdict::CodeViolation, Impact::Critical);
        let (low_packet, low) = disposition_with_impact(Verdict::CodeViolation, Impact::Low);
        let failure = result("failure");
        let fresh = result("fresh");
        let mut critical = finding(high_packet, &high, &failure, &fresh, 1);
        let mut minor = finding(low_packet, &low, &failure, &fresh, 2);
        let a = critical.candidate.id;
        let b = minor.candidate.id;
        critical.candidate.id = a.max(b);
        minor.candidate.id = a.min(b);
        let expected = critical.candidate.id;
        let ranked = preview(
            dir.path(),
            1,
            1,
            &[minor, critical],
            &Trust {
                findings: true,
                events: true,
            },
        )
        .unwrap();
        assert_eq!(ranked.items[0].finding, expected);
        assert!(!ranked.items[0].deferred);
        assert!(ranked.items[1].deferred);
    }
}
