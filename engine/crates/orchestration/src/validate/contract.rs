//! The harness contract for check traces, read statically: the rules `harness.py` applies to the names, the order and the
//! kinds of a trace before any run, and the resolution of a name through the package's classes, inherited members
//! included.
//!
//! The principle: the engine refuses a trace, or leaves an obligation unasked, only when it is certain that the harness
//! would refuse the trace or could not run it. When it is uncertain (a base it cannot see into, a name bound in more than
//! one way, a decorator it does not know, an attribute that may be set dynamically), it accepts, and the harness decides.
//! Four skips are not of this kind (shapes 1, 2, 4 and 5 of O75, decided by `unsearchable` below): they are owner decisions
//! under O75, with a stated cost, and they are not uncertainty.
//! A name the engine cannot settle is `unsettled`. The subject rule counts an unsettled call as a possible call of the
//! subject. A rule that needs the run (whether a constructor raises, whether an attribute exists on the instance, whether a
//! value is callable) is left to the harness, which reports it as an error.

use hypertrial_contracts::{
    AssignStep, CallStep, Expectation, Observation, Observed, RepeatItem, Step, Symbol, Trace,
};
use hypertrial_repository::{
    Binding, BindingRole, Definition, Resolution, SymbolIndex, SymbolKind, Unresolved,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The most steps a trace may have (harness.py 47, MAX_STEPS), counted from one (harness.py 160-161).
pub const MAX_STEPS: usize = 200;

/// How deep a class's bases are followed before its order is treated as unsettled.
const MAX_DEPTH: usize = 256;

/// The most bytes of a model's text that a refusal reason shows, the ellipsis included.
const ECHO_BYTES: usize = 256;

/// The names of the builtin exception classes of CPython 3.14: every name in `builtins` that subclasses `BaseException`,
/// as `python3 -I` lists them on macOS (CPython 3.14.10). It serves two rules. `classify` reads a base of one of these
/// names as a builtin exception, so a package class deriving from it is an exception whose constructor is the builtin's,
/// which `constructor_owned` refuses (harness.py 363-372). And a bare `raises` name in this list is a builtin to the
/// harness, so a package class of the same name does not make the name refused (O77). The list is pinned in code, not
/// read at run time, and it is platform-dependent (`WindowsError` is absent here). An incomplete list errs toward
/// refusing for the second rule, and toward accepting for the first: a base it omits is an unknown base.
const BUILTIN_EXCEPTION_NAMES: [&str; 71] = [
    "ArithmeticError",
    "AssertionError",
    "AttributeError",
    "BaseException",
    "BaseExceptionGroup",
    "BlockingIOError",
    "BrokenPipeError",
    "BufferError",
    "BytesWarning",
    "ChildProcessError",
    "ConnectionAbortedError",
    "ConnectionError",
    "ConnectionRefusedError",
    "ConnectionResetError",
    "DeprecationWarning",
    "EOFError",
    "EncodingWarning",
    "EnvironmentError",
    "Exception",
    "ExceptionGroup",
    "FileExistsError",
    "FileNotFoundError",
    "FloatingPointError",
    "FutureWarning",
    "GeneratorExit",
    "IOError",
    "ImportError",
    "ImportWarning",
    "IndentationError",
    "IndexError",
    "InterruptedError",
    "IsADirectoryError",
    "KeyError",
    "KeyboardInterrupt",
    "LookupError",
    "MemoryError",
    "ModuleNotFoundError",
    "NameError",
    "NotADirectoryError",
    "NotImplementedError",
    "OSError",
    "OverflowError",
    "PendingDeprecationWarning",
    "PermissionError",
    "ProcessLookupError",
    "PythonFinalizationError",
    "RecursionError",
    "ReferenceError",
    "ResourceWarning",
    "RuntimeError",
    "RuntimeWarning",
    "StopAsyncIteration",
    "StopIteration",
    "SyntaxError",
    "SyntaxWarning",
    "SystemError",
    "SystemExit",
    "TabError",
    "TimeoutError",
    "TypeError",
    "UnboundLocalError",
    "UnicodeDecodeError",
    "UnicodeEncodeError",
    "UnicodeError",
    "UnicodeTranslateError",
    "UnicodeWarning",
    "UserWarning",
    "ValueError",
    "Warning",
    "ZeroDivisionError",
    "_IncompleteInputError",
];

/// The imported classes the engine knows define neither `__init__` nor `__new__`, so their constructor is the base object's.
const IMPORTED_OBJECT_CLASSES: [&str; 1] = ["abc.ABC"];

/// A name in a call or an observation, resolved through the package.
#[derive(Debug)]
pub struct Named {
    /// The symbols the name counts as calling, for the subject rule: the member as its class is written, and the
    /// definition it reaches, which is a base's when the member is inherited.
    pub symbols: Vec<String>,
    /// Whether the name cannot be settled statically, so it may stand for any definition. It may call the subject.
    pub unsettled: bool,
}

/// What a member name reaches in a class's order.
enum Member {
    /// A definition of the package, in the class or in one of its bases.
    Defined(Definition),
    /// A name of a builtin exception class, which the package does not define. It is named by the class.
    Outside(String),
    /// A name the engine cannot settle: an unknown base comes before the defining class, or the definition is unsettled.
    Unsettled,
    /// No class of the order defines the name, so it comes from `object` or does not exist.
    Missing,
}

/// A class's own definition of a name, before its bases are searched.
enum Own {
    Defined(Definition),
    Missing,
    Unsettled,
}

/// What a name in a class's bases stands for. A node of a method resolution order.
#[derive(Debug, Clone)]
enum Node {
    /// A class of the package.
    Package(Definition),
    /// `object`, whose constructor the harness owns.
    Object,
    /// A builtin exception class, named by its text.
    Exception(String),
    /// A base the engine cannot see into, keyed by its position in the class's bases.
    Unknown(String),
}

impl Node {
    /// What the node is, for comparing nodes in the merge.
    fn key(&self) -> String {
        match self {
            Node::Package(definition) => format!("class:{}", definition.symbol),
            Node::Object => "object".to_owned(),
            Node::Exception(name) => format!("exception:{name}"),
            Node::Unknown(key) => format!("unknown:{key}"),
        }
    }
}

/// What a reference by parts reaches: a definition of the package, nothing of it, or something the engine cannot settle.
enum Reached {
    Found(Definition, usize),
    Missing,
    Unsettled,
}

/// The model's text as a refusal reason shows it: at most `ECHO_BYTES` bytes, the ellipsis included, cut at a character
/// boundary.
pub fn echo(text: &str) -> String {
    if text.len() <= ECHO_BYTES {
        return text.to_owned();
    }
    let mut end = ECHO_BYTES - "...".len();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

/// The parts of a name as the harness reads them: one leading package part is dropped (harness.py 329-330, locate).
pub fn relative_parts<'a>(package: &str, name: &'a str) -> Vec<&'a str> {
    let parts: Vec<&str> = name.split('.').collect();
    match parts.split_first() {
        Some((first, rest)) if *first == package && !rest.is_empty() => rest.to_vec(),
        _ => parts,
    }
}

/// What a call's operation stands for, when it names a class or a function of the package, or a method of a package
/// class (inherited methods included). The reason is the refusal, and it shows the operation as the model wrote it.
pub fn resolve_call(index: &SymbolIndex, package: &str, operation: &str) -> Result<Named, String> {
    resolve_call_in(&mut Hierarchy::new(index, package), operation)
}

/// `resolve_call`, reading the classes through a hierarchy that the caller shares across the operations of one check.
pub fn resolve_call_in(hierarchy: &mut Hierarchy<'_>, operation: &str) -> Result<Named, String> {
    let shown = echo(operation);
    let parts = relative_parts(hierarchy.package, operation);
    match reached(hierarchy.index, hierarchy.package, &parts) {
        Reached::Missing => Err(format!(
            "calls {shown}, which is not a definition of the package"
        )),
        Reached::Unsettled => Ok(Named::unsettled()),
        // A decorator may replace the definition with anything it returns, so no part of the name after it is settled.
        Reached::Found(definition, _) if definition.unknown_decorator => Ok(Named::unsettled()),
        Reached::Found(definition, count) => match (definition.kind, &parts[count..]) {
            (SymbolKind::Function, []) | (SymbolKind::Class, []) => Ok(Named {
                symbols: vec![definition.symbol.as_str().to_owned()],
                unsettled: false,
            }),
            (SymbolKind::Class, ["__init__"]) => constructor(hierarchy, &definition, &shown),
            (SymbolKind::Class, [method]) => method_of(hierarchy, &definition, method, &shown),
            (SymbolKind::Class, _) => {
                Err(format!("calls {shown}, which names no method of a class"))
            }
            _ => Err(format!(
                "calls {shown}, which does not name a class or a function"
            )),
        },
    }
}

impl Named {
    fn unsettled() -> Self {
        Named {
            symbols: Vec::new(),
            unsettled: true,
        }
    }
}

