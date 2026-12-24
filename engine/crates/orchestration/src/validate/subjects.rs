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
        Unresolved::DynamicModule { path } => dynamic_module_words(path),
        Unresolved::TooManyHops => TOO_MANY_HOPS_WORDS.to_owned(),
        _ => "it does not resolve".to_owned(),
    }
}

/// The words for a subject a star import or `__getattr__` may bind in the module at `path`. Shared by the build refusal and
/// the status report, so the two cannot disagree.
pub(crate) fn dynamic_module_words(path: impl std::fmt::Display) -> String {
    format!("{path} may bind it through a star import or __getattr__")
}

/// The words for a subject whose re-exports are too long or cyclic to follow. Shared by the build refusal and the status
/// report.
pub(crate) const TOO_MANY_HOPS_WORDS: &str = "its re-exports are too long or cyclic to follow";

fn ambiguity(reason: AmbiguityReason) -> &'static str {
    match reason {
        AmbiguityReason::BoundInBranches => "bound in branches",
        AmbiguityReason::RebindByAssignment => "rebound by assignment",
        AmbiguityReason::SeveralFiles => "bound in several files",
        _ => "bound more than once",
    }
}

#[cfg(test)]
mod tests {
    use super::subject;
    use hypertrial_repository::{Python, Snapshot, SymbolIndex};

    /// A module whose `except` clause names two types without parentheses (Python 3.14, PEP 758), then a function. The
    /// function is a subject only if the clause does not make the module a fault.
    #[test]
    fn a_function_after_a_bare_except_clause_resolves() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let source = dir.path().join("source");
        std::fs::create_dir_all(source.join("pkg")).expect("the package directory");
        std::fs::write(
            source.join("pkg/clauses.py"),
            "try:\n    pass\nexcept ValueError, KeyError:\n    pass\n\n\ndef after():\n    return 1\n",
        )
        .expect("clauses.py");
        let snapshot =
            Snapshot::copy_directory(&source, &dir.path().join("snapshot")).expect("the snapshot");
        let index = SymbolIndex::build(&snapshot, &[&Python]).expect("the index");
        let resolved = subject(&index, "pkg.clauses.after").expect("the function resolves");
        assert_eq!(resolved.to_string(), "pkg.clauses.after");
    }
}
