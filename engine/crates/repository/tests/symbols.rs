//! Symbol inventory and resolution on the fixture package.

mod common;

use common::{DEMO_CORE, demo_files, line_exact, line_of, snapshot_of};
use hypertrial_contracts::{LineRange, Symbol};
use hypertrial_repository::{Python, Resolution, Snapshot, SymbolIndex, SymbolKind, Unresolved};

fn demo_index() -> (tempfile::TempDir, Snapshot, SymbolIndex) {
    let (dir, snapshot) = snapshot_of(&demo_files());
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    (dir, snapshot, index)
}

fn sym(text: &str) -> Symbol {
    Symbol::new(text).expect("a valid symbol in the test")
}

#[test]
fn inventories_every_qualified_name_in_order() {
    let (_dir, _snapshot, index) = demo_index();
    let names: Vec<String> = index.definitions().map(|d| d.symbol.to_string()).collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted, "the inventory is in name order");
    assert_eq!(
        names,
        [
            "demo",
            "demo.core",
            "demo.core.Generic",
            "demo.core.Generic.get",
            "demo.core.Shape",
            "demo.core.Shape.__init__",
            "demo.core.Shape.count",
            "demo.core.Shape.load",
            "demo.core.Shape.make",
            "demo.core.area",
            "demo.core.area.scale",
            "demo.core.decorated",
            "demo.core.fetch",
            "demo.core.maybe",
            "demo.core.maybe",
            "demo.util",
            "demo.util.helper",
        ],
        "the fixture's names, with the re-defined name listed twice"
    );
}

#[test]
fn records_kinds_async_and_line_ranges() {
    let (_dir, _snapshot, index) = demo_index();
    let by_name = |name: &str| {
        index
            .definitions()
            .find(|d| d.symbol.as_str() == name)
            .unwrap_or_else(|| panic!("{name} is inventoried"))
            .clone()
    };
    let class = by_name("demo.core.Shape");
    assert_eq!(class.kind, SymbolKind::Class);
    assert_eq!(class.path.as_str(), "src/demo/core.py");
    assert_eq!(by_name("demo.core.Shape.count").kind, SymbolKind::Method);
    assert_eq!(by_name("demo.core.area").kind, SymbolKind::Function);
    assert_eq!(by_name("demo.core.area.scale").kind, SymbolKind::Function);
    assert!(by_name("demo.core.fetch").asynchronous);
    assert!(by_name("demo.core.Shape.load").asynchronous);
    assert!(!by_name("demo.core.area").asynchronous);

    let decorated = by_name("demo.core.decorated");
    assert_eq!(
        decorated.lines.start(),
        line_of(DEMO_CORE, "@decorator_factory"),
        "a decorated definition starts at its first decorator"
    );
    assert_eq!(decorated.lines.end(), line_exact(DEMO_CORE, "return value"));

    let count = by_name("demo.core.Shape.count");
    assert_eq!(count.lines.start(), line_of(DEMO_CORE, "@property"));
    assert_eq!(count.lines.end(), line_of(DEMO_CORE, "return self.sides"));

    let module = by_name("demo.core");
    assert_eq!(module.kind, SymbolKind::Module);
    assert_eq!(module.lines.start(), 1);
    assert_eq!(module.lines.end(), DEMO_CORE.lines().count() as u32);
}

#[test]
fn a_package_module_is_named_by_its_package() {
    let (_dir, _snapshot, index) = demo_index();
    let package = index
        .definitions()
        .find(|d| d.symbol.as_str() == "demo")
        .expect("the package is inventoried");
    assert_eq!(package.kind, SymbolKind::Module);
    assert_eq!(package.path.as_str(), "src/demo/__init__.py");
}

#[test]
fn a_file_that_does_not_parse_is_reported_and_defines_nothing() {
    let (_dir, _snapshot, index) = demo_index();
    assert!(
        index
            .definitions()
            .all(|d| !d.symbol.as_str().starts_with("demo.broken"))
    );
    let faults = index.faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert_eq!(faults[0].path.as_str(), "src/demo/broken.py");
    assert_eq!(faults[0].line, Some(1));
    assert!(!faults[0].message.is_empty());
}

