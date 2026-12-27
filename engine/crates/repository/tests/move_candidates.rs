//! Read-only Python move proposals use complete source files and indexes.
mod common;
use common::snapshot_of;
use hypertrial_contracts::Symbol;
use hypertrial_repository::{MoveReport, MoveStatus, python_move_candidates};

const FILE: &str = "from .dep import VALUE\n\ndef run():\n    return VALUE\n";
fn run(old: &[(&str, &str)], new: &[(&str, &str)], names: &[&str]) -> MoveReport {
    let (_a, parent) = snapshot_of(old);
    let (_b, current) = snapshot_of(new);
    let old_digest = parent.digest();
    let new_digest = current.digest();
    let names: Vec<_> = names.iter().map(|n| Symbol::new(n).unwrap()).collect();
    let report = python_move_candidates(&parent, &current, &names).unwrap();
    assert_eq!((report.parent, report.current), (old_digest, new_digest));
    assert!(!report.semantic_equivalence_established && !report.approval_carried);
    assert_eq!(parent.digest(), old_digest);
    assert_eq!(current.digest(), new_digest);
    report
}

#[test]
fn unique_file_move_is_only_a_candidate_and_surrounding_changes_are_visible() {
    let old = [("a/old.py", FILE), ("a/dep.py", "VALUE = 1\n")];
    let new = [("b/new.py", FILE), ("a/dep.py", "VALUE = 2\n")];
    let report = run(&old, &new, &["a.old.run"]);
    let e = &report.entries[0];
    assert_eq!(e.status, MoveStatus::Candidate);
    assert_eq!(
        e.previous_definition.as_ref().unwrap().path.as_str(),
        "a/old.py"
    );
    assert_eq!(e.candidates[0].symbol.as_str(), "b.new.run");
    assert_eq!(e.context_manifest_changed, Some(true));
    assert_eq!(
        e.context_changed_paths
            .as_ref()
            .unwrap()
            .iter()
            .map(|p| p.as_str())
            .collect::<Vec<_>>(),
        ["a/dep.py"]
    );
    let unchanged = run(&[("a/old.py", FILE)], &[("b/new.py", FILE)], &["a.old.run"]);
    assert_eq!(unchanged.entries[0].context_manifest_changed, Some(false));
    assert_eq!(unchanged.entries[0].context_changed_paths, Some(vec![]));
    assert!(!unchanged.semantic_equivalence_established);
}

#[test]
fn copies_in_either_tree_and_shadowed_new_bindings_are_ambiguous() {
    let report = run(
        &[("a/old.py", FILE), ("a/copy.py", FILE)],
        &[("b/new.py", FILE)],
        &["a.old.run"],
    );
    assert_eq!(report.entries[0].status, MoveStatus::Ambiguous);
    let report = run(
        &[("a/old.py", FILE)],
        &[("b/new.py", FILE), ("b/copy.py", FILE)],
        &["a.old.run"],
    );
    assert_eq!(report.entries[0].status, MoveStatus::Ambiguous);
    let report = run(
        &[("a/old.py", FILE)],
        &[("b/new.py", FILE), ("src/b/new.py", "def run(): pass\n")],
        &["a.old.run"],
    );
    assert_ne!(report.entries[0].status, MoveStatus::Candidate);
}

#[test]
fn unchanged_path_edited_or_unknown_symbol_do_not_become_moves() {
    let report = run(
        &[("a.py", FILE)],
        &[("a.py", FILE)],
        &["a.run", "a.missing"],
    );
    assert_eq!(report.entries[0].status, MoveStatus::NoCandidate);
    assert_eq!(report.entries[1].status, MoveStatus::PreviousUnresolved);
    let report = run(
        &[("a.py", FILE)],
        &[("b.py", &FILE.replace("run", "renamed"))],
        &["a.run"],
    );
    assert_eq!(report.entries[0].status, MoveStatus::NoCandidate);
}

#[test]
fn global_index_faults_dynamic_modules_and_duplicate_requests_are_held() {
    for bad in [
        "def syntax(:\n",
        "from other import *\n",
        "def __getattr__(name): return 1\n",
    ] {
        let report = run(
            &[("a.py", FILE)],
            &[("b.py", FILE), ("other.py", bad)],
            &["a.run"],
        );
        assert_eq!(report.entries[0].status, MoveStatus::IncompleteIndex);
    }
    let report = run(&[("a.py", FILE)], &[("b.py", FILE)], &["a.run", "a.run"]);
    assert!(
        report
            .entries
            .iter()
            .all(|e| e.status == MoveStatus::DuplicateInput)
    );
}

#[test]
fn rebindings_and_unknown_decorators_are_not_accepted() {
    for source in [
        "def run(): return 1\nrun = 2\n",
        "@decorate\ndef run(): return 1\n",
    ] {
        let report = run(&[("a.py", source)], &[("b.py", source)], &["a.run"]);
        assert_eq!(report.entries[0].status, MoveStatus::PreviousUnresolved);
    }
}
