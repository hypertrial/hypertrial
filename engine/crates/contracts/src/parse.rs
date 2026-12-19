//! Strict validation of untrusted JSON into records.
//!
//! Rules, applied to every object: the object must have exactly the fields its record kind names (the common fields
//! plus its own); unknown fields are refused, not ignored; every field is required, since no field is optional; a
//! string must match its newtype's rule; a closed vocabulary accepts only its wire values; numbers must be integers,
//! where `-0` is the integer zero and `-0.0`, `1.0` and `1e0` are not integers; a stored sentence must equal its
//! regenerated sentence; a set-valued list must be sorted and hold no repeats. Duplicate keys are refused when the text
//! is parsed, because a parsed `serde_json::Value` has already dropped them.

use crate::common::{
    Artifact, Basis, ClaimStatus, Common, Correspondence, CoverageDegree, Method, Provenance,
    RunOutcome, SourceRole, SuccessMatch,
};
use crate::digest::Digest;
use crate::edges::{Cites, DependsOn, Derives, Discharges, Evidences, RestsOn, Succeeds};
use crate::error::RecordError;
use crate::nodes::{
    Assumption, AssumptionRef, AssumptionStatement, Check, CheckRef, Claim, ClaimRef, LineRange,
    Obligation, ObligationRef, Source, SourceRef, Statement,
};
use crate::primitives::{Cost, InvalidValue, RecordId, RelPath, Revision, Symbol, Text};
use crate::record::Record;
use crate::result::{CheckResult, Coverage, ResultRef};
use crate::trace::{Call, Expectation, Integer, Observation, Scalar, Step, Trace};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Number, Value};
use std::fmt;

const TYPED: &[&str] = &["type"];
const COMMON: &[&str] = &["id", "revision", "provenance"];
const EDGE: &[&str] = &["from", "to"];

impl Record {
    /// Parses and validates one record from JSON text.
    ///
    /// The text must be one JSON object that satisfies every rule in the crate. Duplicate keys are refused. Numbers
    /// are not checked for canonical spelling: any spelling of a valid record is accepted, and the digest is always
    /// taken over the canonical bytes.
    pub fn from_json(text: &str) -> Result<Self, RecordError> {
        let raw: &RawValue = serde_json::from_str(text).map_err(invalid_json)?;
        let value = strict_value(raw)?;
        Self::from_value(&value)
    }

    /// Validates one record from a parsed JSON value. Duplicate keys were lost when the value was parsed, so use
    /// [`Record::from_json`] for untrusted text.
    pub fn from_value(value: &Value) -> Result<Self, RecordError> {
        let fields = Fields::root(value)?;
        let found = fields.str("type")?;
        match found {
            "claim" => claim(&fields).map(Record::Claim),
            "assumption" => assumption(&fields).map(Record::Assumption),
            "source" => source(&fields).map(Record::Source),
            "obligation" => obligation(&fields).map(Record::Obligation),
            "check" => check(&fields).map(Record::Check),
            "result" => check_result(&fields).map(Record::Result),
            "depends_on" => edge(&fields, ClaimRef::new, ClaimRef::new)
                .map(|(common, from, to)| Record::DependsOn(DependsOn { common, from, to })),
            "rests_on" => edge(&fields, ClaimRef::new, AssumptionRef::new)
                .map(|(common, from, to)| Record::RestsOn(RestsOn { common, from, to })),
            "cites" => edge(&fields, ClaimRef::new, SourceRef::new)
                .map(|(common, from, to)| Record::Cites(Cites { common, from, to })),
            "derives" => edge(&fields, ClaimRef::new, ObligationRef::new)
                .map(|(common, from, to)| Record::Derives(Derives { common, from, to })),
            "discharges" => edge(&fields, CheckRef::new, ObligationRef::new)
                .map(|(common, from, to)| Record::Discharges(Discharges { common, from, to })),
            "evidences" => edge(&fields, ResultRef::new, CheckRef::new)
                .map(|(common, from, to)| Record::Evidences(Evidences { common, from, to })),
            "succeeds" => succeeds(&fields).map(Record::Succeeds),
            other => Err(RecordError::UnknownType {
                found: other.to_owned(),
            }),
        }
    }
}

fn invalid_json(error: serde_json::Error) -> RecordError {
    RecordError::InvalidJson {
        reason: error.to_string(),
    }
}

/// The deepest nesting `strict_value` follows. It is serde_json's own default limit. `RawValue` skips nesting without
/// a limit, so this bound is what keeps the recursion below from overflowing the stack.
const MAX_DEPTH: usize = 128;

