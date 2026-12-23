//! Structured traces: a check's body, failing control and witness as data. A trace is a list of steps. A step is a call,
//! an assignment, or a repeat of calls and assignments; a value can be a scalar, a list, a map, bytes, a kept result or a
//! number that depends on the round. The contracts crate checks the shape only: the limits, the forms, and that every
//! name a value refers to is kept by an earlier step. A pinned harness in another crate gives the steps their meaning.

use crate::primitives::{InvalidValue, Symbol, invalid};
use serde::{Serialize, Serializer};
use std::collections::{BTreeMap, BTreeSet};

/// The most steps a trace may write. A step inside a repeat counts once, and the repeat does not count.
pub const MAX_WRITTEN_STEPS: usize = 200;
/// The most steps a trace may make when it runs. A step inside a repeat counts once for each round.
pub const MAX_RUN_STEPS: u64 = 10_000;
/// The deepest a value may be. A scalar, bytes, a saved value and a round have depth 0; a list or a map is one deeper than
/// its deepest value.
pub const MAX_VALUE_DEPTH: usize = 16;
/// The largest integer a value may hold: 2^53 - 1.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// A non-empty sequence of steps, within the limits of [`MAX_WRITTEN_STEPS`] and [`MAX_RUN_STEPS`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Trace {
    steps: Vec<Step>,
}

impl Trace {
    /// Builds a trace. Fails when the steps are not a valid trace: none, or more than [`MAX_WRITTEN_STEPS`] written; more
    /// than [`MAX_RUN_STEPS`] when run; a value that is too deep, or a `$round` outside a repeat or not safe in every
    /// round; a `$saved` name no earlier written step keeps; a `completes` without `save`; or an assignment that expects
    /// anything but null or a raise.
    pub fn new(steps: Vec<Step>) -> Result<Self, InvalidValue> {
        check_steps(&steps)?;
        Ok(Self { steps })
    }

    /// The steps, in order. A repeat is one step here, whatever its rounds.
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// The number of steps written, counting the steps inside a repeat once each.
    pub fn written_steps(&self) -> usize {
        self.steps.iter().map(Step::written).sum()
    }

    /// The number of steps the trace makes when it runs, counting each round of a repeat.
    pub fn run_steps(&self) -> u64 {
        self.steps.iter().map(Step::run).sum()
    }
}

/// One step of a trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// A call, with the outcome it should have and the observations expected after it.
    Call(CallStep),
    /// An assignment to a public attribute of an instance.
    Assign(AssignStep),
    /// Calls and assignments run in order, a number of times.
    Repeat(Repeat),
}

impl Step {
    /// The call, when this step is a call. The harness-contract checks of the engine read calls only, so they use this.
    pub fn as_call(&self) -> Option<&CallStep> {
        match self {
            Self::Call(call) => Some(call),
            Self::Assign(_) | Self::Repeat(_) => None,
        }
    }

    fn written(&self) -> usize {
        match self {
            Self::Call(_) | Self::Assign(_) => 1,
            Self::Repeat(repeat) => repeat.steps.len(),
        }
    }

    fn run(&self) -> u64 {
        match self {
            Self::Call(_) | Self::Assign(_) => 1,
            Self::Repeat(repeat) => u64::from(repeat.times) * repeat.steps.len() as u64,
        }
    }
}

impl Serialize for Step {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Call(call) => call.serialize(serializer),
            Self::Assign(assign) => assign.serialize(serializer),
            Self::Repeat(repeat) => {
                #[derive(Serialize)]
                struct Wrapped<'a> {
                    repeat: &'a Repeat,
                }
                Wrapped { repeat }.serialize(serializer)
            }
        }
    }
}

/// A call step: `{"call", "expect", "observations"}`, with an optional `save`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CallStep {
    /// The call to make.
    pub call: Call,
    /// The name the kept result is stored under, when the step keeps one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub save: Option<SaveName>,
    /// What the call should return or raise.
    pub expect: Expectation,
    /// Values expected after the call. May be empty.
    pub observations: Vec<Observation>,
}

