use super::*;
use hypertrial_contracts::Revision;
use std::collections::BTreeSet;

fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    Ok(())
}

pub(super) fn copy_tree(source: &Path, destination: &Path) -> Result<()> {
    private_dir(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let destination = destination.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &destination)?;
        } else if entry.file_type()?.is_file() {
            fs::copy(entry.path(), destination)?;
        } else {
            return Err("unexpected fixture link".into());
        }
    }
    Ok(())
}

fn merge_tree(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let dest = destination.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            merge_tree(&entry.path(), &dest)?;
        } else if entry.file_type()?.is_file() {
            fs::copy(entry.path(), dest)?;
        } else {
            return Err("unexpected fixture link".into());
        }
    }
    Ok(())
}

// Copy a prefix of revision heads. Later immutable manifests are harmless
// historical records, but later heads would correctly make this case stale.
fn copy_at_revision(
    source: &Path,
    destination: &Path,
    revisions: &[String],
    through: usize,
) -> Result<()> {
    let target = source.join("targets/waiting-queue");
    let mut reports = BTreeSet::new();
    for revision in &revisions[..=through] {
        let head = fs::read_to_string(target.join("revisions").join(revision).join("HEAD"))?;
        if let Some(report) = head.split_whitespace().nth(1) {
            reports.insert(format!("{report}.json"));
        }
    }
    fn copy(
        source: &Path,
        destination: &Path,
        target: &Path,
        keep: &[String],
        reports: &BTreeSet<String>,
    ) -> Result<()> {
        private_dir(destination)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            let path = entry.path();
            if source == target.join("revisions")
                && !keep
                    .iter()
                    .any(|revision| entry.file_name() == revision.as_str())
            {
                continue;
            }
            if source.parent() == Some(target.join("reports").as_path())
                && !reports.contains(&entry.file_name().to_string_lossy().to_string())
            {
                continue;
            }
            let destination = destination.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                copy(&path, &destination, target, keep, reports)?;
            } else if entry.file_type()?.is_file() {
                fs::copy(path, destination)?;
            } else {
                return Err("unexpected fixture link".into());
            }
        }
        Ok(())
    }
    copy(
        source,
        destination,
        &target,
        &revisions[..=through],
        &reports,
    )
}

#[test]
fn owner_binding_rejects_conflicts_loops_and_insecure_paths() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let owner = tmp.path().join("owner");
    let project = tmp.path().join("project");
    private_dir(&owner)?;
    private_dir(&project)?;
    let owner = owner.canonicalize()?;
    let project = project.canonicalize()?;
    let root = owner_dir(&owner, true)?;
    let local = project.join(FEEDBACK);
    assert_eq!(owner_path(&project)?, local);
    private_dir(&local)?;
    bind_owner(&local, &root)?;
    assert_eq!(owner_path(&project)?, root);
    fs::write(local.join("unexpected"), b"data")?;
    assert!(owner_path(&project).is_err());
    fs::remove_file(local.join("unexpected"))?;
    policy::save(&local.join(LINK), &local)?;
    assert!(owner_path(&project).is_err());
    policy::save(&local.join(LINK), &root)?;
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755))?;
    assert!(owner_path(&project).is_err());
    Ok(())
}

#[test]
fn rollback_barrier_rejects_old_readers_and_recovers_partial_bindings() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let owner = base.join("owner");
    let project = base.join("project");
    private_dir(&owner)?;
    private_dir(&project)?;
    let root = owner_dir(&owner, true)?;
    let local = project.join(FEEDBACK);
    private_dir(&local)?;
    // The old reader sees an empty journal before binding.
    assert!(feedback::read(&local, 3, &|_| true).is_ok());
    bind_owner(&local, &root)?;
    assert_eq!(owner_path(&project)?, root);
    let event = Event {
        version: VERSION,
        id: Digest::of_bytes(b"synthetic event"),
        sequence: 1,
        week: 1,
        kind: Kind::MissedBug {
            bug: Digest::of_bytes(b"synthetic bug"),
            evidence: Digest::of_bytes(b"synthetic evidence"),
        },
    };
    let tip = feedback::append(&root, Digest::of_bytes(b""), &event, 3, &|_| true)?;
    assert_eq!(feedback::read(&root, 3, &|_| true)?.0, tip);
    // The legacy reader holds on the non-file even if the linked owner exists.
    assert!(feedback::read(&local, 3, &|_| true).is_err());
    assert!(
        fs::OpenOptions::new()
            .append(true)
            .open(local.join(BARRIER))
            .is_err()
    );

    // A prior version of the new CLI wrote only the link. Upgrade that state
    // under the lock without replacing any existing feedback bytes.
    let legacy = base.join("legacy");
    private_dir(&legacy)?;
    let legacy_local = legacy.join(FEEDBACK);
    private_dir(&legacy_local)?;
    policy::save(&legacy_local.join(LINK), &root)?;
    assert!(owner_path(&legacy).is_err());
    bind_owner(&legacy_local, &root)?;
    assert_eq!(owner_path(&legacy)?, root);
    assert!(feedback::read(&legacy_local, 3, &|_| true).is_err());

    // A crash after the directory is durable but before writing the link is
    // held by both readers and the same registration can finish it.
    let partial = base.join("partial");
    private_dir(&partial)?;
    let partial_local = partial.join(FEEDBACK);
    private_dir(&partial_local)?;
    private_dir(&partial_local.join(BARRIER))?;
    assert!(owner_path(&partial).is_err());
    assert!(feedback::read(&partial_local, 3, &|_| true).is_err());
    bind_owner(&partial_local, &root)?;
    assert_eq!(owner_path(&partial)?, root);

    // An existing local journal is not replaced or linked.
    let existing = base.join("existing");
    private_dir(&existing)?;
    fs::write(existing.join(BARRIER), b"previous journal")?;
    assert!(bind_owner(&existing, &root).is_err());
    assert_eq!(fs::read(existing.join(BARRIER))?, b"previous journal");
    assert!(!existing.join(LINK).exists());
    Ok(())
}

