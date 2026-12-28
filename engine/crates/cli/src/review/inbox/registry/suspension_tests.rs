use super::*;
use std::cell::Cell;

fn project(root: &Path) -> Project {
    Project {
        state: root.join("missing-state"),
        source: root.join("missing-checkout"),
        repo: true,
        revision: "a".repeat(40),
        network: Digest::of_bytes(b"network").to_string(),
        cases: BTreeMap::new(),
        confirmed_ms: BTreeMap::new(),
        automatic: true,
        suspended: false,
        retired: vec![],
    }
}

#[test]
fn suspension_preserves_inventory_and_requires_confirmation_without_checkout() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let owner = tmp.path().canonicalize()?;
    let path = owner_dir(&owner, true)?;
    let original = project(&owner);
    let registry = Registry {
        version: 1,
        projects: BTreeMap::from([
            ("missing".into(), original.clone()),
            ("other".into(), original.clone()),
        ]),
    };
    policy::save_initialized(&path, REGISTRY, COMMITTED, &registry)?;
    let original_pin = registry.digest()?;
    let original_tip = load(&path)?.tip;
    assert!(suspend_with(&owner, "unknown", |_| panic!("unknown project")).is_err());
    assert!(suspend_with(&owner, "missing", |_| Err("cancelled".into())).is_err());
    assert_eq!(Registry::load(&path)?.digest()?, original_pin);
    let result = suspend_with(&owner, "missing", |body| {
        assert_eq!(body["target"], "missing");
        assert_eq!(body["previous"], original_pin.to_string());
        assert_eq!(body["feedback_tip"], original_tip.to_string());
        assert_eq!(body["source"], original.source.to_str().unwrap());
        Ok(())
    })?;
    assert_eq!(result["suspended"], "missing");
    let reopened = Registry::load(&path)?;
    assert!(reopened.projects["missing"].suspended);
    assert!(!reopened.projects["other"].suspended);
    assert_eq!(reopened.projects["missing"].source, original.source);
    assert_eq!(reopened.projects["missing"].network, original.network);
    assert_eq!(count(&path)?, 1);
    assert_eq!(load(&path)?.tip, original_tip);
    assert!(suspend_with(&owner, "missing", |_| panic!("already suspended")).is_err());
    Ok(())
}

#[test]
fn suspension_refuses_inventory_changed_during_confirmation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let owner = tmp.path().canonicalize()?;
    let path = owner_dir(&owner, true)?;
    let registry = Registry {
        version: 1,
        projects: BTreeMap::from([("missing".into(), project(&owner))]),
    };
    policy::save_initialized(&path, REGISTRY, COMMITTED, &registry)?;
    assert!(
        suspend_with(&owner, "missing", |_| {
            let mut concurrent = Registry::load(&path)?;
            concurrent.projects.insert("other".into(), project(&owner));
            policy::save_initialized(&path, REGISTRY, COMMITTED, &concurrent)?;
            Ok(())
        })
        .is_err()
    );
    let reopened = Registry::load(&path)?;
    assert!(!reopened.projects["missing"].suspended);
    assert!(reopened.projects.contains_key("other"));
    Ok(())
}

#[test]
#[ignore = "requires generated synthetic history"]
fn suspended_automatic_project_requires_new_opt_in() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let trial = PathBuf::from(
        std::env::var_os("HYPERTRIAL_SYNTHETIC_TRIAL").ok_or("missing synthetic trial")?,
    );
    let source = trial.join("history/repo").canonicalize()?;
    let revision = checkout_revision(&source)?;
    let tmp = tempfile::tempdir()?;
    let owner = tmp.path().join("owner");
    let state = tmp.path().join("state");
    std::fs::DirBuilder::new().mode(0o700).create(&owner)?;
    super::tests::copy_tree(&trial.join("history/state"), &state)?;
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
    fs::DirBuilder::new().recursive(true).mode(0o700).create(
        PathBuf::from(cases)
            .join(&scope.target)
            .join(scope.revision.as_str()),
    )?;
    register_internal(&owner, &scope, vec![], true, |_| Ok(()))?;
    let path = owner.join(FEEDBACK);
    let alice = reviewer_keys::tests::make_key(tmp.path(), "alice");
    let bob = reviewer_keys::tests::make_key(tmp.path(), "bob");
    reviewer_keys::tests::enroll(&owner, "alice", &alice);
    reviewer_keys::tests::enroll(&owner, "bob", &bob);
    let mut registry = Registry::load(&path)?;
    registry
        .projects
        .insert("aaa-missing".into(), project(tmp.path()));
    policy::save_initialized(&path, REGISTRY, COMMITTED, &registry)?;
    let before = present(&owner, "owner/synthetic", |_| panic!("missing checkout"));
    assert!(before.is_err());
    suspend_with(&owner, "aaa-missing", |_| Ok(()))?;
    let after = present(&owner, "owner/synthetic", |_| panic!("no signed cases"));
    assert_eq!(after.unwrap_err().to_string(), "no registered candidates");
    let tip = load(&path)?.tip;
    suspend_with(&owner, &scope.target, |_| Ok(()))?;
    assert!(register_internal(&owner, &scope, vec![], true, |_| Err("cancelled".into())).is_err());
    assert!(Registry::load(&path)?.projects[&scope.target].suspended);
    register_with(&owner, &scope, vec![], |body| {
        assert_eq!(body["automatic_discovery"], false);
        Ok(())
    })?;
    let manual = Registry::load(&path)?;
    assert!(!manual.projects[&scope.target].suspended);
    assert!(!manual.projects[&scope.target].automatic);
    suspend_with(&owner, &scope.target, |_| Ok(()))?;
    let confirmed = Cell::new(false);
    register_internal(&owner, &scope, vec![], true, |body| {
        assert_eq!(body["target"], scope.target);
        assert_eq!(body["automatic_discovery"], true);
        confirmed.set(true);
        Ok(())
    })?;
    assert!(confirmed.get());
    assert!(!Registry::load(&path)?.projects[&scope.target].suspended);
    assert_eq!(load(&path)?.tip, tip);
    register_internal(&owner, &scope, vec![], true, |_| panic!("already opted in"))?;
    Ok(())
}
