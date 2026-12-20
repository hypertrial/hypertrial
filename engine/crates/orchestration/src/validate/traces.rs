//! Check traces: the model's body, failing control and witness, parsed by the contracts crate and then checked against the
//! symbol index and the subject.

use super::contract::{
    Hierarchy, Unsearchable, harness_contract_in, names_subject, resolve_call_in,
};
use super::{array, exact_keys, string};
use hypertrial_contracts::{Check, Integer, Method, Provenance, Record, Revision, Symbol, Trace};
use hypertrial_repository::{Resolution, SymbolIndex};
use serde_json::{Map, Value, json};

/// Decodes a trace as the model writes it into the trace [`parse_check`] reads. Every scalar is a node with a `kind` and
/// a `value` of text, decoded by [`decode_scalar`]. Each expectation has a `kind` of `returns` or `raises`, and becomes
/// the `returns` or `raises` field the contracts parser reads. Any other shape or text is refused. The refusal names no
/// model value text; `exact_keys` names unexpected keys.
pub fn decode_trace(trace: &Value) -> Result<Value, String> {
    let object = object_of(trace, "a trace")?;
    exact_keys(object, &["steps"], "a trace")?;
    let steps = array(object, "steps")?
        .iter()
        .map(decode_step)
        .collect::<Result<Vec<Value>, String>>()?;
    Ok(json!({"steps": steps}))
}

fn decode_step(step: &Value) -> Result<Value, String> {
    let object = object_of(step, "a step")?;
    exact_keys(object, &["call", "expect", "observations"], "a step")?;
    let call = decode_call(field(object, "call")?)?;
    let expect = decode_expect(field(object, "expect")?)?;
    let observations = array(object, "observations")?
        .iter()
        .map(decode_observation)
        .collect::<Result<Vec<Value>, String>>()?;
    Ok(json!({"call": call, "expect": expect, "observations": observations}))
}

fn decode_call(call: &Value) -> Result<Value, String> {
    let object = object_of(call, "a call")?;
    exact_keys(object, &["operation", "args"], "a call")?;
    let args = array(object, "args")?
        .iter()
        .map(decode_scalar)
        .collect::<Result<Vec<Value>, String>>()?;
    Ok(json!({"operation": string(object, "operation")?, "args": args}))
}

fn decode_expect(expect: &Value) -> Result<Value, String> {
    let object = object_of(expect, "an expectation")?;
    exact_keys(object, &["kind", "value"], "an expectation")?;
    let value = decode_scalar(field(object, "value")?)?;
    match string(object, "kind")? {
        "returns" => Ok(json!({"returns": value})),
        "raises" => match value {
            Value::String(name) => Ok(json!({"raises": name})),
            _ => Err("an expectation that raises names its exception in a string".to_owned()),
        },
        _ => Err("an expectation is returns or raises".to_owned()),
    }
}

fn decode_observation(observation: &Value) -> Result<Value, String> {
    let object = object_of(observation, "an observation")?;
    exact_keys(object, &["name", "value"], "an observation")?;
    let value = decode_scalar(field(object, "value")?)?;
    Ok(json!({"name": string(object, "name")?, "value": value}))
}

/// Decodes one scalar node. The node has `kind` and `value`, and `value` is text. A `null` has the empty text. A
/// `boolean` has `true` or `false`. An `integer` has canonical decimal digits within ±(2^53 - 1): no plus sign, no leading
/// zeros, and no `-0`. A `string` is its text, verbatim. Text that the kind does not allow is refused for this item, and
/// the repair path runs. An unknown kind never reaches this function: the schema's `enum` on `kind` refuses the whole
/// reply as malformed first, so no repair runs.
pub fn decode_scalar(node: &Value) -> Result<Value, String> {
    let object = object_of(node, "a scalar")?;
    exact_keys(object, &["kind", "value"], "a scalar")?;
    let text = string(object, "value")?;
    match string(object, "kind")? {
        "null" if text.is_empty() => Ok(Value::Null),
        "null" => Err("a null scalar has the empty text".to_owned()),
        "boolean" => match text {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err("a boolean scalar is true or false".to_owned()),
        },
        "integer" => integer_text(text)
            .map(Value::from)
            .ok_or_else(|| "an integer scalar is canonical decimal within 2^53 - 1".to_owned()),
        "string" => Ok(Value::String(text.to_owned())),
        _ => Err("a scalar is null, boolean, integer or string".to_owned()),
    }
}

