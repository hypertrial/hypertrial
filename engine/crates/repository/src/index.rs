//! The symbol index of a snapshot: every definition and binding that the languages read, the token signature of each
//! definition, and the resolution of a `Symbol` to one definition or to the reason it has none.
//!
//! Resolution follows Python's rule that the last runtime binding of a name wins, with two exceptions that are
//! reported rather than chosen: a name bound in branches (`if`, `try`, loops), and a name rebound by assignment.

use crate::error::RepositoryError;
use crate::language::{Binding, BindingRole, Definition, FileFault, Language, SymbolKind};
use crate::lines::LineIndex;
use crate::snapshot::Snapshot;
use hypertrial_contracts::{Digest, RelPath, Symbol};
use std::collections::{BTreeMap, BTreeSet};

/// The most names one resolution examines, so the most imports it follows is `MAX_HOPS - 1`. The loop in `resolve` runs
/// `MAX_HOPS` times, and a chain of `MAX_HOPS` imports, or a cycle, runs out and is `TooManyHops`.
const MAX_HOPS: usize = 16;

/// Identifies one definition in the index: its name, file and first line.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct DefinitionKey {
    symbol: String,
    path: RelPath,
    line: u32,
}

/// Every definition, binding, signature and fault in one snapshot.
#[derive(Debug, Clone, Default)]
pub struct SymbolIndex {
    definitions: BTreeMap<String, Vec<Definition>>,
    bindings: BTreeMap<String, Vec<Binding>>,
    signatures: BTreeMap<DefinitionKey, String>,
    faults: Vec<FileFault>,
    faulted_paths: BTreeSet<RelPath>,
    faulted_modules: BTreeMap<String, RelPath>,
    dynamic_modules: BTreeMap<String, DynamicModule>,
    atomic_scopes: BTreeMap<String, AtomicScope>,
}

/// A package spans files. A fault in any file makes every resolution in it uncertain.
#[derive(Debug, Clone, Default)]
struct AtomicScope {
    identity: Option<String>,
    fault: Option<RelPath>,
    members: BTreeSet<RelPath>,
}

/// A module that may bind names this index does not read: it has a star import, or a module-level `__getattr__`.
#[derive(Debug, Clone)]
struct DynamicModule {
    /// The file of the module.
    path: RelPath,
    /// The lines of its star imports.
    star_lines: Vec<u32>,
}

/// The outcome of resolving a symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Resolution {
    /// The symbol names one definition, possibly reached through re-exports.
    Defined(Definition),
    /// The symbol does not resolve to a definition, and the reason is given.
    Unresolved(Unresolved),
}

/// Why a symbol does not resolve to a definition.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unresolved {
    /// No runtime binding of the name exists, no file that could bind it failed to parse, and no module that could
    /// bind it has a star import or a module-level `__getattr__`.
    NoSuchSymbol,
    /// The name is bound by an assignment, which is not a definition. Its binding is named.
    NotADefinition {
        /// The file that binds it.
        path: RelPath,
        /// The line of the binding.
        line: u32,
    },
    /// The name is bound more than once in a way that cannot be settled statically. The bindings are listed.
    Ambiguous {
        /// Why it cannot be settled.
        reason: AmbiguityReason,
        /// The bindings of the name, in file and line order.
        bindings: Vec<Binding>,
    },
    /// The module that would bind the name is a file with a fault (it does not parse, or part of it was not read), so
    /// the name may be among the names that were not read.
    ModuleDoesNotParse {
        /// The file that failed.
        path: RelPath,
    },
    /// A module on the name's path has a star import or a module-level `__getattr__`, which may bind the name. Those
    /// bindings are not read, so the name may be bound there.
    DynamicModule {
        /// The file of that module.
        path: RelPath,
    },
    /// The name is re-exported through more imports than the engine follows, or through a cycle, so it may resolve further.
    TooManyHops,
}

/// Why a name's bindings cannot be settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AmbiguityReason {
    /// Bindings in different branches or loops, such as `if` and `else`, or `try` and `except`.
    BoundInBranches,
    /// Several bindings, one of them an assignment, so the final value is not a definition.
    RebindByAssignment,
    /// Bindings in more than one file for the same module name.
    SeveralFiles,
    /// A package declares the same name more than once in one file.
    MultipleDefinitions,
}