/// What an observation reads, for the subject rule when the subject is a property (O79). It names the property the
/// observation reads, as `resolve_call_in` names a method: the class attribute as written and the definition it reaches.
/// A read of a method or of an instance attribute names no property, so it gives `None`, as does a name that is not a class
/// attribute of the package. An order or a class the engine cannot settle is unsettled, so it may read any property.
pub fn resolve_observation_in(hierarchy: &mut Hierarchy<'_>, observed: &str) -> Option<Named> {
    let parts = relative_parts(hierarchy.package, observed);
    let (attribute, prefix) = parts.split_last()?;
    if prefix.is_empty() {
        return None;
    }
    match reached(hierarchy.index, hierarchy.package, prefix) {
        Reached::Found(class, count)
            if count == prefix.len() && class.kind == SymbolKind::Class =>
        {
            // A decorator may replace the class, so what the observation reads is not settled.
            if class.unknown_decorator {
                return Some(Named::unsettled());
            }
            match hierarchy.member(&class, attribute) {
                Member::Defined(definition) if definition.property => Some(Named {
                    symbols: vec![
                        format!("{}.{attribute}", class.symbol),
                        definition.symbol.as_str().to_owned(),
                    ],
                    unsettled: false,
                }),
                Member::Unsettled => Some(Named::unsettled()),
                Member::Defined(_) | Member::Outside(_) | Member::Missing => None,
            }
        }
        Reached::Unsettled => Some(Named::unsettled()),
        Reached::Found(..) | Reached::Missing => None,
    }
}

/// The constructor of a class: its `__init__` and `__new__` must be the package's own or the base object's, as
/// `constructor_owned` requires (harness.py 363-372). A builtin exception class on the order is certainly refused. The
/// symbols name the class as written, and the `__init__` it reaches.
fn constructor(
    hierarchy: &mut Hierarchy<'_>,
    class: &Definition,
    shown: &str,
) -> Result<Named, String> {
    let mut symbols = vec![format!("{}.__init__", class.symbol)];
    let mut unsettled = false;
    for name in ["__init__", "__new__"] {
        match hierarchy.member(class, name) {
            Member::Outside(exception) => {
                return Err(format!(
                    "calls {shown}, which is constructed by code outside the package: `{name}` comes from {}, a builtin exception class",
                    echo(&exception)
                ));
            }
            Member::Unsettled => unsettled = true,
            Member::Defined(definition) if name == "__init__" => {
                symbols.push(definition.symbol.as_str().to_owned());
            }
            Member::Defined(_) | Member::Missing => {}
        }
    }
    Ok(Named { symbols, unsettled })
}

/// The method `method` of a class, as the harness calls it on the instance (harness.py 395-408).
fn method_of(
    hierarchy: &mut Hierarchy<'_>,
    class: &Definition,
    method: &str,
    shown: &str,
) -> Result<Named, String> {
    match hierarchy.member(class, method) {
        Member::Defined(definition) if definition.kind == SymbolKind::Method => Ok(Named {
            symbols: vec![
                format!("{}.{method}", class.symbol),
                definition.symbol.as_str().to_owned(),
            ],
            unsettled: false,
        }),
        Member::Defined(_) => Err(format!("calls {shown}, which is not a method of a class")),
        Member::Outside(exception) => Err(format!(
            "calls {shown}, which comes from {}, a builtin exception class, not a class of the package",
            echo(&exception)
        )),
        Member::Unsettled => Ok(Named::unsettled()),
        // An instance attribute of the same name may be callable, and the harness calls it (harness.py 418-441).
        Member::Missing if hierarchy.may_shadow(class, method) => Ok(Named::unsettled()),
        Member::Missing => Err(format!(
            "calls {shown}, which is not a definition of the package"
        )),
    }
}

/// Whether an earlier unsettled step may have constructed `class`, so that a method or observation of it is not refused for
/// want of an instance. Only a class the harness can construct is excused: a constructor or `__new__` that comes from a
/// builtin exception class is refused by the harness whatever the trace does (harness.py 363-372, 385-389), so no unsettled
/// step builds it.
fn maybe_built(hierarchy: &mut Hierarchy<'_>, class: &Definition, maybe_constructed: bool) -> bool {
    maybe_constructed
        && !["__init__", "__new__"]
            .iter()
            .any(|name| matches!(hierarchy.member(class, name), Member::Outside(_)))
}

/// A step of a trace as the harness runs it in its first round: a call or an assignment, with the items of a repeat in
/// place and in order (O90). Every rule that reads steps reads them through here, so a step inside a repeat is checked
/// as a step outside one.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Flat<'a> {
    /// A call.
    Call(&'a CallStep),
    /// An assignment.
    Assign(&'a AssignStep),
}

impl<'a> Flat<'a> {
    /// The outcome the step expects.
    pub(crate) fn expect(self) -> &'a Expectation {
        match self {
            Self::Call(call) => &call.expect,
            Self::Assign(assign) => &assign.expect,
        }
    }

    /// The observations the step expects after it.
    pub(crate) fn observations(self) -> &'a [Observation] {
        match self {
            Self::Call(call) => &call.observations,
            Self::Assign(assign) => &assign.observations,
        }
    }
}

/// The steps of a trace in the order the harness runs them in its first round.
pub(crate) fn flat_steps(trace: &Trace) -> Vec<Flat<'_>> {
    let mut steps = Vec::new();
    for step in trace.steps() {
        match step {
            Step::Call(call) => steps.push(Flat::Call(call)),
            Step::Assign(assign) => steps.push(Flat::Assign(assign)),
            Step::Repeat(repeat) => steps.extend(repeat.steps.iter().map(|item| match item {
                RepeatItem::Call(call) => Flat::Call(call),
                RepeatItem::Assign(assign) => Flat::Assign(assign),
            })),
        }
    }
    steps
}

/// The static part of the harness contract, for one trace. `name` is the trace's name in the refusals. Each rule names
/// the harness lines it mirrors. A refusal names the step and the reason, so the repair round can fix the step.
pub fn harness_contract(
    index: &SymbolIndex,
    package: &str,
    name: &str,
    trace: &Trace,
) -> Result<(), String> {
    harness_contract_in(&mut Hierarchy::new(index, package), name, trace)
}

/// `harness_contract`, reading the classes through a hierarchy that the caller shares across the traces of one check.
pub fn harness_contract_in(
    hierarchy: &mut Hierarchy<'_>,
    name: &str,
    trace: &Trace,
) -> Result<(), String> {
    let index = hierarchy.index;
    let package = hierarchy.package;
    let steps = flat_steps(trace);
    if trace.written_steps() > MAX_STEPS {
        return Err(format!(
            "the {name} has {} steps, and the harness runs at most {MAX_STEPS}",
            trace.written_steps()
        ));
    }
    // A bare `raises` name stands for a builtin to the harness (harness.py 444-453), so a package exception written bare is
    // unresolved and its step is unattempted, which the run reports as an error (harness.py 819-822). Every such name of the
    // trace is named in one reason, in step order, with the dotted form the harness resolves (O77).
    let bare = bare_package_exceptions(hierarchy, trace);
    if !bare.is_empty() {
        let listed: Vec<String> = bare
            .iter()
            .map(|(number, written, qualified)| {
                format!("step {number} `{}` (write `{qualified}`)", echo(written))
            })
            .collect();
        return Err(format!(
            "the {name} raises package exception classes by bare name, and a bare name stands for a builtin to the harness: {}",
            listed.join("; ")
        ));
    }
    // The classes constructed so far in this trace, by resolved symbol. The harness keys its instances by class object,
    // and a trace starts with none (harness.py 677, bound[obj] at 392).
    let mut constructed: BTreeSet<String> = BTreeSet::new();
    // A step whose name is unsettled may construct a class, so after one, a construction is not known to be missing. Only a
    // class the harness can construct is excused (see `maybe_built`).
    let mut maybe_constructed = false;
    for (number, step) in steps.iter().enumerate() {
        let at = format!("the {name} step {}", number + 1);
        match *step {
            Flat::Call(call) => {
                let written = call.call.operation.as_str();
                let shown = echo(written);
                let named = resolve_call_in(hierarchy, written)
                    .map_err(|reason| format!("{at} {reason}"))?;
                // A call's names are public, except `Class.__init__` (harness.py 165-174 through operation_name_ok, 118-128).
                let parts = relative_parts(package, written);
                if let Some(part) = refused_part(&parts, true) {
                    return Err(format!(
                        "{at} calls {shown}, which has {}: the harness calls public names only, and a class is constructed by `Class.__init__`",
                        echo(part)
                    ));
                }
                // What the first class or function on the path is (harness.py 325-360 locate, 385-415 invoke). A step whose name is
                // unsettled is not refused on its shape: the definition it reaches may be replaced by a decorator, or the member
                // may be an instance attribute.
                if let Reached::Found(class, count) = reached(index, package, &parts)
                    && !named.unsettled
                {
                    let class_name = echo(parts[count - 1]);
                    match (class.kind, &parts[count..]) {
                        (SymbolKind::Class, ["__init__"]) => {
                            // A constructor step binds the class for the rest of the trace (harness.py 386-394).
                            constructed.insert(class.symbol.as_str().to_owned());
                        }
                        (SymbolKind::Class, [_]) => {
                            // A method needs an instance of its class, bound by an earlier step (harness.py 395-397).
                            if !constructed.contains(class.symbol.as_str())
                                && !maybe_built(hierarchy, &class, maybe_constructed)
                            {
                                return Err(format!(
                                    "{at} calls {shown} before any {class_name} is constructed in that trace: a `{class_name}.__init__` step comes first"
                                ));
                            }
                        }
                        (SymbolKind::Class, []) => {
                            return Err(format!(
                                "{at} calls {shown}, which names the class {class_name}: a class is constructed by `{shown}.__init__`"
                            ));
                        }
                        (SymbolKind::Class, _) => {
                            return Err(format!(
                                "{at} calls {shown}, which names no method of a class"
                            ));
                        }
                        // A module-level function is called directly (harness.py 412-414).
                        (SymbolKind::Function, []) => {}
                        _ => {
                            return Err(format!(
                                "{at} calls {shown}, which does not name a class or a function"
                            ));
                        }
                    }
                }
                if named.unsettled {
                    maybe_constructed = true;
                }
            }
            Flat::Assign(assign) => {
                assigned(hierarchy, &at, assign, &constructed, maybe_constructed)?;
            }
        }
        for observation in step.observations() {
            observed(hierarchy, &at, observation, &constructed, maybe_constructed)?;
        }
    }
    Ok(())
}

