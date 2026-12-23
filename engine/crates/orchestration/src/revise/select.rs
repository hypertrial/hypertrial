//! The selection of new checks in `revise` (O95): step 1, which claims a change selects and which obligations are asked for
//! them, and step 2, which changed symbols would get inferred claims from the base.
//!
//! Both steps are pure. They read the base network, the classification of the change and the two snapshots, and they
//! write nothing, call nothing and keep nothing. One [`Analysis`] of a change serves both steps. Nothing in `revise` calls
//! them yet, so their outputs are not reported.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "step 1 and step 2 are not called by revise yet (O95)"
    )
)]

use super::error::ReviseError;
use crate::validate::contract::{Hierarchy, is_public_name, resolve_call_in};
use hypertrial_contracts::{
    Basis, CheckResult, Claim, ClaimStatus, Network, Record, RecordId, RelPath, Symbol,
};
use hypertrial_repository::{
    BindingRole, Change, Definition, Language, OutsideChange, Resolution, Snapshot,
    SymbolChangeKind, SymbolIndex, SymbolKind, code_changed_outside_definitions,
};
use std::collections::{BTreeMap, BTreeSet};

/// The tier of a selected claim (O95, step 1). Tier one comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Tier {
    /// The claim's subject is changed, or is a class with a changed, added or removed member, or a check of the claim
    /// reached a removed symbol.
    One,
    /// A check of the claim reached a changed symbol, or the claim's subject is in a file whose code changed outside every
    /// definition, or on a member of a class whose code changed outside its members, or in the file of a changed symbol that
    /// no check can name and no check reached.
    Two,
}

/// A claim the change selects, with its tier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Selected {
    /// The claim.
    pub(crate) claim: RecordId,
    /// Its tier.
    pub(crate) tier: Tier,
}

/// What step 1 selects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Selection {
    /// The selected claims: by tier, then stated before inferred, then identifier.
    pub(crate) claims: Vec<Selected>,
    /// The obligations to ask for, in order, up to the cap. An obligation of two claims is asked once, for the first.
    pub(crate) obligations: Vec<RecordId>,
    /// How many obligations the cap leaves out.
    pub(crate) not_asked: usize,
}

/// What step 2 would fill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fill {
    /// The symbols step 2 gives inferred claims to, in name order. When `skipped` is true, these are the symbols it would have
    /// filled, which are counted and not filled.
    pub(crate) symbols: Vec<Symbol>,
    /// Whether step 2 is skipped: the obligations of the tier one claims already reach the cap.
    pub(crate) skipped: bool,
}

/// What both steps read: the package under review, the base network, the classification of the change, the two snapshots
/// and the target's languages.
pub(crate) struct Input<'a> {
    /// The package under review, such as `waiting_queue`. Only its symbols get a fill.
    pub(crate) package: &'a str,
    /// The base network.
    pub(crate) network: &'a Network,
    /// The base snapshot.
    pub(crate) base: &'a Snapshot,
    /// The classification of the change from the base to its changed snapshot.
    pub(crate) change: &'a Change,
    /// The languages of the target.
    pub(crate) languages: &'a [&'a dyn Language],
}

/// What both steps need from the inputs, each read once for one change.
pub(crate) struct Analysis<'a> {
    /// The package under review.
    package: &'a str,
    /// The claims of the base network, by identifier.
    claims: BTreeMap<&'a RecordId, &'a Claim>,
    /// The obligations each claim derives, in identifier order.
    obligations: BTreeMap<&'a RecordId, BTreeSet<&'a RecordId>>,
    /// The checks that discharge each obligation.
    checks: BTreeMap<&'a RecordId, BTreeSet<&'a RecordId>>,
    /// The results that evidence each check, in identifier order.
    results: BTreeMap<&'a RecordId, Vec<&'a CheckResult>>,
    /// Each changed symbol, with the kinds the classification lists it with, folded to the outermost function or method
    /// that holds it (O95). Imports are left out.
    changes: BTreeMap<Symbol, BTreeSet<SymbolChangeKind>>,
    /// The functions and methods of both snapshots, which a nested symbol folds into.
    functions: BTreeSet<Symbol>,
    /// The symbols of the changed snapshot, which resolve against it.
    index: SymbolIndex,
    /// The code files whose code outside every definition changed.
    outside_files: BTreeSet<RelPath>,
    /// The classes whose code outside their members changed.
    outside_classes: BTreeSet<Symbol>,
    /// The public names that reach each definition of the changed snapshot, which is what a check can name (O95, step 2).
    exports: BTreeMap<Symbol, BTreeSet<Symbol>>,
    /// The files of the changed symbols that no check can name and no check of a claim reached.
    unnameable_files: BTreeSet<RelPath>,
}

impl<'a> Analysis<'a> {
    /// Reads the base network and the change once.
    pub(crate) fn new(input: &Input<'a>) -> Result<Self, ReviseError> {
        let base_index = SymbolIndex::build(input.base, input.languages)?;
        let index = SymbolIndex::build(&input.change.changed, input.languages)?;
        let defined: BTreeSet<Symbol> = base_index
            .definitions()
            .chain(index.definitions())
            .filter(|definition| definition.kind != SymbolKind::Module)
            .map(|definition| definition.symbol.clone())
            .collect();
        // An import is a name that some import binds and that no definition makes. Its listing is not a change of a symbol.
        let imports: BTreeSet<Symbol> = base_index
            .bindings()
            .chain(index.bindings())
            .filter(|binding| matches!(binding.role, BindingRole::Import { .. }))
            .map(|binding| binding.symbol.clone())
            .filter(|symbol| !defined.contains(symbol))
            .collect();
        let functions: BTreeSet<Symbol> = base_index
            .definitions()
            .chain(index.definitions())
            .filter(|definition| {
                matches!(definition.kind, SymbolKind::Function | SymbolKind::Method)
            })
            .map(|definition| definition.symbol.clone())
            .collect();
        let mut changes: BTreeMap<Symbol, BTreeSet<SymbolChangeKind>> = BTreeMap::new();
        for listed in &input.change.symbols {
            if imports.contains(&listed.symbol) {
                continue;
            }
            // A nested symbol, added, removed or changed, is a body change of the outermost function or method that holds it.
            let outer = outermost(&functions, &listed.symbol);
            let kind = if outer == listed.symbol {
                listed.kind
            } else {
                SymbolChangeKind::BodyChanged
            };
            changes.entry(outer).or_default().insert(kind);
        }
        let mut outside_files = BTreeSet::new();
        let mut outside_classes = BTreeSet::new();
        for found in
            code_changed_outside_definitions(input.base, &input.change.changed, input.languages)?
        {
            let OutsideChange { path, class } = found;
            match class {
                None => {
                    outside_files.insert(path);
                }
                Some(class) => {
                    outside_classes.insert(class);
                }
            }
        }

        let mut claims = BTreeMap::new();
        let mut obligations: BTreeMap<&RecordId, BTreeSet<&RecordId>> = BTreeMap::new();
        let mut checks: BTreeMap<&RecordId, BTreeSet<&RecordId>> = BTreeMap::new();
        let mut results_by_id: BTreeMap<&RecordId, &CheckResult> = BTreeMap::new();
        let mut evidences: Vec<(&RecordId, &RecordId)> = Vec::new();
        for record in input.network.records() {
            match record {
                Record::Claim(claim) => {
                    claims.insert(&claim.common.id, claim);
                }
                Record::Derives(edge) => {
                    obligations
                        .entry(edge.from.id())
                        .or_default()
                        .insert(edge.to.id());
                }
                Record::Discharges(edge) => {
                    checks
                        .entry(edge.to.id())
                        .or_default()
                        .insert(edge.from.id());
                }
                Record::Result(result) => {
                    results_by_id.insert(&result.common.id, result);
                }
                Record::Evidences(edge) => evidences.push((edge.from.id(), edge.to.id())),
                _ => {}
            }
        }
        let mut results: BTreeMap<&RecordId, Vec<&CheckResult>> = BTreeMap::new();
        for (result, check) in evidences {
            if let Some(&found) = results_by_id.get(result) {
                results.entry(check).or_default().push(found);
            }
        }
        let exports = exports_of(&index, input.package);
        let mut analysis = Self {
            package: input.package,
            claims,
            obligations,
            checks,
            results,
            changes,
            functions,
            index,
            outside_files,
            outside_classes,
            exports,
            unnameable_files: BTreeSet::new(),
        };
        analysis.unnameable_files = analysis.unnameable_files();
        Ok(analysis)
    }