/// An assignment step: `{"assign": {"name", "value"}, "expect", "observations"}`. It expects `{"returns": null}` or a raise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssignStep {
    /// The attribute to assign, and the value.
    pub assign: Assign,
    /// What the assignment should raise, or that it returns null.
    pub expect: Expectation,
    /// Values expected after the assignment. May be empty.
    pub observations: Vec<Observation>,
}

/// The attribute an assignment sets: `Class.attribute`, and the value it sets it to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Assign {
    /// The qualified attribute, such as `WaitingQueue.capacity`.
    pub name: Symbol,
    /// The value assigned.
    pub value: Value,
}

/// A repeat: its steps run `times` times, in order, each round with its own `$round`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Repeat {
    /// The number of rounds, at least 1. Rounds are counted from 0.
    pub times: u32,
    /// The steps of each round. Calls and assignments only.
    pub steps: Vec<RepeatItem>,
}

/// A step inside a repeat: a call or an assignment, never a repeat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepeatItem {
    /// A call.
    Call(CallStep),
    /// An assignment.
    Assign(AssignStep),
}

impl Serialize for RepeatItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Call(call) => call.serialize(serializer),
            Self::Assign(assign) => assign.serialize(serializer),
        }
    }
}

/// A call to an operation, with the values it is given in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Call {
    /// The qualified operation, such as `WaitingQueue.enqueue`.
    pub operation: Symbol,
    /// The arguments, in order.
    pub args: Vec<Value>,
}

/// The expected outcome of a call or an assignment: a value it returns, the qualified name of an exception it raises, or
/// that it returns whatever the value (`completes`, which needs a `save`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expectation {
    /// The call returns this value.
    Returns(Value),
    /// The call raises the named exception.
    Raises(Symbol),
    /// The call returns, whatever the value. The returned value is kept, so the step must name a `save`.
    Completes,
}

impl Serialize for Expectation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Returns<'a> {
            returns: &'a Value,
        }
        #[derive(Serialize)]
        struct Raises<'a> {
            raises: &'a Symbol,
        }
        #[derive(Serialize)]
        struct Completes {
            completes: bool,
        }
        match self {
            Self::Returns(value) => Returns { returns: value }.serialize(serializer),
            Self::Raises(name) => Raises { raises: name }.serialize(serializer),
            Self::Completes => Completes { completes: true }.serialize(serializer),
        }
    }
}

/// A check on a value read after a step: an attribute of an instance, a kept result or one of its fields, or the length of
/// an instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    /// What is read.
    pub read: Observed,
    /// The expected value.
    pub value: Value,
}

impl Observation {
    /// The attribute the observation reads, when it reads one (`Class.attribute`). The harness-contract checks of the
    /// engine read attributes only, so they use this.
    pub fn attribute(&self) -> Option<&Symbol> {
        match &self.read {
            Observed::Attribute(name) => Some(name),
            Observed::Saved(_) | Observed::Length(_) => None,
        }
    }
}

impl Serialize for Observation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Attribute<'a> {
            name: &'a Symbol,
            value: &'a Value,
        }
        #[derive(Serialize)]
        struct Saved<'a> {
            saved: &'a SavedRef,
            value: &'a Value,
        }
        #[derive(Serialize)]
        struct Length<'a> {
            length: &'a Symbol,
            value: &'a Value,
        }
        let value = &self.value;
        match &self.read {
            Observed::Attribute(name) => Attribute { name, value }.serialize(serializer),
            Observed::Saved(saved) => Saved { saved, value }.serialize(serializer),
            Observed::Length(class) => Length {
                length: class,
                value,
            }
            .serialize(serializer),
        }
    }
}

/// What an observation reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observed {
    /// An attribute of the instance of a class, written `Class.attribute`.
    Attribute(Symbol),
    /// A kept result, or one public field of it, written `name` or `name.field`.
    Saved(SavedRef),
    /// The `len()` of the instance of a class.
    Length(Symbol),
}

