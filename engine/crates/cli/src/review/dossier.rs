//! Local coordinator records for external reviewers. A view is untrusted data.
//! No reviewer identity or attestation supplied here has owner authority.
use super::{Digest, Result, Value, json};
use hypertrial_orchestration::confirmation::{
    Packet,
    reviews::{BlindStage, Disposition, Impact, Review, Verdict},
};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::Path,
};

const MAX_CASE: u64 = 64 * 1024 * 1024;
const MAX_REVIEW: u64 = 32768;

fn encode(value: &Value) -> Result<Vec<u8>> {
    Ok(serde_json_canonicalizer::to_vec(value)?)
}

fn write_once(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(dir.join(name))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}
fn read(dir: &Path, name: &str, cap: u64) -> Result<Option<Vec<u8>>> {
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
    fs::DirBuilder::new().mode(0o700).create(dir)?;
    write_once(dir, "packet.json", packet.bytes())?;
    write_once(dir, "blind.json", blind.view())?;
    write_once(dir, "case.json", &header)?;
    File::open(
        dir.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(".")),
    )?
    .sync_all()?;
    Ok(Digest::of_bytes(&header))
}

#[derive(Deserialize)]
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
    process_inner(dir, case, submission, &mut None)
}

pub(super) fn verified(
    dir: &Path,
    case: Digest,
    expected: Digest,
) -> Result<(Value, Value, Disposition)> {
    let mut loaded = None;
    let summary = process_inner(dir, case, None, &mut loaded)?;
    verify_final(&summary, expected)?;
    let (packet, disposition) = loaded.ok_or("missing disposition")?;
    Ok((summary, packet, disposition))
}

fn process_inner(
    dir: &Path,
    case: Digest,
    submission: Option<&[u8]>,
    loaded: &mut Option<(Value, Disposition)>,
) -> Result<Value> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err("private review directory required".into());
    }
    let lock = File::open(dir)?;
    lock.try_lock()?;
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
    if read(dir, "blind.json", MAX_CASE)?.as_deref() != Some(blind.view()) {
        return Err("recorded blind view changed".into());
    }
    let first = read(dir, "first.json", MAX_REVIEW)?;
    let second = read(dir, "second.json", MAX_REVIEW)?;
    let show = |stage: &str, digest: Digest, bytes: &[u8]| -> Result<Value> {
        Ok(
            json!({"format":"hypertrial-review-stage/1","stage":stage,"evidence":packet,"view_sha256":digest,"view":serde_json::from_slice::<Value>(bytes)?,"permitted_to_block":false}),
        )
    };
    let Some(first) = first else {
        if second.is_some() {
            return Err("second review without first".into());
        }
        let Some(bytes) = submission else {
            return show("first", view, blind.view());
        };
        let next = blind.record(parse(bytes, true)?, true)?;
        write_once(dir, "first.json", bytes)?;
        return show("second", next.view_digest(), next.view());
    };
    let next = blind.record(parse(&first, true)?, true)?;
    let (verdict, second_digest) = match (second, submission) {
        (Some(_), Some(_)) => return Err("both reviews already recorded".into()),
        (None, None) => return show("second", next.view_digest(), next.view()),
        (Some(old), None) => (next.record(parse(&old, false)?)?, Digest::of_bytes(&old)),
        (None, Some(bytes)) => {
            let verdict = next.record(parse(bytes, false)?)?;
            write_once(dir, "second.json", bytes)?;
            (verdict, Digest::of_bytes(bytes))
        }
    };
    let mut result = json!({"format":"hypertrial-review-stage/1","stage":"complete","case":case,"scope":scope,
        "first_sha256":Digest::of_bytes(&first),"second_sha256":second_digest,
        "disposition":serde_json::from_slice::<Value>(&verdict.bytes()?)?,"reviewer_identity":"caller_supplied",
        "permitted_to_block":false,"permitted_to_publish":false});
    result["final_sha256"] = json!(Digest::of_bytes(&encode(&result)?));
    *loaded = Some((serde_json::from_slice(&bytes)?, verdict));
    Ok(result)
}

fn verify_final(result: &Value, expected: Digest) -> Result<()> {
    if result["stage"] != "complete" || result["final_sha256"] != expected.to_string() {
        return Err("incomplete or changed review outcome".into());
    }
    Ok(())
}

pub(super) fn run(args: &[OsString]) -> Result<()> {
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
}

#[cfg(test)]
mod tests {
    use super::*;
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
