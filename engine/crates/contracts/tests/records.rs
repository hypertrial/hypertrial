//! Validation of single records: accept and reject cases for each record kind, canonical bytes and digests.

mod common;

use common::{at_mut, fixture_values, value_of, with, without};
use hypertrial_contracts::{Basis, ClaimStatus, Digest, Record, RecordError, Revision};
use serde_json::{Value, json};

fn parse(value: &Value) -> Result<Record, RecordError> {
    Record::from_value(value)
}

fn invalid_at(path: &str) -> RecordError {
    RecordError::Invalid {
        path: path.to_owned(),
        reason: "",
    }
}

/// The field path an error names, if it names one.
fn path_of(error: &RecordError) -> Option<&str> {
    match error {
        RecordError::MissingField { path }
        | RecordError::UnknownField { path }
        | RecordError::WrongType { path, .. }
        | RecordError::WrongValue { path, .. }
        | RecordError::Invalid { path, .. } => Some(path),
        _ => None,
    }
}

/// Asserts that a record is refused with the same kind of error at the same path. Reason texts are not compared,
/// so wording can change without touching these tests.
fn assert_error(result: Result<Record, RecordError>, expected: &RecordError) {
    let error = result.expect_err("the record must be refused");
    let same_kind = std::mem::discriminant(&error) == std::mem::discriminant(expected);
    assert!(
        same_kind && path_of(&error) == path_of(expected),
        "expected {expected:?}, got {error:?}"
    );
}

fn missing(path: &str) -> RecordError {
    RecordError::MissingField {
        path: path.to_owned(),
    }
}

fn wrong_type_at(path: &str) -> RecordError {
    RecordError::WrongType {
        path: path.to_owned(),
        expected: "",
    }
}

fn unknown(path: &str) -> RecordError {
    RecordError::UnknownField {
        path: path.to_owned(),
    }
}

#[test]
fn every_fixture_record_is_accepted_and_round_trips() {
    for value in fixture_values() {
        let record = parse(&value).expect("accepted");
        let bytes = record.canonical_bytes().expect("serializes");
        let text = std::str::from_utf8(&bytes).expect("canonical bytes are UTF-8");
        let again = Record::from_json(text).expect("canonical bytes parse back");
        assert_eq!(again, record, "round trip of {}", record.id());
        assert_eq!(again.canonical_bytes().expect("serializes"), bytes);
    }
}

#[test]
fn record_kind_is_the_type_field() {
    let expected = [
        ("claim-full-rejects", "claim"),
        ("assumption-single-thread", "assumption"),
        ("source-queue-enqueue", "source"),
        ("obligation-size-unchanged", "obligation"),
        ("check-full-enqueue", "check"),
        ("result-full-enqueue-r1", "result"),
        ("edge-full-depends-bounded", "depends_on"),
        ("edge-full-rests-single-thread", "rests_on"),
        ("edge-full-cites-spec", "cites"),
        ("edge-full-derives-size", "derives"),
        ("edge-check-discharges-size", "discharges"),
        ("edge-result-evidences-check", "evidences"),
    ];
    for (id, wire) in expected {
        let record = parse(&value_of(id)).expect("accepted");
        assert_eq!(record.wire_type(), wire, "{id}");
        assert_eq!(record.id().as_str(), id);
    }
}

#[test]
fn unknown_type_is_refused() {
    let value = with(value_of("claim-full-rejects"), "type", json!("claims"));
    assert_eq!(
        parse(&value),
        Err(RecordError::UnknownType {
            found: "claims".to_owned()
        })
    );
}

#[test]
fn missing_or_non_string_type_is_refused() {
    assert_error(
        parse(&without(value_of("source-spec-capacity"), "type")),
        &missing("type"),
    );
    let value = with(value_of("source-spec-capacity"), "type", json!(3));
    assert_error(
        parse(&value),
        &RecordError::WrongType {
            path: "type".to_owned(),
            expected: "a string",
        },
    );
}