/// Turns raw JSON text into a `Value`, refusing duplicate keys and keeping each number's spelling long enough to tell
/// `-0` (the integer zero) from `-0.0` (a float). `serde_json::Value` cannot tell them apart.
fn strict_value(raw: &RawValue) -> Result<Value, RecordError> {
    strict_at(raw, 0)
}

fn strict_at(raw: &RawValue, depth: usize) -> Result<Value, RecordError> {
    let text = raw.get();
    if depth >= MAX_DEPTH && matches!(text.as_bytes().first(), Some(b'{' | b'[')) {
        return Err(RecordError::InvalidJson {
            reason: format!("nesting is deeper than {MAX_DEPTH} levels"),
        });
    }
    match text.as_bytes().first() {
        Some(b'{') => {
            let members: Members = serde_json::from_str(text).map_err(invalid_json)?;
            let mut object = Map::new();
            for (key, member) in members.0 {
                object.insert(key, strict_at(&member, depth + 1)?);
            }
            Ok(Value::Object(object))
        }
        Some(b'[') => {
            let items: Vec<Box<RawValue>> = serde_json::from_str(text).map_err(invalid_json)?;
            items
                .iter()
                .map(|item| strict_at(item, depth + 1))
                .collect::<Result<Vec<Value>, RecordError>>()
                .map(Value::Array)
        }
        Some(b'"') => serde_json::from_str::<String>(text)
            .map(Value::String)
            .map_err(invalid_json),
        Some(b't') => Ok(Value::Bool(true)),
        Some(b'f') => Ok(Value::Bool(false)),
        Some(b'n') => Ok(Value::Null),
        _ => number(text),
    }
}

/// A number as written. An integer spelling is an integer value, so `-0` is zero. Any other spelling is a float, which
/// no record accepts where an integer is expected.
fn number(text: &str) -> Result<Value, RecordError> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let integer_spelling = !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'));
    if integer_spelling {
        if let Ok(signed) = text.parse::<i64>() {
            return Ok(Value::from(signed));
        }
        if let Ok(unsigned) = text.parse::<u64>() {
            return Ok(Value::from(unsigned));
        }
    }
    let float: f64 = text.parse().map_err(|_| RecordError::InvalidJson {
        reason: format!("{text} is not a number"),
    })?;
    Number::from_f64(float)
        .map(Value::Number)
        .ok_or_else(|| RecordError::InvalidJson {
            reason: format!("{text} is out of range"),
        })
}

/// The members of a JSON object, in the order written, with duplicate keys refused.
struct Members(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for Members {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visit;
        impl<'de> serde::de::Visitor<'de> for Visit {
            type Value = Members;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Members, A::Error> {
                let mut members: Vec<(String, Box<RawValue>)> = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    if members.iter().any(|(seen, _)| *seen == key) {
                        return Err(serde::de::Error::custom(format!("duplicate key {key:?}")));
                    }
                    let value = map.next_value::<Box<RawValue>>()?;
                    members.push((key, value));
                }
                Ok(Members(members))
            }
        }
        deserializer.deserialize_map(Visit)
    }
}

/// A JSON object being read field by field. Its path is the dotted location used in errors.
struct Fields<'a> {
    path: String,
    map: &'a Map<String, Value>,
}

impl<'a> Fields<'a> {
    fn root(value: &'a Value) -> Result<Self, RecordError> {
        match value.as_object() {
            Some(map) => Ok(Self {
                path: String::new(),
                map,
            }),
            None => Err(RecordError::NotAnObject),
        }
    }

    fn at(value: &'a Value, path: String) -> Result<Self, RecordError> {
        match value.as_object() {
            Some(map) => Ok(Self { path, map }),
            None => Err(RecordError::WrongType {
                path,
                expected: "an object",
            }),
        }
    }

    fn child_path(&self, name: &str) -> String {
        if self.path.is_empty() {
            name.to_owned()
        } else {
            format!("{}.{name}", self.path)
        }
    }

    fn invalid(&self, reason: &'static str) -> RecordError {
        RecordError::Invalid {
            path: self.path.clone(),
            reason,
        }
    }

    /// Refuses any key that no group names.
    fn only(&self, groups: &[&[&str]]) -> Result<(), RecordError> {
        for key in self.map.keys() {
            if !groups.iter().any(|group| group.contains(&key.as_str())) {
                return Err(RecordError::UnknownField {
                    path: self.child_path(key),
                });
            }
        }
        Ok(())
    }

