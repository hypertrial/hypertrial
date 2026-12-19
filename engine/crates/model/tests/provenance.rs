//! Provenance attribution: a call's cost counts once in a total, however many records it wrote, and records that
//! disagree about one call are an error.

use hypertrial_contracts::{Cost, Provenance, RecordId, Text};
use hypertrial_model::{AttributionError, total_cost};

fn model(call: &str, cost: u64) -> Provenance {
    Provenance::Model {
        model: Text::new("claude-haiku-5-5").expect("model"),
        prompt_version: Text::new("claims-v1").expect("prompt"),
        call: RecordId::new(call).expect("call id"),
        cost: Cost::from_micro_dollars(cost),
    }
}

#[test]
fn a_call_that_wrote_many_records_is_counted_once() {
    let records = vec![
        model("call-a", 70),
        model("call-a", 70),
        model("call-a", 70),
        model("call-b", 30),
    ];
    assert_eq!(
        total_cost(&records).expect("consistent").micro_dollars(),
        100
    );
}

#[test]
fn engine_records_cost_nothing() {
    let records = vec![Provenance::Engine, model("call-a", 5)];
    assert_eq!(total_cost(&records).expect("consistent").micro_dollars(), 5);
}

#[test]
fn records_that_disagree_about_a_call_are_an_error() {
    let records = vec![model("call-a", 70), model("call-a", 71)];
    assert_eq!(
        total_cost(&records),
        Err(AttributionError::Conflict {
            call: RecordId::new("call-a").expect("id")
        })
    );
}

#[test]
fn a_total_too_large_for_the_integer_is_an_error() {
    let records = vec![model("call-a", u64::MAX), model("call-b", 1)];
    assert_eq!(total_cost(&records), Err(AttributionError::Overflow));
}