#[test]
fn registration_and_legacy_writers_compete_for_the_same_local_lock() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let local = tmp.path().join(FEEDBACK);
    private_dir(&local)?;
    let first = File::open(&local)?;
    first.try_lock()?;
    let other = File::open(&local)?;
    assert!(other.try_lock().is_err());
    drop(first);
    other.try_lock()?;
    Ok(())
}

#[test]
fn registry_inventory_is_bounded_private_and_versioned() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    assert_eq!(count(tmp.path())?, 0);
    let path = tmp.path().join(REGISTRY);
    policy::save(
        &path,
        &Registry {
            version: 2,
            projects: BTreeMap::new(),
        },
    )?;
    assert!(count(tmp.path()).is_err());
    policy::save(
        &path,
        &Registry {
            version: 1,
            projects: BTreeMap::new(),
        },
    )?;
    assert_eq!(count(tmp.path())?, 0);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
    assert!(count(tmp.path()).is_err());
    Ok(())
}

#[test]
#[ignore = "requires generated synthetic history"]
fn synthetic_registration_binds_owner_and_rejects_conflict_or_changed_source() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let trial = PathBuf::from(
        std::env::var_os("HYPERTRIAL_SYNTHETIC_TRIAL").ok_or("missing synthetic trial")?,
    );
    let history = trial.join("history");
    let revisions: Vec<String> =
        serde_json::from_slice(&fs::read(history.join("revisions.json"))?)?;
    let revision = Revision::new(revisions.last().ok_or("missing revision")?)?;
    let tmp = tempfile::tempdir()?;
    let owner = tmp.path().join("owner");
    let second_owner = tmp.path().join("second-owner");
    let state = tmp.path().join("state");
    let conflicting_state = tmp.path().join("other-state");
    let source = tmp.path().join("source");
    private_dir(&owner)?;
    private_dir(&second_owner)?;
    copy_tree(&history.join("state"), &state)?;
    copy_tree(&history.join("state"), &conflicting_state)?;
    copy_tree(&history.join("trees").join(revision.as_str()), &source)?;
    let owner = owner.canonicalize()?;
    let state = state.canonicalize()?;
    let source = source.canonicalize()?;
    let network = Store::open_read_only(&state, "waiting-queue")?
        .head(&revision)?
        .ok_or("head")?;
    let scope = Scope {
        state: state.clone(),
        source: source.clone(),
        target: "waiting-queue".into(),
        revision,
        network,
        repo: false,
        claim_count: 0,
    };
    let result = register_with(&owner, &scope, vec![], |body| {
        assert_eq!(body["target"], "waiting-queue");
        assert_eq!(body["case_count"], 0);
        assert_eq!(body["state"], state.to_str().unwrap());
        Ok(())
    })?;
    assert_eq!(result["projects"], 1);
    let owner_dir = owner.join(FEEDBACK);
    assert_eq!(owner_path(&state)?, owner_dir);
    assert_eq!(count(&owner_dir)?, 1);
    // Re-registering the same review is idempotent.
    assert_eq!(
        register_with(&owner, &scope, vec![], |_| Ok(()))?["projects"],
        1
    );
    assert!(
        register_with(&second_owner.canonicalize()?, &scope, vec![], |_| panic!(
            "conflicting owner prompt"
        ))
        .is_err()
    );
    let conflict = Scope {
        state: conflicting_state.canonicalize()?,
        ..scope.clone()
    };
    assert!(
        register_with(&owner, &conflict, vec![], |_| panic!(
            "conflicting store prompt"
        ))
        .is_err()
    );
    fs::write(source.join("unexpected-file"), b"changed source")?;
    assert!(register_with(&owner, &scope, vec![], |_| panic!("changed source prompt")).is_err());
    assert_eq!(count(&owner_dir)?, 1);
    fs::remove_file(owner_dir.join(COMMITTED))?;
    assert!(count(&owner_dir).is_err());
    reconcile_marker(&owner_dir)?;
    assert_eq!(count(&owner_dir)?, 1);
    fs::remove_file(owner_dir.join(REGISTRY))?;
    assert!(count(&owner_dir).is_err());
    Ok(())
}

