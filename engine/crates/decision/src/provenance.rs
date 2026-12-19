//! The no-self-judging predicate (V2-004). It is one function so that the rule can be tightened in one place.

use hypertrial_contracts::Provenance;

/// Whether `judge` was written by the same model as `proposer` in a way that makes it the proposer's own judgement.
///
/// The rule, as the crate's README states it:
///
/// - Both records were written by a model, and the two name the same model call; or
/// - both were written by a model, and the two name the same model and the same prompt version.
///
/// A record the engine wrote, on either side, is never self-judging.
pub fn self_judging(proposer: &Provenance, judge: &Provenance) -> bool {
    match (proposer, judge) {
        (
            Provenance::Model {
                model: proposer_model,
                prompt_version: proposer_prompt,
                call: proposer_call,
                ..
            },
            Provenance::Model {
                model,
                prompt_version,
                call,
                ..
            },
        ) => {
            call == proposer_call || (model == proposer_model && prompt_version == proposer_prompt)
        }
        _ => false,
    }
}
