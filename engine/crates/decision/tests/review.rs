//! The preview never grants approval, sends reports or changes a target.
mod support;
use hypertrial_contracts::Digest;
use hypertrial_decision::review::*;
use proptest::prelude::*;
use support::*;

fn pin(n: u16) -> Digest {
    Digest::of_bytes(&n.to_le_bytes())
}
fn clean(kind: Category) -> History {
    let mut history = History::default();
    for i in 0..20 {
        assert!(history.shown(pin(i), kind, 1));
        assert!(history.answer(pin(i), Answer::Fix, 2));
        assert!(history.audit_shadow(
            ShadowAudit {
                finding: pin(i),
                evidence: pin(1000 + i),
                false_block: false
            },
            |category, audit| category == kind && audit.finding == pin(i)
        ));
    }
    history
}

#[test]
fn silence_and_duplicate_answers_never_tune_the_category() {
    let kind = Category::StepChanged;
    let mut history = clean(kind);
    assert!(history.metrics(kind).earned);
    assert!(!history.answer(pin(0), Answer::NotUseful, 999));
    assert!(!history.shown(pin(0), Category::SourcesDisagree, 2));
    assert!(!history.answer(pin(80), Answer::Fix, 999));
    assert!(history.shown(pin(21), kind, 2));
    assert_eq!(history.metrics(kind).ignored, 1);
    assert_eq!(history.review_seconds(), 40);
    for n in 22..=24 {
        assert!(history.shown(pin(n), kind, 2));
        assert!(history.answer(pin(n), Answer::NotUseful, 3));
        assert_eq!(history.metrics(kind).disabled, n == 24);
        assert!(!history.metrics(kind).earned);
    }
    for n in 25..45 {
        history.shown(pin(n), kind, 3);
        history.answer(pin(n), Answer::Fix, 1);
    }
    assert!(history.metrics(kind).disabled);
    assert!(!history.metrics(Category::BehaviorChanged).disabled);
    history.reenable(kind);
    let m = history.metrics(kind);
    assert!(!m.disabled && !m.earned);
    assert_eq!(m.shown, 44);
    assert_eq!(m.ignored, 1);
}
#[test]
fn check_selection_refuses_an_unknown_affected_check() {
    let all = [id("check-a"), id("check-b")].into_iter().collect();
    let affected = [id("check-a")].into_iter().collect();
    assert_eq!(
        select_checks(&all, &affected, false).unwrap(),
        [id("check-a")]
    );
    assert_eq!(
        select_checks(&all, &affected, true).unwrap(),
        [id("check-a"), id("check-b")]
    );
    assert!(select_checks(&affected, &all, false).is_none());
}

proptest! {
    #[test]
    fn only_the_personally_approved_reproduced_break_can_request_a_shadow_block(
        personal:bool, prior:bool, has_room:bool, blind:bool, independent:bool,
        witness:bool,code:bool, matching:bool, applicable:bool) {
        let kind=if applicable {Category::BreaksApprovedClaim} else {Category::BehaviorChanged};
        let mut history=clean(kind);
        let previous=run_at("passed","failed",true,REV);
        let failed=run("failed","failed",witness);
        let mut fresh=run("failed","failed",true);
        fresh.common.id=id("rerun");
        let assessment=|n,blind|Assessment{reviewer:pin(n),packet:pin(40),blind,confirmed:true};
        let candidate=Candidate{id:pin(41),category:kind,cause:if code{Triage::Code}else{Triage::Model},
            authority:if personal { Authority::Personal }else{Authority::Delegated},
            check:pin(50),previous:prior.then_some((pin(50),&previous)),
            failure:&failed,fresh:&fresh,same_violation:matching,minimized:pin(40),
            reviews:[assessment(80,blind),assessment(if independent {81}else{80},false)],suggested_fix:"Restore the capacity guard"};
        if !has_room {
            prop_assert!(history.shown(pin(42),kind,2));
            let audit = ShadowAudit {finding:pin(42),evidence:pin(1042),false_block:false};
            prop_assert!(history.audit_shadow(audit,|category,_|category == kind));
        }
        prop_assert!(history.metrics(kind).earned);
        let output=rank(&history,2,1,&[candidate]).unwrap();
        prop_assert_eq!(output.iter().any(|p|p.would_block),
            personal && prior && has_room && blind && independent && witness && code && matching && applicable);
        prop_assert!(output.iter().all(|p|!p.deferred||!p.would_block));
    }
}