#[test]
#[ignore = "requires generated synthetic history"]
fn automatic_refresh_replaces_revoked_reviews_only_with_complete_retained_evidence() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let trial = PathBuf::from(std::env::var_os("HYPERTRIAL_SYNTHETIC_TRIAL").ok_or("trial")?);
    let history = trial.join("history");
    let receipt: Value = serde_json::from_slice(&fs::read(trial.join("synthetic-review.json"))?)?;
    let revisions: Vec<String> =
        serde_json::from_slice(&fs::read(history.join("revisions.json"))?)?;
    let position = revisions
        .iter()
        .position(|r| receipt["revision"] == *r)
        .ok_or("revision")?;
    let tmp = tempfile::tempdir()?;
    let owner = tmp.path().join("owner");
    let state = tmp.path().join("state");
    let source = tmp.path().join("source");
    private_dir(&owner)?;
    copy_at_revision(&history.join("state"), &state, &revisions, position)?;
    copy_tree(&history.join("repo"), &source)?;
    let result = std::process::Command::new("git")
        .args([
            "-C",
            source.to_str().ok_or("source")?,
            "checkout",
            "--quiet",
            "--detach",
            &revisions[position],
        ])
        .output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let owner = owner.canonicalize()?;
    let state = state.canonicalize()?;
    let scope = Scope {
        state: state.clone(),
        source: source.canonicalize()?,
        target: "waiting-queue".into(),
        revision: Revision::new(&revisions[position])?,
        network: field(&receipt, "network")?,
        repo: true,
        claim_count: 0,
    };
    let mut directory = state.into_os_string();
    directory.push(".hypertrial-cases");
    let directory = PathBuf::from(directory)
        .join(&scope.target)
        .join(scope.revision.as_str());
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)?;
    let alice = reviewer_keys::tests::make_key(tmp.path(), "alice");
    let bob = reviewer_keys::tests::make_key(tmp.path(), "bob");
    let carol = reviewer_keys::tests::make_key(tmp.path(), "carol");
    let dave = reviewer_keys::tests::make_key(tmp.path(), "dave");
    for (name, key) in [
        ("alice", &alice),
        ("bob", &bob),
        ("carol", &carol),
        ("dave", &dave),
    ] {
        reviewer_keys::tests::enroll(&owner, name, key);
    }
    for (input, name) in [("case", "old-first"), ("second-case", "old-second")] {
        dossier::synthetic_signed_case(
            &trial.join(input),
            &directory.join(name),
            &owner,
            &alice,
            &bob,
            tmp.path(),
        )?;
    }
    register_internal(&owner, &scope, vec![], true, |_| Ok(()))?;
    reviewer_keys::tests::revoke(&owner, "alice");
    assert!(register_internal(&owner, &scope, vec![], true, |_| panic!("revoked pair")).is_err());
    for (input, name) in [("case", "new-first"), ("second-case", "new-second")] {
        dossier::synthetic_signed_named(
            &trial.join(input),
            &directory.join(name),
            &owner,
            [("carol", &carol), ("dave", &dave)],
            tmp.path(),
            None,
        )?;
    }
    register_internal(&owner, &scope, vec![], true, |_| panic!("already opted in"))?;
    let registered = Registry::load(&owner.join(FEEDBACK))?;
    assert_eq!(registered.projects[&scope.target].cases.len(), 2);
    assert!(registered.projects[&scope.target].automatic);
    assert_eq!(registered.projects[&scope.target].retired.len(), 2);
    let store = scope.pinned()?;
    let review = scope.load(&store)?;
    let local = super::super::super::local_findings::projection(&scope, &store, &review)?;
    assert_eq!(local, json!([]));
    let alias = Scope {
        source: scope.source.join(".git/.."),
        state: scope.state.join("targets/.."),
        ..scope.clone()
    };
    assert_eq!(
        super::super::super::local_findings::projection(&alias, &store, &review)?,
        json!([])
    );
    drop(store);
    let old_packet = directory.join("old-first/packet.json");
    let saved = fs::read(&old_packet)?;
    fs::write(&old_packet, b"altered historical evidence")?;
    assert!(
        register_internal(&owner, &scope, vec![], true, |_| panic!("altered history")).is_err()
    );
    fs::write(&old_packet, saved)?;
    fs::rename(directory.join("old-first"), tmp.path().join("withdrawn"))?;
    assert!(
        register_internal(&owner, &scope, vec![], true, |_| panic!("missing history")).is_err()
    );
    fs::rename(tmp.path().join("withdrawn"), directory.join("old-first"))?;
    let unsigned = directory.join("old-local");
    private_dir(&unsigned)?;
    for file in ["case.json", "packet.json", "blind.json"] {
        fs::copy(trial.join("case").join(file), unsigned.join(file))?;
    }
    {
        let rechecked = std::env::var_os("HYPERTRIAL_RECHECKED_FAILURE")
            .map(PathBuf::from)
            .unwrap_or_else(|| trial.join("rechecked-failure"));
        let old_network = scope.network;
        merge_tree(&rechecked.join("targets"), &scope.state.join("targets"))?;
        let network = Store::open_read_only(&scope.state, &scope.target)?
            .head(&scope.revision)?
            .ok_or("rechecked head")?;
        assert_ne!(old_network, network);
        let new_scope = Scope {
            network,
            ..scope.clone()
        };
        // Modern rechecks carry proof of the replaced head. Preserve the legacy
        // hold test below by detaching that proof on the disposable copy only.
        let proof = new_scope
            .state
            .join("targets")
            .join(&new_scope.target)
            .join("revisions")
            .join(new_scope.revision.as_str())
            .join("history");
        if proof.try_exists()? {
            let store = new_scope.pinned()?;
            assert!(new_scope.load(&store)?.holds.is_empty());
            drop(store);
            fs::rename(proof, tmp.path().join("detached-history"))?;
        }
        let current_store = new_scope.pinned()?;
        let current_review = new_scope.load(&current_store)?;
        assert!(current_review.holds.contains("store_notices"));
        drop(current_store);
        register_internal(&owner, &new_scope, vec![], true, |_| {
            panic!("already opted in")
        })?;
        let registered = Registry::load(&owner.join(FEEDBACK))?;
        assert_eq!(
            registered.projects[&scope.target].network,
            network.to_string()
        );
        assert!(registered.projects[&scope.target].cases.is_empty());
        assert!(
            present(&owner, "owner/synthetic", |_| panic!(
                "held review cannot present"
            ))
            .is_err()
        );
        let store = new_scope.pinned()?;
        let review = new_scope.load(&store)?;
        assert_eq!(
            super::super::super::local_findings::projection(&new_scope, &store, &review)?,
            json!([])
        );
        let packet = unsigned.join("packet.json");
        let bytes = fs::read(&packet)?;
        fs::write(&packet, b"altered unsigned historical packet")?;
        assert!(
            super::super::super::local_findings::projection(&new_scope, &store, &review).is_err()
        );
        fs::write(packet, bytes)?;
    }
    Ok(())
}

