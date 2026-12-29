use super::*;
use hypertrial_orchestration::store::{NetworkManifest, NetworkOrigin};

fn git_write(path: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(path)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .args(args)
        .status()
        .unwrap();
    assert!(status.success());
}

fn fixture() -> Result<(tempfile::TempDir, PathBuf, PathBuf, PathBuf)> {
    let root = tempfile::tempdir()?;
    let repo = root.path().join("repo");
    fs::create_dir(&repo)?;
    git_write(&repo, &["init", "-q"]);
    fs::write(repo.join("queue.py"), "value = 1\n")?;
    git_write(&repo, &["add", "queue.py"]);
    git_write(&repo, &["commit", "-q", "-m", "first"]);
    let step = json!({"call":{"operation":"queue.Queue.enqueue","args":[1]},
        "expect":{"returns":null},"observations":[]});
    let draft = json!({"format":"hypertrial-agent-draft/1","package":"queue",
        "subject":"queue.Queue.enqueue","condition":"an item is added",
        "guarantee":"the item is retained","body":{"steps":[step]},
        "failing_control":{"steps":[step]},"witness":{"steps":[step]}});
    let draft_path = root.path().join("draft.json");
    fs::write(&draft_path, serde_json::to_vec(&draft)?)?;
    Ok((root, repo, draft_path, PathBuf::from("a".repeat(64))))
}

fn args(draft: &Path, image: &Path, abandon: bool) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        "init".into(),
        "--draft".into(),
        draft.into(),
        "--image".into(),
        format!("sha256:{}", image.display()).into(),
    ];
    if abandon {
        args.push("--abandon".into());
    }
    args.extend([
        "--unittest".into(),
        "test_queue.QueueTests.test_full".into(),
    ]);
    args
}

#[test]
fn init_pins_the_commit_and_preserves_old_configuration_when_abandoned() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let (root, repo, draft, image) = fixture()?;
    let app = root.path().join("application");
    let input = args(&draft, &image, false);
    fs::write(repo.join("queue.py"), "changed\n")?;
    let sentinel = root.path().join("filter-executed");
    git_write(
        &repo,
        &[
            "config",
            "filter.preview-check.clean",
            &format!("touch {}", sentinel.display()),
        ],
    );
    fs::write(
        repo.join(".git/info/attributes"),
        "queue.py filter=preview-check\n",
    )?;
    let first = init(&input, &repo, &app)?;
    assert_eq!(first["initialized"], true);
    assert!(
        first["message"]
            .as_str()
            .unwrap()
            .contains("Uncommitted changes")
    );
    assert!(init(&input, &repo, &app).is_err());
    let project = project_path(&projects(&app, false)?, &checkout(&repo)?.0)?;
    let before = fs::read(project.join("config.json"))?;
    assert!(review(&repo, &app, false).is_err());
    fs::write(project.join("state/saved-evidence"), b"keep")?;
    let replaced = init(&args(&draft, &image, true), &repo, &app)?;
    assert!(
        !sentinel.exists(),
        "preview must not run a checkout filter on the host"
    );
    let archives: Vec<_> = fs::read_dir(app.join("projects"))?
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("abandoned-")
        })
        .collect();
    assert_eq!(archives.len(), 1);
    assert_eq!(
        PathBuf::from(replaced["archived"].as_str().unwrap()).canonicalize()?,
        archives[0].canonicalize()?
    );
    assert_eq!(fs::read(archives[0].join("config.json"))?, before);
    assert_eq!(fs::read(archives[0].join("draft.json"))?, fs::read(draft)?);
    assert_eq!(fs::read(archives[0].join("state/saved-evidence"))?, b"keep");
    Ok(())
}

