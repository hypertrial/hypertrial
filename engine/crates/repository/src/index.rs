//! The symbol index of a snapshot: every definition and re-export that the languages read, and the resolution of a
//! `Symbol` to one definition or to a reason it has none.

use crate::error::RepositoryError;
use crate::language::{Definition, FileFault, Language};
use crate::snapshot::Snapshot;
use hypertrial_contracts::{RelPath, Symbol};
use std::collections::BTreeMap;

/// How many re-export hops a resolution follows before it gives up. Re-export cycles end here.
const MAX_HOPS: usize = 16;

/// Every definition, re-export and fault in one snapshot, indexed by qualified name.
#[derive(Debug, Clone, Default)]
pub struct SymbolIndex {
    definitions: BTreeMap<String, Vec<Definition>>,
    aliases: BTreeMap<String, Vec<Symbol>>,
    faults: Vec<FileFault>,
    faulted_modules: BTreeMap<String, RelPath>,
}

/// The outcome of resolving a symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Resolution {
    /// The symbol names exactly one definition, possibly reached through re-exports.
    Defined(Definition),
    /// The symbol does not resolve, and the reason is given.
    Unresolved(Unresolved),
}

/// Why a symbol does not resolve to one definition.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unresolved {
    /// No definition or re-export has the name, and no file that could define it failed to parse.
    NoSuchSymbol,
    /// Several definitions share the name, such as the two branches of an `if`. The caller chooses.
    Ambiguous(Vec<Definition>),
    /// Re-exports bind the name to different targets, so it cannot be followed. The targets are listed.
    ConflictingReexports(Vec<Symbol>),
    /// The module that would define the name is a file that does not parse, so its names are unknown.
    ModuleDoesNotParse {
        /// The file that failed.
        path: RelPath,
    },
}

impl SymbolIndex {
    /// Indexes every file of `snapshot` that one of `languages` recognizes.
    ///
    /// A file that does not parse, or is not UTF-8, is recorded as a fault and defines nothing. Only failures to read
    /// the snapshot itself are errors.
    pub fn build(
        snapshot: &Snapshot,
        languages: &[&dyn Language],
    ) -> Result<Self, RepositoryError> {
        let mut index = Self::default();
        for (path, _) in snapshot.files() {
            for language in languages {
                if !language.recognizes(path) {
                    continue;
                }
                let bytes = snapshot.read_bytes(path)?;
                let Ok(text) = String::from_utf8(bytes) else {
                    index.faults.push(FileFault {
                        path: path.clone(),
                        line: None,
                        message: "the file is not UTF-8 text".to_owned(),
                    });
                    continue;
                };
                let scan = language.scan(path, &text);
                if let Some(fault) = scan.fault {
                    if let Some(module) = &scan.module {
                        index
                            .faulted_modules
                            .insert(module.to_string(), fault.path.clone());
                    }
                    index.faults.push(fault);
                }
                for definition in scan.definitions {
                    index
                        .definitions
                        .entry(definition.symbol.to_string())
                        .or_default()
                        .push(definition);
                }
                for alias in scan.aliases {
                    let targets = index.aliases.entry(alias.name.to_string()).or_default();
                    if !targets.contains(&alias.target) {
                        targets.push(alias.target);
                    }
                }
            }
        }
        for definitions in index.definitions.values_mut() {
            definitions.sort_by(|left, right| {
                (&left.path, left.lines.start()).cmp(&(&right.path, right.lines.start()))
            });
        }
        index
            .faults
            .sort_by(|left, right| left.path.cmp(&right.path));
        Ok(index)
    }

    /// Every definition, in qualified-name order and then source order.
    pub fn definitions(&self) -> impl Iterator<Item = &Definition> {
        self.definitions.values().flatten()
    }

    /// The files that could not be read, in path order.
    pub fn faults(&self) -> &[FileFault] {
        &self.faults
    }

    /// Resolves `symbol` to its definition.
    ///
    /// The name is looked up as written. If nothing has it, the longest prefix that some module re-exports is
    /// rewritten to its target, and the lookup repeats, up to a fixed number of hops. A name with several
    /// definitions, or re-exports that disagree, is reported rather than chosen.
    pub fn resolve(&self, symbol: &Symbol) -> Resolution {
        let mut current = symbol.to_string();
        let mut tried = vec![current.clone()];
        for _ in 0..MAX_HOPS {
            if let Some(definitions) = self.definitions.get(&current) {
                return match definitions.as_slice() {
                    [only] => Resolution::Defined(only.clone()),
                    several => Resolution::Unresolved(Unresolved::Ambiguous(several.to_vec())),
                };
            }
            let Some((targets, rest)) = self.reexport_of(&current) else {
                break;
            };
            if targets.len() > 1 {
                return Resolution::Unresolved(Unresolved::ConflictingReexports(targets));
            }
            let Some(target) = targets.first() else {
                break;
            };
            current = match rest {
                Some(rest) => format!("{target}.{rest}"),
                None => target.to_string(),
            };
            tried.push(current.clone());
        }
        for name in &tried {
            if let Some(path) = self.faulted_module_of(name) {
                return Resolution::Unresolved(Unresolved::ModuleDoesNotParse { path });
            }
        }
        Resolution::Unresolved(Unresolved::NoSuchSymbol)
    }

    /// The re-export that binds the longest prefix of `name`, with the part of `name` after that prefix.
    fn reexport_of(&self, name: &str) -> Option<(Vec<Symbol>, Option<String>)> {
        let parts: Vec<&str> = name.split('.').collect();
        for count in (1..=parts.len()).rev() {
            let prefix = parts[..count].join(".");
            if let Some(targets) = self.aliases.get(&prefix) {
                let rest = (count < parts.len()).then(|| parts[count..].join("."));
                return Some((targets.clone(), rest));
            }
        }
        None
    }

    /// The faulted file whose module is a prefix of `name`, if any.
    fn faulted_module_of(&self, name: &str) -> Option<RelPath> {
        let parts: Vec<&str> = name.split('.').collect();
        (1..=parts.len())
            .rev()
            .find_map(|count| self.faulted_modules.get(&parts[..count].join(".")).cloned())
    }
}
