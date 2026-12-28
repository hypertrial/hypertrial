//! Local coordinator records for external reviewers. A view is untrusted data.
//! No reviewer identity or attestation supplied here has owner authority.
use super::{Digest, Result, Value, json};
use hypertrial_orchestration::confirmation::{
    Packet,
    reviews::{BlindStage, Disposition, Impact, Review, Verdict},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::Path,
};

const MAX_CASE: u64 = 64 * 1024 * 1024;
pub(super) const MAX_REVIEW: u64 = 32768;

fn encode(value: &Value) -> Result<Vec<u8>> {
    Ok(serde_json_canonicalizer::to_vec(value)?)
}

pub(super) fn write_once(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(dir.join(name))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}
pub(super) fn read(dir: &Path, name: &str, cap: u64) -> Result<Option<Vec<u8>>> {
    let path = dir.join(name);
    let meta = match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 || meta.len() > cap {
        return Err("invalid review file, permissions or length".into());
    }
    let mut bytes = Vec::new();
    File::open(&path)?.take(cap + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != meta.len() {
        return Err("review file changed".into());
    }
    Ok(Some(bytes))
}

pub(super) fn check_location(dir: &Path, source: &Path, state: &Path) -> Result<()> {
    if dir.file_name().is_none() || dir.try_exists()? {
        return Err("review directory must be new".into());
    }
    let parent = dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()?;
    if !parent.is_dir()
        || parent.starts_with(source.canonicalize()?)
        || parent.starts_with(state.canonicalize()?)
    {
        return Err("review directory must be outside the source and evidence store".into());
    }
    Ok(())
}

pub(super) fn start(
    dir: &Path,
    packet: &Packet,
    target: &str,
    network: Digest,
    holds: &BTreeSet<String>,
) -> Result<Digest> {
    let blind = BlindStage::new(packet)?;
    let header = encode(
        &json!({"format":"hypertrial-review-case/1","packet":packet.digest(),"blind":blind.view_digest(),"target":target,"network":network,"holds":holds}),
    )?;
    if packet.bytes().len() as u64 > MAX_CASE
        || blind.view().len() as u64 > MAX_CASE
        || header.len() as u64 > MAX_REVIEW
    {
        return Err("review evidence too large".into());
    }
    let parent = File::open(
        dir.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(".")),
    )?;
    parent.try_lock()?;
    fs::DirBuilder::new().mode(0o700).create(dir)?;
    write_once(dir, "packet.json", packet.bytes())?;
    write_once(dir, "blind.json", blind.view())?;
    write_once(dir, "case.json", &header)?;
    parent.sync_all()?;
    Ok(Digest::of_bytes(&header))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Submission {
    reviewer: String,
    evidence: String,
    view: String,
    verdict: String,
    impact: String,
    reasoning: String,
    #[serde(default)]
    suggested_fix: String,
    #[serde(default)]
    blind_attested: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SignedPayload {
    format: String,
    role: String,
    case: String,
    target: String,
    revision: String,
    review: Submission,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedSubmission {
    payload: SignedPayload,
    signature: String,
}

#[derive(Clone, Copy)]
enum ReviewerState<'a> {
    Missing,
    Loaded(&'a super::reviewer_keys::Registry),
}

fn parse_signed(
    bytes: &[u8],
    first: bool,
    state: ReviewerState<'_>,
    case: Digest,
    scope: &Value,
    packet: &Value,
    historical: bool,
) -> Result<Review> {
    if bytes.len() as u64 > MAX_REVIEW {
        return Err("review too large".into());
    }
    let signed: SignedSubmission = serde_json::from_slice(bytes)?;
    let expected_role = if first { "first" } else { "second" };
    if signed.payload.format != "hypertrial-signed-review/1"
        || signed.payload.role != expected_role
        || signed.payload.case != case.to_string()
        || scope["target"].as_str() != Some(&signed.payload.target)
        || packet["network_revision"].as_str() != Some(&signed.payload.revision)
    {
        return Err("signed review scope or role mismatch".into());
    }
    let payload = serde_json_canonicalizer::to_vec(&signed.payload)?;
    match state {
        ReviewerState::Missing => return Err("reviewer registry required".into()),
        ReviewerState::Loaded(registry) => super::reviewer_keys::verify_loaded(
            registry,
            &signed.payload.review.reviewer,
            &payload,
            &signed.signature,
            historical,
        )?,
    }
    parse(
        &serde_json_canonicalizer::to_vec(&signed.payload.review)?,
        first,
    )
}

fn parse(bytes: &[u8], first: bool) -> Result<Review> {
    if bytes.len() as u64 > MAX_REVIEW {
        return Err("review too large".into());
    }
    let r: Submission = serde_json::from_slice(bytes)?;
    if r.blind_attested != first {
        return Err("only the first review requires blind attestation".into());
    }
    let verdict = match r.verdict.as_str() {
        "code_violation" => Verdict::CodeViolation,
        "harness_or_mapping" => Verdict::HarnessOrMapping,
        "model_or_requirement" => Verdict::ModelOrRequirement,
        "unresolved" => Verdict::Unresolved,
        _ => return Err("invalid review verdict".into()),
    };
    let impact = match r.impact.as_str() {
        "critical" => Impact::Critical,
        "high" => Impact::High,
        "moderate" => Impact::Moderate,
        "low" => Impact::Low,
        _ => return Err("invalid impact".into()),
    };
    Ok(Review::new(
        &r.reviewer,
        Digest::from_hex(&r.evidence)?,
        Digest::from_hex(&r.view)?,
        verdict,
        impact,
        &r.reasoning,
        &r.suggested_fix,
    )?)
}
fn process(dir: &Path, case: Digest, submission: Option<&[u8]>) -> Result<Value> {
    process_inner(dir, case, submission, &mut None, None, false)
}

#[cfg(test)]
pub(in crate::review) fn synthetic_signed_case(
    source: &Path,
    dest: &Path,
    keys: &Path,
    alice: &Path,
    bob: &Path,
    temporary: &Path,
) -> Result<(Digest, Digest)> {
    synthetic_signed_case_for(source, dest, keys, alice, bob, temporary, None)
}

#[cfg(test)]
pub(in crate::review) fn synthetic_signed_case_for(
    source: &Path,
    dest: &Path,
    keys: &Path,
    alice: &Path,
    bob: &Path,
    temporary: &Path,
    target: Option<&str>,
) -> Result<(Digest, Digest)> {
    synthetic_signed_named(
        source,
        dest,
        keys,
        [("alice", alice), ("bob", bob)],
        temporary,
        target,
    )
}

#[cfg(test)]
pub(in crate::review) fn synthetic_signed_named(
    source: &Path,
    dest: &Path,
    keys: &Path,
    reviewers: [(&str, &Path); 2],
    temporary: &Path,
    target: Option<&str>,
) -> Result<(Digest, Digest)> {
    fs::DirBuilder::new().mode(0o700).create(dest)?;
    for name in ["case.json", "blind.json", "packet.json"] {
        let mut bytes = read(source, name, MAX_CASE)?.ok_or("missing synthetic case")?;
        if name == "case.json"
            && let Some(target) = target
        {
            let mut header: Value = serde_json::from_slice(&bytes)?;
            header["target"] = json!(target);
            bytes = encode(&header)?;
        }
        write_once(dest, name, &bytes)?;
    }
    let case = Digest::of_bytes(&fs::read(dest.join("case.json"))?);
    let originals: Vec<Value> = ["first.json", "second.json"]
        .into_iter()
        .map(|name| -> Result<Value> { Ok(serde_json::from_slice(&fs::read(source.join(name))?)?) })
        .collect::<Result<_>>()?;
    let process =
        |input: Option<&[u8]>| process_inner(dest, case, input, &mut None, Some(keys), false);
    let mut stage = process(None)?;
    for (index, (reviewer, key)) in reviewers.into_iter().enumerate() {
        let mut review = originals[index].clone();
        if target.is_some() {
            review["impact"] = json!("critical");
        }
        review["reviewer"] = json!(reviewer);
        review["view"] = stage["view_sha256"].clone();
        review["blind_attested"] = json!(index == 0);
        let payload = json!({"format":"hypertrial-signed-review/1", "role": if index == 0 {"first"} else {"second"},
            "case":case, "target":stage["target"], "revision":stage["revision"], "review":review});
        let signature = super::reviewer_keys::tests::sign(temporary, key, &encode(&payload)?);
        stage = process(Some(&encode(
            &json!({"payload":payload,"signature":signature}),
        )?))?;
    }
    Ok((
        case,
        Digest::from_hex(stage["final_sha256"].as_str().ok_or("final pin")?)?,
    ))
}

#[cfg(test)]
pub(super) fn verified(
    dir: &Path,
    case: Digest,
    expected: Digest,
) -> Result<(Value, Value, Disposition)> {
    let mut loaded = None;
    let summary = process_inner(dir, case, None, &mut loaded, None, false)?;
    verify_final(&summary, expected)?;
    let (packet, disposition) = loaded.ok_or("missing disposition")?;
    Ok((summary, packet, disposition))
}

// Replacement eligibility also requires the old packet and both signatures
// to still match the retained case and disposition. A forged submission naming
// a revoked key must never be enough to change a score.
#[cfg(test)]
pub(super) fn verified_signed(
    dir: &Path,
    case: Digest,
    expected: Digest,
    state: &Path,
) -> Result<(Value, Value, Disposition)> {
    let mut loaded = None;
    let summary = process_inner(dir, case, None, &mut loaded, Some(state), false)?;
    verify_final(&summary, expected)?;
    let (packet, disposition) = loaded.ok_or("missing disposition")?;
    Ok((summary, packet, disposition))
}

pub(super) fn verify_retired_loaded(
    dir: &Path,
    case: Digest,
    expected: Digest,
    keys: &super::reviewer_keys::Registry,
) -> Result<()> {
    let summary = process_with_keys(
        dir,
        case,
        None,
        &mut None,
        Some(ReviewerState::Loaded(keys)),
        true,
    )?;
    verify_final(&summary, expected)
}

pub(super) fn verified_signed_loaded(
    dir: &Path,
    case: Digest,
    expected: Digest,
    keys: &super::reviewer_keys::Registry,
) -> Result<(Value, Value, Disposition)> {
    let mut loaded = None;
    let summary = process_with_keys(
        dir,
        case,
        None,
        &mut loaded,
        Some(ReviewerState::Loaded(keys)),
        false,
    )?;
    verify_final(&summary, expected)?;
    let (packet, disposition) = loaded.ok_or("missing disposition")?;
    Ok((summary, packet, disposition))
}

/// Discover only complete, currently verified signed assessments.
pub(super) fn discover_signed(
    dir: &Path,
    keys: &super::reviewer_keys::Registry,
) -> Result<Option<(Digest, Digest)>> {
    let first = read(dir, "first.json", MAX_REVIEW)?;
    let second = read(dir, "second.json", MAX_REVIEW)?;
    if first.is_none() && second.is_none() {
        return Ok(None);
    }
    if first.is_none() || second.is_none() {
        return Err("partially signed review case".into());
    }
    let header = read(dir, "case.json", MAX_REVIEW)?.ok_or("missing review case")?;
    let case = Digest::of_bytes(&header);
    let summary = process_with_keys(
        dir,
        case,
        None,
        &mut None,
        Some(ReviewerState::Loaded(keys)),
        false,
    )?;
    let final_pin = Digest::from_hex(
        summary["final_sha256"]
            .as_str()
            .ok_or("missing signed outcome")?,
    )?;
    verify_final(&summary, final_pin)?;
    Ok(Some((case, final_pin)))
}

/// Caller holds a shared or exclusive lock on the private case directory.
pub(super) fn local_case_locked(dir: &Path, case: Digest) -> Result<(Value, Value)> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err("private review directory required".into());
    }
    let header = read(dir, "case.json", MAX_REVIEW)?.ok_or("missing review case")?;
    if Digest::of_bytes(&header) != case {
        return Err("review case pin changed".into());
    }
    let scope: Value = serde_json::from_slice(&header)?;
    if scope["format"] != "hypertrial-review-case/1" {
        return Err("unknown review case format".into());
    }
    let packet_pin = Digest::from_hex(scope["packet"].as_str().ok_or("missing packet")?)?;
    let view_pin = Digest::from_hex(scope["blind"].as_str().ok_or("missing view")?)?;
    let packet = read(dir, "packet.json", MAX_CASE)?.ok_or("missing packet")?;
    let blind = BlindStage::resume(packet.clone(), packet_pin, view_pin)?;
    if read(dir, "blind.json", MAX_CASE)?.as_deref() != Some(blind.view()) {
        return Err("recorded blind view changed".into());
    }
    Ok((scope, serde_json::from_slice(&packet)?))
}

fn process_inner(
    dir: &Path,
    case: Digest,
    submission: Option<&[u8]>,
    loaded: &mut Option<(Value, Disposition)>,
    reviewer_state: Option<&Path>,
    historical: bool,
) -> Result<Value> {
    if let Some(state) = reviewer_state {
        // Enrollment and revocation use an exclusive lock on this directory.
        // Hold one shared lock and one validated snapshot for the whole command.
        let guard = File::open(state)?;
        guard.try_lock_shared()?;
        let snapshot = super::reviewer_keys::load_optional(state)?;
        let keys = match snapshot.as_ref() {
            Some(keys) => ReviewerState::Loaded(keys),
            None => ReviewerState::Missing,
        };
        process_with_keys(dir, case, submission, loaded, Some(keys), historical)
    } else {
        process_with_keys(dir, case, submission, loaded, None, historical)
    }
}

fn process_with_keys(
    dir: &Path,
    case: Digest,
    submission: Option<&[u8]>,
    loaded: &mut Option<(Value, Disposition)>,
    reviewer_state: Option<ReviewerState<'_>>,
    historical: bool,
) -> Result<Value> {
    // Submission publication and case creation share the inventory lock.
    // Acquire it before the individual case lock to match inventory ordering.
    let _parent = if submission.is_some() {
        let canonical = dir.canonicalize()?;
        let parent = File::open(canonical.parent().ok_or("review case has no parent")?)?;
        parent.try_lock()?;
        Some(parent)
    } else {
        None
    };
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err("private review directory required".into());
    }
    let lock = File::open(dir)?;
    lock.try_lock()?;
    process_with_keys_locked(dir, case, submission, loaded, reviewer_state, historical)
}

