//! RFC 8785 (JSON Canonicalization Scheme) conformance. The crate's canonical bytes come from
//! `serde_json_canonicalizer`, pinned in the workspace. These tests use the RFC's own examples, through the
//! dependency's `pipe`, and check that record bytes agree with it.

mod common;

use hypertrial_contracts::Record;
use serde_json_canonicalizer::pipe;

fn canonical(json: &str) -> String {
    pipe(json).expect("the RFC example is valid JSON")
}

#[test]
fn sorts_keys_by_utf16_code_units_as_in_rfc_3_2_3() {
    // RFC 8785 section 3.2.3. U+1F600 (surrogates D83D DE00) sorts before U+FB33 by UTF-16 code unit, but after it by
    // code point, so this example separates the two orders.
    let input = r#"{
        "\u20ac": "Euro Sign",
        "\r": "Carriage Return",
        "\ufb33": "Hebrew Letter Dalet With Dagesh",
        "1": "One",
        "\ud83d\ude00": "Emoji: Grinning Face",
        "\u0080": "Control",
        "\u00f6": "Latin Small Letter O With Diaeresis"
    }"#;
    let expected = format!(
        "{{\"\\r\":\"Carriage Return\",\"1\":\"One\",\"{}\":\"Control\",\"ö\":\"Latin Small Letter O With Diaeresis\",\"€\":\"Euro Sign\",\"😀\":\"Emoji: Grinning Face\",\"דּ\":\"Hebrew Letter Dalet With Dagesh\"}}",
        '\u{80}'
    );
    assert_eq!(canonical(input), expected);
}

#[test]
fn serializes_numbers_as_ecmascript_does_as_in_rfc_3_2_2_3() {
    assert_eq!(
        canonical("[1e+30, 4.50, 2e-3, 0.000000000000000000000000001]"),
        "[1e+30,4.5,0.002,1e-27]"
    );
}

#[test]
fn matches_the_full_rfc_3_2_4_example() {
    let input = r#"{
        "numbers": [333333333.33333329, 1E30, 4.50, 2e-3, 0.000000000000000000000000001],
        "string": "\u20ac$\u000F\u000aA'\u0042\u0022\u005c\\\"\/",
        "literals": [null, true, false]
    }"#;
    let expected = r#"{"literals":[null,true,false],"numbers":[333333333.3333333,1e+30,4.5,0.002,1e-27],"string":"€$\u000f\nA'B\"\\\\\"/"}"#;
    assert_eq!(canonical(input), expected);
}

#[test]
fn uses_short_escapes_and_lowercase_hex_for_controls() {
    // Only the quote, backslash and control characters are escaped. The solidus is not escaped.
    let input = r#""\u0008\u0009\u000a\u000c\u000d\u0001\u001f\"\\/""#;
    let expected = r#""\b\t\n\f\r\u0001\u001f\"\\/""#;
    assert_eq!(canonical(input), expected);
}

#[test]
fn formats_numbers_at_the_ecmascript_boundaries() {
    let cases = [
        ("1e21", "1e+21"),
        ("1e20", "100000000000000000000"),
        ("0.000001", "0.000001"),
        ("0.0000001", "1e-7"),
        ("1.5", "1.5"),
        ("-0.0", "0"),
        ("5e-324", "5e-324"),
        ("1.7976931348623157e308", "1.7976931348623157e+308"),
        ("123456789012345680000", "123456789012345680000"),
    ];
    for (input, expected) in cases {
        assert_eq!(
            canonical(&format!("[{input}]")),
            format!("[{expected}]"),
            "input {input}"
        );
    }
}

#[test]
fn record_bytes_agree_with_the_rfc_canonicalizer() {
    for value in common::fixture_values() {
        let record = Record::from_value(&value).expect("fixture record is valid");
        let from_record = record.canonical_bytes().expect("records serialize");
        let from_pipe = pipe(&serde_json::to_string(&record).expect("records serialize"))
            .expect("serialized records are valid JSON");
        assert_eq!(from_record, from_pipe.as_bytes(), "record {}", record.id());
    }
}
