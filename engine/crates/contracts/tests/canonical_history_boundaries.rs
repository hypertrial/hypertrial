//! Offline checks of ambiguous field spellings and exact sentence evidence.

mod common;

use hypertrial_contracts::{Record, RecordError};
use serde_json::Value;

#[test]
fn escaped_duplicate_type_is_refused_for_every_record_kind_in_both_orders() {
    let records = common::fixture_values();
    let mut tested = 0;
    for value in records {
        let kind = value["type"].as_str().expect("fixture type");
        let text = serde_json::to_string(&value).expect("serialize fixture");
        let type_key = format!("\"type\":\"{kind}\"");
        assert!(text.contains(&type_key), "fixture {kind} has type field");
        for fields in [
            format!(r#""type":"{kind}","\u0074ype":"{kind}""#),
            format!(r#""\u0074ype":"{kind}","type":"{kind}""#),
        ] {
            let ambiguous = text.replacen(&type_key, &fields, 1);
            assert!(
                matches!(
                    Record::from_json(&ambiguous),
                    Err(RecordError::InvalidJson { .. })
                ),
                "escaped duplicate type accepted for {kind}: {ambiguous}"
            );
        }
        tested += 1;
    }
    assert!(tested >= 13, "expected fixtures for nodes and edges");
}

#[test]
fn escaped_duplicate_nested_provenance_fields_are_refused() {
    let claim = common::value_of("claim-full-rejects");
    let text = serde_json::to_string(&claim).expect("serialize claim");
    let key = r#""prompt_version":"claim-v1""#;
    assert!(text.contains(key));
    for replacement in [
        r#""prompt_version":"claim-v1","prompt_\u0076ersion":"forged""#,
        r#""prompt_\u0076ersion":"forged","prompt_version":"claim-v1""#,
    ] {
        let ambiguous = text.replacen(key, replacement, 1);
        assert!(matches!(
            Record::from_json(&ambiguous),
            Err(RecordError::InvalidJson { .. })
        ));
    }
}

#[test]
fn changed_statement_needs_an_exactly_matching_sentence() {
    let original = common::value_of("claim-full-rejects");
    let record = Record::from_value(&original).expect("fixture is valid");
    let mut changed = original;
    changed["statement"]["guarantee"] = Value::String("enqueue accepts the new item".into());
    assert!(
        Record::from_value(&changed).is_err(),
        "stale sentence accepted"
    );
    assert_eq!(
        Record::from_json(std::str::from_utf8(&record.canonical_bytes().unwrap()).unwrap())
            .unwrap(),
        record
    );
}