#[test]
fn a_revision_of_a_noisy_category_needs_its_own_track_record() {
    let mut history = History::default();
    let kind = Category::BreaksApprovedClaim;
    for n in 0..=20 {
        history.shown(pin(n), kind, 1);
    }
    history.answer(pin(0), Answer::NotUseful, 1);
    assert!(history.metrics(kind).disabled);
    history.reenable(kind);
    for n in 1..=20 {
        history.answer(pin(n), Answer::Fix, 1);
    }
    assert_eq!(history.metrics(kind).answered, 21);
    assert!(!history.metrics(kind).earned);
}

#[test]
fn a_model_result_or_a_disagreement_cannot_be_a_confirmed_implementation_failure() {
    use hypertrial_contracts::{Artifact, Correspondence, Method};
    let old = run_at("passed", "failed", true, REV);
    let failed = failing();
    let mut fresh = failed.clone();
    fresh.common.id = id("new-failure");
    let review = |n| Assessment {
        reviewer: pin(n),
        packet: pin(20),
        blind: true,
        confirmed: true,
    };
    let mut candidate = Candidate {
        id: pin(50),
        category: Category::SourcesDisagree,
        cause: Triage::Code,
        authority: Authority::Personal,
        check: pin(5),
        previous: Some((pin(5), &old)),
        failure: &failed,
        fresh: &fresh,
        same_violation: true,
        minimized: pin(20),
        reviews: [review(1), review(2)],
        suggested_fix: "Correct the bounds",
    };
    assert!(!candidate.confirmed());
    candidate.category = Category::BreaksApprovedClaim;
    let history = clean(candidate.category);
    assert!(rank(&history, 2, 1, std::slice::from_ref(&candidate)).unwrap()[0].would_block);
    let mut model = fresh.clone();
    model.artifact = Artifact::Model;
    candidate.fresh = &model;
    assert!(!candidate.confirmed());
    let mut ruling = fresh.clone();
    ruling.method = Method::Ruling;
    candidate.fresh = &ruling;
    assert!(!candidate.confirmed());
    let mut other = fresh.clone();
    other.correspondence = Correspondence::Unknown;
    candidate.fresh = &other;
    assert!(!candidate.confirmed());
    candidate.fresh = &fresh;
    let mut mismatch = old.clone();
    mismatch.artifact = Artifact::Executable;
    candidate.previous = Some((pin(5), &mismatch));
    assert!(!rank(&history, 2, 1, &[candidate]).unwrap()[0].would_block);
}

#[test]
fn false_blocks_outlive_the_answer_window_and_missing_audits_cannot_be_silence() {
    let kind = Category::BreaksApprovedClaim;
    let mut history = clean(kind);
    assert!(history.shown(pin(80), kind, 2));
    assert!(!history.metrics(kind).earned);
    assert_eq!(history.metrics(kind).ignored, 1);
    let adverse = ShadowAudit {
        finding: pin(80),
        evidence: pin(1080),
        false_block: true,
    };
    assert!(history.audit_shadow(adverse, |_, _| true));
    assert!(!history.audit_shadow(
        ShadowAudit {
            false_block: false,
            ..adverse
        },
        |_, _| true
    ));
    for n in 81..=100 {
        assert!(history.shown(pin(n), kind, 3));
        assert!(history.answer(pin(n), Answer::Fix, 1));
        assert!(history.audit_shadow(
            ShadowAudit {
                finding: pin(n),
                evidence: pin(n + 1000),
                false_block: false
            },
            |_, _| true
        ));
    }
    let metrics = history.metrics(kind);
    assert_eq!(metrics.unaudited, 0);
    assert_eq!(metrics.false_blocks, 1);
    assert!(!metrics.earned);
}
