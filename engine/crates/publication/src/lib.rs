//! Local preparation of personally reviewed upstream reports.
//!
//! The caller must validate the candidate's provenance, isolate the evidence and
//! authenticate the owner. This crate does not send a report or authenticate a user.
use hypertrial_contracts::Digest;
use hypertrial_decision::review::Candidate;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const FORMAT: &str = "hypertrial-local-report/1";
const DISCLOSURE: &str = "This report was prepared with AI assistance.";
const LEDGER: &str = "reports.json";
const MAX_LEDGER: u64 = 32 * 1024 * 1024;
const MAX_PACKET: usize = 512 * 1024;

/// A failed preparation or local recording operation. Errors never grant publication authority.
#[derive(Debug)]
pub enum Error {
    /// The finding, packet, report or rate policy is ineligible.
    Invalid(&'static str),
    /// The finding already appears in this sink.
    Duplicate,
    /// The local report rate is exhausted.
    RateLimited,
    /// The personal verification and consent did not succeed.
    Consent,
    /// The sink cannot safely read or durably record its state.
    Io(io::Error),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "{s}"),
            Self::Duplicate => write!(f, "finding already recorded"),
            Self::RateLimited => write!(f, "report limit reached"),
            Self::Consent => write!(f, "personal verification or consent missing"),
            Self::Io(e) => write!(f, "local report store: {e}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    format: String,
    candidate: String,
    revision: String,
    packet_digest: String,
    packet: String,
    title: String,
    description: String,
    suggested_fix: String,
    disclosure: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    report: Report,
    digest: String,
    recorded_at: u64,
}

/// A validated immutable report, ready for a personal decision.
pub struct Prepared {
    report: Report,
    digest: Digest,
}
impl Prepared {
    /// Digest of the complete report, including exact packet and AI disclosure.
    pub fn digest(&self) -> Digest {
        self.digest
    }
    /// Digest of the exact minimized packet.
    pub fn packet_digest(&self) -> Digest {
        Digest::from_hex(&self.report.packet_digest).expect("constructed digest")
    }
    /// Canonical bytes to display before requesting personal verification and consent.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        canonical(&self.report).expect("serializable report")
    }
}

fn canonical<T: Serialize>(item: &T) -> Result<Vec<u8>, Error> {
    serde_json_canonicalizer::to_vec(item).map_err(|_| Error::Invalid("cannot canonicalize report"))
}
fn valid_text(s: &str, max: usize) -> bool {
    !s.trim().is_empty()
        && s.len() <= max
        && !s
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
}

/// Creates a report for a confirmed candidate and the exact reviewed evidence packet.
/// The caller must independently establish that the candidate came from validated records.
pub fn prepare(
    candidate: &Candidate<'_>,
    packet: &str,
    title: &str,
    description: &str,
) -> Result<Prepared, Error> {
    if !candidate.confirmed() {
        return Err(Error::Invalid("candidate is not a confirmed code failure"));
    }
    if !valid_text(packet, MAX_PACKET) || Digest::of_bytes(packet.as_bytes()) != candidate.minimized
    {
        return Err(Error::Invalid("reproducer does not match confirmed packet"));
    }
    if !valid_text(title, 512)
        || !valid_text(description, 32 * 1024)
        || !valid_text(candidate.suggested_fix, 32 * 1024)
    {
        return Err(Error::Invalid("invalid report text"));
    }
    let report = Report {
        format: FORMAT.into(),
        candidate: candidate.id.to_string(),
        revision: candidate.failure.common.revision.to_string(),
        packet_digest: candidate.minimized.to_string(),
        packet: packet.into(),
        title: title.into(),
        description: description.into(),
        suggested_fix: candidate.suggested_fix.into(),
        disclosure: DISCLOSURE.into(),
    };
    let digest = Digest::of_bytes(&canonical(&report)?);
    Ok(Prepared { report, digest })
}

