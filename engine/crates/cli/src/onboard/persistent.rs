//! Persist a held draft as a pinned review network. The draft has no authority.
use super::*;
use hypertrial_adapters::CheckRun;
use hypertrial_contracts::{
    Basis, Claim, ClaimStatus, Common, Network, Obligation, Provenance, Statement,
};
use hypertrial_orchestration::store::{NetworkManifest, NetworkOrigin, Previous, RecordRef, Store};
use hypertrial_repository::Snapshot;
use std::path::PathBuf;

pub(super) struct Config {
    state: PathBuf,
    target: String,
    previous: Option<Previous>,
}

pub(super) fn arguments(args: &[OsString]) -> Result<(Option<Config>, &[OsString])> {
    if args.first().is_none_or(|v| v != "--state") {
        return Ok((None, args));
    }
    let [_, state, target_flag, target, tail @ ..] = args else {
        return Err("expected --state DIR --target NAME [--previous REV NETWORK]".into());
    };
    if target_flag != "--target" {
        return Err("expected target".into());
    }
    let target = target.to_str().ok_or("invalid target")?.to_owned();
    crate::commands::valid_target(&target).map_err(|e| e.message)?;
    let (previous, rest) = if tail.first().is_some_and(|v| v == "--previous") {
        let [_, rev, network, rest @ ..] = tail else {
            return Err("missing predecessor pins".into());
        };
        (
            Some(Previous {
                revision: Revision::new(rev.to_str().ok_or("invalid predecessor")?)?,
                network: Digest::from_hex(network.to_str().ok_or("invalid network")?)?,
            }),
            rest,
        )
    } else {
        (None, tail)
    };
    Ok((
        Some(Config {
            state: state.into(),
            target,
            previous,
        }),
        rest,
    ))
}

pub(super) struct Observed<'a> {
    pub prefix: &'a str,
    pub draft: &'a Draft,
    pub check: &'a hypertrial_contracts::Check,
    pub run: &'a CheckRun,
    pub sources: &'a [Record],
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn save(
    config: Config,
    repo: &Repository,
    revision: &Revision,
    snapshot: &Snapshot,
    draft: &Draft,
    check: &hypertrial_contracts::Check,
    run: &CheckRun,
    tests: &Value,
    receipt: &Value,
    input: Digest,
    image: &str,
) -> Result<Value> {
    save_all(
        config,
        repo,
        revision,
        snapshot,
        &[Observed {
            prefix: "draft",
            draft,
            check,
            run,
            sources: &[],
        }],
        &json!({"draft_sha256":input,"existing_tests":tests,"receipt":receipt}),
        image,
    )
}

