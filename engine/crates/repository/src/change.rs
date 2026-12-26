//! Applying a change to a pinned snapshot: the changed tree is exported, then the two snapshots are compared by file
//! and by symbol.
//!
//! Symbols are compared by token signature (see [`SymbolIndex::signature`]), so comments, blank lines and the lines
//! of nested definitions do not count. A re-export counts as changed when its target's definition changes.

use crate::error::RepositoryError;
use crate::git::Repository;
use crate::index::{Resolution, SymbolIndex, owners_by_line};
use crate::language::{BindingRole, FileFault, Language, SymbolKind};
use crate::snapshot::{FileEntry, Snapshot, copy_directory_avoiding};
use hypertrial_contracts::{RelPath, Symbol};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Where the changed version of the target comes from.
#[derive(Debug, Clone, Copy)]
pub enum ChangeSource<'a> {
    /// A directory holding the changed tree. It is copied, and must hold no `.git` entry.
    Directory(&'a Path),
    /// A commit of a repository. The text is pinned as `Repository::pin` pins it: a full hash only.
    Commit {
        /// The repository holding the commit.
        repository: &'a Repository,
        /// The full commit hash.
        revision: &'a str,
    },
}

/// One file that differs between the two snapshots.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum FileChange {
    /// A file only the changed tree holds.
    Added(RelPath),
    /// A file only the base holds.
    Removed(RelPath),
    /// A file both hold, with different bytes or a different mode.
    Modified(RelPath),
    /// A file the base holds under `from` and the changed tree holds under `to`, with the same bytes and mode.
    Renamed {
        /// The path in the base.
        from: RelPath,
        /// The path in the changed tree.
        to: RelPath,
    },
}

/// How a symbol differs between the two snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum SymbolChangeKind {
    /// Defined (or re-exported) only in the changed tree.
    Added,
    /// Defined (or re-exported) only in the base.
    Removed,
    /// Defined in both, with different token signatures. For a re-export, the target's definition changed or the
    /// target name changed.
    BodyChanged,
    /// The symbol is in a file that a fault stopped from being read on one side, and the file differs. Whether the
    /// symbol changed is not known. Callers must treat `Unknown` as changed.
    Unknown,
}

/// One symbol that may differ between the two snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolChange {
    /// The qualified name.
    pub symbol: Symbol,
    /// What happened to it, or that it cannot be told.
    pub kind: SymbolChangeKind,
    /// The file it is defined in: the changed tree for an added or changed symbol, the base for a removed one.
    pub path: RelPath,
    /// For `Unknown`, the fault that stopped the file from being read. `None` otherwise.
    pub fault: Option<FileFault>,
}

/// The result of applying a change to a base snapshot.
#[derive(Debug)]
pub struct Change {
    /// The changed tree, exported to the output directory as a read-only snapshot.
    pub changed: Snapshot,
    /// The files that differ, in path order.
    pub files: Vec<FileChange>,
    /// The symbols that differ or cannot be told apart, in name order.
    pub symbols: Vec<SymbolChange>,
    /// Places in the base that could not be read.
    pub base_faults: Vec<FileFault>,
    /// Places in the changed tree that could not be read.
    pub changed_faults: Vec<FileFault>,
}

impl Change {
    /// Whether the two trees are the same: no file differs and no symbol is unknown or changed.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.symbols.is_empty()
    }
}

/// Exports the changed tree to `out` and compares it with `base`.
///
/// `out` must be missing or empty, and must lie outside the base snapshot, the repository and the source directory.
/// Each side's files are read once, and the comparison is deterministic: the same inputs give the same lists in the
/// same order, and the same snapshot digest.
pub fn apply_change(
    base: &Snapshot,
    source: ChangeSource<'_>,
    out: &Path,
    languages: &[&dyn Language],
) -> Result<Change, RepositoryError> {
    let avoid = [base.root()];
    let changed = match source {
        ChangeSource::Directory(path) => copy_directory_avoiding(path, out, &avoid)?,
        ChangeSource::Commit {
            repository,
            revision,
        } => {
            let pinned = repository.pin(revision)?;
            repository.export_avoiding(&pinned, out, &avoid)?
        }
    };
    let files = file_changes(base, &changed);
    let base_index = SymbolIndex::build(base, languages)?;
    let changed_index = SymbolIndex::build(&changed, languages)?;
    let symbols = symbol_changes(base, &base_index, &changed, &changed_index);
    Ok(Change {
        changed,
        files,
        symbols,
        base_faults: base_index.faults().to_vec(),
        changed_faults: changed_index.faults().to_vec(),
    })
}

/// Code that changed outside every definition of a file, or outside the members of one class (O95). A class's code
/// outside its members is what the class's header, its constants, its bases and its decorators are made of.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OutsideChange {
    /// The file.
    pub path: RelPath,
    /// The class whose code outside its members changed. `None` for the code outside every definition of the file, and
    /// for a file that cannot be compared as tokens.
    pub class: Option<Symbol>,
}