#[test]
fn a_record_must_be_a_json_object() {
    assert_eq!(parse(&json!([1, 2])), Err(RecordError::NotAnObject));
}

#[test]
fn duplicate_keys_are_refused_in_text() {
    let text = r#"{"type":"source","type":"source"}"#;
    assert!(matches!(
        Record::from_json(text),
        Err(RecordError::InvalidJson { .. })
    ));
}

#[test]
fn unknown_fields_are_refused_at_every_level() {
    assert_error(
        parse(&with(value_of("claim-full-rejects"), "extra", json!(1))),
        &unknown("extra"),
    );
    let mut value = value_of("claim-full-rejects");
    at_mut(&mut value, &["statement"])["extra"] = json!("x");
    assert_error(parse(&value), &unknown("statement.extra"));
    let mut value = value_of("check-full-enqueue");
    at_mut(&mut value, &["body", "steps", "0", "call"])["extra"] = json!("x");
    assert_error(parse(&value), &unknown("body.steps.0.call.extra"));
    let mut value = value_of("claim-full-rejects");
    at_mut(&mut value, &["provenance"])["extra"] = json!("x");
    assert_error(parse(&value), &unknown("provenance.extra"));
}

#[test]
fn only_claims_assumptions_and_obligations_carry_a_sentence() {
    assert_error(
        parse(&with(
            value_of("source-spec-capacity"),
            "sentence",
            json!("anything."),
        )),
        &unknown("sentence"),
    );
    assert_error(
        parse(&with(
            value_of("result-full-enqueue-r1"),
            "sentence",
            json!("x."),
        )),
        &unknown("sentence"),
    );
    assert_error(
        parse(&with(
            value_of("edge-full-cites-spec"),
            "sentence",
            json!("x."),
        )),
        &unknown("sentence"),
    );
}

#[test]
fn every_common_field_is_required() {
    for field in ["id", "revision", "provenance"] {
        assert_error(
            parse(&without(value_of("source-spec-capacity"), field)),
            &missing(field),
        );
    }
}

#[test]
fn a_claim_cannot_be_read_without_a_basis() {
    assert_error(
        parse(&without(value_of("claim-full-rejects"), "basis")),
        &missing("basis"),
    );
    let value = with(value_of("claim-full-rejects"), "basis", json!("guessed"));
    assert_error(
        parse(&value),
        &RecordError::WrongValue {
            path: "basis".to_owned(),
            found: "guessed".to_owned(),
            allowed: Basis::WIRE_VALUES,
        },
    );
}

#[test]
fn a_claim_status_is_observed_or_corroborated_only() {
    for status in ["observed", "corroborated"] {
        let value = with(value_of("claim-full-rejects"), "status", json!(status));
        assert!(parse(&value).is_ok(), "{status} is accepted");
    }
    let value = with(value_of("claim-full-rejects"), "status", json!("approved"));
    assert_error(
        parse(&value),
        &RecordError::WrongValue {
            path: "status".to_owned(),
            found: "approved".to_owned(),
            allowed: ClaimStatus::WIRE_VALUES,
        },
    );
}

#[test]
fn provenance_is_engine_or_a_model_object() {
    assert!(
        parse(&with(
            value_of("source-spec-capacity"),
            "provenance",
            json!("engine")
        ))
        .is_ok()
    );
    assert_error(
        parse(&with(
            value_of("source-spec-capacity"),
            "provenance",
            json!("human"),
        )),
        &RecordError::WrongValue {
            path: "provenance".to_owned(),
            found: "human".to_owned(),
            allowed: &["engine"],
        },
    );
    let mut value = value_of("claim-full-rejects");
    at_mut(&mut value, &["provenance"])
        .as_object_mut()
        .expect("object")
        .remove("cost_usd");
    assert_error(parse(&value), &missing("provenance.cost_usd"));
}

