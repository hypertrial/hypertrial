//! Explicit, read-only selection of one package in a root Go module.
use crate::{
    Go, Language, RepositoryError, Resolution, Scan, Snapshot, SymbolIndex, SymbolKind, Token,
};
use hypertrial_contracts::{Digest, RelPath, Symbol};
use std::fmt;

/// A rejected package selection or a failed snapshot read.
#[derive(Debug)]
pub enum GoPackageError {
    /// The pinned input is missing, ambiguous or outside the supported subset.
    Refused(&'static str),
    /// An indexed snapshot file could not be read and verified.
    Repository(RepositoryError),
}
impl fmt::Display for GoPackageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(reason) => f.write_str(reason),
            Self::Repository(error) => error.fmt(f),
        }
    }
}
impl std::error::Error for GoPackageError {}
impl From<RepositoryError> for GoPackageError {
    fn from(error: RepositoryError) -> Self {
        Self::Repository(error)
    }
}

/// A single selected package and its source pins. No runtime conclusion follows.
#[derive(Debug)]
pub struct GoPackageSelection {
    /// Digest of the complete recorded snapshot manifest.
    pub snapshot: Digest,
    /// Digest of the root `go.mod` file.
    pub module_digest: Digest,
    /// Opaque module path from the supported directive.
    pub module_path: String,
    /// Empty for the root; otherwise a normalized snapshot-relative directory.
    pub directory: String,
    /// Declared package name shared by every selected source file.
    pub package_name: String,
    /// Source files selected under the pinned scanner configuration, in path order.
    pub files: Vec<RelPath>,
    /// Package-local definitions and bindings. Other packages are not resolved.
    pub index: SymbolIndex,
}

struct Selected<'a> {
    directory: &'a str,
}
impl Language for Selected<'_> {
    fn name(&self) -> &'static str {
        Go.name()
    }
    fn recognizes(&self, path: &RelPath) -> bool {
        let parent = path
            .as_str()
            .rsplit_once('/')
            .map_or("", |(parent, _)| parent);
        parent == self.directory && Go.recognizes(path)
    }
    fn scan(&self, path: &RelPath, text: &str) -> Scan {
        Go.scan(path, text)
    }
    fn significant_tokens(&self, text: &str) -> Vec<Token> {
        Go.significant_tokens(text)
    }
    fn atomic_scope(&self, path: &RelPath) -> Option<Symbol> {
        Go.atomic_scope(path)
    }
    fn package_identity(&self, text: &str) -> Option<String> {
        Go.package_identity(text)
    }
}

fn directive(text: &str) -> Option<String> {
    if text.contains("/*") || text.contains("*/") {
        return None;
    }
    let mut found = None;
    let mut in_block = false;
    for line in text.lines() {
        let line = line.split_once("//").map_or(line, |(head, _)| head).trim();
        if in_block {
            if line == ")" {
                in_block = false;
            } else if line.contains(['(', ')']) {
                return None;
            }
            continue;
        }
        let mut words = line.split_whitespace();
        let first = words.next();
        if first != Some("module") && line.ends_with('(') {
            if words.next() != Some("(") || words.next().is_some() {
                return None;
            }
            in_block = true;
            continue;
        }
        if first == Some("module") {
            let path = words.next()?;
            if words.next().is_some()
                || found.is_some()
                || path.is_empty()
                || path.starts_with('/')
                || path.ends_with('/')
                || path
                    .split('/')
                    .any(|part| part.is_empty() || part == "." || part == "..")
                || !path.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'~' | b'/')
                })
            {
                return None;
            }
            found = Some(path.to_owned());
        }
    }
    if in_block { None } else { found }
}