/// The rules of one observation of a step (O90). An attribute is read as `Class.attribute`; a length is `Class`, which is
/// read as the `len()` of its instance. A kept result is passed through, so the engine reads nothing in it.
fn observed(
    hierarchy: &mut Hierarchy<'_>,
    at: &str,
    observation: &Observation,
    constructed: &BTreeSet<String>,
    maybe_constructed: bool,
) -> Result<(), String> {
    match &observation.read {
        Observed::Attribute(symbol) => observed_attribute(
            hierarchy,
            at,
            symbol.as_str(),
            constructed,
            maybe_constructed,
        ),
        Observed::Length(class) => observed_length(
            hierarchy,
            at,
            class.as_str(),
            constructed,
            maybe_constructed,
        ),
        Observed::Saved(_) => Ok(()),
    }
}

/// The rules of an observation of `Class.attribute` (harness.py 190-198, 418-440, 428-429).
fn observed_attribute(
    hierarchy: &mut Hierarchy<'_>,
    at: &str,
    observed: &str,
    constructed: &BTreeSet<String>,
    maybe_constructed: bool,
) -> Result<(), String> {
    let index = hierarchy.index;
    let package = hierarchy.package;
    let shown = echo(observed);
    let at = format!("{at} observes {shown}");
    // An observation is `Class.attribute`, with public names and no constructor (harness.py 190-198, 118-128).
    if !observed.contains('.') {
        return Err(format!("{at}: an observation names `Class.attribute`"));
    }
    let parts = relative_parts(package, observed);
    if let Some(part) = refused_part(&parts, false) {
        return Err(format!(
            "{at}, which has {}: an observation names public names, as `Class.attribute`",
            echo(part)
        ));
    }
    let Some((attribute, prefix)) = parts.split_last() else {
        return Err(format!("{at}: an observation names `Class.attribute`"));
    };
    let not_a_class = || {
        format!(
            "{at}: {} does not name a class of the package, so its attribute cannot be read",
            echo(&prefix.join("."))
        )
    };
    let Some(class) = instance_class(index, package, prefix, &not_a_class)? else {
        return Ok(());
    };
    let class_name = echo(prefix.last().copied().unwrap_or_default());
    // The instance must be bound by a construction in this trace, which this step's call may be (harness.py 428-429).
    require_built(hierarchy, &class, constructed, maybe_constructed, || {
        format!(
            "{at} before any {class_name} is constructed in that trace: a `{class_name}.__init__` step comes first"
        )
    })?;
    // A method read as an attribute is a bound method, which the harness does not return as a value (harness.py
    // 439-440). An instance attribute of the same name may shadow it, and the engine cannot see every way one is
    // set, so it refuses only when no attribute of the name can exist on the instance.
    if let Member::Defined(definition) = hierarchy.member(&class, attribute)
        && definition.kind == SymbolKind::Method
        && !definition.property
        && !hierarchy.may_shadow(&class, attribute)
    {
        return Err(format!(
            "{at}: {shown} is a method, not an attribute: an observation reads a property or an instance attribute"
        ));
    }
    Ok(())
}

/// The rules of a length observation (O90, harness.py 1061-1081). `len()` of the instance runs the class's `__len__`, and a
/// class whose order defines no `__len__` certainly has none, so the harness leaves the read unattempted: that is refused.
fn observed_length(
    hierarchy: &mut Hierarchy<'_>,
    at: &str,
    written: &str,
    constructed: &BTreeSet<String>,
    maybe_constructed: bool,
) -> Result<(), String> {
    let index = hierarchy.index;
    let package = hierarchy.package;
    let shown = echo(written);
    let at = format!("{at} reads the length of {shown}");
    let parts = relative_parts(package, written);
    // A class is named by its public names, before the class is looked up, so an unsettled name is checked too.
    if let Some(part) = refused_part(&parts, false) {
        return Err(format!(
            "{at}, which has {}: a length names a class by its public names",
            echo(part)
        ));
    }
    let not_a_class = || {
        format!("{at}: {shown} does not name a class of the package, so its length cannot be read")
    };
    let Some(class) = instance_class(index, package, &parts, &not_a_class)? else {
        return Ok(());
    };
    let class_name = echo(parts.last().copied().unwrap_or_default());
    require_built(hierarchy, &class, constructed, maybe_constructed, || {
        format!(
            "{at} before any {class_name} is constructed in that trace: a `{class_name}.__init__` step comes first"
        )
    })?;
    if matches!(hierarchy.member(&class, "__len__"), Member::Missing) {
        return Err(format!(
            "{at}: {shown} defines no `__len__` in the package, so the harness cannot read its length"
        ));
    }
    Ok(())
}

/// The rules of an assignment step (O90): it sets a public attribute of an instance that the trace has constructed, as the
/// harness does (harness.py 301-320 for the shape, 959-986 for the run). That the instance has the attribute is decided at
/// run time, so it is not read here.
fn assigned(
    hierarchy: &mut Hierarchy<'_>,
    at: &str,
    assign: &AssignStep,
    constructed: &BTreeSet<String>,
    maybe_constructed: bool,
) -> Result<(), String> {
    let index = hierarchy.index;
    let package = hierarchy.package;
    let written = assign.assign.name.as_str();
    let shown = echo(written);
    let at = format!("{at} assigns {shown}");
    if !written.contains('.') {
        return Err(format!("{at}: an assignment names `Class.attribute`"));
    }
    let parts = relative_parts(package, written);
    if let Some(part) = refused_part(&parts, false) {
        return Err(format!(
            "{at}, which has {}: an assignment names public names, as `Class.attribute`",
            echo(part)
        ));
    }
    let Some((_, prefix)) = parts.split_last() else {
        return Err(format!("{at}: an assignment names `Class.attribute`"));
    };
    let not_a_class = || {
        format!(
            "{at}: {} does not name a class of the package, so its attribute cannot be set",
            echo(&prefix.join("."))
        )
    };
    let Some(class) = instance_class(index, package, prefix, &not_a_class)? else {
        return Ok(());
    };
    let class_name = echo(prefix.last().copied().unwrap_or_default());
    require_built(hierarchy, &class, constructed, maybe_constructed, || {
        format!(
            "{at} before any {class_name} is constructed in that trace: a `{class_name}.__init__` step comes first"
        )
    })
}

/// The class that an instance is read or set through, named by `prefix`. `Ok(None)` when the engine cannot settle the class,
/// so the harness decides. `not_a_class` is the refusal for a prefix that names no class of the package.
fn instance_class(
    index: &SymbolIndex,
    package: &str,
    prefix: &[&str],
    not_a_class: &dyn Fn() -> String,
) -> Result<Option<Definition>, String> {
    let (class, count) = match reached(index, package, prefix) {
        Reached::Found(class, count) => (class, count),
        Reached::Missing => return Err(not_a_class()),
        Reached::Unsettled => return Ok(None),
    };
    // A decorator may replace the class, so what is read or set through it is not settled.
    if class.unknown_decorator {
        return Ok(None);
    }
    if class.kind != SymbolKind::Class || count != prefix.len() {
        return Err(not_a_class());
    }
    Ok(Some(class))
}

/// Refuses an instance that no earlier step of the trace constructed, unless an unsettled step may have built it
/// (harness.py 395-397, 428-429).
fn require_built(
    hierarchy: &mut Hierarchy<'_>,
    class: &Definition,
    constructed: &BTreeSet<String>,
    maybe_constructed: bool,
    refusal: impl FnOnce() -> String,
) -> Result<(), String> {
    if constructed.contains(class.symbol.as_str())
        || maybe_built(hierarchy, class, maybe_constructed)
    {
        Ok(())
    } else {
        Err(refusal())
    }
}

