//! Validated primitive values. Each type is built only through its constructor, so a value that exists is well formed.

use serde::Serialize;
use std::fmt;

/// A value that broke its rule. The reason is a fixed phrase that says what the rule requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidValue {
    /// What the rule requires, in words.
    pub reason: &'static str,
}

impl fmt::Display for InvalidValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason)
    }
}

impl std::error::Error for InvalidValue {}

pub(crate) const fn invalid(reason: &'static str) -> InvalidValue {
    InvalidValue { reason }
}

/// Declares a string newtype with a private field, `as_str` and `Display`. Its serialized form is the bare string.
macro_rules! string_newtype {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, ::serde::Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// The text of the value.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

pub(crate) use string_newtype;

string_newtype!(
    /// The identifier of a record. Rule: 1 to 64 ASCII letters, digits, `.`, `_` or `-`, starting with a letter or digit.
    /// Identifiers are assigned once; nothing derives them from text.
    RecordId
);

impl RecordId {
    /// Checks the identifier rule.
    pub fn new(value: &str) -> Result<Self, InvalidValue> {
        let starts_well = value
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric());
        let valid = value.len() <= 64
            && starts_well
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if valid {
            Ok(Self(value.to_owned()))
        } else {
            Err(invalid(
                "a record id is 1 to 64 letters, digits, '.', '_' or '-', starting with a letter or digit",
            ))
        }
    }
}

string_newtype!(
    /// A target commit: 40 or 64 lowercase hexadecimal digits. Every record names the revision it was made at.
    Revision
);

impl Revision {
    /// Checks the commit-id rule.
    pub fn new(value: &str) -> Result<Self, InvalidValue> {
        let valid = (value.len() == 40 || value.len() == 64) && is_lower_hex(value);
        if valid {
            Ok(Self(value.to_owned()))
        } else {
            Err(invalid(
                "a revision is 40 or 64 lowercase hexadecimal digits",
            ))
        }
    }
}

string_newtype!(
    /// A qualified symbol such as `waiting_queue.WaitingQueue.enqueue`: one or more dot-separated identifiers, each a
    /// letter or `_` followed by letters, digits or `_`. At most 256 bytes.
    Symbol
);

impl Symbol {
    /// Checks the symbol rule.
    pub fn new(value: &str) -> Result<Self, InvalidValue> {
        let valid = value.len() <= 256 && value.split('.').all(is_identifier);
        if valid {
            Ok(Self(value.to_owned()))
        } else {
            Err(invalid(
                "a symbol is dot-separated identifiers, each a letter or '_' then letters, digits or '_'",
            ))
        }
    }

    /// Whether this symbol is `subject` or a member of it: a symbol that `subject` followed by a dot begins. A subject is
    /// entered when it, or a member of it, is entered (O92), so a class is entered when one of its members is.
    pub fn is_within(&self, subject: &Symbol) -> bool {
        self.as_str() == subject.as_str()
            || self
                .as_str()
                .strip_prefix(subject.as_str())
                .is_some_and(|rest| rest.starts_with('.'))
    }
}

/// Why a normal run is made (O92). `Base` is a build, and a check of a revision with no base. `Changed` is a run at a
/// revision that has a base, judged as a change. Trace documents, logs and reports carry its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// A run judged as it stands: a build, or a check with no base.
    Base,
    /// A run at a revision with a base, judged by the rules of O92.
    Changed,
}

impl Purpose {
    /// The name the trace document, the log and the report carry: `base` or `changed`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Changed => "changed",
        }
    }
}

string_newtype!(
    /// A normalised path relative to the target root, with `/` separators. No empty, `.` or `..` segments, no
    /// backslash, no control characters, and no leading `/`.
    RelPath
);

impl RelPath {
    /// Checks the relative-path rule.
    pub fn new(value: &str) -> Result<Self, InvalidValue> {
        let valid = !value.is_empty()
            && !value.starts_with('/')
            && !value.contains('\\')
            && value.chars().all(|c| !c.is_control())
            && value
                .split('/')
                .all(|segment| !segment.is_empty() && segment != "." && segment != "..");
        if valid {
            Ok(Self(value.to_owned()))
        } else {
            Err(invalid(
                "a path is a normalised relative path with '/' separators and no empty, '.' or '..' segments",
            ))
        }
    }
}