/// A value: a scalar, a list, a map with text keys, bytes, a kept result or one public field of it, or a number that depends
/// on the round. See the crate's README for the JSON form of each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// null, a boolean, an integer or a string.
    Scalar(Scalar),
    /// A list of values.
    List(Vec<Value>),
    /// A map from text keys to values. No key starts with `$`.
    Map(BTreeMap<String, Value>),
    /// A byte string, each byte written as one character from U+0000 to U+00FF.
    Bytes(Vec<u8>),
    /// A kept result, or one public field of it.
    Saved(SavedRef),
    /// `times * round + plus`, where round counts from 0 inside a repeat.
    Round(Round),
}

impl Value {
    /// The depth of the value, which is at most [`MAX_VALUE_DEPTH`] in a valid trace. Scalars, bytes, saved values and
    /// rounds have depth 0; a list or a map is one deeper than its deepest value, and an empty one has depth 1.
    pub fn depth(&self) -> usize {
        match self {
            Self::Scalar(_) | Self::Bytes(_) | Self::Saved(_) | Self::Round(_) => 0,
            Self::List(items) => 1 + items.iter().map(Self::depth).max().unwrap_or(0),
            Self::Map(map) => 1 + map.values().map(Self::depth).max().unwrap_or(0),
        }
    }
}

impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Bytes {
            #[serde(rename = "$bytes")]
            bytes: String,
        }
        #[derive(Serialize)]
        struct Saved<'a> {
            #[serde(rename = "$saved")]
            saved: &'a SavedRef,
        }
        #[derive(Serialize)]
        struct Round<'a> {
            #[serde(rename = "$round")]
            round: &'a self::Round,
        }
        match self {
            Self::Scalar(scalar) => scalar.serialize(serializer),
            Self::List(items) => items.serialize(serializer),
            Self::Map(map) => map.serialize(serializer),
            Self::Bytes(bytes) => Bytes {
                bytes: bytes.iter().map(|&byte| char::from(byte)).collect(),
            }
            .serialize(serializer),
            Self::Saved(saved) => Saved { saved }.serialize(serializer),
            Self::Round(round) => Round { round }.serialize(serializer),
        }
    }
}

/// A JSON scalar: null, a boolean, an integer, or a string.
///
/// Strings here are data for a harness to compare, not sentences for a person to read, so they may hold control
/// characters that [`crate::Text`] refuses. The canonical form escapes them, so they round-trip exactly, and refusing
/// them would limit what a trace can express.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Scalar {
    /// JSON `null`.
    Null,
    /// A JSON boolean.
    Bool(bool),
    /// A JSON integer within the safe range.
    Int(Integer),
    /// A JSON string.
    Str(String),
}

/// An integer in the I-JSON safe range, from -(2^53 - 1) to 2^53 - 1. Such integers are exact in every JSON reader
/// that uses binary doubles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Integer(i64);

impl Integer {
    /// Builds an integer. Fails outside ±(2^53 - 1).
    pub fn new(value: i64) -> Result<Self, InvalidValue> {
        if value.unsigned_abs() <= MAX_SAFE_INTEGER {
            Ok(Self(value))
        } else {
            Err(invalid("an integer lies within ±(2^53 - 1)"))
        }
    }

    /// The integer value.
    pub const fn value(self) -> i64 {
        self.0
    }
}

/// A number that depends on the round: `times * round + plus`, with both parts required.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Round {
    plus: Integer,
    times: Integer,
}

impl Round {
    /// Builds a round from its two integers. Whether it stays safe in every round is checked by [`Trace::new`], which knows
    /// the repeat.
    pub fn new(plus: Integer, times: Integer) -> Self {
        Self { plus, times }
    }

    /// The part added to every round.
    pub fn plus(&self) -> Integer {
        self.plus
    }

    /// The factor the round number is multiplied by.
    pub fn times(&self) -> Integer {
        self.times
    }
}

/// The name a call keeps its result under: a lowercase letter, then lowercase letters, digits or `_`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct SaveName(String);