/// The bare `raises` names of `trace` that name an exception class of the package, as (step number from one, the name, the
/// defining-module path the harness resolves). A name counts only when the engine is certain of it: it is not dotted and not
/// a builtin exception name, it resolves to a class defined in the package, the class is not decorated by an unknown
/// decorator, and its order names a builtin exception with no base the engine cannot see into (`certainly_exception`).
/// Anything else is accepted, and the harness decides.
fn bare_package_exceptions(
    hierarchy: &mut Hierarchy<'_>,
    trace: &Trace,
) -> Vec<(usize, String, String)> {
    let index = hierarchy.index;
    let package = hierarchy.package;
    let mut found = Vec::new();
    for (number, step) in flat_steps(trace).into_iter().enumerate() {
        let Expectation::Raises(exception) = step.expect() else {
            continue;
        };
        let written = exception.as_str();
        if written.contains('.') || BUILTIN_EXCEPTION_NAMES.contains(&written) {
            continue;
        }
        let Reached::Found(class, 1) = reached(index, package, &[written]) else {
            continue;
        };
        if class.kind != SymbolKind::Class
            || class.unknown_decorator
            || !hierarchy.in_package(class.symbol.as_str())
            || !certainly_exception(hierarchy, &class)
        {
            continue;
        }
        found.push((
            number + 1,
            written.to_owned(),
            class.symbol.as_str().to_owned(),
        ));
    }
    found
}

/// Whether `class` is certainly an exception class: its order is settled, it names a builtin exception, and no base of it is
/// one the engine cannot see into, since such a base could make the class something else.
fn certainly_exception(hierarchy: &mut Hierarchy<'_>, class: &Definition) -> bool {
    hierarchy.order(class, 0).is_some_and(|order| {
        order.iter().any(|node| matches!(node, Node::Exception(_)))
            && !order.iter().any(|node| matches!(node, Node::Unknown(_)))
    })
}

/// The first part of a dotted name that the harness refuses (harness.py 118-128, operation_name_ok). A part is a public
/// name, which starts with a letter. `__init__` is allowed only as the last part of a call that names a constructor, and
/// only after a class name.
fn refused_part<'a>(parts: &[&'a str], constructor_allowed: bool) -> Option<&'a str> {
    let last = parts.len().saturating_sub(1);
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
pub fn is_public_name(part: &str) -> bool {
    let mut chars = part.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && chars.all(|next| next.is_ascii_alphanumeric() || next == '_')
}

/// The longest chain of parts that reaches a definition inside `package`, as the harness walks it (harness.py 325-360,
/// locate): modules are passed through, and the first class or function ends the walk.
fn reached(index: &SymbolIndex, package: &str, parts: &[&str]) -> Reached {
    for count in 1..=parts.len() {
        let Ok(symbol) = Symbol::new(&format!("{package}.{}", parts[..count].join("."))) else {
            return Reached::Missing;
        };
        match index.resolve(&symbol) {
            Resolution::Defined(definition) if definition.kind == SymbolKind::Module => {}
            Resolution::Defined(definition) => return Reached::Found(definition, count),
            Resolution::Unresolved(Unresolved::NoSuchSymbol) => return Reached::Missing,
            _ => return Reached::Unsettled,
        }
    }
    Reached::Missing
}

/// The method resolution orders of the package's classes, shared by the operations and traces of one check. Each class's
/// order is computed once, so a lookup over a diamond costs one pass per class.
pub struct Hierarchy<'a> {
    index: &'a SymbolIndex,
    package: &'a str,
    /// The order of each class by symbol. `None` is unsettled. A class is unsettled while its own order is being computed,
    /// which makes a cycle unsettled rather than endless. An order cut at `MAX_DEPTH` is not kept.
    orders: BTreeMap<String, Option<Vec<Node>>>,
    /// Whether the computation in progress was cut at `MAX_DEPTH`.
    cut: bool,
}

impl<'a> Hierarchy<'a> {
    /// The hierarchy of the package's classes in `index`.
    pub fn new(index: &'a SymbolIndex, package: &'a str) -> Self {
        Self {
            index,
            package,
            orders: BTreeMap::new(),
            cut: false,
        }
    }

    fn in_package(&self, symbol: &str) -> bool {
        symbol
            .strip_prefix(self.package)
            .is_some_and(|rest| rest.starts_with('.'))
    }

    /// What the base at `position` of `class` is. The base is looked up where the class is written, from its enclosing
    /// scopes outward, the way Python looks it up. A base the engine cannot see into is `Unknown`.
    fn classify(&self, class: &Definition, position: usize, text: &str) -> Node {
        let unknown = || Node::Unknown(format!("{}#{position}", class.symbol));
        if text.is_empty() {
            return unknown();
        }
        let scopes = scopes_of(class);
        let (head, rest) = match text.split_once('.') {
            Some((head, rest)) => (head, Some(rest)),
            None => (text, None),
        };
        // A name bound by an import from outside the package is the imported class, if the engine knows it. The nearest
        // scope that binds the head decides it, as Python looks a name up, so a nested name shadows an import of the same
        // name further out. A name bound more than once, one of the bindings an import, is not settled.
        for scope in &scopes {
            let Ok(bound) = Symbol::new(&format!("{scope}.{head}")) else {
                continue;
            };
            let bindings = self.index.bindings_of(&bound);
            if bindings.is_empty() {
                continue;
            }
            if bindings.len() > 1
                && bindings
                    .iter()
                    .any(|binding| matches!(binding.role, BindingRole::Import { .. }))
            {
                return unknown();
            }
            if let [
                Binding {
                    role: BindingRole::Import { target },
                    ..
                },
            ] = bindings
                && !self.in_package(target.as_str())
            {
                let full = match rest {
                    Some(rest) => format!("{target}.{rest}"),
                    None => target.as_str().to_owned(),
                };
                return if IMPORTED_OBJECT_CLASSES.contains(&full.as_str()) {
                    Node::Object
                } else {
                    unknown()
                };
            }
            break;
        }
        let mut candidates: Vec<String> = scopes
            .iter()
            .map(|scope| format!("{scope}.{text}"))
            .collect();
        candidates.push(text.to_owned());
        for candidate in candidates {
            let Ok(symbol) = Symbol::new(&candidate) else {
                return unknown();
            };
            match self.index.resolve(&symbol) {
                Resolution::Defined(definition)
                    if definition.kind == SymbolKind::Class
                        && self.in_package(definition.symbol.as_str()) =>
                {
                    return Node::Package(definition);
                }
                Resolution::Defined(_) => return unknown(),
                Resolution::Unresolved(Unresolved::NoSuchSymbol) => {}
                _ => return unknown(),
            }
        }
        match text {
            "object" => Node::Object,
            _ if BUILTIN_EXCEPTION_NAMES.contains(&text) => Node::Exception(text.to_owned()),
            _ => unknown(),
        }
    }

    /// The method resolution order of a class (C3, as Python computes it), or `None` when it cannot be settled.
    fn order(&mut self, class: &Definition, depth: usize) -> Option<Vec<Node>> {
        if class.unknown_decorator {
            return None;
        }
        if depth > MAX_DEPTH {
            self.cut = true;
            return None;
        }
        let key = class.symbol.as_str().to_owned();
        if let Some(known) = self.orders.get(&key) {
            return known.clone();
        }
        self.orders.insert(key.clone(), None);
        let outer = std::mem::replace(&mut self.cut, false);
        let order = self.linearize(class, depth);
        let cut = self.cut;
        self.cut = outer || cut;
        if cut {
            // An order cut at the depth limit depends on where the lookup began, so it is recomputed, not kept.
            self.orders.remove(&key);
        } else {
            self.orders.insert(key, order.clone());
        }
        order
    }

    fn linearize(&mut self, class: &Definition, depth: usize) -> Option<Vec<Node>> {
        let mut bases: Vec<Node> = class
            .bases
            .iter()
            .enumerate()
            .map(|(position, text)| self.classify(class, position, text))
            .collect();
        if bases.is_empty() {
            bases.push(Node::Object);
        }
        let mut sequences = Vec::with_capacity(bases.len() + 1);
        for base in &bases {
            sequences.push(match base {
                Node::Package(parent) => self.order(parent, depth + 1)?,
                Node::Object => vec![Node::Object],
                Node::Exception(name) => vec![Node::Exception(name.clone()), Node::Object],
                Node::Unknown(_) => vec![base.clone()],
            });
        }
        sequences.push(bases);
        let mut order = vec![Node::Package(class.clone())];
        order.extend(merge(sequences)?);
        Some(order)
    }

    /// A member of a class, from its order: the first class that defines the name answers. A base the engine cannot see
    /// into, reached before the answer, makes the name unsettled.
    fn member(&mut self, class: &Definition, name: &str) -> Member {
        let Some(order) = self.order(class, 0) else {
            return Member::Unsettled;
        };
        for node in order {
            match node {
                Node::Package(owner) => match self.own(&owner, name) {
                    Own::Defined(definition) if definition.unknown_decorator => {
                        return Member::Unsettled;
                    }
                    Own::Defined(definition) => return Member::Defined(definition),
                    Own::Unsettled => return Member::Unsettled,
                    Own::Missing => {}
                },
                Node::Object => {}
                // Only the constructor is certain on a builtin exception class: `constructor_owned` refuses its `__init__` and
                // `__new__` (harness.py 363-372). The order past it is approximate, so any other name is unsettled.
                Node::Exception(exception) => {
                    return if name == "__init__" || name == "__new__" {
                        Member::Outside(exception)
                    } else {
                        Member::Unsettled
                    };
                }
                Node::Unknown(_) => return Member::Unsettled,
            }
        }
        Member::Missing
    }

