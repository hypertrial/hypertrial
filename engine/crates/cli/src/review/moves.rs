//! Conservative move proposals for an exact pair of adjacent Git revisions.
use super::{Repository, Result, Scope, Store, Value, json};
use hypertrial_contracts::Record;
use hypertrial_repository::{Definition, MoveStatus, python_move_candidates};
use std::collections::BTreeSet;

fn location(d: &Definition) -> Value {
    json!({"path":d.path,"symbol":d.symbol,"lines":d.lines})
}

pub(super) fn compare(scope: &Scope, store: &Store) -> Result<Value> {
    if !scope.repo {
        return Err("move comparison requires --repo".into());
    }
    let manifest = store.network_manifest(&scope.network)?;
    let previous = manifest.previous.ok_or("missing predecessor")?;
    let repo = Repository::open(&scope.source)?;
    if repo.parents(&scope.revision)?.as_slice() != std::slice::from_ref(&previous.revision)
        || store.head(&previous.revision)? != Some(previous.network)
    {
        return Err("not a current single-parent comparison".into());
    }
    let (old, old_manifest) = store.load_network(&previous.revision)?;
    let tmp = tempfile::tempdir()?;
    let parent = repo.export(&previous.revision, &tmp.path().join("parent"))?;
    let current = repo.export(&scope.revision, &tmp.path().join("current"))?;
    if parent.digest() != old_manifest.snapshot_digest
        || current.digest() != manifest.snapshot_digest
    {
        return Err("move comparison snapshot mismatch".into());
    }
    let subjects = old
        .records()
        .filter_map(|r| match r {
            Record::Claim(c) => Some(c.subject().clone()),
            _ => None,
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let report = python_move_candidates(&parent, &current, &subjects)?;
    let entries = report
        .entries
        .iter()
        .map(|e| {
            let status = match e.status {
                MoveStatus::Candidate => "candidate",
                MoveStatus::Ambiguous => "ambiguous",
                MoveStatus::PreviousUnresolved => "previous_unresolved",
                MoveStatus::NoCandidate => "no_candidate",
                MoveStatus::IncompleteIndex => "incomplete_index",
                MoveStatus::DuplicateInput => "duplicate_input",
            };
            json!({"subject":e.previous,"previous":e.previous_definition.as_ref().map(location),
            "candidates":e.candidates.iter().map(location).collect::<Vec<_>>(),"status":status,
            "context_changed_paths":e.context_changed_paths})
        })
        .collect::<Vec<_>>();
    Ok(
        json!({"parent_revision":previous.revision,"parent_network":previous.network,
        "parent_snapshot":report.parent,"snapshot":report.current,"entries":entries,
        "semantic_equivalence_established":report.semantic_equivalence_established,
        "approval_carried":report.approval_carried}),
    )
}