    fn opt(&self, name: &str) -> Option<&'a Value> {
        self.map.get(name)
    }

    fn get(&self, name: &str) -> Result<&'a Value, RecordError> {
        self.opt(name).ok_or_else(|| RecordError::MissingField {
            path: self.child_path(name),
        })
    }

    fn wrong_type(&self, name: &str, expected: &'static str) -> RecordError {
        RecordError::WrongType {
            path: self.child_path(name),
            expected,
        }
    }

    fn str(&self, name: &str) -> Result<&'a str, RecordError> {
        self.get(name)?
            .as_str()
            .ok_or_else(|| self.wrong_type(name, "a string"))
    }

    fn bool(&self, name: &str) -> Result<bool, RecordError> {
        self.get(name)?
            .as_bool()
            .ok_or_else(|| self.wrong_type(name, "a boolean"))
    }

    /// A string field parsed by a newtype constructor.
    fn parsed<T>(
        &self,
        name: &str,
        parse: impl FnOnce(&str) -> Result<T, InvalidValue>,
    ) -> Result<T, RecordError> {
        let text = self.str(name)?;
        parse(text).map_err(|error| RecordError::Invalid {
            path: self.child_path(name),
            reason: error.reason,
        })
    }

    /// A string field that must be one of a closed vocabulary's wire values.
    fn wire<T>(
        &self,
        name: &str,
        from_wire: fn(&str) -> Option<T>,
        allowed: &'static [&'static str],
    ) -> Result<T, RecordError> {
        let text = self.str(name)?;
        from_wire(text).ok_or_else(|| RecordError::WrongValue {
            path: self.child_path(name),
            found: text.to_owned(),
            allowed,
        })
    }

    fn array(&self, name: &str) -> Result<&'a [Value], RecordError> {
        self.get(name)?
            .as_array()
            .map(Vec::as_slice)
            .ok_or_else(|| self.wrong_type(name, "an array"))
    }

    fn object(&self, name: &str) -> Result<Fields<'a>, RecordError> {
        Fields::at(self.get(name)?, self.child_path(name))
    }

    fn line_number(&self, name: &str) -> Result<u32, RecordError> {
        self.get(name)?
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
            .ok_or_else(|| self.wrong_type(name, "an integer from 0 to 4294967295"))
    }

    /// A list of symbols, parsed in the order written. Ordering is checked by the constructor that receives them.
    fn symbols(&self, name: &str) -> Result<Vec<Symbol>, RecordError> {
        self.array(name)?
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let path = self.child_path(&format!("{name}.{index}"));
                let text = item.as_str().ok_or_else(|| RecordError::WrongType {
                    path: path.clone(),
                    expected: "a string",
                })?;
                Symbol::new(text).map_err(|error| RecordError::Invalid {
                    path,
                    reason: error.reason,
                })
            })
            .collect()
    }
}

/// Parses a scalar. Floats, containers and integers outside the safe range are refused.
fn scalar(value: &Value, path: String) -> Result<Scalar, RecordError> {
    match value {
        Value::Null => Ok(Scalar::Null),
        Value::Bool(flag) => Ok(Scalar::Bool(*flag)),
        Value::String(text) => Ok(Scalar::Str(text.clone())),
        Value::Number(number) => {
            let integer = number.as_i64().ok_or_else(|| RecordError::WrongType {
                path: path.clone(),
                expected: "an integer, null, a boolean or a string",
            })?;
            Integer::new(integer)
                .map(Scalar::Int)
                .map_err(|error| RecordError::Invalid {
                    path,
                    reason: error.reason,
                })
        }
        _ => Err(RecordError::WrongType {
            path,
            expected: "a scalar: null, a boolean, an integer or a string",
        }),
    }
}

fn common(fields: &Fields) -> Result<Common, RecordError> {
    Ok(Common {
        id: fields.parsed("id", RecordId::new)?,
        revision: fields.parsed("revision", Revision::new)?,
        provenance: provenance(fields)?,
    })
}

fn provenance(fields: &Fields) -> Result<Provenance, RecordError> {
    let path = fields.child_path("provenance");
    let value = fields.get("provenance")?;
    if let Some(text) = value.as_str() {
        return if text == "engine" {
            Ok(Provenance::Engine)
        } else {
            Err(RecordError::WrongValue {
                path,
                found: text.to_owned(),
                allowed: &["engine"],
            })
        };
    }
    let model = Fields::at(value, path)?;
    model.only(&[&["model", "prompt_version", "call", "cost_usd"]])?;
    Ok(Provenance::Model {
        model: model.parsed("model", Text::new)?,
        prompt_version: model.parsed("prompt_version", Text::new)?,
        call: model.parsed("call", RecordId::new)?,
        cost: model.parsed("cost_usd", Cost::parse)?,
    })
}