/// The effective binding of one name, after the rules of the last runtime binding.
enum Effective {
    /// Nothing binds the name.
    Missing,
    /// The name is a definition.
    Found(Definition),
    /// The name is an import of another symbol.
    Import(Symbol),
    /// The name is an assignment, at this place.
    NotDefinition(RelPath, u32),
    /// A star import of the name's module comes after one of its bindings, so the star import may rebind it. The module's
    /// file is given.
    Dynamic(RelPath),
    /// The name cannot be settled.
    Ambiguous(AmbiguityReason, Vec<Binding>),
}

/// How a name that is not bound itself may be reached through a re-exported prefix.
enum Prefix {
    /// No prefix applies.
    None,
    /// A prefix is re-exported, so the name is rewritten to this.
    Rewrite(String),
    /// A prefix cannot be settled, so resolution stops with this.
    Stop(Unresolved),
}

impl SymbolIndex {
    /// Indexes every file of `snapshot` that one of `languages` recognizes. Each such file is read once.
    ///
    /// A file that does not parse, or is not UTF-8, is recorded as a fault. Its other definitions are still indexed
    /// when the language can recover them. Only a failure to read the snapshot is an error.
    pub fn build(
        snapshot: &Snapshot,
        languages: &[&dyn Language],
    ) -> Result<Self, RepositoryError> {
        let mut index = Self::default();
        for (path, _) in snapshot.files() {
            let readers: Vec<&dyn Language> = languages
                .iter()
                .copied()
                .filter(|language| language.recognizes(path))
                .collect();
            if readers.is_empty() {
                continue;
            }
            let bytes = snapshot.read_bytes(path)?;
            let Ok(text) = String::from_utf8(bytes) else {
                index.faults.push(FileFault {
                    path: path.clone(),
                    line: None,
                    message: "the file is not UTF-8 text".to_owned(),
                });
                index.faulted_paths.insert(path.clone());
                for language in &readers {
                    if let Some(scope) = language.atomic_scope(path) {
                        let state = index.atomic_scopes.entry(scope.to_string()).or_default();
                        state.members.insert(path.clone());
                        state.fault.get_or_insert_with(|| path.clone());
                    }
                }
                continue;
            };
            for language in readers {
                index.add_scan(path, &text, language);
            }
        }
        index.finish();
        Ok(index)
    }