impl SaveName {
    /// Checks the name rule.
    pub fn new(value: &str) -> Result<Self, InvalidValue> {
        let mut bytes = value.bytes();
        let valid = matches!(bytes.next(), Some(b'a'..=b'z'))
            && bytes.all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_'));
        if valid {
            Ok(Self(value.to_owned()))
        } else {
            Err(invalid(
                "a saved name is a lowercase letter, then lowercase letters, digits or '_'",
            ))
        }
    }

    /// The name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A public field of a kept result: a letter, then letters, digits or `_`. A leading underscore is not public.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct Field(String);

impl Field {
    /// Checks the field rule.
    pub fn new(value: &str) -> Result<Self, InvalidValue> {
        let mut bytes = value.bytes();
        let valid = matches!(bytes.next(), Some(b'A'..=b'Z' | b'a'..=b'z'))
            && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
        if valid {
            Ok(Self(value.to_owned()))
        } else {
            Err(invalid("a field is a letter, then letters, digits or '_'"))
        }
    }

    /// The field name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A reference to a kept result, `name`, or to one public field of it, `name.field`. It is written as text, in a `$saved`
/// value or a `saved` observation.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SavedRef {
    name: SaveName,
    field: Option<Field>,
}

impl SavedRef {
    /// Parses `name` or `name.field`.
    pub fn new(text: &str) -> Result<Self, InvalidValue> {
        match text.split_once('.') {
            None => Ok(Self {
                name: SaveName::new(text)?,
                field: None,
            }),
            Some((name, field)) => Ok(Self {
                name: SaveName::new(name)?,
                field: Some(Field::new(field)?),
            }),
        }
    }

    /// The name the kept result is stored under.
    pub fn name(&self) -> &SaveName {
        &self.name
    }

    /// The field read from the kept result, when the reference names one.
    pub fn field(&self) -> Option<&Field> {
        self.field.as_ref()
    }
}

impl Serialize for SavedRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.field {
            None => serializer.serialize_str(self.name.as_str()),
            Some(field) => {
                serializer.serialize_str(&format!("{}.{}", self.name.as_str(), field.as_str()))
            }
        }
    }
}

/// Checks a whole trace: its written and run counts, and every value, saved name and expectation in written order.
fn check_steps(steps: &[Step]) -> Result<(), InvalidValue> {
    if steps.is_empty() {
        return Err(invalid("a trace has at least one step"));
    }
    let mut kept = BTreeSet::new();
    for step in steps {
        match step {
            Step::Call(call) => check_call(call, None, &mut kept)?,
            Step::Assign(assign) => check_assign(assign, None, &kept)?,
            Step::Repeat(repeat) => {
                if repeat.times == 0 {
                    return Err(invalid("a repeat runs at least once"));
                }
                if repeat.steps.is_empty() {
                    return Err(invalid("a repeat holds at least one step"));
                }
                for item in &repeat.steps {
                    match item {
                        RepeatItem::Call(call) => check_call(call, Some(repeat.times), &mut kept)?,
                        RepeatItem::Assign(assign) => {
                            check_assign(assign, Some(repeat.times), &kept)?;
                        }
                    }
                }
            }
        }
    }
    if steps.iter().map(Step::written).sum::<usize>() > MAX_WRITTEN_STEPS {
        return Err(invalid(
            "a trace writes at most 200 steps, counting those in a repeat once",
        ));
    }
    if steps.iter().map(Step::run).sum::<u64>() > MAX_RUN_STEPS {
        return Err(invalid("a trace makes at most 10,000 steps when it runs"));
    }
    Ok(())
}

/// Checks a call in written order. `rounds` is the repeat's round count, or `None` outside a repeat. The save is kept only
/// after the arguments and the expectation are checked, so a step cannot read through the name it saves; its observations
/// may read what it keeps.
fn check_call(
    call: &CallStep,
    rounds: Option<u32>,
    kept: &mut BTreeSet<SaveName>,
) -> Result<(), InvalidValue> {
    for arg in &call.call.args {
        check_value(arg, rounds, kept)?;
    }
    check_expectation(&call.expect, rounds, kept)?;
    if call.expect == Expectation::Completes && call.save.is_none() {
        return Err(invalid(
            "a call that completes keeps its result, so it names a save",
        ));
    }
    if let Some(name) = &call.save {
        kept.insert(name.clone());
    }
    for observation in &call.observations {
        check_observation(observation, rounds, kept)?;
    }
    Ok(())
}

