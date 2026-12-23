//! Untrusted input. No text, byte sequence or edited record may panic the parser. Every refusal is a typed error at
//! the place that broke, and every accepted input is a record whose canonical bytes parse back to the same record.

mod support;

use hypertrial_contracts::{Record, RecordError};
use proptest::collection::vec;
use proptest::prelude::*;
use serde_json::Value;
use support::*;

/// An accepted record must be stable: its canonical text is accepted and gives the same record.
fn assert_stable_if_accepted(result: Result<Record, RecordError>) {
    if let Ok(record) = result {
        let text = canonical_text(&record);
        let again =
            Record::from_json(&text).expect("the canonical text of an accepted record is accepted");
        assert_eq!(again, record);
    }
}

/// Whether the value at `path` is a JSON object.
fn is_object_at(value: &Value, path: &[String]) -> bool {
    at(value, path).is_object()
}

/// Whether the last segment of `path` names an object key rather than an array index.
fn ends_in_key(path: &[String]) -> bool {
    path.last()
        .is_some_and(|segment| segment.parse::<usize>().is_err())
}

proptest! {
    #[test]
    fn from_json_never_panics_on_arbitrary_text(text in any::<String>()) {
        assert_stable_if_accepted(Record::from_json(&text));
    }

    /// Text drawn from the characters of JSON, so the parser goes deep into its grammar before it fails.
    #[test]
    fn from_json_never_panics_on_json_shaped_noise(
        chars in vec(
            prop::sample::select("{}[]\",:0123456789-+.eEtrufalsn \\\n\t".chars().collect::<Vec<char>>()),
            0..300,
        ),
    ) {
        let text: String = chars.into_iter().collect();
        assert_stable_if_accepted(Record::from_json(&text));
    }

    #[test]
    fn from_json_never_panics_on_arbitrary_bytes_that_are_utf8(bytes in vec(any::<u8>(), 0..512)) {
        if let Ok(text) = String::from_utf8(bytes) {
            assert_stable_if_accepted(Record::from_json(&text));
        }
    }

    #[test]
    fn from_value_never_panics_on_arbitrary_json(value in arb_json()) {
        assert_stable_if_accepted(Record::from_value(&value));
    }

    #[test]
    fn a_json_value_that_is_not_an_object_is_not_a_record(value in arb_json()) {
        prop_assume!(!value.is_object());
        prop_assert!(matches!(Record::from_value(&value), Err(RecordError::NotAnObject)));
    }

    /// One character of a valid record replaced by any character: the result is refused or it is a stable record.
    #[test]
    fn one_character_edits_of_valid_text_never_panic(
        value in arb_record(),
        seed in any::<u64>(),
        index in any::<usize>(),
        replacement in any::<char>(),
    ) {
        let mut chars: Vec<char> = scrambled(&value, seed, None).chars().collect();
        let at_index = index % chars.len();
        chars[at_index] = replacement;
        let edited: String = chars.into_iter().collect();
        assert_stable_if_accepted(Record::from_json(&edited));
    }

    /// Every proper prefix of a record's text is invalid JSON, since the object is never closed.
    #[test]
    fn every_truncation_of_a_record_is_invalid_json(
        value in arb_record(),
        seed in any::<u64>(),
        cut in any::<usize>(),
    ) {
        let text = scrambled(&value, seed, None);
        let starts: Vec<usize> = text.char_indices().map(|(offset, _)| offset).collect();
        let end = starts[cut % starts.len()];
        let result = Record::from_json(&text[..end]);
        prop_assert!(
            matches!(result, Err(RecordError::InvalidJson { .. })),
            "prefix of {end} bytes gave {result:?}"
        );
    }

    /// A complete record followed by anything other than whitespace is invalid JSON.
    #[test]
    fn trailing_content_after_a_record_is_invalid_json(
        value in arb_record(),
        trailing in "[{}\\[\\],:x1]{1,4}",
    ) {
        let text = format!("{}{trailing}", scrambled(&value, 1, None));
        let result = Record::from_json(&text);
        prop_assert!(matches!(result, Err(RecordError::InvalidJson { .. })), "{result:?}");
    }

    /// A key written twice in any object, at any depth, is refused in text.
    #[test]
    fn duplicate_keys_are_refused_at_any_depth(
        value in arb_record(),
        seed in any::<u64>(),
        pick in any::<usize>(),
    ) {
        let target = pick % object_count(&value);
        let text = scrambled(&value, seed, Some(target));
        prop_assert!(
            matches!(Record::from_json(&text), Err(RecordError::InvalidJson { .. })),
            "a duplicate in object {target} was accepted"
        );
    }

    /// Removing any object key is a missing field at exactly that key. Inside an `expect` object, where exactly one
    /// of `returns` or `raises` is required, the object is refused instead.
    #[test]
    fn removing_any_object_key_names_that_key(value in arb_record(), pick in any::<usize>()) {
        let keys: Vec<Vec<String>> = all_paths(&value)
            .into_iter()
            .filter(|path| ends_in_key(path))
            .collect();
        prop_assume!(!keys.is_empty());
        let path = &keys[pick % keys.len()];
        let edited = without_key(&value, path);
        let error = parse(&edited).expect_err("a record without a required key is refused");
        let in_expect = path.len() >= 2 && path[path.len() - 2] == "expect";
        // An observation needs one of name, saved and length, so removing that key leaves none: refused at the observation.
        let in_observation = path.len() >= 3
            && path[path.len() - 3] == "observations"
            && matches!(path.last().map(String::as_str), Some("name" | "saved" | "length"));
        if in_expect || in_observation {
            prop_assert!(
                matches!(&error, RecordError::Invalid { path: at, .. } if *at == dotted(&path[..path.len() - 1])),
                "{}: {error:?}",
                dotted(path)
            );
        } else {
            prop_assert!(
                matches!(&error, RecordError::MissingField { path: at } if *at == dotted(path)),
                "{}: {error:?}",
                dotted(path)
            );
        }
    }

    /// An unknown field is refused at the object that holds it, at any depth, including the record itself.
    #[test]
    fn an_unknown_field_is_refused_at_its_object(value in arb_record(), pick in any::<usize>()) {
        let mut targets: Vec<Vec<String>> = vec![Vec::new()];
        targets.extend(all_paths(&value).into_iter().filter(|path| is_object_at(&value, path)));
        let target = &targets[pick % targets.len()];
        let edited = with_extra(&value, target, "zz_extra");
        let mut expected = target.clone();
        expected.push("zz_extra".to_owned());
        let error = parse(&edited).expect_err("an unknown field is refused");
        prop_assert!(
            matches!(&error, RecordError::UnknownField { path } if *path == dotted(&expected)),
            "{error:?}"
        );
    }

    /// A value of the wrong JSON kind is refused at its own path. Scalar positions are excluded, since a trace
    /// accepts null, booleans, integers and strings wherever it takes a scalar.
    #[test]
    fn a_value_of_the_wrong_json_kind_is_refused_at_its_path(value in arb_record(), pick in any::<usize>()) {
        let candidates: Vec<Vec<String>> = all_paths(&value)
            .into_iter()
            .filter(|path| !is_scalar_position(path))
            .collect();
        prop_assume!(!candidates.is_empty());
        let path = &candidates[pick % candidates.len()];
        let mut edited = value.clone();
        *node_mut(&mut edited, path) = wrong_kind(at(&value, path));
        let error = parse(&edited).expect_err("a value of the wrong kind is refused");
        // A provenance that is not an object is compared with the one string it may be, so it is a wrong value.
        prop_assert!(
            matches!(
                &error,
                RecordError::WrongType { path: at, .. } | RecordError::WrongValue { path: at, .. }
                    if *at == dotted(path)
            ),
            "{}: {error:?}",
            dotted(path)
        );
    }

    /// A closed-vocabulary field refuses any value outside its vocabulary, at its path.
    #[test]
    fn a_closed_vocabulary_refuses_every_other_value(
        value in arb_record(),
        pick in any::<usize>(),
        other in "[a-z_]{1,12}",
    ) {
        let fields: Vec<Vec<String>> = all_paths(&value)
            .into_iter()
            .filter(|path| {
                let name = path.last().map_or("", String::as_str);
                VOCABULARIES.iter().any(|(field, _)| *field == name) && at(&value, path).is_string()
            })
            .collect();
        prop_assume!(!fields.is_empty());
        let path = &fields[pick % fields.len()];
        let name = path.last().expect("a field");
        let vocabulary = VOCABULARIES
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, values)| *values)
            .expect("a closed field");
        prop_assume!(!vocabulary.contains(&other.as_str()));
        let mut edited = value.clone();
        *node_mut(&mut edited, path) = Value::String(other.clone());
        let error = parse(&edited).expect_err("a value outside the vocabulary is refused");
        prop_assert!(
            matches!(&error, RecordError::WrongValue { path: at, .. } if *at == dotted(path)),
            "{}: {error:?}",
            dotted(path)
        );
    }
}

