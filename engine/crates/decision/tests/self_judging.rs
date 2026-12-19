//! The no-self-judging predicate (V2-004), table-driven over the provenance shapes it distinguishes.

mod support;

use hypertrial_contracts::{Cost, Provenance, RecordId, Text};
use hypertrial_decision::self_judging;

fn model(model: &str, prompt: &str, call: &str) -> Provenance {
    Provenance::Model {
        model: Text::new(model).expect("text"),
        prompt_version: Text::new(prompt).expect("text"),
        call: RecordId::new(call).expect("id"),
        cost: Cost::from_micro_dollars(1_000),
    }
}

#[test]
fn a_record_is_self_judging_only_when_it_names_the_proposers_call_or_model_and_prompt() {
    // (name, proposer, judge, expected)
    let table = [
        (
            "the same call",
            model("m", "claim-v1", "call-1"),
            model("m", "check-v1", "call-1"),
            true,
        ),
        (
            "the same model and prompt, another call",
            model("m", "claim-v1", "call-1"),
            model("m", "claim-v1", "call-2"),
            true,
        ),
        (
            "the same model under another prompt",
            model("m", "claim-v1", "call-1"),
            model("m", "check-v1", "call-2"),
            false,
        ),
        (
            "another model under the same prompt",
            model("m", "claim-v1", "call-1"),
            model("n", "claim-v1", "call-2"),
            false,
        ),
        (
            "an engine-written judge",
            model("m", "claim-v1", "call-1"),
            Provenance::Engine,
            false,
        ),
        (
            "an engine-written proposer",
            Provenance::Engine,
            model("m", "claim-v1", "call-1"),
            false,
        ),
        (
            "two engine-written records",
            Provenance::Engine,
            Provenance::Engine,
            false,
        ),
    ];
    for (name, proposer, judge, expected) in table {
        assert_eq!(self_judging(&proposer, &judge), expected, "{name}");
    }
}