string_newtype!(
    /// Free text in a statement, assumption or model provenance. Rule: non-empty, no leading or trailing whitespace,
    /// no control characters, and no final `.`, `!` or `?`, because sentences add their own full stop.
    Text
);

impl Text {
    /// Checks the free-text rule.
    pub fn new(value: &str) -> Result<Self, InvalidValue> {
        let valid = !value.is_empty()
            && value.trim() == value
            && value.chars().all(|c| !c.is_control())
            && !value.ends_with(['.', '!', '?']);
        if valid {
            Ok(Self(value.to_owned()))
        } else {
            Err(invalid(
                "text is non-empty, has no surrounding whitespace or control characters, and does not end in '.', '!' or '?'",
            ))
        }
    }
}

/// A model's spend in US dollars, stored as an integer count of micro-dollars (millionths of a dollar).
///
/// The wire form is a decimal string with exactly six fractional digits, such as `"0.012345"`. A string keeps the
/// bytes exact and canonical: there is one spelling per value, and no binary float is involved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cost(u64);

const COST_RULE: &str =
    "a cost is a decimal string with exactly six fractional digits, such as \"0.012345\"";

impl Cost {
    /// A cost of `micro` millionths of a dollar.
    pub const fn from_micro_dollars(micro: u64) -> Self {
        Self(micro)
    }

    /// The cost in millionths of a dollar.
    pub const fn micro_dollars(self) -> u64 {
        self.0
    }

    /// Parses the wire form. Rejects signs, exponents, missing or extra fractional digits, and leading zeros in the
    /// whole part.
    pub fn parse(text: &str) -> Result<Self, InvalidValue> {
        let (whole, fraction) = text.split_once('.').ok_or_else(|| invalid(COST_RULE))?;
        let whole_valid = !whole.is_empty()
            && whole.bytes().all(|b| b.is_ascii_digit())
            && (whole == "0" || !whole.starts_with('0'));
        let fraction_valid = fraction.len() == 6 && fraction.bytes().all(|b| b.is_ascii_digit());
        if !(whole_valid && fraction_valid) {
            return Err(invalid(COST_RULE));
        }
        let too_large = invalid("a cost is too large to represent");
        let whole: u64 = whole.parse().map_err(|_| too_large)?;
        let fraction: u64 = fraction.parse().map_err(|_| too_large)?;
        whole
            .checked_mul(1_000_000)
            .and_then(|micro| micro.checked_add(fraction))
            .map(Self)
            .ok_or(too_large)
    }
}

impl fmt::Display for Cost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{:06}", self.0 / 1_000_000, self.0 % 1_000_000)
    }
}

impl Serialize for Cost {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

fn is_lower_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_identifier(segment: &str) -> bool {
    let mut bytes = segment.bytes();
    matches!(bytes.next(), Some(b'A'..=b'Z' | b'a'..=b'z' | b'_'))
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_round_trips_through_its_wire_form() {
        let cost = Cost::parse("0.012345").expect("valid cost");
        assert_eq!(cost.micro_dollars(), 12_345);
        assert_eq!(cost.to_string(), "0.012345");
        assert_eq!(
            Cost::parse("12.000000").expect("valid").micro_dollars(),
            12_000_000
        );
        assert_eq!(Cost::parse("0.000000").expect("valid").micro_dollars(), 0);
    }

    #[test]
    fn cost_rejects_every_other_spelling() {
        for text in [
            "1",
            "1.5",
            "1.0000001",
            "-1.000000",
            "1e3",
            ".500000",
            "01.000000",
            "1.00000a",
            "",
        ] {
            assert!(Cost::parse(text).is_err(), "{text:?} must be refused");
        }
    }

    #[test]
    fn a_symbol_is_within_itself_and_its_members_and_not_its_prefixes() {
        let class = Symbol::new("pkg.Queue").expect("a symbol");
        for inside in ["pkg.Queue", "pkg.Queue.enqueue", "pkg.Queue.Inner.run"] {
            let symbol = Symbol::new(inside).expect("a symbol");
            assert!(symbol.is_within(&class), "{inside} is within pkg.Queue");
        }
        for outside in ["pkg.Queued", "pkg.Queu", "pkg", "pkg.Other.Queue"] {
            let symbol = Symbol::new(outside).expect("a symbol");
            assert!(
                !symbol.is_within(&class),
                "{outside} is not within pkg.Queue"
            );
        }
    }
}
