//! Sentences (V2-001): a claim, assumption or obligation carries the sentence its statement renders to, byte for byte.
//! Regeneration is exact for generated statements, including Unicode, and a change of one character anywhere in a
//! sentence or in the statement it renders is refused.

mod support;

use hypertrial_contracts::{Record, RecordError};
use proptest::prelude::*;
use serde_json::{Value, json};
use support::*;

/// A value that carries a sentence: a claim, an assumption or an obligation.
fn arb_sentenced() -> impl Strategy<Value = Value> {
    prop_oneof![arb_claim(), arb_assumption(), arb_obligation()]
}

/// The sentence a record carries, read from the typed record rather than from the input.
fn sentence_of(record: &Record) -> &str {
    match record {
        Record::Claim(claim) => claim.sentence().as_str(),
        Record::Assumption(assumption) => assumption.sentence().as_str(),
        Record::Obligation(obligation) => obligation.sentence().as_str(),
        other => panic!("{} carries no sentence", other.wire_type()),
    }
}

/// The documented rendering of a sentenced value, from its statement fields.
fn oracle(value: &Value) -> String {
    match value["type"].as_str() {
        Some("claim") => claim_sentence(
            text_at(value, "/statement/subject"),
            text_at(value, "/statement/condition"),
            text_at(value, "/statement/guarantee"),
        ),
        Some("obligation") => obligation_sentence(
            text_at(value, "/statement/subject"),
            text_at(value, "/statement/condition"),
            text_at(value, "/statement/guarantee"),
        ),
        Some("assumption") => assumption_sentence(
            text_at(value, "/statement/subject"),
            text_at(value, "/statement/condition"),
        ),
        other => panic!("not a sentenced record: {other:?}"),
    }
}

/// A copy of `value` with the stored sentence replaced.
fn with_sentence(value: &Value, sentence: &str) -> Value {
    let mut edited = value.clone();
    edited["sentence"] = json!(sentence);
    edited
}

/// Changes the character at `index` of `text` to `replacement`.
fn substitute(text: &str, index: usize, replacement: char) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    let at = index % chars.len();
    chars[at] = replacement;
    chars.into_iter().collect()
}

proptest! {
    /// Regeneration reproduces the documented rendering exactly, and the stored sentence is that rendering.
    #[test]
    fn regeneration_is_exact_for_generated_statements(value in arb_sentenced()) {
        let record = parse(&value).expect("generated records are valid");
        let expected = oracle(&value);
        prop_assert_eq!(sentence_of(&record), expected.as_str());
        prop_assert_eq!(text_at(&value, "/sentence"), expected.as_str());
    }

    /// Regeneration is deterministic: parsing the canonical bytes again gives the same sentence.
    #[test]
    fn regeneration_is_deterministic_across_a_round_trip(value in arb_sentenced()) {
        let record = parse(&value).expect("generated records are valid");
        let again = Record::from_json(&canonical_text(&record)).expect("canonical bytes are valid");
        prop_assert_eq!(sentence_of(&again), sentence_of(&record));
        prop_assert_eq!(
            Record::from_json(&canonical_text(&again)).expect("valid").digest().expect("digest"),
            record.digest().expect("digest")
        );
    }

    /// A one-character change to a stored sentence is refused, wherever it falls.
    #[test]
    fn a_one_character_change_to_a_stored_sentence_is_refused(
        value in arb_sentenced(),
        index in any::<usize>(),
        replacement in any::<char>(),
    ) {
        let original = text_at(&value, "/sentence").to_owned();
        let changed = substitute(&original, index % original.chars().count(), replacement);
        prop_assume!(changed != original);
        let error = parse(&with_sentence(&value, &changed)).expect_err("a changed sentence is refused");
        prop_assert!(
            matches!(error, RecordError::SentenceMismatch { .. }),
            "{changed:?}: {error:?}"
        );
    }

    /// A one-character change to the condition or guarantee of a statement, with the stored sentence left as it was,
    /// is refused: the statement no longer renders to the sentence.
    #[test]
    fn a_one_character_change_to_a_statement_is_refused(
        value in arb_sentenced(),
        index in any::<usize>(),
        pick in prop::sample::select(vec!["q", "Q", "7"]),
        in_guarantee in any::<bool>(),
    ) {
        let field = if value["type"] == "assumption" || !in_guarantee {
            "/statement/condition"
        } else {
            "/statement/guarantee"
        };
        let original = text_at(&value, field).to_owned();
        let at = index % original.chars().count();
        let changed = substitute(&original, at, pick.chars().next().expect("a character"));
        prop_assume!(changed != original);
        let mut edited = value.clone();
        *node_mut(&mut edited, &field[1..].split('/').map(str::to_owned).collect::<Vec<_>>()) = json!(changed);
        let error = parse(&edited).expect_err("a statement that no longer renders to its sentence is refused");
        prop_assert!(
            matches!(error, RecordError::SentenceMismatch { .. }),
            "{field}: {error:?}"
        );
    }

    /// Only claims, assumptions and obligations carry a sentence. Any other record that names one is refused.
    #[test]
    fn other_records_refuse_a_sentence(value in prop_oneof![arb_source(), arb_check(), arb_result(), arb_edge()]) {
        let edited = with_sentence(&value, "Anything at all.");
        let error = parse(&edited).expect_err("a sentence on this record is refused");
        prop_assert!(
            matches!(&error, RecordError::UnknownField { path } if path == "sentence"),
            "{error:?}"
        );
    }
}