    /// Adds one language's scan of one file.
    fn add_scan(&mut self, path: &RelPath, text: &str, language: &dyn Language) {
        let scan = language.scan(path, text);
        if let Some(scope) = language.atomic_scope(path) {
            let state = self.atomic_scopes.entry(scope.to_string()).or_default();
            state.members.insert(path.clone());
            if !scan.faults.is_empty() {
                state.fault.get_or_insert_with(|| path.clone());
            }
            if let Some(identity) = language.package_identity(text) {
                if state
                    .identity
                    .as_ref()
                    .is_some_and(|first| first != &identity)
                {
                    state.fault.get_or_insert_with(|| path.clone());
                    self.faults.push(FileFault {
                        path: path.clone(),
                        line: None,
                        message: "conflicting package declarations in one directory".to_owned(),
                    });
                    self.faulted_paths.insert(path.clone());
                } else {
                    state.identity = Some(identity);
                }
            }
        }
        if !scan.faults.is_empty() {
            self.faulted_paths.insert(path.clone());
            // A faulted file may have names it did not read, so a name it would define is not reported as missing.
            if let Some(module) = &scan.module {
                self.faulted_modules
                    .insert(module.to_string(), path.clone());
            }
        }
        if let Some(module) = &scan.module {
            let getattr = format!("{module}.__getattr__");
            let getattr_defined = scan.definitions.iter().any(|definition| {
                definition.kind == SymbolKind::Function && definition.symbol.to_string() == getattr
            });
            if !scan.star_import_lines.is_empty() || getattr_defined {
                // The entry is the first file with a star import or a module-level `__getattr__`, in snapshot order. A module named
                // by two files is `Ambiguous` for every name under it (`ambiguous_container`), so a second file's star lines are
                // not needed.
                self.dynamic_modules
                    .entry(module.to_string())
                    .or_insert_with(|| DynamicModule {
                        path: path.clone(),
                        star_lines: scan.star_import_lines.clone(),
                    });
            }
        }
        self.faults.extend(scan.faults);
        if !self.faulted_paths.contains(path) {
            let tokens = language.significant_tokens(text);
            // Each token is written with its depth relative to the definition's first token, so the shape of a
            // block is kept and its position in the file is not.
            let mut bodies: Vec<(Option<u32>, String)> =
                vec![(None, String::new()); scan.definitions.len()];
            if language.atomic_scope(path).is_some() {
                // Hash each token once and include it in every overlapping definition,
                // including declarations sharing a line. Go tokens are in line order;
                // keep support for other implementations that return them out of order.
                let digests: Vec<_> = tokens
                    .iter()
                    .map(|token| Digest::of_bytes(token.text.as_bytes()))
                    .collect();
                let ordered = tokens.windows(2).all(|pair| pair[0].line <= pair[1].line);
                for (index, definition) in scan.definitions.iter().enumerate() {
                    if definition.kind == SymbolKind::Module {
                        continue;
                    }
                    let (start, end) = if ordered {
                        (
                            tokens.partition_point(|token| token.line < definition.lines.start()),
                            tokens.partition_point(|token| token.line <= definition.lines.end()),
                        )
                    } else {
                        (0, tokens.len())
                    };
                    for (token, digest) in tokens[start..end].iter().zip(&digests[start..end]) {
                        if token.line < definition.lines.start()
                            || token.line > definition.lines.end()
                        {
                            continue;
                        }
                        let (base, body) = &mut bodies[index];
                        let base = *base.get_or_insert(token.depth);
                        let relative = i64::from(token.depth) - i64::from(base);
                        body.push_str(&format!("{relative}|{digest}\n"));
                    }
                }
            } else {
                let lines = LineIndex::new(text);
                let owners = owners_by_line(&scan.definitions, lines.line_count());
                for token in &tokens {
                    if let Some(Some(owner)) = owners.get(token.line as usize) {
                        let (base, body) = &mut bodies[*owner];
                        let base = *base.get_or_insert(token.depth);
                        let relative = i64::from(token.depth) - i64::from(base);
                        body.push_str(&format!("{relative}|{}\n", token.text));
                    }
                }
            }
            for (definition, (_, body)) in scan.definitions.iter().zip(bodies) {
                if definition.kind != SymbolKind::Module {
                    self.signatures.insert(
                        DefinitionKey {
                            symbol: definition.symbol.to_string(),
                            path: definition.path.clone(),
                            line: definition.lines.start(),
                        },
                        body,
                    );
                }
            }
        }
        for definition in scan.definitions {
            self.definitions
                .entry(definition.symbol.to_string())
                .or_default()
                .push(definition);
        }
        for binding in scan.bindings {
            self.bindings
                .entry(binding.symbol.to_string())
                .or_default()
                .push(binding);
        }
    }

    /// Sorts each name's definitions and bindings by file and line, and the faults by file and line.
    fn finish(&mut self) {
        let modules: Vec<_> = self
            .definitions
            .values()
            .flatten()
            .filter(|definition| definition.kind == SymbolKind::Module)
            .map(|definition| (definition.symbol.to_string(), definition.path.clone()))
            .collect();
        for (name, scope) in &mut self.atomic_scopes {
            // A sibling package's namespace can also be a type or function in its parent. The shared dotted symbol
            // would mean two different things; never infer which one the caller intended.
            if let Some(path) = self
                .bindings
                .get(name)
                .and_then(|bindings| bindings.first())
                .map(|binding| binding.path.clone())
            {
                scope.fault.get_or_insert_with(|| path.clone());
                self.faults.push(FileFault {
                    path,
                    line: None,
                    message: format!("Go package namespace {name} collides with a declaration"),
                });
            }
            if let Some((_, path)) = modules.iter().find(|(module, _)| {
                module == name
                    || module
                        .strip_prefix(name.as_str())
                        .is_some_and(|rest| rest.starts_with('.'))
                    || name
                        .strip_prefix(module.as_str())
                        .is_some_and(|rest| rest.starts_with('.'))
            }) {
                scope.fault.get_or_insert_with(|| path.clone());
                self.faults.push(FileFault {
                    path: path.clone(),
                    line: None,
                    message: format!("module collides with Go package namespace {name}"),
                });
            }
        }
        // A broken Go file can alter package-level definitions in any sibling. Never give callers a body
        // signature from the affected package as if its resolution had been established.
        for scope in self
            .atomic_scopes
            .values()
            .filter(|scope| scope.fault.is_some())
        {
            self.faulted_paths.extend(scope.members.iter().cloned());
        }
        self.signatures
            .retain(|key, _| !self.faulted_paths.contains(&key.path));
        for definitions in self.definitions.values_mut() {
            definitions.sort_by(|left, right| {
                (&left.path, left.lines.start()).cmp(&(&right.path, right.lines.start()))
            });
        }
        for bindings in self.bindings.values_mut() {
            bindings.sort_by(|left, right| (&left.path, left.line).cmp(&(&right.path, right.line)));
        }
        self.faults
            .sort_by(|left, right| (&left.path, left.line).cmp(&(&right.path, right.line)));
    }

