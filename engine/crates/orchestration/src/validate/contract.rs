//! The static part of the harness contract for check traces: the rules `harness.py` applies to the names, the order and the
//! kinds of a trace, which need no run, and the resolution of a name through the package's classes, inherited members
//! included. The subject rule and the contract read names through the same resolution, so they agree. A rule that needs
//! the run (whether a constructor raises, whether an attribute exists on the instance, whether a value is callable) is
//! left to the harness, which reports it as an error.

use hypertrial_contracts::{Symbol, Trace};
use hypertrial_repository::{Definition, Resolution, SymbolIndex, SymbolKind, Unresolved};
use std::collections::BTreeSet;

/// The most steps a trace may have (harness.py 47, MAX_STEPS), counted from one (harness.py 155-156).
pub const MAX_STEPS: usize = 200;

/// How many base classes deep a hierarchy is followed before it is treated as unsettled.
const MAX_BASES: usize = 32;

/// The most bytes of a model's text that a refusal reason shows.
const ECHO_BYTES: usize = 256;

#[derive(Debug)]
/// A name in a call or an observation, resolved through the package.
pub struct Named {
    /// The symbols the name counts as calling, for the subject rule: the member as its class is written, and the
    /// definition it reaches, which is a base's when the member is inherited.
    pub symbols: Vec<String>,
    /// Whether the member is a property, which the harness reads as an attribute and never calls.
    pub property: bool,
}

/// What a member name reaches in a class's hierarchy.
enum Member {
    /// A definition of the package, in the class or in a package base.
    Defined(Definition),
    /// A name bound in a class body in a way that is not a definition, or in more than one way.
    Unsettled,
    /// A name that a base outside the package may define. The base's text is named.
    Outside(String),
    /// No class of the package defines the name, so it comes from `object` or does not exist.
    Missing,
}

/// What a base expression of a class is.
enum Base {
    /// A class of the package.
    Package(Definition),
    /// The builtin `object`.
    Object,
    /// Anything else: a class outside the package, or an expression that is not a name.
    Outside,
}

/// The model's text as a refusal reason shows it: at most `ECHO_BYTES` bytes, cut at a character boundary.
pub fn echo(text: &str) -> String {
    if text.len() <= ECHO_BYTES {
        return text.to_owned();
    }
    let mut end = ECHO_BYTES;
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
    let shown = echo(operation);
    let parts = relative_parts(package, operation);
    let Some((class, count)) = reached(index, package, &parts) else {
        return Err(format!(
            "calls {shown}, which is not a definition of the package"
        ));
    };
    match (class.kind, &parts[count..]) {
        (SymbolKind::Function, []) | (SymbolKind::Class, []) => Ok(Named {
            symbols: vec![class.symbol.as_str().to_owned()],
            property: false,
        }),
        (SymbolKind::Class, ["__init__"]) => constructor(index, package, &class, &shown),
        (SymbolKind::Class, [method]) => method_of(index, package, &class, method, &shown),
        (SymbolKind::Class, _) => Err(format!("calls {shown}, which names no method of a class")),
        _ => Err(format!(
            "calls {shown}, which does not name a class or a function"
        )),
    }
}

/// The constructor of a class: its `__init__` and `__new__` must be the package's own or the base object's, as
/// `constructor_owned` requires (harness.py 347-356). The symbols name the class as written, and the `__init__` it reaches.
fn constructor(
    index: &SymbolIndex,
    package: &str,
    class: &Definition,
    shown: &str,
) -> Result<Named, String> {
    let mut symbols = vec![format!("{}.__init__", class.symbol)];
    for method in ["__init__", "__new__"] {
        match member(index, package, class, method, 0) {
            Member::Outside(base) => {
                return Err(format!(
                    "calls {shown}, which is constructed by code outside the package: `{method}` comes from {}, which is not a class of the package",
                    echo(&base)
                ));
            }
            Member::Unsettled => {
                return Err(format!(
                    "calls {shown}, whose `{method}` the package binds in more than one way"
                ));
            }
            Member::Defined(definition) if method == "__init__" => {
                symbols.push(definition.symbol.as_str().to_owned());
            }
            Member::Defined(_) | Member::Missing => {}
        }
    }
    Ok(Named {
        symbols,
        property: false,
    })
}

