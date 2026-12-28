//! Local assessments have no personal or independent-review authority.
use super::{Digest, Result, Scope, Store, Value, case_dirs, dossier, graph::Review, inbox, json};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::File,
    io::{self, Read},
    path::Path,
};

const ASSESSMENT: &str = "local-assessment.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assessment {
    format: String,
    case: String,
    packet: String,
    revision: String,
    author_session: String,
    reviewer_session: String,
    verdict: String,
    independence_declared: bool,
}

fn session(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':'))
}

fn validate_assessment(bytes: &[u8], case: Digest, header: &Value, scope: &Scope) -> Result<()> {
    let a: Assessment = serde_json::from_slice(bytes)?;
    if a.format != "hypertrial-local-assessment/1"
        || a.case != case.to_string()
        || header["packet"] != a.packet
        || a.revision != scope.revision.as_str()
        || !session(&a.author_session)
        || !session(&a.reviewer_session)
        || a.author_session.eq_ignore_ascii_case(&a.reviewer_session)
        || a.verdict != "code_violation"
        || !a.independence_declared
    {
        return Err("invalid local assessment or changed scope".into());
    }
    Ok(())
}

fn reviewed(
    case: Digest,
    scope: &Scope,
    header: &Value,
    claim: &hypertrial_contracts::Claim,
    check: &hypertrial_contracts::Check,
    bytes: &[u8],
    packet: &Value,
) -> Result<Value> {
    validate_assessment(bytes, case, header, scope)?;
    Ok(json!({
        "format":"hypertrial-local-finding/1",
        "case_sha256":case,
        "assessment_sha256":Digest::of_bytes(bytes),
        "claim":claim.common.id,
        "check":check.common.id,
        "summary":"A fresh reproduction, passing witness and failing control matched the stored code failure.",
        "difference":difference(packet),
        "status":"reproduced_local_finding",
        "reviewer_independence":"declared_unverified",
        "independently_confirmed":false,
        "permitted_to_block":false,
        "permitted_to_publish":false,
        "owner_approved":false,
    }))
}

// The fingerprint has already been checked against the current report and
// both archived runs. Expose bounded structured values, never process output.
fn difference(packet: &Value) -> Option<Value> {
    let fingerprint = &packet["fingerprint"];
    let observations = fingerprint["observations"].as_array()?;
    for item in observations {
        if item["status"] == "mismatched" {
            let outcome = &item["outcome"];
            if outcome["status"] != "returned"
                || outcome["form"] != true
                || outcome["expected"]["form"] != true
            {
                return None;
            }
            let expected = outcome.get("expected")?.get("value")?;
            let observed = outcome.get("value")?;
            let expected = serde_json::to_string(expected).ok()?;
            let observed = serde_json::to_string(observed).ok()?;
            return (expected.len() <= 256 && observed.len() <= 256)
                .then(|| json!({"expected":expected,"observed":observed}));
        }
    }
    let expected = serde_json::to_string(fingerprint["step"].get("expect")?).ok()?;
    let call = fingerprint["call"].as_object()?;
    let status = call.get("status")?.as_str()?;
    let observed = match status {
        "returned" => json!({"returns":call.get("value")?}),
        "raised" => json!({"raises":call.get("name")?}),
        _ => return None,
    };
    let observed = serde_json::to_string(&observed).ok()?;
    (expected.len() <= 256 && observed.len() <= 256 && expected != observed)
        .then(|| json!({"expected":expected,"observed":observed}))
}

// A recheck can replace the network without changing the Git revision.
// Only known predecessors with the original record set may be left behind.
fn prior_records(scope: &Scope, store: &Store) -> Result<BTreeMap<Digest, Digest>> {
    let mut records = BTreeMap::new();
    let mut previous = store.network_manifest(&scope.network)?.previous;
    while let Some(pin) = previous.filter(|pin| pin.revision == scope.revision) {
        if records.len() >= 256 || records.contains_key(&pin.network) {
            return Err("unbounded or cyclic recheck history".into());
        }
        let manifest = store.network_manifest(&pin.network)?;
        if manifest.revision != scope.revision {
            return Err("recheck revision changed".into());
        }
        let ordered = manifest
            .records
            .iter()
            .map(|r| store.get_record(&r.digest))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        records.insert(
            pin.network,
            Digest::of_bytes(&serde_json_canonicalizer::to_vec(&ordered)?),
        );
        previous = manifest.previous;
    }
    Ok(records)
}