#[test]
fn stored_review_uses_pinned_configuration_and_rejects_an_unreviewed_commit() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let (root, repo, draft, image) = fixture()?;
    let app = root.path().join("application");
    init(&args(&draft, &image, false), &repo, &app)?;
    let (repository, revision) = checkout(&repo)?;
    let project = project_path(&projects(&app, false)?, &repository)?;
    let state = project.join("state");
    let (config, _) = load(&project, &repository)?;
    let store = Store::create(&state, TARGET)?;
    let manifest = NetworkManifest {
        revision: revision.clone(),
        origin: NetworkOrigin::Commit,
        snapshot_digest: Digest::of_bytes(b"fixture"),
        previous: None,
        records: vec![],
    };
    let network = store.write_network(&manifest)?;
    let report = json!({"format":hypertrial_orchestration::report::FORMAT,
        "revision":revision.as_str(),"network":network,"run":null,
        "environment":{"image_id":config.image},
        "onboarding":{"draft_sha256":config.draft,"existing_tests":{"image_id":config.image,
            "harness_digest":Digest::of_bytes(hypertrial_adapters::existing_tests::HARNESS),
            "input_digest":Digest::of_bytes(&serde_json::to_vec(&config.tests)?),
            "tests":[{"id":config.tests[0],"outcome":"passed"}]}}});
    let report = store.put_report(&serde_json_canonicalizer::to_vec(&report)?)?;
    store.set_head_reported(&revision, &network, &report)?;
    drop(store);
    let scope = review(&repo, &app, false)?;
    assert_eq!(scope[3], revision.as_str());
    assert_eq!(scope[4], OsString::from(network.to_string()));
    assert_eq!(review(&repo, &app, true)?, scope);
    fs::write(project.join("draft.json"), "{}")?;
    assert!(review(&repo, &app, false).is_err());
    fs::copy(&draft, project.join("draft.json"))?;
    fs::set_permissions(
        project.join("draft.json"),
        fs::Permissions::from_mode(0o600),
    )?;
    fs::write(repo.join("queue.py"), "value = 2\n")?;
    git_write(&repo, &["add", "queue.py"]);
    git_write(&repo, &["commit", "-q", "-m", "second"]);
    assert!(review(&repo, &app, false).is_err());
    fs::write(repo.join("queue.py"), "value = 3\n")?;
    git_write(&repo, &["add", "queue.py"]);
    git_write(&repo, &["commit", "-q", "-m", "third"]);
    assert!(review(&repo, &app, true).is_err());
    Ok(())
}

#[test]
fn configuration_rejects_repeated_tests_and_insecure_paths() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let (root, repo, draft, image) = fixture()?;
    let app = root.path().join("application");
    let mut duplicate = args(&draft, &image, false);
    duplicate.push("test_queue.QueueTests.test_full".into());
    assert!(init(&duplicate, &repo, &app).is_err());
    assert!(!app.exists());
    let mut excessive = args(&draft, &image, false);
    *excessive.last_mut().unwrap() = "x".repeat(257).into();
    assert!(init(&excessive, &repo, &app).is_err());
    init(&args(&draft, &image, false), &repo, &app)?;
    let project = project_path(&projects(&app, false)?, &checkout(&repo)?.0)?;
    let before = fs::read(project.join("config.json"))?;
    let mut invalid = args(&draft, &image, true);
    *invalid.last_mut().unwrap() = "../malformed".into();
    assert!(init(&invalid, &repo, &app).is_err());
    assert_eq!(fs::read(project.join("config.json"))?, before);
    let mut changed: Value = serde_json::from_slice(&before)?;
    changed["pytest"] = json!(true);
    fs::write(project.join("config.json"), serde_json::to_vec(&changed)?)?;
    assert!(review(&repo, &app, false).is_err());
    fs::write(project.join("config.json"), before)?;
    fs::set_permissions(
        project.join("config.json"),
        fs::Permissions::from_mode(0o644),
    )?;
    assert!(review(&repo, &app, false).is_err());
    Ok(())
}

#[test]
fn interrupted_first_store_explains_how_to_preserve_and_restart() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let (root, repo, draft, image) = fixture()?;
    let app = root.path().join("application");
    init(&args(&draft, &image, false), &repo, &app)?;
    let (repository, _) = checkout(&repo)?;
    let project = project_path(&projects(&app, false)?, &repository)?;
    drop(Store::create(&project.join("state"), TARGET)?);
    let error = review(&repo, &app, true).unwrap_err().to_string();
    assert!(error.contains("init --abandon"), "{error}");
    assert!(project.join("state/targets/preview").exists());
    Ok(())
}