fn process_with_keys_locked(
    dir: &Path,
    case: Digest,
    submission: Option<&[u8]>,
    loaded: &mut Option<(Value, Disposition)>,
    reviewer_state: Option<ReviewerState<'_>>,
    historical: bool,
) -> Result<Value> {
    let header = read(dir, "case.json", MAX_REVIEW)?.ok_or("incomplete case")?;
    if Digest::of_bytes(&header) != case {
        return Err("review case pin changed".into());
    }
    let scope: Value = serde_json::from_slice(&header)?;
    if scope["format"] != "hypertrial-review-case/1" {
        return Err("unknown case format".into());
    }
    let packet = Digest::from_hex(scope["packet"].as_str().ok_or("missing packet")?)?;
    let view = Digest::from_hex(scope["blind"].as_str().ok_or("missing view")?)?;
    let bytes = read(dir, "packet.json", MAX_CASE)?.ok_or("missing packet")?;
    let blind = BlindStage::resume(bytes.clone(), packet, view)?;
    let packet_value: Value = serde_json::from_slice(&bytes)?;
    let parse_review = |review: &[u8], first: bool| match reviewer_state {
        Some(state) => parse_signed(
            review,
            first,
            state,
            case,
            &scope,
            &packet_value,
            historical,
        ),
        None => parse(review, first),
    };
    if read(dir, "blind.json", MAX_CASE)?.as_deref() != Some(blind.view()) {
        return Err("recorded blind view changed".into());
    }
    let first = read(dir, "first.json", MAX_REVIEW)?;
    let second = read(dir, "second.json", MAX_REVIEW)?;
    let show = |stage: &str, digest: Digest, bytes: &[u8]| -> Result<Value> {
        Ok(
            json!({"format":"hypertrial-review-stage/1","stage":stage,"case":case,"target":scope["target"],"revision":packet_value["network_revision"],"evidence":packet,"view_sha256":digest,"view":serde_json::from_slice::<Value>(bytes)?,"permitted_to_block":false}),
        )
    };
    let Some(first) = first else {
        if second.is_some() {
            return Err("second review without first".into());
        }
        let Some(bytes) = submission else {
            return show("first", view, blind.view());
        };
        let next = blind.record(parse_review(bytes, true)?, true)?;
        write_once(dir, "first.json", bytes)?;
        return show("second", next.view_digest(), next.view());
    };
    let next = blind.record(parse_review(&first, true)?, true)?;
    let (verdict, second_digest) = match (second, submission) {
        (Some(_), Some(_)) => return Err("both reviews already recorded".into()),
        (None, None) => return show("second", next.view_digest(), next.view()),
        (Some(old), None) => (
            next.record(parse_review(&old, false)?)?,
            Digest::of_bytes(&old),
        ),
        (None, Some(bytes)) => {
            let verdict = next.record(parse_review(bytes, false)?)?;
            write_once(dir, "second.json", bytes)?;
            (verdict, Digest::of_bytes(bytes))
        }
    };
    let mut result = json!({"format":"hypertrial-review-stage/1","stage":"complete","case":case,"scope":scope,
        "first_sha256":Digest::of_bytes(&first),"second_sha256":second_digest,
        "disposition":serde_json::from_slice::<Value>(&verdict.bytes()?)?,"reviewer_identity":if reviewer_state.is_some() {"owner_enrolled_keys"} else {"caller_supplied"},
        "permitted_to_block":false,"permitted_to_publish":false});
    result["final_sha256"] = json!(Digest::of_bytes(&encode(&result)?));
    *loaded = Some((serde_json::from_slice(&bytes)?, verdict));
    Ok(result)
}