/// The method `method` of a class, as the harness calls it on the instance (harness.py 379-392).
fn method_of(
    index: &SymbolIndex,
    package: &str,
    class: &Definition,
    method: &str,
    shown: &str,
) -> Result<Named, String> {
    match member(index, package, class, method, 0) {
        Member::Defined(definition) if definition.kind == SymbolKind::Method => Ok(Named {
            symbols: vec![
                format!("{}.{method}", class.symbol),
                definition.symbol.as_str().to_owned(),
            ],
            property: definition.property,
        }),
        Member::Defined(_) => Err(format!("calls {shown}, which is not a method of a class")),
        Member::Outside(base) => Err(format!(
            "calls {shown}, which comes from {}, which is not a class of the package",
            echo(&base)
        )),
        Member::Unsettled => Err(format!(
            "calls {shown}, which the package binds in more than one way"
        )),
        Member::Missing => Err(format!(
            "calls {shown}, which is not a definition of the package"
        )),
    }
}

/// Why no check can call `subject` under the harness contract, or `None` when a check could. The reasons are those the
/// static rules give: a name the harness refuses, a property (never called), and a class or method whose constructor
/// comes from outside the package.
pub fn uncallable(index: &SymbolIndex, package: &str, subject: &Symbol) -> Option<String> {
    let Resolution::Defined(definition) = index.resolve(subject) else {
        return None;
    };
    // A constructor is called as `Class.__init__`, so its subject may end in `__init__` (harness.py 160-169).
    if let Some(part) = refused_part(&relative_parts(package, subject.as_str()), true) {
        return Some(format!(
            "its name has {part}, which the harness does not call: it calls public names only"
        ));
    }
    match definition.kind {
        SymbolKind::Function => None,
        SymbolKind::Class => constructor_outside(index, package, &definition),
        SymbolKind::Method if definition.property => Some(
            "it is a property, which the harness reads as an attribute and never calls".to_owned(),
        ),
        SymbolKind::Method => {
            let (owner, _) = subject.as_str().rsplit_once('.')?;
            match index.resolve(&Symbol::new(owner).ok()?) {
                Resolution::Defined(class) => constructor_outside(index, package, &class),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The reason a class's constructor comes from outside the package, when it does.
fn constructor_outside(index: &SymbolIndex, package: &str, class: &Definition) -> Option<String> {
    for method in ["__init__", "__new__"] {
        if let Member::Outside(base) = member(index, package, class, method, 0) {
            return Some(format!(
                "{} is constructed by code outside the package: `{method}` comes from {}, which is not a class of the package",
                class.symbol,
                echo(&base)
            ));
        }
    }
    None
}

/// The static part of the harness contract, for one trace. `name` is the trace's name in the refusals. Each rule names
/// the harness lines it mirrors. A refusal names the step and the reason, so the repair round can fix the step.
pub fn harness_contract(
    index: &SymbolIndex,
    package: &str,
    name: &str,
    trace: &Trace,
) -> Result<(), String> {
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
    for (number, step) in steps.iter().enumerate() {
        let at = format!("the {name} step {}", number + 1);
        let written = step.call.operation.as_str();
        let shown = echo(written);
        let named =
            resolve_call(index, package, written).map_err(|reason| format!("{at} {reason}"))?;
        // A call's names are public, except `Class.__init__` (harness.py 160-169 through operation_name_ok, 118-128).
        let parts = relative_parts(package, written);
        if let Some(part) = refused_part(&parts, true) {
            return Err(format!(
                "{at} calls {shown}, which has {}: the harness calls public names only, and a class is constructed by `Class.__init__`",
                echo(part)
            ));
        }
        // What the first class or function on the path is (harness.py 315-344 locate, 369-399 invoke).
        let Some((class, count)) = reached(index, package, &parts) else {
            return Err(format!(
                "{at} calls {shown}, which does not name a class or a function"
            ));
        };
        let class_name = echo(parts[count - 1]);
        match (class.kind, &parts[count..]) {
            (SymbolKind::Class, ["__init__"]) => {
                // A constructor step binds the class for the rest of the trace (harness.py 370-378).
                constructed.insert(class.symbol.as_str().to_owned());
            }
            (SymbolKind::Class, [_]) => {
                // A method needs an instance of its class, bound by an earlier step (harness.py 379-381).
                if !constructed.contains(class.symbol.as_str()) {
                    return Err(format!(
                        "{at} calls {shown} before any {class_name} is constructed in that trace: a `{class_name}.__init__` step comes first"
                    ));
                }
                // A property is read as an attribute, and the harness does not call it (harness.py 386-389).
                if named.property {
                    return Err(format!(
                        "{at} calls {shown}, which is a property: read it as an observation, not as a call"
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
            // The part before the attribute must be a class, with nothing after it (harness.py 402-410).
            let not_a_class = || {
                format!(
                    "{at}: {} does not name a class of the package, so its attribute cannot be read",
                    echo(&prefix.join("."))
                )
            };
            let Some((class, count)) = reached(index, package, prefix) else {
                return Err(not_a_class());
            };
            if class.kind != SymbolKind::Class || count != prefix.len() {
                return Err(not_a_class());
            }
            let class_name = echo(prefix[count - 1]);
            // The instance must be bound by a construction in this trace, which this step's call may be (harness.py
            // 412-413).
            if !constructed.contains(class.symbol.as_str()) {
                return Err(format!(
                    "{at} before any {class_name} is constructed in that trace: a `{class_name}.__init__` step comes first"
                ));
            }
            // A method read as an attribute is a bound method, which the harness does not return as a value (harness.py
            // 421-422). An instance attribute of the same name may shadow it, which the class's own methods show.
            if let Member::Defined(definition) = member(index, package, &class, attribute, 0)
                && definition.kind == SymbolKind::Method
                && !definition.property
                && !assigned_on_self(index, package, &class, attribute, 0)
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
/// locate): modules are passed through, and the first class or function ends the walk. Returns that definition and the
/// number of parts it takes. A prefix that does not resolve gives `None`.
fn reached(index: &SymbolIndex, package: &str, parts: &[&str]) -> Option<(Definition, usize)> {
    for count in 1..=parts.len() {
        let symbol = Symbol::new(&format!("{package}.{}", parts[..count].join("."))).ok()?;
        match index.resolve(&symbol) {
            Resolution::Defined(definition) if definition.kind == SymbolKind::Module => {}
            Resolution::Defined(definition) => return Some((definition, count)),
            _ => return None,
        }
    }
    None
}

/// A member of a class, by the class's own definitions and then its bases, depth first and left to right. Every base
/// is followed while the member is missing, and the first class that defines it answers.
fn member(
    index: &SymbolIndex,
    package: &str,
    class: &Definition,
    name: &str,
    depth: usize,
) -> Member {
    let Ok(symbol) = Symbol::new(&format!("{}.{name}", class.symbol)) else {
        return Member::Missing;
    };
    match index.resolve(&symbol) {
        Resolution::Defined(definition) => return Member::Defined(definition),
        Resolution::Unresolved(Unresolved::NoSuchSymbol) => {}
        _ => return Member::Unsettled,
    }
    if depth >= MAX_BASES {
        return Member::Unsettled;
    }
    for base in &class.bases {
        match base_class(index, package, class, base) {
            Base::Package(parent) => match member(index, package, &parent, name, depth + 1) {
                Member::Missing => {}
                found => return found,
            },
            Base::Object => {}
            Base::Outside => return Member::Outside(base.clone()),
        }
    }
    Member::Missing
}

/// What a base expression of `class` is. The name is looked up where the class is written, from its enclosing scopes
/// outward, the way Python looks it up, and then as written.
fn base_class(index: &SymbolIndex, package: &str, class: &Definition, text: &str) -> Base {
    if text == "object" {
        return Base::Object;
    }
    if text.is_empty() {
        return Base::Outside;
    }
    let mut candidates = Vec::new();
    let mut scope = class.symbol.as_str();
    while let Some((parent, _)) = scope.rsplit_once('.') {
        candidates.push(format!("{parent}.{text}"));
        scope = parent;
    }
    candidates.push(text.to_owned());
    for candidate in candidates {
        let Ok(symbol) = Symbol::new(&candidate) else {
            return Base::Outside;
        };
        match index.resolve(&symbol) {
            Resolution::Defined(definition)
                if definition.kind == SymbolKind::Class
                    && definition
                        .symbol
                        .as_str()
                        .starts_with(&format!("{package}.")) =>
            {
                return Base::Package(definition);
            }
            Resolution::Defined(_) => return Base::Outside,
            Resolution::Unresolved(Unresolved::NoSuchSymbol) => {}
            _ => return Base::Outside,
        }
    }
    Base::Outside
}

/// Whether a method of the package assigns `self.<name>` in the class or in a package base, so that an instance may
/// carry an attribute of that name.
fn assigned_on_self(
    index: &SymbolIndex,
    package: &str,
    class: &Definition,
    name: &str,
    depth: usize,
) -> bool {
    if class
        .instance_attributes
        .iter()
        .any(|attribute| attribute == name)
    {
        return true;
    }
    depth < MAX_BASES
        && class.bases.iter().any(|base| {
            matches!(
                base_class(index, package, class, base),
                Base::Package(parent) if assigned_on_self(index, package, &parent, name, depth + 1)
            )
        })
}
