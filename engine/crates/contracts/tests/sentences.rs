//! Sentence generation (V2-001): fixed templates, exact regeneration, and records without a sentence.

mod common;

use common::{fixture_records, value_of};
use hypertrial_contracts::{
    Assumption, AssumptionStatement, Basis, Claim, ClaimStatus, Common, Obligation, Provenance,
    Record, RecordId, Revision, Sentence, Statement, Symbol, Text,
};

fn common(id: &str) -> Common {
    Common {
        id: RecordId::new(id).expect("id"),
        revision: Revision::new("246b8b2f94f7004707a42582b1560eba41178ea7").expect("revision"),
        provenance: Provenance::Engine,
    }
}

fn enqueue_statement() -> Statement {
    Statement {
        subject: Symbol::new("waiting_queue.WaitingQueue.enqueue").expect("symbol"),
        condition: Text::new("the queue is full").expect("text"),
        guarantee: Text::new("enqueue rejects the new item").expect("text"),
    }
}

#[test]
fn claim_sentence_follows_its_template_exactly() {
    let claim = Claim::new(
        common("claim-x"),
        Symbol::new("waiting_queue.WaitingQueue.enqueue").expect("symbol"),
        Basis::Stated,
        ClaimStatus::Observed,
        enqueue_statement(),
    )
    .expect("valid claim");
    assert_eq!(
        claim.sentence().as_str(),
        "waiting_queue.WaitingQueue.enqueue: when the queue is full, enqueue rejects the new item."
    );
}

#[test]
fn obligation_and_assumption_sentences_follow_their_templates() {
    let obligation = Obligation::new(common("obligation-x"), enqueue_statement());
    assert_eq!(
        obligation.sentence().as_str(),
        "Obligation for waiting_queue.WaitingQueue.enqueue: when the queue is full, enqueue rejects the new item."
    );
    let assumption = Assumption::new(
        common("assumption-x"),
        AssumptionStatement {
            subject: Symbol::new("waiting_queue.WaitingQueue.enqueue").expect("symbol"),
            condition: Text::new("callers use the queue from one thread").expect("text"),
        },
        Text::new("the queue is shared").expect("text"),
    );
    assert_eq!(
        assumption.sentence().as_str(),
        "Assumption for waiting_queue.WaitingQueue.enqueue: callers use the queue from one thread."
    );
}

#[test]
fn regeneration_reproduces_every_stored_sentence_exactly() {
    for record in fixture_records() {
        match record {
            Record::Claim(claim) => {
                let regenerated = Sentence::for_claim(claim.statement());
                assert_eq!(claim.sentence(), &regenerated);
            }
            Record::Assumption(assumption) => {
                let regenerated = Sentence::for_assumption(assumption.statement());
                assert_eq!(assumption.sentence(), &regenerated);
            }
            Record::Obligation(obligation) => {
                let regenerated = Sentence::for_obligation(obligation.statement());
                assert_eq!(obligation.sentence(), &regenerated);
            }
            _ => {}
        }
    }
}

#[test]
fn only_claims_assumptions_and_obligations_serialize_a_sentence() {
    for id in [
        "claim-full-rejects",
        "assumption-single-thread",
        "obligation-size-unchanged",
    ] {
        let json = serde_json::to_value(Record::from_value(&value_of(id)).expect("valid"))
            .expect("serializes");
        assert!(json.get("sentence").is_some(), "{id} carries a sentence");
    }
    for id in [
        "source-spec-capacity",
        "check-full-enqueue",
        "result-full-enqueue-r1",
        "edge-full-cites-spec",
    ] {
        let json = serde_json::to_value(Record::from_value(&value_of(id)).expect("valid"))
            .expect("serializes");
        assert!(json.get("sentence").is_none(), "{id} carries no sentence");
    }
}
