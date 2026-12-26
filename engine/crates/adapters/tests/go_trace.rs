use hypertrial_adapters::go_trace::{
    GoAllowlist, GoCall, GoExpectation, GoReturn, GoStep, GoTrace, GoTraceError, GoType, GoValue,
    generate_go_trace as generate, validate_go_package,
};
use std::collections::BTreeMap;

fn generate_go_trace(trace: &GoTrace, allow: &GoAllowlist) -> Result<String, GoTraceError> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("queue.go"),
        "package queue\ntype queue struct{}\n",
    )
    .unwrap();
    let digest = hypertrial_adapters::snapshot_digest(dir.path()).unwrap();
    let package = validate_go_package(dir.path(), std::path::Path::new(""), digest).unwrap();
    generate(trace, allow, &package)
}
#[test]
fn rejects_shadowed_predeclared_and_changed_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    for source in [
        "package queue\nvar nil = 2\n",
        "package queue\nvar (x = 1; nil = 2)\n",
        "package queue\nconst (x = 1; true = 2)\n",
        "package queue\ntype (x int; int = int64)\n",
        "package queue\nfunc int() {}\n",
        "package queue\ntype string int\n",
        "package queue\ntype int = int64\n",
        "package queue\nconst true = 1\n",
    ] {
        std::fs::write(dir.path().join("queue.go"), source).unwrap();
        let d = hypertrial_adapters::snapshot_digest(dir.path()).unwrap();
        assert!(
            validate_go_package(dir.path(), std::path::Path::new(""), d).is_err(),
            "{source}"
        );
    }
    std::fs::write(
        dir.path().join("queue.go"),
        "package queue\ntype queue struct{}\n",
    )
    .unwrap();
    let d = hypertrial_adapters::snapshot_digest(dir.path()).unwrap();
    std::fs::write(dir.path().join("other.go"), "package queue\nvar nil = 1\n").unwrap();
    assert!(validate_go_package(dir.path(), std::path::Path::new(""), d).is_err());
}

fn allowed() -> GoAllowlist {
    GoAllowlist {
        operations: ["makeQueue".into(), "queue.put".into(), "read".into()]
            .into_iter()
            .collect(),
        sentinels: ["errFull".into()].into_iter().collect(),
    }
}
fn call(value: GoValue) -> GoTrace {
    GoTrace {
        package: "queue".into(),
        steps: vec![GoStep::Call {
            call: GoCall::Function {
                name: "read".into(),
            },
            args: vec![value],
            returns: vec![GoReturn {
                save: Some("value".into()),
                expect: GoExpectation::Any,
            }],
        }],
    }
}

#[test]
fn emits_values_without_injecting_go_source() {
    let t = call(GoValue::String {
        value: "\"; panic(\"oops\"); //\n".into(),
    });
    let a = generate_go_trace(&t, &allowed()).unwrap();
    assert!(a.contains("\\\"; panic(\\\"oops\\\"); //\\n"));
    assert_eq!(a, generate_go_trace(&t, &allowed()).unwrap());
    let encoded = serde_json::to_string(&t).unwrap();
    assert_eq!(t, serde_json::from_str(&encoded).unwrap());
}

#[test]
fn preserves_typed_nils_empties_bytes_and_large_integers() {
    let values = [
        (
            GoValue::Nil {
                ty: GoType::Slice(Box::new(GoType::Scalar("int".into()))),
            },
            "([]int)(nil)",
        ),
        (
            GoValue::Slice {
                element: GoType::Scalar("int".into()),
                items: vec![],
            },
            "[]int{}",
        ),
        (
            GoValue::Bytes {
                value: vec![0, 128, 255],
            },
            "[]byte{0,128,255}",
        ),
        (
            GoValue::Int {
                ty: "int64".into(),
                value: "-9223372036854775808".into(),
            },
            "int64(-9223372036854775808)",
        ),
        (
            GoValue::Uint {
                ty: "uint64".into(),
                value: "18446744073709551615".into(),
            },
            "uint64(18446744073709551615)",
        ),
        (
            GoValue::Map {
                key: GoType::Scalar("string".into()),
                element: GoType::Slice(Box::new(GoType::Scalar("byte".into()))),
                entries: vec![(
                    GoValue::String { value: "k".into() },
                    GoValue::Bytes { value: vec![2] },
                )],
            },
            "map[string][]byte{\"k\":[]byte{2}}",
        ),
        (
            GoValue::Struct {
                ty: "queue".into(),
                fields: BTreeMap::from([(
                    "limit".into(),
                    GoValue::Int {
                        ty: "int".into(),
                        value: "1".into(),
                    },
                )]),
            },
            "queue{limit:int(1)}",
        ),
    ];
    for (value, expected) in values {
        assert!(
            generate_go_trace(&call(value), &allowed())
                .unwrap()
                .contains(expected),
            "{expected}"
        );
    }
}

