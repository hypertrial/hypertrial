//! The selection of new checks in `revise` (O95): step 1, which claims a change selects and which obligations are asked for
//! them, and step 2, which changed symbols would get inferred claims from the base.
//!
//! Both steps are pure. They read the base network, the classification of the change and the two snapshots, and they
//! write nothing, call nothing and keep nothing. Nothing in `revise` calls them yet, so their outputs are not reported.

use super::error::ReviseError;
use crate::validate::contract::is_public_name;
use hypertrial_contracts::{
    Basis, CheckResult, Claim, ClaimStatus, Network, Record, RecordId, RelPath, Symbol,
};
use hypertrial_repository::{
    BindingRole, Change, Definition, Language, Resolution, Snapshot, SymbolChangeKind, SymbolIndex,
    SymbolKind, code_changed_outside_definitions,
};
use std::collections::{BTreeMap, BTreeSet};

/// The tier of a selected claim (O95, step 1). Tier one comes first.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "step 1 and step 2 are not called by revise yet (O95)"
    )
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Tier {
    /// The claim's subject is changed, or is a class with a changed, added or removed member, or a check of the claim
    /// reached a removed symbol.
    One,
    /// A check of the claim reached a changed symbol, or the claim's subject is in a file whose code changed outside every
    /// definition.
    Two,
}

/// A claim the change selects, with its tier.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "step 1 and step 2 are not called by revise yet (O95)"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Selected {
    /// The claim.
    pub(crate) claim: RecordId,
    /// Its tier.
    pub(crate) tier: Tier,
}

/// What step 1 selects.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "step 1 and step 2 are not called by revise yet (O95)"
    )
)]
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
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "step 1 and step 2 are not called by revise yet (O95)"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fill {
    /// The symbols step 2 gives inferred claims to, in name order. When `skipped` is true, these are the symbols it would have
    /// filled, which are counted and not filled.
    pub(crate) symbols: Vec<Symbol>,
    /// Whether step 2 is skipped: the obligations of the tier one claims already reach the cap.
    pub(crate) skipped: bool,
}

/// What both steps read: the base network, the classification of the change, the two snapshots and the target's
/// languages.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "step 1 and step 2 are not called by revise yet (O95)"
    )
)]
pub(crate) struct Input<'a> {
    /// The base network.
    pub(crate) network: &'a Network,
    /// The base snapshot.
    pub(crate) base: &'a Snapshot,
    /// The classification of the change from the base to its changed snapshot.
    pub(crate) change: &'a Change,
    /// The languages of the target.
    pub(crate) languages: &'a [&'a dyn Language],
}

/// Step 1 (O95): the claims the change selects, and the obligations to ask for them up to `cap`.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "step 1 and step 2 are not called by revise yet (O95)"
    )
)]
pub(crate) fn select(input: &Input<'_>, cap: usize) -> Result<Selection, ReviseError> {
    Ok(Analysis::new(input)?.select(cap))
}

/// Step 2 (O95): the changed symbols that would get inferred claims from the base, and whether the step is skipped because
/// the tier one obligations of `selection` already reach `cap`.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "step 1 and step 2 are not called by revise yet (O95)"
    )
)]
pub(crate) fn fill(
    input: &Input<'_>,
    selection: &Selection,
    cap: usize,
) -> Result<Fill, ReviseError> {
    let analysis = Analysis::new(input)?;
    let mut tier_one: BTreeSet<&RecordId> = BTreeSet::new();
    for selected in selection.claims.iter().filter(|s| s.tier == Tier::One) {
        if let Some(obligations) = analysis.obligations.get(&selected.claim) {
            tier_one.extend(obligations.iter().copied());
        }
    }
    let skipped = tier_one.len() >= cap;
    let claimed: BTreeSet<&Symbol> = analysis
        .claims
        .values()
        .map(|claim| claim.subject())
        .collect();
    let mut symbols = Vec::new();
    for (symbol, kinds) in &analysis.changes {
        // A changed symbol is one whose every listing is a body change. Added, removed and unknown ones get no claim.
        if kinds.len() != 1 || !kinds.contains(&SymbolChangeKind::BodyChanged) {
            continue;
        }
        if is_private(symbol) {
            continue;
        }
        let Some(definition) = analysis.resolved(symbol) else {
            continue;
        };
        if !matches!(
            definition.kind,
            SymbolKind::Function | SymbolKind::Method | SymbolKind::Class
        ) {
            continue;
        }
        if claimed.contains(symbol) {
            continue;
        }
        if let Some(class) = analysis.class_of(symbol)
            && claimed.contains(&class)
        {
            continue;
        }
        symbols.push(symbol.clone());
    }
    Ok(Fill { symbols, skipped })
}

/// A name is private when any part of it below the package is not a public name, as the trace validator reads operation
/// names (`validate/contract.rs`, `is_public_name`), except a dunder part such as `__init__`. A check cannot name such a
/// symbol, so its claims could never be checked.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "step 1 and step 2 are not called by revise yet (O95)"
    )
)]
fn is_private(symbol: &Symbol) -> bool {
    symbol.as_str().split('.').skip(1).any(|part| {
        let dunder = part.len() > 4 && part.starts_with("__") && part.ends_with("__");
        !dunder && !is_public_name(part)
    })
}