#[test]
fn resolves_a_definition_by_its_qualified_name() {
    let (_dir, _snapshot, index) = demo_index();
    match index.resolve(&sym("demo.core.Shape.count")) {
        Resolution::Defined(definition) => {
            assert_eq!(definition.symbol.as_str(), "demo.core.Shape.count");
            assert_eq!(definition.kind, SymbolKind::Method);
            assert_eq!(definition.path.as_str(), "src/demo/core.py");
            assert_eq!(
                definition.lines,
                LineRange::new(
                    line_of(DEMO_CORE, "@property"),
                    line_of(DEMO_CORE, "return self.sides")
                )
                .expect("range")
            );
        }
        other => panic!("expected a definition, got {other:?}"),
    }
}

#[test]
fn resolves_a_name_through_a_package_re_export() {
    let (_dir, _snapshot, index) = demo_index();
    // `demo/__init__.py` does `from demo.core import Shape, area` and `from .util import helper as tidy`.
    let via_package = index.resolve(&sym("demo.Shape.count"));
    let direct = index.resolve(&sym("demo.core.Shape.count"));
    assert_eq!(
        via_package, direct,
        "the re-export resolves to the same definition"
    );
    match via_package {
        Resolution::Defined(definition) => {
            assert_eq!(definition.symbol.as_str(), "demo.core.Shape.count");
        }
        other => panic!("expected a definition, got {other:?}"),
    }
    match index.resolve(&sym("demo.tidy")) {
        Resolution::Defined(definition) => {
            assert_eq!(definition.symbol.as_str(), "demo.util.helper");
        }
        other => panic!("relative re-export should resolve, got {other:?}"),
    }
}

#[test]
fn a_missing_name_does_not_resolve() {
    let (_dir, _snapshot, index) = demo_index();
    for name in [
        "demo.core.nothere",
        "demo.core.Shape.count.extra",
        "nowhere.at.all",
    ] {
        assert_eq!(
            index.resolve(&sym(name)),
            Resolution::Unresolved(Unresolved::NoSuchSymbol),
            "{name}"
        );
    }
}

#[test]
fn a_name_defined_twice_is_ambiguous_not_chosen() {
    let (_dir, _snapshot, index) = demo_index();
    match index.resolve(&sym("demo.core.maybe")) {
        Resolution::Unresolved(Unresolved::Ambiguous(definitions)) => {
            assert_eq!(definitions.len(), 2);
            assert!(definitions[0].lines.start() < definitions[1].lines.start());
        }
        other => panic!("expected ambiguity, got {other:?}"),
    }
}

#[test]
fn a_name_in_a_file_that_does_not_parse_says_so() {
    let (_dir, _snapshot, index) = demo_index();
    match index.resolve(&sym("demo.broken.oops")) {
        Resolution::Unresolved(Unresolved::ModuleDoesNotParse { path }) => {
            assert_eq!(path.as_str(), "src/demo/broken.py");
        }
        other => panic!("expected ModuleDoesNotParse, got {other:?}"),
    }
}

#[test]
fn a_non_python_file_is_not_indexed() {
    let (_dir, _snapshot, index) = demo_index();
    assert!(
        index
            .definitions()
            .all(|d| d.path.as_str().ends_with(".py"))
    );
}

#[test]
fn a_file_outside_a_module_name_defines_no_symbols() {
    let (_dir, _snapshot, index) = demo_index();
    let mut files = demo_files();
    files.push(("scripts/make-docs.py", "def run():\n    pass\n"));
    let (_dir2, snapshot) = snapshot_of(&files);
    let index2 = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    assert!(
        index2
            .definitions()
            .all(|d| d.path.as_str() != "scripts/make-docs.py")
    );
    assert_eq!(index2.definitions().count(), index.definitions().count());
}
