//! Check traces: the model's body, failing control and witness, parsed by the contracts crate and then checked against the
//! symbol index and the subject.

use super::subjects::qualify;
use super::{array, exact_keys, string};
use hypertrial_contracts::{Check, Integer, Method, Provenance, Record, Revision, Symbol, Trace};
use hypertrial_repository::{Definition, Resolution, SymbolIndex, SymbolKind};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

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
    for (name, trace) in traces(check) {
        for step in trace.steps() {
            resolve_operation(index, package, step.call.operation.as_str())
                .map_err(|reason| format!("the {name} {reason}"))?;
        }
    }
    let resolved = resolved_subject(index, subject);
    for (name, trace) in traces(check) {
        if !calls(index, package, trace, &resolved) {
            return Err(format!("the {name} does not call the subject {subject}"));
        }
        harness_contract(index, package, name, trace)?;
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

/// The definition `operation` resolves to, when it is a definition inside `package`. The message names the qualified
/// operation and is the refusal's reason.
fn resolve_operation(
    index: &SymbolIndex,
    package: &str,
    operation: &str,
) -> Result<Definition, String> {
    let symbol = qualify(package, operation)?;
    match index.resolve(&symbol) {
        Resolution::Defined(definition)
            if definition
                .symbol
                .as_str()
                .starts_with(&format!("{package}.")) =>
        {
            Ok(definition)
        }
        _ => Err(format!(
            "calls {symbol}, which is not a definition of the package"
        )),
    }
}

/// The symbol the subject resolves to, as text, so that a re-exported name and the defining name compare equal. A subject
/// that does not resolve keeps its own text, which then matches nothing.
fn resolved_subject(index: &SymbolIndex, subject: &Symbol) -> String {
    match index.resolve(subject) {
        Resolution::Defined(definition) => definition.symbol.as_str().to_owned(),
        _ => subject.as_str().to_owned(),
    }
}

/// Whether some step of `trace` calls `subject`, or a member of it, by the definition the operation resolves to. `subject`
/// is the resolved symbol's text.
fn calls(index: &SymbolIndex, package: &str, trace: &Trace, subject: &str) -> bool {
    trace.steps().iter().any(|step| {
        resolve_operation(index, package, step.call.operation.as_str()).is_ok_and(|definition| {
            let symbol = definition.symbol.as_str();
            symbol == subject || symbol.starts_with(&format!("{subject}."))
        })
    })
}

/// The static part of the harness contract, for one trace: the rules `harness.py` applies to the names, the order and the
/// kinds of a trace, which need no run. A rule that needs the run is not here: whether a constructor raises, whether an
/// attribute exists on the instance, and whether a value is callable. The harness reports those as errors. Each rule
/// names the harness lines it mirrors. A refusal names the step and the reason, so the repair round can fix the step.
fn harness_contract(
    index: &SymbolIndex,
    package: &str,
    name: &str,
    trace: &Trace,
) -> Result<(), String> {
    // The classes constructed so far in this trace, by resolved symbol. The harness keys its instances by class object,
    // and a trace starts with none (harness.py 641, bound[obj] at 376).
    let mut constructed: BTreeSet<String> = BTreeSet::new();
    for (number, step) in trace.steps().iter().enumerate() {
        let at = format!("the {name} step {}", number + 1);
        let written = step.call.operation.as_str();
        let definition = resolve_operation(index, package, written)
            .map_err(|reason| format!("{at} {reason}"))?;
        // A call's names are public, except `Class.__init__` (harness.py 160-169 through operation_name_ok, 118-128).
        let parts: Vec<&str> = written.split('.').collect();
        if let Some(part) = refused_part(&parts, true) {
            return Err(format!(
                "{at} calls {written}, which has {part}: the harness calls public names only, and a class is constructed by `Class.__init__`"
            ));
        }
        // What the first class or function on the path is (harness.py 315-344 locate, 369-399 invoke).
        match reached(index, package, &parts) {
            Some((class, count)) if class.kind == SymbolKind::Class => {
                let class_name = parts[count - 1];
                match &parts[count..] {
                    ["__init__"] => {
                        // A constructor step binds the class for the rest of the trace (harness.py 370-378).
                        constructed.insert(class.symbol.to_string());
                    }
                    [_method] => {
                        // A method needs an instance of its class, bound by an earlier step (harness.py 379-381).
                        if !constructed.contains(class.symbol.as_str()) {
                            return Err(format!(
                                "{at} calls {written} before any {class_name} is constructed in that trace: a `{class_name}.__init__` step comes first"
                            ));
                        }
                        // A property is read as an attribute, and the harness does not call it (harness.py 386-389).
                        if definition.property {
                            return Err(format!(
                                "{at} calls {written}, which is a property: read it as an observation, not as a call"
                            ));
                        }
                    }
                    [] => {
                        return Err(format!(
                            "{at} calls {written}, which names the class {class_name}: a class is constructed by `{written}.__init__`"
                        ));
                    }
                    _ => {
                        return Err(format!(
                            "{at} calls {written}, which names no method of a class"
                        ));
                    }
                }
            }
            // A module-level function is called directly (harness.py 396-398).
            Some((function, count))
                if function.kind == SymbolKind::Function && count == parts.len() => {}
            _ => {
                return Err(format!(
                    "{at} calls {written}, which does not name a class or a function"
                ));
            }
        }
        for observation in &step.observations {
            let observed = observation.name.as_str();
            let at = format!("{at} observes {observed}");
            // An observation is `Class.attribute`, with public names and no constructor (harness.py 185-193, 118-128).
            if !observed.contains('.') {
                return Err(format!("{at}: an observation names `Class.attribute`"));
            }
            let parts: Vec<&str> = observed.split('.').collect();
            if let Some(part) = refused_part(&parts, false) {
                return Err(format!(
                    "{at}, which has {part}: an observation names public names, as `Class.attribute`"
                ));
            }
            // The part before the attribute must be a class, with nothing after it (harness.py 402-410).
            let prefix = &parts[..parts.len() - 1];
            let class_name = prefix[prefix.len() - 1];
            match reached(index, package, prefix) {
                Some((class, count))
                    if class.kind == SymbolKind::Class && count == prefix.len() =>
                {
                    // The instance must be bound by a construction in this trace, which this step's call may be (harness.py 412-413).
                    if !constructed.contains(class.symbol.as_str()) {
                        return Err(format!(
                            "{at} before any {class_name} is constructed in that trace: a `{class_name}.__init__` step comes first"
                        ));
                    }
                }
                _ => return Err(format!("{at}: an observation names `Class.attribute`")),
            }
        }
    }
    Ok(())
}

/// The first part of a dotted name that the harness refuses (harness.py 118-128, operation_name_ok). A part is a public
/// name, which starts with a letter. `__init__` is allowed only as the last part of a call that names a constructor, and
/// only after a class name.
fn refused_part<'a>(parts: &[&'a str], constructor_allowed: bool) -> Option<&'a str> {
    let last = parts.len() - 1;
    parts.iter().enumerate().find_map(|(index, part)| {
        let allowed = if *part == "__init__" {
            constructor_allowed && index == last && index > 0
        } else {
            is_public_name(part)
        };
        (!allowed).then_some(*part)
    })
}

