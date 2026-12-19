//! Structured traces: a check's body, failing control and witness as data. A trace is a list of steps; each step is a
//! call, what the call is expected to return or raise, and the observations expected afterwards. The contracts crate
//! checks the shape only. A pinned harness in another crate gives the steps their meaning.

use crate::primitives::{InvalidValue, Symbol, invalid};
use serde::Serialize;

/// A non-empty sequence of steps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Trace {
    steps: Vec<Step>,
}

impl Trace {
    /// Builds a trace. Fails when `steps` is empty.
    pub fn new(steps: Vec<Step>) -> Result<Self, InvalidValue> {
        if steps.is_empty() {
            return Err(invalid("a trace has at least one step"));
        }
        Ok(Self { steps })
    }

    /// The steps, in order.
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }
}

/// One call in a trace, with its expected outcome and the observations expected afterwards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    /// The call to make.
    pub call: Call,
    /// What the call should return or raise.
    pub expect: Expectation,
    /// Values expected after the call. May be empty.
    pub observations: Vec<Observation>,
}

/// A call to an operation with scalar arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Call {
    /// The qualified operation, such as `WaitingQueue.enqueue`.
    pub operation: Symbol,
    /// Scalar arguments, in order.
    pub args: Vec<Scalar>,
}

/// The expected outcome of a call: a scalar return value, or the qualified name of an exception raised.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Expectation {
    /// The call returns this value.
    Returns(Scalar),
    /// The call raises the named exception.
    Raises(Symbol),
}

/// A named value expected to hold after a call, such as `WaitingQueue.size` equal to `1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Observation {
    /// The qualified name observed.
    pub name: Symbol,
    /// The expected value.
    pub value: Scalar,
}

/// A JSON scalar: null, a boolean, an integer, or a string. Traces hold no floats and no containers.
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

const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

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
