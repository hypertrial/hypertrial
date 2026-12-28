use super::super::{handle, server};
use super::*;
use hypertrial_contracts::Revision;

fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let path = dst.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &path)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), path)?;
        } else {
            return Err("unexpected fixture link".into());
        }
    }
    Ok(())
}
fn read_json(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

#[test]
#[ignore = "requires a generated synthetic VM trial and the local browser tools"]
fn synthetic_ui_response_reaches_next_review() -> Result<()> {
    let trial = PathBuf::from(
        std::env::var_os("HYPERTRIAL_SYNTHETIC_TRIAL").ok_or("missing synthetic trial")?,
    );
    let receipt = read_json(&trial.join("synthetic-review.json"))?;
    assert_eq!(receipt["synthetic"], true);
    assert_eq!(receipt["reviewer_identity"], "synthetic_caller_supplied");
    assert_eq!(receipt["scope_holds"], json!([]));
    let history = trial.join("history");
    let tmp = tempfile::tempdir()?;
    let state = tmp.path().join("state");
    copy_tree(&history.join("state"), &state)?;
    assert!(!state.join("owner-feedback-v1").exists() && !state.join("review-v1").exists());
    let revisions: Vec<String> =
        serde_json::from_slice(&fs::read(history.join("revisions.json"))?)?;
    assert_eq!(revisions.len(), 8);
    let scope = |i: usize| -> Result<Scope> {
        let rev = &revisions[i];
        let revision = Revision::new(rev)?;
        let network = Store::open_read_only(&state, "waiting-queue")?
            .head(&revision)?
            .ok_or("missing head")?;
        Ok(Scope {
            state: state.clone(),
            target: "waiting-queue".into(),
            revision,
            network,
            source: history.join("trees").join(rev),
            repo: false,
            claim_count: 1,
        })
    };
    let view = |s: &Scope| {
        handle(
            s,
            br#"{"format":"hypertrial-review/1","operation":"get_guarantees"}"#,
            None,
        )
    };
    let cid = receipt["claim"].as_str().ok_or("no claim")?;
    let base = scope(0)?;
    let initial = view(&base)?;
    assert_eq!(
        initial["data"]["claims"][cid]["approval_ready"], true,
        "{}",
        initial["holds"]
    );
    let request = json!({"format":"hypertrial-review/1","operation":"approve","claim":cid,"expected_log":initial["log"],"reason":"Synthetic base requirement"});
    confirmation::SYNTHETIC_PIN.set(Some(base.network));
    handle(
        &base,
        &serde_json::to_vec(&request)?,
        Some("owner/synthetic-fixture"),
    )?;
    confirmation::SYNTHETIC_PIN.set(None);
    for i in 0..3 {
        assert_eq!(
            view(&scope(i)?)?["data"]["claims"][cid]["personal_approval"],
            true,
            "revision {i}"
        );
    }
    let bug = scope(3)?;
    let before = view(&bug)?;
    assert_eq!(before["network"], receipt["network"]);
    assert_eq!(before["data"]["claims"][cid]["personal_approval"], false);
    let case = trial.join("case");
    let input = Presentation {
        dir: &case,
        case: field(&receipt, "case_sha256")?,
        receipt: field(&receipt, "final_sha256")?,
        limit: 1,
        owner: "owner/synthetic-fixture",
    };
    let refused = Presentation {
        dir: &trial.join("disagreement"),
        receipt: field(&receipt, "disagreement_final_sha256")?,
        ..input
    };
    assert!(present_with(&bug, &refused, |_| panic!("disputed case")).is_err());
    assert!(present_with(&bug, &input, |_| Err("declined".into())).is_err());
    let shown = present_with(&bug, &input, |body| {
        assert_eq!(body["packet"], receipt["packet_sha256"]);
        assert_eq!(body["claim"], cid);
        Ok(())
    })?;
    assert_eq!(shown["permitted_to_block"], false);
    assert!(present_with(&bug, &input, |_| panic!("duplicate")).is_err());
    let visible = view(&bug)?;
    assert_eq!(visible["data"]["feedback"]["items"][0]["current"], true);
    let mut response = json!({"format":"hypertrial-review/1","operation":"fix","claim":cid,"reason":"Synthetic capacity repair",
            "expected_log":visible["log"],"feedback":{"tip":shown["tip"],"finding":shown["finding"],"seconds":42}});
    assert!(handle(&bug, &serde_json::to_vec(&response)?, None).is_err());
    // Simulate a concurrent ruling request after rendering the trusted prompt.
    // A separate copy keeps the two browser paths on the original decision tip.
    let concurrent = Scope {
        state: tmp.path().join("concurrent"),
        ..bug.clone()
    };
    copy_tree(&state, &concurrent.state)?;
    let pin = concurrent.pinned()?;
    let review = concurrent.load(&pin)?;
    let updated = answer_with(
        &concurrent,
        &review,
        &serde_json::from_value(response.clone())?,
        "owner/synthetic-fixture",
        |_| {
            let ask = json!({"format":"hypertrial-review/1","operation":"request_ruling","claim":cid,"reason":"Synthetic ruling request","expected_log":visible["log"]});
            handle(&concurrent, &serde_json::to_vec(&ask)?, None)?;
            Ok(())
        },
    );
    assert_eq!(updated.unwrap_err().to_string(), "decision changed");
    assert_eq!(view(&concurrent)?["data"]["feedback"]["tip"], shown["tip"]);
    response["feedback"]["tip"] = json!("0".repeat(64));
    confirmation::SYNTHETIC_PIN.set(Some(bug.network));
    assert!(
        handle(
            &bug,
            &serde_json::to_vec(&response)?,
            Some("owner/synthetic-fixture")
        )
        .is_err()
    );
    let finding = shown["finding"].as_str().ok_or("missing finding")?;
    let noise = Scope {
        state: tmp.path().join("noise"),
        ..bug.clone()
    };
    copy_tree(&state, &noise.state)?;
    server::browser_trial(&noise, finding, "not_useful")?;
    let paused = view(&noise)?;
    let feedback = &paused["data"]["feedback"];
    assert_eq!(feedback["behavior_changed_disabled"], true);
    assert_eq!(feedback["items"][0]["answer"], "not_useful");
    reenable_with(
        &dir(&noise, false)?.ok_or("no feedback")?,
        field(feedback, "tip")?,
        Digest::of_bytes(b"synthetic changed category"),
        "owner/synthetic-fixture",
        |_| Ok(()),
    )?;
    assert_eq!(
        view(&noise)?["data"]["feedback"]["behavior_changed_disabled"],
        false
    );
    server::browser_trial(&bug, finding, "fix")?;
    confirmation::SYNTHETIC_PIN.set(None);
    let next = view(&scope(4)?)?;
    assert_eq!(next["owner_session"], false);
    let row = &next["data"]["feedback"]["items"][0];
    assert_eq!(row["answer"], "fix");
    assert_eq!(row["seconds"], 42);
    assert_eq!(row["current"], false);
    assert_eq!(row["finding"], shown["finding"]);
    assert_eq!(view(&bug)?["log"], before["log"]);
    assert_eq!(view(&base)?["data"]["feedback"]["items"], json!([]));
    for i in 5..8 {
        assert_ne!(
            view(&scope(i)?)?["data"]["claims"][cid]["personal_approval"],
            true
        );
    }
    let dir = dir(&bug, false)?.ok_or("no journal")?;
    let path = tmp.path().join("rechecked");
    copy_tree(&trial.join("rechecked"), &path)?;
    copy_tree(&dir, &path.join("owner-feedback-v1"))?;
    let mut rechecked = scope(7)?;
    rechecked.state = path;
    rechecked.network = Store::open_read_only(&rechecked.state, "waiting-queue")?
        .head(&rechecked.revision)?
        .ok_or("missing replacement")?;
    assert_ne!(scope(7)?.network, rechecked.network);
    let current = view(&rechecked)?;
    assert!(
        current["data"]["claims"]
            .as_object()
            .is_some_and(|m| !m.is_empty())
    );
    assert_eq!(current["data"]["feedback"]["history_complete"], false);
    assert_eq!(current["data"]["feedback"]["items"], json!([]));
    let line = fs::read_to_string(dir.join("feedback.jsonl"))?;
    assert_eq!(line.lines().count(), 2);
    let event = feedback::decode(line.lines().last().unwrap().as_bytes())?;
    fs::write(dir.join(format!("{}.json", event.id)), b"{}")?;
    assert!(view(&bug).is_err());
    Ok(())
}

fn seed(dir: &Path, tag: &[u8], answer: bool) -> Result<Digest> {
    let id = Digest::of_bytes(tag);
    let confirmation = Digest::of_bytes(b"synthetic confirmation");
    let mut tip = Digest::of_bytes(b"");
    let mut e = Event {
        version: VERSION,
        id: tip,
        week: week()?,
        sequence: 1,
        kind: Kind::Shown {
            finding: id,
            category: Category::BehaviorChanged,
            confirmation,
        },
    };
    let mut body = json!({"finding":id,"weekly_limit":2,"feedback_tip":tip,"disposition":confirmation,"target":"queue","revision":"rev","network":id,"claim":"c"});
    retain(dir, &mut e, body.clone(), |_| Ok(()))?;
    tip = feedback::append(dir, tip, &e, 2, &|e| receipt(dir, e).is_ok())?;
    if answer {
        e.kind = Kind::Answered {
            finding: id,
            answer: Answer::NotUseful,
            seconds: 7,
        };
        e.sequence += 1;
        body["feedback_tip"] = json!(tip);
        retain(dir, &mut e, body, |_| Ok(()))?;
        tip = feedback::append(dir, tip, &e, 2, &|e| receipt(dir, e).is_ok())?;
    }
    Ok(tip)
}

#[test]
fn reenable_requires_a_reviewed_revision_and_preserves_usage() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().canonicalize()?;
    let tip = seed(&path, b"test", true)?;
    let rev = Digest::of_bytes(b"new category");
    assert!(load(&path)?.disabled);
    assert!(reenable_with(&path, rev, rev, "synthetic", |_| panic!("stale")).is_err());
    assert!(reenable_with(&path, tip, rev, "synthetic", |_| Err("declined".into())).is_err());
    assert_eq!(load(&path)?.tip, tip);
    let updated = reenable_with(&path, tip, rev, "synthetic", |body| {
        assert_eq!(body["category_revision"], rev.to_string());
        Ok(())
    })?;
    let ledger = load(&path)?;
    assert!(!ledger.disabled && ledger.changes.contains(&rev));
    assert_eq!(ledger.tip, field(&updated, "tip")?);
    assert!(reenable_with(&path, ledger.tip, rev, "synthetic", |_| panic!("duplicate")).is_err());
    let (_, report) = feedback::read(&path, 2, &|e| receipt(&path, e).is_ok())?;
    assert_eq!(report.category(Category::BehaviorChanged).shown, 1);
    assert_eq!(report.review_seconds(), 7);
    assert!(!report.category(Category::BehaviorChanged).earned);
    Ok(())
}

#[test]
fn a_valid_receipt_from_another_history_cannot_be_spliced_in() -> Result<()> {
    let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let a = root.join("a");
    let b = root.join("b");
    fs::create_dir(&a)?;
    fs::create_dir(&b)?;
    let _ = seed(&a, b"a", false)?;
    let _ = seed(&b, b"b", false)?;
    let id = Digest::of_bytes(b"third");
    let mut e = Event {
        version: VERSION,
        id,
        week: week()?,
        sequence: 2,
        kind: Kind::Shown {
            finding: id,
            category: Category::BehaviorChanged,
            confirmation: id,
        },
    };
    let body = json!({"finding":id,"weekly_limit":2,"feedback_tip":load(&a)?.tip,"disposition":id});
    retain(&a, &mut e, body, |_| Ok(()))?;
    let file = format!("{}.json", e.id);
    fs::copy(a.join(&file), b.join(file))?;
    for dir in [&a, &b] {
        feedback::append(dir, load(dir)?.tip, &e, 2, &|event| {
            receipt(dir, event).is_ok()
        })?;
    }
    assert_eq!(load(&a)?.order.len(), 2);
    assert!(load(&b).is_err());
    Ok(())
}
