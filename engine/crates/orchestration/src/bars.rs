//! The engine-side quantities that the pass bars of `docs/v2-prototype.md` need (section 4 of `docs/v2-orchestration.md`),
//! computed from engine reports. Each function reads one report and counts or compares what it holds. None of them decides
//! a bar: the external driver holds the answer key, combines the quantities over its runs (for example two of three runs,
//! or a pooled percentage) and compares them. No verdict is minted here.
//!
//! The readings that are not the only possible ones are the stricter ones, and each is named where it is made. They are
//! open decisions for the owner (O57 and O58 in `docs/v2-orchestration.md`).

use crate::build::{InconclusiveReason, Suspected};
use crate::report::EngineReport;
use crate::revise::{FindingEntry, ReviseReport};
use hypertrial_contracts::{Cost, RecordId};
use serde_json::Value;
use std::collections::BTreeMap;

/// How many claims of the base network carried over to a revision, and which did not.
///
/// The no-op bar is `carried == previous`. The pooled bar sums `carried` and `previous` over the changes it pools, and
/// asks for at least 90% of the sum, with every orphan listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityCount {
    /// The claims of the base network.
    pub previous: usize,
    /// The claims that carried over with a correct `succeeds` edge.
    pub carried: usize,
    /// The orphans, which are listed. A change is judged on its orphans as well as on its count.
    pub orphans: Vec<RecordId>,
    /// The claims absent from the new network with no orphan reason.
    pub removed: Vec<RecordId>,
}

impl IdentityCount {
    /// Whether every claim of the base carried over, which is the no-op bar. Vacuous when the base has no claims: then this
    /// is `false`, so a caller cannot pass the bar on an empty base. Read `previous` to tell the two apart.
    pub fn carries_all(&self) -> bool {
        self.previous > 0 && self.carried == self.previous
    }
}

/// The identity of a revise: the claims it carried, and its orphans.
pub fn identity(report: &ReviseReport) -> IdentityCount {
    IdentityCount {
        previous: report.identity.previous.len(),
        carried: report.identity.carried.len(),
        orphans: report
            .identity
            .orphans
            .iter()
            .map(|orphan| orphan.claim.clone())
            .collect(),
        removed: report.identity.removed.clone(),
    }
}

/// What checking a change cost: the checks the runner was asked to run, the checks that did not run, and the model spend.
///
/// The recheck bar is the median of `model_cost` over the changes, against the one-shot read on the same change. The
/// median is the driver's. The model spend of a revise is zero, because the loop makes no model call (decision 7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecheckCount {
    /// How many times the check runner was asked to run a check.
    pub check_runs: usize,
    /// How many checks did not produce a result.
    pub check_errors: usize,
    /// What the model calls of the revise cost.
    pub model_cost: Cost,
}

/// The recheck quantities of a revise.
pub fn recheck(report: &ReviseReport) -> RecheckCount {
    RecheckCount {
        check_runs: report.check_runs,
        check_errors: report.check_errors.len(),
        model_cost: report.model_cost,
    }
}

/// The findings of a revise, counted by kind and listed by the claim each names.
///
/// The false-findings bar counts `total` on the healthy and sound changes. The detection bar looks for a finding on the
/// claim a seeded defect breaks, so `claims` lists each claim with a finding, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingCounts {
    /// The number of findings of each kind, by its name (`behavior_changed`, `step_changed`).
    pub by_kind: BTreeMap<&'static str, usize>,
    /// The claim of each finding, in the order the report gives them.
    pub claims: Vec<RecordId>,
}

impl FindingCounts {
    /// The number of findings, of every kind.
    pub fn total(&self) -> usize {
        self.by_kind.values().sum()
    }
}

/// The findings of a revise.
pub fn findings(report: &ReviseReport) -> FindingCounts {
    let mut by_kind = BTreeMap::new();
    let mut claims = Vec::new();
    for finding in &report.findings {
        let (kind, claim) = match finding {
            FindingEntry::BehaviorChanged { claim, .. } => ("behavior_changed", Some(claim)),
            FindingEntry::StepChanged { .. } => ("step_changed", None),
        };
        *by_kind.entry(kind).or_insert(0) += 1;
        // A `step_changed` finding names no claim, so it adds none (O108).
        claims.extend(claim.cloned());
    }
    FindingCounts { by_kind, claims }
}