/// A trusted integration must ask the owner to check this exact report and reproducer.
/// It must authenticate both personal verification and explicit consent for this digest.
/// A verifier that accepts agent output or an unauthenticated boolean is unsafe.
pub trait OwnerVerifier {
    /// Returns success only for a fresh authenticated owner action on both digests.
    fn verify(&self, report: &Prepared) -> Result<(), Error>;
}

/// A caller-selected maximum number of locally recorded reports in a sliding window.
#[derive(Clone, Copy)]
pub struct RateLimit {
    /// Maximum successful reports in the window.
    pub count: usize,
    /// Window length in seconds.
    pub window_seconds: u64,
}

/// Durable record of a report. This receipt does not authorize external submission.
#[derive(Debug, PartialEq, Eq)]
pub struct Receipt {
    /// Report content digest.
    pub digest: Digest,
    /// Unix time when the local report was recorded.
    pub recorded_at: u64,
}

/// Records one verified report atomically into an existing owner-controlled local directory.
/// Keep the directory outside the reviewed checkout and protected from target code. The caller
/// must supply a real authenticated verifier and an appropriate owner-approved rate limit.
pub fn record(
    root: &Path,
    report: &Prepared,
    limit: RateLimit,
    verifier: &impl OwnerVerifier,
) -> Result<Receipt, Error> {
    record_with_clock(root, report, limit, verifier, || {
        Ok(SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Invalid("system clock before epoch"))?
            .as_secs())
    })
}

#[cfg(test)]
fn record_at(
    root: &Path,
    report: &Prepared,
    limit: RateLimit,
    verifier: &impl OwnerVerifier,
    now: u64,
) -> Result<Receipt, Error> {
    record_with_clock(root, report, limit, verifier, || Ok(now))
}

