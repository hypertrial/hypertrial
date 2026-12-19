//! Strict JSON for provider text: a reply body and a structured answer. `serde_json` keeps the last of two equal keys, so
//! one set of bytes could be read two ways. Here a duplicate key is refused at any depth, and nesting is bounded, so a
//! deep text cannot exhaust the stack. Every parse of provider text in this crate goes through this module.

use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::cell::Cell;
use std::fmt;

/// The deepest nesting of arrays and objects a text may have. The outermost value is at depth 1 when it is a container,
/// and a text whose arrays and objects nest more deeply than this is refused with [`Flaw::TooDeep`].
pub(crate) const MAX_DEPTH: usize = 64;

/// Why a text is refused as strict JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flaw {
    /// Not JSON, or JSON followed by more text.
    Syntax,
    /// An object repeats a key, compared after escapes are decoded, at any depth.
    DuplicateKey,
    /// Arrays and objects nest deeper than [`MAX_DEPTH`].
    TooDeep,
}

/// Reads `bytes` as exactly one JSON value under the strict rules. For text without a duplicate key, the value is the one
/// `serde_json` reads.
pub(crate) fn parse(bytes: &[u8]) -> Result<Value, Flaw> {
    let flaw = Cell::new(None);
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let root = Node {
        depth: 0,
        flaw: &flaw,
    };
    match root.deserialize(&mut de) {
        Ok(value) => de.end().map(|()| value).map_err(|_| Flaw::Syntax),
        Err(_) => Err(flaw.get().unwrap_or(Flaw::Syntax)),
    }
}

/// [`parse`] for text.
pub(crate) fn parse_str(text: &str) -> Result<Value, Flaw> {
    parse(text.as_bytes())
}

/// Why a provider reply that is refused as strict JSON is malformed, in a fixed phrase.
pub(crate) fn reply_reason(flaw: Flaw) -> &'static str {
    match flaw {
        Flaw::Syntax => "the reply is not JSON",
        Flaw::DuplicateKey => "the reply repeats an object key",
        Flaw::TooDeep => "the reply nests too deeply",
    }
}

/// Why a structured answer that is refused as strict JSON is malformed, in a fixed phrase.
pub(crate) fn answer_reason(flaw: Flaw) -> &'static str {
    match flaw {
        Flaw::Syntax => "the structured answer is not JSON",
        Flaw::DuplicateKey => "the structured answer repeats an object key",
        Flaw::TooDeep => "the structured answer nests too deeply",
    }
}

/// One value being read. `depth` is the number of arrays and objects that enclose it. `flaw` records why the parse was
/// stopped, because serde's own error type cannot carry it.
#[derive(Clone, Copy)]
struct Node<'a> {
    depth: usize,
    flaw: &'a Cell<Option<Flaw>>,
}

impl Node<'_> {
    /// Records why the parse stops, and returns the error that stops it.
    fn refuse<E: de::Error>(self, flaw: Flaw) -> E {
        self.flaw.set(Some(flaw));
        E::custom(match flaw {
            Flaw::Syntax => "not JSON",
            Flaw::DuplicateKey => "an object repeats a key",
            Flaw::TooDeep => "the JSON nests too deeply",
        })
    }

    /// The node for the members of a container opened here. Refused when that container would be too deep.
    fn enter<E: de::Error>(self) -> Result<Self, E> {
        if self.depth >= MAX_DEPTH {
            return Err(self.refuse(Flaw::TooDeep));
        }
        Ok(Self {
            depth: self.depth + 1,
            flaw: self.flaw,
        })
    }
}

impl<'de> DeserializeSeed<'de> for Node<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

