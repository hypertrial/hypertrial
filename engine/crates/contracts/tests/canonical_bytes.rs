//! Canonical bytes (RFC 8785) and digests, through the public API. Generated records must round-trip through their
//! canonical bytes; key order and whitespace must not reach the bytes; every editable field must reach the digest; and
//! the RFC's string and number rules must hold for values a record can carry.

mod support;

use hypertrial_contracts::{Digest, Record, RecordError};
use proptest::prelude::*;
use serde_json_canonicalizer::pipe;
use support::{
    arb_record, canonical_text, check_text, dotted, fixture_values, leaves, parse, perturb,
    scrambled,
};

/// The witness argument of a check built from `args`, which must be a valid record.
fn witness_arg(args: &str) -> Result<Record, RecordError> {
    Record::from_json(&check_text(args))
}

proptest! {
    /// Canonical bytes are valid JSON for the same record: parsing them back gives an equal record with the same bytes.
    #[test]
    fn canonical_bytes_round_trip_to_the_same_record(value in arb_record()) {
        let record = parse(&value).expect("generated records are valid");
        let bytes = record.canonical_bytes().expect("records serialize");
        let text = String::from_utf8(bytes.clone()).expect("UTF-8");
        let reparsed = Record::from_json(&text).expect("canonical bytes are a valid record");
        prop_assert_eq!(&reparsed, &record);
        prop_assert_eq!(reparsed.canonical_bytes().expect("records serialize"), bytes);
    }

    /// Key order and insignificant whitespace in the input never reach the canonical bytes or the digest.
    #[test]
    fn key_order_and_whitespace_do_not_change_the_bytes_or_the_digest(
        value in arb_record(),
        seed in any::<u64>(),
    ) {
        let record = parse(&value).expect("generated records are valid");
        let text = scrambled(&value, seed, None);
        let from_text = Record::from_json(&text).expect("a scrambled record is valid");
        prop_assert_eq!(&from_text, &record);
        prop_assert_eq!(canonical_text(&from_text), canonical_text(&record));
        prop_assert_eq!(
            from_text.digest().expect("digest"),
            record.digest().expect("digest")
        );
    }

    /// The canonical form is a fixed point of the RFC canonicalizer.
    #[test]
    fn canonical_bytes_are_a_fixed_point_of_the_rfc_canonicalizer(value in arb_record()) {
        let record = parse(&value).expect("generated records are valid");
        let bytes = canonical_text(&record);
        prop_assert_eq!(pipe(&bytes).expect("canonical bytes are JSON"), bytes);
    }

    /// A record's canonical bytes are exactly the RFC 8785 form of its serde serialization, for every kind, including
    /// strings with controls, quotes and non-ASCII characters.
    #[test]
    fn canonical_bytes_are_the_rfc_form_of_the_record_serialization(value in arb_record()) {
        let record = parse(&value).expect("generated records are valid");
        let serde_form = serde_json::to_string(&record).expect("records serialize");
        let rfc_form = pipe(&serde_form).expect("serialized records are JSON");
        prop_assert_eq!(record.canonical_bytes().expect("records serialize"), rfc_form.into_bytes());
    }

    /// Changing any one editable field of a generated record changes its digest. The edit must itself be a valid
    /// record, so every perturbed record parses.
    #[test]
    fn digest_changes_when_one_generated_field_changes(value in arb_record(), pick in any::<usize>()) {
        let paths = leaves(&value);
        prop_assume!(!paths.is_empty());
        let path = &paths[pick % paths.len()];
        if let Some(edited) = perturb(&value, path) {
            let before = parse(&value).expect("generated records are valid").digest().expect("digest");
            let edited_record = parse(&edited)
                .unwrap_or_else(|error| panic!("edit at {} must stay valid: {error}", dotted(path)));
            let after = edited_record.digest().expect("digest");
            prop_assert_ne!(before, after, "edit at {}", dotted(path));
        }
    }
}

#[test]
fn every_editable_field_of_the_fixture_changes_the_digest() {
    let mut edited_fields = 0;
    for value in fixture_values() {
        let digest: Digest = parse(&value).expect("fixture").digest().expect("digest");
        for path in leaves(&value) {
            let Some(edited) = perturb(&value, &path) else {
                continue;
            };
            let record = parse(&edited).unwrap_or_else(|error| {
                panic!("edit at {} must stay valid: {error}", dotted(&path))
            });
            assert_ne!(
                record.digest().expect("digest"),
                digest,
                "edit at {}",
                dotted(&path)
            );
            edited_fields += 1;
        }
    }
    // The check must not pass vacuously: the fixture has far more editable leaves than this.
    assert!(
        edited_fields > 100,
        "only {edited_fields} fields were edited"
    );
}

