use super::*;
use hypertrial_orchestration::store::{NetworkManifest, NetworkOrigin};
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

thread_local! {
    pub(super) static EXPORTS: Cell<usize> = const { Cell::new(0) };
    pub(super) static READS: Cell<usize> = const { Cell::new(0) };
}

fn fixture(root: &std::path::Path) -> Result<Scope> {
    let source = root.join("source");
    fs::create_dir(&source)?;
    fs::write(source.join("sample.py"), b"value = 1\n")?;
    let snapshot = Snapshot::copy_directory(&source, &root.join("snapshot"))?;
    let revision = Revision::new(&"a".repeat(40))?;
    let state = root.join("state");
    let store = Store::create(&state, "sample")?;
    let network = store.write_network(&NetworkManifest {
        revision: revision.clone(),
        origin: NetworkOrigin::Commit,
        snapshot_digest: snapshot.digest(),
        previous: None,
        records: vec![],
    })?;
    let report = store.put_report(&serde_json_canonicalizer::to_vec(&json!({
        "format":hypertrial_orchestration::report::FORMAT, "revision":revision.as_str(),
        "network":network, "run":null,"findings":[]
    }))?)?;
    store.set_head_reported(&revision, &network, &report)?;
    Ok(Scope {
        state,
        target: "sample".into(),
        revision,
        network,
        source,
        repo: false,
        claim_count: 0,
    })
}

#[test]
fn limited_summary_with_invalid_timing_has_no_credit_or_extra_authority() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let tmp = tempfile::tempdir()?;
    let scope = fixture(tmp.path())?;
    let strict = br#"{"format":"hypertrial-review/1","operation":"get_guarantees"}"#;
    let limited = br#"{"format":"hypertrial-review/1","operation":"get_guarantees","allow_held_feedback":true}"#;
    let original = handle(&scope, strict, None)?;
    assert_eq!(original["data"].get("timing"), Some(&Value::Null));
    let dir = scope.state.join("sweep-timing-v1");
    fs::create_dir(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))?;
    let check = || -> Result<()> {
        assert!(handle(&scope, strict, None).is_err());
        let shown = handle(&scope, limited, None)?;
        assert_eq!(shown["data"]["timing_held"], true);
        assert!(shown["data"].get("timing").is_none());
        assert_eq!(shown["data"]["claims"], original["data"]["claims"]);
        assert_eq!(shown["log"], original["log"]);
        assert!(shown["data"].get("settings").is_none());
        assert_eq!(shown["permitted_to_block"], false);
        Ok(())
    };
    check()?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let key =
        serde_json_canonicalizer::to_vec(&json!([scope.target, scope.revision, scope.network]))?;
    let timing = dir.join(format!("{}.json", Digest::of_bytes(&key)));
    fs::write(&timing, b"broken")?;
    fs::set_permissions(&timing, fs::Permissions::from_mode(0o600))?;
    check()?;
    fs::remove_file(timing)?;
    assert_eq!(handle(&scope, strict, None)?, original);
    Ok(())
}

#[test]
fn owner_summary_replays_journal_once_and_does_not_cache_between_requests() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let tmp = tempfile::tempdir()?;
    let scope = fixture(tmp.path())?;
    let path = scope.state.join("owner-feedback-v1");
    fs::DirBuilder::new().mode(0o700).create(&path)?;
    let query = br#"{"format":"hypertrial-review/1","operation":"get_guarantees"}"#;
    READS.set(0);
    EXPORTS.set(0);
    let response = handle(&scope, query, Some("owner/test"))?;
    assert_eq!(READS.get(), 1);
    assert_eq!(EXPORTS.get(), 1);
    assert_eq!(response["data"]["settings"]["used"], 0);
    assert_eq!(response["data"]["settings"]["weekly_limit"], 3);
    assert!(
        handle(&scope, query, None)?["data"]
            .get("settings")
            .is_none()
    );
    assert_eq!(READS.get(), 2);
    assert_eq!(EXPORTS.get(), 2);
    fs::write(scope.source.join("sample.py"), b"value = 2\n")?;
    assert!(handle(&scope, query, Some("owner/test")).is_err());
    Ok(())
}

#[test]
fn timing_hold_suppresses_credit_for_current_feedback_only() {
    let timing = json!({"timely_delivery":true});
    let mut data = json!({"feedback":{"items":[
        {"current":true,"timing":timing},
        {"current":false,"timing":timing}
    ]}});
    hold_timing(&mut data);
    assert_eq!(data["timing_held"], true);
    assert!(data["feedback"]["items"][0]["timing"].is_null());
    assert_eq!(data["feedback"]["items"][1]["timing"], timing);
}