// Keep every case locked while the inventory is checked. A second case for
// the same occurrence is ambiguous even if its assessment is not yet complete.
fn inventory(
    scope: &Scope,
    store: &Store,
    review: &Review,
    proposed: Option<(&Path, Digest, &[u8])>,
    allow_partial: bool,
    context_factory: impl FnOnce() -> Result<inbox::PacketContext>,
) -> Result<(Value, bool)> {
    let (dirs, _inventory) = case_dirs(scope)?;
    if proposed.is_some_and(|(path, _, _)| !dirs.iter().any(|dir| dir == path)) {
        return Err("case is outside the current local inventory".into());
    }
    let mut guards = Vec::new();
    for dir in &dirs {
        let lock = File::open(dir)?;
        if proposed.is_some_and(|(path, _, _)| path == dir) {
            lock.try_lock()?;
        } else {
            lock.try_lock_shared()?;
        }
        guards.push(lock);
    }
    let mut findings = Vec::new();
    let mut incomplete = false;
    let mut context = None;
    let mut context_factory = Some(context_factory);
    let mut keys_guard = None;
    let mut keys = None;
    let mut retired = None;
    let mut previous = None;
    let mut occurrences = std::collections::BTreeSet::new();
    let mut cases = std::collections::BTreeSet::new();
    for dir in &dirs {
        let header_bytes = dossier::read(dir, "case.json", dossier::MAX_REVIEW)?
            .ok_or("incomplete case inventory")?;
        let case = Digest::of_bytes(&header_bytes);
        let (header, packet) = dossier::local_case_locked(dir, case)?;
        let first = dossier::read(dir, "first.json", dossier::MAX_REVIEW)?;
        let second = dossier::read(dir, "second.json", dossier::MAX_REVIEW)?;
        let pending = first.is_some() != second.is_some();
        if first.is_none() && second.is_some() {
            return Err("signed review is missing its first assessment".into());
        }
        if pending && !allow_partial {
            return Err("signed review in progress or local assessment conflicts".into());
        }
        let submitting = proposed.is_some_and(|(path, _, _)| path == dir);
        let recorded = dossier::read(dir, ASSESSMENT, dossier::MAX_REVIEW)?;
        if pending {
            // A partial judgment cannot qualify its own occurrence. Check its
            // scope and uniqueness below before allowing any unrelated result.
            if header["network"] != scope.network.to_string() {
                return Err("pending signed review has stale scope".into());
            }
            if let Some(bytes) = &recorded {
                validate_assessment(bytes, case, &header, scope)?;
            }
        } else if first.is_some() {
            let pins = match &retired {
                Some(pins) => pins,
                None => {
                    let owner = inbox::registry::owner_path(&scope.state)?;
                    retired.insert(inbox::registry::retired_pins(scope, &owner)?)
                }
            };
            let old = pins.get(dir);
            if old.is_some() || recorded.is_some() {
                if submitting {
                    return Err("signed review already exists".into());
                }
                if let Some(bytes) = &recorded {
                    validate_assessment(bytes, case, &header, scope)?;
                }
                if keys.is_none() {
                    let owner = inbox::registry::owner_path(&scope.state)?;
                    let state = owner.parent().ok_or("missing owner state")?;
                    let guard = File::open(state)?;
                    guard.try_lock_shared()?;
                    keys = Some(super::reviewer_keys::load(state)?);
                    keys_guard = Some(guard);
                }
                if old.is_some_and(|(pin, _)| *pin != case) {
                    return Err("retired case changed".into());
                }
                let keys = keys.as_ref().ok_or("missing reviewer keys")?;
                let disposition = dossier::disposition_signed_locked(
                    dir,
                    case,
                    keys,
                    old.map(|(_, receipt)| *receipt),
                )?;
                if old.is_some() {
                    continue;
                }
                if !disposition.eligible_for_owner_review() {
                    return Err("signed reviews disagree or remain held".into());
                }
            }
        } else if !submitting && header["network"] != scope.network.to_string() {
            let history = match &previous {
                Some(history) => history,
                None => previous.insert(prior_records(scope, store)?),
            };
            let network = Digest::from_hex(header["network"].as_str().ok_or("missing network")?)?;
            if header["target"] != scope.target
                || packet["network_revision"] != scope.revision.as_str()
                || !history
                    .get(&network)
                    .is_some_and(|pin| packet["network_records_sha256"] == pin.to_string())
            {
                return Err("unknown or altered prior case".into());
            }
            if let Some(bytes) = &recorded {
                validate_assessment(bytes, case, &header, scope)?;
            }
            continue;
        }
        if !cases.insert(case.to_string()) {
            return Err("duplicate review case".into());
        }
        let context = match &context {
            Some(context) => context,
            None => context.insert(context_factory.take().ok_or("missing packet context")?()?),
        };
        let (claim, check, _, _, _) =
            inbox::validate_packet(scope, context, review, &header, &packet)?;
        if !occurrences.insert((claim.common.id.to_string(), check.common.id.to_string())) {
            return Err("ambiguous cases for the same occurrence".into());
        }
        if pending {
            incomplete = true;
            continue;
        }
        let assessment = match proposed {
            Some((path, expected, bytes)) if path == dir => {
                if expected != case {
                    return Err("review case pin changed".into());
                }
                if recorded.is_some() || first.is_some() {
                    return Err("local assessment already recorded".into());
                }
                Some(bytes.to_vec())
            }
            _ => recorded,
        };
        if first.is_some() {
            continue;
        }
        if let Some(assessment) = assessment {
            findings.push(reviewed(
                case,
                scope,
                &header,
                &claim,
                &check,
                &assessment,
                &packet,
            )?);
        }
    }
    if case_dirs(scope)?.0 != dirs {
        return Err("case inventory changed during validation".into());
    }
    if let Some((dir, _, bytes)) = proposed {
        scope.revalidate()?;
        dossier::write_once(dir, ASSESSMENT, bytes)?;
    }
    drop(guards);
    drop(keys_guard);
    Ok((json!(findings), incomplete))
}