#[test]
fn control_characters_non_ascii_and_the_solidus_serialize_as_rfc_8785_requires() {
    // RFC 8785 section 3.2.2.2: quotation mark and backslash are escaped, the short forms \b \t \n \f \r are used, and
    // other controls below U+0020 use \u00xx in lowercase hex. Nothing else is escaped, so DEL, U+0080, U+2028, the
    // solidus and astral characters appear as they are.
    let raw = "\u{0}\u{8}\t\n\u{c}\r\u{1f}\"\\/\u{7f}\u{80}\u{2028}\u{1F600}";
    let json_arg = serde_json::to_string(raw).expect("a string serializes");
    let record = witness_arg(&json_arg).expect("a string is a scalar argument");
    let expected = "\"\\u0000\\b\\t\\n\\f\\r\\u001f\\\"\\\\/\u{7f}\u{80}\u{2028}\u{1F600}\"";
    assert!(
        canonical_text(&record).contains(&format!("\"args\":[{expected}]")),
        "{}",
        canonical_text(&record)
    );
}

#[test]
fn escaped_and_raw_spellings_of_one_string_share_bytes_and_digest() {
    let escaped = witness_arg(r#""caf\u00e9 \/ \ud83d\ude00 \u0041""#).expect("valid");
    let raw = witness_arg(r#""café / 😀 A""#).expect("valid");
    assert_eq!(canonical_text(&escaped), canonical_text(&raw));
    assert_eq!(
        escaped.digest().expect("digest"),
        raw.digest().expect("digest")
    );
}

#[test]
fn integers_at_the_safe_boundary_are_written_exactly() {
    for (spelling, canonical) in [
        ("9007199254740991", "9007199254740991"),
        ("-9007199254740991", "-9007199254740991"),
        ("0", "0"),
    ] {
        let record = witness_arg(spelling).unwrap_or_else(|error| panic!("{spelling}: {error}"));
        assert!(
            canonical_text(&record).contains(&format!("\"args\":[{canonical}]")),
            "{spelling} must canonicalize to {canonical}"
        );
    }
}

#[test]
fn negative_zero_is_the_integer_zero() {
    let negative = witness_arg("-0").expect("-0 is the integer 0");
    let zero = witness_arg("0").expect("0 is an integer");
    assert_eq!(negative, zero);
    assert_eq!(
        negative.digest().expect("digest"),
        zero.digest().expect("digest")
    );
}

#[test]
fn integers_outside_the_safe_range_are_refused_at_their_argument() {
    for spelling in [
        "9007199254740992",
        "-9007199254740992",
        "-9223372036854775808",
        "9223372036854775808",
        "18446744073709551615",
    ] {
        let error = witness_arg(spelling).expect_err(spelling);
        let (RecordError::Invalid { path, .. } | RecordError::WrongType { path, .. }) = &error
        else {
            panic!("{spelling}: expected a refusal at the argument, got {error:?}");
        };
        assert_eq!(path, "witness.steps.0.call.args.0", "{spelling}");
    }
}

#[test]
fn number_spellings_that_are_not_integers_are_refused() {
    // Floats do not occur in records. Each spelling below is a float, a leading zero, or not JSON at all.
    for spelling in [
        "1.0", "1e0", "1E0", "0.0", "-0.0", "2.5e1", "1e400", "01", "+1", "NaN",
    ] {
        assert!(witness_arg(spelling).is_err(), "{spelling} must be refused");
    }
    assert!(matches!(
        witness_arg("1.0"),
        Err(RecordError::WrongType { path, .. }) if path == "witness.steps.0.call.args.0"
    ));
    assert!(matches!(
        witness_arg("1e400"),
        Err(RecordError::InvalidJson { .. })
    ));
}

#[test]
fn a_fixture_record_has_one_canonical_form_however_it_is_spelled() {
    for value in fixture_values() {
        let record = parse(&value).expect("fixture");
        let text = scrambled(&value, 0x5eed, None);
        let spelled = Record::from_json(&text).expect("a spelling of a valid record");
        assert_eq!(
            canonical_text(&spelled),
            canonical_text(&record),
            "{}",
            record.id()
        );
    }
}