/// What both steps need from the inputs, each read once.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "step 1 and step 2 are not called by revise yet (O95)"
    )
)]
struct Analysis<'a> {
    /// The claims of the base network, by identifier.
    claims: BTreeMap<&'a RecordId, &'a Claim>,
    /// The obligations each claim derives, in identifier order.
    obligations: BTreeMap<&'a RecordId, BTreeSet<&'a RecordId>>,
    /// The checks that discharge each obligation.
    checks: BTreeMap<&'a RecordId, BTreeSet<&'a RecordId>>,
    /// The results that evidence each check, in identifier order.
    results: BTreeMap<&'a RecordId, Vec<&'a CheckResult>>,
    /// Each changed symbol, with the kinds the classification lists it with. Imports are left out.
    changes: BTreeMap<Symbol, BTreeSet<SymbolChangeKind>>,
    /// The symbols of the changed snapshot, which resolve against it.
    index: SymbolIndex,
    /// The code files whose code changed outside every definition.
    outside: BTreeSet<RelPath>,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "step 1 and step 2 are not called by revise yet (O95)"
    )
)]
impl<'a> Analysis<'a> {
    fn new(input: &Input<'a>) -> Result<Self, ReviseError> {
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
        let mut changes: BTreeMap<Symbol, BTreeSet<SymbolChangeKind>> = BTreeMap::new();
        for listed in &input.change.symbols {
            if !imports.contains(&listed.symbol) {
                changes
                    .entry(listed.symbol.clone())
                    .or_default()
                    .insert(listed.kind);
            }
        }
        let outside: BTreeSet<RelPath> =
            code_changed_outside_definitions(input.base, &input.change.changed, input.languages)?
                .into_iter()
                .collect();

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
        Ok(Self {
            claims,
            obligations,
            checks,
            results,
            changes,
            index,
            outside,
        })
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

    /// Whether the classification lists `symbol` with `kind`.
    fn lists(&self, symbol: &Symbol, kind: SymbolChangeKind) -> bool {
        self.changes
            .get(symbol)
            .is_some_and(|kinds| kinds.contains(&kind))
    }

    /// The symbols the checks of `claim` reached in the base network: those of every result that evidences a check that
    /// discharges one of the claim's obligations.
    fn reached(&self, claim: &RecordId) -> BTreeSet<&'a Symbol> {
        let mut reached = BTreeSet::new();
        for &obligation in self.obligations.get(claim).into_iter().flatten() {
            for &check in self.checks.get(obligation).into_iter().flatten() {
                for &result in self.results.get(check).into_iter().flatten() {
                    reached.extend(result.coverage.reached());
                }
            }
        }
        reached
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
            .any(|symbol| self.changes.contains_key(*symbol));
        if changed_reached || self.outside.contains(&definition.path) {
            return Some(Tier::Two);
        }
        None
    }

    fn select(&self, cap: usize) -> Selection {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use hypertrial_contracts::{
        Artifact, CheckRef, ClaimRef, Common, Correspondence, Coverage, CoverageDegree, Derives,
        Digest, Discharges, Evidences, Method, Obligation, ObligationRef, Provenance, ResultRef,
        Revision, RunOutcome, Statement, Text,
    };
    use hypertrial_repository::{ChangeSource, Python, apply_change};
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

    /// One claim, the obligation it derives, a check that discharges that obligation, and a passing result that reached the
    /// symbols named. The claim is `clm-<name>`.
    struct Spec {
        name: &'static str,
        subject: &'static str,
        basis: Basis,
        status: ClaimStatus,
        reached: Vec<&'static str>,
    }

    fn spec(name: &'static str, subject: &'static str, reached: &[&'static str]) -> Spec {
        Spec {
            name,
            subject,
            basis: Basis::Stated,
            status: ClaimStatus::Observed,
            reached: reached.to_vec(),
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
                network: &self.network,
                base: &self.base,
                change: &self.change,
                languages: &self.languages,
            }
        }

        fn selection(&self, cap: usize) -> Selection {
            select(&self.input(), cap).expect("the selection runs")
        }

        fn filled(&self, cap: usize) -> Fill {
            let selection = self.selection(cap);
            fill(&self.input(), &selection, cap).expect("the fill runs")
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
        for spec in specs {
            let claim = format!("clm-{}", spec.name);
            let obligation = format!("obl-{}", spec.name);
            let check = format!("chk-{}", spec.name);
            let result = format!("res-{}", spec.name);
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
            records.push(Record::Obligation(Obligation::new(
                common(&obligation, &revision),
                statement(spec.subject),
            )));
            records.push(Record::Derives(Derives {
                common: common(&format!("derives-{}", spec.name), &revision),
                from: ClaimRef::new(id(&claim)),
                to: ObligationRef::new(id(&obligation)),
            }));
            records.push(check_record(&check, &revision));
            records.push(Record::Discharges(Discharges {
                common: common(&format!("discharges-{}", spec.name), &revision),
                from: CheckRef::new(id(&check)),
                to: ObligationRef::new(id(&obligation)),
            }));
            let mut reached: Vec<Symbol> = spec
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
                common: common(&format!("evidences-{}", spec.name), &revision),
                from: ResultRef::new(id(&result)),
                to: CheckRef::new(id(&check)),
            }));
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
}
