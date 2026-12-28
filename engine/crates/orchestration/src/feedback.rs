//! Canonical local feedback journal. Authentication is supplied by its caller.
use hypertrial_contracts::Digest;
use hypertrial_decision::review::{
    Answer, Category,
    feedback::{Event, Kind, Report, replay},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

const LIMIT: u64 = 8 * 1024 * 1024;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    version: u32,
    id: String,
    sequence: u64,
    week: u64,
    kind: Action,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Shown {
        finding: String,
        category: String,
        confirmation: String,
    },
    Answered {
        finding: String,
        answer: String,
        seconds: u32,
    },
    Reviewed {
        finding: String,
        seconds: u32,
    },
    Reenabled {
        category: String,
        revision: String,
    },
    MissedBug {
        bug: String,
        evidence: String,
    },
    Retention {
        claim: String,
        retained: bool,
        decision: String,
    },
}
fn category(value: &str) -> Result<Category> {
    Ok(match value {
        "sources_disagree" => Category::SourcesDisagree,
        "behavior_changed" => Category::BehaviorChanged,
        "step_changed" => Category::StepChanged,
        "breaks_approved_claim" => Category::BreaksApprovedClaim,
        _ => return Err("unknown category".into()),
    })
}
fn category_name(value: Category) -> &'static str {
    match value {
        Category::SourcesDisagree => "sources_disagree",
        Category::BehaviorChanged => "behavior_changed",
        Category::StepChanged => "step_changed",
        Category::BreaksApprovedClaim => "breaks_approved_claim",
    }
}
fn digest(value: String) -> Result<Digest> {
    Ok(Digest::from_hex(&value)?)
}
impl Wire {
    fn from_event(e: &Event) -> Self {
        let kind = match &e.kind {
            Kind::Shown {
                finding,
                category,
                confirmation,
            } => Action::Shown {
                finding: finding.to_string(),
                category: category_name(*category).into(),
                confirmation: confirmation.to_string(),
            },
            Kind::Answered {
                finding,
                answer,
                seconds,
            } => Action::Answered {
                finding: finding.to_string(),
                answer: match answer {
                    Answer::Fix => "fix",
                    Answer::NotUseful => "not_useful",
                }
                .into(),
                seconds: *seconds,
            },
            Kind::Reviewed { finding, seconds } => Action::Reviewed {
                finding: finding.to_string(),
                seconds: *seconds,
            },
            Kind::Reenabled { category, revision } => Action::Reenabled {
                category: category_name(*category).into(),
                revision: revision.to_string(),
            },
            Kind::MissedBug { bug, evidence } => Action::MissedBug {
                bug: bug.to_string(),
                evidence: evidence.to_string(),
            },
            Kind::Retention {
                claim,
                retained,
                decision,
            } => Action::Retention {
                claim: claim.to_string(),
                retained: *retained,
                decision: decision.to_string(),
            },
        };
        Self {
            version: e.version,
            id: e.id.to_string(),
            sequence: e.sequence,
            week: e.week,
            kind,
        }
    }
    fn event(self) -> Result<Event> {
        let kind = match self.kind {
            Action::Shown {
                finding,
                category: c,
                confirmation,
            } => Kind::Shown {
                finding: digest(finding)?,
                category: category(&c)?,
                confirmation: digest(confirmation)?,
            },
            Action::Answered {
                finding,
                answer,
                seconds,
            } => Kind::Answered {
                finding: digest(finding)?,
                answer: match answer.as_str() {
                    "fix" => Answer::Fix,
                    "not_useful" => Answer::NotUseful,
                    _ => return Err("unknown answer".into()),
                },
                seconds,
            },
            Action::Reviewed { finding, seconds } => Kind::Reviewed {
                finding: digest(finding)?,
                seconds,
            },
            Action::Reenabled {
                category: c,
                revision,
            } => Kind::Reenabled {
                category: category(&c)?,
                revision: digest(revision)?,
            },
            Action::MissedBug { bug, evidence } => Kind::MissedBug {
                bug: digest(bug)?,
                evidence: digest(evidence)?,
            },
            Action::Retention {
                claim,
                retained,
                decision,
            } => Kind::Retention {
                claim: digest(claim)?,
                retained,
                decision: digest(decision)?,
            },
        };
        Ok(Event {
            version: self.version,
            id: digest(self.id)?,
            sequence: self.sequence,
            week: self.week,
            kind,
        })
    }
}
// RFC 8785 serializes numbers as binary64. Never round an authenticated
// counter or record a value other readers cannot recover exactly.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
fn check_counters(sequence: u64, week: u64) -> Result<()> {
    if sequence > MAX_SAFE_INTEGER || week > MAX_SAFE_INTEGER {
        return Err("journal counter exceeds the safe JSON integer range".into());
    }
    Ok(())
}
/// Encode a complete event in canonical JSON.
pub fn encode(event: &Event) -> Result<Vec<u8>> {
    check_counters(event.sequence, event.week)?;
    Ok(serde_json_canonicalizer::to_vec(&Wire::from_event(event))?)
}
/// Decode only exact canonical, versioned event bytes.
pub fn decode(bytes: &[u8]) -> Result<Event> {
    if bytes.len() > 4096 {
        return Err("event too large".into());
    }
    let wire: Wire = serde_json::from_slice(bytes)?;
    check_counters(wire.sequence, wire.week)?;
    if serde_json_canonicalizer::to_vec(&wire)? != bytes {
        return Err("noncanonical event".into());
    }
    let e = wire.event()?;
    if e.version != 1 {
        return Err("unknown event version".into());
    }
    Ok(e)
}
fn safe_directory(path: &Path) -> Result<()> {
    let mut current = std::path::PathBuf::new();
    for part in path.components() {
        current.push(part);
        let m = fs::symlink_metadata(&current)?;
        if m.file_type().is_symlink() || !m.is_dir() {
            return Err("unsafe journal path".into());
        }
    }
    Ok(())
}
fn raw_load(dir: &Path) -> Result<(Vec<Event>, Vec<u8>)> {
    safe_directory(dir)?;
    let path = dir.join("feedback.jsonl");
    let m = match fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if dir.join("feedback-protected-v2").exists() {
                return Err("feedback read barrier missing".into());
            }
            return Ok((vec![], vec![]));
        }
        Err(e) => return Err(e.into()),
    };
    if !m.is_file() || m.len() > LIMIT + READ_BARRIER.len() as u64 {
        return Err("invalid journal file".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT + READ_BARRIER.len() as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT + READ_BARRIER.len() as u64
        || (!bytes.is_empty() && !bytes.ends_with(b"\n"))
    {
        return Err("torn or oversized journal".into());
    }
    bytes = logical_bytes(dir, &bytes)?.to_vec();
    Ok((decode_journal(&bytes)?, bytes))
}
const READ_BARRIER: &[u8] = b"hypertrial-feedback-v2\n";
fn logical_bytes<'a>(dir: &Path, physical: &'a [u8]) -> Result<&'a [u8]> {
    if dir.join("feedback-protected-v2").exists() {
        return physical
            .strip_prefix(READ_BARRIER)
            .ok_or_else(|| "feedback read barrier missing".into());
    }
    Ok(physical)
}

