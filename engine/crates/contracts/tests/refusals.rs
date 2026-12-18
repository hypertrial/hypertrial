//! No invalid record is constructible through deserialization. Each rule the parser or a constructor enforces is
//! exercised on the record it breaks, and the refusal must name the rule's field.

mod support;

use hypertrial_contracts::RecordError;
use proptest::prelude::*;
use serde_json::{Value, json};
use support::*;

/// `value` with the node at a dotted path replaced, such as `statement.condition` or `body.steps.0.expect`.
fn replaced(value: &Value, dotted_path: &str, new: Value) -> Value {
    let path: Vec<String> = dotted_path.split('.').map(str::to_owned).collect();
    let mut out = value.clone();
    *node_mut(&mut out, &path) = new;
    out
}

fn refusal(value: &Value) -> RecordError {
    parse(value).expect_err("the record must be refused")
}

/// Text that breaks the `Text` rule in one of its ways: empty, blank, surrounded by whitespace, containing a control
/// character, or ending in a full stop, mark or question mark.
fn bad_text() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        "[ \t\n\r]{1,4}",
        "[a-z]{1,6}".prop_map(|s| format!(" {s}")),
        "[a-z]{1,6}".prop_map(|s| format!("{s} ")),
        "[a-z]{1,6}".prop_map(|s| format!("{s}\t")),
        ("[a-z]{1,6}", "[\\x00-\\x1f]").prop_map(|(s, c)| format!("{s}{c}")),
        "[a-z]{1,6}".prop_map(|s| format!("{s}.")),
        "[a-z]{1,6}".prop_map(|s| format!("{s}!")),
        "[a-z]{1,6}".prop_map(|s| format!("{s}?")),
        "[a-z]{1,6}".prop_map(|s| format!("{s}...")),
        "[a-z]{1,6}".prop_map(|s| format!("{s}. ")),
    ]
}

/// A cost with seven or more fractional digits, or a sign, or no fraction: each is not the six-digit form.
fn bad_cost() -> impl Strategy<Value = String> {
    prop_oneof![
        "[0-9]{1,3}\\.[0-9]{7,9}",
        "-[0-9]{1,3}\\.[0-9]{6}",
        "[0-9]{1,3}",
        "[0-9]{1,3}\\.[0-9]{1,5}",
        "[1-9][0-9]{0,2}e[0-9]",
    ]
}

/// A result's coverage with symbols that break the rule: a symbol in both lists, or one listed twice.
fn overlapping_coverage() -> impl Strategy<Value = Value> {
    (arb_symbol(), arb_symbol(), any::<bool>()).prop_map(|(shared, other, both_in_gaps)| {
        if both_in_gaps {
            json!({"degree": "sampled", "reached": [other], "gaps": [shared.clone(), shared]})
        } else {
            json!({"degree": "sampled", "reached": [shared.clone(), other], "gaps": [shared]})
        }
    })
}