#[test]
fn checks_multiple_returns_method_and_error_sentinel() {
    let trace = GoTrace {
        package: "queue".into(),
        steps: vec![
            GoStep::Call {
                call: GoCall::Function {
                    name: "makeQueue".into(),
                },
                args: vec![],
                returns: vec![
                    GoReturn {
                        save: Some("queue".into()),
                        expect: GoExpectation::Any,
                    },
                    GoReturn {
                        save: None,
                        expect: GoExpectation::ErrorNil,
                    },
                ],
            },
            GoStep::Call {
                call: GoCall::Method {
                    receiver: "queue".into(),
                    receiver_type: "queue".into(),
                    pointer: true,
                    method: "put".into(),
                },
                args: vec![GoValue::Bytes { value: vec![] }],
                returns: vec![GoReturn {
                    save: None,
                    expect: GoExpectation::ErrorIs {
                        sentinel: "errFull".into(),
                    },
                }],
            },
            GoStep::Assert {
                actual: GoValue::Field {
                    name: "queue".into(),
                    field: "items".into(),
                },
                expected: GoValue::Bytes { value: vec![] },
            },
        ],
    };
    let source = generate_go_trace(&trace, &allowed()).unwrap();
    assert!(source.contains("__hypertrial_v_0_0,__hypertrial_v_0_1 := makeQueue()"));
    assert!(source.contains("__hypertrial_v_0_0.put([]byte{})"));
    assert!(source.contains("var _ **queue = &__hypertrial_v_0_0"));
    assert!(source.contains("__hypertrial_errors.Is(__hypertrial_err_1_0, errFull)"));
    assert!(source.contains("__hypertrial_v_0_0.items"));
}

#[test]
fn refuses_bad_identifiers_missing_bindings_and_unresolved_calls() {
    for name in [
        "queue\nfunc Bad(){}",
        "package",
        "_",
        "init",
        "__hypertrial_t",
    ] {
        let mut t = call(GoValue::Bool { value: true });
        t.package = name.into();
        assert!(generate_go_trace(&t, &allowed()).is_err(), "{name}");
    }
    assert!(
        generate_go_trace(
            &call(GoValue::Saved {
                name: "missing".into()
            }),
            &allowed()
        )
        .is_err()
    );
    let mut t = call(GoValue::Bool { value: true });
    if let GoStep::Call { call, .. } = &mut t.steps[0] {
        *call = GoCall::Function {
            name: "notAllowed".into(),
        };
    }
    assert!(generate_go_trace(&t, &allowed()).is_err());
    if let GoStep::Call { call, .. } = &mut t.steps[0] {
        *call = GoCall::Function {
            name: "read); panic(1".into(),
        };
    }
    assert!(generate_go_trace(&t, &allowed()).is_err());
}

#[test]
fn rejects_invalid_numbers_types_and_resource_bounds() {
    for (ty, value) in [
        ("int64", "+1"),
        ("int8", "128"),
        ("int64", "-0"),
        ("int64", "9223372036854775808"),
        ("int);panic(1)", "1"),
    ] {
        assert!(
            generate_go_trace(
                &call(GoValue::Int {
                    ty: ty.into(),
                    value: value.into()
                }),
                &allowed()
            )
            .is_err()
        );
    }
    assert!(
        generate_go_trace(
            &call(GoValue::Nil {
                ty: GoType::Scalar("int".into())
            }),
            &allowed()
        )
        .is_err()
    );
    assert!(
        generate_go_trace(
            &call(GoValue::Bytes {
                value: vec![1; 65537]
            }),
            &allowed()
        )
        .is_err()
    );
    let mut deep = GoValue::Bool { value: true };
    for _ in 0..18 {
        deep = GoValue::Slice {
            element: GoType::Scalar("bool".into()),
            items: vec![deep],
        };
    }
    assert!(generate_go_trace(&call(deep), &allowed()).is_err());
    let mut t = call(GoValue::Bool { value: true });
    t.steps = vec![t.steps[0].clone(); 201];
    assert!(generate_go_trace(&t, &allowed()).is_err());
}

#[test]
fn rejects_unspecified_return_arity() {
    let trace = GoTrace {
        package: "queue".into(),
        steps: vec![GoStep::Call {
            call: GoCall::Function {
                name: "read".into(),
            },
            args: vec![],
            returns: vec![],
        }],
    };
    assert!(generate_go_trace(&trace, &allowed()).is_err());
}

#[test]
fn binds_package_identity_and_directory() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("pkg")).unwrap();
    std::fs::write(root.path().join("pkg/a.go"), "package queue\nvar x = 1\n").unwrap();
    let d = hypertrial_adapters::snapshot_digest(root.path()).unwrap();
    let p = validate_go_package(root.path(), std::path::Path::new("pkg"), d).unwrap();
    assert_eq!(p.name(), "queue");
    assert_eq!(p.directory(), std::path::Path::new("pkg"));
    assert_eq!(p.digest(), d);
    let mut t = call(GoValue::Bool { value: true });
    t.package = "other".into();
    assert!(generate(&t, &allowed(), &p).is_err());
    std::fs::write(root.path().join("pkg/b.go"), "package other\nvar y = 1\n").unwrap();
    let d = hypertrial_adapters::snapshot_digest(root.path()).unwrap();
    assert!(validate_go_package(root.path(), std::path::Path::new("pkg"), d).is_err());
}
