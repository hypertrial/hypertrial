//! Check traces: the model's body, failing control and witness, read by the contracts crate and then checked against the
//! symbol index and the subject.

use super::contract::{
    Flat, Hierarchy, Named, Unsearchable, flat_steps, harness_contract_in, names_subject,
    resolve_call_in, resolve_observation_in,
};
use hypertrial_contracts::{
    Check, Common, Method, Provenance, Record, RecordError, RecordId, Revision, Symbol, Trace,
};
use hypertrial_repository::{Resolution, SymbolIndex, SymbolKind};
use serde::de::IgnoredAny;

/// The identifier a check carries until the build allocates its real one. It is a valid identifier, so the contracts
/// parser accepts it.
pub const PENDING_ID: &str = "chk-pending";

/// Whether a check must name a subject the stub search can use (O75). The build requires it: a subject the search cannot use
/// is refused, and a shape (1) subject counts only its settled steps. `checks-change` runs its checks without the stub search,
/// so it does not require it, and neither rule applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StubSearch {
    /// The build: the O75 refusals and the strict subject rule apply.
    Required,
    /// No stub search: a subject is not refused for the search, and a shape (1) subject counts by the ordinary rule.
    NotRequired,
}

/// The stand-in for a trace that a probe record holds in the slots it does not read. It is a valid trace, so the record
/// around the trace being read parses whatever that trace is.
const PLACEHOLDER_TRACE: &str = r#"{"steps": [{"call": {"operation": "a.b", "args": []}, "expect": {"returns": null}, "observations": []}]}"#;

/// Parses a check from the model's three traces, each the text of its JSON (O94). The text of a trace is read by the contracts
/// parser through a check record, which is the only form it takes, so each trace is read in a probe record of its own. A trace
/// that is not one JSON object with no key repeated, or that its shape refuses, is refused with its name. The check's method is
/// `trace`, which the engine sets. The identifier is [`PENDING_ID`] until the caller replaces it.
pub fn parse_check(
    revision: &Revision,
    provenance: &Provenance,
    body: &str,
    failing_control: &str,
    witness: &str,
) -> Result<Check, String> {
    Ok(Check {
        common: Common {
            id: RecordId::new(PENDING_ID).map_err(|error| error.to_string())?,
            revision: revision.clone(),
            provenance: provenance.clone(),
        },
        method: Method::Trace,
        body: read_trace("body", body, revision, provenance)?,
        failing_control: read_trace("failing_control", failing_control, revision, provenance)?,
        witness: read_trace("witness", witness, revision, provenance)?,
    })
}

/// Reads one trace's text as the contracts parser reads a check's trace, in a probe record whose other traces are placeholders.
/// `slot` is the field the trace is read as, which the refusals name.
fn read_trace(
    slot: &str,
    text: &str,
    revision: &Revision,
    provenance: &Provenance,
) -> Result<Trace, String> {
    // The text must be one JSON value, so it sits in the probe unchanged. A syntax error is reported at its own position.
    serde_json::from_str::<IgnoredAny>(text)
        .map_err(|error| format!("the {slot} is not JSON: {error}"))?;
    let placed = |name: &str| {
        if name == slot {
            text
        } else {
            PLACEHOLDER_TRACE
        }
    };
    let probe = format!(
        "{{\"type\": \"check\", \"id\": {id}, \"revision\": {revision}, \"provenance\": {provenance}, \"method\": \"trace\", \"body\": {body}, \"failing_control\": {control}, \"witness\": {witness}}}",
        id = json_text(PENDING_ID)?,
        revision = json_text(revision.as_str())?,
        provenance = json_text(provenance)?,
        body = placed("body"),
        control = placed("failing_control"),
        witness = placed("witness"),
    );
    match Record::from_json(&probe) {
        Ok(Record::Check(check)) => Ok(match slot {
            "body" => check.body,
            "failing_control" => check.failing_control,
            _ => check.witness,
        }),
        Ok(_) => Err(format!("the {slot} is not read as a check")),
        // Only a repeated key is reported without serde's position, which is the probe's, not the trace's. Other syntax
        // errors, such as a number out of range or nesting past the limit, keep serde's text in full, so a lone surrogate
        // reports "at line 1 column 8".
        Err(RecordError::InvalidJson { reason }) if reason.contains("duplicate key") => {
            Err(format!(
                "the {slot} repeats a key: {}",
                reason.split(" at line ").next().unwrap_or(&reason)
            ))
        }
        Err(RecordError::InvalidJson { reason }) => {
            Err(format!("the {slot} is not read: {reason}"))
        }
        Err(error) => Err(error.to_string()),
    }
}

/// A value as JSON text, for the probe record.
fn json_text<T: serde::Serialize + ?Sized>(value: &T) -> Result<String, String> {
    serde_json::to_string(value).map_err(|error| error.to_string())
}

/// The engine's own rules for a parsed check: the body differs from its failing control, every operation of every trace
/// resolves to a definition inside `package`, the body, the failing control and the witness all call `subject` or a
/// member of it, or, when `subject` is a property, read it in an observation (O79), and each trace meets the static part of
/// the harness contract (`harness_contract`). A step that calls a plain property subject is refused: the harness reads a
/// property rather than calling it, so the step is written as an observation instead (O79, a named exception to the
/// principle). An assignment, a length and a step inside a repeat reach a subject as a call does (O90). The subject and the
/// operations are compared by the definitions they resolve to, so a call through the package's re-export of the subject
/// counts. With `StubSearch::Required`, a subject the search cannot stub is refused whatever the traces do, as the stage skips
/// it (O75). The rule is the engine's, so it can refuse a check the model wrote; it does not make the check true.
pub fn check_rules(
    index: &SymbolIndex,
    package: &str,
    subject: &Symbol,
    check: &Check,
    stubs: StubSearch,
) -> Result<(), String> {
    if check.body == check.failing_control {
        return Err("the body is the same trace as its failing control".to_owned());
    }
    // One hierarchy serves every operation and trace of the check, so each class order is computed once.
    let mut hierarchy = Hierarchy::new(index, package);
    for (name, trace) in traces(check) {
        for step in flat_steps(trace) {
            if let Flat::Call(call) = step {
                resolve_call_in(&mut hierarchy, call.call.operation.as_str())
                    .map_err(|reason| format!("the {name} {reason}"))?;
            }
        }
    }
    let resolved = resolved_subject(index, subject);
    // The same predicate decides the skip and the refusal here, so the stage and this rule agree. A subject the search cannot
    // stub is refused outright, since no check of it can give a verdict. A subject the strict subject rule skips (`Refused`)
    // is reached only by a settled step that calls it. Without the stub search, neither applies.
    let verdict = match stubs {
        StubSearch::Required => hierarchy.unsearchable(subject),
        StubSearch::NotRequired => None,
    };
    if let Some(Unsearchable::Unstubbable(reason)) = &verdict {
        return Err(format!("the subject {subject} is not checkable: {reason}"));
    }
    let strict = matches!(verdict, Some(Unsearchable::Refused(_)));
    let observed = observed_subject(index, subject);
    let class = is_class(index, subject);
    for (name, trace) in traces(check) {
        if observed == Observed::Plain && calls_property(&mut hierarchy, trace, &resolved) {
            return Err(format!(
                "the {name} calls {subject}, which is a property: the harness reads a property, so read it in an observation"
            ));
        }
        if !calls(
            index,
            &mut hierarchy,
            trace,
            &resolved,
            strict,
            observed,
            class,
        ) {
            return Err(format!("the {name} does not call the subject {subject}"));
        }
        harness_contract_in(&mut hierarchy, name, trace)?;
    }
    Ok(())
}

/// The three traces of a check, with the names the refusals use.
fn traces(check: &Check) -> [(&'static str, &Trace); 3] {
    [
        ("body", &check.body),
        ("failing control", &check.failing_control),
        ("witness", &check.witness),
    ]
}

/// The symbol the subject resolves to, as text, so that a re-exported name and the defining name compare equal. A subject
/// that does not resolve keeps its own text, which then matches nothing.
fn resolved_subject(index: &SymbolIndex, subject: &Symbol) -> String {
    match index.resolve(subject) {
        Resolution::Defined(definition) => definition.symbol.as_str().to_owned(),
        _ => subject.as_str().to_owned(),
    }
}

/// How an observation reads the subject, for the subject rule (O79). A subject that is not a property is never read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Observed {
    /// The subject is not a property, so an observation does not reach it.
    Never,
    /// A plain property: an observation that resolves to it is a settled read, as a call of a method is.
    Plain,
    /// A cached property, a non-data descriptor: an instance attribute of the same name shadows it, and its getter runs once
    /// per instance. A read that resolves to it, or that the engine cannot settle, is an unsettled read: it counts unless the
    /// strict rule applies, and the harness decides at run time (a shadowed or repeated read errors there).
    Cached,
}

/// How `subject` is read by an observation: a property, and whether it is a plain property or a cached one (O79). A
/// subject with an unknown decorator may be replaced, so it is never read.
fn observed_subject(index: &SymbolIndex, subject: &Symbol) -> Observed {
    match index.resolve(subject) {
        Resolution::Defined(definition)
            if definition.kind == SymbolKind::Method
                && definition.property
                && !definition.unknown_decorator =>
        {
            if definition.cached_property {
                Observed::Cached
            } else {
                Observed::Plain
            }
        }
        _ => Observed::Never,
    }
}

/// Whether some step of `trace` calls `subject`, or a member of it, by the symbols it stands for: a call by its operation, an
/// assignment by the property it sets (a setter runs), and a length by its class's `__len__` (O90). An observation of an
/// attribute reads `subject` as `observed` allows (O79). `subject` is the resolved symbol's text.
fn calls(
    index: &SymbolIndex,
    hierarchy: &mut Hierarchy<'_>,
    trace: &Trace,
    subject: &str,
    strict: bool,
    observed: Observed,
    class: bool,
) -> bool {
    flat_steps(trace).into_iter().any(|step| {
        let reaches = match step {
            Flat::Call(call) => resolve_call_in(hierarchy, call.call.operation.as_str())
                .is_ok_and(|named| counts_as_call(&named, subject, strict)),
            // An unsettled assignment may set a property of the subject, which runs its setter, or enter a class through its
            // member. No assignment runs a function or a method, so an unsettled name does not reach one (O90).
            Flat::Assign(assign) => resolve_observation_in(hierarchy, assign.assign.name.as_str())
                .is_some_and(|named| {
                    (!named.unsettled || observed != Observed::Never || class)
                        && counts_as_call(&named, subject, strict)
                }),
        };
        reaches
            || step
                .observations()
                .iter()
                .any(|observation| match &observation.read {
                    hypertrial_contracts::Observed::Attribute(attribute) => {
                        observed != Observed::Never
                            && resolve_observation_in(hierarchy, attribute.as_str()).is_some_and(
                                |named| counts_as_read(&named, subject, strict, observed),
                            )
                    }
                    hypertrial_contracts::Observed::Length(class) => {
                        resolve_call_in(hierarchy, &format!("{}.__len__", class.as_str()))
                            .is_ok_and(|named| counts_as_call(&named, subject, strict))
                    }
                    // A saved field is read through the kept result, whose class is not settled, so the harness decides (O74). For a
                    // property it counts as a read of the property the field's name matches. For a class it counts when the class
                    // has a property of that name, since the harness enters the class through its member. Neither counts under the
                    // strict rule.
                    hypertrial_contracts::Observed::Saved(reference) => {
                        !strict
                            && reference.field().is_some_and(|field| {
                                let name = field.as_str();
                                if observed != Observed::Never {
                                    name == subject.rsplit('.').next().unwrap_or(subject)
                                } else {
                                    class && class_has_property(index, subject, name)
                                }
                            })
                    }
                })
    })
}

/// Whether `subject` is a class of the package, which the harness enters through its members.
fn is_class(index: &SymbolIndex, subject: &Symbol) -> bool {
    matches!(index.resolve(subject), Resolution::Defined(definition) if definition.kind == SymbolKind::Class)
}

/// Whether the class `subject` has a property named `field`.
fn class_has_property(index: &SymbolIndex, subject: &str, field: &str) -> bool {
    Symbol::new(&format!("{subject}.{field}"))
        .is_ok_and(|member| observed_subject(index, &member) != Observed::Never)
}

/// Whether a resolved observation counts as a read of `subject` (O79). A plain property is read as a settled call would be. A
/// cached property's read counts as unsettled: an unsettled read counts unless the strict rule applies.
fn counts_as_read(named: &Named, subject: &str, strict: bool, observed: Observed) -> bool {
    match observed {
        Observed::Never => false,
        Observed::Plain => counts_as_call(named, subject, strict),
        Observed::Cached => !strict && (named.unsettled || names_subject(named, subject)),
    }
}

/// Whether some settled step of `trace` calls `subject` itself. Used for a plain property, which the harness reads and does not
/// call: a non-callable value is left unattempted (harness.py 404-405), so such a call cannot give a verdict (O79).
fn calls_property(hierarchy: &mut Hierarchy<'_>, trace: &Trace, subject: &str) -> bool {
    flat_steps(trace).into_iter().any(|step| match step {
        Flat::Call(call) => {
            resolve_call_in(hierarchy, call.call.operation.as_str()).is_ok_and(|named| {
                !named.unsettled && named.symbols.iter().any(|symbol| symbol == subject)
            })
        }
        Flat::Assign(_) => false,
    })
}

/// Whether a resolved step counts as a call of `subject`. An unsettled step may stand for the subject, so it counts, unless
/// `strict` (O75): for a subject the strict rule skips, only a settled step counts. A settled step counts when its symbols
/// name the subject.
fn counts_as_call(named: &Named, subject: &str, strict: bool) -> bool {
    if named.unsettled {
        !strict
    } else {
        names_subject(named, subject)
    }
}

#[cfg(test)]
mod check_rule_tests {
    use super::StubSearch;
    use crate::validate::contract::{harness_contract, resolve_call};
    use hypertrial_contracts::{Check, Provenance, Revision, Symbol};
    use hypertrial_repository::{Python, Snapshot, SymbolIndex};
    use serde_json::{Value, json};

