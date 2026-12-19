//! Sentences (V2-001). A claim, assumption or obligation carries one sentence, rendered from its structured statement by
//! fixed templates. No model is involved. Other records carry none.
//!
//! The templates are total: every valid statement renders, and the text of a statement cannot contain the template's
//! own punctuation at its end (see [`crate::Text`]). Regeneration is exact: a stored sentence is accepted only when it
//! equals the rendering of its statement, byte for byte.

use crate::nodes::{AssumptionStatement, Statement};
use crate::primitives::string_newtype;

string_newtype!(
    /// The sentence rendered from a claim, assumption or obligation statement. It can only be made by the
    /// constructors here, so it always equals the rendering of the statement it was made from.
    Sentence
);

impl Sentence {
    /// The sentence for a claim: `<subject>: when <condition>, <guarantee>.`
    pub fn for_claim(statement: &Statement) -> Self {
        Self(format!(
            "{}: when {}, {}.",
            statement.subject, statement.condition, statement.guarantee
        ))
    }

    /// The sentence for an assumption: `Assumption for <subject>: <condition>.`
    pub fn for_assumption(statement: &AssumptionStatement) -> Self {
        Self(format!(
            "Assumption for {}: {}.",
            statement.subject, statement.condition
        ))
    }

    /// The sentence for an obligation: `Obligation for <subject>: when <condition>, <guarantee>.`
    pub fn for_obligation(statement: &Statement) -> Self {
        Self(format!(
            "Obligation for {}: when {}, {}.",
            statement.subject, statement.condition, statement.guarantee
        ))
    }
}
