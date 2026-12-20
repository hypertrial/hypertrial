//! The harness contract for check traces, read statically: the rules `harness.py` applies to the names, the order and the
//! kinds of a trace before any run, and the resolution of a name through the package's classes, inherited members
//! included.
//!
//! The principle: the engine refuses a trace, or leaves an obligation unasked, only when it is certain that the harness
//! would refuse the trace or could not run it. When it is uncertain (a base it cannot see into, a name bound in more than
//! one way, a decorator it does not know, an attribute that may be set dynamically), it accepts, and the harness decides.
//! A name the engine cannot settle is `unsettled`. The subject rule counts an unsettled call as a possible call of the
//! subject. A rule that needs the run (whether a constructor raises, whether an attribute exists on the instance, whether a
//! value is callable) is left to the harness, which reports it as an error.

use hypertrial_contracts::{RelPath, Symbol, Trace};
use hypertrial_repository::{
    Binding, BindingRole, Definition, Resolution, SymbolIndex, SymbolKind, Unresolved, Value,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The most steps a trace may have (harness.py 47, MAX_STEPS), counted from one (harness.py 155-156).
pub const MAX_STEPS: usize = 200;

/// How deep a class's bases are followed before its order is treated as unsettled.
const MAX_DEPTH: usize = 256;

/// The most bytes of a model's text that a refusal reason shows, the ellipsis included.
const ECHO_BYTES: usize = 256;

/// The builtin exception classes. Their constructor is `BaseException`'s, and `constructor_owned` refuses a constructor that
/// is not the package's or the base object's (harness.py 347-356). A class on one of them is certainly refused, so no
/// check can construct it.
const BUILTIN_EXCEPTIONS: [&str; 14] = [
    "BaseException",
    "Exception",
    "ArithmeticError",
    "AssertionError",
    "AttributeError",
    "IndexError",
    "KeyError",
    "LookupError",
    "NotImplementedError",
    "OSError",
    "RuntimeError",
    "StopIteration",
    "TypeError",
    "ValueError",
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

/// The parts of a name as the harness reads them: one leading package part is dropped (harness.py 319-320, locate).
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

/// The constructor of a class: its `__init__` and `__new__` must be the package's own or the base object's, as
/// `constructor_owned` requires (harness.py 347-356). A builtin exception class on the order is certainly refused. The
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

/// The method `method` of a class, as the harness calls it on the instance (harness.py 379-392).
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
        // An instance attribute of the same name may be callable, and the harness calls it (harness.py 402-423).
        Member::Missing if hierarchy.may_shadow(class, method) => Ok(Named::unsettled()),
        Member::Missing => Err(format!(
            "calls {shown}, which is not a definition of the package"
        )),
    }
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
    let steps = trace.steps();
    if steps.len() > MAX_STEPS {
        return Err(format!(
            "the {name} has {} steps, and the harness runs at most {MAX_STEPS}",
            steps.len()
        ));
    }
    // The classes constructed so far in this trace, by resolved symbol. The harness keys its instances by class object,
    // and a trace starts with none (harness.py 641, bound[obj] at 376).
    let mut constructed: BTreeSet<String> = BTreeSet::new();
    // A step whose name is unsettled may construct any class, so after one, a construction is not known to be missing.
    let mut maybe_constructed = false;
    for (number, step) in steps.iter().enumerate() {
        let at = format!("the {name} step {}", number + 1);
        let written = step.call.operation.as_str();
        let shown = echo(written);
        let named =
            resolve_call_in(hierarchy, written).map_err(|reason| format!("{at} {reason}"))?;
        // A call's names are public, except `Class.__init__` (harness.py 160-169 through operation_name_ok, 118-128).
        let parts = relative_parts(package, written);
        if let Some(part) = refused_part(&parts, true) {
            return Err(format!(
                "{at} calls {shown}, which has {}: the harness calls public names only, and a class is constructed by `Class.__init__`",
                echo(part)
            ));
        }
        // What the first class or function on the path is (harness.py 315-344 locate, 369-399 invoke). A step whose name is
        // unsettled is not refused on its shape: the definition it reaches may be replaced by a decorator, or the member
        // may be an instance attribute.
        if let Reached::Found(class, count) = reached(index, package, &parts)
            && !named.unsettled
        {
            let class_name = echo(parts[count - 1]);
            match (class.kind, &parts[count..]) {
                (SymbolKind::Class, ["__init__"]) => {
                    // A constructor step binds the class for the rest of the trace (harness.py 370-378).
                    constructed.insert(class.symbol.as_str().to_owned());
                }
                (SymbolKind::Class, [_]) => {
                    // A method needs an instance of its class, bound by an earlier step (harness.py 379-381).
                    if !maybe_constructed && !constructed.contains(class.symbol.as_str()) {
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
                // A module-level function is called directly (harness.py 396-398).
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
        for observation in &step.observations {
            let observed = observation.name.as_str();
            let shown = echo(observed);
            let at = format!("{at} observes {shown}");
            // An observation is `Class.attribute`, with public names and no constructor (harness.py 185-193, 118-128).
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
            let (class, count) = match reached(index, package, prefix) {
                Reached::Found(class, count) => (class, count),
                Reached::Missing => return Err(not_a_class()),
                Reached::Unsettled => continue,
            };
            // A decorator may replace the class, so what the observation reads is not settled.
            if class.unknown_decorator {
                continue;
            }
            if class.kind != SymbolKind::Class || count != prefix.len() {
                return Err(not_a_class());
            }
            let class_name = echo(prefix[count - 1]);
            // The instance must be bound by a construction in this trace, which this step's call may be (harness.py
            // 412-413).
            if !maybe_constructed && !constructed.contains(class.symbol.as_str()) {
                return Err(format!(
                    "{at} before any {class_name} is constructed in that trace: a `{class_name}.__init__` step comes first"
                ));
            }
            // A method read as an attribute is a bound method, which the harness does not return as a value (harness.py
            // 421-422). An instance attribute of the same name may shadow it, and the engine cannot see every way one is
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
        }
    }
    Ok(())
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
fn is_public_name(part: &str) -> bool {
    let mut chars = part.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && chars.all(|next| next.is_ascii_alphanumeric() || next == '_')
}

/// The longest chain of parts that reaches a definition inside `package`, as the harness walks it (harness.py 315-344,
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
    /// The code files whose values and hazards the skip reads, or every file the index read when `None` (O75).
    code: Option<BTreeSet<RelPath>>,
}

impl<'a> Hierarchy<'a> {
    /// The hierarchy of the package's classes in `index`.
    pub fn new(index: &'a SymbolIndex, package: &'a str) -> Self {
        Self {
            index,
            package,
            orders: BTreeMap::new(),
            cut: false,
            code: None,
        }
    }

    /// Reads the values and hazards of the given code files only, for the skip (O75). The harness runs code, not tests or
    /// documents, so a value in a test cannot reach a check. Without this, every file the index read counts.
    pub fn over_code(mut self, code: &[RelPath]) -> Self {
        self.code = Some(code.iter().cloned().collect());
        self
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
            _ if BUILTIN_EXCEPTIONS.contains(&text) => Node::Exception(text.to_owned()),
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
                // `__new__` (harness.py 347-356). The order past it is approximate, so any other name is unsettled.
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

/// The enclosing scopes of a class, from its own parent outward to the package's module.
/// Why an obligation's subject is certainly not searched, or that its constructor is the package's (O75). The checks stage
/// records each one, and the search reads them, so the reason and the search agree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unsearchable {
    /// No check can call the subject under the harness contract, so the obligation is not asked. The reason names the rule.
    Refused(String),
    /// The `__init__` of a class whose constructor is the package's. A check can call it, but the stub search cannot stub it
    /// (`stub_owner`, line 544), so the obligation is asked and its claim cannot be searched.
    Init,
}

/// The last segment of a dotted name.
fn last_segment(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// Whether a name is private: it begins with an underscore and is not a dunder.
fn is_private(name: &str) -> bool {
    name.starts_with('_') && !is_dunder(name)
}

/// Whether a name is a dunder: it begins and ends with two underscores.
fn is_dunder(name: &str) -> bool {
    name.len() > 4 && name.starts_with("__") && name.ends_with("__")
}

impl<'a> Hierarchy<'a> {
    /// The certain reason no check can call `subject` under the harness contract, or `Init`, or `None` when the engine cannot
    /// be sure. `None` means the obligation is asked, as it is for every subject the engine cannot settle (O75).
    pub fn unsearchable(&mut self, subject: &Symbol) -> Option<Unsearchable> {
        let index = self.index;
        let Resolution::Defined(definition) = index.resolve(subject) else {
            return None;
        };
        let (_, last) = subject.as_str().rsplit_once('.')?;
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
        // A skip is taken only where no value the package assigns may be the subject (O75).
        if !self.skip_allowed(subject, owner.as_ref()) {
            return None;
        }
        if let Some(owner) = &owner
            && let Some(reason) = self.certainly_unconstructed(owner)
        {
            return Some(Unsearchable::Refused(reason));
        }
        if (is_dunder(last) && last != "__init__") || is_private(last) {
            if self.public_alias_may_reach(subject) {
                return None;
            }
            let kind = if is_dunder(last) {
                "a dunder name"
            } else {
                "a private name"
            };
            return Some(Unsearchable::Refused(format!(
                "`{last}` is {kind}: the harness refuses it by name in every trace, and no value the package assigns names it"
            )));
        }
        None
    }

    /// Whether a skip may be taken for `subject` (O75). It may not when the scan has not read the whole package, since a
    /// construct it cannot read may reach the subject. It may not when a value the package assigns may be the subject or
    /// its owner: an unknown value (a call, say) may be any object, and a name is the subject when its last segment is the
    /// subject's or the owner's. Names are not resolved, since a written name has no qualified form to resolve.
    fn skip_allowed(&self, subject: &Symbol, owner: Option<&Definition>) -> bool {
        let read = |path: &RelPath| self.code.as_ref().is_none_or(|code| code.contains(path));
        if self.index.hazards().iter().any(|hazard| read(&hazard.path)) {
            return false;
        }
        let last = last_segment(subject.as_str());
        let owner_last = owner.map(|owner| last_segment(owner.symbol.as_str()));
        self.index
            .values()
            .iter()
            .filter(|(path, _)| read(path))
            .all(|(_, value)| match value {
                Value::Unknown => false,
                Value::Name(name) => {
                    let end = last_segment(name);
                    end != last && Some(end) != owner_last
                }
            })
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
    /// its members. `None` when a class that may have `owner` in its order might be constructed, or the engine cannot tell.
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
             class of the package that has `{}` in its order can be constructed",
            owner.symbol,
            echo(&exception),
            owner.symbol,
        ))
    }

    /// Whether no instance of `class` can be made by the trace: its order is settled, a builtin exception class gives its
    /// constructor, and no class of its order defines or binds `__init__` or `__new__`, so the harness refuses it.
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

    /// Whether a name that is public in the package may reach `subject`, so a check can call it by that name. A public
    /// import reaches the subject when it resolves to it or cannot be resolved. An assignment is read through its value
    /// by `skip_allowed`, not here.
    fn public_alias_may_reach(&self, subject: &Symbol) -> bool {
        self.index.bindings().any(|binding| {
            let name = binding
                .symbol
                .as_str()
                .rsplit('.')
                .next()
                .unwrap_or_default();
            if name.starts_with('_') {
                return false;
            }
            match &binding.role {
                BindingRole::Definition => false,
                // An assignment reaches the subject only through its value, which `skip_allowed` reads.
                BindingRole::Assignment => false,
                BindingRole::Import { target } => {
                    if !self.in_package(target.as_str()) {
                        return false;
                    }
                    match self.index.resolve(&binding.symbol) {
                        Resolution::Defined(definition) => definition.symbol == *subject,
                        _ => true,
                    }
                }
                // A binding form the engine does not know may bind anything.
                _ => true,
            }
        })
    }
}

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
    fn a_private_or_dunder_name_is_unsearchable_and_a_public_one_is_asked() {
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Quiet:\n    def _tick(self):\n        return 1\n\n    def __len__(self):\n        return 0\n\n    def run(self):\n        return 2\n",
            ),
        ]);
        for name in ["pkg.mod.Quiet._tick", "pkg.mod.Quiet.__len__"] {
            assert!(
                matches!(unsearchable_of(&index, name), Some(Unsearchable::Refused(ref reason)) if reason.contains("refuses it by name")),
                "{name}"
            );
        }
        assert_eq!(unsearchable_of(&index, "pkg.mod.Quiet.run"), None);
        assert_eq!(unsearchable_of(&index, "pkg.mod.Quiet"), None);
    }

    /// The exception class `Stale` and the private method `Quiet._tick`, with `extra` appended to the module.
    fn routes_module(extra: &str) -> SymbolIndex {
        let text = format!(
            "class Stale(Exception):\n    def refresh(self):\n        return 1\n\n\nclass Quiet:\n    def _tick(self):\n        return 1\n\n{extra}"
        );
        index_of(&[("pkg/__init__.py", ""), ("pkg/mod.py", &text)])
    }

    #[test]
    fn an_alias_of_the_subject_or_its_owner_keeps_it_asked() {
        // An alias in a constructible class (A), in a class body (B), and at module level (B): each is evaluated after the
        // stub is installed, so the subject is asked. The control has no alias, and is skipped.
        let control = routes_module("");
        assert!(matches!(
            unsearchable_of(&control, "pkg.mod.Stale.refresh"),
            Some(Unsearchable::Refused(_))
        ));
        for extra in [
            "class Other:\n    def __init__(self):\n        self.refresh = Stale.refresh\n",
            "class Other:\n    refresh = Stale.refresh\n",
            "REFRESH = Stale.refresh\n",
        ] {
            let index = routes_module(extra);
            assert_eq!(
                unsearchable_of(&index, "pkg.mod.Stale.refresh"),
                None,
                "{extra:?}"
            );
        }
    }

    #[test]
    fn an_instance_attribute_that_holds_a_private_method_keeps_it_asked() {
        // M2: `self.tick = self._tick` gives an instance a route to the private method.
        let aliased = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Quiet:\n    def __init__(self):\n        self.tick = self._tick\n\n    def _tick(self):\n        return 1\n",
            ),
        ]);
        assert_eq!(unsearchable_of(&aliased, "pkg.mod.Quiet._tick"), None);
        let plain = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Quiet:\n    def __init__(self, size):\n        self.size = size\n\n    def _tick(self):\n        return 1\n",
            ),
        ]);
        // A parameter assigned to an attribute names a local, not the subject.
        assert!(matches!(
            unsearchable_of(&plain, "pkg.mod.Quiet._tick"),
            Some(Unsearchable::Refused(_))
        ));
    }

    #[test]
    fn a_construct_the_scan_cannot_read_keeps_every_subject_asked() {
        // M3 and the guard patterns: each one can give a name a value the scan does not read, so no skip is taken for any
        // subject of the package.
        for extra in [
            "def tamper(o):\n    setattr(o, 'x', 1)\n",
            "def tamper(o):\n    return o.__dict__\n",
            "def tamper(o):\n    o.attr = 1\n",
            "def tamper(o):\n    exec('pass')\n",
            "class Dyn:\n    def __getattr__(self, name):\n        return 1\n",
            "def tamper(o, name):\n    return getattr(o, name)\n",
        ] {
            let index = routes_module(extra);
            assert_eq!(
                unsearchable_of(&index, "pkg.mod.Quiet._tick"),
                None,
                "{extra:?}"
            );
            assert_eq!(
                unsearchable_of(&index, "pkg.mod.Stale.refresh"),
                None,
                "{extra:?}"
            );
        }
    }

    #[test]
    fn a_construct_in_a_test_file_does_not_block_a_skip_over_the_code_files() {
        // The harness runs code, not tests, so a test file's `setattr` and call on the right of an assignment are not
        // routes to a check. The skip reads the code files only.
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Quiet:\n    def _tick(self):\n        return 1\n",
            ),
            (
                "tests/test_mod.py",
                "queue = Quiet()\nsetattr(queue, 'x', 1)\n",
            ),
        ]);
        let code = [
            RelPath::new("pkg/__init__.py").expect("a path"),
            RelPath::new("pkg/mod.py").expect("a path"),
        ];
        let mut hierarchy = Hierarchy::new(&index, "pkg").over_code(&code);
        let subject = Symbol::new("pkg.mod.Quiet._tick").expect("a symbol");
        assert!(matches!(
            hierarchy.unsearchable(&subject),
            Some(Unsearchable::Refused(_))
        ));
        // Without the scope, the test file's `setattr` keeps it asked.
        assert_eq!(unsearchable_of(&index, "pkg.mod.Quiet._tick"), None);
    }

    #[test]
    fn a_public_assignment_or_import_that_may_reach_a_private_name_keeps_it_asked() {
        let assigned = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Quiet:\n    def _tick(self):\n        return 1\n\n\nclass Other:\n    tick = Quiet._tick\n",
            ),
        ]);
        assert_eq!(unsearchable_of(&assigned, "pkg.mod.Quiet._tick"), None);
        let reexported = index_of(&[
            ("pkg/__init__.py", "from .mod import _helper as helper\n"),
            ("pkg/mod.py", "def _helper():\n    return 1\n"),
        ]);
        assert_eq!(unsearchable_of(&reexported, "pkg.mod._helper"), None);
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
    }

    #[test]
    fn a_subclass_the_package_constructs_keeps_its_base_and_its_members_asked() {
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Frozen(Exception):\n    pass\n\n\nclass Stale(Frozen):\n    def refresh(self):\n        return 1\n\n\nclass Sub(Stale):\n    def __init__(self):\n        self.ready = True\n",
            ),
        ]);
        assert_eq!(unsearchable_of(&index, "pkg.mod.Frozen"), None);
        assert_eq!(unsearchable_of(&index, "pkg.mod.Stale.refresh"), None);
        assert_eq!(unsearchable_of(&index, "pkg.mod.Stale"), None);
        assert_eq!(
            unsearchable_of(&index, "pkg.mod.Sub.__init__"),
            Some(Unsearchable::Init)
        );
    }

    #[test]
    fn an_init_bound_in_a_class_body_keeps_the_exception_class_asked() {
        // The alias is an assignment the index reads as a binding, so the constructor is not settled.
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Frozen(Exception):\n    __init__ = make()\n",
            ),
        ]);
        assert_eq!(unsearchable_of(&index, "pkg.mod.Frozen"), None);
    }

    #[test]
    fn a_class_with_an_unknown_base_is_asked_with_its_members() {
        let index = index_of(&[
            ("pkg/__init__.py", ""),
            (
                "pkg/mod.py",
                "class Lazy(make_base()):\n    def run(self):\n        return 1\n",
            ),
        ]);
        assert_eq!(unsearchable_of(&index, "pkg.mod.Lazy"), None);
        assert_eq!(unsearchable_of(&index, "pkg.mod.Lazy.run"), None);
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
        assert_eq!(unsearchable_of(&index, "pkg.mod.Queue"), None);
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
}