    /// `parse_check` of the test's JSON values: each trace is written as its text, as the model writes it.
    fn parse_check(
        revision: &Revision,
        provenance: &Provenance,
        body: &Value,
        failing_control: &Value,
        witness: &Value,
    ) -> Result<Check, String> {
        super::parse_check(
            revision,
            provenance,
            &body.to_string(),
            &failing_control.to_string(),
            &witness.to_string(),
        )
    }

    /// `check_rules` as the build runs it, with the O75 refusals on.
    fn check_rules(
        index: &SymbolIndex,
        package: &str,
        subject: &Symbol,
        check: &Check,
    ) -> Result<(), String> {
        super::check_rules(index, package, subject, check, StubSearch::Required)
    }

    /// The package `pkg`. `queue.py` defines the class and `__init__.py` re-exports it, as the waiting-queue target does.
    /// The class has a constructor, a property, a dunder and a method, and the module has a function, so each rule is
    /// reached rather than caught by the refusal of a name that is not a definition.
    const QUEUE: &str = "\
class QueueFull(Exception):
    pass


def count_of(items):
    return len(items)


def fill(item):
    queue = WaitingQueue(1)
    queue.enqueue(item)
    return queue


class WaitingQueue:
    def __init__(self, capacity):
        self._capacity = capacity
        self._items = []

    @property
    def capacity(self):
        return self._capacity

    @property
    def size(self):
        return len(self._items)

    def enqueue(self, item):
        if len(self._items) >= self._capacity:
            raise QueueFull(item)
        self._items.append(item)

    def __len__(self):
        return len(self._items)
";

    /// The inheritance and constructor shapes: a base and a subclass that inherits both its constructor and a method, a
    /// class on `object`, a class whose base is outside the package, an instance attribute that shadows a method, a
    /// cached property, a property a subclass inherits, and a property with an unknown decorator.
    const DERIVED: &str = "\
import functools

from .queue import QueueFull


class Base:
    def __init__(self, capacity):
        self.capacity = capacity

    def enqueue(self, item):
        self.last = item


class Derived(Base):
    pass


class Plain(object):
    def __init__(self):
        self.count = 0

    def bump(self):
        self.count += 1

    @property
    def doubled(self):
        return self.count * 2


class PlainChild(Plain):
    pass


class Stale(QueueFull):
    def refresh(self):
        return 1


class Sub(Stale):
    def __init__(self, capacity):
        self.capacity = capacity

    def __new__(cls, capacity):
        return super().__new__(cls)


class Shadow(Base):
    def __init__(self):
        self.enqueue = None


class Lazy:
    def __init__(self):
        self.n = 1

    @functools.cached_property
    def total(self):
        return self.n


class Gauged:
    def __init__(self):
        self._level = 0

    @register
    @property
    def level(self):
        return self._level
";

    /// The bases and decorators the engine cannot see into, and the shapes it can: an `ABC` base, a subscripted package
    /// base, an external base, an exception base, a class whose first package base has an unknown base, a decorator the
    /// engine does not know, a class that sets attributes dynamically, and an instance attribute named by a first
    /// parameter that is not `self`.
    const BASES: &str = "\
import abc
from abc import ABC
from somelib import Thing
from plugins import register

from .derived import Base


class Queue(ABC):
    def __init__(self, capacity):
        self.capacity = capacity

    def put(self, item):
        self.last = item


class Stack(abc.ABC):
    def __init__(self):
        self.depth = 0

    def push(self, item):
        self.depth += 1


class Ints(Base[int]):
    pass


class Ext(Thing):
    def __init__(self):
        self.ready = True

    def ping(self):
        return 1


class Mixed(Ext, Base):
    pass


class Broken(ValueError):
    pass


class Quiet:
    def __init__(self):
        self.n = 0

    def _tick(self):
        self.n += 1


class Hooked:
    def __init__(self):
        self.n = 0

    @register
    def hook(self):
        return 1


class Loose:
    def __init__(self):
        setattr(self, 'label', 1)

    def label(self):
        return 2


class Shadowed:
    def __init__(me):
        me.bump = None

    def bump(me):
        return 1


class Mixin:
    def describe(self):
        return 'm'


class Err(ValueError, Mixin):
    pass


@register
class Enrolled:
    def __init__(self):
        self.n = 0


class Callback:
    def __init__(self, fn):
        self.handler = fn


Alias = Queue
";

    /// A diamond: `D(B, C)`, where `C` overrides `A.m`. Depth first would reach `A.m` through `B`.
    const DIAMOND: &str = "\
class A:
    def m(self):
        return 1


class C(A):
    def m(self):
        return 2


class B(A):
    pass


class D(B, C):
    pass
";

    fn index() -> SymbolIndex {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let source = dir.path().join("source");
        std::fs::create_dir_all(source.join("pkg")).expect("the package directory");
        std::fs::write(
            source.join("pkg/__init__.py"),
            "from .queue import QueueFull, WaitingQueue\n",
        )
        .expect("__init__.py");
        std::fs::write(source.join("pkg/queue.py"), QUEUE).expect("queue.py");
        std::fs::write(source.join("pkg/derived.py"), DERIVED).expect("derived.py");
        std::fs::write(source.join("pkg/bases.py"), BASES).expect("bases.py");
        std::fs::write(source.join("pkg/diamond.py"), DIAMOND).expect("diamond.py");
        let snapshot =
            Snapshot::copy_directory(&source, &dir.path().join("snapshot")).expect("the snapshot");
        SymbolIndex::build(&snapshot, &[&Python]).expect("the index")
    }

    fn subject() -> Symbol {
        Symbol::new("pkg.queue.WaitingQueue.enqueue").expect("a subject")
    }

    /// A step in the decoded shape the contracts parser reads: a call, its expectation and its observations.
    fn step(operation: &str, args: Value, expect: Value, observations: Value) -> Value {
        json!({
            "call": {"operation": operation, "args": args},
            "expect": expect,
            "observations": observations,
        })
    }

    fn construct() -> Value {
        step(
            "WaitingQueue.__init__",
            json!([2]),
            json!({"returns": null}),
            json!([]),
        )
    }

    fn enqueue(item: &str) -> Value {
        step(
            "WaitingQueue.enqueue",
            json!([item]),
            json!({"returns": null}),
            json!([]),
        )
    }

    fn observed(name: &str, value: Value) -> Value {
        json!({"name": name, "value": value})
    }

    /// A check whose body is `steps`. The control and the witness meet the contract, so only the body can be refused.
    fn check_with(steps: Vec<Value>) -> Check {
        let control = json!({"steps": [
            construct(),
            step("WaitingQueue.enqueue", json!(["a"]), json!({"raises": "pkg.queue.QueueFull"}), json!([])),
        ]});
        let witness = json!({"steps": [construct(), enqueue("a")]});
        parse_check(
            &Revision::new(&"a".repeat(40)).expect("a revision"),
            &Provenance::Engine,
            &json!({"steps": steps}),
            &control,
            &witness,
        )
        .expect("a check the parser reads")
    }

    fn refusal(steps: Vec<Value>) -> String {
        check_rules(&index(), "pkg", &subject(), &check_with(steps))
            .expect_err("the body is refused")
    }

    #[test]
    fn a_check_that_meets_the_contract_passes() {
        let body = vec![
            construct(),
            step(
                "WaitingQueue.enqueue",
                json!(["a"]),
                json!({"returns": null}),
                json!([observed("WaitingQueue.size", json!(1))]),
            ),
        ];
        assert_eq!(
            check_rules(&index(), "pkg", &subject(), &check_with(body)),
            Ok(())
        );
    }

    /// A check with one `raises` step in each trace, each raising the name given for its trace. The control's and the
    /// witness's arguments differ from the body's, so the traces differ.
    fn check_raising(names: [&str; 3]) -> Check {
        let raising = |args: Value, name: &str| {
            step(
                "WaitingQueue.enqueue",
                args,
                json!({"raises": name}),
                json!([]),
            )
        };
        let [body, control, witness] = names;
        parse_check(
            &Revision::new(&"a".repeat(40)).expect("a revision"),
            &Provenance::Engine,
            &json!({"steps": [construct(), raising(json!(["a"]), body)]}),
            &json!({"steps": [construct(), raising(json!(["b"]), control)]}),
            &json!({"steps": [construct(), raising(json!(["c"]), witness)]}),
        )
        .expect("a check the parser reads")
    }

    #[test]
    fn a_bare_package_class_in_raises_is_refused_in_each_trace_with_its_dotted_name() {
        // `QueueFull` is defined in `queue.py` and re-exported by the package's `__init__`, so the bare name resolves to it.
        let dotted = "pkg.queue.QueueFull";
        for (role, names) in [
            ("body", ["QueueFull", dotted, dotted]),
            ("failing control", [dotted, "QueueFull", dotted]),
            ("witness", [dotted, dotted, "QueueFull"]),
        ] {
            let reason = check_rules(&index(), "pkg", &subject(), &check_raising(names))
                .expect_err("the bare name is refused");
            assert!(reason.contains(&format!("the {role} raises")), "{reason}");
            assert!(
                reason.contains(&format!("step 2 `QueueFull` (write `{dotted}`)")),
                "{reason}"
            );
        }
    }

    #[test]
    fn a_dotted_package_name_a_bare_builtin_and_a_bare_name_matching_nothing_are_accepted() {
        // The defining module, the package's re-export and a dotted name without the package part all resolve for the harness.
        assert_eq!(
            check_rules(
                &index(),
                "pkg",
                &subject(),
                &check_raising(["pkg.queue.QueueFull", "pkg.QueueFull", "queue.QueueFull"]),
            ),
            Ok(())
        );
        // A bare builtin matches no package class, and a bare name that matches nothing is left to the runner.
        assert_eq!(
            check_rules(
                &index(),
                "pkg",
                &subject(),
                &check_raising(["ValueError", "NoSuchError", "pkg.queue.QueueFull"]),
            ),
            Ok(())
        );
    }

    /// The package `pkg` with `queue.py` as in `index`, and `kinds` as `kinds.py`. `__init__` re-exports `names` from it, so a
    /// bare name written for one of them resolves through the package.
    fn index_with_kinds(names: &str, kinds: &str) -> SymbolIndex {
        super::strict_subject_tests::index_of(&[
            (
                "pkg/__init__.py",
                &format!(
                    "from .queue import QueueFull, WaitingQueue\nfrom .kinds import {names}\n"
                ),
            ),
            ("pkg/queue.py", QUEUE),
            ("pkg/kinds.py", kinds),
        ])
    }

    #[test]
    fn a_bare_name_that_is_not_certainly_an_exception_class_is_accepted() {
        // A class with no exception base, and a class whose base the engine cannot see into, may not be exceptions, so the
        // harness decides (O77).
        let index = index_with_kinds(
            "Plain, Odd",
            "class Plain:\n    pass\n\n\nclass Odd(external.Base):\n    pass\n",
        );
        for name in ["Plain", "Odd"] {
            // The re-export resolves, so the rule is reached and the name is accepted for its class, not for a missing one.
            let symbol = Symbol::new(&format!("pkg.{name}")).expect("a symbol");
            assert!(
                matches!(
                    index.resolve(&symbol),
                    hypertrial_repository::Resolution::Defined(_)
                ),
                "{name} resolves through the package"
            );
            assert_eq!(
                check_rules(
                    &index,
                    "pkg",
                    &subject(),
                    &check_raising([name, "pkg.queue.QueueFull", "pkg.queue.QueueFull"])
                ),
                Ok(()),
                "{name}"
            );
        }
    }

    #[test]
    fn a_bare_class_with_an_unknown_decorator_is_accepted_and_an_undecorated_exception_is_refused()
    {
        let index = index_with_kinds(
            "Wrapped, Exact",
            "def decorate(cls):\n    return cls\n\n\n@decorate\nclass Wrapped(Exception):\n    pass\n\n\nclass Exact(Exception):\n    pass\n",
        );
        assert_eq!(
            check_rules(
                &index,
                "pkg",
                &subject(),
                &check_raising(["Wrapped", "pkg.queue.QueueFull", "pkg.queue.QueueFull"])
            ),
            Ok(())
        );
        // `Exact` is certainly an exception, so the same index refuses it: the rule is applied to this index.
        let reason = check_rules(
            &index,
            "pkg",
            &subject(),
            &check_raising(["Exact", "pkg.queue.QueueFull", "pkg.queue.QueueFull"]),
        )
        .expect_err("the bare name of an exception class is refused");
        assert!(reason.contains("write `pkg.kinds.Exact`"), "{reason}");
    }

    #[test]
    fn a_bare_name_of_a_builtin_exception_is_accepted_even_when_the_package_defines_a_class_of_that_name()
     {
        // The harness reads a bare name as a builtin, so the shadowing class does not make the name wrong (O77).
        let index = index_with_kinds("ValueError", "class ValueError(Exception):\n    pass\n");
        assert_eq!(
            check_rules(
                &index,
                "pkg",
                &subject(),
                &check_raising(["ValueError", "pkg.queue.QueueFull", "pkg.queue.QueueFull"])
            ),
            Ok(())
        );
    }

    #[test]
    fn a_bare_name_re_exported_from_outside_the_package_is_accepted() {
        // `Shared` is defined in another package of the snapshot and re-exported by `pkg`. The name resolves to a class outside
        // the package, which the rule leaves to the harness (O77).
        let index = super::strict_subject_tests::index_of(&[
            (
                "pkg/__init__.py",
                "from .queue import QueueFull, WaitingQueue\nfrom other.errors import Shared\n",
            ),
            ("pkg/queue.py", QUEUE),
            ("other/__init__.py", ""),
            ("other/errors.py", "class Shared(Exception):\n    pass\n"),
        ]);
        let resolved = index.resolve(&Symbol::new("pkg.Shared").expect("a symbol"));
        assert!(
            matches!(&resolved, hypertrial_repository::Resolution::Defined(definition) if definition.symbol.as_str() == "other.errors.Shared"),
            "the re-export resolves outside the package"
        );
        assert_eq!(
            check_rules(
                &index,
                "pkg",
                &subject(),
                &check_raising(["Shared", "pkg.queue.QueueFull", "pkg.queue.QueueFull"])
            ),
            Ok(())
        );
    }

