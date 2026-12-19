//! `counts_as_evidence` is a pure reading of a result's stored facts (V2-010). This table pins it: the control must
//! have failed and the witness must have been reached. The outcome of the check itself does not enter the reading.

mod common;

use common::{value_of, with};
use hypertrial_contracts::{CheckResult, Record, RunOutcome};
use serde_json::json;

fn result(control_outcome: &str, witness_reached: bool, outcome: &str) -> CheckResult {
    let value = with(
        with(
            with(
                value_of("result-full-enqueue-r1"),
                "control_outcome",
                json!(control_outcome),
            ),
            "witness_reached",
            json!(witness_reached),
        ),
        "outcome",
        json!(outcome),
    );
    match Record::from_value(&value).expect("the edited result is valid") {
        Record::Result(result) => result,
        other => panic!("expected a result, got {}", other.wire_type()),
    }
}

#[test]
fn a_result_counts_as_evidence_only_when_the_control_failed_and_the_witness_was_reached() {
    // (control_outcome, witness_reached, outcome, counts)
    let table = [
        ("failed", true, "passed", true),
        ("failed", true, "failed", true),
        ("failed", true, "error", true),
        ("failed", false, "passed", false),
        ("failed", false, "failed", false),
        ("failed", false, "error", false),
        ("passed", true, "passed", false),
        ("passed", true, "failed", false),
        ("passed", true, "error", false),
        ("passed", false, "passed", false),
        ("passed", false, "failed", false),
        ("passed", false, "error", false),
        ("error", true, "passed", false),
        ("error", true, "failed", false),
        ("error", true, "error", false),
        ("error", false, "passed", false),
        ("error", false, "failed", false),
        ("error", false, "error", false),
    ];
    for (control, witness, outcome, expected) in table {
        let result = result(control, witness, outcome);
        assert_eq!(
            result.counts_as_evidence(),
            expected,
            "control {control}, witness_reached {witness}, outcome {outcome}"
        );
    }
}

#[test]
fn the_stored_outcomes_are_the_run_outcome_vocabulary() {
    let result = result("failed", true, "passed");
    assert_eq!(result.control_outcome, RunOutcome::Failed);
    assert!(result.witness_reached);
    assert_eq!(result.outcome, RunOutcome::Passed);
}
