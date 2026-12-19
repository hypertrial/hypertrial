//! The symbols the loops judge: the inventory of a snapshot, the states of the symbols between two revisions, the symbols
//! that resolve, and the symbol states that the evidence and decision rules read.
//!
//! A symbol's state is only as good as the repository's list of changes. That list names every definition or import that
//! was added, removed, or whose body changed, and every symbol the repository could not tell apart. It does not name a
//! symbol whose code changed without its definition changing: a module-level constant, a class attribute, a line of a
//! non-Python file. So a symbol missing from the list is `Unknown` whenever any file differs, and it is `Same` only when
//! the trees are equal, which the loops never judge (an equal tree runs no check).
//!
//! `Unknown` is safe here because every check re-runs at the changed revision, and the claims are judged at that revision
//! against the results made there. The decision crate's carry-over reads resolution and runs, not these states. The
//! evidence rules judge the new network against itself (`from` and `to` are the same revision), where a symbol is
//! `Same` when it resolves and `Changed` when it does not (see [`same_at`]).

use hypertrial_contracts::{Record, Revision, Symbol};
use hypertrial_evidence::{SymbolChange as State, SymbolChanges};
use hypertrial_repository::{Resolution, SymbolChange, SymbolChangeKind, SymbolIndex, SymbolKind};
use std::collections::{BTreeMap, BTreeSet};

/// The symbols a snapshot defines, without modules: a module's range is its whole file, so it names no code.
pub(super) fn inventory(index: &SymbolIndex) -> BTreeSet<Symbol> {
    index
        .definitions()
        .filter(|definition| definition.kind != SymbolKind::Module)
        .map(|definition| definition.symbol.clone())
        .collect()
}

/// Whether `symbol` resolves to one definition in `index`.
pub(super) fn is_defined(index: &SymbolIndex, symbol: &Symbol) -> bool {
    matches!(index.resolve(symbol), Resolution::Defined(_))
}

/// The state of each symbol in `symbols` from `from` to `to`, where `index` is the snapshot of `to` and the trees differ.
///
/// - A listed symbol is `Changed`, or `Unknown` when the repository could not tell.
/// - An unlisted symbol that still resolves is `Unknown`: its code may have changed without its definition changing (see
///   the module docs).
/// - A symbol that does not resolve at `to` is `Changed`: it was removed, so no result at `to` can cover it.
pub(super) fn between(
    from: &Revision,
    to: &Revision,
    listed: &[SymbolChange],
    symbols: &BTreeSet<Symbol>,
    index: &SymbolIndex,
) -> SymbolChanges {
    let listed: BTreeMap<&Symbol, &SymbolChange> = listed
        .iter()
        .map(|change| (&change.symbol, change))
        .collect();
    let states = symbols
        .iter()
        .map(|symbol| {
            let state = match listed.get(symbol) {
                Some(change) => match change.kind {
                    SymbolChangeKind::Unknown => State::Unknown,
                    _ => State::Changed,
                },
                None if is_defined(index, symbol) => State::Unknown,
                None => State::Changed,
            };
            (symbol.clone(), state)
        })
        .collect();
    SymbolChanges::new(from.clone(), to.clone(), states)
}

/// Symbol states at one revision, judged against its own snapshot `index`: a symbol that resolves there is `Same`, and one
/// that does not is `Changed`. Results made at a revision were made against that revision's code, so judged at that
/// revision they are current. A removed symbol is `Changed`, so no result can make it corroborated.
pub(super) fn same_at(
    revision: &Revision,
    symbols: BTreeSet<Symbol>,
    index: &SymbolIndex,
) -> SymbolChanges {
    let states = symbols
        .into_iter()
        .map(|symbol| {
            let state = if is_defined(index, &symbol) {
                State::Same
            } else {
                State::Changed
            };
            (symbol, state)
        })
        .collect();
    SymbolChanges::new(revision.clone(), revision.clone(), states)
}

/// The symbols of `subjects` that resolve to one definition in `index`.
pub(super) fn resolving<'a>(
    index: &SymbolIndex,
    subjects: impl IntoIterator<Item = &'a Symbol>,
) -> BTreeSet<Symbol> {
    subjects
        .into_iter()
        .filter(|subject| is_defined(index, subject))
        .cloned()
        .collect()
}

/// Every symbol the rules may read at a revision: the inventory, the subject of each claim, and each symbol a result
/// reached.
pub(super) fn universe(records: &[Record], inventory: &BTreeSet<Symbol>) -> BTreeSet<Symbol> {
    let mut all = inventory.clone();
    for record in records {
        match record {
            Record::Claim(claim) => {
                all.insert(claim.subject().clone());
            }
            Record::Result(result) => all.extend(result.coverage.reached().iter().cloned()),
            _ => {}
        }
    }
    all
}
