use super::*;
use crate::review::Operation;
use hypertrial_contracts::Revision;

fn scope(root: &Path) -> Scope {
    let source = root.join("source");
    std::fs::create_dir_all(&source).unwrap();
    Scope {
        state: root.to_path_buf(),
        source,
        target: "queue".into(),
        revision: Revision::new(&"a".repeat(40)).unwrap(),
        network: Digest::of_bytes(b"test network"),
        repo: false,
        claim_count: 0,
    }
}

fn request(
    scope: &Scope,
    review: &Review,
    limit: usize,
    fast: u32,
    nightly: bool,
) -> Result<Request> {
    let settings = view(scope)?;
    Ok(Request {
        format: "hypertrial-review/1".into(),
        operation: Operation::UpdateSettings,
        claim: None,
        allow_held_feedback: false,
        proof_policy: None,
        feedback: None,
        settings: Some(Change {
            tip: field(&settings, "tip")?,
            week: settings["week"].as_u64().ok_or("week")?,
            weekly_limit: limit,
            fast_seconds: fast,
            nightly,
        }),
        reason: None,
        expected_log: Some(journal::read(scope, &review.history)?.digest.to_string()),
    })
}

#[test]
fn confirmed_settings_apply_timing_now_and_attention_next_week() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let tmp = tempfile::tempdir()?;
    let scope = scope(tmp.path());
    let review = Review::default();
    let req = request(&scope, &review, 5, 90, true)?;
    let result = update_with(&scope, &review, &req, "owner/test", |body| {
        assert_eq!(body["current_weekly_limit"], 3);
        assert_eq!(body["next_weekly_limit"], 5);
        assert_eq!(
            body["effective_week"],
            req.settings.as_ref().unwrap().week + 1
        );
        assert_eq!(body["target"], "queue");
        assert_eq!(body["fast_seconds"], 90);
        assert_eq!(body["nightly"], true);
        Ok(())
    })?;
    assert_eq!(result["recorded"], "update_settings");
    let settings = view(&scope)?;
    assert_eq!(settings["weekly_limit"], 3);
    assert_eq!(settings["next_weekly_limit"], 5);
    assert_eq!(settings["fast_seconds"], 90);
    assert_eq!(settings["nightly"], true);
    let policy = read(&tmp.path().join("owner-feedback-v1"))?.ok_or("policy")?;
    let now = week()?;
    assert_eq!(policy.limit(now), 3);
    assert_eq!(policy.limit(now + 1), 5);
    // A second change this week replaces the next week's allowance only.
    let req = request(&scope, &review, 2, 180, false)?;
    update_with(&scope, &review, &req, "owner/test", |_| Ok(()))?;
    let policy = read(&tmp.path().join("owner-feedback-v1"))?.ok_or("policy")?;
    assert_eq!(policy.limit(now), 3);
    assert_eq!(policy.limit(now + 1), 2);
    Ok(())
}

#[test]
fn settings_reject_stale_invalid_and_unconfirmed_requests() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let tmp = tempfile::tempdir()?;
    let scope = scope(tmp.path());
    let review = Review::default();
    let mut req = request(&scope, &review, 4, 120, false)?;
    let failed = update_with(&scope, &review, &req, "owner/test", |_| {
        Err("cancelled".into())
    });
    assert_eq!(failed.unwrap_err().to_string(), "cancelled");
    assert_eq!(view(&scope)?["next_weekly_limit"], 3);
    update_with(&scope, &review, &req, "owner/test", |_| Ok(()))?;
    assert!(
        update_with(&scope, &review, &req, "owner/test", |_| panic!(
            "stale prompt"
        ))
        .is_err()
    );
    req = request(&scope, &review, 4, 120, false)?;
    req.expected_log = Some(Digest::of_bytes(b"wrong log").to_string());
    assert!(update_with(&scope, &review, &req, "owner/test", |_| panic!("stale log")).is_err());
    req = request(&scope, &review, 4, 120, false)?;
    req.settings.as_mut().unwrap().week += 1;
    assert!(
        update_with(&scope, &review, &req, "owner/test", |_| panic!(
            "stale week"
        ))
        .is_err()
    );
    for (limit, seconds) in [(0, 120), (1001, 120), (1, 0), (1, 86401)] {
        let req = request(&scope, &review, limit, seconds, false)?;
        assert!(
            update_with(&scope, &review, &req, "owner/test", |_| panic!(
                "invalid settings"
            ))
            .is_err()
        );
    }
    assert_eq!(view(&scope)?["next_weekly_limit"], 4);
    Ok(())
}

#[test]
fn settings_recheck_pin_after_confirmation() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let tmp = tempfile::tempdir()?;
    let scope = scope(tmp.path());
    let review = Review::default();
    let req = request(&scope, &review, 4, 120, false)?;
    let error = update_with(&scope, &review, &req, "owner/test", |_| {
        // Simulate another process replacing the policy despite the held lock.
        let path = tmp.path().join("owner-feedback-v1");
        save(&path.join(NAME), &Policy::new(7))?;
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error.to_string(), "settings changed during confirmation");
    assert_eq!(view(&scope)?["weekly_limit"], 7);
    Ok(())
}

#[test]
fn owner_policy_rejects_insecure_noncanonical_and_corrupt_files() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let file = tmp.path().join(NAME);
    save(&file, &Policy::new(3))?;
    assert!(read(tmp.path())?.is_some());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
    assert!(read(tmp.path()).is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    fs::write(&file, b"{\"version\":1, \"initial\":3, \"history\":[]}")?;
    assert!(read(tmp.path()).is_err());
    fs::write(&file, b"not json")?;
    assert!(read(tmp.path()).is_err());
    Ok(())
}

#[test]
fn interrupted_marker_commit_needs_reconciliation_and_then_detects_loss() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let tmp = tempfile::tempdir()?;
    let scope = scope(tmp.path());
    let review = Review::default();
    let req = request(&scope, &review, 1, 90, true)?;
    update_with(&scope, &review, &req, "owner/test", |_| Ok(()))?;
    let path = tmp.path().join("owner-feedback-v1");
    fs::remove_file(path.join(REQUIRED))?;
    assert!(view(&scope).is_err());
    reconcile_marker(&path)?;
    assert_eq!(view(&scope)?["next_weekly_limit"], 1);
    fs::remove_file(path.join(NAME))?;
    assert!(read(&path).is_err());
    Ok(())
}

#[test]
fn first_write_recovery_restores_exact_confirmed_bytes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let expected = Policy::new(1);
    save(&transaction(dir, NAME), &expected)?;
    assert!(read(dir).is_err());
    reconcile_marker(dir)?;
    assert_eq!(read(dir)?.unwrap().pin()?, expected.pin()?);
    fs::remove_file(dir.join(NAME))?;
    assert!(read(dir).is_err());
    Ok(())
}
