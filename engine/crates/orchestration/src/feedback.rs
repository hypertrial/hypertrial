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
fn load(dir: &Path) -> Result<(Vec<Event>, Vec<u8>)> {
    safe_directory(dir)?;
    let path = dir.join("feedback.jsonl");
    let m = match fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((vec![], vec![])),
        Err(e) => return Err(e.into()),
    };
    if !m.is_file() || m.len() > LIMIT {
        return Err("invalid journal file".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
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
    Ok((events, bytes))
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
struct Lock(std::path::PathBuf);
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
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
    let lockpath = dir.join("feedback.lock");
    let _file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lockpath)?;
    let _lock = Lock(lockpath);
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
    if bytes.len() as u64 + line.len() as u64 > LIMIT {
        return Err("journal full".into());
    }
    let path = dir.join("feedback.jsonl");
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(&line)?;
    file.sync_all()?;
    fs::File::open(dir)?.sync_all()?;
    let mut all = bytes;
    all.extend(line);
    Ok(Digest::of_bytes(&all))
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