/// A public name, as the harness reads it (harness.py 65, PUBLIC_NAME): a letter, then letters, digits and underscores.
fn is_public_name(part: &str) -> bool {
    let mut chars = part.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && chars.all(|next| next.is_ascii_alphanumeric() || next == '_')
}

/// The longest chain of parts that reaches a definition inside `package`, as the harness walks it (harness.py 315-344,
/// locate): modules are passed through, and the first class or function ends the walk. Returns that definition and the
/// number of parts it takes. A prefix that does not resolve gives `None`.
fn reached(index: &SymbolIndex, package: &str, parts: &[&str]) -> Option<(Definition, usize)> {
    for count in 1..=parts.len() {
        let symbol = qualify(package, &parts[..count].join(".")).ok()?;
        match index.resolve(&symbol) {
            Resolution::Defined(definition) if definition.kind == SymbolKind::Module => {}
            Resolution::Defined(definition) => return Some((definition, count)),
            _ => return None,
        }
    }
    None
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
    fn a_property_is_read_as_an_observation_and_never_called() {
        // The smoke run's failure: three checks called the property `capacity` as a method.
        let body = vec![
            construct(),
            step(
                "WaitingQueue.capacity",
                json!([]),
                json!({"returns": 2}),
                json!([]),
            ),
            enqueue("a"),
        ];
        let reason = refusal(body);
        assert!(reason.contains("capacity"), "{reason}");
        assert!(reason.contains("property"), "{reason}");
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
}