    /// A class's own definition of a name.
    fn own(&self, owner: &Definition, name: &str) -> Own {
        let Ok(symbol) = Symbol::new(&format!("{}.{name}", owner.symbol)) else {
            return Own::Missing;
        };
        match self.index.resolve(&symbol) {
            Resolution::Defined(definition) => Own::Defined(definition),
            Resolution::Unresolved(Unresolved::NoSuchSymbol) => Own::Missing,
            _ => Own::Unsettled,
        }
    }

    /// Whether an instance of `class` may carry an attribute named `name` that the engine cannot see: an attribute some class
    /// of the order assigns on its receiver, a method of the order that calls `setattr` or uses `__dict__`, or an order
    /// the engine cannot settle.
    fn may_shadow(&mut self, class: &Definition, name: &str) -> bool {
        let Some(order) = self.order(class, 0) else {
            return true;
        };
        order.iter().any(|node| match node {
            Node::Package(owner) => {
                owner.dynamic_attributes
                    || owner
                        .instance_attributes
                        .iter()
                        .any(|attribute| attribute == name)
            }
            Node::Unknown(_) => true,
            Node::Object | Node::Exception(_) => false,
        })
    }
}

/// Why an obligation's subject is not asked, or that its constructor is the package's (O75). The checks stage records each
/// one, and the search reads them, so the reason and the search agree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unsearchable {
    /// An owner decision under O75 (2026-12-20), outside the principle: the subject is a class or method that no class can
    /// construct, so under the strict subject rule only a settled direct call counts for it. A class-body alias, an instance
    /// attribute, an unknown decorator or another unsettled name is refused, and the claim gets no checks, so it cannot be corroborated. That is the cost of the decision.
    Refused(String),
    /// The search cannot stub the subject, and no survives or fails verdict is possible, which is certain. The reason names the
    /// cause: a last name that is not public (`stub_owner`, harness.py 572, shape 2), a class (`stub_owner`, harness.py 586
    /// and 604, shape 4), or a function re-exported from another module (`stub_owner`, harness.py 588-592, shape 5). The skip
    /// is an owner decision under O75, outside the principle: the claim gets no checks, so it cannot be corroborated, and a
    /// check of the subject is refused.
    Unstubbable(String),
    /// The `__init__` of a class whose constructor is the package's. A check can call it, but the stub search cannot stub it
    /// (`stub_owner`, line 572), so the obligation is asked and its claim cannot be searched.
    Init,
}

impl Unsearchable {
    /// The reason the obligation is not asked. `None` for an `__init__` that is asked.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Refused(reason) | Self::Unstubbable(reason) => Some(reason),
            Self::Init => None,
        }
    }
}

impl<'a> Hierarchy<'a> {
    /// Why `subject` is not asked, or `Init`, or `None` when it is asked. The shapes are: the `__init__` of a package
    /// constructor (`Init`, tested first); a method or class of a builtin exception class that no class can construct
    /// (`Refused`, the strict rule, O75); and any other subject whose last name is not a public name, which the stub search
    /// cannot stub (`Unstubbable`). That includes every other `__init__`. The name tested is the subject's own, as the search
    /// stubs it, not the definition it resolves to.
    pub fn unsearchable(&mut self, subject: &Symbol) -> Option<Unsearchable> {
        let index = self.index;
        let Resolution::Defined(definition) = index.resolve(subject) else {
            return None;
        };
        let (_, last) = definition.symbol.as_str().rsplit_once('.')?;
        let owner = match definition.kind {
            SymbolKind::Class => Some(definition.clone()),
            SymbolKind::Method => self.class_of(&definition),
            _ => None,
        };
        if definition.kind == SymbolKind::Method
            && last == "__init__"
            && let Some(owner) = &owner
            && matches!(self.member(owner, "__init__"), Member::Defined(ref found) if found.symbol == definition.symbol)
        {
            return Some(Unsearchable::Init);
        }
        if let Some(owner) = &owner
            && let Some(reason) = self.certainly_unconstructed(owner)
        {
            return Some(Unsearchable::Refused(reason));
        }
        // The stub is installed at the subject as written, and `stub_owner` raises for a last name that is not public
        // (harness.py 572) before it looks at the package. This holds for `__init__` too, when it is not the package's
        // constructor.
        let stubbed = last_part(subject.as_str());
        if !is_public_name(&stubbed) {
            return Some(Unsearchable::Unstubbable(format!(
                "the search cannot stub a non-public name: `{stubbed}` is not a public name (harness.py 544), so no check can \
                 give a survives or fails verdict for `{subject}`"
            )));
        }
        if let Some(reason) = self.unstubbable_definition(subject, &definition) {
            return Some(Unsearchable::Unstubbable(reason));
        }
        None
    }

    /// Why the search cannot stub `definition`, which `subject` resolves to, when `stub_owner` refuses it for certain: a class
    /// (shape 4, harness.py 586 and 604), or a module-level function that the subject reaches through another module (shape 5,
    /// harness.py 588-592). `None` when the engine is not certain, so the subject is asked. A decorator may replace the
    /// definition with another object, so a definition with an unknown decorator is always asked.
    fn unstubbable_definition(&self, subject: &Symbol, definition: &Definition) -> Option<String> {
        if definition.unknown_decorator {
            return None;
        }
        match definition.kind {
            SymbolKind::Class => Some(format!(
                "the search cannot stub a class: `{subject}` is a class, and a class cannot be stubbed (harness.py 558, or 570 \
                 in a class body), so no check can give a survives or fails verdict for `{subject}`"
            )),
            SymbolKind::Function => {
                let (written, _) = subject.as_str().rsplit_once('.')?;
                let (defined, _) = definition.symbol.as_str().rsplit_once('.')?;
                if written == defined || self.module_named(written).is_none() {
                    return None;
                }
                let defining = self.module_named(defined)?;
                // Defensive, and unreachable under the index's invariant: a module named by two files is ambiguous (index.rs
                // 352-354), and a name under an ambiguous module is ambiguous too (index.rs 397-410), so a `Defined` function
                // lies in the one file of its module. Kept as defence in depth; it is an equivalent mutant.
                if defining.path != definition.path {
                    return None;
                }
                Some(format!(
                    "the search cannot stub a function re-exported from another module: `{subject}` names `{}`, which is defined \
                     in `{defined}`, and a function is stubbed only in its own module (harness.py 559-560), so no check can give \
                     a survives or fails verdict for `{subject}`",
                    definition.symbol
                ))
            }
            _ => None,
        }
    }

    /// The one module the index holds under `name`, by its dotted name. `None` when there is none, or several (a module named
    /// by two files), since the harness would then read one of them.
    fn module_named(&self, name: &str) -> Option<&'a Definition> {
        let index = self.index;
        let mut modules = index.definitions().filter(|definition| {
            definition.kind == SymbolKind::Module && definition.symbol.as_str() == name
        });
        let module = modules.next()?;
        // Defensive, and unreachable under the index's invariant: a module named by two files is ambiguous (index.rs 352-354,
        // 397-410), so no `Defined` name sits under two modules. Kept as defence in depth; it is an equivalent mutant.
        modules.next().is_none().then_some(module)
    }

    /// The class that defines `method`, when its parent is a class of the package.
    fn class_of(&self, method: &Definition) -> Option<Definition> {
        let (parent, _) = method.symbol.as_str().rsplit_once('.')?;
        match self.index.resolve(&Symbol::new(parent).ok()?) {
            Resolution::Defined(definition) if definition.kind == SymbolKind::Class => {
                Some(definition)
            }
            _ => None,
        }
    }

    /// The reason no check can construct `owner`, or any instance of a class that has it in its order, so no check can call
    /// its members directly. `None` when a class that may have `owner` in its order might be constructed, or the engine
    /// cannot tell.
    fn certainly_unconstructed(&mut self, owner: &Definition) -> Option<String> {
        let Member::Outside(exception) = self.member(owner, "__init__") else {
            return None;
        };
        let index = self.index;
        for class in index.definitions() {
            if class.kind != SymbolKind::Class || !self.in_package(class.symbol.as_str()) {
                continue;
            }
            let nodes = self.order(class, 0)?;
            let may_contain = nodes.iter().any(|node| match node {
                Node::Package(found) => found.symbol == owner.symbol,
                Node::Unknown(_) => true,
                Node::Object | Node::Exception(_) => false,
            });
            if may_contain && !self.constructs_nothing(class) {
                return None;
            }
        }
        Some(format!(
            "`{}` is constructed by code outside the package: its `__init__` comes from {}, a builtin exception class, and no \
             class of the package that has `{}` in its order can be constructed, so the build does not write a check for it",
            owner.symbol,
            echo(&exception),
            owner.symbol,
        ))
    }

    /// Whether no instance of `class` can be made by the trace: its order is settled, a builtin exception class gives its
    /// constructor, and no class of its order defines or binds `__init__` or `__new__`, so the harness refuses its construction.
    fn constructs_nothing(&mut self, class: &Definition) -> bool {
        let Some(nodes) = self.order(class, 0) else {
            return false;
        };
        if nodes.iter().any(|node| matches!(node, Node::Unknown(_))) {
            return false;
        }
        if !nodes.iter().any(|node| matches!(node, Node::Exception(_))) {
            return false;
        }
        if !matches!(self.member(class, "__init__"), Member::Outside(_)) {
            return false;
        }
        for node in &nodes {
            if let Node::Package(owner) = node {
                if owner.unknown_decorator {
                    return false;
                }
                for name in ["__init__", "__new__"] {
                    if !matches!(self.own(owner, name), Own::Missing) {
                        return false;
                    }
                }
            }
        }
        true
    }
}