/// A retired pair must match its recorded receipt, even after key revocation.
/// The caller holds the case lock and never promotes historical dispositions.
pub(super) fn disposition_signed_locked(
    dir: &Path,
    case: Digest,
    keys: &super::reviewer_keys::Registry,
    retired: Option<Digest>,
) -> Result<Disposition> {
    let mut loaded = None;
    let summary = process_with_keys_locked(
        dir,
        case,
        None,
        &mut loaded,
        Some(ReviewerState::Loaded(keys)),
        retired.is_some(),
    )?;
    if let Some(expected) = retired {
        verify_final(&summary, expected)?;
    }
    if summary["stage"] != "complete" {
        return Err("signed review is incomplete".into());
    }
    Ok(loaded.ok_or("missing signed disposition")?.1)
}

fn verify_final(result: &Value, expected: Digest) -> Result<()> {
    if result["stage"] != "complete" || result["final_sha256"] != expected.to_string() {
        return Err("incomplete or changed review outcome".into());
    }
    Ok(())
}

pub(super) fn run(args: &[OsString]) -> Result<()> {
    if args.get(1).is_some_and(|op| op == "assess-local") {
        return super::local_findings::assess(args);
    }
    if args.get(1).is_some_and(|a| a == "keys") {
        return super::reviewer_keys::run(args);
    }
    if args.len() == 2 && args[1] == "canonicalize-review" {
        let mut bytes = Vec::new();
        io::stdin().take(MAX_REVIEW + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_REVIEW {
            return Err("review too large".into());
        }
        let payload: SignedPayload = serde_json::from_slice(&bytes)?;
        if payload.format != "hypertrial-signed-review/1"
            || !["first", "second"].contains(&payload.role.as_str())
        {
            return Err("invalid signed review format or role".into());
        }
        let encoded = serde_json_canonicalizer::to_vec(&payload)?;
        io::stdout().write_all(&encoded)?;
        return Ok(());
    }
    let signed = args.get(1).is_some_and(|op| {
        op == "show-signed"
            || op == "record-signed"
            || op == "verify-signed"
            || op == "verify-signed-history"
    });
    if signed {
        let (op, path, digest, state, pin) = match args {
            [_, op, path, digest, state] if op == "record-signed" || op == "show-signed" => (op, path, digest, state, None),
            [_, op, path, digest, state, pin] if op == "verify-signed" || op == "verify-signed-history" => (op, path, digest, state, Some(Digest::from_hex(pin.to_str().ok_or("invalid final digest")?)?)),
            _ => return Err("expected review-stage show-signed|record-signed DIRECTORY CASE_SHA256 STATE or verify-signed DIRECTORY CASE_SHA256 STATE FINAL_SHA256".into()),
        };
        let digest = Digest::from_hex(digest.to_str().ok_or("invalid case digest")?)?;
        let mut bytes = Vec::new();
        let input = if op == "record-signed" {
            io::stdin().take(MAX_REVIEW + 1).read_to_end(&mut bytes)?;
            Some(bytes.as_slice())
        } else {
            None
        };
        let historical = op == "verify-signed-history";
        let mut result = process_inner(
            Path::new(path),
            digest,
            input,
            &mut None,
            Some(Path::new(state)),
            historical,
        )?;
        if let Some(expected) = pin {
            verify_final(&result, expected)?;
        }
        if historical {
            // Old keys prove possession only. They cannot date a submission.
            result = json!({"historical_only":true, "scope":"signature_verification_only",
                "case":digest, "final_sha256":pin,
                "verified_signatures":true,"submitted_before_revocation":null,
                "eligible_for_owner_review":false,"permitted_to_block":false,"permitted_to_publish":false});
        }
        if result["stage"] == "complete" {
            result["externally_pinned"] = json!(pin.is_some());
        }
        println!("{}", result);
        return Ok(());
    }
    let (op,path,digest,pin)=match args {
        [_,op,path,digest] if op=="record" || op=="show" =>(op,path,digest,None),
        [_,op,path,digest,pin] if op=="verify" =>(op,path,digest,Some(Digest::from_hex(pin.to_str().ok_or("invalid final digest")?)?)),
        _=>return Err("expected review-stage show|record DIRECTORY CASE_SHA256 or review-stage verify DIRECTORY CASE_SHA256 FINAL_SHA256".into()),
    };
    let digest = Digest::from_hex(digest.to_str().ok_or("invalid case digest")?)?;
    let mut bytes = Vec::new();
    let input = if op == "record" {
        io::stdin().take(MAX_REVIEW + 1).read_to_end(&mut bytes)?;
        Some(bytes.as_slice())
    } else {
        None
    };
    let mut result = process(Path::new(path), digest, input)?;
    if let Some(expected) = pin {
        verify_final(&result, expected)?;
    }
    if result["stage"] == "complete" {
        result["externally_pinned"] = json!(pin.is_some());
    }
    println!("{}", result);
    Ok(())
}

#[cfg(test)]
pub(super) fn exercise(dir: &Path, packet: &Packet) {
    let network = Digest::of_bytes(b"fixture");
    let pin = start(dir, packet, "queue", network, &BTreeSet::new()).unwrap();
    assert!(start(dir, packet, "queue", network, &BTreeSet::new()).is_err());
    assert!(process(dir, network, None).is_err());
    let first = process(dir, pin, None).unwrap();
    assert_eq!(first["stage"], "first");
    assert!(first["view"].get("triage").is_none());
    let submit = |stage: &Value, who: &str, blind: bool| {
        encode(&json!({"reviewer":who,"view":stage["view_sha256"],"evidence":packet.digest(),"verdict":"code_violation","impact":"high","reasoning":"synthetic fixture","suggested_fix":"reject when full","blind_attested":blind})).unwrap()
    };
    let a = submit(&first, "first", true);
    let second = process(dir, pin, Some(&a)).unwrap();
    assert_eq!(second["stage"], "second");
    assert_eq!(second, process(dir, pin, None).unwrap());
    assert!(process(dir, pin, Some(&a)).is_err());
    assert!(process(dir, pin, Some(&submit(&second, "FIRST", false))).is_err());
    let b = submit(&second, "second", false);
    let done = process(dir, pin, Some(&b)).unwrap();
    assert_eq!(done["disposition"]["priority"], 2);
    assert_eq!(done["permitted_to_publish"], false);
    assert_eq!(done, process(dir, pin, None).unwrap());
    assert!(process(dir, pin, Some(&b)).is_err());
    let saved = Digest::from_hex(done["final_sha256"].as_str().unwrap()).unwrap();
    verify_final(&done, saved).unwrap();
    let mut changed: Value = serde_json::from_slice(&b).unwrap();
    changed["verdict"] = json!("unresolved");
    fs::write(dir.join("second.json"), encode(&changed).unwrap()).unwrap();
    assert!(verify_final(&process(dir, pin, None).unwrap(), saved).is_err());
    fs::write(dir.join("second.json"), b).unwrap();
    let original = fs::read(dir.join("blind.json")).unwrap();
    fs::write(dir.join("blind.json"), b"changed").unwrap();
    assert!(process(dir, pin, None).is_err());
    fs::write(dir.join("blind.json"), original).unwrap();
    fs::write(dir.join("packet.json"), b"changed").unwrap();
    assert!(process(dir, pin, None).is_err());

    // Exercise the signed production path with generated disposable keys.
    let signed_dir = dir.with_file_name("signed-reviews");
    let keys_dir = dir.with_file_name("reviewer-keys");
    fs::DirBuilder::new().mode(0o700).create(&keys_dir).unwrap();
    let parent = dir.parent().unwrap();
    let alice = super::reviewer_keys::tests::make_key(parent, "alice-test-key");
    let bob = super::reviewer_keys::tests::make_key(parent, "bob-test-key");
    super::reviewer_keys::tests::enroll(&keys_dir, "alice", &alice);
    super::reviewer_keys::tests::enroll(&keys_dir, "bob", &bob);
    let pin = start(&signed_dir, packet, "queue", network, &BTreeSet::new()).unwrap();
    let registry = super::reviewer_keys::load(&keys_dir).unwrap();
    assert!(discover_signed(&signed_dir, &registry).unwrap().is_none());
    let get = |submission: Option<&[u8]>| {
        process_inner(
            &signed_dir,
            pin,
            submission,
            &mut None,
            Some(&keys_dir),
            false,
        )
    };
    let first = get(None).unwrap();
    let signed_review = |stage: &Value, id: &str, private_key: &Path, blind: bool| {
        let payload = json!({"format":"hypertrial-signed-review/1","role":if blind {"first"} else {"second"},
            "case":pin,"target":"queue","revision":stage["revision"],
            "review":{"reviewer":id,"view":stage["view_sha256"],"evidence":packet.digest(),"verdict":"code_violation",
                "impact":"high","reasoning":"synthetic fixture","suggested_fix":"reject when full","blind_attested":blind}});
        let signature =
            super::reviewer_keys::tests::sign(parent, private_key, &encode(&payload).unwrap());
        encode(&json!({"payload":payload,"signature":signature})).unwrap()
    };
    let first_bytes = signed_review(&first, "alice", &alice, true);
    let mut altered: Value = serde_json::from_slice(&first_bytes).unwrap();
    altered["payload"]["review"]["impact"] = json!("critical");
    assert!(get(Some(&encode(&altered).unwrap())).is_err());
    altered["payload"]["role"] = json!("second");
    assert!(get(Some(&encode(&altered).unwrap())).is_err());
    assert!(get(Some(&a)).is_err());
    let second = get(Some(&first_bytes)).unwrap();
    assert!(discover_signed(&signed_dir, &registry).is_err());
    assert_eq!(second["stage"], "second");
    assert!(get(Some(&first_bytes)).is_err());
    let second_bytes = signed_review(&second, "bob", &bob, false);
    let done = get(Some(&second_bytes)).unwrap();
    assert_eq!(done["reviewer_identity"], "owner_enrolled_keys");
    let final_digest = Digest::from_hex(done["final_sha256"].as_str().unwrap()).unwrap();
    assert_eq!(
        discover_signed(&signed_dir, &registry).unwrap(),
        Some((pin, final_digest))
    );
    assert!(verified_signed(&signed_dir, pin, final_digest, &keys_dir).is_ok());
    assert!(verified_signed(dir, network, final_digest, &keys_dir).is_err());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_stages_bind_the_scope_view_and_review_and_fail_after_revocation() {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let case_dir = temp.path().join("case");
        fs::DirBuilder::new().mode(0o700).create(&state).unwrap();
        fs::DirBuilder::new().mode(0o700).create(&case_dir).unwrap();
        let alice = super::super::reviewer_keys::tests::make_key(temp.path(), "alice");
        let bob = super::super::reviewer_keys::tests::make_key(temp.path(), "bob");
        super::super::reviewer_keys::tests::enroll(&state, "alice", &alice);
        super::super::reviewer_keys::tests::enroll(&state, "bob", &bob);
        let revision = "a".repeat(40);
        let claim = json!({"id":"claim","subject":"queue","statement":"full"});
        let check =
            json!({"id":"check","method":"trace","body":[],"failing_control":[],"witness":[]});
        let result = json!({"id":"result","revision":revision,"outcome":"failed","control_outcome":"failed","witness_reached":true,"artifact":"source","method":"trace","coverage":[],"correspondence":"unknown","log_digest":"log"});
        let packet = json!({"format":"hypertrial-confirmation/1","reviews":[],"network_revision":revision,"snapshot":"snapshot","adapter_tree":"tree","harness":"harness","image":"image","claim":claim,"minimized_check":check,"fresh_result":result,"fresh_log":{"runs":[]}});
        let packet_bytes = encode(&packet).unwrap();
        let packet_pin = Digest::of_bytes(&packet_bytes);
        let blind = encode(&json!({"format":"hypertrial-blind-review/1","evidence":packet_pin,"network_revision":revision,"snapshot":"snapshot","adapter_tree":"tree","harness":"harness","image":"image","claim":claim,"minimized_check":check,"fresh_result":result,"runs":[]})).unwrap();
        let blind_pin = Digest::of_bytes(&blind);
        let header = encode(&json!({"format":"hypertrial-review-case/1","packet":packet_pin,"blind":blind_pin,"target":"queue","network":Digest::of_bytes(b"network"),"holds":[]})).unwrap();
        let case = Digest::of_bytes(&header);
        write_once(&case_dir, "packet.json", &packet_bytes).unwrap();
        write_once(&case_dir, "blind.json", &blind).unwrap();
        write_once(&case_dir, "case.json", &header).unwrap();
        let process_signed = |submission: Option<&[u8]>| {
            process_inner(&case_dir, case, submission, &mut None, Some(&state), false)
        };
        let guard = File::open(&state).unwrap();
        guard.try_lock().unwrap();
        assert!(
            process_signed(None).is_err(),
            "exclusive key update blocks review"
        );
        drop(guard);
        let make = |stage: &Value, reviewer: &str, private: &Path, first: bool| {
            let payload = json!({"format":"hypertrial-signed-review/1","role":if first {"first"} else {"second"},"case":case,"target":"queue","revision":revision,"review":{"reviewer":reviewer,"evidence":packet_pin,"view":stage["view_sha256"],"verdict":"code_violation","impact":"high","reasoning":"confirmed the failure","suggested_fix":"reject the item","blind_attested":first}});
            let signature = super::super::reviewer_keys::tests::sign(
                temp.path(),
                private,
                &encode(&payload).unwrap(),
            );
            encode(&json!({"payload":payload,"signature":signature})).unwrap()
        };
        let first = process_signed(None).unwrap();
        let a = make(&first, "alice", &alice, true);
        let empty_state = temp.path().join("empty-state");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&empty_state)
            .unwrap();
        assert_eq!(
            process_inner(&case_dir, case, None, &mut None, Some(&empty_state), false).unwrap()["stage"],
            "first"
        );
        assert!(
            process_inner(
                &case_dir,
                case,
                Some(&a),
                &mut None,
                Some(&empty_state),
                false
            )
            .is_err()
        );
        let mut changed: Value = serde_json::from_slice(&a).unwrap();
        changed["payload"]["review"]["reasoning"] = json!("altered");
        assert!(process_signed(Some(&encode(&changed).unwrap())).is_err());
        changed["payload"]["role"] = json!("second");
        assert!(process_signed(Some(&encode(&changed).unwrap())).is_err());
        for (field, replacement) in [
            ("role", "second".to_string()),
            ("case", Digest::of_bytes(b"different case").to_string()),
            ("target", "other project".to_string()),
            ("revision", "b".repeat(40)),
        ] {
            let mut wrong: Value = serde_json::from_slice(&a).unwrap();
            wrong["payload"][field] = json!(replacement);
            wrong["signature"] = json!(super::super::reviewer_keys::tests::sign(
                temp.path(),
                &alice,
                &encode(&wrong["payload"]).unwrap()
            ));
            assert!(
                process_signed(Some(&encode(&wrong).unwrap())).is_err(),
                "{field}"
            );
        }
        for field in ["evidence", "view"] {
            let mut wrong: Value = serde_json::from_slice(&a).unwrap();
            wrong["payload"]["review"][field] = json!(Digest::of_bytes(b"different").to_string());
            wrong["signature"] = json!(super::super::reviewer_keys::tests::sign(
                temp.path(),
                &alice,
                &encode(&wrong["payload"]).unwrap()
            ));
            assert!(
                process_signed(Some(&encode(&wrong).unwrap())).is_err(),
                "{field}"
            );
        }
        let parent = File::open(temp.path()).unwrap();
        let before: Vec<_> = ["case.json", "packet.json", "blind.json"]
            .iter()
            .map(|name| fs::read(case_dir.join(name)).unwrap())
            .collect();
        parent.try_lock_shared().unwrap();
        assert!(process_signed(Some(&a)).is_err());
        fs::create_dir(case_dir.join("child")).unwrap();
        let alias = case_dir.join("child/..");
        assert_eq!(
            alias.canonicalize().unwrap(),
            case_dir.canonicalize().unwrap()
        );
        assert!(process_inner(&alias, case, Some(&a), &mut None, Some(&state), false).is_err());
        assert!(!case_dir.join("first.json").exists());
        assert!(!case_dir.join("second.json").exists());
        for (name, bytes) in ["case.json", "packet.json", "blind.json"]
            .iter()
            .zip(before)
        {
            assert_eq!(fs::read(case_dir.join(name)).unwrap(), bytes);
        }
        drop(parent);
        let second = process_inner(&alias, case, Some(&a), &mut None, Some(&state), false).unwrap();
        fs::remove_dir(case_dir.join("child")).unwrap();
        assert_eq!(second["stage"], "second");
        assert!(process_signed(Some(&a)).is_err());
        assert!(process_signed(Some(&make(&second, "alice", &alice, false))).is_err());
        let b = make(&second, "bob", &bob, false);
        let completed = process_signed(Some(&b)).unwrap();
        let final_pin = Digest::from_hex(completed["final_sha256"].as_str().unwrap()).unwrap();
        assert!(verified_signed(&case_dir, case, final_pin, &state).is_ok());
        super::super::reviewer_keys::tests::revoke(&state, "alice");
        assert!(verified_signed(&case_dir, case, final_pin, &state).is_err());
        let historical =
            process_inner(&case_dir, case, None, &mut None, Some(&state), true).unwrap();
        verify_final(&historical, final_pin).unwrap();
    }
    #[test]
    fn rejects_review_paths_inside_original_data_even_via_links() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let state = dir.path().join("state");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&state).unwrap();
        let link = dir.path().join("alias");
        std::os::unix::fs::symlink(&state, &link).unwrap();
        assert!(check_location(&dir.path().join("private"), &source, &state).is_ok());
        for path in [&source, &state, &link] {
            assert!(check_location(&path.join("private"), &source, &state).is_err());
            assert!(check_location(path, &source, &state).is_err());
        }
    }

    #[test]
    fn refuse_linked_or_incomplete_records_and_duplicate_writes() {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("private");
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let digest = Digest::of_bytes(b"case");
        assert!(process(&dir, digest, None).is_err());
        write_once(&dir, "first.json", b"first").unwrap();
        assert!(write_once(&dir, "first.json", b"second").is_err());
        std::os::unix::fs::symlink(dir.join("first.json"), dir.join("second.json")).unwrap();
        assert!(read(&dir, "second.json", MAX_REVIEW).is_err());
        assert!(read(&dir, "first.json", 4).is_err());
        assert!(parse(br#"{"reviewer":"one","reviewer":"two"}"#, true).is_err());
    }
}