/// The search for useless implementations, as the Gaps bar reads it.
///
/// The bar asks, on the empty-requirement case, that a survivor is a proposed missing claim in two of three runs, and that
/// each of the five degenerate implementations is reported per claim as `fails` or `survives`.
///
/// Stricter reading (open decision O57): a verdict that is not `fails` or `survives` is not evaluated, and that includes
/// `inconclusive` and `no_obligation`. A search that did not run (off, or skipped for its cap) evaluates nothing. The
/// bar's "each of the five" is checked by the driver from `implementations`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GapCount {
    /// Whether the search ran at all.
    pub searched: bool,
    /// Every verdict the search gave, one per implementation and claim.
    pub verdicts: usize,
    /// The verdicts `fails`.
    pub fails: usize,
    /// The verdicts `survives`.
    pub survives: usize,
    /// The verdicts that are not evaluated: any other verdict, and every verdict of a search that did not run.
    pub not_evaluated: usize,
    /// The survivors the V2-004 gate raises.
    pub survivors: usize,
    /// The survivors that have a proposed missing claim.
    pub survivors_with_proposal: usize,
    /// The implementations that appear in the verdicts, sorted, without repeats.
    pub implementations: Vec<String>,
    /// The reasons given for verdicts that are not evaluated, each reason counted once per verdict.
    pub not_evaluated_reasons: BTreeMap<&'static str, usize>,
}

impl GapCount {
    /// Whether every verdict is evaluated, which the Gaps bar needs (open decision O57).
    pub fn all_evaluated(&self) -> bool {
        self.searched && self.verdicts > 0 && self.not_evaluated == 0
    }
}

/// The Gaps quantities of a build.
pub fn gaps(report: &EngineReport) -> GapCount {
    let search = report.search.as_ref();
    let searched = search
        .and_then(|search| search.status)
        .is_some_and(|status| matches!(status, crate::build::SearchStatus::Ran { .. }));
    let mut count = GapCount {
        searched,
        verdicts: 0,
        fails: 0,
        survives: 0,
        not_evaluated: 0,
        survivors: 0,
        survivors_with_proposal: 0,
        implementations: Vec::new(),
        not_evaluated_reasons: BTreeMap::new(),
    };
    let mut implementations = Vec::new();
    for entry in search
        .map(|search| search.outcomes.as_slice())
        .unwrap_or(&[])
    {
        count.verdicts += 1;
        implementations.push(entry.implementation.clone());
        match (searched, entry.verdict.as_str()) {
            (true, "fails") => count.fails += 1,
            (true, "survives") => count.survives += 1,
            _ => {
                count.not_evaluated += 1;
                if !searched {
                    *count
                        .not_evaluated_reasons
                        .entry("search_not_run")
                        .or_insert(0) += 1;
                }
                for reason in &entry.reasons {
                    *count
                        .not_evaluated_reasons
                        .entry(reason_name(*reason))
                        .or_insert(0) += 1;
                }
            }
        }
    }
    implementations.sort();
    implementations.dedup();
    count.implementations = implementations;
    count.survivors = search.map_or(0, |search| search.survivors.len());
    count.survivors_with_proposal = report.gaps.iter().filter(|gap| has_proposal(gap)).count();
    count
}

/// Whether a gap entry names at least one proposed missing claim.
fn has_proposal(gap: &Value) -> bool {
    gap.get("proposed")
        .and_then(Value::as_array)
        .is_some_and(|proposed| !proposed.is_empty())
}