pub(super) fn save_all(
    config: Config,
    repo: &Repository,
    revision: &Revision,
    snapshot: &Snapshot,
    observations: &[Observed<'_>],
    onboarding: &Value,
    image: &str,
) -> Result<Value> {
    let state = std::fs::canonicalize(&config.state)?;
    // Reject overlapping store and checkout paths before Store::create writes anything.
    let checkout = std::fs::canonicalize(repo.root())?;
    let target_store = crate::commands::resolve(&state.join("targets").join(&config.target))?;
    if state.starts_with(&checkout)
        || target_store.starts_with(&checkout)
        || checkout.starts_with(&target_store)
    {
        return Err("state store overlaps target repository".into());
    }
    let tree = snapshot_digest(snapshot.root())?;
    if observations.is_empty()
        || observations.iter().any(|o| o.run.snapshot_digest != tree)
        || onboarding["existing_tests"]["snapshot_digest"] != tree.to_string()
    {
        return Err("observations do not match snapshot".into());
    }
    let store = Store::create(&state, &config.target)?;
    if !store.verify().ok() {
        return Err("store failed integrity verification".into());
    }
    if store.head(revision)?.is_some() {
        return Err("revision already has a head".into());
    }
    match &config.previous {
        Some(previous) => {
            if repo.parents(revision)?.first() != Some(&previous.revision)
                || store.head(&previous.revision)? != Some(previous.network)
            {
                return Err("predecessor must be the pinned first parent head".into());
            }
        }
        None if !store.heads()?.is_empty() => {
            return Err("existing history requires predecessor pins".into());
        }
        None => {}
    }
    let mut records = Vec::new();
    for item in observations {
        let Observed {
            draft,
            check,
            run,
            prefix,
            sources,
        } = *item;
        let id = |suffix: &str| format!("{prefix}-{suffix}");
        let statement = Statement {
            subject: Symbol::new(&draft.subject)?,
            condition: Text::new(&draft.condition)?,
            guarantee: Text::new(&draft.guarantee)?,
        };
        let common = |id: &str| -> Result<Common> {
            Ok(Common {
                id: RecordId::new(&format!("{prefix}-{id}"))?,
                revision: revision.clone(),
                provenance: Provenance::AgentDraft,
            })
        };
        let claim = Claim::new(
            common("claim")?,
            statement.subject.clone(),
            Basis::Inferred,
            ClaimStatus::Proposed,
            statement.clone(),
        )?;
        let obligation = Obligation::new(common("obligation")?, statement);
        let mut result = run.result.clone();
        // Execution results are engine observations, independent of the draft's origin.
        result.common.provenance = Provenance::Engine;
        if Digest::of_bytes(&run.log) != result.log_digest || result.common.revision != *revision {
            return Err("observation log does not match result".into());
        }
        records.extend([
            Record::Claim(claim),
            Record::Obligation(obligation),
            Record::Check(check.clone()),
            Record::Result(result.clone()),
        ]);
        records.extend_from_slice(sources);
        for (kind, from, to) in [
            ("derives", "claim", "obligation"),
            ("discharges", "check", "obligation"),
            ("evidences", "result", "check"),
        ] {
            records.push(Record::from_value(&json!({"type":kind,"id":id(kind),"revision":revision,"provenance":"engine","from":id(from),"to":id(to)}))?);
        }
    }
    Network::new(records.clone())?;
    for item in observations {
        store.put_log(&item.run.log)?;
    }
    let mut refs = Vec::new();
    for r in records {
        refs.push(RecordRef {
            id: r.id().clone(),
            digest: store.put_record(&r)?,
        });
    }
    refs.sort_by(|a, b| a.id.cmp(&b.id));
    let manifest = NetworkManifest {
        revision: revision.clone(),
        origin: NetworkOrigin::Commit,
        snapshot_digest: snapshot.digest(),
        previous: config.previous,
        records: refs,
    };
    let network = store.write_network(&manifest)?;
    let report = json!({"format":hypertrial_orchestration::report::FORMAT,"run":null,"revision":revision,"network":network,
        "environment":{"harness_sha256":Digest::of_bytes(hypertrial_adapters::PYTHON_SOURCE),"image_id":image},
        "spent_usd":"0.000000","findings":[],"unchecked":[],"missing_sources":[],"suspected":[],"sources_cut_off":[],
        "identity":null,"search":null,"missing_claims":null,"sources_disagree":null,"gaps":[],"new_checks":null,
        "error":{"stage":"agent_draft_review","spent":"0.000000","reason":"Draft intent and source support have not been reviewed"},
        "limits":["Unapproved agent draft", "A test observation does not establish intended behavior", "Cooperative target only"],
        "onboarding":onboarding});
    let report = store.put_report(&serde_json_canonicalizer::to_vec(&report)?)?;
    if snapshot_digest(snapshot.root())? != tree {
        return Err("snapshot changed during onboarding".into());
    }
    store.set_head_reported(revision, &network, &report)?;
    if !store.verify().ok() {
        return Err("stored onboarding did not verify".into());
    }
    Ok(
        json!({"target":config.target,"network":network,"report":report,"claim":(observations.len()==1).then_some("draft-claim"),"hold":"incomplete_update"}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(repo: &Path, args: &[&str]) -> Result<String> {
        let output = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).to_string().into());
        }
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }
    fn commit(repo: &Path, text: &str) -> Result<Revision> {
        std::fs::write(repo.join("item.py"), text)?;
        git(repo, &["add", "item.py"])?;
        git(
            repo,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-m",
                "test",
            ],
        )?;
        Ok(Revision::new(&git(repo, &["rev-parse", "HEAD"])?)?)
    }
    fn draft(rev: &Revision) -> Result<(Draft, hypertrial_contracts::Check)> {
        let step = json!({"call":{"operation":"queue.Queue.enqueue","args":[1]},"expect":{"returns":null},"observations":[]});
        let data = json!({"format":"hypertrial-agent-draft/1","package":"queue","subject":"queue.Queue.enqueue",
            "condition":"an item is added","guarantee":"the item is retained","body":{"steps":[step]},
            "failing_control":{"steps":[step]},"witness":{"steps":[step]}});
        let bytes = serde_json::to_vec(&data)?;
        read_draft(bytes.as_slice(), Digest::of_bytes(&bytes), rev)
    }
    fn save_fixture(
        state: &Path,
        repo: &Repository,
        rev: &Revision,
        previous: Option<Previous>,
    ) -> Result<Value> {
        let temp = tempfile::tempdir()?;
        let snapshot = repo.export(rev, &temp.path().join("snapshot"))?;
        let (draft, check) = draft(rev)?;
        let log = b"synthetic test log".to_vec();
        let result = Record::from_value(
            &json!({"type":"result","id":"draft-result","revision":rev,"provenance":"engine",
            "outcome":"passed","control_outcome":"failed","witness_reached":true,"artifact":"source","method":"trace",
            "coverage":{"degree":"sampled","reached":["queue.Queue.enqueue"],"gaps":[]},"correspondence":"tested","log_digest":Digest::of_bytes(&log)}),
        )?;
        let Record::Result(result) = result else {
            return Err("bad fixture".into());
        };
        let tree = snapshot_digest(snapshot.root())?;
        let run = CheckRun {
            result,
            log,
            snapshot_digest: tree,
        };
        save(
            Config {
                state: state.into(),
                target: "queue".into(),
                previous,
            },
            repo,
            rev,
            &snapshot,
            &draft,
            &check,
            &run,
            &json!({"snapshot_digest":tree}),
            &json!({}),
            Digest::of_bytes(b"draft"),
            "sha256:test",
        )
    }
    #[test]
    fn rejects_store_checkout_collisions_without_writing() -> Result<()> {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        for nested in [false, true] {
            let tmp = tempfile::tempdir()?;
            let state = tmp.path();
            let store = state.join("targets/queue");
            let source = if nested {
                store.join("repo")
            } else {
                store.clone()
            };
            std::fs::create_dir_all(&source)?;
            git(&source, &["init"])?;
            let rev = commit(&source, "first")?;
            let before = git(&source, &["status", "--porcelain", "--untracked-files=all"])?;
            let repo = Repository::open(&source)?;
            assert!(save_fixture(state, &repo, &rev, None).is_err());
            assert_eq!(
                before,
                git(&source, &["status", "--porcelain", "--untracked-files=all"])?
            );
            assert!(!store.join("ids.json").exists());
            assert!(!store.join("objects").exists());
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn rejects_aliased_store_checkout_without_writing() -> Result<()> {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        for target_alias in [false, true] {
            let tmp = tempfile::tempdir()?;
            let state = tmp.path().join("state");
            let source = tmp.path().join("source");
            std::fs::create_dir(&state)?;
            std::fs::create_dir(&source)?;
            git(&source, &["init"])?;
            let rev = commit(&source, "first")?;
            if target_alias {
                std::fs::create_dir(state.join("targets"))?;
                std::os::unix::fs::symlink(&source, state.join("targets/queue"))?;
            } else {
                std::os::unix::fs::symlink(&source, state.join("targets"))?;
            }
            let before = git(&source, &["status", "--porcelain", "--untracked-files=all"])?;
            let repo = Repository::open(&source)?;
            assert!(save_fixture(&state, &repo, &rev, None).is_err());
            assert_eq!(
                before,
                git(&source, &["status", "--porcelain", "--untracked-files=all"])?
            );
            assert!(!source.join("queue").exists());
            assert!(!source.join("ids.json").exists());
            assert!(!source.join("objects").exists());
        }
        Ok(())
    }

    #[test]
    fn stored_agent_draft_remains_held_and_requires_the_pinned_parent() -> Result<()> {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        let tmp = tempfile::tempdir()?;
        let source = tmp.path().join("source");
        let state = tmp.path().join("state");
        std::fs::create_dir(&source)?;
        std::fs::create_dir(&state)?;
        git(&source, &["init"])?;
        let first = commit(&source, "first")?;
        let second = commit(&source, "second")?;
        let repo = Repository::open(&source)?;
        let saved = save_fixture(&state, &repo, &first, None)?;
        let pin = Digest::from_hex(saved["network"].as_str().ok_or("network")?)?;
        let store = Store::open_read_only(&state, "queue")?;
        let report: Value = serde_json::from_slice(
            &hypertrial_orchestration::report::stored_report(&store, &first)?,
        )?;
        assert_eq!(report["error"]["stage"], "agent_draft_review");
        let (network, _) = store.load_network(&first)?;
        for id in ["draft-claim", "draft-check", "draft-obligation"] {
            assert_eq!(
                network
                    .get(&RecordId::new(id)?)
                    .ok_or("record")?
                    .common()
                    .provenance,
                Provenance::AgentDraft
            );
        }
        assert!(store.verify().ok());
        drop(store);
        assert!(save_fixture(&state, &repo, &second, None).is_err());
        assert!(
            save_fixture(
                &state,
                &repo,
                &second,
                Some(Previous {
                    revision: first.clone(),
                    network: Digest::of_bytes(b"wrong")
                })
            )
            .is_err()
        );
        let next = save_fixture(
            &state,
            &repo,
            &second,
            Some(Previous {
                revision: first.clone(),
                network: pin,
            }),
        )?;
        let store = Store::open_read_only(&state, "queue")?;
        let (_, manifest) = store.load_network(&second)?;
        assert_eq!(
            manifest.previous,
            Some(Previous {
                revision: first,
                network: pin
            })
        );
        assert_eq!(store.head(&second)?.unwrap().to_string(), next["network"]);
        assert!(store.verify().ok());
        Ok(())
    }
}