fn statement(fields: &Fields) -> Result<Statement, RecordError> {
    fields.only(&[&["subject", "condition", "guarantee"]])?;
    Ok(Statement {
        subject: fields.parsed("subject", Symbol::new)?,
        condition: fields.parsed("condition", Text::new)?,
        guarantee: fields.parsed("guarantee", Text::new)?,
    })
}

/// Compares a stored sentence with the regenerated one, which is the check that makes sentences exact.
fn stored_sentence(fields: &Fields, expected: &str) -> Result<(), RecordError> {
    let found = fields.str("sentence")?;
    if found == expected {
        Ok(())
    } else {
        Err(RecordError::SentenceMismatch {
            expected: expected.to_owned(),
            found: found.to_owned(),
        })
    }
}

/// Maps a constructor's refusal onto the field it concerns.
fn refused(fields: &Fields, name: &str) -> impl use<> + Fn(InvalidValue) -> RecordError {
    let path = fields.child_path(name);
    move |error| RecordError::Invalid {
        path: path.clone(),
        reason: error.reason,
    }
}

fn claim(fields: &Fields) -> Result<Claim, RecordError> {
    fields.only(&[
        TYPED,
        COMMON,
        &["subject", "basis", "status", "statement", "sentence"],
    ])?;
    let claim = Claim::new(
        common(fields)?,
        fields.parsed("subject", Symbol::new)?,
        fields.wire("basis", Basis::from_wire, Basis::WIRE_VALUES)?,
        fields.wire("status", ClaimStatus::from_wire, ClaimStatus::WIRE_VALUES)?,
        statement(&fields.object("statement")?)?,
    )
    .map_err(refused(fields, "statement.subject"))?;
    stored_sentence(fields, claim.sentence().as_str())?;
    Ok(claim)
}

fn assumption(fields: &Fields) -> Result<Assumption, RecordError> {
    fields.only(&[
        TYPED,
        COMMON,
        &["statement", "sentence", "invalidated_when"],
    ])?;
    let statement = fields.object("statement")?;
    statement.only(&[&["subject", "condition"]])?;
    let assumption = Assumption::new(
        common(fields)?,
        AssumptionStatement {
            subject: statement.parsed("subject", Symbol::new)?,
            condition: statement.parsed("condition", Text::new)?,
        },
        fields.parsed("invalidated_when", Text::new)?,
    );
    stored_sentence(fields, assumption.sentence().as_str())?;
    Ok(assumption)
}

fn source(fields: &Fields) -> Result<Source, RecordError> {
    fields.only(&[TYPED, COMMON, &["path", "lines", "role", "content_digest"]])?;
    let lines = fields.object("lines")?;
    lines.only(&[&["start", "end"]])?;
    let range = LineRange::new(lines.line_number("start")?, lines.line_number("end")?)
        .map_err(refused(fields, "lines"))?;
    Ok(Source {
        common: common(fields)?,
        path: fields.parsed("path", RelPath::new)?,
        lines: range,
        role: fields.wire("role", SourceRole::from_wire, SourceRole::WIRE_VALUES)?,
        content_digest: fields.parsed("content_digest", Digest::from_hex)?,
    })
}

fn obligation(fields: &Fields) -> Result<Obligation, RecordError> {
    fields.only(&[TYPED, COMMON, &["statement", "sentence"]])?;
    let obligation = Obligation::new(common(fields)?, statement(&fields.object("statement")?)?);
    stored_sentence(fields, obligation.sentence().as_str())?;
    Ok(obligation)
}

fn check(fields: &Fields) -> Result<Check, RecordError> {
    fields.only(&[
        TYPED,
        COMMON,
        &["method", "body", "failing_control", "witness"],
    ])?;
    Ok(Check {
        common: common(fields)?,
        method: fields.wire("method", Method::from_wire, Method::WIRE_VALUES)?,
        body: trace(&fields.object("body")?)?,
        failing_control: trace(&fields.object("failing_control")?)?,
        witness: trace(&fields.object("witness")?)?,
    })
}

fn trace(fields: &Fields) -> Result<Trace, RecordError> {
    fields.only(&[&["steps"]])?;
    let steps = fields
        .array("steps")?
        .iter()
        .enumerate()
        .map(|(index, item)| {
            step(&Fields::at(
                item,
                fields.child_path(&format!("steps.{index}")),
            )?)
        })
        .collect::<Result<Vec<Step>, RecordError>>()?;
    Trace::new(steps).map_err(|error| fields.invalid(error.reason))
}