/// The last part of a dotted name.
fn last_part(name: &str) -> String {
    name.rsplit('.').next().unwrap_or_default().to_owned()
}

/// Whether the settled `named` names `subject`, or a member of it, by its symbols: the rule the subject rule applies to a
/// settled step (`traces::calls`).
pub fn names_subject(named: &Named, subject: &str) -> bool {
    named
        .symbols
        .iter()
        .any(|symbol| symbol == subject || symbol.starts_with(&format!("{subject}.")))
}

/// The enclosing scopes of a class, from its own parent outward to the package's module.
fn scopes_of(class: &Definition) -> Vec<String> {
    let mut scopes = Vec::new();
    let mut scope = class.symbol.as_str();
    while let Some((parent, _)) = scope.rsplit_once('.') {
        scopes.push(parent.to_owned());
        scope = parent;
    }
    scopes
}

/// The C3 merge of the sequences. `None` when no order is consistent with them.
fn merge(mut sequences: Vec<Vec<Node>>) -> Option<Vec<Node>> {
    let mut merged = Vec::new();
    loop {
        sequences.retain(|sequence| !sequence.is_empty());
        if sequences.is_empty() {
            return Some(merged);
        }
        let head = sequences
            .iter()
            .map(|sequence| &sequence[0])
            .find(|candidate| {
                let key = candidate.key();
                sequences
                    .iter()
                    .all(|sequence| sequence[1..].iter().all(|node| node.key() != key))
            })?
            .clone();
        let key = head.key();
        for sequence in &mut sequences {
            if sequence[0].key() == key {
                sequence.remove(0);
            }
        }
        merged.push(head);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hypertrial_repository::{Python, Snapshot};

    /// An index of the given files, each a path under the source directory.
    fn index_of(files: &[(&str, &str)]) -> SymbolIndex {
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

    fn class(index: &SymbolIndex, symbol: &str) -> Definition {
        index
            .definitions()
            .find(|definition| definition.symbol.as_str() == symbol)
            .expect("the class is indexed")
            .clone()
    }

    #[test]
    fn a_base_is_classified_by_what_the_engine_can_see() {
        let source = "from abc import ABC\nimport abc\nfrom somelib import Thing\n\nclass Plain:\n    pass\n\nclass Queue(ABC):\n    pass\n\nclass Stack(abc.ABC):\n    pass\n\nclass Ext(Thing):\n    pass\n\nclass Broken(ValueError):\n    pass\n\nclass Sub(Plain):\n    pass\n\nclass Obj(object):\n    pass\n\nclass Unseen(make()):\n    pass\n";
        let index = index_of(&[("pkg/__init__.py", ""), ("pkg/mod.py", source)]);
        let hierarchy = Hierarchy::new(&index, "pkg");
        let base = |symbol: &str| {
            let definition = class(&index, symbol);
            hierarchy.classify(&definition, 0, &definition.bases[0])
        };
        assert!(
            matches!(base("pkg.mod.Queue"), Node::Object),
            "ABC from abc"
        );
        assert!(matches!(base("pkg.mod.Stack"), Node::Object), "abc.ABC");
        assert!(matches!(base("pkg.mod.Obj"), Node::Object), "object");
        assert!(
            matches!(base("pkg.mod.Broken"), Node::Exception(ref name) if name == "ValueError"),
            "a builtin exception"
        );
        assert!(
            matches!(base("pkg.mod.Ext"), Node::Unknown(_)),
            "an import from outside the package is unsettled"
        );
        assert!(
            matches!(base("pkg.mod.Unseen"), Node::Unknown(_)),
            "an expression that is not a name is unsettled"
        );
        assert!(
            matches!(base("pkg.mod.Sub"), Node::Package(ref parent) if parent.symbol.as_str() == "pkg.mod.Plain"),
            "a package class"
        );
    }

    #[test]
    fn the_member_follows_the_c3_order_across_a_diamond() {
        // The counterexample: depth first would reach A.m through B, but C3 reaches C.m first.
        let source = "class A:\n    def m(self):\n        return 1\n\nclass C(A):\n    def m(self):\n        return 2\n\nclass B(A):\n    pass\n\nclass D(B, C):\n    pass\n";
        let index = index_of(&[("pkg/__init__.py", ""), ("pkg/mod.py", source)]);
        let mut hierarchy = Hierarchy::new(&index, "pkg");
        let d = class(&index, "pkg.mod.D");
        let order: Vec<String> = hierarchy
            .order(&d, 0)
            .expect("settled")
            .iter()
            .map(Node::key)
            .collect();
        assert_eq!(
            order,
            [
                "class:pkg.mod.D",
                "class:pkg.mod.B",
                "class:pkg.mod.C",
                "class:pkg.mod.A",
                "object"
            ]
        );
        match hierarchy.member(&d, "m") {
            Member::Defined(owner) => assert_eq!(owner.symbol.as_str(), "pkg.mod.C.m"),
            _ => panic!("D.m is C.m"),
        }
    }

    #[test]
    fn an_order_that_c3_cannot_make_is_unsettled() {
        // `X` wants A before B and `Y` wants B before A, so no order satisfies `Z`.
        let source = "class A:\n    pass\n\nclass B:\n    pass\n\nclass X(A, B):\n    pass\n\nclass Y(B, A):\n    pass\n\nclass Z(X, Y):\n    pass\n";
        let index = index_of(&[("pkg/__init__.py", ""), ("pkg/mod.py", source)]);
        let mut hierarchy = Hierarchy::new(&index, "pkg");
        let z = class(&index, "pkg.mod.Z");
        assert!(hierarchy.order(&z, 0).is_none());
        assert!(matches!(hierarchy.member(&z, "m"), Member::Unsettled));
    }

    #[test]
    fn an_unknown_base_before_the_defining_class_makes_the_member_unsettled() {
        let source = "from somelib import Thing\n\nclass A:\n    def m(self):\n        return 1\n\nclass U(Thing, A):\n    pass\n\nclass V(A, Thing):\n    pass\n";
        let index = index_of(&[("pkg/__init__.py", ""), ("pkg/mod.py", source)]);
        let mut hierarchy = Hierarchy::new(&index, "pkg");
        let u = class(&index, "pkg.mod.U");
        assert!(matches!(hierarchy.member(&u, "m"), Member::Unsettled));
        let v = class(&index, "pkg.mod.V");
        assert!(
            matches!(hierarchy.member(&v, "m"), Member::Defined(ref owner) if owner.symbol.as_str() == "pkg.mod.A.m"),
            "a base after the defining class does not reach it"
        );
    }

    #[test]
    fn a_deep_diamond_ladder_is_read_without_exponential_work() {
        // Each level joins two classes that both derive from the level below. A depth-first walk visits 2^40 paths.
        let mut source = String::from("class J0:\n    def m(self):\n        return 0\n\n");
        for level in 1..=40 {
            source.push_str(&format!(
                "class A{level}(J{below}):\n    pass\n\nclass B{level}(J{below}):\n    pass\n\nclass J{level}(A{level}, B{level}):\n    pass\n\n",
                below = level - 1
            ));
        }
        let index = index_of(&[("pkg/__init__.py", ""), ("pkg/ladder.py", &source)]);
        let mut hierarchy = Hierarchy::new(&index, "pkg");
        let top = class(&index, "pkg.ladder.J40");
        match hierarchy.member(&top, "m") {
            Member::Defined(owner) => assert_eq!(owner.symbol.as_str(), "pkg.ladder.J0.m"),
            _ => panic!("the ladder reaches J0.m"),
        }
    }

    #[test]
    fn a_refusal_text_is_cut_to_the_limit_with_its_ellipsis() {
        assert_eq!(echo(&"a".repeat(256)), "a".repeat(256));
        let cut = echo(&"a".repeat(300));
        assert_eq!(cut.len(), 256);
        assert!(cut.ends_with("..."));
        // Each "é" is two bytes. The cut keeps 252 bytes, which is the last boundary before 253, so the result is 255.
        let multi = echo(&"é".repeat(200));
        assert_eq!(multi.len(), 255);
        assert!(multi.ends_with("..."));
    }

    #[test]
    fn a_nested_class_shadows_an_imported_name_of_the_same_head() {
        // `ABC` is imported from `abc` at module level, and nested as a class of `Outer`. `Impl` is in `Outer`'s body, so its
        // base is the nested class, which the package defines, and not the import.
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "from abc import ABC\n\n\nclass Outer:\n    class ABC:\n        pass\n\n    class Impl(ABC):\n        pass\n",
            ),
        ]);
        let inner = class(&index, "pkg.mod.Outer.Impl");
        let hierarchy = Hierarchy::new(&index, "pkg");
        assert!(
            matches!(
                hierarchy.classify(&inner, 0, "ABC"),
                Node::Package(ref definition) if definition.symbol.as_str() == "pkg.mod.Outer.ABC"
            ),
            "the nested class is the base, not the import"
        );
    }

    #[test]
    fn a_re_export_cycle_is_unsettled_not_refused() {
        // The re-exports run in a cycle, so the name may resolve further: the call is unsettled and accepted.
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            ("pkg/a.py", "from .b import Y as X\n"),
            ("pkg/b.py", "from .a import X as Y\n"),
        ]);
        assert!(
            resolve_call(&index, "pkg", "a.X.put")
                .expect("it resolves")
                .unsettled
        );
    }

    #[test]
    fn a_star_import_leaves_a_name_it_may_bind_unsettled() {
        // A star import may bind a public name to the subject, which the index does not read. So the subject is asked, and a
        // call through the name the star import may bind is unsettled.
        let index = index_of(&[
            ("pkg/__init__.py", "from ._impl import *\n"),
            (
                "pkg/_impl.py",
                "class Queue:\n    def put(self, item):\n        return item\n",
            ),
        ]);
        let named = resolve_call(&index, "pkg", "Queue.put").expect("it resolves");
        assert!(named.unsettled);
    }

    #[test]
    fn a_name_bound_by_two_imports_is_not_read_as_either_of_them() {
        // `ABC` is imported from `abc` and from `other`. The engine does not know which one the runtime binds, so the class
        // is not settled as `abc.ABC`, and its member is unsettled.
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/z.py",
                "from abc import ABC\nfrom other import ABC\n\n\nclass Q(ABC):\n    def __init__(self):\n        pass\n",
            ),
        ]);
        let q = class(&index, "pkg.z.Q");
        let mut hierarchy = Hierarchy::new(&index, "pkg");
        assert!(matches!(hierarchy.member(&q, "put"), Member::Unsettled));
    }

    fn unsearchable_of(index: &SymbolIndex, text: &str) -> Option<Unsearchable> {
        let mut hierarchy = Hierarchy::new(index, "pkg");
        hierarchy.unsearchable(&Symbol::new(text).expect("a symbol"))
    }

    #[test]
    fn a_non_public_last_name_is_unstubbable_and_a_public_method_is_asked() {
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Quiet:\n    def _tick(self):\n        return 1\n\n    def __len__(self):\n        return 0\n\n    def run(self):\n        return 2\n",
            ),
        ]);
        for name in ["pkg.mod.Quiet._tick", "pkg.mod.Quiet.__len__"] {
            assert!(
                matches!(unsearchable_of(&index, name), Some(Unsearchable::Unstubbable(ref reason)) if reason.contains("the search cannot stub a non-public name")),
                "{name}"
            );
        }
        assert_eq!(unsearchable_of(&index, "pkg.mod.Quiet.run"), None);
        a_class_is_skipped(&index, "pkg.mod.Quiet");
    }

    /// Asserts that `subject` is skipped as a class (shape 4): the search cannot stub a class, whatever its bases are.
    fn a_class_is_skipped(index: &SymbolIndex, subject: &str) {
        assert!(
            matches!(
                unsearchable_of(index, subject),
                Some(Unsearchable::Unstubbable(ref reason)) if reason.contains("the search cannot stub a class")
            ),
            "{subject} is skipped as a class: {:?}",
            unsearchable_of(index, subject)
        );
    }

    #[test]
    fn the_name_the_search_stubs_decides_not_the_definition_it_resolves_to() {
        // `pkg._helper` is a private re-export of the public `pkg.mod.helper`. The search stubs the subject as written, so
        // `pkg._helper` is unstubbable, while the definition `pkg.mod.helper` is stubbable and asked.
        let index = index_of(&[
            ("pkg/__init__.py", "from .mod import helper as _helper\n"),
            ("pkg/mod.py", "def helper():\n    return 1\n"),
        ]);
        assert!(matches!(
            unsearchable_of(&index, "pkg._helper"),
            Some(Unsearchable::Unstubbable(_))
        ));
        assert_eq!(unsearchable_of(&index, "pkg.mod.helper"), None);
    }

    #[test]
    fn a_class_body_alias_of_a_private_method_is_unstubbable_as_its_own_name() {
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Quiet:\n    def _tick(self):\n        return 1\n\n\nclass Other:\n    tick = Quiet._tick\n",
            ),
        ]);
        assert!(matches!(
            unsearchable_of(&index, "pkg.mod.Quiet._tick"),
            Some(Unsearchable::Unstubbable(_))
        ));
        a_class_is_skipped(&index, "pkg.mod.Other");
    }

    #[test]
    fn a_class_whose_constructor_is_an_exception_base_is_unsearchable_with_its_members() {
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Frozen(Exception):\n    pass\n\n\nclass Stale(Frozen):\n    def refresh(self):\n        return 1\n",
            ),
        ]);
        for name in ["pkg.mod.Frozen", "pkg.mod.Stale", "pkg.mod.Stale.refresh"] {
            assert!(
                matches!(unsearchable_of(&index, name), Some(Unsearchable::Refused(ref reason)) if reason.contains("constructed by code outside")),
                "{name}"
            );
        }
        // The skip says only that the build writes no check for it (ruling 5). It does not say what a check can reach.
        let Some(Unsearchable::Refused(reason)) = unsearchable_of(&index, "pkg.mod.Stale.refresh")
        else {
            panic!("a member of an exception subclass is refused");
        };
        assert!(
            reason.ends_with("so the build does not write a check for it"),
            "{reason}"
        );
        assert!(!reason.contains("can call"), "{reason}");
    }

    #[test]
    fn a_subclass_the_package_constructs_keeps_its_members_asked() {
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Frozen(Exception):\n    pass\n\n\nclass Stale(Frozen):\n    def refresh(self):\n        return 1\n\n\nclass Sub(Stale):\n    def __init__(self):\n        self.ready = True\n",
            ),
        ]);
        a_class_is_skipped(&index, "pkg.mod.Frozen");
        assert_eq!(unsearchable_of(&index, "pkg.mod.Stale.refresh"), None);
        a_class_is_skipped(&index, "pkg.mod.Stale");
        assert_eq!(
            unsearchable_of(&index, "pkg.mod.Sub.__init__"),
            Some(Unsearchable::Init)
        );
    }

    #[test]
    fn an_init_bound_in_a_class_body_leaves_the_strict_rule_unapplied() {
        // The alias is an assignment the index reads as a binding, so the constructor is not settled.
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Frozen(Exception):\n    __init__ = make()\n",
            ),
        ]);
        // The strict rule needs a settled constructor, so it does not refuse `Frozen`. The class is still skipped as a class.
        a_class_is_skipped(&index, "pkg.mod.Frozen");
    }

    #[test]
    fn a_class_with_an_unknown_base_is_skipped_but_its_members_are_asked() {
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Lazy(make_base()):\n    def run(self):\n        return 1\n",
            ),
        ]);
        a_class_is_skipped(&index, "pkg.mod.Lazy");
        assert_eq!(unsearchable_of(&index, "pkg.mod.Lazy.run"), None);
    }

    #[test]
    fn a_module_level_init_is_unstubbable_and_a_package_constructor_is_init() {
        // `__init__` is Init only as the package's constructor. Any other `__init__` cannot be stubbed, since its last name is
        // not public (harness.py 572).
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "def __init__(value):\n    return value\n\n\nclass Queue:\n    def __init__(self, size):\n        self.size = size\n",
            ),
        ]);
        assert!(
            matches!(unsearchable_of(&index, "pkg.mod.__init__"), Some(Unsearchable::Unstubbable(ref reason)) if reason.contains("the search cannot stub a non-public name")),
            "a module-level __init__ is unstubbable"
        );
        assert_eq!(
            unsearchable_of(&index, "pkg.mod.Queue.__init__"),
            Some(Unsearchable::Init)
        );
    }

    #[test]
    fn the_public_name_rule_is_the_harness_pattern() {
        // harness.py 65 defines PUBLIC_NAME. `is_public_name` mirrors that pattern, so a change to the harness's pattern fails here.
        let harness = include_str!("../../../adapters/harness/python/harness.py");
        let line = harness
            .lines()
            .find(|line| line.starts_with("PUBLIC_NAME = re.compile("))
            .expect("PUBLIC_NAME in harness.py");
        let pattern = line
            .split_once("r\"")
            .and_then(|(_, rest)| rest.strip_suffix("\")"))
            .expect("PUBLIC_NAME is a raw string");
        assert_eq!(pattern, r"[A-Za-z][A-Za-z0-9_]*\Z");
        for (name, public) in [
            ("a", true),
            ("Queue", true),
            ("_helper", false),
            ("__init__", false),
            ("a1_b", true),
            ("1a", false),
            ("", false),
            ("a-b", false),
            ("é", false),
            ("a\n", false),
        ] {
            assert_eq!(is_public_name(name), public, "{name:?}");
        }
    }

    #[test]
    fn an_init_of_a_class_with_a_package_constructor_is_init() {
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Queue:\n    def __init__(self, size):\n        self.size = size\n",
            ),
        ]);
        assert_eq!(
            unsearchable_of(&index, "pkg.mod.Queue.__init__"),
            Some(Unsearchable::Init)
        );
        a_class_is_skipped(&index, "pkg.mod.Queue");
    }

    #[test]
    fn an_order_cut_at_the_depth_limit_is_not_remembered() {
        // The chain is longer than the depth limit. A lookup from the far end is cut, and that cut must not answer a later
        // lookup from a nearer class, whose order is settled.
        let mut source = String::from("class C0:\n    def m(self):\n        return 1\n");
        for depth in 1..=300 {
            source.push_str(&format!("\n\nclass C{depth}(C{}):\n    pass\n", depth - 1));
        }
        let index = index_of(&[("pkg/__init__.py", ""), ("pkg/chain.py", &source)]);
        let mut hierarchy = Hierarchy::new(&index, "pkg");
        let far = class(&index, "pkg.chain.C300");
        assert!(matches!(hierarchy.member(&far, "m"), Member::Unsettled));
        let near = class(&index, "pkg.chain.C44");
        assert!(matches!(hierarchy.member(&near, "m"), Member::Defined(_)));
    }

    /// Every reason of an `Unsearchable` the search gives a class or a re-export (shapes 4 and 5), for the tests below.
    fn stub_refusal(index: &SymbolIndex, subject: &str) -> Option<String> {
        match unsearchable_of(index, subject) {
            Some(Unsearchable::Unstubbable(reason)) => Some(reason),
            _ => None,
        }
    }

    #[test]
    fn a_class_is_skipped_as_a_class_and_its_method_is_not_skipped_by_that_rule() {
        // Shape 4: a class is never stubbed (harness.py 586). A method is a method, so the class rule does not reach it.
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Plain:\n    def run(self):\n        return 1\n\n\nclass Nested:\n    class Inner:\n        def go(self):\n            return 2\n",
            ),
        ]);
        a_class_is_skipped(&index, "pkg.mod.Plain");
        assert_eq!(unsearchable_of(&index, "pkg.mod.Plain.run"), None);
        // A class in a class body is refused at harness.py 604, and the same rule skips it.
        let inner =
            stub_refusal(&index, "pkg.mod.Nested.Inner").expect("a nested class is skipped");
        assert!(inner.contains("the search cannot stub a class"), "{inner}");
        assert!(inner.contains("570"), "{inner}");
        assert_eq!(unsearchable_of(&index, "pkg.mod.Nested.Inner.go"), None);
    }

    #[test]
    fn a_class_with_a_decorator_the_engine_does_not_know_is_asked() {
        // A decorator may replace the class with another object, which the engine cannot see, so the skip is not certain.
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "def register(cls):\n    return cls\n\n\n@register\nclass Tagged:\n    def run(self):\n        return 1\n",
            ),
        ]);
        assert_eq!(unsearchable_of(&index, "pkg.mod.Tagged"), None);
        assert_eq!(unsearchable_of(&index, "pkg.mod.Tagged.run"), None);
    }

    #[test]
    fn a_function_re_exported_from_another_module_is_skipped_when_the_index_is_certain() {
        // Shape 5: `pkg.helper` names `pkg.mod.helper`, a function of another module, which stub_owner refuses (harness.py 592).
        let index = index_of(&[
            ("pkg/__init__.py", "from .mod import helper\n"),
            ("pkg/mod.py", "def helper():\n    return 1\n"),
        ]);
        let reason = stub_refusal(&index, "pkg.helper").expect("the re-export is skipped");
        assert!(
            reason.contains("the search cannot stub a function re-exported from another module"),
            "{reason}"
        );
        assert!(reason.contains("pkg.mod.helper"), "{reason}");
        // The definition, written under its own module, is asked.
        assert_eq!(unsearchable_of(&index, "pkg.mod.helper"), None);
    }

    #[test]
    fn a_re_export_through_a_module_named_by_two_files_is_asked() {
        // `pkg.impl` is both `pkg/impl.py` and `pkg/impl/__init__.py`, so the harness would read one of them, and the index does
        // not settle the name: the subject is asked, whichever file the function is in.
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            ("pkg/impl.py", "def helper():\n    return 1\n"),
            ("pkg/impl/__init__.py", "def helper():\n    return 2\n"),
            ("pkg/reexp.py", "from pkg.impl import helper\n"),
        ]);
        assert_eq!(unsearchable_of(&index, "pkg.reexp.helper"), None);
        assert_eq!(unsearchable_of(&index, "pkg.impl.helper"), None);
    }

    #[test]
    fn a_re_export_the_index_cannot_settle_is_asked() {
        // A star import after the binding may rebind the name, so the index does not settle it.
        let star = index_of(&[
            (
                "pkg/__init__.py",
                "from .mod import helper\nfrom .other import *\n",
            ),
            ("pkg/mod.py", "def helper():\n    return 1\n"),
            ("pkg/other.py", "def helper():\n    return 2\n"),
        ]);
        assert_eq!(
            unsearchable_of(&star, "pkg.helper"),
            None,
            "a star import may rebind it"
        );

        // Two unconditional imports bind the name in turn, so the last one is what the package exports, and the index settles it.
        let twice = index_of(&[
            (
                "pkg/__init__.py",
                "from .mod import helper\nfrom .other import helper\n",
            ),
            ("pkg/mod.py", "def helper():\n    return 1\n"),
            ("pkg/other.py", "def helper():\n    return 2\n"),
        ]);
        let reason = stub_refusal(&twice, "pkg.helper").expect("the last binding is skipped");
        assert!(reason.contains("`pkg.other.helper`"), "{reason}");

        // A binding in a branch may not run, so the name is ambiguous and it is asked.
        let branched = index_of(&[
            (
                "pkg/__init__.py",
                "try:\n    from .mod import helper\nexcept ImportError:\n    from .other import helper\n",
            ),
            ("pkg/mod.py", "def helper():\n    return 1\n"),
            ("pkg/other.py", "def helper():\n    return 2\n"),
        ]);
        assert_eq!(
            unsearchable_of(&branched, "pkg.helper"),
            None,
            "a branch binding is ambiguous"
        );

        // A decorator the engine does not know may replace the function.
        let decorated = index_of(&[
            ("pkg/__init__.py", "from .mod import helper\n"),
            (
                "pkg/mod.py",
                "def wrap(f):\n    return f\n\n\n@wrap\ndef helper():\n    return 1\n",
            ),
        ]);
        assert_eq!(
            unsearchable_of(&decorated, "pkg.helper"),
            None,
            "a decorator may change it"
        );

        // A name bound by assignment is not a definition, so it is not a function re-export.
        let assigned = index_of(&[
            ("pkg/__init__.py", "from .mod import helper\n"),
            (
                "pkg/mod.py",
                "def helper():\n    return 1\n\n\nhelper = 3\n",
            ),
        ]);
        assert_eq!(
            unsearchable_of(&assigned, "pkg.helper"),
            None,
            "an assignment is not a definition"
        );
    }

    #[test]
    fn a_function_reached_through_a_module_alias_is_asked() {
        // `alias` names the module `pkg.mod` under another name. The written module `pkg.alias` is not a module of the package,
        // so the rule does not know that stub_owner would refuse `pkg.alias.helper`, and the subject is asked.
        let index = index_of(&[
            ("pkg/__init__.py", "from . import mod as alias\n"),
            ("pkg/mod.py", "def helper():\n    return 1\n"),
        ]);
        assert_eq!(unsearchable_of(&index, "pkg.alias.helper"), None);
    }

    #[test]
    fn a_same_module_function_is_asked() {
        // A function defined in the module it is written under is not a re-export, so stub_owner accepts it.
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            ("pkg/mod.py", "def helper():\n    return 1\n"),
        ]);
        assert_eq!(unsearchable_of(&index, "pkg.mod.helper"), None);
    }

    #[test]
    fn an_unsearchable_reason_round_trips_through_the_journal_encoding() {
        // The journal writes each rule as the serde value of `Unsearchable`, and a resume reads it back. The class and the
        // re-export reasons are the same variant, so the encoding is unchanged, and an old log that names only the older
        // variants still reads.
        let index = index_of(&[
            ("pkg/__init__.py", "from .mod import helper\n"),
            (
                "pkg/mod.py",
                "def helper():\n    return 1\n\n\nclass Plain:\n    pass\n",
            ),
        ]);
        for subject in ["pkg.helper", "pkg.mod.Plain", "pkg.mod.helper"] {
            let rule = unsearchable_of(&index, subject);
            let value = serde_json::to_value(&rule).expect("the rule encodes");
            let back: Option<Unsearchable> =
                serde_json::from_value(value).expect("the rule decodes");
            assert_eq!(back, rule, "{subject}");
        }
        let init: Unsearchable =
            serde_json::from_value(serde_json::json!("Init")).expect("an older log");
        assert_eq!(init, Unsearchable::Init);
    }
}
