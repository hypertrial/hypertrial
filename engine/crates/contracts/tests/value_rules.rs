//! The rules of the validated primitives, through their public constructors. Each property states the rule of the
//! brief's Records section and checks the constructor against it over generated strings and boundary values.

use hypertrial_contracts::{
    Cost, Digest, Integer, LineRange, RecordId, RelPath, Revision, Symbol, Text,
};
use proptest::prelude::*;

const MAX_SAFE: i64 = (1 << 53) - 1;

/// The identifier rule: 1 to 64 ASCII letters, digits, `.`, `_` or `-`, starting with a letter or digit.
fn is_record_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text.as_bytes()[0].is_ascii_alphanumeric()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The symbol rule: dot-separated identifiers, each a letter or `_` then letters, digits or `_`, at most 256 bytes.
fn is_symbol(text: &str) -> bool {
    fn identifier(segment: &str) -> bool {
        let mut bytes = segment.bytes();
        matches!(bytes.next(), Some(b'A'..=b'Z' | b'a'..=b'z' | b'_'))
            && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    }
    text.len() <= 256 && text.split('.').all(identifier)
}

/// The path rule: a normalised relative path, `/`-separated, with no empty, `.` or `..` segment, no backslash, no
/// control character and no leading `/`.
fn is_rel_path(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('/')
        && !text.contains('\\')
        && !text.chars().any(char::is_control)
        && text
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

fn is_lower_hex(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The free-text rule: non-empty, no surrounding whitespace, no control character, no final `.`, `!` or `?`.
fn is_text(text: &str) -> bool {
    !text.is_empty()
        && text.trim() == text
        && !text.chars().any(char::is_control)
        && !text.ends_with(['.', '!', '?'])
}

/// The cost rule: six fractional digits, no sign, no leading zero in the whole part, and no more than `u64::MAX`
/// micro-dollars.
fn is_cost(text: &str) -> bool {
    let Some((whole, fraction)) = text.split_once('.') else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || !(whole == "0" || !whole.starts_with('0')) {
        return false;
    }
    if fraction.len() != 6 || !digits(fraction) {
        return false;
    }
    let micro = whole
        .parse::<u128>()
        .ok()
        .map(|w| w * 1_000_000 + fraction.parse::<u128>().unwrap_or(0));
    micro.is_some_and(|m| m <= u128::from(u64::MAX))
}

proptest! {
    #[test]
    fn a_record_id_meets_exactly_the_identifier_rule(
        text in prop_oneof!["[a-zA-Z0-9._-]{0,70}", "\\PC{0,20}"],
    ) {
        prop_assert_eq!(RecordId::new(&text).is_ok(), is_record_id(&text), "{:?}", text);
    }

    #[test]
    fn a_symbol_meets_exactly_the_symbol_rule(
        text in prop_oneof!["[A-Za-z0-9_.]{0,40}", "[A-Za-z_][A-Za-z0-9_.]{0,300}", "\\PC{0,10}"],
    ) {
        prop_assert_eq!(Symbol::new(&text).is_ok(), is_symbol(&text), "{:?}", text);
    }

    #[test]
    fn a_path_meets_exactly_the_path_rule(
        text in prop_oneof!["[a-z./\\\\]{0,20}", "/?[a-z]{1,3}(/[a-z.]{0,3}){0,3}", "\\PC{0,12}"],
    ) {
        prop_assert_eq!(RelPath::new(&text).is_ok(), is_rel_path(&text), "{:?}", text);
    }

    #[test]
    fn a_revision_is_forty_or_sixty_four_lowercase_hex_digits(text in "[0-9a-fA-F]{38,66}") {
        let expected = (text.len() == 40 || text.len() == 64) && is_lower_hex(&text);
        prop_assert_eq!(Revision::new(&text).is_ok(), expected, "{:?}", text);
    }

    #[test]
    fn text_meets_exactly_the_text_rule(
        text in prop_oneof!["\\PC{0,20}", "[ \t]{0,3}[a-z.!?]{0,6}[ \t]{0,2}", "[a-z ]{0,8}\\x00?"],
    ) {
        prop_assert_eq!(Text::new(&text).is_ok(), is_text(&text), "{:?}", text);
    }

    #[test]
    fn a_cost_is_accepted_exactly_in_its_six_digit_form(
        text in prop_oneof![
            "[0-9]{0,4}(\\.[0-9]{0,8})?",
            "-[0-9]{1,3}\\.[0-9]{6}",
            "0[0-9]\\.[0-9]{6}",
        ],
    ) {
        prop_assert_eq!(Cost::parse(&text).is_ok(), is_cost(&text), "{:?}", text);
    }

    /// Every micro-dollar count has one wire form, and that form parses back to the same count.
    #[test]
    fn every_cost_round_trips_through_its_one_spelling(micro in any::<u64>()) {
        let cost = Cost::from_micro_dollars(micro);
        let wire = cost.to_string();
        let (whole, fraction) = wire.split_once('.').expect("a decimal point");
        prop_assert_eq!(fraction.len(), 6);
        prop_assert!(whole == "0" || !whole.starts_with('0'));
        prop_assert_eq!(Cost::parse(&wire).expect("the wire form parses").micro_dollars(), micro);
    }

    /// Integers are exact within ±(2^53 - 1) and refused outside, for every i64.
    #[test]
    fn an_integer_is_accepted_exactly_within_the_safe_range(value in prop_oneof![any::<i64>(), -MAX_SAFE - 2..=MAX_SAFE + 2]) {
        let accepted = Integer::new(value);
        prop_assert_eq!(accepted.is_ok(), value.unsigned_abs() <= MAX_SAFE.unsigned_abs(), "{}", value);
        if let Ok(integer) = accepted {
            prop_assert_eq!(integer.value(), value);
        }
    }

    /// A line range is 1-based, with start no greater than end, for every pair of u32 values.
    #[test]
    fn a_line_range_is_one_based_and_ordered(start in prop_oneof![0_u32..=5, any::<u32>()], end in prop_oneof![0_u32..=5, any::<u32>()]) {
        prop_assert_eq!(LineRange::new(start, end).is_ok(), start >= 1 && start <= end, "{}..{}", start, end);
    }

    /// A digest is 64 lowercase hex digits, and every byte string's digest parses back to itself.
    #[test]
    fn a_digest_round_trips_and_only_accepts_sixty_four_lowercase_hex(text in "[0-9a-fA-F]{60,68}", bytes in any::<Vec<u8>>()) {
        let expected = text.len() == 64 && is_lower_hex(&text);
        prop_assert_eq!(Digest::from_hex(&text).is_ok(), expected, "{:?}", text);
        let digest = Digest::of_bytes(&bytes);
        prop_assert_eq!(Digest::from_hex(&digest.to_string()).expect("round trip"), digest);
    }
}

#[test]
fn the_cost_boundary_is_the_largest_u64_micro_dollar_count() {
    assert_eq!(
        Cost::parse("18446744073709.551615")
            .expect("u64::MAX micro-dollars")
            .micro_dollars(),
        u64::MAX
    );
    assert!(Cost::parse("18446744073709.551616").is_err());
    assert!(Cost::parse("18446744073710.000000").is_err());
    assert!(Cost::parse("184467440737095516160.000000").is_err());
}

#[test]
fn the_integer_boundary_is_exact_at_plus_and_minus_two_to_the_fifty_three() {
    assert!(Integer::new(MAX_SAFE).is_ok());
    assert!(Integer::new(-MAX_SAFE).is_ok());
    assert!(Integer::new(MAX_SAFE + 1).is_err());
    assert!(Integer::new(-MAX_SAFE - 1).is_err());
    assert!(Integer::new(i64::MIN).is_err());
    assert!(Integer::new(i64::MAX).is_err());
}