#[test]
fn every_wire_value_of_another_vocabulary_is_refused_in_each_closed_field() {
    for value in fixture_values() {
        let record = parse(&value).expect("fixture");
        for (field, allowed) in VOCABULARIES {
            for path in all_paths(&value) {
                if path.last().map(String::as_str) != Some(field) || !at(&value, &path).is_string()
                {
                    continue;
                }
                let others = VOCABULARIES
                    .iter()
                    .flat_map(|(_, values)| values.iter().copied())
                    .filter(|candidate| !allowed.contains(candidate));
                for other in others {
                    let mut edited = value.clone();
                    *node_mut(&mut edited, &path) = Value::String(other.to_owned());
                    let error = parse(&edited).expect_err("another vocabulary's value is refused");
                    assert!(
                        matches!(&error, RecordError::WrongValue { path: at, .. } if *at == dotted(&path)),
                        "{} = {other:?} in {}: {error:?}",
                        dotted(&path),
                        record.id()
                    );
                }
            }
        }
    }
}

#[test]
fn a_duplicate_key_spelled_with_an_escape_is_still_a_duplicate() {
    let plain = check_text("1");
    assert!(Record::from_json(&plain).is_ok());
    let escaped_alone = plain.replacen("{\"type\"", "{\"\\u0074ype\"", 1);
    assert!(
        Record::from_json(&escaped_alone).is_ok(),
        "an escaped key names the same field"
    );
    let escaped_twice = plain.replacen("{\"type\"", "{\"\\u0074ype\":\"check\",\"type\"", 1);
    assert!(matches!(
        Record::from_json(&escaped_twice),
        Err(RecordError::InvalidJson { .. })
    ));
}