    /// The symbol's definition in the changed snapshot, when it resolves to one.
    fn resolved(&self, symbol: &Symbol) -> Option<Definition> {
        match self.index.resolve(symbol) {
            Resolution::Defined(definition) => Some(definition),
            _ => None,
        }
    }

    /// The nearest enclosing class of `symbol` in the changed snapshot, when there is one.
    fn class_of(&self, symbol: &Symbol) -> Option<Symbol> {
        let parts: Vec<&str> = symbol.as_str().split('.').collect();
        (1..parts.len()).rev().find_map(|end| {
            let ancestor = Symbol::new(&parts[..end].join(".")).ok()?;
            match self.resolved(&ancestor)?.kind {
                SymbolKind::Class => Some(ancestor),
                _ => None,
            }
        })
    }

    /// Whether `symbol` is a name of the package under review.
    fn in_package(&self, symbol: &Symbol) -> bool {
        symbol.as_str().split('.').next() == Some(self.package)
    }

    /// Whether a check can name `symbol`: a public name of the package reaches its definition (O95, step 2).
    fn nameable(&self, symbol: &Symbol) -> bool {
        self.exports
            .get(symbol)
            .is_some_and(|names| !names.is_empty())
    }

    /// Whether the classification lists `symbol` with `kind`.
    fn lists(&self, symbol: &Symbol, kind: SymbolChangeKind) -> bool {
        self.changes
            .get(symbol)
            .is_some_and(|kinds| kinds.contains(&kind))
    }

    /// Whether the claim has at least one obligation. A claim with none is not checked, so it does not count here.
    fn has_obligation(&self, claim: &RecordId) -> bool {
        self.obligations
            .get(claim)
            .is_some_and(|obligations| !obligations.is_empty())
    }

    /// The symbols the checks of `claim` reached in the base network, each folded to its outermost function or method: those
    /// of every result that evidences a check that discharges one of the claim's obligations.
    fn reached(&self, claim: &RecordId) -> BTreeSet<Symbol> {
        let mut reached = BTreeSet::new();
        for &obligation in self.obligations.get(claim).into_iter().flatten() {
            for &check in self.checks.get(obligation).into_iter().flatten() {
                for &result in self.results.get(check).into_iter().flatten() {
                    for symbol in result.coverage.reached() {
                        reached.insert(outermost(&self.functions, symbol));
                    }
                }
            }
        }
        reached
    }

    /// The changed symbols that no check can name and no check of any claim reached, and the files they are in (O95, tier
    /// two). Only a function, method or class with a body change counts, since those are what step 2 would fill.
    fn unnameable_files(&self) -> BTreeSet<RelPath> {
        let reached: BTreeSet<Symbol> = self
            .claims
            .keys()
            .flat_map(|claim| self.reached(claim))
            .collect();
        let mut files = BTreeSet::new();
        for (symbol, kinds) in &self.changes {
            if kinds.len() != 1
                || !kinds.contains(&SymbolChangeKind::BodyChanged)
                || !self.in_package(symbol)
                || self.nameable(symbol)
                || reached.contains(symbol)
            {
                continue;
            }
            if let Some(definition) = self.resolved(symbol)
                && fillable(definition.kind)
            {
                files.insert(definition.path);
            }
        }
        files
    }

    /// The tier of `claim`, or `None` when the change does not select it.
    fn tier(&self, claim: &Claim) -> Option<Tier> {
        if claim.status() == ClaimStatus::Proposed {
            return None;
        }
        let subject = claim.subject();
        let definition = self.resolved(subject)?;
        let reached = self.reached(&claim.common.id);
        let class_with_member = definition.kind == SymbolKind::Class
            && self
                .changes
                .keys()
                .any(|member| member != subject && member.is_within(subject));
        let removed_reached = reached
            .iter()
            .any(|symbol| self.lists(symbol, SymbolChangeKind::Removed));
        if self.changes.contains_key(subject) || class_with_member || removed_reached {
            return Some(Tier::One);
        }
        let changed_reached = reached
            .iter()
            .any(|symbol| self.changes.contains_key(symbol));
        let member_of_outside_class = self
            .outside_classes
            .iter()
            .any(|class| class != subject && subject.is_within(class));
        if changed_reached
            || member_of_outside_class
            || self.outside_files.contains(&definition.path)
            || self.unnameable_files.contains(&definition.path)
        {
            return Some(Tier::Two);
        }
        None
    }

    /// Step 1 (O95): the claims the change selects, and the obligations to ask for them up to `cap`.
    pub(crate) fn select(&self, cap: usize) -> Selection {
        let mut tiered: Vec<(Tier, u8, &RecordId)> = Vec::new();
        for (&id, &claim) in &self.claims {
            if let Some(tier) = self.tier(claim) {
                // Stated before inferred: an inferred claim sorts after a stated one of the same tier.
                let inferred = u8::from(claim.basis() != Basis::Stated);
                tiered.push((tier, inferred, id));
            }
        }
        tiered.sort();
        let claims: Vec<Selected> = tiered
            .iter()
            .map(|&(tier, _, id)| Selected {
                claim: id.clone(),
                tier,
            })
            .collect();
        let mut all: Vec<RecordId> = Vec::new();
        let mut seen: BTreeSet<&RecordId> = BTreeSet::new();
        for selected in &claims {
            for &obligation in self.obligations.get(&selected.claim).into_iter().flatten() {
                if seen.insert(obligation) {
                    all.push(obligation.clone());
                }
            }
        }
        let asked = all.len().min(cap);
        let not_asked = all.len() - asked;
        all.truncate(asked);
        Selection {
            claims,
            obligations: all,
            not_asked,
        }
    }

    /// Step 2 (O95): the changed symbols that would get inferred claims from the base, and whether the step is skipped
    /// because the tier one obligations of `selection` already reach `cap`.
    pub(crate) fn fill(&self, selection: &Selection, cap: usize) -> Fill {
        let mut tier_one: BTreeSet<&RecordId> = BTreeSet::new();
        for selected in selection.claims.iter().filter(|s| s.tier == Tier::One) {
            if let Some(obligations) = self.obligations.get(&selected.claim) {
                tier_one.extend(obligations.iter().copied());
            }
        }
        let skipped = tier_one.len() >= cap;
        let claimed: BTreeSet<&Symbol> = self
            .claims
            .iter()
            .filter(|(id, _)| self.has_obligation(id))
            .map(|(_, claim)| claim.subject())
            .collect();
        let mut symbols = Vec::new();
        for (symbol, kinds) in &self.changes {
            // A changed symbol is one whose only listing is a body change. Added, removed and unknown ones get no claim.
            if kinds.len() != 1 || !kinds.contains(&SymbolChangeKind::BodyChanged) {
                continue;
            }
            if !self.in_package(symbol) || !self.nameable(symbol) {
                continue;
            }
            let Some(definition) = self.resolved(symbol) else {
                continue;
            };
            if !fillable(definition.kind) || claimed.contains(symbol) {
                continue;
            }
            if let Some(class) = self.class_of(symbol)
                && claimed.contains(&class)
            {
                continue;
            }
            symbols.push(symbol.clone());
        }
        Fill { symbols, skipped }
    }
}

/// Whether step 2 fills a symbol of this kind: a function, a method or a class.
fn fillable(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Function | SymbolKind::Method | SymbolKind::Class
    )
}

/// The outermost function or method that `symbol` is, or is nested in. No check can name a symbol nested in a function, so a
/// change to one is a change to that function (O95). `symbol` itself when none of its prefixes is a function or method.
fn outermost(functions: &BTreeSet<Symbol>, symbol: &Symbol) -> Symbol {
    let parts: Vec<&str> = symbol.as_str().split('.').collect();
    (1..=parts.len())
        .filter_map(|end| Symbol::new(&parts[..end].join(".")).ok())
        .find(|prefix| functions.contains(prefix))
        .unwrap_or_else(|| symbol.clone())
}

