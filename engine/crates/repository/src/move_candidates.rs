//! Conservative, read-only Python move candidates from two snapshots.
use crate::{Definition, Python, RepositoryError, Resolution, Snapshot, SymbolIndex};
use hypertrial_contracts::{Digest, RelPath, Symbol};
use std::collections::{BTreeMap, BTreeSet};

/// The evidence available for one old symbol. No status grants approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveStatus {
    /// One directly resolved definition moved with exactly the same file bytes.
    Candidate,
    /// Matching files or definitions do not form a unique, direct correspondence.
    Ambiguous,
    /// The previous symbol is absent, shadowed, dynamically modified or not directly defined.
    PreviousUnresolved,
    /// No byte-identical relocation was found. Edited renames are not searched.
    NoCandidate,
    /// An index fault or dynamic binding prevents complete comparison.
    IncompleteIndex,
    /// The request named the same symbol more than once.
    DuplicateInput,
}

/// One old symbol and any possible definitions in the current snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveEntry {
    /// The requested old symbol.
    pub previous: Symbol,
    /// Its directly resolved prior definition, when available.
    pub previous_definition: Option<Definition>,
    /// Matching current definitions, including unresolved definitions when ambiguous.
    pub candidates: Vec<Definition>,
    /// Result of the bounded search.
    pub status: MoveStatus,
    /// Changes outside the paired file, according to the two snapshot manifests.
    /// Present only for a unique candidate. This does not establish semantic equivalence.
    pub context_manifest_changed: Option<bool>,
    /// Outside paths added, removed or changed according to the pinned manifests.
    /// Absent for candidates that require a ruling.
    pub context_changed_paths: Option<Vec<RelPath>>,
}

/// Bounded candidates pinned to two complete snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveReport {
    /// Parent tree digest. The caller must independently bind this to its parent revision and network.
    pub parent: Digest,
    /// Current tree digest. The caller must independently bind this to its current revision and network.
    pub current: Digest,
    /// One entry per requested symbol, in input order.
    pub entries: Vec<MoveEntry>,
    /// Always false. A byte-identical move cannot establish preserved meaning.
    pub semantic_equivalence_established: bool,
    /// Always false. Candidates never carry an approval.
    pub approval_carried: bool,
}

fn direct(index: &SymbolIndex, symbol: &Symbol) -> Option<Definition> {
    let Resolution::Defined(definition) = index.resolve(symbol) else {
        return None;
    };
    if &definition.symbol != symbol
        || index.bindings_of(symbol).len() != 1
        || definition.unknown_decorator
        || definition.dynamic_attributes
    {
        return None;
    }
    Some(definition)
}

fn content_files(snapshot: &Snapshot) -> BTreeMap<(Digest, bool), Vec<RelPath>> {
    let mut map = BTreeMap::<_, Vec<_>>::new();
    for (path, file) in snapshot
        .files()
        .filter(|(path, _)| path.as_str().ends_with(".py"))
    {
        map.entry((file.digest(), file.executable()))
            .or_default()
            .push(path.clone());
    }
    map
}

fn context_changed(
    parent: &Snapshot,
    current: &Snapshot,
    from: &RelPath,
    to: &RelPath,
) -> Vec<RelPath> {
    let a: BTreeMap<_, _> = parent
        .files()
        .filter(|(p, _)| *p != from)
        .map(|(p, f)| (p.clone(), (f.digest(), f.executable())))
        .collect();
    let b: BTreeMap<_, _> = current
        .files()
        .filter(|(p, _)| *p != to)
        .map(|(p, f)| (p.clone(), (f.digest(), f.executable())))
        .collect();
    let paths: BTreeSet<_> = a.keys().chain(b.keys()).collect();
    paths
        .into_iter()
        .filter(|p| a.get(*p) != b.get(*p))
        .cloned()
        .collect()
}

/// Locate possible moves using the complete Python indexes and unchanged full source files.
///
/// The caller must bind the snapshots to the correct adjacent revisions and networks. A candidate
/// is an aid to review, not a finding of semantic equivalence or a carried approval. Existing
/// imports, globals and path-sensitive behavior can change meaning even when the file is identical.
pub fn python_move_candidates(
    parent: &Snapshot,
    current: &Snapshot,
    old_symbols: &[Symbol],
) -> Result<MoveReport, RepositoryError> {
    let old_index = SymbolIndex::build(parent, &[&Python])?;
    let new_index = SymbolIndex::build(current, &[&Python])?;
    let incomplete = !old_index.faults().is_empty()
        || !new_index.faults().is_empty()
        || old_index.has_dynamic_modules()
        || new_index.has_dynamic_modules();
    let old_files = content_files(parent);
    let new_files = content_files(current);
    let mut occurrences = BTreeMap::new();
    for symbol in old_symbols {
        *occurrences.entry(symbol).or_insert(0usize) += 1;
    }
    let mut by_path = BTreeMap::<RelPath, Vec<Definition>>::new();
    for definition in new_index.definitions() {
        by_path
            .entry(definition.path.clone())
            .or_default()
            .push(definition.clone());
    }
    let mut entries = Vec::with_capacity(old_symbols.len());
    for symbol in old_symbols {
        let mut entry = MoveEntry {
            previous: symbol.clone(),
            previous_definition: None,
            candidates: vec![],
            status: MoveStatus::NoCandidate,
            context_manifest_changed: None,
            context_changed_paths: None,
        };
        if occurrences[symbol] > 1 {
            entry.status = MoveStatus::DuplicateInput;
        } else if incomplete {
            entry.status = MoveStatus::IncompleteIndex;
        } else if let Some(old) = direct(&old_index, symbol) {
            let file = parent
                .file(&old.path)
                .expect("indexed definition has a snapshot file");
            let key = (file.digest(), file.executable());
            let old_paths = old_files.get(&key).map(Vec::as_slice).unwrap_or(&[]);
            let new_paths = new_files.get(&key).map(Vec::as_slice).unwrap_or(&[]);
            for path in new_paths.iter().filter(|path| **path != old.path) {
                if let Some(definitions) = by_path.get(path) {
                    entry.candidates.extend(
                        definitions
                            .iter()
                            .filter(|d| d.kind == old.kind && d.lines == old.lines)
                            .cloned(),
                    );
                }
            }
            entry.previous_definition = Some(old.clone());
            if old_paths.len() > 1 || new_paths.len() > 1 || entry.candidates.len() > 1 {
                entry.status = MoveStatus::Ambiguous;
            } else if let Some(candidate) = entry.candidates.first() {
                if old_paths.len() == 1
                    && new_paths.len() == 1
                    && direct(&new_index, &candidate.symbol).as_ref() == Some(candidate)
                    && parent.read_bytes(&old.path)? == current.read_bytes(&candidate.path)?
                {
                    entry.status = MoveStatus::Candidate;
                    let changed = context_changed(parent, current, &old.path, &candidate.path);
                    entry.context_manifest_changed = Some(!changed.is_empty());
                    entry.context_changed_paths = Some(changed);
                } else {
                    entry.status = MoveStatus::Ambiguous;
                }
            }
        } else {
            entry.status = MoveStatus::PreviousUnresolved;
        }
        entries.push(entry);
    }
    Ok(MoveReport {
        parent: parent.digest(),
        current: current.digest(),
        entries,
        semantic_equivalence_established: false,
        approval_carried: false,
    })
}
