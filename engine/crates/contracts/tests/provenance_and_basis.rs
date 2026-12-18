//! Provenance and basis. Every record carries its provenance (V2-020), so no JSON without one parses as a record. A
//! claim carries a basis (V2-002), and no other kind does, so no JSON without a claim's basis parses as a claim and no
//! other kind accepts one.

mod support;

use hypertrial_contracts::{Provenance, Record, RecordError};
use proptest::prelude::*;
use serde_json::{Value, json};
use support::*;

/// A claim with the given field set to `new`.
fn claim_with(field: &str, new: Value) -> Value {
    let mut value = fixture_claim();
    value[field] = new;
    value
}

/// The fixture's claim, a valid record.
fn fixture_claim() -> Value {
    fixture_values()
        .into_iter()
        .find(|value| value["id"] == "claim-full-rejects")
        .expect("the fixture has the claim")
}

proptest! {
    /// No record of any kind parses without its provenance.
    #[test]
    fn no_record_parses_without_provenance(value in arb_record()) {
        let edited = support::without_key(&value, &["provenance".to_owned()]);
        let error = parse(&edited).expect_err("a record without provenance is refused");
        prop_assert!(
            matches!(&error, RecordError::MissingField { path } if path == "provenance"),
            "{error:?}"
        );
    }

    /// No claim parses without its basis, and a claim's basis is one of its two values.
    #[test]
    fn no_claim_parses_without_a_basis(value in arb_claim()) {
        let edited = support::without_key(&value, &["basis".to_owned()]);
        let error = parse(&edited).expect_err("a claim without a basis is refused");
        prop_assert!(
            matches!(&error, RecordError::MissingField { path } if path == "basis"),
            "{error:?}"
        );
    }

    /// Only claims carry a basis. Any other kind that names one is refused.
    #[test]
    fn no_other_kind_accepts_a_basis(
        value in prop_oneof![arb_assumption(), arb_obligation(), arb_source(), arb_check(), arb_result(), arb_edge()],
        basis in prop::sample::select(vec!["stated", "inferred"]),
    ) {
        let mut edited = value.clone();
        edited["basis"] = json!(basis);
        let error = parse(&edited).expect_err("a basis on a non-claim is refused");
        prop_assert!(
            matches!(&error, RecordError::UnknownField { path } if path == "basis"),
            "{error:?}"
        );
    }

    /// A claim's status is not a basis, and a basis is not a status.
    #[test]
    fn a_basis_value_is_not_accepted_as_a_status_and_the_reverse(value in arb_claim()) {
        let basis = text_at(&value, "/basis").to_owned();
        let status = text_at(&value, "/status").to_owned();
        let swapped = {
            let mut edited = value.clone();
            edited["basis"] = json!(status);
            edited["status"] = json!(basis);
            edited
        };
        let error = parse(&swapped).expect_err("swapped vocabularies are refused");
        prop_assert!(
            matches!(&error, RecordError::WrongValue { path, .. } if path == "basis"),
            "{error:?}"
        );
    }
}

#[test]
fn the_provenance_of_a_model_names_its_model_prompt_call_and_cost() {
    let claim = fixture_claim();
    let record = parse(&claim).expect("the fixture claim is valid");
    let Record::Claim(claim_record) = &record else {
        panic!("the fixture claim is a claim");
    };
    match &claim_record.common.provenance {
        Provenance::Model {
            model,
            prompt_version,
            call,
            cost,
        } => {
            assert_eq!(model.as_str(), "claude-haiku-5-5");
            assert_eq!(prompt_version.as_str(), "claim-v1");
            assert_eq!(call.as_str(), "call-claim-full");
            assert_eq!(cost.to_string(), "0.012345");
        }
        other => panic!("expected model provenance, got {other:?}"),
    }
}

#[test]
fn provenance_is_the_word_engine_or_a_complete_model_object() {
    let base = fixture_claim();

    // The one string: exactly "engine".
    for word in ["Engine", "model", "", "engine "] {
        let edited = claim_with("provenance", json!(word));
        assert!(
            matches!(parse(&edited), Err(RecordError::WrongValue { path, .. }) if path == "provenance"),
            "provenance {word:?} must be refused"
        );
    }
    assert!(matches!(
        parse(&claim_with("provenance", Value::Null)),
        Err(RecordError::WrongType { path, .. }) if path == "provenance"
    ));
    assert!(matches!(
        parse(&claim_with("provenance", json!([]))),
        Err(RecordError::WrongType { path, .. }) if path == "provenance"
    ));

    // The object: all four keys, and no others.
    for key in ["model", "prompt_version", "call", "cost_usd"] {
        let edited = support::without_key(&base, &["provenance".to_owned(), key.to_owned()]);
        assert!(
            matches!(parse(&edited), Err(RecordError::MissingField { path }) if path == format!("provenance.{key}")),
            "provenance without {key}"
        );
    }
    let extra = with_extra(&base, &["provenance".to_owned()], "temperature");
    assert!(matches!(
        parse(&extra),
        Err(RecordError::UnknownField { path }) if path == "provenance.temperature"
    ));
    assert!(parse(&base).is_ok());
}

#[test]
fn the_engine_provenance_is_accepted_on_records_no_model_wrote() {
    let engine: Vec<Value> = fixture_values()
        .into_iter()
        .filter(|value| value["provenance"] == json!("engine"))
        .collect();
    assert!(engine.len() >= 3, "the fixture has engine-written records");
    for value in engine {
        assert!(
            parse(&value).is_ok(),
            "{} with engine provenance",
            value["id"]
        );
    }
}