fn step(fields: &Fields) -> Result<Step, RecordError> {
    fields.only(&[&["call", "expect", "observations"]])?;
    let call = call(&fields.object("call")?)?;
    let expect = expectation(&fields.object("expect")?)?;
    let observations = fields
        .array("observations")?
        .iter()
        .enumerate()
        .map(|(index, item)| {
            observation(&Fields::at(
                item,
                fields.child_path(&format!("observations.{index}")),
            )?)
        })
        .collect::<Result<Vec<Observation>, RecordError>>()?;
    Ok(Step {
        call,
        expect,
        observations,
    })
}

fn call(fields: &Fields) -> Result<Call, RecordError> {
    fields.only(&[&["operation", "args"]])?;
    let args = fields
        .array("args")?
        .iter()
        .enumerate()
        .map(|(index, item)| scalar(item, fields.child_path(&format!("args.{index}"))))
        .collect::<Result<Vec<Scalar>, RecordError>>()?;
    Ok(Call {
        operation: fields.parsed("operation", Symbol::new)?,
        args,
    })
}

fn expectation(fields: &Fields) -> Result<Expectation, RecordError> {
    fields.only(&[&["returns", "raises"]])?;
    match (fields.opt("returns"), fields.opt("raises")) {
        (Some(value), None) => Ok(Expectation::Returns(scalar(
            value,
            fields.child_path("returns"),
        )?)),
        (None, Some(_)) => Ok(Expectation::Raises(fields.parsed("raises", Symbol::new)?)),
        _ => Err(fields.invalid("exactly one of returns or raises is required")),
    }
}

fn observation(fields: &Fields) -> Result<Observation, RecordError> {
    fields.only(&[&["name", "value"]])?;
    Ok(Observation {
        name: fields.parsed("name", Symbol::new)?,
        value: scalar(fields.get("value")?, fields.child_path("value"))?,
    })
}

fn check_result(fields: &Fields) -> Result<CheckResult, RecordError> {
    fields.only(&[
        TYPED,
        COMMON,
        &[
            "outcome",
            "control_outcome",
            "witness_reached",
            "artifact",
            "method",
            "coverage",
            "correspondence",
            "log_digest",
        ],
    ])?;
    let coverage = fields.object("coverage")?;
    coverage.only(&[&["degree", "reached", "gaps"]])?;
    let coverage = Coverage::new(
        coverage.wire(
            "degree",
            CoverageDegree::from_wire,
            CoverageDegree::WIRE_VALUES,
        )?,
        coverage.symbols("reached")?,
        coverage.symbols("gaps")?,
    )
    .map_err(refused(fields, "coverage"))?;
    Ok(CheckResult {
        common: common(fields)?,
        outcome: fields.wire("outcome", RunOutcome::from_wire, RunOutcome::WIRE_VALUES)?,
        control_outcome: fields.wire(
            "control_outcome",
            RunOutcome::from_wire,
            RunOutcome::WIRE_VALUES,
        )?,
        witness_reached: fields.bool("witness_reached")?,
        artifact: fields.wire("artifact", Artifact::from_wire, Artifact::WIRE_VALUES)?,
        method: fields.wire("method", Method::from_wire, Method::WIRE_VALUES)?,
        coverage,
        correspondence: fields.wire(
            "correspondence",
            Correspondence::from_wire,
            Correspondence::WIRE_VALUES,
        )?,
        log_digest: fields.parsed("log_digest", Digest::from_hex)?,
    })
}

/// Reads the common fields and both endpoints of an edge whose endpoints are plain identifiers.
fn edge<F, T>(
    fields: &Fields,
    from: fn(RecordId) -> F,
    to: fn(RecordId) -> T,
) -> Result<(Common, F, T), RecordError> {
    fields.only(&[TYPED, COMMON, EDGE])?;
    Ok((
        common(fields)?,
        fields.parsed("from", RecordId::new).map(from)?,
        fields.parsed("to", RecordId::new).map(to)?,
    ))
}

fn succeeds(fields: &Fields) -> Result<Succeeds, RecordError> {
    fields.only(&[
        TYPED,
        COMMON,
        &["from", "to", "to_revision", "to_digest", "match"],
    ])?;
    Succeeds::new(
        common(fields)?,
        fields.parsed("from", RecordId::new).map(ClaimRef::new)?,
        fields.parsed("to", RecordId::new).map(ClaimRef::new)?,
        fields.parsed("to_revision", Revision::new)?,
        fields.parsed("to_digest", Digest::from_hex)?,
        fields.wire("match", SuccessMatch::from_wire, SuccessMatch::WIRE_VALUES)?,
    )
    .map_err(refused(fields, "to_revision"))
}