/// Builds the same values `serde_json` builds for each scalar, and checks every object and array it opens.
impl<'de> Visitor<'de> for Node<'_> {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Value, E> {
        Ok(Value::from(value))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Value, E> {
        Ok(Value::from(value))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Value, E> {
        Ok(Value::from(value))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.to_owned()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Value, E> {
        Ok(Value::String(value))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let inside = self.enter::<A::Error>()?;
        let mut items = Vec::new();
        while let Some(item) = seq.next_element_seed(inside)? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let inside = self.enter::<A::Error>()?;
        let mut object = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if object.contains_key(&key) {
                return Err(self.refuse(Flaw::DuplicateKey));
            }
            let value = map.next_value_seed(inside)?;
            object.insert(key, value);
        }
        Ok(Value::Object(object))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nested_arrays(depth: usize) -> String {
        format!("{}0{}", "[".repeat(depth), "]".repeat(depth))
    }

    fn nested_objects(depth: usize) -> String {
        let mut text = String::new();
        for _ in 0..depth {
            text.push_str("{\"k\":");
        }
        text.push('0');
        text.push_str(&"}".repeat(depth));
        text
    }

    #[test]
    fn a_valid_text_reads_as_serde_json_reads_it() {
        let text = r#"{"a":[1,-0,-0.0,2.5,true,null,"x\u0041\n"],"b":{"c":{}},"d":[]}"#;
        let strict = parse_str(text).expect("valid JSON parses");
        let plain: Value = serde_json::from_str(text).expect("serde reads it");
        assert_eq!(strict, plain);
        assert_eq!(parse_str("7").expect("a scalar parses"), Value::from(7));
    }

    #[test]
    fn a_duplicate_key_at_the_top_level_is_refused() {
        assert_eq!(parse_str(r#"{"a":1,"a":2}"#), Err(Flaw::DuplicateKey));
    }

    #[test]
    fn a_duplicate_key_nested_in_an_object_is_refused() {
        assert_eq!(
            parse_str(r#"{"outer":{"inner":{"x":1,"x":1}}}"#),
            Err(Flaw::DuplicateKey)
        );
    }

    #[test]
    fn a_duplicate_key_inside_an_array_element_is_refused() {
        assert_eq!(parse_str(r#"[1,{"k":1,"k":2}]"#), Err(Flaw::DuplicateKey));
    }

    #[test]
    fn keys_are_compared_after_escapes_are_decoded() {
        assert_eq!(
            parse_str(r#"{"a":1,"\u0061":2}"#),
            Err(Flaw::DuplicateKey),
            "an escaped spelling of the same key is still a duplicate"
        );
    }

    #[test]
    fn the_same_key_in_sibling_objects_is_not_a_duplicate() {
        assert!(parse_str(r#"{"a":{"x":1},"b":{"x":2},"c":[{"x":3},{"x":4}]}"#).is_ok());
    }

    #[test]
    fn nesting_up_to_the_bound_parses_and_one_more_level_is_refused() {
        assert!(parse_str(&nested_arrays(MAX_DEPTH)).is_ok());
        assert_eq!(parse_str(&nested_arrays(MAX_DEPTH + 1)), Err(Flaw::TooDeep));
        assert!(parse_str(&nested_objects(MAX_DEPTH)).is_ok());
        assert_eq!(
            parse_str(&nested_objects(MAX_DEPTH + 1)),
            Err(Flaw::TooDeep)
        );
    }

    #[test]
    fn nesting_is_counted_across_arrays_and_objects_together() {
        let mixed = format!(
            "{}0{}",
            "[{\"k\":".repeat(MAX_DEPTH / 2),
            "}]".repeat(MAX_DEPTH / 2)
        );
        assert!(parse_str(&mixed).is_ok());
        let one_more = format!("[{mixed}]");
        assert_eq!(parse_str(&one_more), Err(Flaw::TooDeep));
    }

    #[test]
    fn text_that_is_not_one_json_value_is_a_syntax_flaw() {
        assert_eq!(parse_str(""), Err(Flaw::Syntax));
        assert_eq!(parse_str("not json"), Err(Flaw::Syntax));
        assert_eq!(parse_str("{} {}"), Err(Flaw::Syntax));
        assert_eq!(parse_str("{\"a\":1"), Err(Flaw::Syntax));
        assert_eq!(parse(&[0xff, 0xfe]), Err(Flaw::Syntax));
    }

    #[test]
    fn the_reasons_are_fixed_phrases_for_each_text() {
        assert_eq!(
            reply_reason(Flaw::DuplicateKey),
            "the reply repeats an object key"
        );
        assert_eq!(reply_reason(Flaw::TooDeep), "the reply nests too deeply");
        assert_eq!(
            answer_reason(Flaw::Syntax),
            "the structured answer is not JSON"
        );
        assert_eq!(
            answer_reason(Flaw::DuplicateKey),
            "the structured answer repeats an object key"
        );
    }
}