/// Select one directory of a single root module from a pinned, read-only snapshot.
///
/// The snapshot digest is the manifest digest, not a live Go build identity.
/// Selected files and `go.mod` are checked when read. Import resolution, runtime
/// behavior and a complete check of external dependencies remain unassessed.
pub fn select_go_package(
    snapshot: &Snapshot,
    expected: Digest,
    directory: &str,
) -> Result<GoPackageSelection, GoPackageError> {
    use GoPackageError::Refused;
    if snapshot.digest() != expected {
        return Err(Refused("snapshot digest mismatch"));
    }
    if !directory.is_empty() {
        let sample = format!("{directory}/x.go");
        if RelPath::new(&sample).is_err()
            || directory
                .split('/')
                .any(|part| part.contains('.') || part.starts_with('_'))
        {
            return Err(Refused("invalid package directory"));
        }
    }
    if snapshot
        .file(&RelPath::new("go.work").expect("fixed path"))
        .is_some()
    {
        return Err(Refused("Go workspaces are unsupported"));
    }
    let module = snapshot.read_source("go.mod", None)?;
    let module_path =
        directive(&module.text).ok_or(Refused("invalid or ambiguous root module directive"))?;
    let mut prefix = String::new();
    for part in directory.split('/').filter(|part| !part.is_empty()) {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(part);
        let path = RelPath::new(&format!("{prefix}/go.mod"))
            .map_err(|_| Refused("invalid package directory"))?;
        if snapshot.file(&path).is_some() {
            return Err(Refused("nested Go module is unsupported"));
        }
    }
    let language = Selected { directory };
    let files: Vec<_> = snapshot
        .files()
        .filter(|(path, _)| language.recognizes(path))
        .map(|(path, _)| path.clone())
        .collect();
    if files.is_empty() {
        return Err(Refused("selected package has no supported source"));
    }
    let mut package_name: Option<String> = None;
    for file in &files {
        let source = snapshot.read_source(file.as_str(), None)?;
        let name = language
            .package_identity(&source.text)
            .ok_or(Refused("invalid package declaration"))?;
        if package_name.as_ref().is_some_and(|old| old != &name) {
            return Err(Refused("conflicting package names"));
        }
        package_name = Some(name);
    }
    let index = SymbolIndex::build(snapshot, &[&language])?;
    if !index.faults().is_empty() {
        return Err(Refused("package source has unsupported or invalid syntax"));
    }
    let package_scope = language
        .atomic_scope(&files[0])
        .ok_or(Refused("invalid package scope"))?;
    let init_symbol = Symbol::new(&format!("{package_scope}.init"))
        .map_err(|_| Refused("invalid initializer scope"))?;
    let init_valid = index
        .definitions()
        .filter(|d| d.symbol == init_symbol)
        .all(|d| d.kind == SymbolKind::Function)
        && index
            .bindings_of(&init_symbol)
            .iter()
            .all(|b| matches!(b.role, crate::BindingRole::Definition));
    let special = |symbol: &Symbol| {
        symbol.as_str().rsplit('.').next() == Some("_") || (*symbol == init_symbol && init_valid)
    };
    for binding in index.bindings() {
        if !special(&binding.symbol) && index.bindings_of(&binding.symbol).len() != 1 {
            return Err(Refused("ambiguous package binding"));
        }
    }
    for def in index.definitions() {
        if special(&def.symbol) {
            continue;
        }
        if !matches!(index.resolve(&def.symbol), Resolution::Defined(ref resolved) if resolved == def)
        {
            return Err(Refused("ambiguous package definition"));
        }
        if def.kind == SymbolKind::Method {
            let parent = def
                .symbol
                .as_str()
                .rsplit_once('.')
                .ok_or(Refused("invalid method receiver"))?
                .0;
            let symbol = Symbol::new(parent).map_err(|_| Refused("invalid method receiver"))?;
            if !matches!(index.resolve(&symbol), Resolution::Defined(ref receiver) if receiver.kind == SymbolKind::GoType)
            {
                return Err(Refused("method receiver is not a unique package type"));
            }
        }
    }
    Ok(GoPackageSelection {
        snapshot: expected,
        module_digest: module.content_digest,
        module_path,
        directory: directory.to_owned(),
        package_name: package_name.ok_or(Refused("missing package"))?,
        files,
        index,
    })
}