proptest! {
    /// A stored sentence that is not the regenerated one is refused, whatever it says.
    #[test]
    fn a_stored_sentence_that_differs_from_its_statement_is_refused(
        value in arb_claim(),
        suffix in "[a-z]{1,4}",
    ) {
        let original = text_at(&value, "/sentence").to_owned();
        let edited = replaced(&value, "sentence", json!(format!("{original}{suffix}")));
        assert!(matches!(refusal(&edited), RecordError::SentenceMismatch { .. }));
    }

    /// A claim's statement subject must be the claim's subject.
    #[test]
    fn a_claim_whose_statement_names_another_subject_is_refused(value in arb_claim(), other in "[a-z]{1,6}") {
        let subject = text_at(&value, "/subject").to_owned();
        let edited = replaced(&value, "statement.subject", json!(format!("{subject}.{other}")));
        assert!(
            matches!(refusal(&edited), RecordError::Invalid { path, .. } if path == "statement.subject"),
        );
    }

    /// Every text rule is enforced where the text sits, including on a claim's condition and guarantee.
    #[test]
    fn text_that_breaks_the_text_rule_is_refused_in_a_claim(
        value in arb_claim(),
        bad in bad_text(),
        in_guarantee in any::<bool>(),
    ) {
        let field = if in_guarantee { "statement.guarantee" } else { "statement.condition" };
        let edited = replaced(&value, field, json!(bad));
        assert!(
            matches!(refusal(&edited), RecordError::Invalid { path, .. } if path == field),
            "{field} = {bad:?}"
        );
    }

    #[test]
    fn text_that_breaks_the_text_rule_is_refused_in_an_assumption(value in arb_assumption(), bad in bad_text()) {
        let edited = replaced(&value, "invalidated_when", json!(bad));
        assert!(
            matches!(refusal(&edited), RecordError::Invalid { path, .. } if path == "invalidated_when"),
        );
    }

    #[test]
    fn text_that_breaks_the_text_rule_is_refused_in_model_provenance(value in arb_claim(), bad in bad_text()) {
        prop_assume!(!text_at(&value, "/provenance/model").is_empty());
        let edited = replaced(&value, "provenance.model", json!(bad));
        assert!(
            matches!(refusal(&edited), RecordError::Invalid { path, .. } if path == "provenance.model"),
        );
    }

    /// A check with no failing control or no witness is refused, whatever else it holds.
    #[test]
    fn a_check_needs_a_failing_control_and_a_witness(value in arb_check(), which in 0_u8..2) {
        let field = if which == 0 { "failing_control" } else { "witness" };
        let edited = support::without_key(&value, &[field.to_owned()]);
        assert!(
            matches!(refusal(&edited), RecordError::MissingField { path } if path == field),
        );
    }

    /// A trace with no steps is refused at the trace.
    #[test]
    fn a_trace_needs_at_least_one_step(value in arb_check(), which in 0_u8..3) {
        let field = ["body", "failing_control", "witness"][usize::from(which)];
        let edited = replaced(&value, field, json!({"steps": []}));
        assert!(
            matches!(refusal(&edited), RecordError::Invalid { path, .. } if path == field),
        );
    }

    /// A result's coverage refuses a symbol in both lists and a symbol listed twice.
    #[test]
    fn coverage_lists_are_distinct_and_disjoint(value in arb_result(), coverage in overlapping_coverage()) {
        let edited = replaced(&value, "coverage", coverage);
        assert!(
            matches!(refusal(&edited), RecordError::Invalid { path, .. } if path == "coverage"),
        );
    }

    /// Costs have one spelling: six fractional digits, no sign, no exponent, no bare number.
    #[test]
    fn a_cost_that_is_not_six_digits_is_refused_in_text(value in arb_claim(), bad in bad_cost()) {
        prop_assume!(!text_at(&value, "/provenance/cost_usd").is_empty());
        let edited = replaced(&value, "provenance.cost_usd", json!(bad));
        assert!(
            matches!(refusal(&edited), RecordError::Invalid { path, .. } if path == "provenance.cost_usd"),
            "cost {bad:?}"
        );
    }

    /// Line numbers are 1-based with start no greater than end.
    #[test]
    fn lines_must_be_one_based_and_ordered(value in arb_source(), start in 2_u32..1000) {
        let end = start - 1;
        let edited = replaced(&value, "lines", json!({"start": start, "end": end}));
        assert!(matches!(refusal(&edited), RecordError::Invalid { path, .. } if path == "lines"));
        let zero = replaced(&value, "lines", json!({"start": 0, "end": end}));
        assert!(matches!(refusal(&zero), RecordError::Invalid { path, .. } if path == "lines"));
    }

    /// The identifier rule holds for an identifier at any record kind.
    #[test]
    fn an_identifier_that_breaks_its_rule_is_refused(value in arb_source(), bad in "[-_.][a-z]{0,5}|[a-z]{65,70}") {
        let edited = replaced(&value, "id", json!(bad));
        assert!(matches!(refusal(&edited), RecordError::Invalid { path, .. } if path == "id"));
    }
}

#[test]
fn an_approved_claim_status_is_refused_because_the_prototype_has_no_approval() {
    let claim = fixture_value("claim-full-rejects");
    let edited = replaced(&claim, "status", json!("approved"));
    match refusal(&edited) {
        RecordError::WrongValue {
            path,
            found,
            allowed,
        } => {
            assert_eq!(path, "status");
            assert_eq!(found, "approved");
            assert_eq!(allowed, ["proposed", "observed", "corroborated"]);
        }
        other => panic!("expected a refused status, got {other:?}"),
    }
}

