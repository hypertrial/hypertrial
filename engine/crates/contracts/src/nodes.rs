//! Node records: claims, assumptions, sources, obligations and checks. Check results are in [`crate::result`].
//!
//! Claims, assumptions and obligations carry a sentence generated from their statement. Their fields are private, so
//! a stored statement and its sentence cannot drift apart. Other nodes have public fields, because no rule links
//! their fields beyond the field types.

use crate::common::{Basis, ClaimStatus, Common, Method, SourceRole, typed_ref};
use crate::digest::Digest;
use crate::primitives::{InvalidValue, RelPath, Symbol, Text, invalid};
use crate::sentence::Sentence;
use crate::trace::Trace;
use serde::Serialize;

/// The structured form of a claim or obligation: a subject, a condition under which it applies, and what then holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Statement {
    /// The qualified symbol the statement is about.
    pub subject: Symbol,
    /// When the guarantee applies, such as `the queue is full`.
    pub condition: Text,
    /// What holds under the condition, such as `enqueue rejects the new item`.
    pub guarantee: Text,
}

/// The structured form of an assumption: a subject and the premise the claim rests on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssumptionStatement {
    /// The qualified symbol the premise is about.
    pub subject: Symbol,
    /// The premise, such as `callers use the queue from one thread at a time`.
    pub condition: Text,
}

/// A claim: a statement about a symbol, grounded as `stated` or `inferred`.
///
/// Build it with [`Claim::new`], which requires a basis and generates the sentence. The sentence is a rendering of the
/// statement, not a unique name for it: two statements can render the same sentence, so the statement is the record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Claim {
    /// Identifier, revision and provenance.
    #[serde(flatten)]
    pub common: Common,
    subject: Symbol,
    basis: Basis,
    status: ClaimStatus,
    statement: Statement,
    sentence: Sentence,
}

impl Claim {
    /// Builds a claim and generates its sentence. `basis` has no default, so a claim cannot exist without one.
    ///
    /// Fails when `statement.subject` differs from `subject`.
    pub fn new(
        common: Common,
        subject: Symbol,
        basis: Basis,
        status: ClaimStatus,
        statement: Statement,
    ) -> Result<Self, InvalidValue> {
        if statement.subject != subject {
            return Err(invalid("statement.subject must equal the claim's subject"));
        }
        let sentence = Sentence::for_claim(&statement);
        Ok(Self {
            common,
            subject,
            basis,
            status,
            statement,
            sentence,
        })
    }

    /// The qualified symbol the claim is about.
    pub fn subject(&self) -> &Symbol {
        &self.subject
    }

    /// Whether the claim is stated in a source or inferred from code.
    pub fn basis(&self) -> Basis {
        self.basis
    }

    /// The claim's status.
    pub fn status(&self) -> ClaimStatus {
        self.status
    }

    /// The structured statement.
    pub fn statement(&self) -> &Statement {
        &self.statement
    }

    /// The sentence generated from the statement.
    pub fn sentence(&self) -> &Sentence {
        &self.sentence
    }
}

/// An assumption a claim rests on, with the change that would invalidate it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Assumption {
    /// Identifier, revision and provenance.
    #[serde(flatten)]
    pub common: Common,
    statement: AssumptionStatement,
    invalidated_when: Text,
    sentence: Sentence,
}

impl Assumption {
    /// Builds an assumption and generates its sentence.
    pub fn new(common: Common, statement: AssumptionStatement, invalidated_when: Text) -> Self {
        let sentence = Sentence::for_assumption(&statement);
        Self {
            common,
            statement,
            invalidated_when,
            sentence,
        }
    }

    /// The structured statement.
    pub fn statement(&self) -> &AssumptionStatement {
        &self.statement
    }

    /// When the assumption stops holding, in words.
    pub fn invalidated_when(&self) -> &Text {
        &self.invalidated_when
    }

    /// The sentence generated from the statement.
    pub fn sentence(&self) -> &Sentence {
        &self.sentence
    }
}

/// A source location: a path and a 1-based inclusive line range, with the digest of the content read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Source {
    /// Identifier, revision and provenance.
    #[serde(flatten)]
    pub common: Common,
    /// Path relative to the target root.
    pub path: RelPath,
    /// The lines cited.
    pub lines: LineRange,
    /// Whether the source is code, a document or a test.
    pub role: SourceRole,
    /// Digest of the cited file's content at the record's revision.
    pub content_digest: Digest,
}

/// An inclusive range of 1-based line numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct LineRange {
    start: u32,
    end: u32,
}

impl LineRange {
    /// Builds a range. Fails unless `1 <= start <= end`.
    pub fn new(start: u32, end: u32) -> Result<Self, InvalidValue> {
        if start >= 1 && start <= end {
            Ok(Self { start, end })
        } else {
            Err(invalid("lines are 1-based with start no greater than end"))
        }
    }

    /// The first line, 1-based.
    pub const fn start(self) -> u32 {
        self.start
    }

    /// The last line, inclusive.
    pub const fn end(self) -> u32 {
        self.end
    }
}

/// An obligation a claim requires, stated in the same structured form as the claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Obligation {
    /// Identifier, revision and provenance.
    #[serde(flatten)]
    pub common: Common,
    statement: Statement,
    sentence: Sentence,
}

impl Obligation {
    /// Builds an obligation and generates its sentence.
    pub fn new(common: Common, statement: Statement) -> Self {
        let sentence = Sentence::for_obligation(&statement);
        Self {
            common,
            statement,
            sentence,
        }
    }

    /// The structured statement.
    pub fn statement(&self) -> &Statement {
        &self.statement
    }

    /// The sentence generated from the statement.
    pub fn sentence(&self) -> &Sentence {
        &self.sentence
    }
}

/// A check: a structured trace that tests an obligation. It has a failing control and a witness, both traces.
///
/// The control is a trace that must fail when the harness runs it. The witness is a trace that reaches the case the
/// check depends on, so the check is not vacuous. Running them is the harness's job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    /// Identifier, revision and provenance.
    #[serde(flatten)]
    pub common: Common,
    /// How the check runs. Each result that evidences the check has the same method.
    pub method: Method,
    /// The trace that tests the obligation.
    pub body: Trace,
    /// A trace expected to fail when run, showing the check can fail.
    pub failing_control: Trace,
    /// A trace showing the case the check tests can occur.
    pub witness: Trace,
}

typed_ref!(
    /// A reference to a claim record.
    ClaimRef,
    Claim
);
typed_ref!(
    /// A reference to an assumption record.
    AssumptionRef,
    Assumption
);
typed_ref!(
    /// A reference to a source record.
    SourceRef,
    Source
);
typed_ref!(
    /// A reference to an obligation record.
    ObligationRef,
    Obligation
);
typed_ref!(
    /// A reference to a check record.
    CheckRef,
    Check
);
