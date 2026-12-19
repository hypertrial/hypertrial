//! Check traces: the model's body, failing control and witness, parsed by the contracts crate and then checked against the
//! symbol index and the subject.

use super::subjects::qualify;
use hypertrial_contracts::{Check, Method, Provenance, Record, Revision, Symbol, Trace};
use hypertrial_repository::{Resolution, SymbolIndex};
use serde_json::{Value, json};

/// The identifier a check carries until the build allocates its real one. It is a valid identifier, so the contracts
/// parser accepts it.
pub const PENDING_ID: &str = "chk-pending";

/// Parses a check from the model's three traces, with the contracts parser. The check's method is `trace`, which the
/// engine sets. The identifier is [`PENDING_ID`] until the caller replaces it.
pub fn parse_check(
    revision: &Revision,
    provenance: &Provenance,
    body: &Value,
    failing_control: &Value,
    witness: &Value,
) -> Result<Check, String> {
    let provenance = serde_json::to_value(provenance).map_err(|error| error.to_string())?;
    let value = json!({
        "type": "check",
        "id": PENDING_ID,
        "revision": revision.as_str(),
        "provenance": provenance,
        "method": Method::Trace.as_str(),
        "body": body,
        "failing_control": failing_control,
        "witness": witness,
    });
    match Record::from_value(&value) {
        Ok(Record::Check(check)) => Ok(check),
        Ok(_) => Err("the trace is not a check".to_owned()),
        Err(error) => Err(error.to_string()),
    }
}

/// The engine's own rules for a parsed check: the body differs from its failing control, every operation of every trace
/// resolves to a definition inside `package`, and the body, the failing control and the witness all call `subject` or a
/// member of it. The rule is the engine's, so it can refuse a check the model wrote; it does not make the check true.
pub fn check_rules(
    index: &SymbolIndex,
    package: &str,
    subject: &Symbol,
    check: &Check,
) -> Result<(), String> {
    if check.body == check.failing_control {
        return Err("the body is the same trace as its failing control".to_owned());
    }
    for (name, trace) in [
        ("body", &check.body),
        ("failing control", &check.failing_control),
        ("witness", &check.witness),
    ] {
        for step in trace.steps() {
            let operation = qualify(package, step.call.operation.as_str())?;
            if !defined_inside(index, package, &operation) {
                return Err(format!(
                    "the {name} calls {operation}, which is not a definition of the package"
                ));
            }
        }
    }
    for (name, trace) in [
        ("body", &check.body),
        ("failing control", &check.failing_control),
        ("witness", &check.witness),
    ] {
        if !calls(trace, package, subject) {
            return Err(format!("the {name} does not call the subject {subject}"));
        }
    }
    Ok(())
}

/// Whether `symbol` resolves to a definition whose name is inside `package`.
fn defined_inside(index: &SymbolIndex, package: &str, symbol: &Symbol) -> bool {
    match index.resolve(symbol) {
        Resolution::Defined(definition) => definition
            .symbol
            .as_str()
            .starts_with(&format!("{package}.")),
        _ => false,
    }
}

/// Whether some step of `trace` calls `subject` or a member of it.
fn calls(trace: &Trace, package: &str, subject: &Symbol) -> bool {
    trace.steps().iter().any(|step| {
        qualify(package, step.call.operation.as_str()).is_ok_and(|operation| {
            operation == *subject
                || operation
                    .as_str()
                    .starts_with(&format!("{}.", subject.as_str()))
        })
    })
}
