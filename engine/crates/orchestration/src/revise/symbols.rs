//! The symbols the loops judge: the inventory of a snapshot, the changes between two revisions, the symbols that resolve,
//! and the symbol states that the evidence and decision rules read.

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

/// The symbol changes from `from` to `to`. `listed` is what the repository reports: every symbol that differs or cannot
/// be told apart. A listed symbol is `Changed`, or `Unknown` when the repository could not tell. Every other symbol of
/// `symbols` is `Same`, because the repository lists exactly the symbols that differ.
pub(super) fn between(
    from: &Revision,
    to: &Revision,
    listed: &[SymbolChange],
    symbols: &BTreeSet<Symbol>,
) -> SymbolChanges {
    let mut states: BTreeMap<Symbol, State> = symbols
        .iter()
        .map(|symbol| (symbol.clone(), State::Same))
        .collect();
    for change in listed {
        let state = match change.kind {
            SymbolChangeKind::Unknown => State::Unknown,
            _ => State::Changed,
        };
        states.insert(change.symbol.clone(), state);
    }
    SymbolChanges::new(from.clone(), to.clone(), states)
}

/// Symbol changes at one revision, where every symbol in `symbols` is the same. Results made at a revision were made
/// against that revision's code, so judged at that revision they are current. A symbol that is not listed is `Unknown`
/// to the evidence rules, so every symbol a result or claim names must be listed here.
pub(super) fn same_at(revision: &Revision, symbols: BTreeSet<Symbol>) -> SymbolChanges {
    let states = symbols
        .into_iter()
        .map(|symbol| (symbol, State::Same))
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
        .filter(|subject| matches!(index.resolve(subject), Resolution::Defined(_)))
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