#[cfg(test)]
pub(super) fn projection(scope: &Scope, store: &Store, review: &Review) -> Result<Value> {
    Ok(inventory(scope, store, review, None, false, || {
        inbox::PacketContext::new(scope, store)
    })?
    .0)
}

pub(super) fn summary(
    scope: &Scope,
    store: &Store,
    review: &Review,
    context: impl FnOnce() -> Result<inbox::PacketContext>,
) -> Result<(Value, bool)> {
    inventory(scope, store, review, None, true, context)
}

pub(super) fn assess(args: &[OsString]) -> Result<()> {
    let [
        _,
        _,
        dir,
        case,
        state,
        target,
        revision,
        network,
        kind,
        source,
    ] = args
    else {
        return Err("expected review-stage assess-local CASE_DIRECTORY CASE_SHA256 STATE TARGET REVISION NETWORK --repo|--snapshot PATH".into());
    };
    let case = Digest::from_hex(case.to_str().ok_or("invalid case digest")?)?;
    let scope = Scope::parse(&[
        "api".into(),
        state.clone(),
        target.clone(),
        revision.clone(),
        network.clone(),
        kind.clone(),
        source.clone(),
    ])?;
    let mut bytes = Vec::new();
    io::stdin()
        .take(dossier::MAX_REVIEW + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > dossier::MAX_REVIEW {
        return Err("assessment too large".into());
    }
    let result = assess_bytes(&scope, Path::new(dir), case, &bytes)?;
    println!("{result}");
    Ok(())
}

fn assess_bytes(scope: &Scope, dir: &Path, case: Digest, bytes: &[u8]) -> Result<Value> {
    let absolute = std::path::absolute(dir)?;
    let dir = absolute.canonicalize()?;
    if dir != absolute {
        return Err("case path must not use aliases".into());
    }
    if !case_dirs(scope)?.0.contains(&dir) {
        return Err("case is outside the current local inventory".into());
    }
    let store = scope.pinned()?;
    let review = scope.load(&store)?;
    let mut findings = inventory(
        scope,
        &store,
        &review,
        Some((&dir, case, bytes)),
        false,
        || inbox::PacketContext::new(scope, &store),
    )?
    .0;
    let rows = findings.as_array_mut().ok_or("invalid findings")?;
    let selected = rows
        .iter()
        .position(|row| row["case_sha256"] == case.to_string())
        .ok_or("local finding missing")?;
    Ok(rows.remove(selected))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn difference_uses_bounded_structured_mismatch_values() {
        let call = json!({"fingerprint":{"step":{"expect":{"raises":"queue.Full"}},"call":{"status":"returned","value":null},"observations":[]}});
        assert_eq!(
            difference(&call),
            Some(json!({"expected":"{\"raises\":\"queue.Full\"}","observed":"{\"returns\":null}"}))
        );
        let observation = json!({"fingerprint":{"observations":[{"status":"mismatched","outcome":{"status":"returned","form":true,"expected":{"form":true,"value":2},"value":3}}]}});
        assert_eq!(
            difference(&observation),
            Some(json!({"expected":"2","observed":"3"}))
        );
        let oversized = json!({"fingerprint":{"observations":[{"status":"mismatched","outcome":{"status":"returned","form":true,"expected":{"form":true,"value":"x".repeat(300)},"value":3}}]}});
        assert_eq!(difference(&oversized), None);
        assert_eq!(difference(&json!({"fingerprint":{}})), None);
    }

    fn copy(src: &Path, dst: &Path) -> Result<()> {
        use std::{fs, os::unix::fs::DirBuilderExt};
        fs::DirBuilder::new().mode(0o700).create(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                copy(&entry.path(), &dst.join(entry.file_name()))?;
            } else if entry.file_type()?.is_file() {
                fs::copy(entry.path(), dst.join(entry.file_name()))?;
            } else {
                return Err("unexpected fixture link".into());
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires the stored synthetic two-case trial"]
    fn summary_keeps_only_distinct_cases_when_one_review_is_pending() -> Result<()> {
        use std::{fs, os::unix::fs::DirBuilderExt};
        let trial = std::path::PathBuf::from(
            std::env::var_os("HYPERTRIAL_SYNTHETIC_TRIAL").ok_or("missing synthetic trial")?,
        );
        let receipt: Value =
            serde_json::from_slice(&fs::read(trial.join("synthetic-review.json"))?)?;
        let revision = receipt["revision"].as_str().ok_or("revision")?;
        let tmp = tempfile::tempdir()?;
        let state = tmp.path().join("state");
        copy(&trial.join("history/state"), &state)?;
        let source = trial.join("history/trees").join(revision).canonicalize()?;
        let scope = Scope::parse(&[
            "api".into(),
            state.into(),
            receipt["target"].as_str().ok_or("target")?.into(),
            revision.into(),
            receipt["network"].as_str().ok_or("network")?.into(),
            "--snapshot".into(),
            source.into(),
        ])?;
        let root = tmp
            .path()
            .join("state.hypertrial-cases")
            .join(&scope.target)
            .join(revision);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)?;
        let original = root.join("a");
        let other = root.join("b");
        for (src, dst) in [("case", &original), ("second-case", &other)] {
            fs::DirBuilder::new().mode(0o700).create(dst)?;
            for name in ["case.json", "packet.json", "blind.json"] {
                fs::copy(trial.join(src).join(name), dst.join(name))?;
            }
        }
        let case = Digest::from_hex(receipt["case_sha256"].as_str().ok_or("case")?)?;
        let assessment = json!({"format":"hypertrial-local-assessment/1","case":case,
            "packet":receipt["packet_sha256"],"revision":revision,"author_session":"author",
            "reviewer_session":"assessor","verdict":"code_violation","independence_declared":true});
        let bytes = serde_json::to_vec(&assessment)?;
        let store = scope.pinned()?;
        let review = scope.load(&store)?;
        assess_bytes(&scope, &original.canonicalize()?, case, &bytes)?;
        fs::copy(
            trial.join("second-case/first.json"),
            other.join("first.json"),
        )?;
        let read = || {
            summary(&scope, &store, &review, || {
                inbox::PacketContext::new(&scope, &store)
            })
        };
        super::super::summary_tests::EXPORTS.set(0);
        let response = super::super::handle(
            &scope,
            br#"{"format":"hypertrial-review/1","operation":"get_guarantees"}"#,
            None,
        )?;
        assert_eq!(super::super::summary_tests::EXPORTS.get(), 1);
        assert_eq!(response["data"]["local_findings_incomplete"], true);
        let items = &response["data"]["local_findings"];
        assert_eq!(items.as_array().unwrap().len(), 1);
        assert_eq!(items[0]["case_sha256"], case.to_string());
        assert_eq!(
            items[0]["difference"]["expected"],
            "{\"raises\":\"waiting_queue.QueueFull\"}"
        );
        assert_eq!(items[0]["difference"]["observed"], "{\"returns\":null}");
        assert!(projection(&scope, &store, &review).is_err());
        assert!(
            assess_bytes(
                &scope,
                &other.canonicalize()?,
                Digest::of_bytes(b"bad"),
                &bytes
            )
            .is_err()
        );
        // The outcome is independent of sorted directory order.
        fs::rename(&original, root.join("c"))?;
        let (items, partial) = read()?;
        assert!(partial);
        assert_eq!(items.as_array().unwrap().len(), 1);
        fs::remove_file(other.join("first.json"))?;
        let second = &receipt["second_case"];
        let second_assessment = json!({"format":"hypertrial-local-assessment/1",
            "case":second["case_sha256"],"packet":second["packet_sha256"],"revision":revision,
            "author_session":"author","reviewer_session":"assessor",
            "verdict":"code_violation","independence_declared":true});
        dossier::write_once(&other, ASSESSMENT, &serde_json::to_vec(&second_assessment)?)?;
        let (items, partial) = read()?;
        assert!(!partial);
        assert_eq!(items.as_array().unwrap().len(), 2);
        assert_eq!(
            items[0]["difference"],
            json!({"expected":"2","observed":"3"})
        );
        // An ambiguous duplicate and missing header still hold the whole list.
        fs::rename(&other, root.join("saved"))?;
        copy(&root.join("c"), &root.join("duplicate"))?;
        assert!(read().is_err());
        fs::remove_dir_all(root.join("duplicate"))?;
        fs::remove_file(root.join("saved/case.json"))?;
        assert!(read().is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires the stored synthetic two-case trial"]
    fn synthetic_reproduction_is_bound_to_the_review_and_assessment() -> Result<()> {
        use std::{fs, os::unix::fs::DirBuilderExt};

        let trial = std::path::PathBuf::from(
            std::env::var_os("HYPERTRIAL_SYNTHETIC_TRIAL").ok_or("missing synthetic trial")?,
        );
        let receipt: Value =
            serde_json::from_slice(&fs::read(trial.join("synthetic-review.json"))?)?;
        let revision = receipt["revision"].as_str().ok_or("revision")?;
        let tmp = tempfile::tempdir()?;
        let state = trial.join("history/state").canonicalize()?;
        let source = trial.join("history/trees").join(revision).canonicalize()?;
        // A separate state is used so case discovery cannot affect the retained fixture.
        let state_copy = tmp.path().join("state");
        copy(&state, &state_copy)?;
        let scope = Scope::parse(&[
            "api".into(),
            state_copy.into(),
            receipt["target"].as_str().ok_or("target")?.into(),
            revision.into(),
            receipt["network"].as_str().ok_or("network")?.into(),
            "--snapshot".into(),
            source.into(),
        ])?;
        let dir = tmp
            .path()
            .join("state.hypertrial-cases")
            .join(&scope.target)
            .join(revision)
            .join("case");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        for name in ["case.json", "packet.json", "blind.json"] {
            fs::copy(trial.join("case").join(name), dir.join(name))?;
        }
        let case = Digest::from_hex(receipt["case_sha256"].as_str().ok_or("case")?)?;
        let packet = Digest::from_hex(receipt["packet_sha256"].as_str().ok_or("packet")?)?;
        let store = scope.pinned()?;
        let review = scope.load(&store)?;
        assert_eq!(projection(&scope, &store, &review)?, json!([]));
        let assessment = json!({"format":"hypertrial-local-assessment/1","case":case,"packet":packet,
            "revision":revision,"author_session":"author","reviewer_session":"assessor",
            "verdict":"code_violation","independence_declared":true});
        let bytes = serde_json::to_vec(&assessment)?;
        assert!(assess_bytes(&scope, &trial.join("case"), case, &bytes).is_err());
        let mut wrong = assessment.clone();
        wrong["reviewer_session"] = json!("AUTHOR");
        let dir = dir.canonicalize()?;
        assert!(assess_bytes(&scope, &dir, case, &serde_json::to_vec(&wrong)?).is_err());
        assert!(!dir.join(ASSESSMENT).exists());
        let duplicate = dir.with_file_name("duplicate");
        copy(&dir, &duplicate)?;
        assert!(assess_bytes(&scope, &dir, case, &bytes).is_err());
        assert!(!dir.join(ASSESSMENT).exists());
        fs::remove_dir_all(&duplicate)?;
        let assessed = assess_bytes(&scope, &dir, case, &bytes)?;
        assert_eq!(assessed["status"], "reproduced_local_finding");
        assert!(assess_bytes(&scope, &dir, case, &bytes).is_err());
        let items = projection(&scope, &store, &review)?;
        assert_eq!(items[0]["case_sha256"], case.to_string());
        assert_eq!(items[0]["reviewer_independence"], "declared_unverified");
        assert_eq!(items[0]["independently_confirmed"], false);
        assert_eq!(items[0]["permitted_to_publish"], false);
        assert!(!scope.state.join("owner-feedback-v1").exists());
        // A signed review in progress or dispute cannot coexist with a local finding.
        fs::copy(trial.join("case/first.json"), dir.join("first.json"))?;
        assert!(projection(&scope, &store, &review).is_err());
        fs::copy(trial.join("case/second.json"), dir.join("second.json"))?;
        assert!(projection(&scope, &store, &review).is_err());
        fs::remove_file(dir.join("first.json"))?;
        fs::remove_file(dir.join("second.json"))?;
        let duplicate = dir.with_file_name("duplicate");
        copy(&dir, &duplicate)?;
        assert!(projection(&scope, &store, &review).is_err());
        fs::remove_dir_all(&duplicate)?;
        let (header, packet) = dossier::local_case_locked(&dir, case)?;
        let context = inbox::PacketContext::new(&scope, &store)?;
        for (key, value) in [
            ("triage", json!({"category":"model"})),
            ("snapshot", json!(Digest::of_bytes(b"other"))),
            ("fresh_log", json!({})),
            ("original_log", json!({})),
        ] {
            let mut changed = packet.clone();
            changed[key] = value;
            assert!(
                inbox::validate_packet(&scope, &context, &review, &header, &changed).is_err(),
                "{key}"
            );
        }
        // A copied reproduction cannot stand in for an independently fresh run.
        let mut reused = packet.clone();
        reused["fresh_result"] = packet["original_result"].clone();
        reused["fresh_log"] = packet["original_log"].clone();
        assert!(inbox::validate_packet(&scope, &context, &review, &header, &reused).is_err());

        // Discovery validates both signed assessments and refuses partial or altered pairs.
        let keys = tmp.path().join("reviewer-keys");
        fs::DirBuilder::new().mode(0o700).create(&keys)?;
        let alice = super::super::reviewer_keys::tests::make_key(tmp.path(), "local-test-alice");
        let bob = super::super::reviewer_keys::tests::make_key(tmp.path(), "local-test-bob");
        super::super::reviewer_keys::tests::enroll(&keys, "alice", &alice);
        super::super::reviewer_keys::tests::enroll(&keys, "bob", &bob);
        let signed = tmp.path().join("signed");
        let (signed_case, signed_final) = dossier::synthetic_signed_case(
            &trial.join("case"),
            &signed,
            &keys,
            &alice,
            &bob,
            tmp.path(),
        )?;
        let registry = super::super::reviewer_keys::load(&keys)?;
        assert_eq!(
            dossier::discover_signed(&signed, &registry)?,
            Some((signed_case, signed_final))
        );
        super::super::reviewer_keys::tests::enroll(&scope.state, "alice", &alice);
        super::super::reviewer_keys::tests::enroll(&scope.state, "bob", &bob);
        fs::copy(signed.join("first.json"), dir.join("first.json"))?;
        fs::copy(signed.join("second.json"), dir.join("second.json"))?;
        assert_eq!(projection(&scope, &store, &review)?, json!([]));
        assert_eq!(fs::read(dir.join(ASSESSMENT))?, bytes);
        let unrelated = dir.with_file_name("unrelated");
        fs::DirBuilder::new().mode(0o700).create(&unrelated)?;
        for name in ["case.json", "packet.json", "blind.json"] {
            fs::copy(trial.join("second-case").join(name), unrelated.join(name))?;
        }
        let second = &receipt["second_case"];
        let second_assessment = json!({"format":"hypertrial-local-assessment/1",
            "case":second["case_sha256"],"packet":second["packet_sha256"],"revision":revision,
            "author_session":"author","reviewer_session":"assessor", "verdict":"code_violation",
            "independence_declared":true});
        dossier::write_once(
            &unrelated,
            ASSESSMENT,
            &serde_json::to_vec(&second_assessment)?,
        )?;
        assert_eq!(
            projection(&scope, &store, &review)?
                .as_array()
                .unwrap()
                .len(),
            1
        );
        fs::remove_dir_all(unrelated)?;
        let disagreement = tmp.path().join("signed-disagreement");
        dossier::synthetic_signed_case(
            &trial.join("disagreement"),
            &disagreement,
            &keys,
            &alice,
            &bob,
            tmp.path(),
        )?;
        fs::copy(disagreement.join("first.json"), dir.join("first.json"))?;
        fs::copy(disagreement.join("second.json"), dir.join("second.json"))?;
        assert!(projection(&scope, &store, &review).is_err());
        fs::write(dir.join("second.json"), b"corrupt")?;
        assert!(projection(&scope, &store, &review).is_err());
        fs::remove_file(signed.join("second.json"))?;
        assert!(dossier::discover_signed(&signed, &registry).is_err());
        fs::write(dir.join("packet.json"), b"altered")?;
        assert!(projection(&scope, &store, &review).is_err());
        Ok(())
    }

    #[test]
    fn sessions_and_scope_are_strictly_bound() -> Result<()> {
        let root = tempfile::tempdir()?;
        let scope = Scope::parse(&[
            "api".into(),
            root.path().into(),
            "queue".into(),
            "a".repeat(40).into(),
            "b".repeat(64).into(),
            "--repo".into(),
            root.path().into(),
        ])?;
        let case = Digest::of_bytes(b"case");
        let packet = Digest::of_bytes(b"packet");
        let header = json!({"packet":packet});
        let good = json!({"format":"hypertrial-local-assessment/1","case":case,"packet":packet,"revision":scope.revision,"author_session":"session-one","reviewer_session":"session-two","verdict":"code_violation","independence_declared":true});
        let encode = |v: &Value| serde_json::to_vec(v).unwrap();
        assert!(validate_assessment(&encode(&good), case, &header, &scope).is_ok());
        for (key, value) in [
            ("reviewer_session", json!("SESSION-ONE")),
            ("reviewer_session", json!("x\nignored")),
            ("packet", json!(Digest::of_bytes(b"other"))),
            ("case", json!(Digest::of_bytes(b"other"))),
            ("revision", json!("b".repeat(40))),
            ("verdict", json!("unresolved")),
            ("independence_declared", json!(false)),
        ] {
            let mut bad = good.clone();
            bad[key] = value;
            assert!(
                validate_assessment(&encode(&bad), case, &header, &scope).is_err(),
                "{key}"
            );
        }
        Ok(())
    }
}