/// The integer that `text` spells, when it is canonical decimal within ±(2^53 - 1). Canonical means digits only, with a
/// minus sign for a negative number, and no leading zero; so `-0`, `007` and `+1` are refused.
fn integer_text(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let canonical = !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && ((digits == "0" && !text.starts_with('-')) || !digits.starts_with('0'));
    if !canonical {
        return None;
    }
    let value: i64 = text.parse().ok()?;
    Integer::new(value).ok().map(Integer::value)
}

fn object_of<'a>(value: &'a Value, what: &str) -> Result<&'a Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{what} is not an object"))
}

fn field<'a>(object: &'a Map<String, Value>, key: &str) -> Result<&'a Value, String> {
    object
        .get(key)
        .ok_or_else(|| format!("the object lacks the field `{key}`"))
}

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
/// resolves to a definition inside `package`, the body, the failing control and the witness all call `subject` or a
/// member of it, and each trace meets the static part of the harness contract (`harness_contract`). The subject and the
/// operations are compared by the definitions they resolve to, so a call through the package's re-export of the subject
/// counts. The rule is the engine's, so it can refuse a check the model wrote; it does not make the check true.
pub fn check_rules(
    index: &SymbolIndex,
    package: &str,
    subject: &Symbol,
    check: &Check,
) -> Result<(), String> {
    if check.body == check.failing_control {
        return Err("the body is the same trace as its failing control".to_owned());
    }
    // One hierarchy serves every operation and trace of the check, so each class order is computed once.
    let mut hierarchy = Hierarchy::new(index, package);
    for (name, trace) in traces(check) {
        for step in trace.steps() {
            resolve_call_in(&mut hierarchy, step.call.operation.as_str())
                .map_err(|reason| format!("the {name} {reason}"))?;
        }
    }
    let resolved = resolved_subject(index, subject);
    // The subject the engine skips as unsearchable (O75) is reached only by a settled step that calls it. The same predicate
    // decides the skip, so a skipped subject's every check is refused here.
    let strict = matches!(
        hierarchy.unsearchable(subject),
        Some(Unsearchable::Refused(_))
    );
    for (name, trace) in traces(check) {
        if !calls(&mut hierarchy, trace, &resolved, strict) {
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

/// Whether some step of `trace` calls `subject`, or a member of it, by the symbols its operation stands for. `subject` is the
/// resolved symbol's text. An operation the engine cannot settle may stand for the subject, so it counts, unless `strict`
/// (O75): for a subject the engine skips, only a settled step counts.
fn calls(hierarchy: &mut Hierarchy<'_>, trace: &Trace, subject: &str, strict: bool) -> bool {
    trace.steps().iter().any(|step| {
        resolve_call_in(hierarchy, step.call.operation.as_str())
            .is_ok_and(|named| (named.unsettled && !strict) || names_subject(&named, subject))
    })
}

#[cfg(test)]
mod tests {
    use super::{decode_scalar, decode_trace};
    use serde_json::{Value, json};

    fn node(kind: &str, value: &str) -> Value {
        json!({"kind": kind, "value": value})
    }

    #[test]
    fn a_null_is_the_empty_text_and_nothing_else() {
        assert_eq!(decode_scalar(&node("null", "")), Ok(Value::Null));
        assert!(decode_scalar(&node("null", "x")).is_err());
        assert!(decode_scalar(&node("null", "null")).is_err());
    }

    #[test]
    fn a_boolean_is_true_or_false_and_nothing_else() {
        assert_eq!(decode_scalar(&node("boolean", "true")), Ok(json!(true)));
        assert_eq!(decode_scalar(&node("boolean", "false")), Ok(json!(false)));
        for bad in ["True", "1", "", "true "] {
            assert!(decode_scalar(&node("boolean", bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn an_integer_is_canonical_decimal_within_two_to_the_53_minus_one() {
        for (text, number) in [
            ("0", 0_i64),
            ("42", 42),
            ("-7", -7),
            ("9007199254740991", 9_007_199_254_740_991),
            ("-9007199254740991", -9_007_199_254_740_991),
        ] {
            assert_eq!(
                decode_scalar(&node("integer", text)),
                Ok(json!(number)),
                "{text}"
            );
        }
        for bad in [
            "-0",
            "007",
            "-05",
            "+1",
            "",
            "-",
            "1.5",
            "1e3",
            " 1",
            "9007199254740992",
            "-9007199254740992",
            "x",
        ] {
            assert!(decode_scalar(&node("integer", bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_string_is_its_text_verbatim() {
        for text in ["", "a", " spaced ", "null", "true", "7"] {
            assert_eq!(
                decode_scalar(&node("string", text)),
                Ok(json!(text)),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_scalar_with_another_kind_or_another_shape_is_refused() {
        assert!(decode_scalar(&node("number", "1")).is_err());
        assert!(decode_scalar(&json!("1")).is_err());
        assert!(
            decode_scalar(&json!({"kind": "string"})).is_err(),
            "no value"
        );
        assert!(decode_scalar(&json!({"kind": "string", "value": "a", "extra": 1})).is_err());
        assert!(
            decode_scalar(&json!({"kind": "integer", "value": 1})).is_err(),
            "not text"
        );
    }

    fn trace(expect: Value, args: Value, observations: Value) -> Value {
        json!({"steps": [{
            "call": {"operation": "pkg.Queue.enqueue", "args": args},
            "expect": expect,
            "observations": observations,
        }]})
    }

    #[test]
    fn a_trace_decodes_to_the_contracts_shape() {
        let decoded = decode_trace(&trace(
            json!({"kind": "returns", "value": node("null", "")}),
            json!([node("integer", "2"), node("string", "a")]),
            json!([{"name": "Queue.size", "value": node("integer", "1")}]),
        ))
        .expect("a valid trace");
        assert_eq!(
            decoded,
            json!({"steps": [{
                "call": {"operation": "pkg.Queue.enqueue", "args": [2, "a"]},
                "expect": {"returns": null},
                "observations": [{"name": "Queue.size", "value": 1}],
            }]})
        );
    }

    #[test]
    fn an_expectation_that_raises_names_its_exception_in_a_string() {
        let decoded = decode_trace(&trace(
            json!({"kind": "raises", "value": node("string", "pkg.QueueFull")}),
            json!([]),
            json!([]),
        ))
        .expect("a valid trace");
        assert_eq!(
            decoded["steps"][0]["expect"],
            json!({"raises": "pkg.QueueFull"})
        );
        for bad in [
            json!({"kind": "raises", "value": node("integer", "1")}),
            json!({"kind": "raises", "value": node("null", "")}),
        ] {
            assert!(decode_trace(&trace(bad, json!([]), json!([]))).is_err());
        }
    }

    #[test]
    fn an_expectation_is_returns_or_raises_and_nothing_else() {
        for kind in ["maybe", "Returns", ""] {
            let expect = json!({"kind": kind, "value": node("null", "")});
            assert!(
                decode_trace(&trace(expect, json!([]), json!([]))).is_err(),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_trace_or_step_with_an_extra_or_missing_field_is_refused() {
        assert!(
            decode_trace(&json!({"steps": []})).is_ok(),
            "an empty list of steps decodes"
        );
        assert!(decode_trace(&json!({"steps": [], "extra": 1})).is_err());
        assert!(decode_trace(&json!({})).is_err());
        let mut extra_step = trace(
            json!({"kind": "returns", "value": node("null", "")}),
            json!([]),
            json!([]),
        );
        extra_step["steps"][0]["extra"] = json!(true);
        assert!(decode_trace(&extra_step).is_err());
        let mut missing_observations = trace(
            json!({"kind": "returns", "value": node("null", "")}),
            json!([]),
            json!([]),
        );
        missing_observations["steps"][0]
            .as_object_mut()
            .expect("a step")
            .remove("observations");
        assert!(decode_trace(&missing_observations).is_err());
    }

    #[test]
    fn a_trace_whose_scalar_is_not_canonical_is_refused() {
        let bad = trace(
            json!({"kind": "returns", "value": node("null", "")}),
            json!([node("integer", "-0")]),
            json!([]),
        );
        assert!(decode_trace(&bad).is_err());
    }
}

#[cfg(test)]
mod check_rule_tests {
    use super::{check_rules, parse_check};
    use crate::validate::contract::{harness_contract, resolve_call};
    use hypertrial_contracts::{Check, Provenance, Revision, Symbol};
    use hypertrial_repository::{Python, Snapshot, SymbolIndex};
    use serde_json::{Value, json};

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
    /// class on `object`, a class whose base is outside the package, an instance attribute that shadows a method, and a
    /// cached property.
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
            step("WaitingQueue.enqueue", json!(["a"]), json!({"raises": "QueueFull"}), json!([])),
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
        // The harness calls a property's value only when it is callable, and reads it otherwise (harness.py 402-423), so the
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
        assert_eq!(
            contract_of(vec![construct(); 201]),
            Err("the body has 201 steps, and the harness runs at most 200".to_owned())
        );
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
    fn a_check_on_a_class_that_the_static_rules_refuse_is_refused_with_its_reason() {
        // A check on `QueueFull` that calls the class is refused by the static rules, with the reason, so the repair round can fix it.
        let body = vec![step("queue.QueueFull", json!(["a"]), returns(), json!([]))];
        let control = vec![step("queue.QueueFull", json!(["b"]), returns(), json!([]))];
        let refused =
            rules_for("pkg.queue.QueueFull", body.clone(), control, body).expect_err("refused");
        assert!(refused.contains("names the class QueueFull"), "{refused}");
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

/// The strict subject rule for a skipped subject (O75, owner-confirmed 2026-12-20): only a direct call counts as reaching it,
/// so a check through a public alias (an instance attribute, a class-body alias, a module-level alias) is refused. The skip
/// and the strict rule read one predicate, `Hierarchy::unsearchable`.
#[cfg(test)]
mod strict_subject_tests {
    use super::{check_rules, parse_check};
    use crate::validate::contract::{Hierarchy, Unsearchable, candidate_operations, resolve_call};
    use hypertrial_contracts::{Provenance, Revision, Symbol};
    use hypertrial_repository::{Python, Snapshot, SymbolIndex};
    use serde_json::{Value, json};

    /// An exception class with a method (shape 1) and a subclass that inherits it, a private method reached by an instance
    /// attribute (shape 2), a class-body alias of the exception method, a normal method with an instance attribute to reach
    /// it by, and a module-level function with a private re-export.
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
            "from .mod import Other, Pub, Quiet, Stale\nfrom .mod import helper as _helper\nfrom glue import h\n",
        )
        .expect("__init__.py");
        std::fs::write(source.join("pkg/mod.py"), MODULE).expect("mod.py");
        // A root-level module outside the package re-exports a private function under a public name (MUST-1).
        std::fs::write(source.join("glue.py"), "from pkg.mod import _h as h\n").expect("glue.py");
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
    fn a_public_alias_of_a_skipped_subject_does_not_count_as_a_call() {
        let index = index();
        // Each skipped subject with an unsettled step that reaches it by a public alias: a class-body alias (shape 1), an
        // instance attribute (shape 2). The strict rule refuses such a check, by policy and not by the harness alone.
        for (subject, class, operation) in [
            ("pkg.mod.Stale.refresh", "Other", "Other.refresh_alias"),
            ("pkg.mod.Quiet._tick", "Quiet", "Quiet.tick"),
        ] {
            let skipped = unsearchable(&index, subject);
            assert!(
                matches!(skipped, Some(Unsearchable::Refused(_))),
                "{subject} is skipped: {skipped:?}"
            );
            let construct = step(&format!("{class}.__init__"));
            let error = rules(
                &index,
                subject,
                vec![construct.clone(), step(operation)],
                vec![construct.clone(), step(operation), step(operation)],
                vec![construct.clone(), step(operation)],
            )
            .expect_err("a skipped subject's check is refused");
            assert!(
                error.contains("does not call the subject"),
                "{subject}: {error}"
            );
        }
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
        // the package, so no unsettled step builds it, and the method's instance is missing (MUST-3).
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
    fn a_private_re_export_is_asked_and_its_public_call_counts() {
        // `pkg._helper` is a private re-export of `pkg.mod.helper`. The definition is public, so the subject is asked, and the
        // public call `mod.helper` reaches it (MUST-1).
        let index = index();
        let subject = "pkg._helper";
        assert_eq!(unsearchable(&index, subject), None, "{subject} is asked");
        let body = vec![step("mod.helper")];
        let traced = with_construction(&body);
        assert_eq!(rules(&index, subject, body, traced.clone(), traced), Ok(()));
    }

    /// Deepest body the enumeration tries for a small alphabet.
    const SMALL_ALPHABET: usize = 24;

    #[test]
    fn a_private_re_export_through_a_root_module_is_asked() {
        // `pkg.h` is a public name that a root-level module re-exports from `pkg.mod._h`. The subject `pkg.mod._h` is reached by
        // the public call `h`, so it is asked (MUST-1).
        let index = index();
        let subject = "pkg.mod._h";
        assert_eq!(unsearchable(&index, subject), None, "{subject} is asked");
        let body = vec![step("h")];
        let traced = with_construction(&body);
        assert_eq!(rules(&index, subject, body, traced.clone(), traced), Ok(()));
    }

    #[test]
    fn a_private_class_with_a_public_subclass_is_asked() {
        // `Pub` is a public subclass of the private `_Hidden`, so `Pub.run` is `_Hidden.run`, a settled call of a member of
        // `_Hidden`. The subject `_Hidden` is asked, and the call through `Pub` counts (MUST-2).
        let index = index();
        let subject = "pkg.mod._Hidden";
        assert_eq!(unsearchable(&index, subject), None, "{subject} is asked");
        let body = vec![step("Pub.__init__"), step("Pub.run")];
        let traced = with_construction(&body);
        assert_eq!(rules(&index, subject, body, traced.clone(), traced), Ok(()));
    }

    #[test]
    fn the_package_prefixed_operation_resolves_as_the_relative_one() {
        // `resolve_call_in` drops one leading package part, so every candidate resolves the same with or without it.
        let index = index();
        for operation in candidate_operations(&index, "pkg") {
            let relative = resolve_call(&index, "pkg", &operation)
                .map(|named| (named.symbols, named.unsettled));
            let prefixed = resolve_call(&index, "pkg", &format!("pkg.{operation}"))
                .map(|named| (named.symbols, named.unsettled));
            assert_eq!(relative.is_ok(), prefixed.is_ok(), "{operation}");
            if let (Ok(relative), Ok(prefixed)) = (relative, prefixed) {
                assert_eq!(relative, prefixed, "{operation}");
            }
        }
    }

    #[test]
    fn every_skipped_subject_of_the_fixture_is_refused_by_its_body_for_bounded_bodies() {
        // A bounded check of the invariant over the fixture, with the subjects taken from the index: every definition the
        // predicate reports as refused, and every body of up to `depth` steps over the candidate operations that resolve.
        // An operation that does not resolve is refused by every trace, so it is left out of the alphabet. The depth is three
        // for a small alphabet and two for a large one. This is evidence for this package, not a proof, and observations are
        // not enumerated.
        let index = index();
        let alphabet: Vec<String> = candidate_operations(&index, "pkg")
            .into_iter()
            .filter(|operation| resolve_call(&index, "pkg", operation).is_ok())
            .collect();
        let depth = if alphabet.len() <= SMALL_ALPHABET {
            3
        } else {
            2
        };
        let subjects: Vec<String> = index
            .definitions()
            .filter(|definition| {
                matches!(
                    definition.kind,
                    hypertrial_repository::SymbolKind::Class
                        | hypertrial_repository::SymbolKind::Function
                        | hypertrial_repository::SymbolKind::Method
                )
            })
            .map(|definition| definition.symbol.as_str().to_owned())
            .collect();
        let mut skipped = 0;
        for subject in &subjects {
            if !matches!(
                unsearchable(&index, subject),
                Some(Unsearchable::Refused(_))
            ) {
                continue;
            }
            skipped += 1;
            let mut bodies: Vec<Vec<&str>> = Vec::new();
            let mut frontier: Vec<Vec<&str>> = vec![Vec::new()];
            for _ in 0..depth {
                frontier = frontier
                    .into_iter()
                    .flat_map(|prefix| {
                        alphabet.iter().map(move |operation| {
                            let mut body = prefix.clone();
                            body.push(operation.as_str());
                            body
                        })
                    })
                    .collect();
                bodies.extend(frontier.iter().cloned());
            }
            for body in &bodies {
                let steps: Vec<Value> = body.iter().map(|operation| step(operation)).collect();
                let traced = with_construction(&steps);
                let error = match rules(&index, subject, steps, traced.clone(), traced) {
                    Err(error) => error,
                    Ok(()) => panic!("{subject} is accepted through {body:?}"),
                };
                assert!(
                    error.starts_with("the body"),
                    "{subject} is not refused by its body through {body:?}: {error}"
                );
            }
        }
        assert!(skipped >= 3, "the fixture skips {skipped} subjects");
    }
}