#[test]
#[ignore = "requires generated synthetic history"]
fn synthetic_same_revision_recheck_replaces_registered_head() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let trial = PathBuf::from(std::env::var_os("HYPERTRIAL_SYNTHETIC_TRIAL").ok_or("trial")?);
    let history = trial.join("history");
    let revisions: Vec<String> =
        serde_json::from_slice(&fs::read(history.join("revisions.json"))?)?;
    let revision = Revision::new(revisions.last().ok_or("revision")?)?;
    let tmp = tempfile::tempdir()?;
    let owner = tmp.path().join("owner");
    let state = tmp.path().join("state");
    private_dir(&owner)?;
    copy_tree(&history.join("state"), &state)?;
    let owner = owner.canonicalize()?;
    let state = state.canonicalize()?;
    let old = Store::open_read_only(&state, "waiting-queue")?
        .head(&revision)?
        .ok_or("old head")?;
    let mut scope = Scope {
        state: state.clone(),
        target: "waiting-queue".into(),
        revision: revision.clone(),
        network: old,
        source: history
            .join("trees")
            .join(revision.as_str())
            .canonicalize()?,
        repo: false,
        claim_count: 0,
    };
    register_with(&owner, &scope, vec![], |_| Ok(()))?;
    merge_tree(&trial.join("rechecked/targets"), &state.join("targets"))?;
    let store = Store::open_read_only(&state, "waiting-queue")?;
    let new = store.head(&revision)?.ok_or("replacement head")?;
    assert_ne!(old, new);
    assert!(current(&scope, &store).is_err());
    drop(store);
    assert!(register_with(&owner, &scope, vec![], |_| panic!("superseded head")).is_err());
    scope.network = new;
    register_with(&owner, &scope, vec![], |_| Ok(()))?;
    let store = scope.pinned()?;
    current(&scope, &store)?;
    assert_eq!(count(&owner.join(FEEDBACK))?, 1);
    Ok(())
}

