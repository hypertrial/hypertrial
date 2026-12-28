//! Package selection uses synthetic source and never executes Go.
mod common;
use common::snapshot_of;
use hypertrial_contracts::{Digest, Symbol};
use hypertrial_repository::{Go, Resolution, SymbolIndex, SymbolKind, select_go_package};

#[test]
fn selects_a_pinned_nested_package_with_cross_file_receivers() {
    let (_temp, snapshot) = snapshot_of(&[
        ("go.mod", "module example.com/project\n\ngo 1.23\n"),
        ("root.go", "package root\nfunc Root() {}\n"),
        (
            "pkg/queue/types.go",
            "package queue\ntype Queue[T any] struct{}\n",
        ),
        (
            "pkg/queue/methods.go",
            "package queue\nfunc (q *Queue[T]) Push(v T) {}\nfunc New() int { return 1 }\n",
        ),
        ("pkg/queue/ignore_linux_amd64.go", "invalid"),
        ("pkg/queue/ignore_test.go", "invalid"),
        ("pkg/other/source.go", "package other\nfunc Other() {}\n"),
    ]);
    let result = select_go_package(&snapshot, snapshot.digest(), "pkg/queue").unwrap();
    assert_eq!(result.module_path, "example.com/project");
    assert_eq!(
        result.module_digest,
        Digest::of_bytes(b"module example.com/project\n\ngo 1.23\n")
    );
    assert_eq!(result.directory, "pkg/queue");
    assert_eq!(result.package_name, "queue");
    assert_eq!(
        result.files.iter().map(|p| p.as_str()).collect::<Vec<_>>(),
        ["pkg/queue/methods.go", "pkg/queue/types.go"]
    );
    for (name, kind) in [
        ("go.pkg.queue.Queue", SymbolKind::GoType),
        ("go.pkg.queue.Queue.Push", SymbolKind::Method),
        ("go.pkg.queue.New", SymbolKind::Function),
    ] {
        assert!(
            matches!(result.index.resolve(&Symbol::new(name).unwrap()), Resolution::Defined(d) if d.kind == kind)
        );
    }
    assert!(!matches!(
        result
            .index
            .resolve(&Symbol::new("go.pkg.other.Other").unwrap()),
        Resolution::Defined(_)
    ));
    let root = select_go_package(&snapshot, snapshot.digest(), "").unwrap();
    assert_eq!(root.package_name, "root");
    assert!(matches!(
        root.index.resolve(&Symbol::new("go.Root").unwrap()),
        Resolution::Defined(_)
    ));
    let full = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
    assert!(matches!(
        full.resolve(&Symbol::new("go.pkg.other.Other").unwrap()),
        Resolution::Defined(_)
    ));
}

