//! Emit body, witness or failing-control source for the synthetic Go queue fixture.
use hypertrial_adapters::go_trace::{
    GoAllowlist, GoCall, GoExpectation, GoReturn, GoStep, GoTrace, GoType, GoValue,
    generate_go_trace,
};
use std::collections::BTreeMap;

pub fn render(mode: &str, fixture: &std::path::Path) -> Result<String, Box<dyn std::error::Error>> {
    let mode = mode.to_owned();
    if !matches!(mode.as_str(), "body" | "witness" | "control") {
        return Err("expected body, witness or control".into());
    }
    let int = |n: i64| GoValue::Int {
        ty: "int".into(),
        value: n.to_string(),
    };
    let put = |n, expect| GoStep::Call {
        call: GoCall::Method {
            receiver: "q".into(),
            receiver_type: "queue".into(),
            pointer: false,
            method: "put".into(),
        },
        args: vec![int(n)],
        returns: vec![GoReturn { save: None, expect }],
    };
    let mut steps = vec![
        GoStep::Bind {
            name: "q".into(),
            value: GoValue::Struct {
                ty: "queue".into(),
                fields: BTreeMap::from([("limit".into(), int(1))]),
            },
        },
        put(7, GoExpectation::ErrorNil),
    ];
    if mode != "witness" {
        let expected = if mode == "control" {
            GoExpectation::ErrorNil
        } else {
            GoExpectation::ErrorIs {
                sentinel: "errFull".into(),
            }
        };
        steps.push(put(9, expected));
    }
    steps.push(GoStep::Assert {
        actual: GoValue::Field {
            name: "q".into(),
            field: "items".into(),
        },
        expected: GoValue::Slice {
            element: GoType::Scalar("int".into()),
            items: vec![int(7)],
        },
    });
    let allow = GoAllowlist {
        operations: ["queue.put".into()].into_iter().collect(),
        sentinels: ["errFull".into()].into_iter().collect(),
    };
    let digest = hypertrial_adapters::snapshot_digest(fixture)?;
    let package = hypertrial_adapters::go_trace::validate_go_package(
        fixture,
        std::path::Path::new(""),
        digest,
    )?;
    if package.name() != "queue"
        || package.directory() != std::path::Path::new("")
        || package.digest() != digest
    {
        return Err("package mismatch".into());
    }
    Ok(generate_go_trace(
        &GoTrace {
            package: "queue".into(),
            steps,
        },
        &allow,
        &package,
    )?)
}