#[test]
#[ignore = "requires generated synthetic history"]
fn synthetic_signed_registry_ranks_and_spends_one_slot() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let trial = PathBuf::from(
        std::env::var_os("HYPERTRIAL_SYNTHETIC_TRIAL").ok_or("missing synthetic trial")?,
    );
    let history = trial.join("history");
    let receipt: Value = serde_json::from_slice(&fs::read(trial.join("synthetic-review.json"))?)?;
    let revisions: Vec<String> =
        serde_json::from_slice(&fs::read(history.join("revisions.json"))?)?;
    let position = revisions
        .iter()
        .position(|r| receipt["revision"] == *r)
        .ok_or("missing revision")?;
    let tmp = tempfile::tempdir()?;
    let owner = tmp.path().join("owner");
    let state = tmp.path().join("state");
    private_dir(&owner)?;
    copy_at_revision(&history.join("state"), &state, &revisions, position)?;
    let owner = owner.canonicalize()?;
    let state = state.canonicalize()?;
    let source = tmp.path().join("source");
    copy_tree(&history.join("trees").join(&revisions[position]), &source)?;
    let source = source.canonicalize()?;
    let revision = Revision::new(&revisions[position])?;
    let network = field(&receipt, "network")?;
    let scope = Scope {
        state,
        source: source.clone(),
        target: "waiting-queue".into(),
        revision,
        network,
        repo: false,
        claim_count: 0,
    };
    let store = scope.pinned()?;
    let report = store.verify();
    assert!(report.ok() && report.notices.is_empty(), "{report:?}");
    drop(store);
    let base_revision = Revision::new(&revisions[0])?;
    let base_network = Store::open_read_only(&scope.state, &scope.target)?
        .head(&base_revision)?
        .ok_or("base head")?;
    let base = Scope {
        revision: base_revision,
        network: base_network,
        source: history.join("trees").join(&revisions[0]).canonicalize()?,
        ..scope.clone()
    };
    let initial = crate::review::handle(
        &base,
        br#"{"format":"hypertrial-review/1","operation":"get_guarantees"}"#,
        None,
    )?;
    let claim = receipt["claim"].as_str().ok_or("claim")?;
    assert_eq!(initial["data"]["claims"][claim]["approval_ready"], true);
    let approval = json!({"format":"hypertrial-review/1","operation":"approve","claim":claim,"expected_log":initial["log"],"reason":"Synthetic base requirement"});
    confirmation::SYNTHETIC_PIN.set(Some(base.network));
    let approved = crate::review::handle(
        &base,
        &serde_json::to_vec(&approval)?,
        Some("owner/synthetic-fixture"),
    );
    confirmation::SYNTHETIC_PIN.set(None);
    approved?;
    let alice = reviewer_keys::tests::make_key(tmp.path(), "alice");
    let bob = reviewer_keys::tests::make_key(tmp.path(), "bob");
    reviewer_keys::tests::enroll(&owner, "alice", &alice);
    reviewer_keys::tests::enroll(&owner, "bob", &bob);
    let mut cases = Vec::new();
    for (input, name) in [("case", "signed-first"), ("second-case", "signed-second")] {
        let dir = tmp.path().join(name);
        let (case, final_pin) = dossier::synthetic_signed_case(
            &trial.join(input),
            &dir,
            &owner,
            &alice,
            &bob,
            tmp.path(),
        )?;
        cases.push(PinnedCase {
            dir: dir.canonicalize()?,
            case: case.to_string(),
            receipt: final_pin.to_string(),
        });
    }
    let owner_feedback = owner_dir(&owner, true)?;
    policy::save(
        &owner_feedback.join("review-policy-v1.json"),
        &policy::Policy::new(1),
    )?;
    register_with(&owner, &scope, vec![cases[1].clone()], |_| Ok(()))?;
    assert!(
        present(&owner, "owner/synthetic", |_| panic!(
            "omitted strongest case"
        ))
        .is_err()
    );
    register_with(&owner, &scope, cases.clone(), |_| Ok(()))?;
    let store = scope.pinned()?;
    let review = scope.load(&store)?;
    let key_snapshot = reviewer_keys::load(&owner)?;
    let mut prepared = cases
        .iter()
        .map(|case| {
            prepare(
                &scope,
                &store,
                &review,
                &case.as_case()?,
                Some(&key_snapshot),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    assert!(reconcile(&review, &prepared[..1]).is_err());
    assert!(reconcile_automatic(&review, &prepared[..1]).is_ok());
    assert!(reconcile_automatic(&review, &prepared).is_ok());
    prior::qualify_siblings(&review, &mut prepared);
    assert_eq!(prepared.len(), 2);
    assert!(
        prepared
            .iter()
            .all(|item| item.category() == Category::BreaksApprovedClaim)
    );
    drop(store);
    register_with(&owner, &scope, cases, |_| Ok(()))?;
    let packet = tmp.path().join("signed-second/packet.json");
    let packet_bytes = fs::read(&packet)?;
    let result = present(&owner, "owner/synthetic", |_| {
        fs::write(&packet, b"changed deferred packet")?;
        Ok(())
    });
    fs::write(&packet, packet_bytes)?;
    assert!(result.is_err(), "changed deferred evidence was presented");
    assert!(load(&owner_feedback)?.order.is_empty());

    let changed_source = source.join("unexpected-file");
    let result = present(&owner, "owner/synthetic", |_| {
        fs::write(&changed_source, b"changed source")?;
        Ok(())
    });
    fs::remove_file(changed_source)?;
    assert!(result.is_err(), "changed source was presented");
    assert!(load(&owner_feedback)?.order.is_empty());

    let keys_file = owner.join("reviewer-keys-v1.json");
    let keys_bytes = fs::read(&keys_file)?;
    let result = present(&owner, "owner/synthetic", |_| {
        fs::write(&keys_file, b"{}")?;
        Ok(())
    });
    fs::write(&keys_file, keys_bytes)?;
    assert!(result.is_err(), "changed keys were used for presentation");
    assert!(load(&owner_feedback)?.order.is_empty());

    let policy_file = owner_feedback.join("review-policy-v1.json");
    let policy_bytes = fs::read(&policy_file)?;
    let result = present(&owner, "owner/synthetic", |_| {
        policy::save(&policy_file, &policy::Policy::new(2))?;
        Ok(())
    });
    fs::write(&policy_file, policy_bytes)?;
    assert!(result.is_err(), "changed policy was used for presentation");
    assert!(load(&owner_feedback)?.order.is_empty());
    let first_check = receipt["check"].as_str().ok_or("first check")?;
    let second_check = receipt["second_case"]["check"]
        .as_str()
        .ok_or("second check")?;
    let shown = present(&owner, "owner/synthetic", |body| {
        assert_eq!(body["queue_binding"]["queue_count"], 2);
        assert_eq!(body["check"], first_check);
        assert_eq!(body["reviewers"], json!(["alice", "bob"]));
        assert_eq!(body["category"], "breaks_approved_claim");
        assert!(!serde_json::to_string(body)?.contains(second_check));
        Ok(())
    })?;
    assert_eq!(shown["check"], first_check);
    assert_eq!(shown["rank"], 1);
    assert_eq!(load(&owner_feedback)?.order.len(), 1);
    assert!(present(&owner, "owner/synthetic", |_| panic!("allowance exhausted")).is_err());
    assert_eq!(load(&owner_feedback)?.order.len(), 1);

    let sink = tmp.path().join("local-reports");
    private_dir(&sink)?;
    let input = super::super::export::Inputs {
        root: &owner,
        finding: field(&shown, "finding")?,
        sink: &sink,
        title: "Queue regression",
        description: "A full queue accepts an item.",
    };
    let selected_packet = tmp.path().join("signed-first/packet.json");
    let packet_bytes = fs::read(&selected_packet)?;
    let failed = super::super::export::prepare_with(&input, "owner/synthetic", |body| {
        assert_eq!(body["operation"], "verify_reproducer");
        fs::write(&selected_packet, b"changed")?;
        Ok(())
    });
    fs::write(&selected_packet, &packet_bytes)?;
    assert!(failed.is_err());
    assert!(!sink.join("reports.json").exists());
    let denied = super::super::export::prepare_with(&input, "owner/synthetic", |body| {
        if body["operation"] == "prepare_local_report" {
            return Err("cancelled".into());
        }
        Ok(())
    });
    assert!(denied.is_err());
    assert!(!sink.join("reports.json").exists());
    assert!(!owner_feedback.join("report-sink-v1.json").exists());
    let dialogs = std::cell::RefCell::new(Vec::new());
    let receipt = super::super::export::prepare_with(&input, "owner/synthetic", |body| {
        dialogs.borrow_mut().push(body.clone());
        Ok(())
    })?;
    let dialogs = dialogs.into_inner();
    assert_eq!(dialogs.len(), 2);
    assert_eq!(dialogs[0]["operation"], "verify_reproducer");
    assert_eq!(dialogs[0]["packet"], std::str::from_utf8(&packet_bytes)?);
    assert_eq!(
        dialogs[0]["packet_sha256"],
        Digest::of_bytes(&packet_bytes).to_string()
    );
    assert_eq!(dialogs[1]["operation"], "prepare_local_report");
    assert_eq!(dialogs[1]["report_sha256"], receipt["report_sha256"]);
    assert_eq!(receipt["permitted_to_publish"], false);
    let ledger: Value = serde_json::from_slice(&fs::read(sink.join("reports.json"))?)?;
    assert_eq!(ledger.as_array().unwrap().len(), 1);
    assert_eq!(ledger[0]["digest"], receipt["report_sha256"]);
    assert_eq!(ledger[0]["report"], dialogs[1]["report"]);
    assert_eq!(
        ledger[0]["report"]["packet"],
        std::str::from_utf8(&packet_bytes)?
    );
    assert!(
        ledger[0]["report"]["disclosure"]
            .as_str()
            .is_some_and(|s| s.contains("AI"))
    );
    assert!(
        super::super::export::prepare_with(&input, "owner/synthetic", |_| panic!(
            "duplicate report prompt"
        ))
        .is_err()
    );
    let another_sink = tmp.path().join("another-sink");
    private_dir(&another_sink)?;
    let changed_sink = super::super::export::Inputs {
        sink: &another_sink,
        ..input
    };
    assert!(
        super::super::export::prepare_with(&changed_sink, "owner/synthetic", |_| panic!(
            "changed sink prompt"
        ))
        .is_err()
    );
    assert!(!another_sink.join("reports.json").exists());
    let carol = reviewer_keys::tests::make_key(tmp.path(), "carol");
    let dave = reviewer_keys::tests::make_key(tmp.path(), "dave");
    reviewer_keys::tests::enroll(&owner, "carol", &carol);
    reviewer_keys::tests::enroll(&owner, "dave", &dave);
    let mut replacements = Vec::new();
    for (input, name) in [
        ("case", "replacement-first"),
        ("second-case", "replacement-second"),
    ] {
        let dir = tmp.path().join(name);
        let (case, pin) = dossier::synthetic_signed_named(
            &trial.join(input),
            &dir,
            &owner,
            [("carol", &carol), ("dave", &dave)],
            tmp.path(),
            None,
        )?;
        replacements.push(PinnedCase {
            dir: dir.canonicalize()?,
            case: case.to_string(),
            receipt: pin.to_string(),
        });
    }
    assert!(
        register_with(&owner, &scope, replacements.clone(), |_| panic!(
            "active case replacement"
        ))
        .is_err()
    );
    reviewer_keys::tests::revoke(&owner, "alice");
    assert!(present(&owner, "owner/synthetic", |_| panic!("revoked review")).is_err());
    register_with(&owner, &scope, replacements, |_| Ok(()))?;
    assert_eq!(load(&owner_feedback)?.order.len(), 1);
    assert!(present(&owner, "owner/synthetic", |_| panic!("already used slot")).is_err());
    assert_eq!(load(&owner_feedback)?.order.len(), 1);
    Ok(())
}

#[test]
#[ignore = "requires generated synthetic history"]
fn synthetic_two_registered_targets_compete_for_one_owner_slot() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let trial = PathBuf::from(
        std::env::var_os("HYPERTRIAL_SYNTHETIC_TRIAL").ok_or("missing synthetic trial")?,
    );
    let history = trial.join("history");
    let receipt: Value = serde_json::from_slice(&fs::read(trial.join("synthetic-review.json"))?)?;
    let revisions: Vec<String> =
        serde_json::from_slice(&fs::read(history.join("revisions.json"))?)?;
    let position = revisions
        .iter()
        .position(|r| receipt["revision"] == *r)
        .ok_or("revision")?;
    let tmp = tempfile::tempdir()?;
    let owner = tmp.path().join("owner");
    private_dir(&owner)?;
    let owner = owner.canonicalize()?;
    let alice = reviewer_keys::tests::make_key(tmp.path(), "alice");
    let bob = reviewer_keys::tests::make_key(tmp.path(), "bob");
    reviewer_keys::tests::enroll(&owner, "alice", &alice);
    reviewer_keys::tests::enroll(&owner, "bob", &bob);
    let owner_feedback = owner_dir(&owner, true)?;
    policy::save(
        &owner_feedback.join("review-policy-v1.json"),
        &policy::Policy::new(1),
    )?;
    for (index, target) in ["waiting-queue", "other-queue"].into_iter().enumerate() {
        let state = tmp.path().join(format!("state-{index}"));
        copy_at_revision(&history.join("state"), &state, &revisions, position)?;
        if index == 1 {
            fs::rename(
                state.join("targets/waiting-queue"),
                state.join("targets/other-queue"),
            )?;
        }
        let scope = Scope {
            state: state.canonicalize()?,
            source: history
                .join("trees")
                .join(&revisions[position])
                .canonicalize()?,
            target: target.into(),
            revision: Revision::new(&revisions[position])?,
            network: field(&receipt, "network")?,
            repo: false,
            claim_count: 0,
        };
        let mut cases = Vec::new();
        for (case_index, name) in ["case", "second-case"].into_iter().enumerate() {
            let dir = tmp.path().join(format!("case-{index}-{case_index}"));
            let (case, pin) = dossier::synthetic_signed_case_for(
                &trial.join(name),
                &dir,
                &owner,
                &alice,
                &bob,
                tmp.path(),
                (index == 1).then_some(target),
            )?;
            cases.push(PinnedCase {
                dir: dir.canonicalize()?,
                case: case.to_string(),
                receipt: pin.to_string(),
            });
        }
        register_with(&owner, &scope, cases, |_| Ok(()))?;
    }
    assert_eq!(count(&owner_feedback)?, 2);
    let current_week = week()?;
    let _clock = TestWeekGuard::set(current_week);
    let crossed = present(&owner, "owner/synthetic", |_| {
        TEST_WEEK.set(Some(current_week + 1));
        Ok(())
    });
    TEST_WEEK.set(Some(current_week));
    assert!(crossed.is_err(), "week changed during confirmation");
    assert!(load(&owner_feedback)?.order.is_empty());
    let result = present(&owner, "owner/synthetic", |body| {
        assert_eq!(body["queue_binding"]["queue_count"], 4);
        assert_eq!(body["target"], "other-queue");
        assert_eq!(body["impact"], 1);
        assert!(!serde_json::to_string(body)?.contains("waiting-queue"));
        std::thread::scope(|threads| {
            let competing = threads.spawn(|| {
                present(&owner, "owner/competitor", |_| panic!("competing prompt")).is_err()
            });
            assert!(competing.join().expect("competing client panicked"));
        });
        Ok(())
    })?;
    assert_eq!(result["target"], "other-queue");
    let project = Registry::load(&owner_feedback)?.projects["other-queue"].clone();
    let scope = project.scope("other-queue")?;
    let tip = load(&owner_feedback)?.tip;
    suspend_with(&owner, "other-queue", |_| Ok(()))?;
    assert_eq!(count(&owner_feedback)?, 1);
    assert!(
        present(&owner, "owner/synthetic", |_| panic!(
            "suspension reset usage"
        ))
        .is_err()
    );
    register_with(&owner, &scope, vec![], |_| Ok(()))?;
    assert_eq!(load(&owner_feedback)?.tip, tip);
    let response = crate::review::handle(
        &scope,
        br#"{"format":"hypertrial-review/1","operation":"get_guarantees"}"#,
        Some("owner/synthetic"),
    )?;
    assert_eq!(response["data"]["settings"]["used"], 1);
    assert_eq!(response["data"]["settings"]["registered_projects"], 2);
    assert_eq!(response["data"]["feedback"]["tip"], tip.to_string());
    assert_eq!(load(&owner_feedback)?.order.len(), 1);
    assert!(present(&owner, "owner/synthetic", |_| panic!("allowance exhausted")).is_err());
    TEST_WEEK.set(Some(current_week + 1));
    // A verified same-commit recheck on the repaired waiting-queue must
    // leave the other project's deferred signed finding deliverable below.
    let latest = revisions.last().ok_or("latest revision")?;
    let replacement = trial.join("rechecked/targets/waiting-queue");
    if replacement
        .join("revisions")
        .join(latest)
        .join("history")
        .try_exists()?
    {
        let mut repaired =
            Registry::load(&owner_feedback)?.projects["waiting-queue"].scope("waiting-queue")?;
        merge_tree(&replacement, &repaired.state.join("targets/waiting-queue"))?;
        repaired.revision = Revision::new(latest)?;
        repaired.source = history.join("trees").join(latest).canonicalize()?;
        repaired.network = Store::open_read_only(&repaired.state, &repaired.target)?
            .head(&repaired.revision)?
            .ok_or("rechecked head")?;
        register_with(&owner, &repaired, vec![], |_| Ok(()))?;
        assert_eq!(count(&owner_feedback)?, 2);
    }
    let first_check = receipt["check"].as_str().ok_or("first check")?;
    let second_check = receipt["second_case"]["check"]
        .as_str()
        .ok_or("second check")?;
    let (deferred_index, deferred_check) = if result["check"] == first_check {
        (1, second_check)
    } else {
        assert_eq!(result["check"], second_check);
        (0, first_check)
    };
    let deferred_packet = tmp
        .path()
        .join(format!("case-1-{deferred_index}/packet.json"));
    let saved = fs::read(&deferred_packet)?;
    fs::write(&deferred_packet, b"stale evidence")?;
    assert!(present(&owner, "owner/synthetic", |_| panic!("stale deferred case")).is_err());
    fs::write(&deferred_packet, saved)?;
    let next = present(&owner, "owner/synthetic", |body| {
        assert_eq!(body["target"], "other-queue");
        assert_eq!(body["week"], current_week + 1);
        Ok(())
    })?;
    assert_ne!(next["finding"], result["finding"]);
    assert_eq!(next["check"], deferred_check);
    assert_eq!(load(&owner_feedback)?.order.len(), 2);
    assert!(
        present(&owner, "owner/synthetic", |_| panic!(
            "new week allowance exhausted"
        ))
        .is_err()
    );
    Ok(())
}

#[test]
#[ignore = "requires generated synthetic history"]
fn automatic_registration_requires_explicit_opt_in_and_matching_identity() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let trial = PathBuf::from(
        std::env::var_os("HYPERTRIAL_SYNTHETIC_TRIAL").ok_or("missing synthetic trial")?,
    );
    let history = trial.join("history");
    let source = history.join("repo").canonicalize()?;
    let revision = checkout_revision(&source)?;
    let tmp = tempfile::tempdir()?;
    let owner = tmp.path().join("owner");
    let state = tmp.path().join("state");
    private_dir(&owner)?;
    copy_tree(&history.join("state"), &state)?;
    let owner = owner.canonicalize()?;
    let state = state.canonicalize()?;
    let network = Store::open_read_only(&state, "waiting-queue")?
        .head(&revision)?
        .ok_or("head")?;
    let scope = Scope {
        state,
        source,
        target: "waiting-queue".into(),
        revision,
        network,
        repo: true,
        claim_count: 0,
    };
    let mut cases = scope.state.clone().into_os_string();
    cases.push(".hypertrial-cases");
    assert!(
        register_internal(&owner, &scope, vec![], true, |_| panic!(
            "missing inventory"
        ))
        .is_err()
    );
    assert!(!PathBuf::from(&cases).exists());
    fs::DirBuilder::new().recursive(true).mode(0o700).create(
        PathBuf::from(cases)
            .join(&scope.target)
            .join(scope.revision.as_str()),
    )?;
    assert!(register_internal(&owner, &scope, vec![], true, |_| Err("cancelled".into())).is_err());
    assert_eq!(count(&owner.join(FEEDBACK))?, 0);
    // Manual registration alone does not grant automatic refresh authority.
    register_with(&owner, &scope, vec![], |_| Ok(()))?;
    let registry = Registry::load(&owner.join(FEEDBACK))?;
    assert!(!registry.projects["waiting-queue"].automatic);
    register_internal(&owner, &scope, vec![], true, |body| {
        assert_eq!(body["automatic_discovery"], true);
        assert_eq!(body["owner_state"], owner.to_str().unwrap());
        assert_eq!(body["source"], scope.source.to_str().unwrap());
        assert_eq!(body["state"], scope.state.to_str().unwrap());
        Ok(())
    })?;
    assert!(Registry::load(&owner.join(FEEDBACK))?.projects["waiting-queue"].automatic);
    register_internal(&owner, &scope, vec![], true, |_| panic!("already opted in"))?;
    let alias = tmp.path().join("other-source");
    fs::create_dir(&alias)?;
    let changed = Scope {
        source: alias,
        ..scope.clone()
    };
    assert!(
        register_internal(&owner, &changed, vec![], true, |_| panic!(
            "identity changed"
        ))
        .is_err()
    );
    Ok(())
}