#[test]
fn unicode_statements_render_byte_for_byte() {
    let value = json!({
        "type": "claim",
        "id": "claim-unicode",
        "revision": REV,
        "provenance": "engine",
        "subject": "waiting_queue.WaitingQueue",
        "basis": "stated",
        "status": "observed",
        "statement": {
            "subject": "waiting_queue.WaitingQueue",
            "condition": "the queue holds e\u{301}t\u{e9} \u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{1F3B2}",
            "guarantee": "ordering is preserved, \u{2014} as \u{4e2d}\u{6587} requires"
        },
        "sentence": "waiting_queue.WaitingQueue: when the queue holds e\u{301}t\u{e9} \u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{1F3B2}, ordering is preserved, \u{2014} as \u{4e2d}\u{6587} requires."
    });
    let record = parse(&value).expect("the sentence is the rendering");
    assert_eq!(sentence_of(&record).as_bytes(), oracle(&value).as_bytes());
}

#[test]
fn a_sentence_in_another_normalisation_form_is_refused() {
    // "café" with a precomposed e-acute (NFC) and with e plus a combining acute (NFD) look the same and are not equal.
    let nfc = "caf\u{e9}";
    let nfd = "cafe\u{301}";
    let value = json!({
        "type": "obligation",
        "id": "obligation-cafe",
        "revision": REV,
        "provenance": "engine",
        "statement": {
            "subject": "waiting_queue.WaitingQueue",
            "condition": nfd,
            "guarantee": "the order holds"
        },
        "sentence": format!("Obligation for waiting_queue.WaitingQueue: when {nfc}, the order holds.")
    });
    assert!(matches!(
        parse(&value),
        Err(RecordError::SentenceMismatch { .. })
    ));
    let regenerated = with_sentence(
        &value,
        &format!("Obligation for waiting_queue.WaitingQueue: when {nfd}, the order holds."),
    );
    assert!(parse(&regenerated).is_ok());
}

#[test]
fn agent_draft_provenance_round_trips_without_changing_engine_values() {
    let mut value = serde_json::from_str::<Value>(include_str!("fixtures/waiting_queue.json"))
        .expect("fixture")
        .as_array()
        .expect("array")[0]
        .clone();
    value["provenance"] = json!("agent_draft");
    let record = Record::from_value(&value).expect("agent provenance");
    assert_eq!(
        record.common().provenance,
        hypertrial_contracts::Provenance::AgentDraft
    );
    assert_eq!(
        serde_json::to_value(record).unwrap()["provenance"],
        "agent_draft"
    );
    value["provenance"] = json!("engine");
    let record = Record::from_value(&value).expect("engine provenance");
    assert_eq!(
        record.common().provenance,
        hypertrial_contracts::Provenance::Engine
    );
    value["provenance"] = json!("owner");
    assert!(Record::from_value(&value).is_err());
}