#[test]
fn cost_is_a_six_digit_decimal_string() {
    for cost in ["0.012345", "0.000000", "10.500000"] {
        let mut value = value_of("claim-full-rejects");
        at_mut(&mut value, &["provenance", "cost_usd"]).clone_from(&json!(cost));
        assert!(parse(&value).is_ok(), "{cost} is accepted");
    }
    for cost in [
        json!(0.012345),
        json!("0.01"),
        json!("0.0123456"),
        json!("-0.000001"),
    ] {
        let mut value = value_of("claim-full-rejects");
        at_mut(&mut value, &["provenance", "cost_usd"]).clone_from(&cost);
        assert!(parse(&value).is_err(), "{cost} is refused");
    }
}

#[test]
fn a_statement_subject_must_equal_the_claim_subject() {
    let mut value = value_of("claim-full-rejects");
    at_mut(&mut value, &["statement", "subject"])
        .clone_from(&json!("waiting_queue.WaitingQueue.dequeue"));
    assert_error(parse(&value), &invalid_at("statement.subject"));
}

#[test]
fn values_must_meet_their_rules() {
    let cases: Vec<(&str, &str, Value, &str)> = vec![
        ("claim-full-rejects", "id", json!("bad id"), "id"),
        (
            "claim-full-rejects",
            "revision",
            json!("ABCDEF"),
            "revision",
        ),
        (
            "claim-full-rejects",
            "subject",
            json!("1abc.def"),
            "subject",
        ),
        ("claim-full-rejects", "subject", json!("a..b"), "subject"),
        ("source-spec-capacity", "path", json!("../secret"), "path"),
        ("source-spec-capacity", "path", json!("/etc/passwd"), "path"),
        (
            "source-spec-capacity",
            "content_digest",
            json!("ABC"),
            "content_digest",
        ),
        (
            "source-spec-capacity",
            "lines",
            json!({"start": 0, "end": 3}),
            "lines",
        ),
        (
            "source-spec-capacity",
            "lines",
            json!({"start": 4, "end": 3}),
            "lines",
        ),
    ];
    for (id, field, new, path) in cases {
        let value = with(value_of(id), field, new);
        assert_error(parse(&value), &invalid_at(path));
    }
    // Text rules: no final full stop, no surrounding space, not empty.
    for condition in ["the queue is full.", " the queue is full", ""] {
        let mut value = value_of("claim-full-rejects");
        at_mut(&mut value, &["statement", "condition"]).clone_from(&json!(condition));
        assert_error(parse(&value), &invalid_at("statement.condition"));
    }
}

#[test]
fn lines_are_integers() {
    let mut value = value_of("source-spec-capacity");
    at_mut(&mut value, &["lines", "start"]).clone_from(&json!(3.5));
    assert_error(parse(&value), &wrong_type_at("lines.start"));
}

#[test]
fn a_source_role_and_check_method_are_closed_vocabularies() {
    let value = with(value_of("source-spec-capacity"), "role", json!("spec"));
    assert!(matches!(parse(&value), Err(RecordError::WrongValue { .. })));
    let value = with(value_of("check-full-enqueue"), "method", json!("binary"));
    assert!(matches!(parse(&value), Err(RecordError::WrongValue { .. })));
}

#[test]
fn a_check_needs_a_body_a_failing_control_and_a_witness() {
    assert_error(
        parse(&without(value_of("check-full-enqueue"), "witness")),
        &missing("witness"),
    );
    assert_error(
        parse(&without(value_of("check-full-enqueue"), "failing_control")),
        &missing("failing_control"),
    );
    let value = with(value_of("check-full-enqueue"), "body", json!({"steps": []}));
    assert_error(parse(&value), &invalid_at("body"));
}

