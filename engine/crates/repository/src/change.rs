//! Applying a change to a pinned snapshot: the changed tree is exported, then the two snapshots are compared by file
//! and by symbol.

use crate::error::RepositoryError;
use crate::git::Repository;
use crate::index::SymbolIndex;
use crate::language::{Definition, FileFault, Language, SymbolKind};
use crate::lines::LineIndex;
use crate::snapshot::{FileEntry, Snapshot, copy_directory_avoiding};
use hypertrial_contracts::{LineRange, RelPath, Symbol};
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
    /// Defined only in the changed tree.
    Added,
    /// Defined only in the base.
    Removed,
    /// Defined in both, with different source text for its lines. Line numbers alone do not count.
    BodyChanged,
}

/// One symbol that differs between the two snapshots.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SymbolChange {
    /// The qualified name.
    pub symbol: Symbol,
    /// What happened to it.
    pub kind: SymbolChangeKind,
    /// The file it is defined in: the changed tree for an added or changed symbol, the base for a removed one.
    pub path: RelPath,
}

/// The result of applying a change to a base snapshot.
#[derive(Debug)]
pub struct Change {
    /// The changed tree, exported to the output directory as a read-only snapshot.
    pub changed: Snapshot,
    /// The files that differ, in path order.
    pub files: Vec<FileChange>,
    /// The symbols that differ, in qualified-name order.
    pub symbols: Vec<SymbolChange>,
    /// Files of the base that the languages could not read. Their symbols are left out of `symbols`.
    pub base_faults: Vec<FileFault>,
    /// Files of the changed tree that the languages could not read. Their symbols are left out of `symbols`.
    pub changed_faults: Vec<FileFault>,
}

impl Change {
    /// Whether the two trees are the same: no file and no symbol differs.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.symbols.is_empty()
    }
}

/// Exports the changed tree to `out` and compares it with `base`.
///
/// `out` must be missing or empty, and must lie outside the base snapshot, the repository and the source directory.
/// The comparison is deterministic: the same inputs give the same lists in the same order, and the same snapshot
/// digest.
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
    let skipped: BTreeSet<RelPath> = base_index
        .faults()
        .iter()
        .chain(changed_index.faults())
        .map(|fault| fault.path.clone())
        .collect();
    let symbols = symbol_changes(base, &base_index, &changed, &changed_index, &skipped)?;
    Ok(Change {
        changed,
        files,
        symbols,
        base_faults: base_index.faults().to_vec(),
        changed_faults: changed_index.faults().to_vec(),
    })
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

/// The symbols whose source text differs, from the definitions of both indexes. Definitions in a file that
/// either side could not read are left out, so a parse failure is not reported as removed symbols.
fn symbol_changes(
    base: &Snapshot,
    base_index: &SymbolIndex,
    changed: &Snapshot,
    changed_index: &SymbolIndex,
    skipped: &BTreeSet<RelPath>,
) -> Result<Vec<SymbolChange>, RepositoryError> {
    let base_texts = symbol_texts(base, base_index, skipped)?;
    let changed_texts = symbol_texts(changed, changed_index, skipped)?;
    let names: BTreeSet<&Symbol> = base_texts.keys().chain(changed_texts.keys()).collect();
    let mut changes = Vec::new();
    for name in names {
        let before = base_texts.get(name).map(Vec::as_slice).unwrap_or_default();
        let after = changed_texts
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let change = match (before.first(), after.first()) {
            (Some((path, _)), None) => Some((SymbolChangeKind::Removed, path)),
            (None, Some((path, _))) => Some((SymbolChangeKind::Added, path)),
            (Some(_), Some((path, _))) => {
                let same = before
                    .iter()
                    .map(|(_, text)| text)
                    .eq(after.iter().map(|(_, text)| text));
                (!same).then_some((SymbolChangeKind::BodyChanged, path))
            }
            (None, None) => None,
        };
        if let Some((kind, path)) = change {
            changes.push(SymbolChange {
                symbol: name.clone(),
                kind,
                path: path.clone(),
            });
        }
    }
    Ok(changes)
}

/// The own source text of every definition, by qualified name, each with the file it is in.
///
/// A definition's own text is its lines without the lines of the definitions nested inside it, so a changed method
/// does not also change its class or the function around it. Module definitions are left out: a module spans its
/// whole file, so its change is the file change already listed in `files`.
fn symbol_texts(
    snapshot: &Snapshot,
    index: &SymbolIndex,
    skipped: &BTreeSet<RelPath>,
) -> Result<BTreeMap<Symbol, Vec<(RelPath, String)>>, RepositoryError> {
    let definitions: Vec<&Definition> = index
        .definitions()
        .filter(|definition| {
            definition.kind != SymbolKind::Module && !skipped.contains(&definition.path)
        })
        .collect();
    let mut files: BTreeMap<&RelPath, String> = BTreeMap::new();
    let mut texts: BTreeMap<Symbol, Vec<(RelPath, String)>> = BTreeMap::new();
    for definition in &definitions {
        if !files.contains_key(&definition.path) {
            let bytes = snapshot.read_bytes(&definition.path)?;
            let text = String::from_utf8(bytes).map_err(|_| RepositoryError::NotUtf8 {
                path: definition.path.as_str().to_owned(),
            })?;
            files.insert(&definition.path, text);
        }
        let text = files
            .get(&definition.path)
            .map(String::as_str)
            .unwrap_or_default();
        let nested: Vec<LineRange> = definitions
            .iter()
            .filter(|other| {
                other.path == definition.path
                    && other.lines != definition.lines
                    && definition.lines.start() <= other.lines.start()
                    && other.lines.end() <= definition.lines.end()
            })
            .map(|other| other.lines)
            .collect();
        let own = own_text(text, definition.lines, &nested).ok_or_else(|| {
            RepositoryError::SnapshotChanged {
                path: definition.path.as_str().to_owned(),
            }
        })?;
        texts
            .entry(definition.symbol.clone())
            .or_default()
            .push((definition.path.clone(), own));
    }
    Ok(texts)
}

/// The lines of `text` inside `lines`, leaving out the lines inside any of `nested`. `None` when `lines` is not in
/// the text.
fn own_text(text: &str, lines: LineRange, nested: &[LineRange]) -> Option<String> {
    let total = LineIndex::new(text).line_count();
    if lines.end() > total {
        return None;
    }
    let mut own = String::new();
    for (index, line) in text.split_inclusive('\n').enumerate() {
        let number = u32::try_from(index + 1).ok()?;
        let inside = lines.start() <= number && number <= lines.end();
        let masked = nested
            .iter()
            .any(|range| range.start() <= number && number <= range.end());
        if inside && !masked {
            own.push_str(line);
        }
    }
    Some(own)
}