    #[test]
    fn every_bare_package_exception_of_a_trace_is_named_in_one_reason_in_step_order() {
        let body = json!({"steps": [
            construct(),
            step("WaitingQueue.enqueue", json!(["a"]), json!({"raises": "QueueFull"}), json!([])),
            enqueue("b"),
            step("WaitingQueue.enqueue", json!(["c"]), json!({"raises": "QueueFull"}), json!([])),
        ]});
        let control = json!({"steps": [
            construct(),
            step("WaitingQueue.enqueue", json!(["d"]), json!({"raises": "pkg.queue.QueueFull"}), json!([])),
        ]});
        let witness = json!({"steps": [construct(), enqueue("e")]});
        let check = parse_check(
            &Revision::new(&"a".repeat(40)).expect("a revision"),
            &Provenance::Engine,
            &body,
            &control,
            &witness,
        )
        .expect("a check the parser reads");
        let reason = check_rules(&index(), "pkg", &subject(), &check).expect_err("refused");
        assert!(
            reason.contains(
                "step 2 `QueueFull` (write `pkg.queue.QueueFull`); step 4 `QueueFull` (write `pkg.queue.QueueFull`)"
            ),
            "{reason}"
        );
    }

    #[test]
    fn a_bare_class_on_a_builtin_exception_outside_the_first_fourteen_is_refused() {
        // `TimeoutError` is not among the fourteen builtin bases the engine first knew. A class on it is certainly an exception,
        // so its bare name is refused like any other package exception (O77).
        let index = index_with_kinds(
            "QueueTimeout",
            "class QueueTimeout(TimeoutError):\n    pass\n",
        );
        let reason = check_rules(
            &index,
            "pkg",
            &subject(),
            &check_raising(["QueueTimeout", "pkg.queue.QueueFull", "pkg.queue.QueueFull"]),
        )
        .expect_err("the bare name is refused");
        assert!(
            reason.contains("write `pkg.kinds.QueueTimeout`"),
            "{reason}"
        );
    }

    #[test]
    fn a_constructor_of_a_class_on_a_builtin_exception_outside_the_first_fourteen_is_refused() {
        // `constructor_owned` refuses the `__init__` a class inherits from a builtin exception (harness.py 363-372), and the
        // engine now reads `TimeoutError` as such a base, so the static rule refuses the construction.
        let index = index_with_kinds(
            "QueueTimeout",
            "class QueueTimeout(TimeoutError):\n    pass\n",
        );
        let body = json!({"steps": [
            construct(),
            enqueue("a"),
            step("kinds.QueueTimeout.__init__", json!([1]), json!({"returns": null}), json!([])),
        ]});
        let control = json!({"steps": [
            construct(),
            step("WaitingQueue.enqueue", json!(["b"]), json!({"raises": "pkg.queue.QueueFull"}), json!([])),
        ]});
        let witness = json!({"steps": [construct(), enqueue("c")]});
        let check = parse_check(
            &Revision::new(&"a".repeat(40)).expect("a revision"),
            &Provenance::Engine,
            &body,
            &control,
            &witness,
        )
        .expect("a check the parser reads");
        let reason = check_rules(&index, "pkg", &subject(), &check).expect_err("refused");
        assert!(
            reason.contains("constructed by code outside the package"),
            "{reason}"
        );
    }

    #[test]
    fn a_call_through_the_packages_re_export_calls_the_subject() {
        // The smoke run's failure: `WaitingQueue.enqueue` resolves to `pkg.queue.WaitingQueue.enqueue` through
        // `__init__.py`, but the text of the two names differs.
        let through_package = vec![construct(), enqueue("a")];
        assert_eq!(
            check_rules(&index(), "pkg", &subject(), &check_with(through_package)),
            Ok(())
        );
        // The defining module names the same definition.
        let through_module = vec![
            step(
                "queue.WaitingQueue.__init__",
                json!([2]),
                json!({"returns": null}),
                json!([]),
            ),
            step(
                "queue.WaitingQueue.enqueue",
                json!(["a"]),
                json!({"returns": null}),
                json!([]),
            ),
        ];
        assert_eq!(
            check_rules(&index(), "pkg", &subject(), &check_with(through_module)),
            Ok(())
        );
        // A name that is not a definition of the package is still refused.
        let outside = vec![
            construct(),
            step(
                "WaitingQueue.dequeue",
                json!([]),
                json!({"returns": null}),
                json!([]),
            ),
        ];
        assert!(refusal(outside).contains("is not a definition of the package"));
    }

    #[test]
    fn a_dunder_call_is_refused_because_the_harness_calls_public_names_only() {
        // The smoke run's failure: five checks called `__len__`. The class defines it, so the name resolves.
        let body = vec![
            construct(),
            enqueue("a"),
            step(
                "WaitingQueue.__len__",
                json!([]),
                json!({"returns": 1}),
                json!([]),
            ),
        ];
        let reason = refusal(body);
        assert!(reason.contains("__len__"), "{reason}");
        assert!(reason.contains("public names"), "{reason}");
    }

    #[test]
    fn a_bare_class_name_is_refused_because_a_class_is_constructed_by_init() {
        // The smoke run's failure: four checks used `queue.WaitingQueue` instead of `WaitingQueue.__init__`.
        let body = vec![
            step(
                "queue.WaitingQueue",
                json!([2]),
                json!({"returns": null}),
                json!([]),
            ),
            enqueue("a"),
        ];
        let reason = refusal(body);
        assert!(reason.contains("WaitingQueue.__init__"), "{reason}");
    }

    #[test]
    fn a_method_or_an_observation_before_the_construction_is_refused() {
        // The smoke run's failure: five checks called a method before any construction.
        let call_first = vec![enqueue("a"), construct()];
        let reason = refusal(call_first);
        assert!(
            reason.contains("before any WaitingQueue is constructed"),
            "{reason}"
        );
        // An observation reads the instance too, so it needs a construction before it in the trace. A module function
        // does not construct, so the observation after it has no instance.
        let observe_first = vec![
            step(
                "queue.count_of",
                json!(["a"]),
                json!({"returns": 1}),
                json!([observed("WaitingQueue.size", json!(0))]),
            ),
            construct(),
            enqueue("a"),
        ];
        let reason = refusal(observe_first);
        assert!(
            reason.contains("observes WaitingQueue.size before any WaitingQueue is constructed"),
            "{reason}"
        );
    }

    #[test]
    fn a_property_read_as_an_observation_is_accepted() {
        // The smoke run's failure: three checks called the property `capacity` as a method. The harness reads a property as
        // an attribute, so an observation of it is accepted.
        let body = vec![
            construct(),
            step(
                "WaitingQueue.enqueue",
                json!(["a"]),
                returns(),
                json!([observed("WaitingQueue.capacity", json!(2))]),
            ),
        ];
        assert!(harness_contract(&index(), "pkg", "body", &check_with(body).body).is_ok());
    }

    #[test]
    fn a_property_called_is_left_to_the_harness() {
        // The harness calls a property's value only when it is callable, and reads it otherwise (harness.py 418-441), so the
        // call is accepted here.
        let body = vec![
            construct(),
            step(
                "WaitingQueue.capacity",
                json!([]),
                json!({"returns": 2}),
                json!([]),
            ),
        ];
        assert!(harness_contract(&index(), "pkg", "body", &check_with(body).body).is_ok());
    }

    #[test]
    fn an_observation_is_named_class_dot_attribute() {
        // The smoke run's failure: eight checks named `capacity` or `len` without the class.
        let body = vec![
            construct(),
            step(
                "WaitingQueue.enqueue",
                json!(["a"]),
                json!({"returns": null}),
                json!([observed("capacity", json!(2))]),
            ),
        ];
        let reason = refusal(body);
        assert!(reason.contains("Class.attribute"), "{reason}");
    }

    fn returns() -> Value {
        json!({"returns": null})
    }

    /// Whether the contract accepts a body of `steps`, through the static rules alone.
    fn contract_of(steps: Vec<Value>) -> Result<(), String> {
        harness_contract(&index(), "pkg", "body", &check_with(steps).body)
    }

    /// The rules of a check whose subject is `subject`, with the three traces given.
    fn rules_for(
        subject: &str,
        body: Vec<Value>,
        control: Vec<Value>,
        witness: Vec<Value>,
    ) -> Result<(), String> {
        let check = parse_check(
            &Revision::new(&"a".repeat(40)).expect("a revision"),
            &Provenance::Engine,
            &json!({"steps": body}),
            &json!({"steps": control}),
            &json!({"steps": witness}),
        )
        .expect("a check the parser reads");
        check_rules(
            &index(),
            "pkg",
            &Symbol::new(subject).expect("a subject"),
            &check,
        )
    }

    #[test]
    fn a_property_subject_read_in_an_observation_counts_in_each_trace() {
        // O79: the subject is a property, so a step whose observation reads it counts as reaching the subject, in the body,
        // the failing control and the witness alike.
        let property = "pkg.queue.WaitingQueue.capacity";
        let reading = |value: i64| {
            vec![
                construct(),
                step(
                    "WaitingQueue.enqueue",
                    json!(["a"]),
                    returns(),
                    json!([observed("WaitingQueue.capacity", json!(value))]),
                ),
            ]
        };
        assert_eq!(
            rules_for(property, reading(2), reading(3), reading(4)),
            Ok(())
        );
    }

    #[test]
    fn a_property_subject_with_neither_a_call_nor_a_read_is_refused() {
        // A trace that only reads another property does not reach the subject. Each trace is refused in its own position,
        // with the other two valid, so each refusal is the one under test. The traces differ by value, as the body and the
        // failing control must.
        let subject = "pkg.queue.WaitingQueue.capacity";
        let reading = |value: i64| {
            vec![
                construct(),
                step(
                    "WaitingQueue.enqueue",
                    json!(["a"]),
                    returns(),
                    json!([observed("WaitingQueue.capacity", json!(value))]),
                ),
            ]
        };
        let other_property = vec![
            construct(),
            step(
                "WaitingQueue.enqueue",
                json!(["a"]),
                returns(),
                json!([observed("WaitingQueue.size", json!(1))]),
            ),
        ];
        assert_eq!(
            rules_for(subject, other_property.clone(), reading(3), reading(4)),
            Err("the body does not call the subject pkg.queue.WaitingQueue.capacity".to_owned())
        );
        assert_eq!(
            rules_for(subject, reading(2), other_property.clone(), reading(4)),
            Err(
                "the failing control does not call the subject pkg.queue.WaitingQueue.capacity"
                    .to_owned()
            )
        );
        assert_eq!(
            rules_for(subject, reading(2), reading(3), other_property),
            Err("the witness does not call the subject pkg.queue.WaitingQueue.capacity".to_owned())
        );
    }

    #[test]
    fn a_method_subject_read_in_an_observation_is_not_a_call() {
        // A method is read as a bound method, which is not a value the harness returns, so an observation of a method does not
        // reach the subject. Only a property subject takes its observations into account.
        let reading_method = vec![
            construct(),
            step(
                "queue.count_of",
                json!(["a"]),
                returns(),
                json!([observed("WaitingQueue.enqueue", json!(1))]),
            ),
        ];
        let enqueuing = vec![construct(), enqueue("a")];
        assert_eq!(
            rules_for(
                "pkg.queue.WaitingQueue.enqueue",
                reading_method,
                enqueuing.clone(),
                enqueuing,
            ),
            Err("the body does not call the subject pkg.queue.WaitingQueue.enqueue".to_owned())
        );
    }

    #[test]
    fn a_call_of_a_plain_property_subject_is_refused_at_the_stage() {
        // The harness leaves a call of a property unattempted, so a step that calls the subject is refused, with the
        // observation form as the reason (O79).
        let reading = |value: i64| {
            vec![
                construct(),
                step(
                    "WaitingQueue.enqueue",
                    json!(["a"]),
                    returns(),
                    json!([observed("WaitingQueue.capacity", json!(value))]),
                ),
            ]
        };
        let calling = vec![
            construct(),
            step(
                "WaitingQueue.capacity",
                json!([]),
                json!({"returns": 2}),
                json!([]),
            ),
        ];
        assert_eq!(
            rules_for(
                "pkg.queue.WaitingQueue.capacity",
                calling,
                reading(3),
                reading(4)
            ),
            Err(
                "the body calls pkg.queue.WaitingQueue.capacity, which is a property: the harness reads a property, so read it in an observation".to_owned()
            )
        );
    }

    #[test]
    fn a_call_of_a_plain_property_that_is_not_the_subject_is_not_refused() {
        // Only a call of the subject is refused. The body here calls `capacity`, another property, and reads the subject
        // `size` in an observation.
        let reading = |value: i64| {
            vec![
                construct(),
                step(
                    "WaitingQueue.enqueue",
                    json!(["a"]),
                    returns(),
                    json!([observed("WaitingQueue.size", json!(value))]),
                ),
            ]
        };
        let body = vec![
            construct(),
            step(
                "WaitingQueue.capacity",
                json!([]),
                json!({"returns": 2}),
                json!([]),
            ),
            step(
                "WaitingQueue.enqueue",
                json!(["a"]),
                returns(),
                json!([observed("WaitingQueue.size", json!(1))]),
            ),
        ];
        assert_eq!(
            rules_for("pkg.queue.WaitingQueue.size", body, reading(2), reading(3)),
            Ok(())
        );
    }

    #[test]
    fn a_cached_property_subject_read_in_an_observation_is_accepted_as_an_unsettled_read() {
        // A cached property is a non-data descriptor, so its read is unsettled, not certain (O79). The read counts, and the
        // harness decides at run time, where a shadowed or repeated read errors.
        let reading = |value: i64| {
            vec![step(
                "derived.Lazy.__init__",
                json!([]),
                returns(),
                json!([observed("derived.Lazy.total", json!(value))]),
            )]
        };
        assert_eq!(
            rules_for("pkg.derived.Lazy.total", reading(1), reading(2), reading(3)),
            Ok(())
        );
    }

    #[test]
    fn a_property_inherited_by_a_subclass_counts_when_it_is_observed_through_the_subclass() {
        // `PlainChild` inherits `Plain.doubled`, so an observation of `PlainChild.doubled` reads the base's property, and the
        // subject is the base's definition.
        let reading = |value: i64| {
            vec![step(
                "derived.PlainChild.__init__",
                json!([]),
                returns(),
                json!([observed("derived.PlainChild.doubled", json!(value))]),
            )]
        };
        assert_eq!(
            rules_for(
                "pkg.derived.Plain.doubled",
                reading(2),
                reading(3),
                reading(4)
            ),
            Ok(())
        );
    }