#[test]
fn a_step_expects_exactly_one_of_returns_or_raises() {
    let mut value = value_of("check-full-enqueue");
    at_mut(&mut value, &["body", "steps", "1", "expect"])
        .clone_from(&json!({"returns": 1, "raises": "x.Y"}));
    assert_error(parse(&value), &invalid_at("body.steps.1.expect"));
    let mut value = value_of("check-full-enqueue");
    at_mut(&mut value, &["body", "steps", "1", "expect"]).clone_from(&json!({}));
    assert_error(parse(&value), &invalid_at("body.steps.1.expect"));
}

#[test]
fn scalars_are_null_booleans_safe_integers_or_strings() {
    let mut value = value_of("check-full-enqueue");
    at_mut(&mut value, &["body", "steps", "1", "call", "args"]).clone_from(&json!([1.5]));
    assert!(matches!(parse(&value), Err(RecordError::WrongType { .. })));
    let mut value = value_of("check-full-enqueue");
    at_mut(&mut value, &["body", "steps", "1", "call", "args"]).clone_from(&json!([[1.5]]));
    assert!(matches!(parse(&value), Err(RecordError::WrongType { .. })));
    let mut value = value_of("check-full-enqueue");
    at_mut(&mut value, &["body", "steps", "1", "call", "args"]).clone_from(&json!([{"k": 1.5}]));
    assert!(matches!(parse(&value), Err(RecordError::WrongType { .. })));
    let mut value = value_of("check-full-enqueue");
    at_mut(&mut value, &["body", "steps", "1", "call", "args"])
        .clone_from(&json!([9_007_199_254_740_992_i64]));
    assert_error(parse(&value), &invalid_at("body.steps.1.call.args.0"));
    let mut value = value_of("check-full-enqueue");
    at_mut(&mut value, &["body", "steps", "1", "call", "args"])
        .clone_from(&json!([null, true, -3, "s"]));
    assert!(parse(&value).is_ok());
}

#[test]
fn a_result_names_only_the_prototype_vocabularies() {
    let value = with(
        value_of("result-full-enqueue-r1"),
        "outcome",
        json!("stopped"),
    );
    assert!(matches!(parse(&value), Err(RecordError::WrongValue { .. })));
    let value = with(
        value_of("result-full-enqueue-r1"),
        "artifact",
        json!("binary"),
    );
    assert!(matches!(parse(&value), Err(RecordError::WrongValue { .. })));
    // The v1 correspondence vocabulary and a control outcome outside the brief's vocabulary.
    let value = with(
        value_of("result-full-enqueue-r1"),
        "correspondence",
        json!("mapped"),
    );
    assert!(matches!(parse(&value), Err(RecordError::WrongValue { .. })));
    let value = with(
        value_of("result-full-enqueue-r1"),
        "control_outcome",
        json!("stopped"),
    );
    assert!(matches!(parse(&value), Err(RecordError::WrongValue { .. })));
    // Freshness is derived, not stored, so a stored freshness is an unknown field.
    let value = with(
        value_of("result-full-enqueue-r1"),
        "freshness",
        json!("current"),
    );
    assert_error(parse(&value), &unknown("freshness"));
}

#[test]
fn coverage_lists_are_distinct_and_disjoint() {
    let mut value = value_of("result-full-enqueue-r1");
    at_mut(&mut value, &["coverage", "gaps"])
        .clone_from(&json!(["waiting_queue.WaitingQueue.enqueue"]));
    assert_error(parse(&value), &invalid_at("coverage"));
    let mut value = value_of("result-full-enqueue-r1");
    at_mut(&mut value, &["coverage", "reached"]).clone_from(&json!([
        "waiting_queue.WaitingQueue.enqueue",
        "waiting_queue.WaitingQueue.enqueue"
    ]));
    assert_error(parse(&value), &invalid_at("coverage"));
}

#[test]
fn an_edge_names_exactly_from_and_to() {
    assert_error(
        parse(&without(value_of("edge-full-depends-bounded"), "to")),
        &missing("to"),
    );
    assert_error(
        parse(&with(
            value_of("edge-full-depends-bounded"),
            "weight",
            json!(1),
        )),
        &unknown("weight"),
    );
}