fn record_with_clock(
    root: &Path,
    report: &Prepared,
    limit: RateLimit,
    verifier: &impl OwnerVerifier,
    mut clock: impl FnMut() -> Result<u64, Error>,
) -> Result<Receipt, Error> {
    let start = clock()?;
    let now = start;
    if limit.count == 0 || limit.window_seconds == 0 {
        return Err(Error::Invalid("invalid rate limit"));
    }
    if !root.symlink_metadata()?.is_dir() {
        return Err(Error::Invalid("sink is not a directory"));
    }
    let lock = File::open(root)?;
    lock.try_lock()
        .map_err(|_| Error::Invalid("report ledger locked"))?;
    let path = root.join(LEDGER);
    let bytes = match path.symlink_metadata() {
        Ok(m) if m.is_file() && m.len() <= MAX_LEDGER => fs::read(&path)?,
        Ok(_) => return Err(Error::Invalid("unsafe or oversized report ledger")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => b"[]".to_vec(),
        Err(e) => return Err(e.into()),
    };
    let mut entries: Vec<Entry> =
        serde_json::from_slice(&bytes).map_err(|_| Error::Invalid("invalid report ledger"))?;
    if canonical(&entries)? != bytes {
        return Err(Error::Invalid("noncanonical report ledger"));
    }
    let mut ids = BTreeSet::new();
    let mut previous = 0;
    for entry in &entries {
        if entry.report.format != FORMAT
            || entry.report.disclosure != DISCLOSURE
            || Digest::of_bytes(&canonical(&entry.report)?).to_string() != entry.digest
            || Digest::of_bytes(entry.report.packet.as_bytes()).to_string()
                != entry.report.packet_digest
            || Digest::from_hex(&entry.report.candidate).is_err()
            || !ids.insert(&entry.report.candidate)
            || entry.recorded_at < previous
            || entry.recorded_at > now
        {
            return Err(Error::Invalid("inconsistent report ledger"));
        }
        previous = entry.recorded_at;
    }
    if ids.contains(&report.report.candidate) {
        return Err(Error::Duplicate);
    }
    if entries
        .iter()
        .filter(|entry| now - entry.recorded_at < limit.window_seconds)
        .count()
        >= limit.count
    {
        return Err(Error::RateLimited);
    }
    verifier.verify(report).map_err(|_| Error::Consent)?;
    let now = clock()?;
    if now < start || now < previous {
        return Err(Error::Invalid("system clock moved backwards"));
    }
    if entries
        .iter()
        .filter(|entry| now - entry.recorded_at < limit.window_seconds)
        .count()
        >= limit.count
    {
        return Err(Error::RateLimited);
    }
    entries.push(Entry {
        report: report.report.clone(),
        digest: report.digest.to_string(),
        recorded_at: now,
    });
    let output = canonical(&entries)?;
    if output.len() as u64 > MAX_LEDGER {
        return Err(Error::Invalid("report ledger full"));
    }
    let mut tmp = tempfile::NamedTempFile::new_in(root)?;
    tmp.write_all(&output)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&path).map_err(|e| Error::Io(e.error))?;
    lock.sync_all()?;
    Ok(Receipt {
        digest: report.digest,
        recorded_at: now,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hypertrial_contracts::{CheckResult, Record};
    use hypertrial_decision::review::{Assessment, Authority, Category, Triage};
    use serde_json::{Value, json};
    use std::sync::{Arc, Barrier};

    const PACKET: &str = "synthetic minimized reproducer";
    struct Verifier(bool);
    impl OwnerVerifier for Verifier {
        fn verify(&self, _: &Prepared) -> Result<(), Error> {
            if self.0 { Ok(()) } else { Err(Error::Consent) }
        }
    }
    fn failure(id: &str) -> CheckResult {
        let records: Vec<Value> = serde_json::from_str(include_str!(
            "../../contracts/tests/fixtures/waiting_queue.json"
        ))
        .unwrap();
        let mut value = records
            .into_iter()
            .find(|v| v["id"] == "result-full-enqueue-r1")
            .unwrap();
        value["id"] = json!(id);
        value["outcome"] = json!("failed");
        value["control_outcome"] = json!("failed");
        value["witness_reached"] = json!(true);
        let Record::Result(r) = Record::from_value(&value).unwrap() else {
            panic!("fixture")
        };
        r
    }
    fn candidate<'a>(first: &'a CheckResult, fresh: &'a CheckResult, id: &str) -> Candidate<'a> {
        let packet = Digest::of_bytes(PACKET.as_bytes());
        let review = |s: &str, blind| Assessment {
            reviewer: Digest::of_bytes(s.as_bytes()),
            packet,
            blind,
            confirmed: true,
        };
        Candidate {
            id: Digest::of_bytes(id.as_bytes()),
            category: Category::BehaviorChanged,
            cause: Triage::Code,
            authority: Authority::None,
            check: Digest::of_bytes(b"check"),
            previous: None,
            failure: first,
            fresh,
            same_violation: true,
            minimized: packet,
            reviews: [review("first", true), review("second", false)],
            suggested_fix: "Restore the bound",
        }
    }
    fn make(id: &str) -> Prepared {
        let a = failure("first");
        let b = failure("second");
        prepare(
            &candidate(&a, &b, id),
            PACKET,
            "Queue overflow",
            "A full queue accepted an item",
        )
        .unwrap()
    }
    fn rate() -> RateLimit {
        RateLimit {
            count: 1,
            window_seconds: 60,
        }
    }

    #[test]
    fn exact_candidate_and_packet_are_required() {
        let a = failure("first");
        let b = failure("second");
        let mut c = candidate(&a, &b, "one");
        assert!(prepare(&c, "changed", "title", "description").is_err());
        c.category = Category::SourcesDisagree;
        assert!(prepare(&c, PACKET, "title", "description").is_err());
        c.category = Category::BehaviorChanged;
        c.cause = Triage::Model;
        assert!(prepare(&c, PACKET, "title", "description").is_err());
        c.cause = Triage::Code;
        c.reviews[0].blind = false;
        assert!(prepare(&c, PACKET, "title", "description").is_err());
    }
    #[test]
    fn consent_rate_duplicates_and_tampering_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let one = make("one");
        let two = make("two");
        assert!(matches!(
            record_at(dir.path(), &one, rate(), &Verifier(false), 10),
            Err(Error::Consent)
        ));
        assert!(!dir.path().join(LEDGER).exists());
        let receipt = record_at(dir.path(), &one, rate(), &Verifier(true), 10).unwrap();
        assert_eq!(receipt.digest, one.digest());
        let stored = fs::read_to_string(dir.path().join(LEDGER)).unwrap();
        assert!(stored.contains(DISCLOSURE));
        assert!(stored.contains(PACKET));
        assert!(matches!(
            record_at(dir.path(), &one, rate(), &Verifier(true), 70),
            Err(Error::Duplicate)
        ));
        assert!(matches!(
            record_at(dir.path(), &two, rate(), &Verifier(true), 69),
            Err(Error::RateLimited)
        ));
        assert!(matches!(
            record_at(dir.path(), &two, rate(), &Verifier(true), 9),
            Err(Error::Invalid(_))
        ));
        record_at(dir.path(), &two, rate(), &Verifier(true), 70).unwrap();
        fs::write(
            dir.path().join(LEDGER),
            stored.replace("Queue overflow", "Changed title"),
        )
        .unwrap();
        assert!(matches!(
            record_at(dir.path(), &make("three"), rate(), &Verifier(true), 100),
            Err(Error::Invalid(_))
        ));
    }
    #[test]
    fn concurrent_submissions_cannot_overrun_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let start = Arc::new(Barrier::new(3));
        let results = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..2)
                .map(|i| {
                    let start = Arc::clone(&start);
                    let root = dir.path();
                    scope.spawn(move || {
                        let report = make(&format!("{i}"));
                        start.wait();
                        record_at(root, &report, rate(), &Verifier(true), 10).is_ok()
                    })
                })
                .collect();
            start.wait();
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(results.iter().filter(|&&ok| ok).count(), 1);
        let entries: Vec<Entry> =
            serde_json::from_slice(&fs::read(dir.path().join(LEDGER)).unwrap()).unwrap();
        assert_eq!(entries.len(), 1);
    }
    #[test]
    fn delayed_consent_uses_the_commit_time_for_rate_limits() {
        use std::cell::Cell;
        struct Delayed<'a>(&'a Cell<u64>);
        impl OwnerVerifier for Delayed<'_> {
            fn verify(&self, _: &Prepared) -> Result<(), Error> {
                self.0.set(100);
                Ok(())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let clock = Cell::new(10);
        let receipt = record_with_clock(dir.path(), &make("one"), rate(), &Delayed(&clock), || {
            Ok(clock.get())
        })
        .unwrap();
        assert_eq!(receipt.recorded_at, 100);
        assert!(matches!(
            record_at(dir.path(), &make("two"), rate(), &Verifier(true), 101),
            Err(Error::RateLimited)
        ));
        clock.set(200);
        struct Backwards<'a>(&'a Cell<u64>);
        impl OwnerVerifier for Backwards<'_> {
            fn verify(&self, _: &Prepared) -> Result<(), Error> {
                self.0.set(150);
                Ok(())
            }
        }
        assert!(matches!(
            record_with_clock(dir.path(), &make("two"), rate(), &Backwards(&clock), || Ok(
                clock.get()
            )),
            Err(Error::Invalid(_))
        ));
    }
    #[cfg(unix)]
    #[test]
    fn symbolic_linked_ledger_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join(LEDGER)).unwrap();
        assert!(matches!(
            record_at(dir.path(), &make("one"), rate(), &Verifier(true), 10),
            Err(Error::Invalid(_))
        ));
        assert!(fs::read(outside.path()).unwrap().is_empty());
    }
}