/// Whether a dotted name of `package` can be written in a check: every part below the package is a public name, as the
/// trace validator reads operation names (`validate/contract.rs`, `is_public_name`), or is `__init__` or `__len__`, the
/// only dunder methods a trace can name. A module named `__main__` is not.
fn nameable_name(package: &str, symbol: &Symbol) -> bool {
    let mut parts = symbol.as_str().split('.');
    parts.next() == Some(package)
        && parts.all(|part| is_public_name(part) || part == "__init__" || part == "__len__")
}

/// The name of the enclosing definition of `symbol`, when it has one.
fn parent_of(symbol: &Symbol) -> Option<Symbol> {
    let (parent, _) = symbol.as_str().rsplit_once('.')?;
    Symbol::new(parent).ok()
}

/// The last part of a dotted name.
fn last_part(symbol: &Symbol) -> &str {
    symbol.as_str().rsplit('.').next().unwrap_or("")
}

/// `class` and the classes it inherits from, breadth first, by the bases the index resolves to classes. A base that does not
/// resolve to a class, such as a builtin, contributes no members.
fn ancestors(index: &SymbolIndex, class: &Symbol) -> Vec<Symbol> {
    let mut order = vec![class.clone()];
    let mut next = 0;
    while next < order.len() {
        let current = order[next].clone();
        next += 1;
        let Resolution::Defined(definition) = index.resolve(&current) else {
            continue;
        };
        let Some(parent) = parent_of(&definition.symbol) else {
            continue;
        };
        for base in &definition.bases {
            let Ok(written) = Symbol::new(&format!("{parent}.{base}")) else {
                continue;
            };
            if let Resolution::Defined(found) = index.resolve(&written)
                && found.kind == SymbolKind::Class
                && !order.contains(&found.symbol)
            {
                order.push(found.symbol);
            }
        }
    }
    order
}