/// The significant tokens of a file's code outside its members, keyed by the class they belong to. The key `None` is the
/// code outside every definition, and it is always present.
type OutsideCode = BTreeMap<Option<Symbol>, Vec<(u32, String)>>;

/// The code files that both snapshots hold, with different bytes, whose code outside every definition or outside a class's
/// members differs.
///
/// "Code outside" is what the language's significant tokens leave once the lines of each nested definition are taken out,
/// so a comment, a blank line or a change of layout does not count, and module-level code, imports, class constants, bases
/// and decorators do. A class counts only when both sides hold it. A file that a fault stops from being read on either side
/// is listed with no class, since its code cannot then be compared. Only a file that both sides hold is judged: an added or
/// removed file is the symbols' business. The result is in path and class order.
pub fn code_changed_outside_definitions(
    base: &Snapshot,
    changed: &Snapshot,
    languages: &[&dyn Language],
) -> Result<Vec<OutsideChange>, RepositoryError> {
    let mut found = Vec::new();
    for (path, entry) in base.files() {
        let modified = matches!(changed.file(path), Some(other) if other != entry);
        if !modified {
            continue;
        }
        for language in languages
            .iter()
            .filter(|language| language.recognizes(path))
        {
            match (
                outside_code(base, path, *language)?,
                outside_code(changed, path, *language)?,
            ) {
                (Some(before), Some(after)) => {
                    for (class, tokens) in &before {
                        if after.get(class).is_some_and(|other| other != tokens) {
                            found.push(OutsideChange {
                                path: path.clone(),
                                class: class.clone(),
                            });
                        }
                    }
                }
                _ => found.push(OutsideChange {
                    path: path.clone(),
                    class: None,
                }),
            }
        }
    }
    found.sort();
    found.dedup();
    Ok(found)
}

/// The depth and text of each significant token of `path` outside its nested definitions, by the class that owns it. `None`
/// when the file cannot be read as tokens: its text is not UTF-8, or the language reports a fault in it. A token inside a
/// function or method is left out, since that function's own symbol carries it.
fn outside_code(
    snapshot: &Snapshot,
    path: &RelPath,
    language: &dyn Language,
) -> Result<Option<OutsideCode>, RepositoryError> {
    let Ok(text) = String::from_utf8(snapshot.read_bytes(path)?) else {
        return Ok(None);
    };
    let scan = language.scan(path, &text);
    if !scan.faults.is_empty() {
        return Ok(None);
    }
    if language.atomic_scope(path).is_some() {
        // A package-level declaration can share a line with a function. Retain the entire file as
        // outside code so the line-based comparison never misses a package-level change.
        return Ok(Some(BTreeMap::from([(
            None,
            language
                .significant_tokens(&text)
                .into_iter()
                .map(|t| (t.depth, t.text))
                .collect(),
        )])));
    }
    let line_count = u32::try_from(text.lines().count()).unwrap_or(u32::MAX);
    // One owner per line, so each token is looked up in constant time.
    let owners = owners_by_line(&scan.definitions, line_count);
    let mut code: OutsideCode = BTreeMap::new();
    code.insert(None, Vec::new());
    for token in language.significant_tokens(&text) {
        let owner = owners
            .get(token.line as usize)
            .copied()
            .flatten()
            .map(|index| &scan.definitions[index]);
        let key = match owner {
            None => None,
            Some(definition) if definition.kind == SymbolKind::Class => {
                Some(definition.symbol.clone())
            }
            Some(_) => continue,
        };
        code.entry(key).or_default().push((token.depth, token.text));
    }
    Ok(Some(code))
}

/// The files that differ. A removed file and an added file with the same bytes and mode are one rename.
fn file_changes(base: &Snapshot, changed: &Snapshot) -> Vec<FileChange> {
    let mut removed: Vec<(&RelPath, &FileEntry)> = Vec::new();
    let mut modified = Vec::new();
    for (path, entry) in base.files() {
        match changed.file(path) {
            None => removed.push((path, entry)),
            Some(other) if other != entry => modified.push(path.clone()),
            Some(_) => {}
        }
    }
    let mut added: Vec<(&RelPath, &FileEntry)> = changed
        .files()
        .filter(|(path, _)| base.file(path).is_none())
        .collect();
    let mut changes: Vec<FileChange> = modified.into_iter().map(FileChange::Modified).collect();
    for (from, entry) in removed {
        match added.iter().position(|(_, other)| *other == entry) {
            Some(position) => {
                let (to, _) = added.remove(position);
                changes.push(FileChange::Renamed {
                    from: from.clone(),
                    to: to.clone(),
                });
            }
            None => changes.push(FileChange::Removed(from.clone())),
        }
    }
    changes.extend(
        added
            .into_iter()
            .map(|(path, _)| FileChange::Added(path.clone())),
    );
    changes.sort();
    changes
}

/// One symbol as one side defines it: where, and its token signature.
#[derive(Debug, Clone)]
struct Entry {
    symbol: Symbol,
    path: RelPath,
    line: u32,
    signature: String,
}