#[test]
fn refuses_bad_scope_or_snapshot_pins() {
    let (_temp, snapshot) = snapshot_of(&[
        ("go.mod", "module example.com/m\n"),
        ("pkg/source.go", "package pkg\nfunc F() {}\n"),
    ]);
    for name in [
        "/pkg",
        "../pkg",
        "pkg/../pkg",
        "pkg//child",
        "./pkg",
        "pkg/",
        "foo.bar",
        "_private",
    ] {
        assert!(
            select_go_package(&snapshot, snapshot.digest(), name).is_err(),
            "{name}"
        );
    }
    assert!(select_go_package(&snapshot, Digest::of_bytes(b"wrong"), "pkg").is_err());
    assert!(select_go_package(&snapshot, snapshot.digest(), "missing").is_err());
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
        snapshot.root().join("pkg/source.go"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    std::fs::write(
        snapshot.root().join("pkg/source.go"),
        "package pkg\nfunc Changed() {}\n",
    )
    .unwrap();
    assert!(select_go_package(&snapshot, snapshot.digest(), "pkg").is_err());
}

#[test]
fn refuses_unsupported_modules_and_workspaces() {
    for module in [
        "",
        "module one\nmodule two\n",
        "module \"example.com/p\"\n",
        "/*\nmodule fake\n*/\n",
        "require (\nmodule v1.0.0\n)\n",
        "module ../escape\n",
    ] {
        let (_temp, snapshot) = snapshot_of(&[("go.mod", module), ("a.go", "package p\n")]);
        assert!(
            select_go_package(&snapshot, snapshot.digest(), "").is_err(),
            "{module}"
        );
    }
    let (_temp, snapshot) = snapshot_of(&[
        ("go.mod", "module example.com/root\n"),
        ("nested/go.mod", "module example.com/child\n"),
        ("nested/pkg/a.go", "package p\n"),
        ("main.go", "package root\n"),
    ]);
    assert!(select_go_package(&snapshot, snapshot.digest(), "nested/pkg").is_err());
    assert!(select_go_package(&snapshot, snapshot.digest(), "").is_ok());
    let (_temp, snapshot) = snapshot_of(&[
        ("go.mod", "module example.com/m\n"),
        ("go.work", "go 1.23\n"),
        ("a.go", "package p\n"),
    ]);
    assert!(select_go_package(&snapshot, snapshot.digest(), "").is_err());
}

#[test]
fn refuses_faults_conflicts_and_unresolved_receiver() {
    for (a, b) in [
        ("package p\nfunc F() {}\n", "package other\nfunc G() {}\n"),
        ("package p\nfunc F() {}\n", "package p\nfunc F() {}\n"),
        ("package p\nvar Limit int\n", "package p\nconst Limit = 1\n"),
        (
            "package p\ntype Value = int\n",
            "package p\nvar Value int\n",
        ),
        (
            "package p\nvar Limit int\n",
            "package p\nvar Limit string\n",
        ),
        (
            "package p\nvar (\n Limit int\n)\n",
            "package p\nfunc Limit() {}\n",
        ),
        (
            "package p\nconst (\n Limit = 1\n)\n",
            "package p\nvar Limit int\n",
        ),
        (
            "package p\ntype (\n Value = int\n)\n",
            "package p\nvar Value int\n",
        ),
        (
            "package p\nfunc F() {}\n",
            "//go:build linux\npackage p\nfunc G() {}\n",
        ),
        ("package p\nfunc F() {}\n", "package p\nimport \"C\"\n"),
        ("package p\nfunc F() {}\n", "package p\nfunc Bad( {\n"),
        (
            "package p\nfunc F() {}\n",
            "package p\nfunc (x *Missing) Bad() {}\n",
        ),
    ] {
        let (_temp, snapshot) = snapshot_of(&[
            ("go.mod", "module example.com/m\n"),
            ("pkg/a.go", a),
            ("pkg/b.go", b),
        ]);
        assert!(
            select_go_package(&snapshot, snapshot.digest(), "pkg").is_err(),
            "{b}"
        );
    }
}

#[test]
fn permits_multiple_blank_bindings_and_init_functions() {
    let (_temp, snapshot) = snapshot_of(&[
        ("go.mod", "module example.com/m\n"),
        (
            "a.go",
            "// package documentation\npackage p\nvar _ = 1\ntype Queue struct{}\nfunc (q Queue) init() {}\nfunc init() {}\n",
        ),
        (
            "b.go",
            "package p\nvar _ = 2\nfunc init() {}\nfunc Public() {}\n",
        ),
    ]);
    let selection = select_go_package(&snapshot, snapshot.digest(), "").unwrap();
    assert!(matches!(
        selection.index.resolve(&Symbol::new("go.Public").unwrap()),
        Resolution::Defined(_)
    ));
    assert!(matches!(
        selection.index.resolve(&Symbol::new("go.Queue.init").unwrap()),
        Resolution::Defined(definition) if definition.kind == SymbolKind::Method
    ));
}

#[test]
fn refuses_invalid_package_clauses_and_top_level_statements() {
    for source in [
        "package p\npackage q\nfunc F() {}\n",
        "package p\npackage p\nfunc F() {}\n",
        "package _\nfunc F() {}\n",
        "func F() {}\npackage p\n",
        "func F() {}\n",
        "package p\nx := 1\nfunc F() {}\n",
        "package p\nfunc F() {}\nimport \"fmt\"\n",
    ] {
        let (_temp, snapshot) =
            snapshot_of(&[("go.mod", "module example.com/m\n"), ("a.go", source)]);
        assert!(
            select_go_package(&snapshot, snapshot.digest(), "").is_err(),
            "{source}"
        );
        let index = SymbolIndex::build(&snapshot, &[&Go]).unwrap();
        assert!(!index.faults().is_empty(), "{source}");
        assert!(
            !matches!(
                index.resolve(&Symbol::new("go.F").unwrap()),
                Resolution::Defined(_)
            ),
            "{source}"
        );
    }
}

#[test]
fn indexes_nonconflicting_grouped_declarations() {
    let (_temp, snapshot) = snapshot_of(&[
        ("go.mod", "module example.com/m\n"),
        (
            "a.go",
            "package p\nvar (\n Value int\n)\nconst (\n Count = 1\n)\ntype (\n Item struct{}\n)\nfunc (i *Item) F() {}\n",
        ),
    ]);
    let selected = select_go_package(&snapshot, snapshot.digest(), "").unwrap();
    assert_eq!(
        selected
            .index
            .bindings_of(&Symbol::new("go.Value").unwrap())
            .len(),
        1
    );
    assert_eq!(
        selected
            .index
            .bindings_of(&Symbol::new("go.Count").unwrap())
            .len(),
        1
    );
    assert!(matches!(
        selected.index.resolve(&Symbol::new("go.Item.F").unwrap()),
        Resolution::Defined(_)
    ));
}