    #[test]
    fn a_property_with_an_unknown_decorator_is_not_certain_so_its_observation_is_not_a_call() {
        // A decorator the engine does not know may replace the property, so the subject is not certainly a property, and
        // its observation does not count (O79).
        let reading = |value: i64| {
            vec![step(
                "derived.Gauged.__init__",
                json!([]),
                returns(),
                json!([observed("derived.Gauged.level", json!(value))]),
            )]
        };
        assert_eq!(
            rules_for(
                "pkg.derived.Gauged.level",
                reading(0),
                reading(1),
                reading(2)
            ),
            Err("the body does not call the subject pkg.derived.Gauged.level".to_owned())
        );
    }

    #[test]
    fn a_trace_that_does_not_call_the_subject_is_refused() {
        let body = vec![step("queue.count_of", json!(["a"]), returns(), json!([]))];
        assert_eq!(
            refusal(body),
            "the body does not call the subject pkg.queue.WaitingQueue.enqueue"
        );
    }

    #[test]
    fn a_subject_reached_only_through_a_package_function_is_refused() {
        // The subject rule: a body calls the subject itself, so the stub search targets it. A package function that calls the
        // subject inside does not count as a call of it.
        let body = vec![step("queue.fill", json!(["a"]), returns(), json!([]))];
        assert_eq!(
            refusal(body),
            "the body does not call the subject pkg.queue.WaitingQueue.enqueue"
        );
    }

    #[test]
    fn a_method_inherited_from_a_package_base_counts_as_the_base_subject() {
        let body = vec![
            step("derived.Derived.__init__", json!([2]), returns(), json!([])),
            step(
                "derived.Derived.enqueue",
                json!(["a"]),
                returns(),
                json!([]),
            ),
        ];
        let control = vec![
            step("derived.Derived.__init__", json!([2]), returns(), json!([])),
            step(
                "derived.Derived.enqueue",
                json!(["b"]),
                returns(),
                json!([]),
            ),
        ];
        assert_eq!(
            rules_for("pkg.derived.Base.enqueue", body.clone(), control, body),
            Ok(())
        );
    }

    #[test]
    fn an_inherited_constructor_is_called_through_the_derived_class() {
        let steps = vec![
            step("derived.Derived.__init__", json!([2]), returns(), json!([])),
            step(
                "derived.Derived.enqueue",
                json!(["a"]),
                returns(),
                json!([]),
            ),
        ];
        assert_eq!(contract_of(steps), Ok(()));
        let named = resolve_call(&index(), "pkg", "derived.Derived.__init__").expect("it resolves");
        assert!(
            named
                .symbols
                .contains(&"pkg.derived.Base.__init__".to_owned()),
            "{:?}",
            named.symbols
        );
    }