/// The public names that reach each definition of `index` (O95, step 2), by a fixed point over the index's own bindings and
/// resolution. A definition is reached by a name of its own path, by a name a binding gives it (a re-export, which may
/// rebind through a package), by the name of its enclosing module or class extended by its own last part, and, for a member
/// of a class, by a public subclass that inherits it: the first class along the subclass's ancestors that defines the
/// member. Only names of `package` whose parts below it are nameable are kept, so a private part stops a name.
fn exports_of(index: &SymbolIndex, package: &str) -> BTreeMap<Symbol, BTreeSet<Symbol>> {
    let mut kinds: BTreeMap<Symbol, SymbolKind> = BTreeMap::new();
    let mut children: BTreeMap<Symbol, BTreeSet<Symbol>> = BTreeMap::new();
    for definition in index.definitions() {
        kinds
            .entry(definition.symbol.clone())
            .or_insert(definition.kind);
        if let Some(parent) = parent_of(&definition.symbol) {
            children
                .entry(parent)
                .or_default()
                .insert(definition.symbol.clone());
        }
    }
    // A constructor that a step cannot call names nothing. The validator refuses one whose `__new__` comes from a builtin
    // exception class (`constructor`, validate/contract.rs), so the `__init__` of such a class is left out.
    let mut hierarchy = Hierarchy::new(index, package);
    let refused: BTreeSet<Symbol> = kinds
        .keys()
        .filter(|symbol| {
            last_part(symbol) == "__init__"
                && resolve_call_in(&mut hierarchy, symbol.as_str()).is_err()
        })
        .cloned()
        .collect();
    let mut exports: BTreeMap<Symbol, BTreeSet<Symbol>> =
        kinds.keys().map(|s| (s.clone(), BTreeSet::new())).collect();
    for binding in index.bindings() {
        if let Resolution::Defined(definition) = index.resolve(&binding.symbol)
            && nameable_name(package, &binding.symbol)
        {
            exports
                .entry(definition.symbol)
                .or_default()
                .insert(binding.symbol.clone());
        }
    }
    // For each definition, the classes that inherit it, where it is a member that a class's ancestor defines.
    let mut inherited_by: BTreeMap<Symbol, Vec<Symbol>> = BTreeMap::new();
    for (class, kind) in &kinds {
        if *kind != SymbolKind::Class {
            continue;
        }
        let mut found: BTreeSet<&str> = BTreeSet::new();
        for (depth, ancestor) in ancestors(index, class).iter().enumerate() {
            for child in children.get(ancestor).into_iter().flatten() {
                // The first ancestor that defines a name is the one the class reaches, so a later one is shadowed.
                if found.insert(last_part(child)) && depth > 0 {
                    inherited_by
                        .entry(child.clone())
                        .or_default()
                        .push(class.clone());
                }
            }
        }
    }
    loop {
        let mut grew = false;
        for symbol in kinds.keys() {
            let member = last_part(symbol).to_owned();
            let mut sources: Vec<Symbol> = Vec::new();
            if let Some(parent) = parent_of(symbol)
                && matches!(
                    kinds.get(&parent),
                    Some(SymbolKind::Module | SymbolKind::Class)
                )
            {
                sources.extend(exports.get(&parent).into_iter().flatten().cloned());
            }
            for class in inherited_by.get(symbol).into_iter().flatten() {
                sources.extend(exports.get(class).into_iter().flatten().cloned());
            }
            let mut added = Vec::new();
            for source in sources {
                if let Ok(name) = Symbol::new(&format!("{}.{member}", source.as_str()))
                    && nameable_name(package, &name)
                {
                    added.push(name);
                }
            }
            let names = exports.entry(symbol.clone()).or_default();
            for name in added {
                grew |= names.insert(name);
            }
        }
        if !grew {
            break;
        }
    }
    for symbol in &refused {
        exports.insert(symbol.clone(), BTreeSet::new());
    }
    exports
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::validate::traces::{StubSearch, check_rules};
    use hypertrial_contracts::{
        Artifact, Check, CheckRef, ClaimRef, Common, Correspondence, Coverage, CoverageDegree,
        Derives, Digest, Discharges, Evidences, Method, Obligation, ObligationRef, Provenance,
        ResultRef, Revision, RunOutcome, Statement, Text,
    };
    use hypertrial_repository::{ChangeSource, Python, SymbolChange, apply_change};
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    const OTHER: &str = "def f():\n    return 1\n";

    /// The queue module of the base package. Its class has a constant, a constructor, `enqueue`, `size` and a private
    /// `_hidden`; its module has a function `helper`.
    const BASE_QUEUE: &str = "class WaitingQueue:\n    LIMIT = 3\n\n    def __init__(self):\n        self.items = []\n\n    def enqueue(self, item):\n        self.items.append(item)\n\n    def size(self):\n        return len(self.items)\n\n    def _hidden(self):\n        return 1\n\n\ndef helper():\n    return 1\n";

    const CLASS: &str = "waiting_queue.queue.WaitingQueue";
    const ENQUEUE: &str = "waiting_queue.queue.WaitingQueue.enqueue";
    const SIZE: &str = "waiting_queue.queue.WaitingQueue.size";
    const HIDDEN: &str = "waiting_queue.queue.WaitingQueue._hidden";
    const HELPER: &str = "waiting_queue.queue.helper";

    /// `BASE_QUEUE` with each `(from, to)` replacement made once, in order.
    fn edited(edits: &[(&str, &str)]) -> String {
        let mut text = BASE_QUEUE.to_owned();
        for (from, to) in edits {
            assert!(text.contains(from), "the edit names no text: {from:?}");
            text = text.replacen(from, to, 1);
        }
        text
    }

    /// The package: an empty `__init__`, the queue module as given, and a neighbour module that no test changes.
    fn package(queue: &str) -> Vec<(&'static str, &str)> {
        vec![
            ("waiting_queue/__init__.py", ""),
            ("waiting_queue/queue.py", queue),
            ("waiting_queue/other.py", OTHER),
        ]
    }

    const ENQUEUE_TWICE: (&str, &str) = (
        "self.items.append(item)\n\n    def size",
        "self.items.append(item)\n        self.items.append(item)\n\n    def size",
    );
    const SIZE_CHANGED: (&str, &str) = ("return len(self.items)", "return len(self.items) + 0");
    const HELPER_CHANGED: (&str, &str) =
        ("def helper():\n    return 1", "def helper():\n    return 2");
    const HIDDEN_CHANGED: (&str, &str) = (
        "def _hidden(self):\n        return 1",
        "def _hidden(self):\n        return 2",
    );
    const PEEK_ADDED: (&str, &str) = (
        "    def _hidden(self):",
        "    def peek(self):\n        return self.items[0]\n\n    def _hidden(self):",
    );
    const SIZE_REMOVED: (&str, &str) = (
        "    def size(self):\n        return len(self.items)\n\n",
        "",
    );
    const HELPER_REMOVED: (&str, &str) = ("\n\ndef helper():\n    return 1\n", "\n");

    /// One check: its name, the obligation it discharges, and the symbols its passing result reached.
    struct CheckSpec {
        name: &'static str,
        obligation: &'static str,
        reached: Vec<&'static str>,
    }

    /// One claim, the obligations it derives, and the checks that discharge them. An obligation's identifier is
    /// `obl-<name>`, so two claims may derive one obligation. The claim is `clm-<name>`.
    struct Spec {
        name: &'static str,
        subject: &'static str,
        basis: Basis,
        status: ClaimStatus,
        obligations: Vec<&'static str>,
        checks: Vec<CheckSpec>,
    }

    /// A claim with one obligation, discharged by one check that reached `reached`. The names are the claim's name.
    fn spec(name: &'static str, subject: &'static str, reached: &[&'static str]) -> Spec {
        Spec {
            name,
            subject,
            basis: Basis::Stated,
            status: ClaimStatus::Observed,
            obligations: vec![name],
            checks: vec![CheckSpec {
                name,
                obligation: name,
                reached: reached.to_vec(),
            }],
        }
    }

    impl Spec {
        fn inferred(mut self) -> Self {
            self.basis = Basis::Inferred;
            self
        }

        fn proposed(mut self) -> Self {
            self.status = ClaimStatus::Proposed;
            self
        }
    }

    /// The base and the changed package, applied as a change, with a network over the base. The directory holds the
    /// snapshots and must outlive them.
    struct Scenario {
        _dir: TempDir,
        base: Snapshot,
        change: Change,
        network: Network,
        languages: [&'static dyn Language; 1],
    }

    impl Scenario {
        fn new(base: &[(&str, &str)], changed: &[(&str, &str)], specs: &[Spec]) -> Self {
            let dir = tempfile::tempdir().expect("a temporary directory");
            let base_source = dir.path().join("base-source");
            write_tree(&base_source, base);
            let base_snapshot = Snapshot::copy_directory(&base_source, &dir.path().join("base"))
                .expect("the base copies");
            let changed_source = dir.path().join("changed-source");
            write_tree(&changed_source, changed);
            let change = apply_change(
                &base_snapshot,
                ChangeSource::Directory(&changed_source),
                &dir.path().join("changed"),
                &[&Python],
            )
            .expect("the change applies");
            Self {
                _dir: dir,
                base: base_snapshot,
                change,
                network: network(specs),
                languages: [&Python],
            }
        }

        fn input(&self) -> Input<'_> {
            Input {
                package: "waiting_queue",
                network: &self.network,
                base: &self.base,
                change: &self.change,
                languages: &self.languages,
            }
        }

        fn selection(&self, cap: usize) -> Selection {
            Analysis::new(&self.input())
                .expect("the analysis runs")
                .select(cap)
        }

        fn filled(&self, cap: usize) -> Fill {
            let analysis = Analysis::new(&self.input()).expect("the analysis runs");
            analysis.fill(&analysis.select(cap), cap)
        }
    }

    fn write_tree(root: &Path, files: &[(&str, &str)]) {
        for (path, text) in files {
            let target = root.join(path);
            fs::create_dir_all(target.parent().expect("a parent")).expect("the directory");
            fs::write(target, text).expect("the file");
        }
    }

    fn revision() -> Revision {
        Revision::new(&"a".repeat(40)).expect("a revision")
    }

    fn common(id: &str, revision: &Revision) -> Common {
        Common {
            id: RecordId::new(id).expect("an identifier"),
            revision: revision.clone(),
            provenance: Provenance::Engine,
        }
    }

    fn id(value: &str) -> RecordId {
        RecordId::new(value).expect("an identifier")
    }

    fn statement(subject: &str) -> Statement {
        Statement {
            subject: Symbol::new(subject).expect("a symbol"),
            condition: Text::new("the queue is full").expect("a condition"),
            guarantee: Text::new("the size is kept").expect("a guarantee"),
        }
    }

    /// A check record from the contracts fixture, with its identifier and revision replaced.
    fn check_record(check_id: &str, revision: &Revision) -> Record {
        let text = include_str!("../../../contracts/tests/fixtures/waiting_queue.json");
        let values: Vec<serde_json::Value> = serde_json::from_str(text).expect("the fixture");
        let mut value = values
            .into_iter()
            .find(|value| value["type"] == "check")
            .expect("a fixture check");
        value["id"] = check_id.into();
        value["revision"] = revision.as_str().into();
        value["provenance"] = "engine".into();
        Record::from_value(&value).expect("a check record")
    }

    fn network(specs: &[Spec]) -> Network {
        let revision = revision();
        let mut records = Vec::new();
        let mut made: BTreeSet<&str> = BTreeSet::new();
        for spec in specs {
            let claim = format!("clm-{}", spec.name);
            let subject = Symbol::new(spec.subject).expect("a symbol");
            records.push(Record::Claim(
                Claim::new(
                    common(&claim, &revision),
                    subject,
                    spec.basis,
                    spec.status,
                    statement(spec.subject),
                )
                .expect("a claim"),
            ));
            for &obligation in &spec.obligations {
                let obl = format!("obl-{obligation}");
                if made.insert(obligation) {
                    records.push(Record::Obligation(Obligation::new(
                        common(&obl, &revision),
                        statement(spec.subject),
                    )));
                }
                records.push(Record::Derives(Derives {
                    common: common(&format!("derives-{}-{obligation}", spec.name), &revision),
                    from: ClaimRef::new(id(&claim)),
                    to: ObligationRef::new(id(&obl)),
                }));
            }
            for check in &spec.checks {
                let check_id = format!("chk-{}", check.name);
                let result = format!("res-{}", check.name);
                records.push(check_record(&check_id, &revision));
                records.push(Record::Discharges(Discharges {
                    common: common(&format!("discharges-{}", check.name), &revision),
                    from: CheckRef::new(id(&check_id)),
                    to: ObligationRef::new(id(&format!("obl-{}", check.obligation))),
                }));
                let mut reached: Vec<Symbol> = check
                    .reached
                    .iter()
                    .map(|symbol| Symbol::new(symbol).expect("a symbol"))
                    .collect();
                reached.sort();
                reached.dedup();
                records.push(Record::Result(CheckResult {
                    common: common(&result, &revision),
                    outcome: RunOutcome::Passed,
                    control_outcome: RunOutcome::Failed,
                    witness_reached: true,
                    artifact: Artifact::Source,
                    method: Method::Trace,
                    coverage: Coverage::new(CoverageDegree::Sampled, reached, Vec::new())
                        .expect("a coverage"),
                    correspondence: Correspondence::Tested,
                    log_digest: Digest::of_bytes(result.as_bytes()),
                }));
                records.push(Record::Evidences(Evidences {
                    common: common(&format!("evidences-{}", check.name), &revision),
                    from: ResultRef::new(id(&result)),
                    to: CheckRef::new(id(&check_id)),
                }));
            }
        }
        Network::new(records).expect("a valid network")
    }
    /// The selected claims, by name without the `clm-` prefix, with their tiers, in order.
    fn tiers(selection: &Selection) -> Vec<(String, Tier)> {
        selection
            .claims
            .iter()
            .map(|selected| {
                (
                    selected
                        .claim
                        .as_str()
                        .trim_start_matches("clm-")
                        .to_owned(),
                    selected.tier,
                )
            })
            .collect()
    }

    /// The obligations asked, by name without the `obl-` prefix, in order.
    fn asked(selection: &Selection) -> Vec<String> {
        selection
            .obligations
            .iter()
            .map(|obligation| obligation.as_str().trim_start_matches("obl-").to_owned())
            .collect()
    }

    fn named(names: &[(&str, Tier)]) -> Vec<(String, Tier)> {
        names
            .iter()
            .map(|(name, tier)| ((*name).to_owned(), *tier))
            .collect()
    }

    // ---- Step 1: tiers -------------------------------------------------------------------------------------------------

    #[test]
    fn a_claim_on_a_changed_symbol_is_tier_one() {
        let changed = edited(&[ENQUEUE_TWICE]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[
                spec("enqueue", ENQUEUE, &[ENQUEUE]),
                spec("size", SIZE, &[SIZE]),
            ],
        );
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("enqueue", Tier::One)])
        );
    }

    #[test]
    fn a_check_that_reached_a_changed_symbol_is_tier_two() {
        let changed = edited(&[ENQUEUE_TWICE]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[spec("size", SIZE, &[SIZE, ENQUEUE])],
        );
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("size", Tier::Two)])
        );
    }

    #[test]
    fn a_class_with_a_changed_member_is_tier_one() {
        let changed = edited(&[ENQUEUE_TWICE]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[spec("class", CLASS, &[CLASS])],
        );
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("class", Tier::One)])
        );
    }

    #[test]
    fn a_class_with_an_added_member_is_tier_one() {
        let changed = edited(&[PEEK_ADDED]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[spec("class", CLASS, &[CLASS]), spec("size", SIZE, &[SIZE])],
        );
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("class", Tier::One)])
        );
    }

    #[test]
    fn a_class_with_a_removed_member_is_tier_one_and_a_claim_on_the_removed_member_is_left_out() {
        let changed = edited(&[SIZE_REMOVED]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[spec("class", CLASS, &[CLASS]), spec("size", SIZE, &[SIZE])],
        );
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("class", Tier::One)])
        );
    }

    #[test]
    fn a_removed_symbol_that_a_claim_reached_selects_the_claim_in_tier_one() {
        let changed = edited(&[HELPER_REMOVED]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[spec("enqueue", ENQUEUE, &[ENQUEUE, HELPER])],
        );
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("enqueue", Tier::One)])
        );
    }

    #[test]
    fn an_import_is_left_out_of_the_changed_symbols() {
        let base_init = "from .queue import helper\n";
        let changed = edited(&[HELPER_CHANGED]);
        let base = [
            ("waiting_queue/__init__.py", base_init),
            ("waiting_queue/queue.py", BASE_QUEUE),
            ("waiting_queue/other.py", OTHER),
        ];
        let changed_files = [
            ("waiting_queue/__init__.py", base_init),
            ("waiting_queue/queue.py", changed.as_str()),
            ("waiting_queue/other.py", OTHER),
        ];
        let scenario = Scenario::new(
            &base,
            &changed_files,
            &[
                spec("import", "waiting_queue.helper", &[]),
                spec("definition", HELPER, &[HELPER]),
            ],
        );
        assert!(
            scenario
                .change
                .symbols
                .iter()
                .any(|listed| listed.symbol.as_str() == "waiting_queue.helper"),
            "the import is listed as a change, so the test means something: {:?}",
            scenario.change.symbols
        );
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("definition", Tier::One)]),
            "the import's claim is not selected by the import"
        );
    }

    #[test]
    fn a_claim_whose_subject_no_longer_resolves_is_left_out() {
        let changed = edited(&[HELPER_REMOVED]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[spec("helper", HELPER, &[HELPER])],
        );
        assert!(tiers(&scenario.selection(40)).is_empty());
    }

    #[test]
    fn a_proposed_claim_is_left_out() {
        let changed = edited(&[ENQUEUE_TWICE]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[spec("enqueue", ENQUEUE, &[ENQUEUE]).proposed()],
        );
        assert!(tiers(&scenario.selection(40)).is_empty());
    }

    #[test]
    fn a_file_changed_only_in_a_comment_selects_nothing() {
        let changed = format!("# a note\n{BASE_QUEUE}");
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[
                spec("enqueue", ENQUEUE, &[ENQUEUE]),
                spec("class", CLASS, &[CLASS]),
            ],
        );
        assert!(tiers(&scenario.selection(40)).is_empty());
    }

    #[test]
    fn a_file_changed_only_outside_every_definition_selects_its_claims_in_tier_two() {
        let changed = edited(&[("\n\ndef helper", "\nSCALE = 2\n\n\ndef helper")]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[
                spec("enqueue", ENQUEUE, &[ENQUEUE]),
                spec("other", "waiting_queue.other.f", &["waiting_queue.other.f"]),
            ],
        );
        assert!(
            scenario.change.symbols.is_empty(),
            "no definition changed: {:?}",
            scenario.change.symbols
        );
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("enqueue", Tier::Two)])
        );
    }

    #[test]
    fn tier_one_comes_first_then_stated_before_inferred_then_identifier() {
        let changed = edited(&[ENQUEUE_TWICE]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[
                spec("zeta", ENQUEUE, &[ENQUEUE]),
                spec("alpha", ENQUEUE, &[ENQUEUE]).inferred(),
                spec("beta", ENQUEUE, &[ENQUEUE]),
                spec("size", SIZE, &[SIZE, ENQUEUE]),
            ],
        );
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[
                ("beta", Tier::One),
                ("zeta", Tier::One),
                ("alpha", Tier::One),
                ("size", Tier::Two),
            ])
        );
    }

    // ---- Step 1: obligations, the cap and the count not asked -----------------------------------------------------------

    #[test]
    fn the_obligations_are_asked_in_order_up_to_the_cap_and_the_rest_are_counted() {
        let changed = edited(&[ENQUEUE_TWICE]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[
                spec("zeta", ENQUEUE, &[ENQUEUE]),
                spec("alpha", ENQUEUE, &[ENQUEUE]).inferred(),
                spec("beta", ENQUEUE, &[ENQUEUE]),
                spec("size", SIZE, &[SIZE, ENQUEUE]),
            ],
        );
        let capped = scenario.selection(2);
        assert_eq!(asked(&capped), vec!["beta", "zeta"]);
        assert_eq!(capped.not_asked, 2);

        let all = scenario.selection(40);
        assert_eq!(asked(&all), vec!["beta", "zeta", "alpha", "size"]);
        assert_eq!(all.not_asked, 0);
    }

    #[test]
    fn an_obligation_that_already_has_a_passing_check_is_still_asked() {
        let changed = edited(&[ENQUEUE_TWICE]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[spec("enqueue", ENQUEUE, &[ENQUEUE])],
        );
        assert_eq!(asked(&scenario.selection(40)), vec!["enqueue"]);
    }

    // ---- Step 2: fill ---------------------------------------------------------------------------------------------------

    #[test]
    fn a_changed_function_method_or_class_without_a_claim_is_filled() {
        let changed = edited(&[ENQUEUE_TWICE, HELPER_CHANGED]);
        let scenario = Scenario::new(&package(BASE_QUEUE), &package(&changed), &[]);
        let filled = scenario.filled(40);
        assert_eq!(
            filled.symbols,
            vec![
                Symbol::new(ENQUEUE).expect("a symbol"),
                Symbol::new(HELPER).expect("a symbol")
            ]
        );
        assert!(!filled.skipped);
    }

    #[test]
    fn a_changed_symbol_with_a_claim_on_itself_or_on_its_class_is_not_filled() {
        let changed = edited(&[ENQUEUE_TWICE, SIZE_CHANGED, HELPER_CHANGED]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[
                spec("enqueue", ENQUEUE, &[ENQUEUE]),
                spec("class", CLASS, &[CLASS]),
            ],
        );
        let filled = scenario.filled(40);
        assert_eq!(
            filled.symbols,
            vec![Symbol::new(HELPER).expect("a symbol")],
            "enqueue has a claim on itself, size one on its class, helper none"
        );
    }

    #[test]
    fn private_added_and_removed_names_get_no_fill() {
        let changed = edited(&[ENQUEUE_TWICE, HIDDEN_CHANGED, PEEK_ADDED, HELPER_REMOVED]);
        let scenario = Scenario::new(&package(BASE_QUEUE), &package(&changed), &[]);
        let filled = scenario.filled(40);
        assert_eq!(
            filled.symbols,
            vec![Symbol::new(ENQUEUE).expect("a symbol")],
            "the private method, the added peek and the removed helper get none; {HIDDEN} is private"
        );
    }

    #[test]
    fn a_public_method_of_a_private_class_gets_no_fill() {
        let pool = "class _Pool:\n    def take(self):\n        return 1\n";
        let changed = "class _Pool:\n    def take(self):\n        return 2\n";
        let base = [package(BASE_QUEUE), vec![("waiting_queue/pool.py", pool)]].concat();
        let after = [
            package(BASE_QUEUE),
            vec![("waiting_queue/pool.py", changed)],
        ]
        .concat();
        let filled = Scenario::new(&base, &after, &[]).filled(40);
        assert_eq!(
            filled.symbols,
            Vec::<Symbol>::new(),
            "take is public, but waiting_queue.pool._Pool is private, so no check can name it"
        );
    }

    #[test]
    fn a_public_function_in_a_private_module_gets_no_fill() {
        let helpers = "def pick(items):\n    return items[0]\n";
        let changed = "def pick(items):\n    return items[1]\n";
        let base = [
            package(BASE_QUEUE),
            vec![("waiting_queue/_helpers.py", helpers)],
        ]
        .concat();
        let after = [
            package(BASE_QUEUE),
            vec![("waiting_queue/_helpers.py", changed)],
        ]
        .concat();
        let filled = Scenario::new(&base, &after, &[]).filled(40);
        assert_eq!(
            filled.symbols,
            Vec::<Symbol>::new(),
            "pick is public, but waiting_queue._helpers is a private module, so no check can name it"
        );
    }

    #[test]
    fn the_fill_is_skipped_when_the_tier_one_obligations_reach_the_cap_and_its_symbols_are_counted()
    {
        let changed = edited(&[ENQUEUE_TWICE, SIZE_CHANGED]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[
                spec("first", ENQUEUE, &[ENQUEUE]),
                spec("second", ENQUEUE, &[ENQUEUE]),
            ],
        );
        let at_cap = scenario.filled(2);
        assert!(
            at_cap.skipped,
            "two tier one obligations reach a cap of two"
        );
        assert_eq!(
            at_cap.symbols,
            vec![Symbol::new(SIZE).expect("a symbol")],
            "the symbols it would have filled are still named, so they can be counted"
        );

        let below_cap = scenario.filled(3);
        assert!(!below_cap.skipped);
        assert_eq!(below_cap.symbols, at_cap.symbols);
    }

    /// The package of the tests, with `extra` files beside its queue module, which the tests may change.
    fn with<'a>(extra: &[(&'static str, &'a str)]) -> Vec<(&'static str, &'a str)> {
        let mut files: Vec<(&'static str, &'a str)> = package(BASE_QUEUE);
        files.extend_from_slice(extra);
        files
    }

    fn symbols(names: &[&str]) -> Vec<Symbol> {
        names
            .iter()
            .map(|name| Symbol::new(name).expect("a symbol"))
            .collect()
    }

    /// The module `_impl`: a class with a constructor, a length, an `__eq__` and `put`, a function, and a private base with a
    /// public subclass. `_Hidden` is private and has no public subclass.
    const IMPL: &str = "class Queue:\n    def __init__(self):\n        self.items = []\n\n    def __len__(self):\n        return 0\n\n    def __eq__(self, other):\n        return True\n\n    def put(self, item):\n        self.items.append(item)\n\n\ndef run():\n    return 1\n\n\nclass _Base:\n    def go(self):\n        return 1\n\n\nclass Sub(_Base):\n    pass\n\n\nclass Oops(ValueError):\n    def __init__(self, message):\n        super().__init__(message)\n\n\nclass _Hidden:\n    def go(self):\n        return 3\n";

    /// A check whose body and witness make one call of `operation` with `args` and `observations`, and whose failing control
    /// makes the same call with another argument. A method's instance is made first, by the `constructor` step when there is
    /// one. The rest of the record is the fixture's.
    fn check_calling(
        constructor: Option<&str>,
        operation: &str,
        args: Value,
        observations: Value,
    ) -> Check {
        let text = include_str!("../../../contracts/tests/fixtures/waiting_queue.json");
        let values: Vec<Value> = serde_json::from_str(text).expect("the fixture");
        let mut value = values
            .into_iter()
            .find(|value| value["type"] == "check")
            .expect("a fixture check");
        let made: Vec<Value> = constructor
            .map(|name| json!({"call": {"operation": name, "args": [1]}, "expect": {"returns": null}, "observations": []}))
            .into_iter()
            .collect();
        let trace = |args: Value, observations: Value| {
            let call = json!({"call": {"operation": operation, "args": args}, "expect": {"returns": null}, "observations": observations});
            let mut steps = made.clone();
            steps.push(call);
            json!({ "steps": steps })
        };
        value["body"] = trace(args.clone(), observations.clone());
        value["failing_control"] = trace(json!([99]), observations.clone());
        value["witness"] = trace(args, observations);
        match Record::from_value(&value).expect("a check record") {
            Record::Check(check) => check,
            other => panic!("not a check: {other:?}"),
        }
    }

    #[test]
    fn a_name_is_nameable_exactly_when_the_trace_validator_accepts_a_check_that_names_it() {
        let files = [
            (
                "waiting_queue/__init__.py",
                "from ._impl import Queue, run, Sub\n",
            ),
            ("waiting_queue/_impl.py", IMPL),
            (
                "waiting_queue/_helpers.py",
                "def pick(items):\n    return items[0]\n",
            ),
            ("waiting_queue/__main__.py", "def main():\n    return 1\n"),
        ];
        let scenario = Scenario::new(&files, &files, &[]);
        let analysis = Analysis::new(&scenario.input()).expect("the analysis runs");
        let index =
            SymbolIndex::build(&scenario.change.changed, &[&Python]).expect("the index builds");
        // Each row: the definition, which is the claim's subject; whether a check can name it; and the check's constructor,
        // operation, arguments and observations. The operation is the public name a check would use. The validator's answer on
        // the subject must agree with the engine's answer.
        const QUEUE_INIT: &str = "waiting_queue.Queue.__init__";
        // The definition, whether a check can name it, the constructor, the operation, the arguments and the observations.
        type Row = (
            &'static str,
            bool,
            Option<&'static str>,
            &'static str,
            Value,
            Value,
        );
        let rows: [Row; 11] = [
            (
                "waiting_queue._impl.run",
                true,
                None,
                "waiting_queue.run",
                json!([]),
                json!([]),
            ),
            (
                "waiting_queue._impl.Queue.put",
                true,
                Some(QUEUE_INIT),
                "waiting_queue.Queue.put",
                json!(["a"]),
                json!([]),
            ),
            (
                "waiting_queue._impl.Queue.__init__",
                true,
                None,
                QUEUE_INIT,
                json!([1]),
                json!([]),
            ),
            (
                "waiting_queue._impl.Queue.__len__",
                true,
                None,
                QUEUE_INIT,
                json!([1]),
                json!([{"length": "waiting_queue.Queue", "value": 0}]),
            ),
            (
                "waiting_queue._impl.Queue",
                true,
                None,
                QUEUE_INIT,
                json!([1]),
                json!([]),
            ),
            (
                "waiting_queue._impl.Queue.__eq__",
                false,
                Some(QUEUE_INIT),
                "waiting_queue.Queue.__eq__",
                json!([1]),
                json!([]),
            ),
            (
                "waiting_queue._impl.Oops.__init__",
                false,
                None,
                "waiting_queue.Oops.__init__",
                json!([1]),
                json!([]),
            ),
            (
                "waiting_queue._impl._Base.go",
                true,
                Some("waiting_queue.Sub.__init__"),
                "waiting_queue.Sub.go",
                json!([]),
                json!([]),
            ),
            (
                "waiting_queue._impl._Hidden.go",
                false,
                None,
                "waiting_queue._impl._Hidden.go",
                json!([]),
                json!([]),
            ),
            (
                "waiting_queue._helpers.pick",
                false,
                None,
                "waiting_queue._helpers.pick",
                json!(["a"]),
                json!([]),
            ),
            (
                "waiting_queue.__main__.main",
                false,
                None,
                "waiting_queue.__main__.main",
                json!([]),
                json!([]),
            ),
        ];
        for (definition, expected, constructor, operation, args, observations) in rows {
            let subject = Symbol::new(definition).expect("a symbol");
            let check = check_calling(constructor, operation, args, observations);
            let verdict = check_rules(
                &index,
                "waiting_queue",
                &subject,
                &check,
                StubSearch::NotRequired,
            );
            assert_eq!(
                (analysis.nameable(&subject), verdict.is_ok()),
                (expected, expected),
                "{subject} by {operation}: the engine, then the validator says {verdict:?}"
            );
        }
    }

    #[test]
    fn a_changed_method_of_a_private_base_is_filled_through_a_public_subclass_but_one_with_none_is_not()
     {
        let init = "from ._impl import Sub\n";
        let base = with(&[
            ("waiting_queue/_impl.py", IMPL),
            ("waiting_queue/__init__.py", init),
        ]);
        let impl_changed = IMPL
            .replace(
                "        return 1\n\n\nclass Sub",
                "        return 2\n\n\nclass Sub",
            )
            .replace("        return 4\n", "        return 5\n");
        let changed = with(&[
            ("waiting_queue/_impl.py", impl_changed.as_str()),
            ("waiting_queue/__init__.py", init),
        ]);
        let scenario = Scenario::new(&base, &changed, &[]);
        assert_eq!(
            scenario.filled(40).symbols,
            symbols(&["waiting_queue._impl._Base.go"]),
            "_Base.go is named by Sub.go; _Hidden.go has no public name"
        );
    }

    #[test]
    fn a_changed_dunder_other_than_init_or_len_is_not_filled_and_a_module_named_main_is_not() {
        let bag = "class Bag:\n    def __init__(self):\n        self.n = 1\n\n    def __len__(self):\n        return 1\n\n    def __eq__(self, other):\n        return True\n";
        let bag_changed = bag
            .replace("self.n = 1", "self.n = 2")
            .replace("return 1\n", "return 2\n")
            .replace("return True", "return False");
        let base = with(&[
            ("waiting_queue/dunders.py", bag),
            ("waiting_queue/__main__.py", "def main():\n    return 1\n"),
        ]);
        let changed = with(&[
            ("waiting_queue/dunders.py", bag_changed.as_str()),
            ("waiting_queue/__main__.py", "def main():\n    return 2\n"),
        ]);
        let scenario = Scenario::new(&base, &changed, &[]);
        assert_eq!(
            scenario.filled(40).symbols,
            symbols(&[
                "waiting_queue.dunders.Bag.__init__",
                "waiting_queue.dunders.Bag.__len__"
            ]),
            "__eq__ and __main__ cannot be named; __init__ and __len__ can"
        );
    }

    #[test]
    fn a_change_nested_in_a_function_or_method_is_a_change_to_the_outermost_one() {
        let nested = "def deco(fn):\n    def wrapper(*args):\n        return fn(*args)\n    return wrapper\n\n\nclass Pool:\n    def put(self, item):\n        def inner(x):\n            return x\n        return inner(item)\n";
        let nested_changed = nested
            .replace(
                "        return fn(*args)\n",
                "        return fn(*args) + 0\n",
            )
            .replace("            return x\n", "            return x + 0\n");
        let base = with(&[("waiting_queue/nested.py", nested)]);
        let changed = with(&[("waiting_queue/nested.py", nested_changed.as_str())]);
        let scenario = Scenario::new(&base, &changed, &[]);
        assert_eq!(
            scenario.filled(40).symbols,
            symbols(&["waiting_queue.nested.Pool.put", "waiting_queue.nested.deco"]),
            "wrapper folds into deco, and inner into Pool.put"
        );
        let scenario = Scenario::new(
            &base,
            &changed,
            &[spec("deco", "waiting_queue.nested.deco", &[])],
        );
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("deco", Tier::One)]),
            "a claim on deco is selected by a change to wrapper"
        );
        assert_eq!(
            scenario.filled(40).symbols,
            symbols(&["waiting_queue.nested.Pool.put"])
        );
    }

    #[test]
    fn a_changed_symbol_outside_the_package_is_not_filled() {
        let base = with(&[("scripts/run.py", "def f():\n    return 1\n")]);
        let changed = with(&[("scripts/run.py", "def f():\n    return 2\n")]);
        let scenario = Scenario::new(&base, &changed, &[]);
        assert!(scenario.filled(40).symbols.is_empty());
    }

    #[test]
    fn a_constant_of_a_class_changed_selects_the_claims_on_its_members_in_tier_two() {
        let changed = edited(&[("    LIMIT = 3", "    LIMIT = 4")]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[spec("enqueue", ENQUEUE, &[]), spec("class", CLASS, &[])],
        );
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("class", Tier::One), ("enqueue", Tier::Two)]),
            "the class symbol is itself changed, so its claim is tier one; its member's claim is tier two"
        );
    }

    #[test]
    fn a_changed_private_helper_that_no_check_reached_selects_the_claims_in_its_file_in_tier_two() {
        let changed = edited(&[HIDDEN_CHANGED]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[spec("size", SIZE, &[])],
        );
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("size", Tier::Two)])
        );
    }

    #[test]
    fn a_changed_private_helper_that_a_check_reached_does_not_select_the_other_claims_in_its_file()
    {
        let changed = edited(&[HIDDEN_CHANGED]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[spec("enqueue", ENQUEUE, &[HIDDEN]), spec("size", SIZE, &[])],
        );
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("enqueue", Tier::Two)]),
            "the helper is reached, so its file's other claims are not selected by it"
        );
    }

    #[test]
    fn a_claim_with_no_obligation_does_not_stop_the_fill_of_its_symbol() {
        let changed = edited(&[ENQUEUE_TWICE]);
        let bare = Spec {
            obligations: Vec::new(),
            checks: Vec::new(),
            ..spec("enqueue", ENQUEUE, &[])
        };
        let scenario = Scenario::new(&package(BASE_QUEUE), &package(&changed), &[bare]);
        assert_eq!(scenario.filled(40).symbols, symbols(&[ENQUEUE]));
    }

    #[test]
    fn an_obligation_that_two_claims_derive_is_asked_once() {
        let changed = edited(&[ENQUEUE_TWICE]);
        let shared = |name: &'static str| Spec {
            obligations: vec!["shared"],
            checks: Vec::new(),
            ..spec(name, ENQUEUE, &[])
        };
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[shared("first"), shared("second")],
        );
        let selection = scenario.selection(40);
        assert_eq!(asked(&selection), vec!["shared".to_owned()]);
        assert_eq!(selection.not_asked, 0);
    }

    #[test]
    fn a_claim_is_selected_in_tier_two_by_a_second_check_of_its_obligation() {
        let changed = edited(&[SIZE_CHANGED]);
        let claim = Spec {
            obligations: vec!["o"],
            checks: vec![
                CheckSpec {
                    name: "first",
                    obligation: "o",
                    reached: Vec::new(),
                },
                CheckSpec {
                    name: "second",
                    obligation: "o",
                    reached: vec![SIZE],
                },
            ],
            ..spec("claim", ENQUEUE, &[])
        };
        let scenario = Scenario::new(&package(BASE_QUEUE), &package(&changed), &[claim]);
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("claim", Tier::Two)])
        );
    }

    #[test]
    fn a_claim_is_selected_in_tier_two_by_a_check_of_its_second_obligation() {
        let changed = edited(&[SIZE_CHANGED]);
        let claim = Spec {
            obligations: vec!["a", "b"],
            checks: vec![
                CheckSpec {
                    name: "first",
                    obligation: "a",
                    reached: Vec::new(),
                },
                CheckSpec {
                    name: "second",
                    obligation: "b",
                    reached: vec![SIZE],
                },
            ],
            ..spec("claim", ENQUEUE, &[])
        };
        let scenario = Scenario::new(&package(BASE_QUEUE), &package(&changed), &[claim]);
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("claim", Tier::Two)])
        );
    }

    #[test]
    fn tier_two_obligations_do_not_stop_the_fill() {
        let changed = edited(&[ENQUEUE_TWICE]);
        let scenario = Scenario::new(
            &package(BASE_QUEUE),
            &package(&changed),
            &[
                spec("first", SIZE, &[ENQUEUE]),
                spec("second", SIZE, &[ENQUEUE]),
            ],
        );
        let filled = scenario.filled(2);
        assert!(
            !filled.skipped,
            "two tier two obligations do not reach the cap in tier one"
        );
    }

    #[test]
    fn a_name_that_an_import_binds_and_a_definition_also_makes_is_changed() {
        let shadow = "from .other import helper\n\n\ndef helper():\n    return 1\n";
        let base = with(&[("waiting_queue/shadow.py", shadow)]);
        let changed = with(&[(
            "waiting_queue/shadow.py",
            "from .other import helper\n\n\ndef helper():\n    return 2\n",
        )]);
        let scenario = Scenario::new(&base, &changed, &[]);
        assert_eq!(
            scenario.filled(40).symbols,
            symbols(&["waiting_queue.shadow.helper"])
        );
    }

    #[test]
    fn an_import_added_by_the_change_is_not_a_changed_symbol() {
        let base = with(&[]);
        let queue = format!("from .other import added_name\n{BASE_QUEUE}");
        let other = format!("{OTHER}\n\ndef added_name():\n    return 1\n");
        let changed = [
            ("waiting_queue/__init__.py", ""),
            ("waiting_queue/queue.py", queue.as_str()),
            ("waiting_queue/other.py", other.as_str()),
        ];
        let scenario = Scenario::new(
            &base,
            &changed,
            &[spec("ghost", "waiting_queue.queue.added_name", &[])],
        );
        assert!(scenario.selection(40).claims.is_empty());
    }

    #[test]
    fn a_change_to_a_nested_class_member_is_a_change_to_the_outer_class() {
        let nest = "class Outer:\n    class Inner:\n        def m(self):\n            return 1\n";
        let base = with(&[("waiting_queue/nest.py", nest)]);
        let changed = with(&[(
            "waiting_queue/nest.py",
            "class Outer:\n    class Inner:\n        def m(self):\n            return 2\n",
        )]);
        let scenario = Scenario::new(
            &base,
            &changed,
            &[spec("outer", "waiting_queue.nest.Outer", &[])],
        );
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("outer", Tier::One)])
        );
    }

    #[test]
    fn a_symbol_listed_unknown_is_selected_as_changed_but_not_filled() {
        let base = package(BASE_QUEUE);
        let scenario_base = Scenario::new(&base, &base, &[spec("enqueue", ENQUEUE, &[])]);
        let mut scenario = scenario_base;
        scenario.change.symbols.push(SymbolChange {
            symbol: Symbol::new(ENQUEUE).expect("a symbol"),
            kind: SymbolChangeKind::Unknown,
            path: RelPath::new("waiting_queue/queue.py").expect("a path"),
            fault: None,
        });
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("enqueue", Tier::One)])
        );
        assert!(
            scenario.filled(40).symbols.is_empty(),
            "an unknown symbol is not a body change"
        );
    }

    #[test]
    fn a_module_level_constant_changed_is_not_filled() {
        let base = with(&[("waiting_queue/consts.py", "LIMIT = 3\n")]);
        let changed = with(&[("waiting_queue/consts.py", "LIMIT = 4\n")]);
        let scenario = Scenario::new(&base, &changed, &[]);
        assert!(scenario.filled(40).symbols.is_empty());
    }

    #[test]
    fn a_changed_constructor_of_an_exception_is_not_filled_and_selects_its_files_claims_in_tier_two()
     {
        let base = with(&[
            ("waiting_queue/_impl.py", IMPL),
            ("waiting_queue/__init__.py", "from ._impl import Oops\n"),
        ]);
        let impl_changed = IMPL.replace(
            "        super().__init__(message)\n",
            "        super().__init__(message + '!')\n",
        );
        let changed = with(&[
            ("waiting_queue/_impl.py", impl_changed.as_str()),
            ("waiting_queue/__init__.py", "from ._impl import Oops\n"),
        ]);
        let scenario = Scenario::new(
            &base,
            &changed,
            &[spec("sub", "waiting_queue._impl.Sub", &[])],
        );
        assert!(
            scenario.filled(40).symbols.is_empty(),
            "an exception's constructor cannot be named"
        );
        assert_eq!(tiers(&scenario.selection(40)), named(&[("sub", Tier::Two)]));
    }

    #[test]
    fn a_nested_symbol_added_or_removed_is_a_body_change_of_its_outer_function() {
        let nested = "def deco(fn):\n    def wrapper(*args):\n        return fn(*args)\n    return wrapper\n";
        let added = "def deco(fn):\n    def extra():\n        return 0\n    def wrapper(*args):\n        return fn(*args)\n    return wrapper\n";
        let removed = "def deco(fn):\n    return fn\n";
        for changed in [added, removed] {
            let base = with(&[("waiting_queue/nested.py", nested)]);
            let after = with(&[("waiting_queue/nested.py", changed)]);
            let scenario = Scenario::new(&base, &after, &[]);
            assert_eq!(
                scenario.filled(40).symbols,
                symbols(&["waiting_queue.nested.deco"]),
                "{changed:?}"
            );
            let claimed = Scenario::new(
                &base,
                &after,
                &[spec("deco", "waiting_queue.nested.deco", &[])],
            );
            assert_eq!(tiers(&claimed.selection(40)), named(&[("deco", Tier::One)]));
            assert!(
                claimed.filled(40).symbols.is_empty(),
                "deco has a claim, so it is not filled"
            );
        }
    }

    #[test]
    fn a_check_that_reached_a_nested_symbol_of_a_changed_function_reaches_the_function() {
        let nested = "def deco(fn):\n    def wrapper(*args):\n        return fn(*args)\n    return wrapper\n\n\nclass Pool:\n    def put(self, item):\n        return item\n";
        let changed = nested.replace(
            "        return fn(*args)\n",
            "        return fn(*args) + 0\n",
        );
        let base = with(&[("waiting_queue/nested.py", nested)]);
        let after = with(&[("waiting_queue/nested.py", changed.as_str())]);
        let scenario = Scenario::new(
            &base,
            &after,
            &[spec(
                "pool",
                "waiting_queue.nested.Pool",
                &["waiting_queue.nested.deco.wrapper"],
            )],
        );
        assert_eq!(
            tiers(&scenario.selection(40)),
            named(&[("pool", Tier::Two)]),
            "wrapper is nested in deco, so the check reached a change of deco"
        );
    }

    #[test]
    fn a_function_listed_unknown_with_no_claim_is_not_filled() {
        let base = package(BASE_QUEUE);
        let mut scenario = Scenario::new(&base, &base, &[]);
        scenario.change.symbols.push(SymbolChange {
            symbol: Symbol::new(ENQUEUE).expect("a symbol"),
            kind: SymbolChangeKind::Unknown,
            path: RelPath::new("waiting_queue/queue.py").expect("a path"),
            fault: None,
        });
        assert!(scenario.filled(40).symbols.is_empty());
    }

    #[test]
    fn a_changed_symbol_outside_the_package_selects_nothing_in_its_file() {
        let base = with(&[(
            "scripts/run.py",
            "def f():\n    return 1\n\n\ndef g():\n    return 2\n",
        )]);
        let changed = with(&[(
            "scripts/run.py",
            "def f():\n    return 3\n\n\ndef g():\n    return 2\n",
        )]);
        let scenario = Scenario::new(&base, &changed, &[spec("g", "scripts.run.g", &[])]);
        assert!(
            scenario.selection(40).claims.is_empty(),
            "f is outside the package, so no check of the package could name it, and it selects nothing"
        );
    }
}