#[test]
fn stored_sentences_must_regenerate_exactly() {
    let good = "waiting_queue.WaitingQueue.enqueue: when the queue is full, enqueue rejects the new item and leaves the size unchanged.";
    let tampered = [
        good.replace("full", "empty"),
        good.trim_end_matches('.').to_owned(),
        good.replacen(':', " -", 1),
        format!("{good} "),
        good.to_uppercase(),
    ];
    for sentence in tampered {
        let value = with(value_of("claim-full-rejects"), "sentence", json!(sentence));
        assert!(
            matches!(parse(&value), Err(RecordError::SentenceMismatch { .. })),
            "{sentence:?} must be refused"
        );
    }
    let claim = parse(&value_of("claim-full-rejects")).expect("accepted");
    let Record::Claim(claim) = claim else {
        panic!("the fixture claim is a claim");
    };
    assert_eq!(claim.sentence().as_str(), good);
    assert_eq!(claim.basis(), Basis::Stated);
    assert_eq!(claim.status(), ClaimStatus::Observed);
}

#[test]
fn a_revision_must_be_a_full_commit_id() {
    assert!(Revision::new("246b8b2f94f7004707a42582b1560eba41178ea7").is_ok());
    assert!(Revision::new("246b8b2").is_err());
}

#[test]
fn digest_is_stable_under_field_reordering() {
    let ordered = r#"{"type":"source","id":"source-spec-capacity","revision":"246b8b2f94f7004707a42582b1560eba41178ea7","provenance":"engine","path":"docs/spec.md","lines":{"start":3,"end":5},"role":"doc","content_digest":"36fe440545c1a96e3552684e5f33dc13c96a12f2c3c296a762d17cc64661ba5b"}"#;
    let reordered = r#"{
        "content_digest": "36fe440545c1a96e3552684e5f33dc13c96a12f2c3c296a762d17cc64661ba5b",
        "role": "doc",
        "lines": {"end": 5, "start": 3},
        "path": "docs/spec.md",
        "provenance": "engine",
        "revision": "246b8b2f94f7004707a42582b1560eba41178ea7",
        "id": "source-spec-capacity",
        "type": "source"
    }"#;
    let a = Record::from_json(ordered).expect("accepted");
    let b = Record::from_json(reordered).expect("accepted");
    assert_eq!(a, b);
    assert_eq!(a.digest().expect("digest"), b.digest().expect("digest"));
}

#[test]
fn digest_changes_when_the_record_changes() {
    let base = parse(&value_of("source-spec-capacity")).expect("accepted");
    let changed = parse(&with(
        value_of("source-spec-capacity"),
        "role",
        json!("test"),
    ))
    .expect("accepted");
    assert_ne!(
        base.digest().expect("digest"),
        changed.digest().expect("digest")
    );
}

#[test]
fn digest_is_the_sha256_of_the_canonical_bytes() {
    let record = parse(&value_of("source-spec-capacity")).expect("accepted");
    let bytes = record.canonical_bytes().expect("serializes");
    assert_eq!(record.digest().expect("digest"), Digest::of_bytes(&bytes));
}

