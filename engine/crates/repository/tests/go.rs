//! Package-level Go indexing uses fixtures only. Fixture source is never run.
mod common;
use common::snapshot_of;
use hypertrial_contracts::{RelPath, Symbol};
use hypertrial_repository::{
    AmbiguityReason, ChangeSource, Go, Language, Python, Resolution, SymbolChangeKind, SymbolIndex,
    SymbolKind, Unresolved, apply_change,
};
fn symbol(name: &str) -> Symbol {
    Symbol::new(name).unwrap()
}
fn path(name: &str) -> RelPath {
    RelPath::new(name).unwrap()
}

#[test]
fn resolves_cross_file_methods_and_generic_receiver() {
    let (_temp, snapshot) = snapshot_of(&[
        (
            "queue/types.go",
            "package queue\ntype Queue[T any] struct{}\n",
        ),
        (
            "queue/methods.go",
            "package queue\nfunc (q *Queue[T]) Push(v T) {}\nfunc New() int { return 1 }\n",
        ),
        (
            "queue/extra.go",
            "package queue\nfunc (q Queue[T]) Size() int { return 0 }\n",
        ),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
    assert!(index.faults().is_empty(), "{:?}", index.faults());
    for (name, kind, file) in [
        ("go.queue.Queue", SymbolKind::GoType, "queue/types.go"),
        (
            "go.queue.Queue.Push",
            SymbolKind::Method,
            "queue/methods.go",
        ),
        ("go.queue.Queue.Size", SymbolKind::Method, "queue/extra.go"),
        ("go.queue.New", SymbolKind::Function, "queue/methods.go"),
    ] {
        let Resolution::Defined(definition) = index.resolve(&symbol(name)) else {
            panic!("unresolved {name}")
        };
        assert_eq!(definition.kind, kind);
        assert_eq!(definition.path, path(file));
        assert!(index.signature(&definition).is_some());
    }
}

#[test]
fn unreadable_sibling_blocks_known_and_unknown_names() {
    let (_temp, snapshot) = snapshot_of(&[
        ("pkg/good.go", "package pkg\nfunc Good() {}\n"),
        ("pkg/bad.go", "package pkg\nfunc Broken( {\n"),
        ("other/other.go", "package other\nfunc Good() {}\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
    for name in ["go.pkg.Good", "go.pkg.Unknown"] {
        assert!(
            matches!(
                index.resolve(&symbol(name)),
                Resolution::Unresolved(Unresolved::ModuleDoesNotParse { .. })
            ),
            "{name}"
        );
    }
    assert!(matches!(
        index.resolve(&symbol("go.other.Good")),
        Resolution::Defined(_)
    ));
}

#[test]
fn newly_faulted_sibling_marks_unchanged_members_unknown() {
    let (temp, base) = snapshot_of(&[("pkg/good.go", "package pkg\nfunc Good() {}\n")]);
    let changed = temp.path().join("changed");
    std::fs::create_dir(&changed).unwrap();
    common::write(&changed, "pkg/good.go", "package pkg\nfunc Good() {}\n");
    common::write(&changed, "pkg/bad.go", "package pkg\nfunc Broken( {\n");
    let result = apply_change(
        &base,
        ChangeSource::Directory(&changed),
        &temp.path().join("output"),
        &[&Go],
    )
    .unwrap();
    let unknown = result
        .symbols
        .iter()
        .find(|change| change.symbol == symbol("go.pkg.Good"))
        .unwrap();
    assert_eq!(unknown.kind, SymbolChangeKind::Unknown);
    assert_eq!(unknown.fault.as_ref().unwrap().path, path("pkg/bad.go"));
}

#[test]
fn refuses_conflicting_packages_and_duplicate_definitions() {
    let (_temp, snapshot) = snapshot_of(&[
        ("pkg/a.go", "package a\nfunc Good() {}\n"),
        ("pkg/b.go", "package b\nfunc Other() {}\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
    assert!(
        index
            .faults()
            .iter()
            .any(|f| f.message.contains("conflicting package"))
    );
    assert!(matches!(
        index.resolve(&symbol("go.pkg.Good")),
        Resolution::Unresolved(Unresolved::ModuleDoesNotParse { .. })
    ));
    let (_temp, snapshot) =
        snapshot_of(&[("pkg/a.go", "package pkg\nfunc Same() {}\nfunc Same() {}\n")]);
    let index = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
    assert!(matches!(
        index.resolve(&symbol("go.pkg.Same")),
        Resolution::Unresolved(Unresolved::Ambiguous {
            reason: AmbiguityReason::MultipleDefinitions,
            ..
        })
    ));
}

#[test]
fn pinned_platform_excludes_other_targets_and_tests() {
    let (_temp, snapshot) = snapshot_of(&[
        ("pkg/a_linux_arm64.go", "package pkg\nfunc Right() {}\n"),
        ("pkg/a_linux_amd64.go", "package other\ninvalid"),
        ("pkg/a_windows.go", "package other\ninvalid"),
        ("pkg/a_test.go", "package other\ninvalid"),
        ("pkg/testdata/a.go", "invalid"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
    assert!(index.faults().is_empty(), "{:?}", index.faults());
    assert!(matches!(
        index.resolve(&symbol("go.pkg.Right")),
        Resolution::Defined(_)
    ));
}

#[test]
fn build_constraints_cgo_and_unrepresentable_names_are_faults() {
    for source in [
        "//go:build linux\npackage pkg\nfunc F() {}\n",
        "package pkg\nimport \"C\"\nfunc F() {}\n",
        "package pkg\nfunc 日本語() {}\n",
    ] {
        let (_temp, snapshot) = snapshot_of(&[("pkg/a.go", source)]);
        let index = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
        assert!(!index.faults().is_empty(), "{source}");
        assert!(matches!(
            index.resolve(&symbol("go.pkg.F")),
            Resolution::Unresolved(Unresolved::ModuleDoesNotParse { .. })
        ));
    }
}

#[test]
fn tracks_assignments_and_preserves_semantic_newlines() {
    let (_temp, snapshot) = snapshot_of(&[(
        "f.go",
        "package q\nvar X = 1\ntype Alias = int\nfunc F() int { return 1 }\n",
    )]);
    let index = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
    for name in ["go.X", "go.Alias"] {
        assert!(
            matches!(
                index.resolve(&symbol(name)),
                Resolution::Unresolved(Unresolved::NotADefinition { .. })
            ),
            "{name}"
        );
    }
    assert_ne!(
        Go.significant_tokens("return\nx\n"),
        Go.significant_tokens("return x\n")
    );
}

#[test]
fn mixed_language_index_preserves_python() {
    let (_temp, snapshot) = snapshot_of(&[
        ("p.py", "def good():\n    return 1\n"),
        ("q/a.go", "package q\nfunc Good() {}\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Python, &Go]).unwrap();
    assert!(matches!(
        index.resolve(&symbol("p.good")),
        Resolution::Defined(_)
    ));
    assert!(matches!(
        index.resolve(&symbol("go.q.Good")),
        Resolution::Defined(_)
    ));
}

#[test]
fn python_module_collision_with_go_namespace_fails_closed() {
    let (_temp, snapshot) = snapshot_of(&[
        ("go.py", "def good():\n    return 1\n"),
        ("q/a.go", "package q\nfunc Good() {}\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Python, &Go]).unwrap();
    assert!(
        index
            .faults()
            .iter()
            .any(|fault| fault.message.contains("collides"))
    );
    assert!(matches!(
        index.resolve(&symbol("go.q.Good")),
        Resolution::Unresolved(Unresolved::ModuleDoesNotParse { .. })
    ));
}

#[test]
fn nested_go_package_collision_with_parent_type_fails_closed() {
    let (_temp, snapshot) = snapshot_of(&[
        ("root.go", "package root\ntype child struct{}\n"),
        ("child/other.go", "package child\nfunc Member() {}\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
    assert!(
        index
            .faults()
            .iter()
            .any(|fault| fault.message.contains("collides"))
    );
    for name in ["go.child", "go.child.Member"] {
        assert!(
            matches!(
                index.resolve(&symbol(name)),
                Resolution::Unresolved(Unresolved::ModuleDoesNotParse { .. })
            ),
            "{name}"
        );
    }
}

#[test]
fn unindexed_fields_and_alias_members_remain_uncertain() {
    let (_temp, snapshot) = snapshot_of(&[(
        "f.go",
        "package q\ntype Base struct { Value int }\ntype Alias = Base\n",
    )]);
    let index = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
    for name in ["go.Base.Value", "go.Alias.Value"] {
        assert!(
            matches!(
                index.resolve(&symbol(name)),
                Resolution::Unresolved(Unresolved::DynamicModule { .. })
            ),
            "{name}"
        );
    }
}

#[test]
fn same_line_declarations_both_change_when_one_changes() {
    let (temp, base) = snapshot_of(&[(
        "pkg/a.go",
        "package pkg\nfunc A() int { return 1 }; func B() {}\n",
    )]);
    let changed = temp.path().join("changed");
    std::fs::create_dir(&changed).unwrap();
    common::write(
        &changed,
        "pkg/a.go",
        "package pkg\nfunc A() int { return 2 }; func B() {}\n",
    );
    let result = apply_change(
        &base,
        ChangeSource::Directory(&changed),
        &temp.path().join("output"),
        &[&Go],
    )
    .unwrap();
    for name in ["go.pkg.A", "go.pkg.B"] {
        assert!(
            result
                .symbols
                .iter()
                .any(|s| s.symbol == symbol(name) && s.kind == SymbolChangeKind::BodyChanged),
            "{name}"
        );
    }
}

#[test]
fn dotted_directory_cannot_collide_with_nested_package() {
    let (_temp, snapshot) = snapshot_of(&[
        ("a.b/x.go", "package b\nfunc X() {}\n"),
        ("a/b/y.go", "package b\nfunc Y() {}\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
    assert!(index.faults().iter().any(|f| f.path == path("a.b/x.go")));
    assert!(matches!(
        index.resolve(&symbol("go.a.b.Y")),
        Resolution::Defined(_)
    ));
}

#[test]
fn target_suffix_needs_a_prefix() {
    for file in [
        "windows.go",
        "amd64.go",
        "windows_arm64.go",
        "x_linux_arm64.go",
    ] {
        assert!(Go.recognizes(&path(file)), "{file}");
    }
    for file in ["x_windows.go", "x_amd64.go", "x_windows_arm64.go"] {
        assert!(!Go.recognizes(&path(file)), "{file}");
    }
}

#[test]
fn suffix_selection_uses_first_dot_and_ignores_test_marker() {
    for name in ["x.generated_windows.go", "windows_arm64.go"] {
        assert!(Go.recognizes(&path(name)), "{name}");
    }
    for name in [
        "x_windows.generated.go",
        "x_windows_test.generated.go",
        "x_windows_arm64_test.generated.go",
        "x_windows_arm64.generated.go",
    ] {
        assert!(!Go.recognizes(&path(name)), "{name}");
    }
}

#[test]
fn long_shared_line_has_bounded_signatures() {
    let mut source = String::from("package p\n");
    for n in 0..1000 {
        source.push_str(&format!("func F{n}() {{}}; "));
    }
    source.push_str("//");
    source.push_str(&"x".repeat(900_000));
    source.push('\n');
    let (_temp, snapshot) = snapshot_of(&[("p.go", &source)]);
    let index = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
    assert!(index.faults().is_empty(), "{:?}", index.faults());
    let definition = match index.resolve(&symbol("go.F0")) {
        Resolution::Defined(d) => d,
        other => panic!("{other:?}"),
    };
    assert!(index.signature(&definition).unwrap().len() < 100);
}

#[test]
fn large_file_indexes_each_definition_without_scanning_the_whole_file() {
    let mut source = String::from("package p\n");
    for n in 0..150 {
        source.push_str(&format!(
            "func F{n}() int {{\n    a := {n}\n    b := a + 1\n    c := b + 1\n    d := c + 1\n    e := d + 1\n    return e\n}}\n"
        ));
    }
    assert!(150 * source.lines().count() > 100_000);
    let changed = source.replacen("a := 73\n", "a := 173\n", 1);
    let (_temp, snapshot) = snapshot_of(&[("p.go", &source)]);
    let (_other_temp, changed_snapshot) = snapshot_of(&[("p.go", &changed)]);
    let index = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
    let changed_index = SymbolIndex::build(&changed_snapshot, &[&Go]).unwrap();
    assert!(index.faults().is_empty(), "{:?}", index.faults());
    assert!(
        changed_index.faults().is_empty(),
        "{:?}",
        changed_index.faults()
    );
    for (name, differs) in [("go.F72", false), ("go.F73", true), ("go.F74", false)] {
        let Resolution::Defined(before) = index.resolve(&symbol(name)) else {
            panic!("{name}")
        };
        let Resolution::Defined(after) = changed_index.resolve(&symbol(name)) else {
            panic!("{name}")
        };
        assert_eq!(
            index.signature(&before) != changed_index.signature(&after),
            differs,
            "{name}"
        );
    }
}

#[test]
fn each_definition_on_a_shared_line_tracks_the_line() {
    let (_temp, original) = snapshot_of(&[("p.go", "package p\nfunc A() {}; func B() {}\n")]);
    let (_other_temp, changed) =
        snapshot_of(&[("p.go", "package p\nfunc A() {}; func B() { println(1) }\n")]);
    let original = SymbolIndex::build(&original, &[&Go]).unwrap();
    let changed = SymbolIndex::build(&changed, &[&Go]).unwrap();
    for name in ["go.A", "go.B"] {
        let Resolution::Defined(before) = original.resolve(&symbol(name)) else {
            panic!("{name}")
        };
        let Resolution::Defined(after) = changed.resolve(&symbol(name)) else {
            panic!("{name}")
        };
        assert_ne!(
            original.signature(&before),
            changed.signature(&after),
            "{name}"
        );
    }
}

#[test]
fn atomic_scope_keeps_token_order_for_other_language_implementations() {
    struct ReverseTokens;
    impl Language for ReverseTokens {
        fn name(&self) -> &'static str {
            Go.name()
        }
        fn recognizes(&self, path: &RelPath) -> bool {
            Go.recognizes(path)
        }
        fn scan(&self, path: &RelPath, text: &str) -> hypertrial_repository::Scan {
            Go.scan(path, text)
        }
        fn significant_tokens(&self, text: &str) -> Vec<hypertrial_repository::Token> {
            let mut tokens = Go.significant_tokens(text);
            tokens.reverse();
            tokens
        }
        fn atomic_scope(&self, path: &RelPath) -> Option<Symbol> {
            Go.atomic_scope(path)
        }
        fn package_identity(&self, text: &str) -> Option<String> {
            Go.package_identity(text)
        }
    }
    let (_temp, snapshot) = snapshot_of(&[("p.go", "package p\nfunc A() int {\nreturn 1\n}\n")]);
    let normal = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
    let reversed = SymbolIndex::build(&snapshot, &[&ReverseTokens]).unwrap();
    let Resolution::Defined(a) = normal.resolve(&symbol("go.A")) else {
        panic!("normal")
    };
    let Resolution::Defined(b) = reversed.resolve(&symbol("go.A")) else {
        panic!("reversed")
    };
    let expected = normal
        .signature(&a)
        .unwrap()
        .lines()
        .rev()
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    assert_eq!(reversed.signature(&b).unwrap(), expected);
}

#[test]
fn excessive_signature_work_faults_the_package() {
    let mut source = String::from("package p\n");
    for n in 0..400 {
        source.push_str(&format!("func F{n}() {{}}\n"));
    }
    let (_temp, snapshot) = snapshot_of(&[("p.go", &source)]);
    let index = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
    assert!(
        index
            .faults()
            .iter()
            .any(|f| f.message.contains("signature work"))
    );
    assert!(matches!(
        index.resolve(&symbol("go.F0")),
        Resolution::Unresolved(Unresolved::ModuleDoesNotParse { .. })
    ));
}