/// Checks an assignment in written order: its value and expectation, then its observations.
fn check_assign(
    assign: &AssignStep,
    rounds: Option<u32>,
    kept: &BTreeSet<SaveName>,
) -> Result<(), InvalidValue> {
    if !assign.assign.name.as_str().contains('.') {
        return Err(invalid("an assignment names Class.attribute"));
    }
    check_value(&assign.assign.value, rounds, kept)?;
    match &assign.expect {
        Expectation::Returns(Value::Scalar(Scalar::Null)) | Expectation::Raises(_) => {}
        Expectation::Returns(_) | Expectation::Completes => {
            return Err(invalid("an assignment expects returns null or a raise"));
        }
    }
    for observation in &assign.observations {
        check_observation(observation, rounds, kept)?;
    }
    Ok(())
}

fn check_expectation(
    expect: &Expectation,
    rounds: Option<u32>,
    kept: &BTreeSet<SaveName>,
) -> Result<(), InvalidValue> {
    match expect {
        Expectation::Returns(value) => check_value(value, rounds, kept),
        Expectation::Raises(_) | Expectation::Completes => Ok(()),
    }
}

fn check_observation(
    observation: &Observation,
    rounds: Option<u32>,
    kept: &BTreeSet<SaveName>,
) -> Result<(), InvalidValue> {
    match &observation.read {
        Observed::Saved(saved) if !kept.contains(saved.name()) => {
            return Err(invalid(
                "a saved observation reads a name an earlier step keeps, or its own step",
            ));
        }
        Observed::Saved(_) | Observed::Attribute(_) | Observed::Length(_) => {}
    }
    check_value(&observation.value, rounds, kept)
}

/// Checks one value: its depth, and then its parts.
fn check_value(
    value: &Value,
    rounds: Option<u32>,
    kept: &BTreeSet<SaveName>,
) -> Result<(), InvalidValue> {
    if value.depth() > MAX_VALUE_DEPTH {
        return Err(invalid("a value is nested deeper than 16 levels"));
    }
    check_parts(value, rounds, kept)
}

/// Checks each part of a value: map keys, each `$saved` name, and each `$round`, which needs a repeat and must be safe in
/// every round of it.
fn check_parts(
    value: &Value,
    rounds: Option<u32>,
    kept: &BTreeSet<SaveName>,
) -> Result<(), InvalidValue> {
    match value {
        Value::Scalar(_) | Value::Bytes(_) => Ok(()),
        Value::List(items) => items
            .iter()
            .try_for_each(|item| check_parts(item, rounds, kept)),
        Value::Map(map) => {
            if map.keys().any(|key| key.starts_with('$')) {
                return Err(invalid("a map key does not start with '$'"));
            }
            map.values()
                .try_for_each(|item| check_parts(item, rounds, kept))
        }
        Value::Saved(saved) => {
            if kept.contains(saved.name()) {
                Ok(())
            } else {
                Err(invalid("a saved value reads a name an earlier step keeps"))
            }
        }
        Value::Round(round) => {
            let Some(rounds) = rounds else {
                return Err(invalid("a round stands only inside a repeat"));
            };
            // The value is linear in the round, so its extremes are the first and the last round.
            let last = i128::from(rounds) - 1;
            let (plus, times) = (
                i128::from(round.plus.value()),
                i128::from(round.times.value()),
            );
            let safe = [0, last]
                .into_iter()
                .all(|index| (times * index + plus).unsigned_abs() <= u128::from(MAX_SAFE_INTEGER));
            if safe {
                Ok(())
            } else {
                Err(invalid(
                    "a round is a safe integer in every round of its repeat",
                ))
            }
        }
    }
}