/// The digest of every fixture record, pinned. A change to canonical form, to a field's meaning, or to the fixture
/// changes these, and every digest stored anywhere changes with them.
const PINNED_DIGESTS: [(&str, &str); 15] = [
    (
        "claim-full-rejects",
        "02f291ae5af1ce614c8a65c3c0497fec8bd436518df3a46788510c49ebe7a952",
    ),
    (
        "claim-size-bounded",
        "076faa141a1cd381b8277d0b4c163c9b36ef07daea42e4187fe709cd78a79076",
    ),
    (
        "assumption-single-thread",
        "b01bcceb3d8e9e6ba6858e2f4be22be34deb15bcf39bb1ebdbd881e067636b82",
    ),
    (
        "obligation-size-unchanged",
        "e3dfd78a041bdbc3b785ceb2655c1ac10de58433122767ce1467faf0932fb131",
    ),
    (
        "source-queue-enqueue",
        "f74bc46786fad379b974ec33d9bfbf82024338ff5ecaee01696bf388b0748a3c",
    ),
    (
        "source-spec-capacity",
        "8732ca69e24bdfff26d213d4a63ccacb34e5636f90cc874bca8e78ee6407e5ec",
    ),
    (
        "check-full-enqueue",
        "12a3d647cf185e0f4507805f0e5f03b6161ec77ca4bbe41138c0b06fb74e51f7",
    ),
    (
        "result-full-enqueue-r1",
        "fd23218f1cae053a25c29eb0ec963903adffde29d4799dd48f89c3dfa84516d7",
    ),
    (
        "edge-full-depends-bounded",
        "80f401a7123da2d3b232b927bd07a946299c18f292973443351da6bb5d30f0bc",
    ),
    (
        "edge-full-rests-single-thread",
        "e85fdbe2d80d8de1f0b4d2f69d8f7ad51d8ea046ccca0695ca3e5d92be90e836",
    ),
    (
        "edge-full-cites-spec",
        "0a8c5c717f717f0afdbd9428f304f78c0ee1fce6fa39466294dce03d83e27691",
    ),
    (
        "edge-bounded-cites-code",
        "71bbb502b80915865a92d07b746142f881d65507ae0606f805a97337caaefa5a",
    ),
    (
        "edge-full-derives-size",
        "f556959e78b01205342d1ee638503e3505eac915cf9680f090fb92ad1d22d9b7",
    ),
    (
        "edge-check-discharges-size",
        "fe908417f0f94d3965ef3df0ee55df9bec11ffb0bbf2af41c89e3c3e73cd9908",
    ),
    (
        "edge-result-evidences-check",
        "034dfd73ca234b3e97e33df1d3484689b1956067668d5a7d5fc84ab8fa792daa",
    ),
];

#[test]
fn the_fixture_digests_are_pinned() {
    for (id, pinned) in PINNED_DIGESTS {
        let record = parse(&value_of(id)).expect("accepted");
        assert_eq!(
            record.digest().expect("digest").to_string(),
            pinned,
            "digest of {id}"
        );
    }
}

#[test]
fn the_canonical_bytes_of_a_source_are_pinned() {
    // The exact bytes, not only the digest, for one record, so a change to canonical form is readable in a diff.
    let record = parse(&value_of("source-spec-capacity")).expect("accepted");
    let bytes = record.canonical_bytes().expect("serializes");
    assert_eq!(
        std::str::from_utf8(&bytes).expect("UTF-8"),
        r#"{"content_digest":"36fe440545c1a96e3552684e5f33dc13c96a12f2c3c296a762d17cc64661ba5b","id":"source-spec-capacity","lines":{"end":5,"start":3},"path":"docs/spec.md","provenance":"engine","revision":"246b8b2f94f7004707a42582b1560eba41178ea7","role":"doc","type":"source"}"#
    );
}

#[test]
fn coverage_lists_must_be_sorted_and_are_not_reordered() {
    // The brief stores sets as sorted lists. Unsorted input is refused, not silently sorted, so a stored record has
    // one canonical form.
    let mut value = value_of("result-full-enqueue-r1");
    at_mut(&mut value, &["coverage", "reached"]).clone_from(&json!([
        "waiting_queue.WaitingQueue.zeta",
        "waiting_queue.WaitingQueue.alpha"
    ]));
    assert_error(parse(&value), &invalid_at("coverage"));
}

#[test]
fn a_proposed_claim_is_accepted_with_no_result_of_its_own() {
    // `proposed` is the first status: a claim put forward and not yet observed or corroborated.
    let value = with(value_of("claim-full-rejects"), "status", json!("proposed"));
    assert!(parse(&value).is_ok());
}