#[test]
fn json_that_is_not_an_object_is_not_a_record() {
    for text in [
        "[]",
        "[{\"type\":\"claim\"}]",
        "1",
        "\"claim\"",
        "null",
        "true",
    ] {
        assert!(
            matches!(Record::from_json(text), Err(RecordError::NotAnObject)),
            "{text} must be refused as not an object"
        );
    }
}

#[test]
fn deeply_nested_input_is_a_typed_error_without_overflowing_the_stack() {
    let nested = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    assert!(matches!(
        Record::from_json(&check_text(&nested)),
        Err(RecordError::InvalidJson { .. })
    ));
    let objects = format!("{}{}", "{\"a\":".repeat(100_000), "1}".repeat(100_000));
    assert!(matches!(
        Record::from_json(&check_text(&objects)),
        Err(RecordError::InvalidJson { .. })
    ));
}

#[test]
fn nesting_within_the_parser_limit_is_refused_at_the_argument() {
    // Depth 100 of arrays is inside the parser's recursion limit, so the value's own depth rule decides, at the argument.
    let nested = format!("{}{}", "[".repeat(100), "]".repeat(100));
    assert!(matches!(
        Record::from_json(&check_text(&nested)),
        Err(RecordError::Invalid { path, .. }) if path == "witness.steps.0.call.args.0"
    ));
}

#[test]
fn a_very_long_identifier_is_refused_and_a_very_long_string_scalar_does_not_panic() {
    let long_id = "a".repeat(1_000_000);
    let text = check_text("1").replacen("\"id\":\"check-1\"", &format!("\"id\":\"{long_id}\""), 1);
    assert!(matches!(
        Record::from_json(&text),
        Err(RecordError::Invalid { path, .. }) if path == "id"
    ));
    let long_text = format!("\"{}\"", "word ".repeat(200_000));
    assert_stable_if_accepted(Record::from_json(&check_text(&long_text)));
}