#[test]
fn git_checkout_names_keep_trailing_spaces_and_head_changes() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let tmp = tempfile::tempdir()?;
    for name in ["queue", "queue "] {
        let root = tmp.path().join(name);
        fs::create_dir(&root)?;
        let git = |args: &[&str]| -> Result<()> {
            let status = std::process::Command::new("git")
                .args([
                    "-C",
                    root.to_str().ok_or("path")?,
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                ])
                .args(args)
                .status()?;
            if !status.success() {
                return Err("fixture git failed".into());
            }
            Ok(())
        };
        git(&["init", "--quiet"])?;
        git(&["commit", "--allow-empty", "--quiet", "-m", "first"])?;
        assert_eq!(
            PathBuf::from(git_value(&root, &["rev-parse", "--show-toplevel"])?).canonicalize()?,
            root.canonicalize()?
        );
        let first = checkout_revision(&root)?;
        let state = tmp.path().join(format!("{name}-state"));
        private_dir(&state)?;
        let scope = Scope {
            state: state.canonicalize()?,
            source: root.canonicalize()?,
            target: "queue".into(),
            revision: first.clone(),
            network: Digest::of_bytes(b"network"),
            repo: true,
            claim_count: 0,
        };
        let project = Project {
            state: scope.state.clone(),
            source: scope.source.clone(),
            repo: true,
            revision: first.to_string(),
            network: scope.network.to_string(),
            cases: BTreeMap::new(),
            confirmed_ms: BTreeMap::new(),
            automatic: true,
            suspended: false,
            retired: vec![],
        };
        assert!(verify_automatic_inventory(&project, &scope, None).is_err());
        let mut case_root = scope.state.clone().into_os_string();
        case_root.push(".hypertrial-cases");
        let revision_dir = PathBuf::from(case_root).join("queue").join(first.as_str());
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&revision_dir)?;
        let inventory = verify_automatic_inventory(&project, &scope, None)?;
        let publisher = File::open(&revision_dir)?;
        assert!(publisher.try_lock().is_err());
        drop(inventory);
        publisher.try_lock()?;
        drop(publisher);
        let case_dir = revision_dir.join("local");
        fs::DirBuilder::new().mode(0o700).create(&case_dir)?;
        assert!(verify_automatic_inventory(&project, &scope, None).is_ok());
        fs::write(case_dir.join("first.json"), b"invalid")?;
        assert!(verify_automatic_inventory(&project, &scope, None).is_err());
        fs::write(case_dir.join("second.json"), b"invalid")?;
        assert!(verify_automatic_inventory(&project, &scope, None).is_err());
        fs::remove_file(case_dir.join("first.json"))?;
        fs::remove_file(case_dir.join("second.json"))?;
        git(&["commit", "--allow-empty", "--quiet", "-m", "second"])?;
        assert_ne!(first, checkout_revision(&root)?);
        assert!(verify_automatic_inventory(&project, &scope, None).is_err());
    }
    Ok(())
}
