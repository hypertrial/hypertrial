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

// Capture names and content as well as bytes, so added or removed files cannot
// disappear from the evidence comparison. Refuse unexpected links and devices.
fn fixture_files(root: &Path) -> Result<BTreeMap<PathBuf, Digest>> {
    fn visit(root: &Path, path: &Path, files: &mut BTreeMap<PathBuf, Digest>) -> Result<()> {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                visit(root, &path, files)?;
            } else if kind.is_file() {
                files.insert(
                    path.strip_prefix(root)?.to_owned(),
                    Digest::of_bytes(&fs::read(&path)?),
                );
            } else {
                return Err("unexpected fixture link or special file".into());
            }
        }
        Ok(())
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files)?;
    Ok(files)
}

#[test]
#[ignore = "requires the isolated synthetic two-case trial"]
fn synthetic_two_case_presentation_respects_attention_limit() -> Result<()> {
    let trial = PathBuf::from(
        std::env::var_os("HYPERTRIAL_SYNTHETIC_TRIAL").ok_or("missing synthetic trial")?,
    );
    let receipt = read_json(&trial.join("synthetic-review.json"))?;
    assert_eq!(receipt["synthetic"], true);
    assert_eq!(receipt["scope_holds"], json!([]));
    let other = &receipt["second_case"];
    let first_check = receipt["check"].as_str().ok_or("missing first check")?;
    let other_check = other["check"].as_str().ok_or("missing second check")?;
    assert_ne!(first_check, other_check);
    let first_case = trial.join("case");
    let second_case = trial.join("second-case");
    let tmp = tempfile::tempdir()?;
    let state = tmp.path().join("state");
    copy_tree(&trial.join("history/state"), &state)?;
    let revision = Revision::new(receipt["revision"].as_str().ok_or("missing revision")?)?;
    let scope = Scope {
        state,
        target: receipt["target"].as_str().ok_or("missing target")?.into(),
        network: field(&receipt, "network")?,
        source: trial.join("history/trees").join(revision.as_str()),
        revision,
        repo: false,
        claim_count: 1,
    };
    // Submit lower-priority case first to check ranking rather than input order.
    let cases = [
        Case {
            dir: &second_case,
            case: field(other, "case_sha256")?,
            receipt: field(other, "final_sha256")?,
        },
        Case {
            dir: &first_case,
            case: field(&receipt, "case_sha256")?,
            receipt: field(&receipt, "final_sha256")?,
        },
    ];
    let calls = std::cell::Cell::new(0);
    let shown = present_batch(&scope, &cases, 1, "owner/synthetic-fixture", |body| {
        calls.set(calls.get() + 1);
        assert_eq!(body["queue_binding"]["queue_count"], 2);
        assert_eq!(body["check"], first_check);
        assert_eq!(body["packet"], receipt["packet_sha256"]);
        assert_eq!(body["suggested_fix"], "Restore the capacity guard");
        let text = serde_json::to_string(body)?;
        for secret in [
            other_check,
            other["packet_sha256"]
                .as_str()
                .ok_or("missing second packet")?,
            "Restore the full queue size",
        ] {
            assert!(!text.contains(secret), "deferred case disclosed in prompt");
        }
        Ok(())
    })?;
    assert_eq!(calls.get(), 1);
    assert_eq!(shown["check"], first_check);
    assert_eq!(shown["rank"], 1);
    assert_eq!(shown["permitted_to_block"], false);
    let path = dir(&scope, false)?.ok_or("missing journal")?;
    let ledger = load(&path)?;
    assert_eq!(ledger.order.len(), 1);
    assert_eq!(ledger.limit, Some(1));
    assert_eq!(
        present_batch(&scope, &cases, 1, "owner/synthetic-fixture", |_| panic!(
            "weekly limit"
        ))
        .unwrap_err()
        .to_string(),
        "no finding eligible within weekly limit"
    );
    assert_eq!(load(&path)?.order.len(), 1);

    // A separate unmodified history proves the deferred case is deliverable.
    let fresh = Scope {
        state: tmp.path().join("limit-two"),
        ..scope.clone()
    };
    copy_tree(&trial.join("history/state"), &fresh.state)?;
    let first = present_batch(&fresh, &cases, 2, "owner/synthetic-fixture", |body| {
        assert_eq!(body["check"], first_check);
        Ok(())
    })?;
    assert_eq!(first["check"], first_check);
    let second = present_batch(&fresh, &cases, 2, "owner/synthetic-fixture", |body| {
        assert_eq!(body["check"], other_check);
        assert_eq!(body["suggested_fix"], "Restore the full queue size");
        Ok(())
    })?;
    assert_eq!(second["check"], other_check);
    assert_eq!(second["rank"], 1);
    let fresh_path = dir(&fresh, false)?.ok_or("missing second journal")?;
    assert_eq!(load(&fresh_path)?.order.len(), 2);
    Ok(())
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
    let repeated = [
        Case {
            dir: input.dir,
            case: input.case,
            receipt: input.receipt,
        },
        Case {
            dir: input.dir,
            case: input.case,
            receipt: input.receipt,
        },
    ];
    assert!(
        present_batch(&bug, &repeated, 1, input.owner, |_| panic!(
            "duplicate batch"
        ))
        .is_err()
    );
    let mixed = [
        Case {
            dir: input.dir,
            case: input.case,
            receipt: input.receipt,
        },
        Case {
            dir: refused.dir,
            case: refused.case,
            receipt: refused.receipt,
        },
    ];
    assert!(present_batch(&bug, &mixed, 1, input.owner, |_| panic!("disputed batch")).is_err());
    assert!(present_with(&bug, &input, |_| Err("declined".into())).is_err());
    let shown = present_with(&bug, &input, |body| {
        assert_eq!(body["category"], "breaks_approved_claim");
        assert!(body["prior_pass"].is_string());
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
    let mut stale = bug.clone();
    stale.source = tmp.path().join("mutable-source");
    copy_tree(&bug.source, &stale.source)?;
    let checked = stale.pinned()?;
    let review = stale.load(&checked)?;
    let refused = answer_with(
        &stale,
        &review,
        &serde_json::from_value(response.clone())?,
        "owner/synthetic-fixture",
        |_| {
            fs::write(stale.source.join("unexpected.txt"), b"changed")?;
            Ok(())
        },
    );
    assert_eq!(
        refused.unwrap_err().to_string(),
        "source changed during confirmation"
    );
    assert_eq!(view(&bug)?["data"]["feedback"]["tip"], shown["tip"]);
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
    assert_eq!(feedback["approved_break_disabled"], true);
    assert_eq!(feedback["behavior_changed_disabled"], false);
    assert_eq!(feedback["items"][0]["answer"], "not_useful");
    reenable_with(
        Category::BreaksApprovedClaim,
        &dir(&noise, false)?.ok_or("no feedback")?,
        field(feedback, "tip")?,
        Digest::of_bytes(b"synthetic changed category"),
        "owner/synthetic-fixture",
        |_| Ok(()),
    )?;
    assert_eq!(
        view(&noise)?["data"]["feedback"]["approved_break_disabled"],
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
    assert!(line.ends_with('\n'));
    let mut lines = line.lines();
    assert_eq!(lines.next(), Some("hypertrial-feedback-v2"));
    let events = lines
        .map(|line| feedback::decode(line.as_bytes()))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert_eq!(events.len(), 2);
    assert!(matches!(events[0].kind, Kind::Shown { .. }));
    assert!(matches!(events[1].kind, Kind::Answered { .. }));
    let event = &events[1];
    fs::write(dir.join(format!("{}.json", event.id)), b"{}")?;
    assert!(view(&bug).is_err());
    Ok(())
}

#[test]
#[ignore = "requires the isolated synthetic two-case trial and local browser tools"]
fn synthetic_two_case_ui_responses_reach_next_review() -> Result<()> {
    let trial = PathBuf::from(
        std::env::var_os("HYPERTRIAL_SYNTHETIC_TRIAL").ok_or("missing synthetic trial")?,
    );
    let receipt = read_json(&trial.join("synthetic-review.json"))?;
    assert_eq!(receipt["synthetic"], true);
    assert_eq!(receipt["reviewer_identity"], "synthetic_caller_supplied");
    assert_eq!(receipt["scope_holds"], json!([]));
    let other = &receipt["second_case"];
    let first_check = receipt["check"].as_str().ok_or("missing first check")?;
    let other_check = other["check"].as_str().ok_or("missing second check")?;
    assert_ne!(first_check, other_check);
    let history = trial.join("history");
    let originals = [
        history.join("state"),
        trial.join("case"),
        trial.join("second-case"),
    ];
    let before = originals
        .iter()
        .map(|p| fixture_files(p))
        .collect::<Result<Vec<_>>>()?;
    let tmp = tempfile::tempdir()?;
    let state = tmp.path().join("state");
    copy_tree(&history.join("state"), &state)?;
    let revisions: Vec<String> =
        serde_json::from_slice(&fs::read(history.join("revisions.json"))?)?;
    assert_eq!(revisions.len(), 8);
    let scope = |i: usize| -> Result<Scope> {
        let revision = Revision::new(&revisions[i])?;
        let network = Store::open_read_only(&state, "waiting-queue")?
            .head(&revision)?
            .ok_or("missing head")?;
        Ok(Scope {
            state: state.clone(),
            target: "waiting-queue".into(),
            source: history.join("trees").join(&revisions[i]),
            revision,
            network,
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
    let bug = scope(3)?;
    assert_eq!(bug.network.to_string(), receipt["network"]);
    let first_dir = trial.join("case");
    let other_dir = trial.join("second-case");
    // A lower-impact case comes first in the submitted list.
    let cases = [
        Case {
            dir: &other_dir,
            case: field(other, "case_sha256")?,
            receipt: field(other, "final_sha256")?,
        },
        Case {
            dir: &first_dir,
            case: field(&receipt, "case_sha256")?,
            receipt: field(&receipt, "final_sha256")?,
        },
    ];

    // The separate one-slot copy cannot present a second case or disclose it.
    let limited = Scope {
        state: tmp.path().join("limit-one"),
        ..bug.clone()
    };
    copy_tree(&history.join("state"), &limited.state)?;
    let first = present_batch(&limited, &cases, 1, "owner/synthetic-fixture", |body| {
        assert_eq!(body["check"], first_check);
        assert_eq!(body["queue_binding"]["queue_count"], 2);
        assert!(!body.to_string().contains(other_check));
        Ok(())
    })?;
    assert_eq!(first["check"], first_check);
    assert_eq!(
        present_batch(&limited, &cases, 1, "owner/synthetic-fixture", |_| panic!(
            "limit must refuse"
        ))
        .unwrap_err()
        .to_string(),
        "no finding eligible within weekly limit"
    );

    // Two slots on the untouched copy allow both cases to reach the actual UI.
    let first = present_batch(&bug, &cases, 2, "owner/synthetic-fixture", |_| Ok(()))?;
    let second = present_batch(&bug, &cases, 2, "owner/synthetic-fixture", |_| Ok(()))?;
    assert_eq!(first["check"], first_check);
    assert_eq!(second["check"], other_check);
    assert_ne!(first["finding"], second["finding"]);
    let first_id = first["finding"].as_str().ok_or("missing first finding")?;
    let second_id = second["finding"].as_str().ok_or("missing second finding")?;
    let before_answer = view(&bug)?;
    assert_eq!(
        before_answer["data"]["feedback"]["items"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );

    confirmation::SYNTHETIC_PIN.set(Some(bug.network));
    server::browser_trial(&bug, first_id, "fix")?;
    let after_first = view(&bug)?;
    let stale = json!({"format":"hypertrial-review/1", "operation":"not_useful", "claim":other["claim"],
        "reason":"Synthetic capacity repair", "expected_log":before_answer["log"],
        "feedback":{"tip":before_answer["data"]["feedback"]["tip"], "finding":second_id, "seconds":42}});
    assert!(
        handle(
            &bug,
            &serde_json::to_vec(&stale)?,
            Some("owner/synthetic-fixture")
        )
        .is_err()
    );
    assert_eq!(
        view(&bug)?["data"]["feedback"]["tip"],
        after_first["data"]["feedback"]["tip"]
    );
    server::browser_trial(&bug, second_id, "not_useful")?;
    confirmation::SYNTHETIC_PIN.set(None);

    let next = view(&scope(4)?)?;
    assert_eq!(next["owner_session"], false);
    let rows = next["data"]["feedback"]["items"]
        .as_array()
        .ok_or("missing feedback")?;
    assert_eq!(rows.len(), 2);
    for (shown, claim, check, answer) in [
        (&first, &receipt["claim"], first_check, "fix"),
        (&second, &other["claim"], other_check, "not_useful"),
    ] {
        let row = rows
            .iter()
            .find(|row| row["finding"] == shown["finding"])
            .ok_or("missing occurrence")?;
        assert_eq!(&row["claim"], claim);
        assert_eq!(row["check"], check);
        assert_eq!(row["answer"], answer);
        assert_eq!(row["seconds"], 42);
        assert_eq!(row["current"], false);
    }
    let ledger = dir(&bug, false)?.ok_or("missing journal")?;
    let isolated = Scope {
        state: tmp.path().join("tampered"),
        ..bug.clone()
    };
    copy_tree(&state, &isolated.state)?;
    let tampered = dir(&isolated, false)?.ok_or("missing copied journal")?;
    let event = feedback::decode(
        fs::read_to_string(ledger.join("feedback.jsonl"))?
            .lines()
            .last()
            .ok_or("missing response")?
            .as_bytes(),
    )?;
    fs::write(tampered.join(format!("{}.json", event.id)), b"{}")?;
    assert!(view(&isolated).is_err());
    assert_eq!(
        originals
            .iter()
            .map(|p| fixture_files(p))
            .collect::<Result<Vec<_>>>()?,
        before
    );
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
    assert!(
        reenable_with(
            Category::BehaviorChanged,
            &path,
            rev,
            rev,
            "synthetic",
            |_| panic!("stale")
        )
        .is_err()
    );
    assert!(
        reenable_with(
            Category::BehaviorChanged,
            &path,
            tip,
            rev,
            "synthetic",
            |_| Err("declined".into())
        )
        .is_err()
    );
    assert_eq!(load(&path)?.tip, tip);
    let updated = reenable_with(
        Category::BehaviorChanged,
        &path,
        tip,
        rev,
        "synthetic",
        |body| {
            assert_eq!(body["category_revision"], rev.to_string());
            Ok(())
        },
    )?;
    let ledger = load(&path)?;
    assert!(!ledger.disabled && ledger.changes.contains(&rev));
    assert_eq!(ledger.tip, field(&updated, "tip")?);
    assert!(
        reenable_with(
            Category::BehaviorChanged,
            &path,
            ledger.tip,
            rev,
            "synthetic",
            |_| panic!("duplicate")
        )
        .is_err()
    );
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

#[test]
fn selects_first_ranked_item_and_holds_when_budget_exhausted() {
    use hypertrial_orchestration::delivery::Item;
    let one = Digest::of_bytes(b"one");
    let two = Digest::of_bytes(b"two");
    let rows = [
        Item {
            finding: one,
            rank: 1,
            deferred: false,
        },
        Item {
            finding: two,
            rank: 2,
            deferred: true,
        },
    ];
    assert_eq!(next_eligible(&rows).unwrap().finding, one);
    let none = [
        Item {
            finding: one,
            rank: 1,
            deferred: true,
        },
        Item {
            finding: two,
            rank: 2,
            deferred: true,
        },
    ];
    assert!(next_eligible(&none).is_err());
}

#[test]
fn queue_confirmation_commitment_omits_deferred_case_details() {
    let queue = [
        json!({"finding":"a","suggested_fix":"first fix"}),
        json!({"finding":"b","suggested_fix":"second fix"}),
    ];
    let body = json!({"statement":"selected statement","suggested_fix":"first fix","queue_binding":queue_binding(&queue).unwrap()});
    assert_eq!(body["queue_binding"]["queue_count"], 2);
    assert!(!body.to_string().contains("second fix"));
    let reversed = [queue[1].clone(), queue[0].clone()];
    assert_ne!(body["queue_binding"], queue_binding(&reversed).unwrap());
}

#[test]
fn feedback_writes_reject_overlapping_checkout_and_aliases() -> Result<()> {
    use std::os::unix::fs::symlink;
    for (owner_collision, nested, alias) in [
        (false, false, false),
        (false, true, true),
        (true, false, false),
        (true, true, true),
    ] {
        let tmp = tempfile::tempdir()?;
        let owner = tmp.path().join("owner");
        let state = tmp.path().join("state");
        fs::create_dir(&owner)?;
        fs::create_dir(&state)?;
        let path = if owner_collision { &owner } else { &state };
        let checkout = if nested {
            path.join("owner-feedback-v1/repo")
        } else {
            path.join("owner-feedback-v1")
        };
        fs::create_dir_all(&checkout)?;
        let source = if alias {
            let link = tmp.path().join("checkout-link");
            symlink(&checkout, &link)?;
            link
        } else {
            checkout.clone()
        };
        let args = [
            "register-review".into(),
            owner.into_os_string(),
            state.clone().into_os_string(),
            "queue".into(),
            "a".repeat(40).into(),
            "b".repeat(64).into(),
            "--snapshot".into(),
            source.clone().into_os_string(),
        ];
        assert!(registry::register(&args).is_err());
        assert_eq!(fs::read_dir(&checkout)?.count(), 0);
        if !owner_collision {
            let scope = Scope {
                state,
                source,
                target: "queue".into(),
                revision: hypertrial_contracts::Revision::new(&"a".repeat(40))?,
                network: Digest::of_bytes(b"network"),
                repo: false,
                claim_count: 0,
            };
            assert!(dir(&scope, true).is_err());
            assert!(dir(&scope, false).is_err());
            assert_eq!(fs::read_dir(&checkout)?.count(), 0);
        }
    }
    Ok(())
}

#[test]
fn timely_delivery_requires_output_and_both_verification_times() {
    let pin = Digest::of_bytes(b"first mismatch").to_string();
    let mut item = json!({"check":"capacity","failure_sha256":pin,"intake":{"intake_ms":100,"budget_seconds":120,"first_result_ms":200,"first_result_status":"advisory","observations":[{"check":"capacity","outcome":"failed","failure_sha256":pin}]},"confirmation_ms":300});
    assert!(delivery_timing(&item).is_none());
    item["delivery_ms"] = json!(120100);
    assert_eq!(delivery_timing(&item).unwrap()["timely_delivery"], true);
    for observations in [
        json!([]),
        json!([{"check":"other","outcome":"failed"}]),
        json!([{"check":"capacity","outcome":"passed"}]),
        json!([{"check":"capacity","outcome":"failed","failure_sha256":Digest::of_bytes(b"different mismatch").to_string()}]),
        json!([{"check":"capacity","outcome":"failed"}]),
        json!([{"check":"capacity","outcome":"failed"},{"check":"capacity","outcome":"failed"}]),
    ] {
        let mut unrelated = item.clone();
        unrelated["intake"]["observations"] = observations;
        assert_eq!(
            delivery_timing(&unrelated).unwrap()["timely_delivery"],
            false
        );
    }
    item["delivery_ms"] = json!(120101);
    assert_eq!(delivery_timing(&item).unwrap()["timely_delivery"], false);
    item["confirmation_ms"] = json!(120102);
    assert!(delivery_timing(&item).is_none());
    item["confirmation_ms"] = json!(99);
    assert!(delivery_timing(&item).is_none());
}