    /// Every definition, including each module, in name order.
    pub fn definitions(&self) -> impl Iterator<Item = &Definition> {
        self.definitions.values().flatten()
    }

    /// Every binding the languages found, in name order and then file order.
    pub fn bindings(&self) -> impl Iterator<Item = &Binding> {
        self.bindings.values().flatten()
    }

    /// The places that could not be read, in path order.
    pub fn faults(&self) -> &[FileFault] {
        &self.faults
    }

    /// Whether any indexed module may introduce unknown dynamic bindings.
    pub fn has_dynamic_modules(&self) -> bool {
        !self.dynamic_modules.is_empty()
    }

    /// The files with a fault. Their symbols are not compared by a change.
    pub fn faulted_paths(&self) -> &BTreeSet<RelPath> {
        &self.faulted_paths
    }

    /// Members of a faulted package affected by a changed package file. A fault can make unchanged siblings unsafe
    /// to compare, because another file may introduce or remove package-level declarations.
    pub(crate) fn affected_package_members(
        &self,
        differing: &BTreeSet<&RelPath>,
    ) -> BTreeSet<RelPath> {
        self.atomic_scopes
            .values()
            .filter(|scope| {
                scope.fault.is_some() && scope.members.iter().any(|path| differing.contains(path))
            })
            .flat_map(|scope| scope.members.iter().cloned())
            .collect()
    }

    /// The originating package fault for an affected member, including a fault in another file.
    pub(crate) fn package_fault_for_member(&self, path: &RelPath) -> Option<FileFault> {
        let source = self
            .atomic_scopes
            .values()
            .find(|scope| scope.members.contains(path) && scope.fault.is_some())?
            .fault
            .as_ref()?;
        self.faults
            .iter()
            .find(|fault| &fault.path == source)
            .cloned()
            .or_else(|| {
                Some(FileFault {
                    path: source.clone(),
                    line: None,
                    message: "another package member could not be read".to_owned(),
                })
            })
    }

    /// The token signature of a definition: its own tokens in order, with comments, blank lines and the tokens of
    /// nested definitions left out. `None` when the definition's file has a fault or the definition is not indexed.
    pub fn signature(&self, definition: &Definition) -> Option<&str> {
        let key = DefinitionKey {
            symbol: definition.symbol.to_string(),
            path: definition.path.clone(),
            line: definition.lines.start(),
        };
        self.signatures.get(&key).map(String::as_str)
    }

    /// Resolves `symbol` to its definition.
    ///
    /// The name's runtime bindings decide it. A name bound once takes that binding. Otherwise the last binding wins,
    /// unless the bindings are in branches or include an assignment, which is reported. An import is followed to its
    /// target. A name with no binding is reached through a re-exported prefix, up to a fixed number of hops.
    pub fn resolve(&self, symbol: &Symbol) -> Resolution {
        let mut current = symbol.to_string();
        let mut tried = vec![current.clone()];
        // Still true when the hops run out, which is a chain longer than the engine follows, or a cycle.
        let mut exhausted = true;
        for _ in 0..MAX_HOPS {
            if let Some(path) = self.atomic_fault(&current) {
                return Resolution::Unresolved(Unresolved::ModuleDoesNotParse { path });
            }
            if let Some(unresolved) = self.ambiguous_container(&current) {
                return Resolution::Unresolved(unresolved);
            }
            match self.effective(&current) {
                Effective::Found(definition) => return Resolution::Defined(definition),
                Effective::Import(target) => current = target.to_string(),
                Effective::NotDefinition(path, line) => {
                    return Resolution::Unresolved(Unresolved::NotADefinition { path, line });
                }
                Effective::Ambiguous(reason, bindings) => {
                    return Resolution::Unresolved(Unresolved::Ambiguous { reason, bindings });
                }
                Effective::Dynamic(path) => {
                    return Resolution::Unresolved(Unresolved::DynamicModule { path });
                }
                Effective::Missing => match self.through_prefix(&current) {
                    Prefix::Rewrite(next) => current = next,
                    Prefix::Stop(unresolved) => return Resolution::Unresolved(unresolved),
                    Prefix::None => {
                        exhausted = false;
                        break;
                    }
                },
            }
            tried.push(current.clone());
        }
        for name in &tried {
            if let Some(path) = self.faulted_module_of(name) {
                return Resolution::Unresolved(Unresolved::ModuleDoesNotParse { path });
            }
        }
        for name in &tried {
            if let Some(path) = self.dynamic_module_of(name) {
                return Resolution::Unresolved(Unresolved::DynamicModule { path });
            }
        }
        Resolution::Unresolved(if exhausted {
            Unresolved::TooManyHops
        } else {
            Unresolved::NoSuchSymbol
        })
    }