/// Every definition (other than a module) and every re-export of an index, with a signature. A re-export's signature
/// holds its target and the target's own signature, so a changed target is a changed re-export.
fn entries(index: &SymbolIndex) -> Vec<Entry> {
    let mut found = Vec::new();
    for definition in index
        .definitions()
        .filter(|definition| definition.kind != SymbolKind::Module)
    {
        found.push(Entry {
            symbol: definition.symbol.clone(),
            path: definition.path.clone(),
            line: definition.lines.start(),
            signature: index.signature(definition).unwrap_or_default().to_owned(),
        });
    }
    for binding in index.bindings() {
        let BindingRole::Import { target } = &binding.role else {
            continue;
        };
        let resolved = match index.resolve(target) {
            Resolution::Defined(definition) => {
                index.signature(&definition).unwrap_or_default().to_owned()
            }
            Resolution::Unresolved(reason) => format!("unresolved: {reason:?}"),
        };
        found.push(Entry {
            symbol: binding.symbol.clone(),
            path: binding.path.clone(),
            line: binding.line,
            signature: format!("=> {target}\n{resolved}"),
        });
    }
    found
}

/// The symbols that differ between the two sides, and those that cannot be told apart.
///
/// A file that a fault stopped from being read on either side, and that differs, has every symbol of either side in
/// it reported as `Unknown`, with the fault. Such a file's other definitions are not compared. A file that is the
/// same on both sides is not reported, whatever its faults.
fn symbol_changes(
    base: &Snapshot,
    base_index: &SymbolIndex,
    changed: &Snapshot,
    changed_index: &SymbolIndex,
) -> Vec<SymbolChange> {
    let differing: BTreeSet<&RelPath> = base
        .files()
        .map(|(path, _)| path)
        .chain(changed.files().map(|(path, _)| path))
        .filter(|path| base.file(path) != changed.file(path))
        .collect();
    let faulted: BTreeSet<&RelPath> = base_index
        .faulted_paths()
        .iter()
        .chain(changed_index.faulted_paths())
        .collect();
    let mut affected_members = base_index.affected_package_members(&differing);
    affected_members.extend(changed_index.affected_package_members(&differing));
    let base_entries = entries(base_index);
    let changed_entries = entries(changed_index);

    let mut changes = Vec::new();
    let mut unknown_seen: BTreeSet<(Symbol, RelPath)> = BTreeSet::new();
    for entry in base_entries.iter().chain(&changed_entries) {
        let unknown = faulted.contains(&entry.path)
            && (differing.contains(&entry.path) || affected_members.contains(&entry.path));
        if unknown && unknown_seen.insert((entry.symbol.clone(), entry.path.clone())) {
            changes.push(SymbolChange {
                symbol: entry.symbol.clone(),
                kind: SymbolChangeKind::Unknown,
                path: entry.path.clone(),
                fault: fault_for(&entry.path, changed_index, base_index),
            });
        }
    }

    let mut before: BTreeMap<Symbol, Vec<&Entry>> = BTreeMap::new();
    let mut after: BTreeMap<Symbol, Vec<&Entry>> = BTreeMap::new();
    for entry in base_entries.iter().filter(|e| !faulted.contains(&e.path)) {
        before.entry(entry.symbol.clone()).or_default().push(entry);
    }
    for entry in changed_entries
        .iter()
        .filter(|e| !faulted.contains(&e.path))
    {
        after.entry(entry.symbol.clone()).or_default().push(entry);
    }
    let names: BTreeSet<&Symbol> = before.keys().chain(after.keys()).collect();
    for name in names {
        let mut old = before.get(name).cloned().unwrap_or_default();
        let mut new = after.get(name).cloned().unwrap_or_default();
        old.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
        new.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
        let change = match (old.first(), new.first()) {
            (Some(gone), None) => Some((SymbolChangeKind::Removed, gone.path.clone())),
            (None, Some(added)) => Some((SymbolChangeKind::Added, added.path.clone())),
            (Some(_), Some(now)) => {
                let same = old.len() == new.len()
                    && old
                        .iter()
                        .zip(&new)
                        .all(|(a, b)| a.signature == b.signature);
                (!same).then(|| (SymbolChangeKind::BodyChanged, now.path.clone()))
            }
            (None, None) => None,
        };
        if let Some((kind, path)) = change {
            changes.push(SymbolChange {
                symbol: name.clone(),
                kind,
                path,
                fault: None,
            });
        }
    }
    changes.sort_by(|a, b| (&a.symbol, &a.path, a.kind).cmp(&(&b.symbol, &b.path, b.kind)));
    changes
}

/// The fault that stopped `path` from being read, from the changed side first.
fn fault_for(path: &RelPath, changed: &SymbolIndex, base: &SymbolIndex) -> Option<FileFault> {
    changed
        .faults()
        .iter()
        .chain(base.faults())
        .find(|fault| &fault.path == path)
        .cloned()
        .or_else(|| changed.package_fault_for_member(path))
        .or_else(|| base.package_fault_for_member(path))
}