fn decode_journal(bytes: &[u8]) -> Result<Vec<Event>> {
    if bytes.len() as u64 > LIMIT || (!bytes.is_empty() && !bytes.ends_with(b"\n")) {
        return Err("torn or oversized journal".into());
    }
    let events = bytes
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .map(decode)
        .collect::<Result<Vec<_>>>()?;
    if bytes.iter().filter(|b| **b == b'\n').count() != events.len() {
        return Err("empty journal entry".into());
    }
    let mut ids = std::collections::BTreeSet::new();
    if events.iter().any(|event| !ids.insert(event.id)) {
        return Err("duplicate journal event".into());
    }
    Ok(events)
}
const ANCHOR: &str = "feedback.anchor";
const INTENT: &str = "feedback.pending";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    previous: String,
    previous_len: u64,
    next: String,
    event: String,
}

fn private_read(path: &Path, limit: u64) -> Result<Option<Vec<u8>>> {
    let m = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !m.is_file() || m.len() > limit {
        return Err("invalid feedback metadata".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err("oversized feedback metadata".into());
    }
    Ok(Some(bytes))
}

fn anchor(dir: &Path) -> Result<Option<Digest>> {
    private_read(&dir.join(ANCHOR), 64)?
        .map(|bytes| Ok(Digest::from_hex(std::str::from_utf8(&bytes)?)?))
        .transpose()
}

fn verify_anchor(dir: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(pin) = anchor(dir)?
        && (!dir.join("feedback.jsonl").is_file() || pin != Digest::of_bytes(bytes))
    {
        return Err("committed feedback journal missing or changed".into());
    }
    Ok(())
}

fn load(dir: &Path) -> Result<(Vec<Event>, Vec<u8>)> {
    safe_directory(dir)?;
    let protected = private_read(&dir.join("feedback-protected-v2"), 64)?;
    let barrier = private_read(&dir.join("feedback.lock"), 64)?;
    if (protected.is_some() || barrier.as_deref() == Some(LEGACY_BARRIER))
        && (protected.as_deref() != Some(LEGACY_BARRIER)
            || barrier.as_deref() != Some(LEGACY_BARRIER))
    {
        return Err("legacy writer barrier missing or changed".into());
    }
    if private_read(&dir.join(INTENT), LIMIT)?.is_some() {
        return Err("feedback append interrupted; reconcile before reading".into());
    }
    let (events, bytes) = raw_load(dir)?;
    verify_anchor(dir, &bytes)?;
    Ok((events, bytes))
}

fn write_atomic(dir: &Path, name: &str, temporary: &str, bytes: &[u8]) -> Result<()> {
    let temp = dir.join(temporary);
    if let Ok(meta) = fs::symlink_metadata(&temp)
        && !meta.is_file()
    {
        return Err("unsafe feedback temporary file".into());
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(temp, dir.join(name))?;
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

fn write_anchor(dir: &Path, pin: Digest) -> Result<()> {
    write_atomic(
        dir,
        ANCHOR,
        "feedback.anchor.new",
        pin.to_string().as_bytes(),
    )
}

// Complete an interrupted write only after authenticating the recorded event.
// Both the journal and its prior anchor must match the retained transaction.
fn recover(dir: &Path, limit: usize, verify: &dyn Fn(&Event) -> bool) -> Result<()> {
    let Some(data) = private_read(&dir.join(INTENT), LIMIT)? else {
        return Ok(());
    };
    let pending: Pending = serde_json::from_slice(&data)?;
    if serde_json_canonicalizer::to_vec(&pending)? != data {
        return Err("invalid feedback transaction".into());
    }
    let previous = Digest::from_hex(&pending.previous)?;
    let next = Digest::from_hex(&pending.next)?;
    let event = decode(pending.event.as_bytes())?;
    if !verify(&event) {
        return Err("interrupted event authentication failed".into());
    }
    let physical = private_read(
        &dir.join("feedback.jsonl"),
        LIMIT + READ_BARRIER.len() as u64,
    )?
    .unwrap_or_default();
    let bytes = logical_bytes(dir, &physical)?.to_vec();
    let previous_len = usize::try_from(pending.previous_len)?;
    if previous_len > bytes.len() || Digest::of_bytes(&bytes[..previous_len]) != previous {
        return Err("interrupted feedback prefix changed".into());
    }
    let current = Digest::of_bytes(&bytes);
    let current_anchor = anchor(dir)?;
    if current_anchor.is_some_and(|p| p != previous && p != next) {
        return Err("interrupted feedback anchor mismatch".into());
    }
    let mut intended = bytes[..previous_len].to_vec();
    let mut line = pending.event.as_bytes().to_vec();
    line.push(b'\n');
    if current != next {
        if !line.starts_with(&bytes[previous_len..]) {
            return Err("interrupted feedback suffix changed".into());
        }
        if current_anchor == Some(next) {
            return Err("committed journal was truncated".into());
        }
        let mut events = decode_journal(&bytes[..previous_len])?;
        if !events.iter().all(verify) {
            return Err("event authentication failed".into());
        }
        events.push(event.clone());
        replay(&events, limit, |_, _, _| true)?;
        intended.extend_from_slice(pending.event.as_bytes());
        intended.push(b'\n');
        let header_len = if dir.join("feedback-protected-v2").exists() {
            READ_BARRIER.len()
        } else {
            0
        };
        if Digest::of_bytes(&intended) != next
            || intended.len().saturating_add(header_len) as u64 > LIMIT + READ_BARRIER.len() as u64
        {
            return Err("interrupted feedback transaction mismatch".into());
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(dir.join("feedback.jsonl"))?;
        let header_len = if dir.join("feedback-protected-v2").exists() {
            READ_BARRIER.len() as u64
        } else {
            0
        };
        file.set_len(pending.previous_len + header_len)?;
        file.write_all(&line)?;
        file.sync_all()?;
        fs::File::open(dir)?.sync_all()?;
    } else {
        let events = decode_journal(&bytes)?;
        if events.last() != Some(&event) || !events.iter().all(verify) {
            return Err("interrupted feedback mismatch".into());
        }
        replay(&events, limit, |_, _, _| true)?;
    }
    write_anchor(dir, next)?;
    fs::remove_file(dir.join(INTENT))?;
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

/// Read and verify all entries. The verifier authenticates every event and its evidence pins.
pub fn read(dir: &Path, limit: usize, verify: &dyn Fn(&Event) -> bool) -> Result<(Digest, Report)> {
    let (events, bytes) = load(dir)?;
    if !events.iter().all(verify) {
        return Err("event authentication failed".into());
    }
    let report = replay(&events, limit, |_, _, _| true)?;
    Ok((Digest::of_bytes(&bytes), report))
}
const LEGACY_BARRIER: &[u8] = b"hypertrial-feedback-v2\n";

fn acquire_lock(dir: &Path) -> Result<fs::File> {
    safe_directory(dir)?;
    let lockpath = dir.join("feedback.lock.v2");
    if let Ok(meta) = fs::symlink_metadata(&lockpath)
        && !meta.is_file()
    {
        return Err("unsafe feedback lock".into());
    }
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(lockpath)?;
    lock.try_lock()?;
    let legacy = dir.join("feedback.lock");
    if legacy.symlink_metadata().is_err()
        && dir
            .join("feedback-protected-v2")
            .symlink_metadata()
            .is_err()
    {
        if private_read(&dir.join(INTENT), LIMIT)?.is_some() {
            return Err("interrupted feedback append requires recovery before upgrade".into());
        }
        let (_, prior) = raw_load(dir)?;
        verify_anchor(dir, &prior)?;
    }
    let created = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&legacy)
    {
        Ok(mut file) => {
            if private_read(&dir.join("feedback-protected-v2"), 64)?.is_some() {
                return Err("legacy writer barrier was removed".into());
            }
            file.write_all(LEGACY_BARRIER)?;
            file.sync_all()?;
            fs::File::open(dir)?.sync_all()?;
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if private_read(&legacy, 64)?.as_deref() != Some(LEGACY_BARRIER) {
                return Err("legacy feedback lock requires reconciliation".into());
            }
            false
        }
        Err(e) => return Err(e.into()),
    };
    let marker = dir.join("feedback-protected-v2");
    if !created && private_read(&marker, 64)?.is_none() {
        return Err("legacy writer marker missing or initialization interrupted".into());
    }
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(marker)
    {
        Ok(mut file) => {
            file.write_all(LEGACY_BARRIER)?;
            file.sync_all()?;
            fs::File::open(dir)?.sync_all()?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if private_read(&dir.join("feedback-protected-v2"), 64)?.as_deref()
                != Some(LEGACY_BARRIER)
            {
                return Err("invalid legacy writer marker".into());
            }
        }
        Err(e) => return Err(e.into()),
    }
    if created {
        if private_read(&dir.join(INTENT), LIMIT)?.is_some() {
            return Err("interrupted feedback append requires recovery before upgrade".into());
        }
        let journal = dir.join("feedback.jsonl");
        let bytes = private_read(&journal, LIMIT)?.unwrap_or_default();
        decode_journal(&bytes)?;
        verify_anchor(dir, &bytes)?;
        let mut guarded = READ_BARRIER.to_vec();
        guarded.extend_from_slice(&bytes);
        write_atomic(dir, "feedback.jsonl", "feedback.header.new", &guarded)?;
    } else {
        let physical = private_read(
            &dir.join("feedback.jsonl"),
            LIMIT + READ_BARRIER.len() as u64,
        )?
        .ok_or("feedback read barrier missing")?;
        logical_bytes(dir, &physical)?;
    }
    Ok(lock)
}

/// Hold older feedback writers before publishing shared policy or registration.
pub fn protect_legacy_writers(dir: &Path) -> Result<()> {
    let _lock = acquire_lock(dir)?;
    Ok(())
}

/// Reconcile an authenticated append interrupted after its transaction was
/// persisted. A malformed transaction or changed journal stays held for review.
pub fn reconcile(dir: &Path, limit: usize, verify: &dyn Fn(&Event) -> bool) -> Result<()> {
    let _lock = acquire_lock(dir)?;
    recover(dir, limit, verify)
}

/// Append a verified event after checking the digest of the entire prior journal.
/// A stale lock, torn write or rejected callback holds further appends.
pub fn append(
    dir: &Path,
    expected: Digest,
    event: &Event,
    limit: usize,
    verify: &dyn Fn(&Event) -> bool,
) -> Result<Digest> {
    safe_directory(dir)?;
    let _lock = acquire_lock(dir)?;
    recover(dir, limit, verify)?;
    let (mut events, bytes) = load(dir)?;
    if Digest::of_bytes(&bytes) != expected {
        return Err("stale journal tip".into());
    }
    if !events.iter().all(verify) || !verify(event) {
        return Err("event authentication failed".into());
    }
    if events
        .iter()
        .any(|old| old.id == event.id || old.sequence == event.sequence)
    {
        return Err("duplicate journal event".into());
    }
    events.push(event.clone());
    replay(&events, limit, |_, _, _| true)?;
    let mut line = encode(event)?;
    line.push(b'\n');
    if bytes.len().saturating_add(line.len()) as u64 > LIMIT {
        return Err("journal full".into());
    }
    let mut all = bytes;
    all.extend(&line);
    let next = Digest::of_bytes(&all);
    let pending = Pending {
        previous: expected.to_string(),
        previous_len: (all.len() - line.len()) as u64,
        next: next.to_string(),
        event: String::from_utf8(line[..line.len() - 1].to_vec())?,
    };
    if private_read(&dir.join(INTENT), LIMIT)?.is_some() {
        return Err("another feedback transaction exists".into());
    }
    write_atomic(
        dir,
        INTENT,
        "feedback.pending.new",
        &serde_json_canonicalizer::to_vec(&pending)?,
    )?;
    recover(dir, limit, verify)?;
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event(n: u64) -> Event {
        Event {
            version: 1,
            id: Digest::of_bytes(&n.to_be_bytes()),
            sequence: n,
            week: 1,
            kind: Kind::MissedBug {
                bug: Digest::of_bytes(&[n as u8]),
                evidence: Digest::of_bytes(b"proof"),
            },
        }
    }
    #[test]
    fn canonical_codec_rejects_mutated_and_unknown_data() {
        let e = event(1);
        let b = encode(&e).unwrap();
        assert_eq!(decode(&b).unwrap(), e);
        assert!(decode(&[b.as_slice(), b" "].concat()).is_err());
        assert!(decode(br#"{"version":2}"#).is_err());
    }
    fn journal_dir() -> tempfile::TempDir {
        tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
    }
    #[test]
    fn unsafe_json_counters_never_change_the_journal() {
        let d = journal_dir();
        let mut first = event(1);
        first.week = MAX_SAFE_INTEGER;
        let tip = append(d.path(), Digest::of_bytes(b""), &first, 2, &|_| true).unwrap();
        let path = d.path().join("feedback.jsonl");
        let original = fs::read(&path).unwrap();
        assert_eq!(load(d.path()).unwrap().0, vec![first]);
        for n in [MAX_SAFE_INTEGER + 1, MAX_SAFE_INTEGER + 2, u64::MAX] {
            for e in [
                Event {
                    week: n,
                    ..event(2)
                },
                Event {
                    sequence: n,
                    ..event(2)
                },
            ] {
                assert!(encode(&e).is_err());
                let wire = serde_json::to_vec(&Wire::from_event(&e)).unwrap();
                assert!(decode(&wire).is_err());
                assert!(append(d.path(), tip, &e, 2, &|_| true).is_err());
                assert_eq!(fs::read(&path).unwrap(), original);
                assert_eq!(read(d.path(), 2, &|_| true).unwrap().0, tip);
            }
        }
    }
    #[test]
    fn journal_checks_authentication_tip_order_and_torn_data() {
        let d = journal_dir();
        let empty = Digest::of_bytes(b"");
        let e = event(1);
        assert!(append(d.path(), empty, &e, 2, &|_| false).is_err());
        let tip = append(d.path(), empty, &e, 2, &|_| true).unwrap();
        assert_eq!(read(d.path(), 2, &|_| true).unwrap().0, tip);
        assert!(append(d.path(), empty, &event(2), 2, &|_| true).is_err());
        assert!(append(d.path(), tip, &e, 2, &|_| true).is_err());
        assert!(append(d.path(), tip, &event(3), 2, &|_| true).is_err());
        assert!(read(d.path(), 2, &|_| false).is_err());
        OpenOptions::new()
            .append(true)
            .open(d.path().join("feedback.jsonl"))
            .unwrap()
            .write_all(b"{")
            .unwrap();
        assert!(read(d.path(), 2, &|_| true).is_err());
    }
    #[test]
    fn rejects_link_and_existing_lock() {
        let d = journal_dir();
        std::os::unix::fs::symlink("other", d.path().join("feedback.jsonl")).unwrap();
        assert!(read(d.path(), 2, &|_| true).is_err());
        fs::remove_file(d.path().join("feedback.jsonl")).unwrap();
        fs::write(d.path().join("feedback.lock"), b"").unwrap();
        assert!(append(d.path(), Digest::of_bytes(b""), &event(1), 2, &|_| true).is_err());
    }
    #[test]
    fn committed_journal_loss_or_truncation_never_resets_usage() {
        let d = journal_dir();
        let empty = Digest::of_bytes(b"");
        let tip = append(d.path(), empty, &event(1), 2, &|_| true).unwrap();
        let path = d.path().join("feedback.jsonl");
        let original = fs::read(&path).unwrap();
        fs::write(&path, b"").unwrap();
        assert!(
            read(d.path(), 2, &|_| true).is_err(),
            "truncation reset the journal"
        );
        fs::write(&path, &original).unwrap();
        fs::remove_file(&path).unwrap();
        assert!(
            read(d.path(), 2, &|_| true).is_err(),
            "deletion reset the journal"
        );
        fs::write(&path, original).unwrap();
        assert_eq!(read(d.path(), 2, &|_| true).unwrap().0, tip);
    }
    fn prepare_interruption(dir: &Path, event: &Event) -> (Vec<u8>, Vec<u8>) {
        let (_, previous) = raw_load(dir).unwrap();
        let line = encode(event).unwrap();
        let mut next = previous.clone();
        next.extend_from_slice(&line);
        next.push(b'\n');
        let pending = Pending {
            previous: Digest::of_bytes(&previous).to_string(),
            previous_len: previous.len() as u64,
            next: Digest::of_bytes(&next).to_string(),
            event: String::from_utf8(line).unwrap(),
        };
        fs::write(
            dir.join(INTENT),
            serde_json_canonicalizer::to_vec(&pending).unwrap(),
        )
        .unwrap();
        (previous, next)
    }
    fn pending_prefix_len(dir: &Path) -> u64 {
        serde_json::from_slice::<Pending>(&fs::read(dir.join(INTENT)).unwrap())
            .unwrap()
            .previous_len
    }
    #[test]
    fn interrupted_transactions_recover_once_and_only_with_authenticated_events() {
        for existing in [false, true] {
            for phase in 0..=3 {
                let d = journal_dir();
                let prior = if existing {
                    append(d.path(), Digest::of_bytes(b""), &event(1), 2, &|_| true).unwrap();
                    event(2)
                } else {
                    protect_legacy_writers(d.path()).unwrap();
                    event(1)
                };
                let (_, next) = prepare_interruption(d.path(), &prior);
                if phase == 1 {
                    let partial = usize::try_from(pending_prefix_len(d.path())).unwrap() + 3;
                    fs::write(
                        d.path().join("feedback.jsonl"),
                        [READ_BARRIER, &next[..partial]].concat(),
                    )
                    .unwrap();
                } else if phase >= 2 {
                    fs::write(
                        d.path().join("feedback.jsonl"),
                        [READ_BARRIER, &next].concat(),
                    )
                    .unwrap();
                }
                if phase >= 3 {
                    write_anchor(d.path(), Digest::of_bytes(&next)).unwrap();
                }
                assert!(read(d.path(), 2, &|_| true).is_err());
                assert!(reconcile(d.path(), 2, &|_| false).is_err());
                reconcile(d.path(), 2, &|_| true).unwrap();
                assert_eq!(
                    read(d.path(), 2, &|_| true).unwrap().0,
                    Digest::of_bytes(&next)
                );
                reconcile(d.path(), 2, &|_| true).unwrap();
                assert_eq!(
                    fs::read(d.path().join("feedback.jsonl")).unwrap(),
                    [READ_BARRIER, &next].concat()
                );
            }
        }
    }
    #[test]
    fn interrupted_transaction_does_not_restore_a_truncated_committed_journal() {
        let d = journal_dir();
        let tip = append(d.path(), Digest::of_bytes(b""), &event(1), 2, &|_| true).unwrap();
        let (_, next) = prepare_interruption(d.path(), &event(2));
        write_anchor(d.path(), Digest::of_bytes(&next)).unwrap();
        assert!(reconcile(d.path(), 2, &|_| true).is_err());
        assert_ne!(tip, Digest::of_bytes(&next));
    }
    #[test]
    fn interrupted_unpublished_transaction_can_be_replaced() {
        let d = journal_dir();
        fs::write(
            d.path().join("feedback.pending.new"),
            b"partial transaction",
        )
        .unwrap();
        let tip = append(d.path(), Digest::of_bytes(b""), &event(1), 2, &|_| true).unwrap();
        assert_eq!(read(d.path(), 2, &|_| true).unwrap().0, tip);
    }
    #[test]
    fn inactive_os_lock_file_allows_resume_but_active_lock_blocks() {
        let d = journal_dir();
        let held = acquire_lock(d.path()).unwrap();
        assert!(append(d.path(), Digest::of_bytes(b""), &event(1), 2, &|_| true).is_err());
        drop(held);
        assert!(d.path().join("feedback.lock.v2").exists());
        assert!(append(d.path(), Digest::of_bytes(b""), &event(1), 2, &|_| true).is_ok());
    }
    #[test]
    fn legacy_barrier_blocks_old_writers_and_holds_if_removed() {
        let d = journal_dir();
        protect_legacy_writers(d.path()).unwrap();
        assert!(
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(d.path().join("feedback.lock"))
                .is_err()
        );
        let tip = append(d.path(), Digest::of_bytes(b""), &event(1), 2, &|_| true).unwrap();
        assert_eq!(read(d.path(), 2, &|_| true).unwrap().0, tip);
        fs::remove_file(d.path().join("feedback.lock")).unwrap();
        assert!(read(d.path(), 2, &|_| true).is_err());
        let other = journal_dir();
        protect_legacy_writers(other.path()).unwrap();
        fs::remove_file(other.path().join("feedback-protected-v2")).unwrap();
        assert!(read(other.path(), 2, &|_| true).is_err());
        assert!(protect_legacy_writers(other.path()).is_err());
        assert!(append(d.path(), tip, &event(2), 2, &|_| true).is_err());
        assert!(read(d.path(), 2, &|_| true).is_err());
    }
    #[test]
    fn read_barrier_preserves_legacy_bytes_and_prevents_old_callbacks() {
        let d = journal_dir();
        let mut original = encode(&event(1)).unwrap();
        original.push(b'\n');
        fs::write(d.path().join("feedback.jsonl"), &original).unwrap();
        let tip = Digest::of_bytes(&original);
        write_anchor(d.path(), tip).unwrap();
        protect_legacy_writers(d.path()).unwrap();
        assert_eq!(read(d.path(), 3, &|_| true).unwrap().0, tip);
        let physical = fs::read(d.path().join("feedback.jsonl")).unwrap();
        assert_eq!(physical, [READ_BARRIER, original.as_slice()].concat());
        // The previous reader decodes every line before reaching callbacks.
        let callbacks = std::cell::Cell::new(0);
        let old_read: Result<()> = (|| {
            let events = physical
                .split(|b| *b == b'\n')
                .filter(|line| !line.is_empty())
                .map(decode)
                .collect::<Result<Vec<_>>>()?;
            for _ in events {
                callbacks.set(callbacks.get() + 1);
            }
            Ok(())
        })();
        assert!(old_read.is_err());
        assert_eq!(callbacks.get(), 0);
    }
    #[test]
    fn interrupted_barrier_upgrade_does_not_open_unprotected_journal() {
        let d = journal_dir();
        fs::write(d.path().join("feedback.lock"), LEGACY_BARRIER).unwrap();
        fs::write(d.path().join("feedback-protected-v2"), LEGACY_BARRIER).unwrap();
        fs::write(d.path().join("feedback.jsonl"), b"").unwrap();
        assert!(read(d.path(), 3, &|_| true).is_err());
        assert!(protect_legacy_writers(d.path()).is_err());
        assert!(read(d.path(), 3, &|_| true).is_err());
        assert!(append(d.path(), Digest::of_bytes(b""), &event(1), 3, &|_| true).is_err());
    }
    #[test]
    fn concurrent_writers_cannot_both_append_to_one_tip() {
        let d = journal_dir();
        let path = d.path().to_path_buf();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let workers: Vec<_> = (0..2)
            .map(|_| {
                let path = path.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    append(&path, Digest::of_bytes(b""), &event(1), 2, &|_| true).is_ok()
                })
            })
            .collect();
        assert_eq!(
            workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .filter(|ok| *ok)
                .count(),
            1
        );
        assert!(read(d.path(), 2, &|_| true).is_ok());
    }
}