    /// The effective binding of `name`.
    fn effective(&self, name: &str) -> Effective {
        let Some(bindings) = self.bindings.get(name) else {
            return Effective::Missing;
        };
        let Some(first) = bindings.first() else {
            return Effective::Missing;
        };
        if let Some(path) = self.star_rebinds(name, bindings) {
            return Effective::Dynamic(path);
        }
        if bindings.iter().any(|binding| binding.path != first.path) {
            return Effective::Ambiguous(AmbiguityReason::SeveralFiles, bindings.clone());
        }
        if bindings.len() > 1 && self.atomic_scope_of(name).is_some() {
            return Effective::Ambiguous(AmbiguityReason::MultipleDefinitions, bindings.clone());
        }
        // A binding inside a branch or loop may not run, so it never settles the name alone.
        if bindings.iter().any(|binding| binding.conditional) {
            return Effective::Ambiguous(AmbiguityReason::BoundInBranches, bindings.clone());
        }
        if bindings.len() > 1
            && bindings
                .iter()
                .any(|binding| binding.role == BindingRole::Assignment)
        {
            return Effective::Ambiguous(AmbiguityReason::RebindByAssignment, bindings.clone());
        }
        if bindings.len() == 1 {
            return self.single(first);
        }
        match bindings.last() {
            Some(last) => self.single(last),
            None => Effective::Missing,
        }
    }

    /// The file of the module that binds `name` by a star import after one of its bindings, when there is one.
    fn star_rebinds(&self, name: &str, bindings: &[Binding]) -> Option<RelPath> {
        let (parent, _) = name.rsplit_once('.')?;
        let module = self.dynamic_modules.get(parent)?;
        let last = bindings.iter().map(|binding| binding.line).max()?;
        module
            .star_lines
            .iter()
            .any(|star| *star > last)
            .then(|| module.path.clone())
    }

    /// The runtime bindings of `symbol` in file and line order, with the definitions among them. Empty when nothing binds
    /// the name.
    pub fn bindings_of(&self, symbol: &Symbol) -> &[Binding] {
        self.bindings
            .get(&symbol.to_string())
            .map_or(&[], Vec::as_slice)
    }

    /// The first proper prefix of `name` whose own binding is ambiguous. A member of an ambiguous class or function
    /// is ambiguous too, since the container it belongs to may be a different definition.
    fn ambiguous_container(&self, name: &str) -> Option<Unresolved> {
        let parts: Vec<&str> = name.split('.').collect();
        (1..parts.len()).find_map(|count| {
            let prefix = parts[..count].join(".");
            match self.effective(&prefix) {
                Effective::Ambiguous(reason, bindings) => {
                    Some(Unresolved::Ambiguous { reason, bindings })
                }
                // A star import that may rebind a container leaves its members uncertain too.
                Effective::Dynamic(path) => Some(Unresolved::DynamicModule { path }),
                _ => None,
            }
        })
    }

    /// What one binding makes the name.
    fn single(&self, binding: &Binding) -> Effective {
        match &binding.role {
            BindingRole::Definition => self
                .definition_at(binding)
                .map_or(Effective::Missing, Effective::Found),
            BindingRole::Import { target } => Effective::Import(target.clone()),
            BindingRole::Assignment => Effective::NotDefinition(binding.path.clone(), binding.line),
        }
    }