#[test]
fn a_model_cost_has_exactly_one_spelling() {
    let claim = fixture_value("claim-full-rejects");
    let cases: [(Value, bool); 9] = [
        (json!("0.012345"), true),
        (json!("0.0123456"), false),
        (json!("-0.012345"), false),
        (json!("0.5"), false),
        (json!("1"), false),
        (json!("1e-6"), false),
        (json!("00.000001"), false),
        (json!(0.5), false),
        (json!("18446744073709.551616"), false),
    ];
    for (cost, accepted) in cases {
        let edited = replaced(&claim, "provenance.cost_usd", cost.clone());
        let result = parse(&edited);
        assert_eq!(result.is_ok(), accepted, "cost {cost}: {result:?}");
        if !accepted {
            assert!(
                matches!(
                    result,
                    Err(RecordError::Invalid { ref path, .. } | RecordError::WrongType { ref path, .. })
                        if path == "provenance.cost_usd"
                ),
                "cost {cost} must be refused at provenance.cost_usd: {result:?}"
            );
        }
    }
}

#[test]
fn a_result_names_only_the_prototype_vocabularies() {
    let result = fixture_value("result-full-enqueue-r1");
    assert!(matches!(
        refusal(&replaced(&result, "artifact", json!("trace"))),
        RecordError::WrongValue { path, .. } if path == "artifact"
    ));
    assert!(matches!(
        refusal(&replaced(&result, "method", json!("source"))),
        RecordError::WrongValue { path, .. } if path == "method"
    ));
}

#[test]
fn an_expectation_is_exactly_one_of_returns_or_raises() {
    let check = fixture_value("check-full-enqueue");
    let both = replaced(
        &check,
        "body.steps.0.expect",
        json!({"returns": 1, "raises": "A.B"}),
    );
    assert!(matches!(
        refusal(&both),
        RecordError::Invalid { path, .. } if path == "body.steps.0.expect"
    ));
    let neither = replaced(&check, "body.steps.0.expect", json!({}));
    assert!(matches!(
        refusal(&neither),
        RecordError::Invalid { path, .. } if path == "body.steps.0.expect"
    ));
}

#[test]
fn a_digest_must_be_lowercase_hex_of_the_full_length() {
    let source = fixture_value("source-spec-capacity");
    let upper = replaced(
        &source,
        "content_digest",
        json!("36FE440545C1A96E3552684E5F33DC13C96A12F2C3C296A762D17CC64661BA5B"),
    );
    assert!(matches!(
        refusal(&upper),
        RecordError::Invalid { path, .. } if path == "content_digest"
    ));
    let short = replaced(&source, "content_digest", json!("36fe44"));
    assert!(matches!(
        refusal(&short),
        RecordError::Invalid { path, .. } if path == "content_digest"
    ));
}

#[test]
fn a_path_and_a_revision_and_a_symbol_must_meet_their_rules() {
    let source = fixture_value("source-spec-capacity");
    for bad in [
        "/docs/spec.md",
        "docs//spec.md",
        "docs/../spec.md",
        "docs\\spec.md",
        "docs/spec.md/",
    ] {
        assert!(
            matches!(
                refusal(&replaced(&source, "path", json!(bad))),
                RecordError::Invalid { path, .. } if path == "path"
            ),
            "{bad} must be refused"
        );
    }
    let claim = fixture_value("claim-full-rejects");
    assert!(matches!(
        refusal(&replaced(&claim, "revision", json!("246B8B2F94F7004707A42582B1560EBA41178EA7"))),
        RecordError::Invalid { path, .. } if path == "revision"
    ));
    assert!(matches!(
        refusal(&replaced(&claim, "subject", json!("waiting_queue..enqueue"))),
        RecordError::Invalid { path, .. } if path == "subject"
    ));
}

#[test]
fn a_fixture_record_with_each_required_field_missing_is_refused_at_that_field() {
    for name in [
        "claim-full-rejects",
        "check-full-enqueue",
        "result-full-enqueue-r1",
    ] {
        let value = fixture_value(name);
        for field in value.as_object().expect("an object").keys() {
            if field == "type" {
                continue;
            }
            let edited = support::without_key(&value, std::slice::from_ref(field));
            assert!(
                matches!(refusal(&edited), RecordError::MissingField { path } if path == *field),
                "{name} without {field}"
            );
        }
    }
}

fn fixture_value(id: &str) -> Value {
    fixture_values()
        .into_iter()
        .find(|value| value["id"] == id)
        .unwrap_or_else(|| panic!("no fixture record {id}"))
}
