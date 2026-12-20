//! Subjects: a qualified symbol that resolves to exactly one definition of the snapshot.

use hypertrial_contracts::Symbol;
use hypertrial_repository::{AmbiguityReason, Resolution, SymbolIndex, SymbolKind, Unresolved};

/// The symbol `text` names, when it is a valid symbol that resolves to exactly one definition.
pub fn subject(index: &SymbolIndex, text: &str) -> Result<Symbol, String> {
    let symbol = Symbol::new(text).map_err(|error| format!("{text:?} is not a symbol: {error}"))?;
    match index.resolve(&symbol) {
        Resolution::Defined(definition) if definition.kind == SymbolKind::Module => Err(format!(
            "{text:?} is a module: a subject is a class, function or method"
        )),
        Resolution::Defined(_) => Ok(symbol),
        Resolution::Unresolved(reason) => Err(format!(
            "{text:?} does not resolve to one definition: {}",
            describe(&reason)
        )),
        _ => Err(format!("{text:?} does not resolve to one definition")),
    }
}

/// The file that defines `symbol`, when it resolves.
pub fn defining_file(
    index: &SymbolIndex,
    symbol: &Symbol,
) -> Option<hypertrial_contracts::RelPath> {
    match index.resolve(symbol) {
        Resolution::Defined(definition) => Some(definition.path),
        _ => None,
    }
}

/// The qualified symbol a trace operation names inside `package`.
pub fn qualify(package: &str, operation: &str) -> Result<Symbol, String> {
    Symbol::new(&format!("{package}.{operation}"))
        .map_err(|error| format!("operation {operation:?} is not a symbol: {error}"))
}

/// Why a symbol does not resolve, in words.
pub fn describe(reason: &Unresolved) -> String {
    match reason {
        Unresolved::NoSuchSymbol => "no such symbol".to_owned(),
        Unresolved::NotADefinition { path, line } => {
            format!("it is only assigned at {path} line {line}")
        }
        Unresolved::Ambiguous { reason, .. } => format!("it is ambiguous ({})", ambiguity(*reason)),
        Unresolved::ModuleDoesNotParse { path } => format!("{path} does not parse"),
        Unresolved::DynamicModule { path } => {
            format!("{path} may bind it through a star import or __getattr__")
        }
        Unresolved::TooManyHops => "its re-exports are too long or cyclic to follow".to_owned(),
        _ => "it does not resolve".to_owned(),
    }
}

fn ambiguity(reason: AmbiguityReason) -> &'static str {
    match reason {
        AmbiguityReason::BoundInBranches => "bound in branches",
        AmbiguityReason::RebindByAssignment => "rebound by assignment",
        AmbiguityReason::SeveralFiles => "bound in several files",
        _ => "bound more than once",
    }
}
