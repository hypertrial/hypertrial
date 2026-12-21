//! Symbol inventory and resolution on the fixture package.

mod common;

use common::{
    DEMO_BINDS, DEMO_CORE, DEMO_PROPS, DEMO_UNICODE, demo_files, line_exact, line_of,
    nth_line_exact, snapshot_of,
};
use hypertrial_contracts::{LineRange, Symbol};
use hypertrial_repository::{
    AmbiguityReason, BindingRole, Python, Resolution, Snapshot, SymbolIndex, SymbolKind, Unresolved,
};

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
fn a_name_defined_in_a_type_checking_branch_resolves_to_the_runtime_definition() {
    // `maybe` is defined under `if TYPE_CHECKING:` and again under `else:`. The `if` body never runs, so the name is
    // bound once, at runtime, and resolves to the `else` definition.
    let (_dir, _snapshot, index) = demo_index();
    let runtime_line = nth_line_exact(DEMO_CORE, "def maybe() -> None:", 1);
    match index.resolve(&sym("demo.core.maybe")) {
        Resolution::Defined(definition) => {
            assert_eq!(definition.lines.start(), runtime_line);
        }
        other => panic!("expected the runtime definition, got {other:?}"),
    }
}

#[test]
fn a_definition_rebound_by_import_resolves_to_the_import_target() {
    let (_dir, snapshot) = snapshot_of(&[
        ("src/demo/util.py", common::DEMO_UTIL),
        ("src/demo/binds.py", DEMO_BINDS),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    match index.resolve(&sym("demo.binds.later")) {
        Resolution::Defined(definition) => {
            assert_eq!(definition.symbol.as_str(), "demo.util.helper")
        }
        other => panic!("the later import wins, got {other:?}"),
    }
}

#[test]
fn a_name_rebound_by_assignment_is_reported_not_chosen() {
    let (_dir, snapshot) = snapshot_of(&[("src/demo/binds.py", DEMO_BINDS)]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    match index.resolve(&sym("demo.binds.helper")) {
        Resolution::Unresolved(Unresolved::Ambiguous { reason, bindings }) => {
            assert_eq!(reason, AmbiguityReason::RebindByAssignment);
            assert!(bindings.iter().any(|b| b.role == BindingRole::Assignment));
        }
        other => panic!("expected ambiguity by assignment, got {other:?}"),
    }
}

#[test]
fn a_name_bound_in_branches_is_reported_not_chosen() {
    let (_dir, snapshot) = snapshot_of(&[("src/demo/binds.py", DEMO_BINDS)]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    for name in ["demo.binds.branched", "demo.binds.maybe_helper"] {
        match index.resolve(&sym(name)) {
            Resolution::Unresolved(Unresolved::Ambiguous { reason, .. }) => {
                assert_eq!(reason, AmbiguityReason::BoundInBranches, "{name}");
            }
            other => panic!("{name}: expected ambiguity in branches, got {other:?}"),
        }
    }
}

#[test]
fn a_type_checking_import_does_not_bind_at_runtime() {
    let (_dir, snapshot) = snapshot_of(&[("src/demo/binds.py", DEMO_BINDS)]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    assert_eq!(
        index.resolve(&sym("demo.binds.TypeOnly")),
        Resolution::Unresolved(Unresolved::NoSuchSymbol)
    );
}

#[test]
fn a_property_chain_and_an_overload_are_one_symbol_each() {
    let (_dir, snapshot) = snapshot_of(&[("src/demo/props.py", DEMO_PROPS)]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    let size: Vec<_> = index
        .definitions()
        .filter(|d| d.symbol.as_str() == "demo.props.Box.size")
        .collect();
    assert_eq!(
        size.len(),
        1,
        "the getter, setter and deleter fold into one"
    );
    assert_eq!(
        size[0].lines,
        LineRange::new(
            line_of(DEMO_PROPS, "@property"),
            line_of(DEMO_PROPS, "del self._size")
        )
        .expect("range"),
        "the span covers every part"
    );
    assert!(size[0].property, "a folded property chain is a property");
    let pick: Vec<_> = index
        .definitions()
        .filter(|d| d.symbol.as_str() == "demo.props.pick")
        .collect();
    assert_eq!(
        pick.len(),
        1,
        "the overloads and the implementation fold into one"
    );
    assert_eq!(pick[0].lines.start(), line_of(DEMO_PROPS, "@overload"));
    assert_eq!(pick[0].lines.end(), line_of(DEMO_PROPS, "return x"));
    assert!(!pick[0].property, "an overload is not a property");
    assert!(matches!(
        index.resolve(&sym("demo.props.pick")),
        Resolution::Defined(_)
    ));
}

#[test]
fn a_definition_with_a_non_ascii_name_faults_alone() {
    let (_dir, snapshot) = snapshot_of(&[("src/demo/unicode.py", DEMO_UNICODE)]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    assert!(
        index
            .definitions()
            .any(|d| d.symbol.as_str() == "demo.unicode.ok")
    );
    assert!(
        index
            .definitions()
            .all(|d| !d.symbol.as_str().contains('\u{ef}'))
    );
    let faults = index.faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert_eq!(
        faults[0].line,
        Some(nth_line_exact(DEMO_UNICODE, "def na\u{ef}ve():", 1))
    );
}

#[test]
fn a_file_outside_a_module_name_is_a_fault_not_skipped() {
    let (_dir, snapshot) = snapshot_of(&[
        ("src/demo/__init__.py", ""),
        ("scripts/make-docs.py", "def run():\n    pass\n"),
        ("src/dém/odd.py", "x = 1\n"),
        ("__init__.py", "x = 1\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    let faulted: Vec<&str> = index.faults().iter().map(|f| f.path.as_str()).collect();
    assert!(faulted.contains(&"scripts/make-docs.py"), "{faulted:?}");
    assert!(faulted.contains(&"src/dém/odd.py"), "{faulted:?}");
    assert!(faulted.contains(&"__init__.py"), "{faulted:?}");
    assert!(
        index
            .definitions()
            .all(|d| d.path.as_str() != "scripts/make-docs.py")
    );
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

/// Resolves `name` in a module `demo.m` whose whole text is `text`.
fn resolve_in_module(text: &str, name: &str) -> Resolution {
    let (_dir, snapshot) = snapshot_of(&[("src/demo/m.py", text)]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    index.resolve(&sym(name))
}

/// The reason a resolution is ambiguous, or a panic naming what it was instead.
fn ambiguity(resolution: Resolution) -> AmbiguityReason {
    match resolution {
        Resolution::Unresolved(Unresolved::Ambiguous { reason, .. }) => reason,
        other => panic!("expected ambiguity, got {other:?}"),
    }
}

#[test]
fn every_module_level_binding_form_counts_against_a_definition() {
    // Each form rebinds `t` after `def t`, so `t` must not resolve to the definition.
    let forms = [
        ("for", "for t in range(3):\n    pass\n"),
        ("with", "with open('x') as t:\n    pass\n"),
        (
            "except",
            "try:\n    pass\nexcept ValueError as t:\n    pass\n",
        ),
        ("walrus", "(t := 3)\n"),
        ("del", "del t\n"),
        ("annotated", "t: int = 3\n"),
        ("augmented", "t += 1\n"),
        ("match", "match v:\n    case t:\n        pass\n"),
        ("type alias", "type t = int\n"),
    ];
    for (form, rebinding) in forms {
        let text = format!("def t():\n    pass\n\n{rebinding}");
        let reason = ambiguity(resolve_in_module(&text, "demo.m.t"));
        assert!(
            matches!(
                reason,
                AmbiguityReason::RebindByAssignment | AmbiguityReason::BoundInBranches
            ),
            "{form}: {reason:?}"
        );
    }
}

#[test]
fn an_annotation_without_a_value_does_not_bind() {
    let text = "def t():\n    pass\n\nt: int\n";
    assert!(matches!(
        resolve_in_module(text, "demo.m.t"),
        Resolution::Defined(_)
    ));
}

#[test]
fn a_member_of_a_name_bound_in_branches_is_ambiguous() {
    let text = "if c:\n    class D:\n        def m(self):\n            return 1\n\
                else:\n    class D:\n        def m(self):\n            return 2\n";
    assert_eq!(
        ambiguity(resolve_in_module(text, "demo.m.D.m")),
        AmbiguityReason::BoundInBranches
    );
}

#[test]
fn a_name_bound_in_one_branch_only_is_ambiguous() {
    let text = "if c:\n    def only():\n        return 1\n";
    assert_eq!(
        ambiguity(resolve_in_module(text, "demo.m.only")),
        AmbiguityReason::BoundInBranches
    );
}

#[test]
fn a_symbol_longer_than_the_contracts_limit_says_so() {
    let long = "a".repeat(150);
    let member = "b".repeat(150);
    let text = format!("class {long}:\n    def {member}(self):\n        return 1\n");
    let (_dir, snapshot) = snapshot_of(&[("src/demo/m.py", &text)]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    let faults = index.faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(faults[0].message.contains("256-byte limit"), "{faults:?}");
    assert!(
        !faults[0].message.contains("ASCII identifier"),
        "{faults:?}"
    );
    assert!(
        faults[0]
            .message
            .contains(&format!("demo.m.{long}.{member}")),
        "the fault names the symbol: {faults:?}"
    );
    assert!(
        index
            .definitions()
            .any(|d| d.symbol.as_str() == format!("demo.m.{long}")),
        "the class itself is within the limit"
    );
}

#[test]
fn a_class_records_its_bases_and_the_attributes_its_methods_assign() {
    let source = "from .base import Base\n\nclass Child(Base, pkg.Mixin, make()):\n    def __init__(self, n):\n        self.n = n\n        if n:\n            self.first, [self.second] = n, n\n    def grow(self):\n        self.third += 1\n        def inner(self):\n            self.hidden = 1\n\nclass Plain:\n    pass\n";
    let (_dir, snapshot) = snapshot_of(&[("src/demo/child.py", source)]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    let child = index
        .definitions()
        .find(|d| d.symbol.as_str() == "demo.child.Child")
        .expect("the class is indexed");
    assert_eq!(child.bases, ["Base", "pkg.Mixin", ""]);
    assert_eq!(child.instance_attributes, ["first", "n", "second", "third"]);
    let plain = index
        .definitions()
        .find(|d| d.symbol.as_str() == "demo.child.Plain")
        .expect("the class is indexed");
    assert!(plain.bases.is_empty());
    assert!(plain.instance_attributes.is_empty());
}

#[test]
fn a_cached_property_is_a_property() {
    let source = "import functools\n\nclass Box:\n    @functools.cached_property\n    def total(self):\n        return 1\n\n    @cached_property\n    def other(self):\n        return 2\n";
    let (_dir, snapshot) = snapshot_of(&[("src/demo/cached.py", source)]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    for name in ["total", "other"] {
        let symbol = format!("demo.cached.Box.{name}");
        let found = index
            .definitions()
            .find(|d| d.symbol.as_str() == symbol)
            .expect("the method is indexed");
        assert!(found.property, "{symbol} is a cached property");
        assert!(found.cached_property, "{symbol} is marked as cached");
    }
}

#[test]
fn a_plain_property_is_a_property_but_not_a_cached_one() {
    let source = "class Box:\n    @property\n    def size(self):\n        return 1\n\n    @size.setter\n    def size(self, value):\n        pass\n";
    let (_dir, snapshot) = snapshot_of(&[("src/demo/plain.py", source)]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    let found = index
        .definitions()
        .find(|d| d.symbol.as_str() == "demo.plain.Box.size")
        .expect("the property chain is indexed");
    assert!(found.property, "a folded property chain is a property");
    assert!(!found.cached_property, "a property chain is not cached");
}

#[test]
fn an_aliased_cached_property_is_not_certainly_a_property() {
    // The alias is not a name the engine knows, so the decorator is unknown: the definition is neither a property nor cached,
    // and the subject rule never reads it (O79).
    let source = "from functools import cached_property as cp\n\nclass Box:\n    @cp\n    def total(self):\n        return 1\n";
    let (_dir, snapshot) = snapshot_of(&[("src/demo/alias.py", source)]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    let found = index
        .definitions()
        .find(|d| d.symbol.as_str() == "demo.alias.Box.total")
        .expect("the method is indexed");
    assert!(
        !found.property,
        "an aliased cached_property is not known as a property"
    );
    assert!(
        !found.cached_property,
        "an aliased cached_property is not known as cached"
    );
    assert!(found.unknown_decorator, "the alias is an unknown decorator");
}

#[test]
fn a_cached_part_of_a_property_name_is_not_folded_into_the_property_chain() {
    // `cached_property` is not a chain part, so a cached definition that shares a name with a property is not folded into
    // it. Each keeps its own flags.
    let source = "import functools\n\nclass Box:\n    @property\n    def size(self):\n        return 1\n\n    @functools.cached_property\n    def size(self):\n        return 2\n";
    let (_dir, snapshot) = snapshot_of(&[("src/demo/chain.py", source)]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    let parts: Vec<_> = index
        .definitions()
        .filter(|d| d.symbol.as_str() == "demo.chain.Box.size")
        .collect();
    assert_eq!(parts.len(), 2, "the two definitions are not folded");
    assert_eq!(
        parts
            .iter()
            .filter(|d| d.property && !d.cached_property)
            .count(),
        1,
        "the property keeps its own flags"
    );
    assert_eq!(
        parts.iter().filter(|d| d.cached_property).count(),
        1,
        "the cached part keeps its own flags"
    );
}

#[test]
fn a_class_records_its_receiver_subscripted_bases_and_unknown_decorators() {
    let source = "from .base import Base\n\nclass Named(Base[int]):\n    def __init__(this, n):\n        this.n = n\n\n    @staticmethod\n    def make():\n        return 1\n\n    @plugin.register\n    def hooked(self):\n        return 2\n\nclass Dynamic:\n    def __init__(self):\n        setattr(self, 'x', 1)\n\nclass Mapped:\n    def __init__(self):\n        self.__dict__['y'] = 1\n";
    let (_dir, snapshot) = snapshot_of(&[("src/demo/named.py", source)]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    let find = |name: &str| {
        index
            .definitions()
            .find(|d| d.symbol.as_str() == name)
            .expect("the definition is indexed")
            .clone()
    };
    let named = find("demo.named.Named");
    assert_eq!(
        named.bases,
        ["Base"],
        "a subscripted base is the base it subscripts"
    );
    assert_eq!(
        named.instance_attributes,
        ["n"],
        "the first parameter is the receiver"
    );
    assert!(!named.unknown_decorator && !named.dynamic_attributes);
    assert!(
        !find("demo.named.Named.make").unknown_decorator,
        "staticmethod is known"
    );
    assert!(
        find("demo.named.Named.hooked").unknown_decorator,
        "an unknown decorator is recorded"
    );
    assert!(
        find("demo.named.Dynamic").dynamic_attributes,
        "setattr is dynamic"
    );
    assert!(
        find("demo.named.Mapped").dynamic_attributes,
        "__dict__ is dynamic"
    );
}

#[test]
fn a_name_a_star_import_may_bind_is_not_reported_as_missing() {
    // The package re-exports `Queue` with a star import, which binds names this scan cannot read. The name may be
    // bound there, so it is not reported as missing.
    let (_dir, snapshot) = snapshot_of(&[
        ("src/pkg/__init__.py", "from ._impl import *\n"),
        ("src/pkg/_impl.py", "class Queue:\n    pass\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    match index.resolve(&sym("pkg.Queue")) {
        Resolution::Unresolved(Unresolved::DynamicModule { path }) => {
            assert_eq!(path.as_str(), "src/pkg/__init__.py");
        }
        other => panic!("expected a dynamic module, got {other:?}"),
    }
    match index.resolve(&sym("pkg.Queue.put")) {
        Resolution::Unresolved(Unresolved::DynamicModule { .. }) => {}
        other => panic!("expected a dynamic module for a member, got {other:?}"),
    }
}

#[test]
fn a_member_of_a_class_in_a_star_importing_module_is_missing() {
    // The star import binds names in the module, not members of its classes, so the member is missing.
    let (_dir, snapshot) = snapshot_of(&[(
        "src/pkg/__init__.py",
        "from ._impl import *\n\n\nclass Local:\n    def go(self):\n        return 1\n",
    )]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    assert_eq!(
        index.resolve(&sym("pkg.Local.missing")),
        Resolution::Unresolved(Unresolved::NoSuchSymbol)
    );
}

#[test]
fn a_module_level_getattr_makes_its_missing_names_unknown() {
    let (_dir, snapshot) = snapshot_of(&[(
        "src/pkg/__init__.py",
        "def __getattr__(name):\n    raise AttributeError(name)\n",
    )]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    assert!(matches!(
        index.resolve(&sym("pkg.Anything")),
        Resolution::Unresolved(Unresolved::DynamicModule { .. })
    ));
}

#[test]
fn a_name_missing_from_a_module_without_a_star_import_is_still_missing() {
    let (_dir, snapshot) = snapshot_of(&[
        ("src/pkg/__init__.py", "from ._impl import Queue\n"),
        ("src/pkg/_impl.py", "class Queue:\n    pass\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    assert_eq!(
        index.resolve(&sym("pkg.Other")),
        Resolution::Unresolved(Unresolved::NoSuchSymbol)
    );
}

#[test]
fn a_re_export_cycle_is_too_many_hops_not_a_missing_name() {
    // `a.X` and `b.Y` re-export each other, so the hops run out. The name may resolve further, so it is not reported missing.
    let (_dir, snapshot) = snapshot_of(&[
        ("src/pkg/__init__.py", ""),
        ("src/pkg/a.py", "from .b import Y as X\n"),
        ("src/pkg/b.py", "from .a import X as Y\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    assert_eq!(
        index.resolve(&sym("pkg.a.X")),
        Resolution::Unresolved(Unresolved::TooManyHops)
    );
}

#[test]
fn a_binding_before_a_star_import_of_its_module_is_uncertain() {
    // The star import comes after `helper`, so it may rebind the name, and the name is not settled by its binding.
    let (_dir, snapshot) = snapshot_of(&[
        (
            "src/pkg/__init__.py",
            "def helper():\n    return 1\n\n\nfrom ._impl import *\n",
        ),
        ("src/pkg/_impl.py", "def other():\n    return 2\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    assert!(matches!(
        index.resolve(&sym("pkg.helper")),
        Resolution::Unresolved(Unresolved::DynamicModule { .. })
    ));
}

#[test]
fn a_binding_after_a_star_import_of_its_module_is_settled() {
    // The star import comes first, so the later definition is the one the name holds.
    let (_dir, snapshot) = snapshot_of(&[
        (
            "src/pkg/__init__.py",
            "from ._impl import *\n\n\ndef helper():\n    return 1\n",
        ),
        ("src/pkg/_impl.py", "def other():\n    return 2\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    match index.resolve(&sym("pkg.helper")) {
        Resolution::Defined(definition) => assert_eq!(definition.symbol.as_str(), "pkg.helper"),
        other => panic!("expected the definition, got {other:?}"),
    }
}

#[test]
fn a_redefinition_after_a_star_import_settles_the_name() {
    // The name is bound before and after the star import. The last binding comes after it, so the star cannot rebind it.
    let (_dir, snapshot) = snapshot_of(&[
        (
            "src/pkg/__init__.py",
            "def helper():\n    return 1\n\n\nfrom ._impl import *\n\n\ndef helper():\n    return 2\n",
        ),
        ("src/pkg/_impl.py", "def other():\n    return 3\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    assert!(matches!(
        index.resolve(&sym("pkg.helper")),
        Resolution::Defined(_)
    ));
}

#[test]
fn a_star_import_after_the_last_binding_leaves_the_name_uncertain() {
    // The second star import follows the only binding, so it may rebind `helper` after it.
    let (_dir, snapshot) = snapshot_of(&[
        (
            "src/pkg/__init__.py",
            "from ._impl import *\n\n\ndef helper():\n    return 1\n\n\nfrom ._other import *\n",
        ),
        ("src/pkg/_impl.py", "def other():\n    return 2\n"),
        ("src/pkg/_other.py", "def more():\n    return 3\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    assert!(matches!(
        index.resolve(&sym("pkg.helper")),
        Resolution::Unresolved(Unresolved::DynamicModule { .. })
    ));
}

#[test]
fn several_star_imports_before_the_last_binding_leave_the_name_settled() {
    let (_dir, snapshot) = snapshot_of(&[
        (
            "src/pkg/__init__.py",
            "from ._impl import *\nfrom ._other import *\n\n\ndef helper():\n    return 1\n",
        ),
        ("src/pkg/_impl.py", "def other():\n    return 2\n"),
        ("src/pkg/_other.py", "def more():\n    return 3\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    match index.resolve(&sym("pkg.helper")) {
        Resolution::Defined(definition) => assert_eq!(definition.symbol.as_str(), "pkg.helper"),
        other => panic!("expected the definition, got {other:?}"),
    }
}

#[test]
fn a_member_of_a_container_that_a_star_import_may_rebind_is_uncertain() {
    // `Queue` may be rebound by the star import after its definition, so `Queue.put` is not settled either.
    let (_dir, snapshot) = snapshot_of(&[
        (
            "src/pkg/__init__.py",
            "class Queue:\n    def put(self, item):\n        return item\n\n\nfrom ._impl import *\n",
        ),
        ("src/pkg/_impl.py", "def other():\n    return 2\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    assert!(matches!(
        index.resolve(&sym("pkg.Queue.put")),
        Resolution::Unresolved(Unresolved::DynamicModule { .. })
    ));
}

#[test]
fn a_re_export_chain_within_the_hop_limit_resolves() {
    // Eight modules re-export `X` in a chain, which is within the hops the engine follows.
    let files: Vec<(String, String)> = (0..8)
        .map(|k| {
            let body = if k == 0 {
                "def X():\n    return 1\n".to_owned()
            } else {
                format!("from .m{} import X\n", k - 1)
            };
            (format!("src/pkg/m{k}.py"), body)
        })
        .chain(std::iter::once((
            "src/pkg/__init__.py".to_owned(),
            String::new(),
        )))
        .collect();
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_str()))
        .collect();
    let (_dir, snapshot) = snapshot_of(&refs);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    assert!(matches!(
        index.resolve(&sym("pkg.m7.X")),
        Resolution::Defined(_)
    ));
}

#[test]
fn a_re_export_chain_of_one_less_than_the_hop_limit_resolves() {
    // Fifteen imports lead from `m15.X` to the definition in `m0`: the last name examined is the definition itself.
    let files = chain_of(16);
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_str()))
        .collect();
    let (_dir, snapshot) = snapshot_of(&refs);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    assert!(matches!(
        index.resolve(&sym("pkg.m15.X")),
        Resolution::Defined(_)
    ));
}

#[test]
fn a_re_export_chain_of_the_hop_limit_is_too_many_hops() {
    // Sixteen imports are one more than the engine follows, so the name is unsettled, not missing.
    let files = chain_of(17);
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_str()))
        .collect();
    let (_dir, snapshot) = snapshot_of(&refs);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    assert_eq!(
        index.resolve(&sym("pkg.m16.X")),
        Resolution::Unresolved(Unresolved::TooManyHops)
    );
}

/// `count` modules in one package, each re-exporting `X` from the one before, and `m0` defining it.
fn chain_of(count: usize) -> Vec<(String, String)> {
    (0..count)
        .map(|k| {
            let body = if k == 0 {
                "def X():\n    return 1\n".to_owned()
            } else {
                format!("from .m{} import X\n", k - 1)
            };
            (format!("src/pkg/m{k}.py"), body)
        })
        .chain(std::iter::once((
            "src/pkg/__init__.py".to_owned(),
            String::new(),
        )))
        .collect()
}

#[test]
fn a_module_named_by_two_files_leaves_its_names_uncertain() {
    // `pkg.mod` is `mod.py` and `mod/__init__.py` together, so which file binds a name is not known. The index reports
    // that as an ambiguity of the module, for every name under it.
    let (_dir, snapshot) = snapshot_of(&[
        ("src/pkg/__init__.py", ""),
        ("src/pkg/mod.py", "def helper():\n    return 1\n"),
        ("src/pkg/mod/__init__.py", "def other():\n    return 2\n"),
    ]);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    for name in ["pkg.mod.helper", "pkg.mod.absent"] {
        assert!(
            matches!(
                index.resolve(&sym(name)),
                Resolution::Unresolved(Unresolved::Ambiguous {
                    reason: AmbiguityReason::SeveralFiles,
                    ..
                })
            ),
            "{name}"
        );
    }
}

#[test]
fn a_re_export_chain_longer_than_the_hop_limit_is_too_many_hops_not_missing() {
    // Twenty modules re-export `X` in a chain with no cycle. The engine follows fewer hops than that, so the name is
    // unsettled, not reported missing.
    let files: Vec<(String, String)> = (0..20)
        .map(|k| {
            let body = if k == 0 {
                "def X():\n    return 1\n".to_owned()
            } else {
                format!("from .m{} import X\n", k - 1)
            };
            (format!("src/pkg/m{k}.py"), body)
        })
        .chain(std::iter::once((
            "src/pkg/__init__.py".to_owned(),
            String::new(),
        )))
        .collect();
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_str()))
        .collect();
    let (_dir, snapshot) = snapshot_of(&refs);
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");
    assert_eq!(
        index.resolve(&sym("pkg.m19.X")),
        Resolution::Unresolved(Unresolved::TooManyHops)
    );
}