/// The name of an inconclusive reason, as the report writes it.
fn reason_name(reason: InconclusiveReason) -> &'static str {
    match reason {
        InconclusiveReason::NoCheck => "no_check",
        InconclusiveReason::NormalNotCounting => "normal_not_counting",
        InconclusiveReason::NotSearched => "not_searched",
        InconclusiveReason::NotReached => "not_reached",
        InconclusiveReason::NotApplicable => "not_applicable",
        InconclusiveReason::RunnerError => "runner_error",
        InconclusiveReason::HeldByGate => "held_by_gate",
        InconclusiveReason::CannotBeSearched => "cannot_be_searched",
    }
}

/// Whether one Sources Disagree question names both documents the driver's answer key gives.
///
/// Stricter reading (open decision O58): the question's sources must be exactly those two documents, not merely include
/// them. The question is one of the build's suspected items (`suspected[]`), because decision has no finding kind for
/// Sources Disagree (O3, O36).
pub fn names_both_sources(report: &EngineReport, first: &str, second: &str) -> bool {
    first != second
        && report
            .suspected
            .iter()
            .any(|question: &Suspected| sources_are(question, first, second))
}

/// Whether a suspected item's sources are exactly the two named paths, in either order. The two paths must differ: a
/// question about one document is not a pair, and it does not match a request for (A, A).
fn sources_are(question: &Suspected, first: &str, second: &str) -> bool {
    let mut sources: Vec<&str> = question.sources.iter().map(String::as_str).collect();
    sources.sort_unstable();
    sources.dedup();
    let mut named = vec![first, second];
    named.sort_unstable();
    sources == named
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::{SearchEntry, SearchReport, SearchStatus, StageStatus, Survivor};
    use crate::report::{EngineReport, FORMAT, LIMITS};
    use hypertrial_contracts::{Cost, Revision};

    fn id(text: &str) -> RecordId {
        RecordId::new(text).expect("id")
    }

    fn revise_report() -> ReviseReport {
        ReviseReport {
            suspected: Vec::new(),
            base: Revision::new(&"a".repeat(40)).expect("revision"),
            revision: Revision::new(&"b".repeat(40)).expect("revision"),
            network: hypertrial_contracts::Digest::of_bytes(b"network"),
            environment: None,
            identity: crate::revise::Identity {
                previous: vec![id("clm-0001"), id("clm-0002"), id("clm-0003")],
                carried: vec![id("clm-0001"), id("clm-0002")],
                orphans: vec![crate::revise::OrphanEntry {
                    claim: id("clm-0003"),
                    subject: hypertrial_contracts::Symbol::new("pkg.f").expect("symbol"),
                    reasons: Vec::new(),
                    behavior_changed: Vec::new(),
                    check_errors: Vec::new(),
                }],
                removed: Vec::new(),
            },
            findings: vec![FindingEntry::BehaviorChanged {
                added_claim: false,
                claim: id("clm-0002"),
                sentence: "pkg.f: when the queue is full, enqueue rejects the item.".to_owned(),
                checks: vec![id("chk-0002")],
                obligations: vec![
                    "Obligation for pkg.f: when the queue is full, the item is rejected."
                        .to_owned(),
                ],
            }],
            unchecked: Vec::new(),
            gaps: Vec::new(),
            check_runs: 2,
            check_errors: Vec::new(),
            model_cost: Cost::from_micro_dollars(0),
            already_applied: false,
            missing_sources: Vec::new(),
            downgraded: Vec::new(),
            base_faults: Vec::new(),
            changed_faults: Vec::new(),
            new_checks: None,
        }
    }

    fn verdict(implementation: &str, claim: &str, verdict: &str) -> SearchEntry {
        SearchEntry {
            implementation: implementation.to_owned(),
            claim: id(claim),
            verdict: verdict.to_owned(),
            failing: Vec::new(),
            unchecked: Vec::new(),
            reasons: Vec::new(),
        }
    }

    fn build_report(status: Option<SearchStatus>, outcomes: Vec<SearchEntry>) -> EngineReport {
        EngineReport {
            format: FORMAT,
            run: None,
            revision: Revision::new(&"c".repeat(40)).expect("revision"),
            network: None,
            environment: None,
            spent_usd: Cost::from_micro_dollars(0),
            findings: Vec::new(),
            unchecked: Vec::new(),
            missing_sources: Vec::new(),
            suspected: Vec::new(),
            sources_cut_off: Vec::new(),
            identity: None,
            search: Some(SearchReport {
                status,
                formula: String::new(),
                outcomes,
                survivors: Vec::new(),
                cap: Some(10),
                object: None,
            }),
            missing_claims: Some(StageStatus::Ran),
            sources_disagree: Some(StageStatus::Ran),
            gaps: Vec::new(),
            error: None,
            limits: LIMITS,
            new_checks: None,
        }
    }

    #[test]
    fn cannot_be_searched_has_its_report_name() {
        assert_eq!(
            reason_name(InconclusiveReason::CannotBeSearched),
            "cannot_be_searched"
        );
    }

    #[test]
    fn identity_counts_the_carried_claims_and_lists_the_orphans() {
        let count = identity(&revise_report());
        assert_eq!((count.previous, count.carried), (3, 2));
        assert!(!count.carries_all());
        assert_eq!(count.orphans, vec![id("clm-0003")]);
        assert!(
            identity(&ReviseReport {
                identity: crate::revise::Identity {
                    previous: vec![id("clm-0001")],
                    carried: vec![id("clm-0001")],
                    orphans: Vec::new(),
                    removed: Vec::new(),
                },
                ..revise_report()
            })
            .carries_all()
        );
    }

    #[test]
    fn recheck_reports_the_runs_errors_and_model_cost_of_a_revise() {
        let count = recheck(&revise_report());
        assert_eq!(count.check_runs, 2);
        assert_eq!(count.check_errors, 0);
        assert_eq!(count.model_cost, Cost::from_micro_dollars(0));
    }

    #[test]
    fn findings_are_counted_by_kind_and_listed_by_claim() {
        let counts = findings(&revise_report());
        assert_eq!(counts.total(), 1);
        assert_eq!(counts.by_kind.get("behavior_changed"), Some(&1));
        assert_eq!(counts.claims, vec![id("clm-0002")]);
        let none = findings(&ReviseReport {
            findings: Vec::new(),
            ..revise_report()
        });
        assert_eq!(none.total(), 0);
    }

    #[test]
    fn a_step_changed_is_counted_under_its_own_name_and_names_no_claim() {
        let step = FindingEntry::StepChanged {
            operation: "WaitingQueue.__init__".to_owned(),
            change: "raised".to_owned(),
            exception: Some("ValueError".to_owned()),
            check: id("chk-0002"),
            steps: Vec::new(),
            expected: serde_json::json!({}),
            got: serde_json::json!({}),
            added_claim: false,
        };
        let counts = findings(&ReviseReport {
            findings: vec![step],
            ..revise_report()
        });
        assert_eq!(counts.total(), 1);
        assert_eq!(counts.by_kind.get("step_changed"), Some(&1));
        assert!(counts.claims.is_empty(), "{:?}", counts.claims);
    }

    #[test]
    fn a_report_with_no_blocked_check_keeps_its_bytes_and_an_unchecked_entry_is_listed() {
        let report = revise_report();
        let value = serde_json::to_value(&report).expect("the report");
        assert!(value.get("unchecked").is_none(), "{value}");
        let blocked = ReviseReport {
            unchecked: vec![crate::revise::UncheckedEntry {
                claim: id("clm-0002"),
                sentence: "s".to_owned(),
                checks: vec![id("chk-0002")],
                obligations: vec!["o".to_owned()],
                operation: "WaitingQueue.__init__".to_owned(),
                change: "raised".to_owned(),
                exception: Some("ValueError".to_owned()),
                added_claim: false,
            }],
            ..revise_report()
        };
        let value = serde_json::to_value(&blocked).expect("the report");
        assert_eq!(value["unchecked"][0]["change"], "raised");
        assert_eq!(findings(&blocked).total(), 1);
    }

    #[test]
    fn a_search_that_ran_counts_fails_and_survives_and_leaves_the_rest_not_evaluated() {
        let report = build_report(
            Some(SearchStatus::Ran { runs: 4 }),
            vec![
                verdict("empty@pkg.f", "clm-0001", "survives"),
                verdict("constant@pkg.f", "clm-0001", "fails"),
                SearchEntry {
                    reasons: vec![InconclusiveReason::HeldByGate],
                    ..verdict("identity@pkg.f", "clm-0001", "inconclusive")
                },
            ],
        );
        let count = gaps(&report);
        assert!(count.searched);
        assert_eq!((count.verdicts, count.fails, count.survives), (3, 1, 1));
        assert_eq!(count.not_evaluated, 1);
        assert_eq!(count.not_evaluated_reasons.get("held_by_gate"), Some(&1));
        assert!(!count.all_evaluated());
        assert_eq!(
            count.implementations,
            ["constant@pkg.f", "empty@pkg.f", "identity@pkg.f"]
        );
    }

    #[test]
    fn a_search_that_did_not_run_evaluates_nothing() {
        let report = build_report(
            Some(SearchStatus::Off),
            vec![verdict("empty@pkg.f", "clm-0001", "fails")],
        );
        let count = gaps(&report);
        assert!(!count.searched);
        assert_eq!(
            count.fails, 0,
            "a verdict of a search that did not run is not counted"
        );
        assert_eq!(count.not_evaluated, 1);
        assert!(!count.all_evaluated());
    }

    #[test]
    fn a_proposal_on_a_survivor_is_counted_from_the_gap_entries() {
        let mut report = build_report(
            Some(SearchStatus::Ran { runs: 1 }),
            vec![verdict("empty@pkg.f", "clm-0001", "survives")],
        );
        report.search.as_mut().expect("search").survivors = vec![Survivor {
            claim: id("clm-0001"),
            implementation: "empty@pkg.f".to_owned(),
        }];
        report.gaps = vec![serde_json::json!({
            "claim": "clm-0001",
            "implementation": "empty@pkg.f",
            "proposed": ["clm-0004"],
        })];
        let count = gaps(&report);
        assert_eq!((count.survivors, count.survivors_with_proposal), (1, 1));
        assert!(count.all_evaluated());
    }

    #[test]
    fn sources_disagree_names_both_documents_only_when_they_are_exactly_the_sources() {
        let question = |sources: &[&str]| Suspected {
            question: "do the documents agree?".to_owned(),
            claims: Vec::new(),
            sources: sources.iter().map(|s| (*s).to_owned()).collect(),
            reasons: Vec::new(),
        };
        let mut report = build_report(Some(SearchStatus::Off), Vec::new());
        report.suspected = vec![question(&["README.md", "CHANGELOG.md"])];
        assert!(names_both_sources(&report, "CHANGELOG.md", "README.md"));
        assert!(!names_both_sources(&report, "README.md", "docs/design.md"));
        report.suspected = vec![question(&["README.md", "CHANGELOG.md", "docs/design.md"])];
        assert!(
            !names_both_sources(&report, "README.md", "CHANGELOG.md"),
            "a third source is not the two named documents"
        );
    }

    #[test]
    fn one_document_does_not_match_a_pair_of_the_same_name() {
        let mut report = build_report(Some(SearchStatus::Off), Vec::new());
        report.suspected = vec![Suspected {
            question: "do the documents agree?".to_owned(),
            claims: Vec::new(),
            sources: vec!["README.md".to_owned()],
            reasons: Vec::new(),
        }];
        assert!(!names_both_sources(&report, "README.md", "README.md"));
        assert!(!names_both_sources(&report, "README.md", "CHANGELOG.md"));
    }

    #[test]
    fn an_empty_base_passes_no_identity_bar() {
        let count = identity(&ReviseReport {
            identity: crate::revise::Identity {
                previous: Vec::new(),
                carried: Vec::new(),
                orphans: Vec::new(),
                removed: Vec::new(),
            },
            ..revise_report()
        });
        assert_eq!(count.previous, 0);
        assert!(!count.carries_all(), "a vacuous base is not a pass");
    }
}