    #[test]
    fn a_constructor_from_a_base_outside_the_package_is_refused_with_its_reason() {
        for operation in ["derived.Stale.__init__", "queue.QueueFull.__init__"] {
            let error = contract_of(vec![step(operation, json!([]), returns(), json!([]))])
                .expect_err("refused");
            assert!(
                error.contains("constructed by code outside the package")
                    && error.contains("Exception"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_class_on_object_is_constructed_and_its_attributes_are_read() {
        let steps = vec![
            step("derived.Plain.__init__", json!([]), returns(), json!([])),
            step(
                "derived.Plain.bump",
                json!([]),
                returns(),
                json!([
                    observed("derived.Plain.count", json!(1)),
                    observed("derived.Plain.doubled", json!(2))
                ]),
            ),
        ];
        assert_eq!(contract_of(steps), Ok(()));
    }

    #[test]
    fn a_package_prefixed_call_and_observation_are_read_without_the_package_part() {
        let steps = vec![
            step(
                "pkg.WaitingQueue.__init__",
                json!([2]),
                returns(),
                json!([]),
            ),
            step(
                "pkg.WaitingQueue.enqueue",
                json!(["a"]),
                returns(),
                json!([observed("pkg.WaitingQueue.size", json!(1))]),
            ),
        ];
        assert_eq!(contract_of(steps), Ok(()));
    }

    #[test]
    fn an_observation_naming_a_method_is_refused_unless_an_instance_attribute_shadows_it() {
        let method = vec![
            step("derived.Plain.__init__", json!([]), returns(), json!([])),
            step(
                "derived.Plain.bump",
                json!([]),
                returns(),
                json!([observed("derived.Plain.bump", json!(1))]),
            ),
        ];
        let error = contract_of(method).expect_err("refused");
        assert!(error.contains("is a method, not an attribute"), "{error}");
        let shadowed = vec![step(
            "derived.Shadow.__init__",
            json!([]),
            returns(),
            json!([observed("derived.Shadow.enqueue", json!(1))]),
        )];
        assert_eq!(contract_of(shadowed), Ok(()));
    }

    #[test]
    fn a_cached_property_is_read_as_an_observation_and_its_call_is_left_to_the_harness() {
        // A cached property is a property too: read as an observation, and called only when its value is callable.
        let call = vec![
            step("derived.Lazy.__init__", json!([]), returns(), json!([])),
            step("derived.Lazy.total", json!([]), returns(), json!([])),
        ];
        assert_eq!(contract_of(call), Ok(()));
        let read = vec![step(
            "derived.Lazy.__init__",
            json!([]),
            returns(),
            json!([observed("derived.Lazy.total", json!(1))]),
        )];
        assert_eq!(contract_of(read), Ok(()));
    }

    #[test]
    fn an_observation_of_a_private_or_dunder_name_is_refused() {
        for name in ["WaitingQueue._capacity", "WaitingQueue.__len__"] {
            let error = contract_of(vec![step(
                "WaitingQueue.__init__",
                json!([2]),
                returns(),
                json!([observed(name, json!(1))]),
            )])
            .expect_err("refused");
            assert!(
                error.contains("an observation names public names"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_trace_longer_than_the_harness_runs_is_refused() {
        assert_eq!(contract_of(vec![construct(); 200]), Ok(()));
        // The contracts crate refuses 201 written steps when the check is parsed, so the harness contract is not asked.
        let body = json!({"steps": vec![construct(); 201]});
        let parsed = parse_check(
            &Revision::new(&"a".repeat(40)).expect("a revision"),
            &Provenance::Engine,
            &body,
            &json!({"steps": [construct()]}),
            &json!({"steps": [construct()]}),
        );
        assert!(parsed.is_err_and(|reason| reason.contains("at most 200 steps")));
    }

    #[test]
    fn a_constructor_step_is_accepted_first_or_in_the_middle_of_a_trace() {
        let middle = vec![
            construct(),
            step("derived.Derived.__init__", json!([2]), returns(), json!([])),
            step(
                "derived.Derived.enqueue",
                json!(["a"]),
                returns(),
                json!([]),
            ),
        ];
        assert_eq!(contract_of(middle), Ok(()));
    }

    #[test]
    fn a_dunder_init_that_is_not_the_last_part_of_a_name_is_refused() {
        for name in [
            "__init__.WaitingQueue",
            "WaitingQueue.__init__.size",
            "pkg.__init__.WaitingQueue",
        ] {
            assert!(
                contract_of(vec![step(name, json!([]), returns(), json!([]))]).is_err(),
                "{name} is refused"
            );
        }
    }

    #[test]
    fn a_method_past_a_builtin_exception_base_is_unsettled_and_accepted() {
        // The order past a builtin exception is approximate, so `describe`, which `Mixin` defines, is unsettled and accepted.
        // The constructor is certain: `ValueError` comes first, and the harness refuses the exception's `__init__`.
        assert_eq!(
            contract_of(vec![step(
                "bases.Err.describe",
                json!([]),
                returns(),
                json!([])
            )]),
            Ok(())
        );
        let refused = contract_of(vec![step(
            "bases.Err.__init__",
            json!([]),
            returns(),
            json!([]),
        )])
        .expect_err("refused");
        assert!(refused.contains("ValueError"), "{refused}");
    }

    #[test]
    fn a_bare_class_with_an_unknown_decorator_is_accepted() {
        // The decorator may return something other than the class, so the bare name is not refused.
        assert_eq!(
            contract_of(vec![step(
                "bases.Enrolled",
                json!([]),
                returns(),
                json!([])
            )]),
            Ok(())
        );
    }

    #[test]
    fn a_name_that_may_be_a_callable_instance_attribute_is_accepted_and_a_missing_one_refused() {
        // `handler` is not a method, but an instance attribute of that name may be callable, and the harness calls it.
        let read = vec![
            step(
                "bases.Callback.__init__",
                json!(["f"]),
                returns(),
                json!([]),
            ),
            step("bases.Callback.handler", json!([]), returns(), json!([])),
        ];
        assert_eq!(contract_of(read), Ok(()));
        let refused = contract_of(vec![step(
            "bases.Callback.missing",
            json!([]),
            returns(),
            json!([]),
        )])
        .expect_err("refused");
        assert!(
            refused.contains("is not a definition of the package"),
            "{refused}"
        );
    }

    #[test]
    fn a_constructor_from_a_builtin_exception_base_is_refused_by_the_static_rules() {
        // The constructor rule is certain: `QueueFull` is constructed by `Exception.__init__`, which the package does not own.
        let refused = contract_of(vec![step(
            "queue.QueueFull.__init__",
            json!(["a"]),
            returns(),
            json!([]),
        )])
        .expect_err("refused");
        assert!(
            refused.contains("constructed by code outside the package"),
            "{refused}"
        );
    }

    #[test]
    fn a_check_on_a_class_is_refused_as_not_checkable_before_the_static_rules() {
        // A check of `QueueFull`, a class, is refused as not checkable (shape 4, harness.py 586), before the static rules
        // read its calls. The class is never stubbed, so no check of it can give a verdict.
        let body = vec![step("queue.QueueFull", json!(["a"]), returns(), json!([]))];
        let control = vec![step("queue.QueueFull", json!(["b"]), returns(), json!([]))];
        let refused =
            rules_for("pkg.queue.QueueFull", body.clone(), control, body).expect_err("refused");
        assert!(refused.contains("is not checkable"), "{refused}");
        assert!(
            refused.contains("the search cannot stub a class"),
            "{refused}"
        );
    }

    #[test]
    fn a_long_model_text_is_cut_in_a_refusal() {
        let error = resolve_call(&index(), "pkg", &"a".repeat(400)).expect_err("refused");
        assert!(
            error.len() < 320 && error.contains("..., which is not a definition"),
            "{error}"
        );
    }

    #[test]
    fn an_abc_base_keeps_its_constructor_and_its_methods() {
        let steps = vec![
            step("bases.Queue.__init__", json!([3]), returns(), json!([])),
            step(
                "bases.Queue.put",
                json!(["a"]),
                returns(),
                json!([observed("bases.Queue.last", json!(1))]),
            ),
            step("bases.Stack.__init__", json!([]), returns(), json!([])),
            step("bases.Stack.push", json!(["a"]), returns(), json!([])),
        ];
        assert_eq!(contract_of(steps), Ok(()));
    }

    #[test]
    fn a_subscripted_package_base_resolves_through_the_base() {
        let steps = vec![
            step("bases.Ints.__init__", json!([2]), returns(), json!([])),
            step("bases.Ints.enqueue", json!(["a"]), returns(), json!([])),
        ];
        assert_eq!(contract_of(steps.clone()), Ok(()));
        let named = resolve_call(&index(), "pkg", "bases.Ints.enqueue").expect("it resolves");
        assert!(!named.unsettled);
        assert!(
            named
                .symbols
                .contains(&"pkg.derived.Base.enqueue".to_owned()),
            "{:?}",
            named.symbols
        );
        let control = vec![
            step("bases.Ints.__init__", json!([2]), returns(), json!([])),
            step("bases.Ints.enqueue", json!(["b"]), returns(), json!([])),
        ];
        assert_eq!(
            rules_for("pkg.derived.Base.enqueue", steps.clone(), control, steps),
            Ok(())
        );
    }

    #[test]
    fn an_unknown_external_base_is_not_refused() {
        let steps = vec![
            step("bases.Ext.__init__", json!([]), returns(), json!([])),
            step("bases.Ext.ping", json!([]), returns(), json!([])),
            step("bases.Ext.elsewhere", json!([]), returns(), json!([])),
        ];
        assert_eq!(contract_of(steps), Ok(()));
        assert!(
            resolve_call(&index(), "pkg", "bases.Ext.elsewhere")
                .expect("it resolves")
                .unsettled
        );
    }

    #[test]
    fn an_exception_base_constructor_is_refused_by_the_static_rules() {
        let error = contract_of(vec![step(
            "bases.Broken.__init__",
            json!([]),
            returns(),
            json!([]),
        )])
        .expect_err("refused");
        assert!(
            error.contains("constructed by code outside the package")
                && error.contains("ValueError"),
            "{error}"
        );
    }

    #[test]
    fn an_unknown_base_of_a_package_base_makes_the_inherited_member_unsettled() {
        let steps = vec![
            step("bases.Mixed.__init__", json!([]), returns(), json!([])),
            step("bases.Mixed.enqueue", json!(["a"]), returns(), json!([])),
        ];
        assert_eq!(contract_of(steps.clone()), Ok(()));
        assert!(
            resolve_call(&index(), "pkg", "bases.Mixed.enqueue")
                .expect("it resolves")
                .unsettled,
            "the unknown base comes first, so the name may be its own"
        );
        let control = vec![
            step("bases.Mixed.__init__", json!([]), returns(), json!([])),
            step("bases.Mixed.enqueue", json!(["b"]), returns(), json!([])),
        ];
        assert_eq!(
            rules_for("pkg.derived.Base.enqueue", steps.clone(), control, steps),
            Ok(())
        );
    }

    #[test]
    fn a_single_underscore_call_is_refused_as_a_private_name() {
        let error = contract_of(vec![
            step("bases.Quiet.__init__", json!([]), returns(), json!([])),
            step("bases.Quiet._tick", json!([]), returns(), json!([])),
        ])
        .expect_err("refused");
        assert!(error.contains("which has _tick"), "{error}");
    }

    #[test]
    fn a_diamond_resolves_by_the_c3_order_not_depth_first() {
        let body = vec![
            step("diamond.D.__init__", json!([]), returns(), json!([])),
            step("diamond.D.m", json!([]), returns(), json!([])),
        ];
        let control = vec![
            step("diamond.D.__init__", json!([]), returns(), json!([])),
            step("diamond.D.m", json!([]), returns(), json!([])),
            step("diamond.D.m", json!([]), returns(), json!([])),
        ];
        assert_eq!(
            rules_for(
                "pkg.diamond.C.m",
                body.clone(),
                control.clone(),
                body.clone()
            ),
            Ok(())
        );
        assert_eq!(
            rules_for("pkg.diamond.A.m", body.clone(), control, body),
            Err("the body does not call the subject pkg.diamond.A.m".to_owned())
        );
    }

    #[test]
    fn a_name_bound_by_assignment_is_unsettled_and_accepted() {
        // `Alias = Queue` is not a definition, so the engine cannot tell what the name stands for. The harness calls it.
        let steps = vec![
            step("bases.Alias.__init__", json!([3]), returns(), json!([])),
            step("bases.Alias.put", json!(["a"]), returns(), json!([])),
        ];
        assert_eq!(contract_of(steps), Ok(()));
        assert!(
            resolve_call(&index(), "pkg", "bases.Alias.put")
                .expect("it resolves")
                .unsettled
        );
    }

    #[test]
    fn an_unknown_decorator_makes_a_name_unsettled_not_a_method() {
        let steps = vec![
            step(
                "bases.Hooked.__init__",
                json!([]),
                returns(),
                json!([observed("bases.Hooked.hook", json!(1))]),
            ),
            step("bases.Hooked.hook", json!([]), returns(), json!([])),
        ];
        assert_eq!(contract_of(steps), Ok(()));
        assert!(
            resolve_call(&index(), "pkg", "bases.Hooked.hook")
                .expect("it resolves")
                .unsettled
        );
    }

    #[test]
    fn a_class_that_sets_attributes_dynamically_may_carry_its_method_as_an_attribute() {
        let steps = vec![step(
            "bases.Loose.__init__",
            json!([]),
            returns(),
            json!([observed("bases.Loose.label", json!(2))]),
        )];
        assert_eq!(contract_of(steps), Ok(()));
    }

    #[test]
    fn an_instance_attribute_named_by_a_first_parameter_shadows_the_method() {
        let steps = vec![step(
            "bases.Shadowed.__init__",
            json!([]),
            returns(),
            json!([observed("bases.Shadowed.bump", json!(1))]),
        )];
        assert_eq!(contract_of(steps), Ok(()));
    }
}

/// The strict subject rule for a subject that shape (1) skips (O75, owner-confirmed 2026-12-20): only a settled direct
/// call counts as reaching it, so a class-body alias, an instance attribute, an unknown decorator or another unsettled
/// name is refused. The skip and the rule read one predicate, `Hierarchy::unsearchable`. A subject whose last name is not
/// public is skipped by that name alone, as the stub search cannot stub it (`Unstubbable`), so no reach is read for it.
#[cfg(test)]
mod strict_subject_tests {
    use super::{StubSearch, counts_as_call};
    use crate::validate::contract::{Hierarchy, Named, Unsearchable};
    use hypertrial_contracts::{Check, Provenance, Revision, Symbol};
    use hypertrial_repository::{Python, Snapshot, SymbolIndex};
    use serde_json::{Value, json};

    /// `parse_check` of the test's JSON values: each trace is written as its text, as the model writes it.
    fn parse_check(
        revision: &Revision,
        provenance: &Provenance,
        body: &Value,
        failing_control: &Value,
        witness: &Value,
    ) -> Result<Check, String> {
        super::parse_check(
            revision,
            provenance,
            &body.to_string(),
            &failing_control.to_string(),
            &witness.to_string(),
        )
    }

    /// `check_rules` as the build runs it, with the O75 refusals on.
    fn check_rules(
        index: &SymbolIndex,
        package: &str,
        subject: &Symbol,
        check: &Check,
    ) -> Result<(), String> {
        super::check_rules(index, package, subject, check, StubSearch::Required)
    }

    /// An exception class with a method (shape 1) and a subclass that inherits it, a private method reached by an instance
    /// attribute, a class-body alias of the exception method, a normal method with an instance attribute to reach it by, a
    /// module-level function with a private re-export, and a private class with a public subclass.
    const MODULE: &str = "class Stale(Exception):
    def refresh(self):
        return 1


class Sub(Stale):
    pass


class Quiet:
    def __init__(self):
        self.tick = self._tick

    def _tick(self):
        return 1

    def run(self):
        return 2


class Other:
    refresh_alias = Stale.refresh

    def __init__(self):
        pass


def helper():
    return 3


def _h():
    return 5


class _Hidden:
    def run(self):
        return 4


class Pub(_Hidden):
    pass
";

    fn index() -> SymbolIndex {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let source = dir.path().join("source");
        std::fs::create_dir_all(source.join("pkg")).expect("the package directory");
        std::fs::write(
            source.join("pkg/__init__.py"),
            "from .mod import Other, Pub, Quiet, Stale\nfrom .mod import helper as _helper\nfrom .mod import _h as h\n",
        )
        .expect("__init__.py");
        std::fs::write(source.join("pkg/mod.py"), MODULE).expect("mod.py");
        let snapshot =
            Snapshot::copy_directory(&source, &dir.path().join("snapshot")).expect("the snapshot");
        SymbolIndex::build(&snapshot, &[&Python]).expect("the index")
    }

    fn step(operation: &str) -> Value {
        json!({
            "call": {"operation": operation, "args": []},
            "expect": {"returns": null},
            "observations": [],
        })
    }

    fn rules(
        index: &SymbolIndex,
        subject: &str,
        body: Vec<Value>,
        control: Vec<Value>,
        witness: Vec<Value>,
    ) -> Result<(), String> {
        let check = parse_check(
            &Revision::new(&"a".repeat(40)).expect("a revision"),
            &Provenance::Engine,
            &json!({"steps": body}),
            &json!({"steps": control}),
            &json!({"steps": witness}),
        )
        .expect("a check the parser reads");
        check_rules(
            index,
            "pkg",
            &Symbol::new(subject).expect("a subject"),
            &check,
        )
    }

    /// A trace of `steps` with a last step that constructs `Quiet`. A check's control must differ from its body, and this
    /// step lets each test judge its body alone: `check_rules` judges the body first, and names it in the refusal.
    fn with_construction(steps: &[Value]) -> Vec<Value> {
        let mut traced = steps.to_vec();
        traced.push(step("Quiet.__init__"));
        traced
    }

    fn unsearchable(index: &SymbolIndex, subject: &str) -> Option<Unsearchable> {
        Hierarchy::new(index, "pkg").unsearchable(&Symbol::new(subject).expect("a symbol"))
    }

    #[test]
    fn a_public_alias_of_a_strict_subject_does_not_count_as_a_call() {
        let index = index();
        // A shape (1) subject with an unsettled step that reaches it by a class-body alias. The strict rule refuses such a
        // check, by policy and not by the harness alone.
        let subject = "pkg.mod.Stale.refresh";
        assert!(
            matches!(
                unsearchable(&index, subject),
                Some(Unsearchable::Refused(_))
            ),
            "{subject} is skipped by the strict rule"
        );
        let construct = step("Other.__init__");
        let error = rules(
            &index,
            subject,
            vec![construct.clone(), step("Other.refresh_alias")],
            vec![
                construct.clone(),
                step("Other.refresh_alias"),
                step("Other.refresh_alias"),
            ],
            vec![construct.clone(), step("Other.refresh_alias")],
        )
        .expect_err("a strict subject's check through an alias is refused");
        assert!(
            error.contains("does not call the subject"),
            "{subject}: {error}"
        );
    }

    #[test]
    fn an_unsettled_step_with_symbols_reaching_a_strict_subject_is_not_counted() {
        // The resolver gives an unsettled step no symbols of its own, but a constructor with an unsettled `__new__` keeps the
        // symbols of its `__init__`. The strict rule reads only a settled step, so such a step never counts.
        let subject = "pkg.mod.Stale.refresh";
        let reaching = Named {
            symbols: vec![subject.to_owned()],
            unsettled: true,
        };
        assert!(!counts_as_call(&reaching, subject, true));
        assert!(counts_as_call(&reaching, subject, false));
        let settled = Named {
            symbols: vec![subject.to_owned()],
            unsettled: false,
        };
        assert!(counts_as_call(&settled, subject, true));
    }

    #[test]
    fn the_same_unsettled_step_for_a_normal_subject_is_accepted() {
        let index = index();
        let subject = "pkg.mod.Quiet.run";
        assert_eq!(unsearchable(&index, subject), None, "{subject} is asked");
        let construct = step("Quiet.__init__");
        assert_eq!(
            rules(
                &index,
                subject,
                vec![construct.clone(), step("Quiet.tick")],
                vec![construct.clone(), step("Quiet.tick"), step("Quiet.tick")],
                vec![construct.clone(), step("Quiet.tick")],
            ),
            Ok(())
        );
    }

    #[test]
    fn an_unsettled_step_does_not_excuse_the_construction_of_a_builtin_exception_class() {
        // `Quiet.tick` is unsettled and does not construct `Stale`. The harness refuses a construction of `Stale` from outside
        // the package, so no unsettled step builds it, and the method's instance is missing.
        let index = index();
        let subject = "pkg.mod.Stale.refresh";
        assert!(matches!(
            unsearchable(&index, subject),
            Some(Unsearchable::Refused(_))
        ));
        let body = vec![step("Quiet.tick"), step("Stale.refresh")];
        let traced = with_construction(&body);
        let error =
            rules(&index, subject, body, traced.clone(), traced).expect_err("the check is refused");
        assert!(error.starts_with("the body"), "{error}");
        assert!(error.contains("before any Stale is constructed"), "{error}");
    }

    #[test]
    fn an_unsettled_step_still_excuses_the_construction_of_a_constructible_class() {
        // `Quiet` has a package `__init__`, so an unsettled step may have built it, and `Quiet.run` is asked and accepted.
        let index = index();
        let subject = "pkg.mod.Quiet.run";
        let body = vec![step("Quiet.tick"), step("Quiet.run")];
        let traced = with_construction(&body);
        assert_eq!(rules(&index, subject, body, traced.clone(), traced), Ok(()));
    }

    #[test]
    fn a_private_re_export_is_skipped_by_its_own_name_and_its_definition_is_asked() {
        // `pkg._helper` is a private re-export of `pkg.mod.helper`. The search stubs the subject as written, `pkg._helper`,
        // which is not a public name, so it is skipped. The stub of `pkg.mod.helper` can be installed, so that is asked.
        let index = index();
        assert!(
            matches!(
                unsearchable(&index, "pkg._helper"),
                Some(Unsearchable::Unstubbable(_))
            ),
            "pkg._helper is skipped by its own name"
        );
        let subject = "pkg.mod.helper";
        assert_eq!(unsearchable(&index, subject), None, "{subject} is asked");
        let body = vec![step("mod.helper")];
        let traced = with_construction(&body);
        assert_eq!(rules(&index, subject, body, traced.clone(), traced), Ok(()));
    }

    #[test]
    fn a_private_class_is_skipped_whatever_public_name_reaches_it() {
        // `Pub` is a public subclass of the private `_Hidden`, so `Pub.run` reaches `_Hidden.run`. The class is still skipped
        // by its own name, since the stub search cannot stub `pkg.mod._Hidden`. Its public method is stubbable, so it is asked.
        let index = index();
        assert!(
            matches!(
                unsearchable(&index, "pkg.mod._Hidden"),
                Some(Unsearchable::Unstubbable(_))
            ),
            "pkg.mod._Hidden is skipped by its own name"
        );
        assert_eq!(unsearchable(&index, "pkg.mod._Hidden.run"), None);
    }

    #[test]
    fn a_public_name_that_reaches_an_unstubbable_subject_is_refused_by_check_rules() {
        // `pkg.h` is a public re-export of the private `pkg.mod._h`. The call `h` settles to `_h`, so a settled call would
        // count. The search cannot stub `pkg.mod._h`, so no check of it can give a verdict, and the rule refuses it.
        let index = index();
        let subject = "pkg.mod._h";
        assert!(matches!(
            unsearchable(&index, subject),
            Some(Unsearchable::Unstubbable(_))
        ));
        let body = vec![step("h")];
        let traced = with_construction(&body);
        let error = rules(&index, subject, body, traced.clone(), traced)
            .expect_err("a check of an unstubbable subject is refused");
        assert!(error.contains("is not checkable"), "{error}");
        assert!(
            error.contains("the search cannot stub a non-public name"),
            "{error}"
        );
    }

    #[test]
    fn every_definition_of_the_fixture_is_skipped_or_asked_by_the_rule_the_stub_search_applies() {
        // The name rule is the crate's `is_public_name`, which `contract`'s test ties to harness.py 65. Each definition is
        // one of: asked (a public name that is not a strict subject), skipped as a strict subject (shape 1), or skipped as
        // unstubbable (a name that is not public, including `__init__` when it is not the constructor).
        let index = index();
        let mut refused = Vec::new();
        let mut unstubbable = Vec::new();
        let mut classes = Vec::new();
        for definition in index.definitions() {
            let subject = definition.symbol.as_str();
            let last = subject.rsplit('.').next().unwrap_or_default();
            let public = crate::validate::contract::is_public_name(last);
            match unsearchable(&index, subject) {
                Some(Unsearchable::Unstubbable(reason)) => {
                    if public {
                        // A public class is skipped as a class (shape 4), and nothing else public is unstubbable.
                        assert!(
                            reason.contains("the search cannot stub a class"),
                            "{subject}: {reason}"
                        );
                        classes.push(subject.to_owned());
                    } else {
                        unstubbable.push(subject.to_owned());
                    }
                }
                Some(Unsearchable::Refused(_)) => refused.push(subject.to_owned()),
                Some(Unsearchable::Init) => assert_eq!(last, "__init__", "{subject}"),
                None => assert!(public, "{subject} is not public and asked"),
            }
        }
        refused.sort();
        unstubbable.sort();
        classes.sort();
        assert_eq!(
            refused,
            ["pkg.mod.Stale", "pkg.mod.Stale.refresh", "pkg.mod.Sub"],
            "the strict subjects of the fixture"
        );
        assert_eq!(
            unstubbable,
            ["pkg.mod.Quiet._tick", "pkg.mod._Hidden", "pkg.mod._h",],
            "the unstubbable subjects of the fixture"
        );
        assert_eq!(
            classes,
            ["pkg.mod.Other", "pkg.mod.Pub", "pkg.mod.Quiet"],
            "the classes of the fixture that the class rule skips"
        );
    }

    /// An index of the given files, each a path under the source directory.
    pub(super) fn index_of(files: &[(&str, &str)]) -> SymbolIndex {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let source = dir.path().join("source");
        for (path, text) in files {
            let path = source.join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("the directory");
            std::fs::write(path, text).expect("the file");
        }
        let snapshot =
            Snapshot::copy_directory(&source, &dir.path().join("snapshot")).expect("the snapshot");
        SymbolIndex::build(&snapshot, &[&Python]).expect("the index")
    }

    /// A check body and control that differ, and a witness, for a subject that calls `operation`.
    fn calling(operation: &str) -> (Vec<Value>, Vec<Value>, Vec<Value>) {
        (
            vec![step(operation)],
            vec![step(operation), step(operation)],
            vec![step(operation)],
        )
    }

    #[test]
    fn check_rules_refuses_a_class_as_not_checkable_and_a_method_of_it_is_asked() {
        // Shape 4: the class is refused outright, as shape (2) is. Its method is a method, so the class rule does not refuse it.
        let index = index();
        let (body, control, witness) = calling("Quiet.run");
        let error = rules(&index, "pkg.mod.Quiet", body, control, witness)
            .expect_err("a check of a class is refused");
        assert!(error.contains("is not checkable"), "{error}");
        assert!(error.contains("the search cannot stub a class"), "{error}");

        let body = vec![step("Quiet.tick"), step("Quiet.run")];
        let traced = with_construction(&body);
        assert_eq!(
            rules(&index, "pkg.mod.Quiet.run", body, traced.clone(), traced),
            Ok(()),
            "a method of a class is not refused by the class rule"
        );
    }

    #[test]
    fn check_rules_refuses_a_certain_cross_module_re_export_as_not_checkable() {
        // Shape 5: `pkg.helper` names `pkg.mod.helper`, which stub_owner refuses from `pkg`. check_rules refuses it outright.
        let index = index_of(&[
            ("pkg/__init__.py", "from .mod import helper\n"),
            ("pkg/mod.py", "def helper():\n    return 1\n"),
        ]);
        let (body, control, witness) = calling("mod.helper");
        let error = rules(&index, "pkg.helper", body, control, witness)
            .expect_err("a certain re-export is refused");
        assert!(error.contains("is not checkable"), "{error}");
        assert!(
            error.contains("the search cannot stub a function re-exported from another module"),
            "{error}"
        );
    }

    #[test]
    fn check_rules_does_not_refuse_an_uncertain_re_export_or_the_same_module_function_as_not_checkable()
     {
        // A star import after the binding leaves the name unsettled, so the class and re-export rules do not refuse it.
        let star = index_of(&[
            (
                "pkg/__init__.py",
                "from .mod import helper\nfrom .other import *\n",
            ),
            ("pkg/mod.py", "def helper():\n    return 1\n"),
            ("pkg/other.py", "def helper():\n    return 2\n"),
        ]);
        let (body, control, witness) = calling("helper");
        if let Err(error) = rules(&star, "pkg.helper", body, control, witness) {
            assert!(!error.contains("is not checkable"), "{error}");
        }

        // The same-module function is asked, so a check of it is judged by the ordinary rules, and passes.
        let same = index_of(&[
            ("pkg/__init__.py", ""),
            ("pkg/mod.py", "def helper():\n    return 1\n"),
        ]);
        let (body, control, witness) = calling("mod.helper");
        assert_eq!(
            rules(&same, "pkg.mod.helper", body, control, witness),
            Ok(()),
            "a same-module function is asked"
        );
    }
}

#[cfg(test)]
mod form_tests {
    use super::{StubSearch, check_rules, parse_check};
    use crate::validate::traces::strict_subject_tests::index_of;
    use hypertrial_contracts::{Check, Provenance, Revision, Symbol};
    use hypertrial_repository::SymbolIndex;
    use serde_json::{Value, json};

    /// The package `pkg`: a class with a property that has a setter, a dunder `__len__`, a method, a class with no `__len__`, a
    /// function, and an exception the method raises.
    const QUEUE: &str = "\
class QueueFull(Exception):
    @property
    def limit(self):
        return 5


class WaitingQueue:
    def __init__(self, capacity):
        self._capacity = capacity
        self._items = []

    @property
    def capacity(self):
        return self._capacity

    @capacity.setter
    def capacity(self, value):
        self._capacity = value

    def enqueue(self, item):
        if len(self._items) >= self._capacity:
            raise QueueFull(item)
        self._items.append(item)

    def __len__(self):
        return len(self._items)


class Plain:
    def __init__(self):
        self.count = 0


def count_of(items):
    return len(items)


class Frozen(Exception):
    @property
    def size(self):
        return 1


@unknown_decorator
def helper(value):
    return value


@unknown_decorator
class Odd:
    def __init__(self):
        self.value = 1


class Late:
    pass


def _measure(self):
    return 0


Late.__len__ = _measure
";

    /// A package whose only unknown decorator is on a function: `Frozen` is then certainly unconstructed (O75).
    fn strict_index() -> SymbolIndex {
        index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/queue.py",
                "class Frozen(Exception):\n    @property\n    def size(self):\n        return 1\n\n\n@unknown_decorator\ndef helper(value):\n    return value\n",
            ),
        ])
    }

    fn index() -> SymbolIndex {
        index_of(&[
            (
                "pkg/__init__.py",
                "from .queue import QueueFull, WaitingQueue, Plain, count_of\n",
            ),
            ("pkg/queue.py", QUEUE),
        ])
    }

    fn revision() -> Revision {
        Revision::new(&"a".repeat(40)).expect("a revision")
    }

    /// The check of `body`, `control` and `witness`, each the text of its JSON, as the model writes it.
    fn check(body: &Value, control: &Value, witness: &Value) -> Result<Check, String> {
        parse_check(
            &revision(),
            &Provenance::Engine,
            &body.to_string(),
            &control.to_string(),
            &witness.to_string(),
        )
    }

    /// The rules of a check on `Frozen.size`, in the strict package where `Frozen` is certainly unconstructed (O75).
    fn strict_rules(
        body: &Value,
        control: &Value,
        witness: &Value,
        stubs: StubSearch,
    ) -> Result<(), String> {
        let check = check(body, control, witness)?;
        check_rules(
            &strict_index(),
            "pkg",
            &Symbol::new(FROZEN_SIZE).expect("a subject"),
            &check,
            stubs,
        )
    }

    fn rules(
        subject: &str,
        body: &Value,
        control: &Value,
        witness: &Value,
        stubs: StubSearch,
    ) -> Result<(), String> {
        let check = check(body, control, witness)?;
        check_rules(
            &index(),
            "pkg",
            &Symbol::new(subject).expect("a subject"),
            &check,
            stubs,
        )
    }

    fn trace(steps: Vec<Value>) -> Value {
        json!({"steps": steps})
    }

    fn returns_null() -> Value {
        json!({"returns": null})
    }

    fn construct(capacity: i64) -> Value {
        json!({"call": {"operation": "WaitingQueue.__init__", "args": [capacity]}, "expect": returns_null(), "observations": []})
    }

    fn enqueue(item: &str) -> Value {
        json!({"call": {"operation": "WaitingQueue.enqueue", "args": [item]}, "expect": returns_null(), "observations": []})
    }

    fn assign(name: &str, value: Value) -> Value {
        json!({"assign": {"name": name, "value": value}, "expect": returns_null(), "observations": []})
    }

    /// The control and the witness of a check on `enqueue`, which meet the subject rule and the contract.
    fn enqueue_traces() -> (Value, Value) {
        let control = trace(vec![
            construct(1),
            enqueue("a"),
            json!({"call": {"operation": "WaitingQueue.enqueue", "args": ["b"]}, "expect": {"raises": "pkg.queue.QueueFull"}, "observations": []}),
        ]);
        let witness = trace(vec![construct(1), enqueue("a")]);
        (control, witness)
    }

    const ENQUEUE: &str = "pkg.queue.WaitingQueue.enqueue";

    /// The refusal of a body on `enqueue`, with the control and the witness that pass.
    fn refused(body: Value) -> String {
        let (control, witness) = enqueue_traces();
        rules(ENQUEUE, &body, &control, &witness, StubSearch::Required)
            .expect_err("the body is refused")
    }

    #[test]
    fn an_assignment_that_sets_no_property_of_the_subject_does_not_reach_it() {
        let body = trace(vec![construct(2), assign("WaitingQueue.extra", json!(3))]);
        let (control, witness) = enqueue_traces();
        let reason = rules(ENQUEUE, &body, &control, &witness, StubSearch::Required)
            .expect_err("the body does not call enqueue");
        assert!(reason.contains("does not call the subject"), "{reason}");
    }

    #[test]
    fn an_assignment_before_its_instance_is_constructed_is_refused() {
        let reason = refused(trace(vec![
            assign("WaitingQueue.capacity", json!(3)),
            enqueue("a"),
        ]));
        assert!(
            reason.contains("assigns") && reason.contains("before any WaitingQueue is constructed"),
            "{reason}"
        );
    }

    #[test]
    fn an_assignment_to_a_private_attribute_or_to_no_class_is_refused() {
        let private = refused(trace(vec![
            construct(1),
            assign("WaitingQueue._capacity", json!(3)),
            enqueue("a"),
        ]));
        assert!(private.contains("public names"), "{private}");
        let no_class = refused(trace(vec![
            construct(1),
            assign("count_of.value", json!(3)),
            enqueue("a"),
        ]));
        assert!(
            no_class.contains("does not name a class of the package"),
            "{no_class}"
        );
    }

    #[test]
    fn a_length_before_its_instance_is_constructed_is_refused() {
        let reason = refused(trace(vec![
            json!({"call": {"operation": "count_of", "args": [[]]}, "expect": {"returns": 0}, "observations": [{"length": "WaitingQueue", "value": 0}]}),
            construct(1),
            enqueue("a"),
        ]));
        assert!(
            reason.contains(
                "reads the length of WaitingQueue before any WaitingQueue is constructed"
            ),
            "{reason}"
        );
    }

    #[test]
    fn a_length_of_a_class_that_defines_no_len_is_refused() {
        let reason = refused(trace(vec![
            json!({"call": {"operation": "queue.Plain.__init__", "args": []}, "expect": returns_null(), "observations": [{"length": "queue.Plain", "value": 0}]}),
            construct(1),
            enqueue("a"),
        ]));
        assert!(reason.contains("defines no `__len__`"), "{reason}");
    }

    #[test]
    fn a_length_of_a_name_that_is_not_a_class_is_refused() {
        let reason = refused(trace(vec![
            construct(1),
            json!({"call": {"operation": "count_of", "args": [[]]}, "expect": {"returns": 0}, "observations": [{"length": "count_of", "value": 0}]}),
            enqueue("a"),
        ]));
        assert!(
            reason.contains("does not name a class of the package"),
            "{reason}"
        );
    }

    #[test]
    fn a_repeat_reaches_the_subject_as_a_call_does() {
        let body = trace(vec![
            construct(2),
            json!({"repeat": {"times": 2, "steps": [{"call": {"operation": "WaitingQueue.enqueue", "args": [{"$round": {"plus": 0, "times": 1}}]}, "expect": returns_null(), "observations": []}]}}),
        ]);
        let (control, witness) = enqueue_traces();
        assert_eq!(
            rules(ENQUEUE, &body, &control, &witness, StubSearch::Required),
            Ok(())
        );
    }

    #[test]
    fn a_repeat_that_calls_no_subject_does_not_reach_it() {
        let reason = refused(trace(vec![
            construct(2),
            json!({"repeat": {"times": 2, "steps": [{"call": {"operation": "count_of", "args": [[]]}, "expect": {"returns": 0}, "observations": []}]}}),
        ]));
        assert!(reason.contains("does not call the subject"), "{reason}");
    }

    #[test]
    fn a_bare_package_exception_expected_by_an_assignment_in_a_repeat_is_refused() {
        let reason = refused(trace(vec![
            construct(2),
            json!({"repeat": {"times": 1, "steps": [{"assign": {"name": "WaitingQueue.capacity", "value": 3}, "expect": {"raises": "QueueFull"}, "observations": []}]}}),
            enqueue("a"),
        ]));
        assert!(
            reason.contains("raises package exception classes by bare name"),
            "{reason}"
        );
    }

    #[test]
    fn the_stub_switch_refuses_a_class_subject_only_when_the_search_is_required() {
        let body = trace(vec![construct(1), enqueue("a")]);
        let (control, witness) = enqueue_traces();
        let class = "pkg.queue.WaitingQueue";
        let refusal = rules(class, &body, &control, &witness, StubSearch::Required)
            .expect_err("the search cannot stub a class");
        assert!(refusal.contains("is not checkable"), "{refusal}");
        assert_eq!(
            rules(class, &body, &control, &witness, StubSearch::NotRequired),
            Ok(())
        );
    }

    #[test]
    fn a_trace_that_is_not_json_is_refused_with_its_slot() {
        let (control, witness) = enqueue_traces();
        let refusal = parse_check(
            &revision(),
            &Provenance::Engine,
            "{\"steps\": [",
            &control.to_string(),
            &witness.to_string(),
        )
        .expect_err("the body is not JSON");
        assert!(refusal.starts_with("the body is not JSON"), "{refusal}");
    }

    #[test]
    fn a_repeated_key_is_refused_with_its_slot_at_any_depth() {
        let (control, witness) = enqueue_traces();
        let top = parse_check(
            &revision(),
            &Provenance::Engine,
            "{\"steps\": [], \"steps\": []}",
            &control.to_string(),
            &witness.to_string(),
        )
        .expect_err("a repeated key");
        assert!(
            top.starts_with("the body repeats a key: duplicate key \"steps\""),
            "{top}"
        );
        let inner = "{\"steps\": [{\"call\": {\"operation\": \"WaitingQueue.enqueue\", \"args\": []}, \"call\": {}, \"expect\": {\"returns\": null}, \"observations\": []}]}".to_owned();
        let nested = parse_check(
            &revision(),
            &Provenance::Engine,
            &inner,
            &control.to_string(),
            &witness.to_string(),
        )
        .expect_err("a repeated key in a step");
        assert!(nested.starts_with("the body repeats a key"), "{nested}");
    }

    #[test]
    fn a_trace_of_the_wrong_shape_is_refused_with_its_path() {
        let (control, body) = enqueue_traces();
        let refusal = parse_check(
            &revision(),
            &Provenance::Engine,
            &body.to_string(),
            &control.to_string(),
            "[1]",
        )
        .expect_err("the witness is not an object");
        assert!(refusal.contains("witness"), "{refusal}");
    }

    #[test]
    fn a_saved_value_read_before_it_is_kept_is_refused_by_the_contracts_parser() {
        let (control, witness) = enqueue_traces();
        let body = trace(vec![
            construct(1),
            json!({"call": {"operation": "WaitingQueue.enqueue", "args": [{"$saved": "item"}]}, "expect": returns_null(), "observations": []}),
            json!({"call": {"operation": "WaitingQueue.enqueue", "args": ["b"]}, "expect": returns_null(), "observations": [], "save": "item"}),
        ]);
        let refusal = parse_check(
            &revision(),
            &Provenance::Engine,
            &body.to_string(),
            &control.to_string(),
            &witness.to_string(),
        )
        .expect_err("the saved name is kept later");
        assert!(
            refusal.contains("a saved value reads a name an earlier step keeps"),
            "{refusal}"
        );
    }

    /// Every form of O90 in one body: a saved object, a repeat with a round, an assignment, a length, a list, a map, bytes, a
    /// kept exception with a field read, and a comparison with a kept value.
    fn every_form() -> Value {
        json!({"steps": [
            {"call": {"operation": "WaitingQueue.__init__", "args": [2]}, "expect": {"returns": null}, "observations": [], "save": "q"},
            {"assign": {"name": "WaitingQueue.capacity", "value": 3}, "expect": {"returns": null}, "observations": []},
            {"call": {"operation": "WaitingQueue.enqueue", "args": [{"$bytes": "\u{0}\u{ff}"}]}, "expect": {"returns": null}, "observations": [{"length": "WaitingQueue", "value": 1}]},
            {"call": {"operation": "count_of", "args": [[1, {"a": 2}]]}, "expect": {"completes": true}, "observations": [{"saved": "q.capacity", "value": {"$saved": "q"}}], "save": "n"},
            {"repeat": {"times": 3, "steps": [
                {"call": {"operation": "WaitingQueue.enqueue", "args": [{"$round": {"plus": 1, "times": 2}}]}, "expect": {"raises": "pkg.queue.QueueFull"}, "observations": []},
                {"assign": {"name": "WaitingQueue.capacity", "value": {"$saved": "n"}}, "expect": {"returns": null}, "observations": [{"name": "WaitingQueue.capacity", "value": 0}]}
            ]}},
            {"call": {"operation": "WaitingQueue.enqueue", "args": ["b"]}, "expect": {"raises": "pkg.queue.QueueFull"}, "observations": [{"saved": "err.count", "value": 1}], "save": "err"}
        ]})
    }

    #[test]
    fn every_form_is_read_as_written() {
        let text = every_form().to_string();
        let (control, witness) = enqueue_traces();
        let read = parse_check(
            &revision(),
            &Provenance::Engine,
            &text,
            &control.to_string(),
            &witness.to_string(),
        )
        .expect("every form is a valid trace");
        assert_eq!(
            serde_json::to_value(&read.body).expect("a trace serializes"),
            every_form(),
            "the trace reads back as it was written"
        );
    }

    /// A step that calls `operation`, with its expectation and observations.
    fn call_with(operation: &str, args: Value, expect: Value, observations: Value) -> Value {
        json!({"call": {"operation": operation, "args": args}, "expect": expect, "observations": observations})
    }

    /// A step that calls `operation` and keeps what it gives under `save`.
    fn kept(operation: &str, args: Value, expect: Value, observations: Value, save: &str) -> Value {
        json!({"call": {"operation": operation, "args": args}, "expect": expect, "observations": observations, "save": save})
    }

    const CAPACITY: &str = "pkg.queue.WaitingQueue.capacity";
    const LEN: &str = "pkg.queue.WaitingQueue.__len__";
    const FROZEN_SIZE: &str = "pkg.queue.Frozen.size";
    const LIMIT: &str = "pkg.queue.QueueFull.limit";

    /// A trace that keeps a `WaitingQueue` and then reads its field `field` through the kept instance.
    fn read_through_kept(field: &str, value: i64) -> Value {
        trace(vec![
            kept(
                "WaitingQueue.__init__",
                json!([1]),
                json!({"completes": true}),
                json!([]),
                "q",
            ),
            call_with(
                "WaitingQueue.enqueue",
                json!(["a"]),
                returns_null(),
                json!([{"saved": format!("q.{field}"), "value": value}]),
            ),
        ])
    }

    #[test]
    fn an_assignment_reaches_a_property_subject_through_its_setter() {
        // The subject is the property `capacity`. No step calls or reads it: only the assignments set it, so the setter is the
        // one step that reaches it (O90).
        let body = trace(vec![
            construct(2),
            assign("WaitingQueue.capacity", json!(3)),
        ]);
        let control = trace(vec![
            construct(2),
            assign("WaitingQueue.capacity", json!(4)),
        ]);
        let witness = trace(vec![
            construct(1),
            assign("WaitingQueue.capacity", json!(1)),
        ]);
        assert_eq!(
            rules(CAPACITY, &body, &control, &witness, StubSearch::Required),
            Ok(())
        );
    }

    #[test]
    fn an_assignment_to_an_unrelated_property_does_not_reach_the_subject() {
        // `enqueue` is the subject, and the traces only set `capacity`, which is a different symbol.
        let body = trace(vec![
            construct(2),
            assign("WaitingQueue.capacity", json!(3)),
        ]);
        let (control, witness) = enqueue_traces();
        let reason = rules(ENQUEUE, &body, &control, &witness, StubSearch::Required)
            .expect_err("the body does not call enqueue");
        assert!(reason.contains("does not call the subject"), "{reason}");
    }

    #[test]
    fn a_length_reaches_a_dunder_subject_through_its_len() {
        // The subject is `__len__`, which no step calls: only the length observations read it (O90). A dunder is not searched,
        // so the check is made without the stub search.
        let read = |value: i64| {
            trace(vec![
                construct(1),
                call_with(
                    "WaitingQueue.enqueue",
                    json!(["a"]),
                    returns_null(),
                    json!([{"length": "WaitingQueue", "value": value}]),
                ),
            ])
        };
        assert_eq!(
            rules(LEN, &read(1), &read(0), &read(1), StubSearch::NotRequired),
            Ok(())
        );
    }

    #[test]
    fn a_property_read_through_a_kept_instance_reaches_the_property() {
        // `q` is kept by the constructor, and a later step reads its `capacity`: the harness reads the property through the
        // kept instance, so the read counts (must-fix finding 1).
        let body = read_through_kept("capacity", 1);
        let control = read_through_kept("capacity", 2);
        let witness = read_through_kept("capacity", 1);
        assert_eq!(
            rules(CAPACITY, &body, &control, &witness, StubSearch::Required),
            Ok(())
        );
    }

    #[test]
    fn another_field_read_through_a_kept_instance_does_not_reach_the_property() {
        let body = read_through_kept("size", 1);
        let control = read_through_kept("size", 2);
        let witness = read_through_kept("size", 1);
        let reason = rules(CAPACITY, &body, &control, &witness, StubSearch::Required)
            .expect_err("`size` is not the subject's name");
        assert!(reason.contains("does not call the subject"), "{reason}");
    }

    #[test]
    fn a_kept_value_passed_as_an_argument_does_not_read_the_property() {
        // An argument of a call is not an observation, so `$saved` does not read the subject (finding 1).
        let body = trace(vec![
            kept(
                "WaitingQueue.__init__",
                json!([1]),
                json!({"completes": true}),
                json!([]),
                "q",
            ),
            call_with(
                "WaitingQueue.enqueue",
                json!([{"$saved": "q.capacity"}]),
                returns_null(),
                json!([]),
            ),
        ]);
        let control = read_through_kept("capacity", 2);
        let witness = read_through_kept("capacity", 1);
        let reason = rules(CAPACITY, &body, &control, &witness, StubSearch::Required)
            .expect_err("an argument reads nothing");
        assert!(reason.contains("does not call the subject"), "{reason}");
    }

    #[test]
    fn a_property_of_a_kept_exception_is_read_through_its_save() {
        // `QueueFull.limit` is read through the exception that `enqueue` raises and keeps.
        let read = |value: i64| {
            trace(vec![
                construct(1),
                kept(
                    "WaitingQueue.enqueue",
                    json!(["a"]),
                    json!({"raises": "pkg.queue.QueueFull"}),
                    json!([{"saved": "err.limit", "value": value}]),
                    "err",
                ),
            ])
        };
        assert_eq!(
            rules(LIMIT, &read(5), &read(4), &read(5), StubSearch::Required),
            Ok(())
        );
    }

    #[test]
    fn a_kept_result_read_does_not_count_under_the_strict_rule() {
        // `Frozen`'s property `size` is skipped by the strict rule, so only a settled step counts. A kept result is not settled,
        // and an unsettled call is not settled either. Both the body and the failing control reach the subject only through a
        // saved read: the body is refused under the search, and both are accepted without it.
        let read = |value: i64| {
            trace(vec![
                kept(
                    "queue.helper",
                    json!([1]),
                    json!({"completes": true}),
                    json!([]),
                    "l",
                ),
                call_with(
                    "queue.helper",
                    json!([1]),
                    json!({"returns": value}),
                    json!([{"saved": "l.size", "value": value}]),
                ),
            ])
        };
        let body = read(1);
        let control = read(2);
        let witness = body.clone();
        let reason = strict_rules(&body, &control, &witness, StubSearch::Required)
            .expect_err("the strict rule does not count a saved read");
        assert!(
            reason.starts_with("the body does not call the subject"),
            "{reason}"
        );
        assert_eq!(
            strict_rules(&body, &control, &witness, StubSearch::NotRequired),
            Ok(())
        );
    }

    #[test]
    fn an_observation_on_an_assignment_step_is_counted() {
        // `extra` is not a property, so the assignment does not reach `capacity`: only its observation reads it.
        let read = |value: i64| {
            trace(vec![
                construct(2),
                json!({"assign": {"name": "WaitingQueue.extra", "value": 1}, "expect": {"returns": null}, "observations": [{"name": "WaitingQueue.capacity", "value": value}]}),
            ])
        };
        assert_eq!(
            rules(CAPACITY, &read(2), &read(3), &read(2), StubSearch::Required),
            Ok(())
        );
    }

    #[test]
    fn an_observation_of_a_method_on_an_assignment_step_is_refused() {
        let body = trace(vec![
            construct(2),
            enqueue("a"),
            json!({"assign": {"name": "WaitingQueue.extra", "value": 1}, "expect": {"returns": null}, "observations": [{"name": "WaitingQueue.enqueue", "value": 1}]}),
        ]);
        let (control, witness) = enqueue_traces();
        let reason = rules(ENQUEUE, &body, &control, &witness, StubSearch::Required)
            .expect_err("a method is not an attribute");
        assert!(reason.contains("is a method, not an attribute"), "{reason}");
    }

    #[test]
    fn an_earlier_unsettled_step_excuses_a_missing_construction() {
        // `Lazy`'s base is not known, so its call may construct the class that the method call needs (harness.py 395-397).
        let lazy = call_with("queue.helper", json!([]), json!({"returns": 1}), json!([]));
        let method = |item: &str, expect: Value| {
            call_with("WaitingQueue.enqueue", json!([item]), expect, json!([]))
        };
        let body = trace(vec![lazy.clone(), method("a", returns_null())]);
        let control = trace(vec![
            lazy.clone(),
            method("a", json!({"raises": "pkg.queue.QueueFull"})),
        ]);
        let witness = trace(vec![lazy.clone(), method("b", returns_null())]);
        assert_eq!(
            rules(ENQUEUE, &body, &control, &witness, StubSearch::Required),
            Ok(())
        );
    }

    #[test]
    fn a_missing_construction_is_refused_without_an_unsettled_step() {
        let body = trace(vec![call_with(
            "WaitingQueue.enqueue",
            json!(["a"]),
            returns_null(),
            json!([]),
        )]);
        let (control, witness) = enqueue_traces();
        let reason = rules(ENQUEUE, &body, &control, &witness, StubSearch::Required)
            .expect_err("no WaitingQueue is constructed");
        assert!(
            reason.contains("before any WaitingQueue is constructed"),
            "{reason}"
        );
    }

    #[test]
    fn a_length_of_a_class_with_an_unknown_decorator_is_left_to_the_harness() {
        // `Odd` is decorated by a decorator the engine does not know, so the class may be replaced: its length and its attribute
        // are not settled here (instance_class).
        let body = trace(vec![
            construct(1),
            call_with(
                "WaitingQueue.enqueue",
                json!(["a"]),
                returns_null(),
                json!([{"length": "queue.Odd", "value": 1}]),
            ),
            assign("queue.Odd.value", json!(2)),
        ]);
        let (control, witness) = enqueue_traces();
        assert_eq!(
            rules(ENQUEUE, &body, &control, &witness, StubSearch::Required),
            Ok(())
        );
    }

    #[test]
    fn a_length_of_a_private_class_is_refused_even_after_an_unsettled_step() {
        let body = trace(vec![
            call_with("queue.helper", json!([]), json!({"returns": 1}), json!([])),
            call_with(
                "WaitingQueue.enqueue",
                json!(["a"]),
                returns_null(),
                json!([{"length": "queue._Hidden", "value": 0}]),
            ),
        ]);
        let (control, witness) = enqueue_traces();
        let reason = rules(ENQUEUE, &body, &control, &witness, StubSearch::Required)
            .expect_err("a private name is refused");
        assert!(reason.contains("public names"), "{reason}");
    }

    #[test]
    fn a_len_set_outside_the_class_body_is_refused() {
        // `Late.__len__ = _measure` at module level is not a member of `Late`, so its length is refused (limits).
        let body = trace(vec![
            construct(1),
            enqueue("a"),
            call_with(
                "queue.Late.__init__",
                json!([]),
                returns_null(),
                json!([{"length": "queue.Late", "value": 0}]),
            ),
        ]);
        let (control, witness) = enqueue_traces();
        let reason = rules(ENQUEUE, &body, &control, &witness, StubSearch::Required)
            .expect_err("the length is refused");
        assert!(reason.contains("defines no `__len__`"), "{reason}");
    }

    #[test]
    fn a_repeated_key_in_the_control_or_the_witness_names_its_slot() {
        let (control, witness) = enqueue_traces();
        let repeated = "{\"steps\": [], \"steps\": []}";
        let as_control = parse_check(
            &revision(),
            &Provenance::Engine,
            &control.to_string(),
            repeated,
            &witness.to_string(),
        )
        .expect_err("a repeated key in the control");
        assert!(
            as_control.starts_with("the failing_control repeats a key"),
            "{as_control}"
        );
        let as_witness = parse_check(
            &revision(),
            &Provenance::Engine,
            &control.to_string(),
            &control.to_string(),
            repeated,
        )
        .expect_err("a repeated key in the witness");
        assert!(
            as_witness.starts_with("the witness repeats a key"),
            "{as_witness}"
        );
    }

    #[test]
    fn a_trace_that_is_valid_json_but_not_a_trace_gives_its_own_message() {
        let (control, witness) = enqueue_traces();
        let refusal = parse_check(
            &revision(),
            &Provenance::Engine,
            &control.to_string(),
            &control.to_string(),
            "[1]",
        )
        .expect_err("an array is not a trace");
        assert!(!refusal.contains("repeats a key"), "{refusal}");
        assert!(refusal.starts_with("witness"), "{refusal}");
        let _ = witness;
    }

    /// A package with a function and a class that has a class attribute and a method, for the reach of an assignment (O90).
    const CORE: &str = "\
def make_box():
    return 1


class NoInit:
    count = 0

    def go(self):
        return 1
";

    fn core_index() -> SymbolIndex {
        index_of(&[
            ("pkg/__init__.py", "from .core import make_box, NoInit\n"),
            ("pkg/core.py", CORE),
        ])
    }

    /// The rules of a check on `subject` in the core package.
    fn core_rules(
        subject: &str,
        body: &Value,
        control: &Value,
        witness: &Value,
        stubs: StubSearch,
    ) -> Result<(), String> {
        let check = check(body, control, witness)?;
        check_rules(
            &core_index(),
            "pkg",
            &Symbol::new(subject).expect("a subject"),
            &check,
            stubs,
        )
    }

    #[test]
    fn an_assignment_to_a_class_attribute_does_not_reach_a_function_or_a_method() {
        // `count` is a plain class attribute, not a property, so setting it runs no code of the subject (ruling 1).
        let body = trace(vec![
            call_with("NoInit.__init__", json!([]), returns_null(), json!([])),
            assign("NoInit.count", json!(3)),
        ]);
        let control = trace(vec![call_with(
            "make_box",
            json!([]),
            json!({"returns": 2}),
            json!([]),
        )]);
        let witness = trace(vec![call_with(
            "make_box",
            json!([]),
            json!({"returns": 1}),
            json!([]),
        )]);
        for subject in ["pkg.core.make_box", "pkg.core.NoInit.go"] {
            let reason = core_rules(subject, &body, &control, &witness, StubSearch::Required)
                .expect_err("a plain class attribute reaches no function or method");
            assert!(
                reason.starts_with("the body does not call the subject"),
                "{subject}: {reason}"
            );
        }
    }

    /// An unsettled assignment, `Sub.size`, to a member under an unknown decorator, so the name is unsettled. `Sub` is built
    /// by its own settled `__init__`: an unsettled call would reach any subject by itself, so the body has none.
    fn unsettled_assignment_rules(subject: &str, stubs: StubSearch) -> Result<(), String> {
        let index = index_of(&[
            ("pkg/__init__.py", "from .ext import Prop, Sub\n"),
            (
                "pkg/ext.py",
                "class Sub:\n    def __init__(self):\n        pass\n\n    @unknown_decorator\n    def size(self):\n        return 1\n\n\nclass Prop:\n    def __init__(self):\n        self._size = 1\n\n    @property\n    def size(self):\n        return self._size\n\n    @size.setter\n    def size(self, value):\n        self._size = value\n",
            ),
        ]);
        let lazy = call_with(
            "Sub.__init__",
            json!([]),
            json!({"returns": null}),
            json!([]),
        );
        let body = trace(vec![lazy.clone(), assign("Sub.size", json!(5))]);
        let control = trace(vec![
            lazy.clone(),
            json!({"assign": {"name": "Sub.size", "value": 5}, "expect": {"raises": "ValueError"}, "observations": []}),
        ]);
        let witness = trace(vec![lazy, assign("Sub.size", json!(4))]);
        let check = check(&body, &control, &witness)?;
        check_rules(
            &index,
            "pkg",
            &Symbol::new(subject).expect("a subject"),
            &check,
            stubs,
        )
    }

    #[test]
    fn an_unsettled_assignment_reaches_a_property_subject() {
        // The setter of `Prop.size` may be the one that `Sub.size` runs, so the unsettled assignment counts (O90).
        assert_eq!(
            unsettled_assignment_rules("pkg.ext.Prop.size", StubSearch::Required),
            Ok(())
        );
    }

    #[test]
    fn an_unsettled_assignment_reaches_a_class_subject_only_without_the_search() {
        // An assignment may enter a class through its member, so it counts for a class; the search refuses the class first.
        let class = "pkg.ext.Prop";
        assert_eq!(
            unsettled_assignment_rules(class, StubSearch::NotRequired),
            Ok(())
        );
        let refusal = unsettled_assignment_rules(class, StubSearch::Required)
            .expect_err("a class is unstubbable under the search");
        assert!(refusal.contains("is not checkable"), "{refusal}");
    }

    #[test]
    fn a_saved_read_of_a_property_reaches_a_class_subject_only_without_the_search() {
        // The harness enters a class through its member, so a read of one of its properties through a kept result reaches the
        // class (ruling 4). Under the search a class is unstubbable, so it is refused whatever its traces do.
        let read = |field: &str| {
            trace(vec![
                // `Plain` is not a member of the class, so only the saved read can reach `WaitingQueue`.
                kept(
                    "Plain.__init__",
                    json!([]),
                    json!({"completes": true}),
                    json!([]),
                    "q",
                ),
                call_with(
                    "count_of",
                    json!([[]]),
                    json!({"returns": 0}),
                    json!([{"saved": format!("q.{field}"), "value": 1}]),
                ),
            ])
        };
        let (control, witness) = enqueue_traces();
        let class = "pkg.queue.WaitingQueue";
        assert_eq!(
            rules(
                class,
                &read("capacity"),
                &control,
                &witness,
                StubSearch::NotRequired
            ),
            Ok(())
        );
        let refusal = rules(
            class,
            &read("capacity"),
            &control,
            &witness,
            StubSearch::Required,
        )
        .expect_err("a class is unstubbable under the search");
        assert!(refusal.contains("is not checkable"), "{refusal}");
        // `extra` is not a property of the class, so the read reaches nothing.
        let reason = rules(
            class,
            &read("extra"),
            &control,
            &witness,
            StubSearch::NotRequired,
        )
        .expect_err("the class has no property `extra`");
        assert!(
            reason.starts_with("the body does not call the subject"),
            "{reason}"
        );
    }

    #[test]
    fn a_saved_read_is_ignored_when_the_subject_is_not_a_property() {
        // `enqueue` is a method, which an observation never reads, so a saved field named `enqueue` reaches nothing.
        let body = trace(vec![
            kept(
                "WaitingQueue.__init__",
                json!([1]),
                json!({"completes": true}),
                json!([]),
                "q",
            ),
            call_with(
                "count_of",
                json!([[]]),
                json!({"returns": 0}),
                json!([{"saved": "q.enqueue", "value": 1}]),
            ),
        ]);
        let (control, witness) = enqueue_traces();
        let reason = rules(ENQUEUE, &body, &control, &witness, StubSearch::Required)
            .expect_err("a method is not read by an observation");
        assert!(
            reason.starts_with("the body does not call the subject"),
            "{reason}"
        );
    }

    #[test]
    fn an_earlier_unsettled_step_excuses_a_missing_construction_for_a_length() {
        // `queue.helper` is unsettled and may build the `WaitingQueue` that the length reads (harness.py 395-397).
        let lazy = call_with("queue.helper", json!([1]), json!({"returns": 1}), json!([]));
        let read = |value: i64| {
            trace(vec![
                lazy.clone(),
                call_with(
                    "count_of",
                    json!([[]]),
                    json!({"returns": 0}),
                    json!([{"length": "WaitingQueue", "value": value}]),
                ),
            ])
        };
        assert_eq!(
            rules(LEN, &read(1), &read(2), &read(1), StubSearch::NotRequired),
            Ok(())
        );
    }

    #[test]
    fn an_earlier_unsettled_step_excuses_a_missing_construction_for_an_assignment() {
        let lazy = call_with("queue.helper", json!([1]), json!({"returns": 1}), json!([]));
        let set = |value: i64| {
            trace(vec![
                lazy.clone(),
                assign("WaitingQueue.capacity", json!(value)),
            ])
        };
        assert_eq!(
            rules(CAPACITY, &set(3), &set(4), &set(1), StubSearch::Required),
            Ok(())
        );
    }

    #[test]
    fn a_number_out_of_range_is_not_reported_as_a_repeated_key() {
        let (control, witness) = enqueue_traces();
        let refusal = parse_check(
            &revision(),
            &Provenance::Engine,
            "1e999",
            &control.to_string(),
            &witness.to_string(),
        )
        .expect_err("a number out of range is not a trace");
        assert!(refusal.starts_with("the body is not read: "), "{refusal}");
        assert!(!refusal.contains("repeats a key"), "{refusal}");
    }

    #[test]
    fn a_nesting_past_the_limit_is_not_reported_as_a_repeated_key() {
        let (control, witness) = enqueue_traces();
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        let refusal = parse_check(
            &revision(),
            &Provenance::Engine,
            &deep,
            &control.to_string(),
            &witness.to_string(),
        )
        .expect_err("a nesting past the limit is not a trace");
        assert!(refusal.starts_with("the body is not read: "), "{refusal}");
        assert!(!refusal.contains("repeats a key"), "{refusal}");
    }

    #[test]
    fn a_read_error_other_than_a_repeated_key_names_its_own_slot() {
        let (control, witness) = enqueue_traces();
        let as_control = parse_check(
            &revision(),
            &Provenance::Engine,
            &control.to_string(),
            "1e999",
            &witness.to_string(),
        )
        .expect_err("a number out of range in the control");
        assert!(
            as_control.starts_with("the failing_control is not read: "),
            "{as_control}"
        );
        let as_witness = parse_check(
            &revision(),
            &Provenance::Engine,
            &control.to_string(),
            &control.to_string(),
            "1e999",
        )
        .expect_err("a number out of range in the witness");
        assert!(
            as_witness.starts_with("the witness is not read: "),
            "{as_witness}"
        );
    }

    /// The refusal of a body that calls `operation` once the queue is built and calls `enqueue`, with the usual control and
    /// witness, on the subject `subject`.
    fn refused_call_of(subject: &str, operation: &str) -> String {
        let body = trace(vec![
            construct(2),
            enqueue("a"),
            call_with(operation, json!([]), returns_null(), json!([])),
        ]);
        let (control, witness) = enqueue_traces();
        rules(subject, &body, &control, &witness, StubSearch::Required)
            .expect_err("the operation is refused")
    }

    #[test]
    fn a_class_is_never_called_by_its_name_alone() {
        let reason = refused_call_of(ENQUEUE, "WaitingQueue");
        assert!(
            reason.contains("calls WaitingQueue, which names the class WaitingQueue"),
            "{reason}"
        );
    }

    #[test]
    fn a_dunder_is_never_called_except_as_a_constructor() {
        let reason = refused_call_of(ENQUEUE, "WaitingQueue.__len__");
        assert!(reason.contains("calls WaitingQueue.__len__"), "{reason}");
    }

    #[test]
    fn a_property_that_is_the_subject_is_never_called() {
        // The subject is the property, which the validator refuses a call of (the harness reads it, O79).
        let reason = refused_call_of(CAPACITY, "WaitingQueue.capacity");
        assert!(reason.contains("which is a property"), "{reason}");
    }

    #[test]
    fn a_method_is_never_an_observation_on_a_call_step() {
        let body = trace(vec![
            construct(2),
            call_with(
                "WaitingQueue.enqueue",
                json!(["a"]),
                returns_null(),
                json!([{"name": "WaitingQueue.enqueue", "value": 1}]),
            ),
        ]);
        let (control, witness) = enqueue_traces();
        let reason = rules(ENQUEUE, &body, &control, &witness, StubSearch::Required)
            .expect_err("a method is not an attribute");
        assert!(reason.contains("is a method, not an attribute"), "{reason}");
    }

    #[test]
    fn a_method_of_a_kept_result_is_never_called() {
        // A kept result's method is not a definition of the package, so the validator refuses a call of it (O74).
        let body = trace(vec![
            kept(
                "WaitingQueue.__init__",
                json!([1]),
                json!({"completes": true}),
                json!([]),
                "q",
            ),
            enqueue("a"),
            call_with("q.enqueue", json!(["b"]), returns_null(), json!([])),
        ]);
        let (control, witness) = enqueue_traces();
        let reason = rules(ENQUEUE, &body, &control, &witness, StubSearch::Required)
            .expect_err("a kept result's method is not a definition of the package");
        assert!(
            reason.contains("calls q.enqueue, which is not a definition of the package"),
            "{reason}"
        );
    }
}