    /// The definition a definition binding names.
    fn definition_at(&self, binding: &Binding) -> Option<Definition> {
        self.definitions
            .get(&binding.symbol.to_string())?
            .iter()
            .find(|definition| {
                definition.path == binding.path && definition.lines.start() == binding.line
            })
            .cloned()
    }

    /// Follows the longest proper prefix of `name` that is bound. Only a prefix that is still unbound is passed
    /// over, since a bound prefix that is not an import is an attribute of a definition, not a re-export.
    fn through_prefix(&self, name: &str) -> Prefix {
        let parts: Vec<&str> = name.split('.').collect();
        for count in (1..parts.len()).rev() {
            let prefix = parts[..count].join(".");
            match self.effective(&prefix) {
                Effective::Missing => continue,
                Effective::Dynamic(path) => {
                    return Prefix::Stop(Unresolved::DynamicModule { path });
                }
                Effective::Import(target) => {
                    let rest = parts[count..].join(".");
                    return Prefix::Rewrite(format!("{target}.{rest}"));
                }
                Effective::Ambiguous(reason, bindings) => {
                    return Prefix::Stop(Unresolved::Ambiguous { reason, bindings });
                }
                // Go can add members through embedding, interfaces, type aliases or values. Those members are not
                // indexed, so an absent member cannot be asserted missing just from this file's declarations.
                Effective::Found(definition) if definition.kind == SymbolKind::GoType => {
                    return Prefix::Stop(Unresolved::DynamicModule {
                        path: definition.path,
                    });
                }
                Effective::NotDefinition(path, _) if self.atomic_scope_of(&prefix).is_some() => {
                    return Prefix::Stop(Unresolved::DynamicModule { path });
                }
                Effective::Found(_) | Effective::NotDefinition(..) => return Prefix::None,
            }
        }
        Prefix::None
    }

    /// The file of a module that is a proper prefix of `name` and may bind it through a star import or `__getattr__`. Such a
    /// module binds the name directly after it, so the prefix must be followed by a name nothing binds. A member of a class
    /// in the module is not bound by it.
    fn dynamic_module_of(&self, name: &str) -> Option<RelPath> {
        let parts: Vec<&str> = name.split('.').collect();
        (1..parts.len()).rev().find_map(|count| {
            let module = self.dynamic_modules.get(&parts[..count].join("."))?;
            matches!(
                self.effective(&parts[..=count].join(".")),
                Effective::Missing
            )
            .then(|| module.path.clone())
        })
    }

    /// The file that fails to parse for a module that is a prefix of `name`, if any.
    fn faulted_module_of(&self, name: &str) -> Option<RelPath> {
        let parts: Vec<&str> = name.split('.').collect();
        (1..=parts.len())
            .rev()
            .find_map(|count| self.faulted_modules.get(&parts[..count].join(".")).cloned())
    }

    fn atomic_scope_of(&self, name: &str) -> Option<&AtomicScope> {
        self.atomic_scopes
            .iter()
            .filter(|(scope, _)| {
                name == scope.as_str()
                    || name
                        .strip_prefix(scope.as_str())
                        .is_some_and(|rest| rest.starts_with('.'))
            })
            .max_by_key(|(scope, _)| scope.len())
            .map(|(_, scope)| scope)
    }

    fn atomic_fault(&self, name: &str) -> Option<RelPath> {
        self.atomic_scope_of(name)
            .and_then(|scope| scope.fault.clone())
    }
}

/// For each line, the index of the definition that owns it: the innermost definition whose lines include it. Lines
/// that no definition covers have no owner. Built in one pass per definition, largest first, so the innermost wins.
pub(crate) fn owners_by_line(definitions: &[Definition], line_count: u32) -> Vec<Option<usize>> {
    let mut owners: Vec<Option<usize>> = vec![None; line_count as usize + 2];
    let mut order: Vec<usize> = (0..definitions.len())
        .filter(|&index| definitions[index].kind != SymbolKind::Module)
        .collect();
    order.sort_by_key(|&index| {
        let lines = definitions[index].lines;
        std::cmp::Reverse(lines.end() - lines.start())
    });
    for index in order {
        let lines = definitions[index].lines;
        for line in lines.start()..=lines.end() {
            if let Some(slot) = owners.get_mut(line as usize) {
                *slot = Some(index);
            }
        }
    }
    owners
}
